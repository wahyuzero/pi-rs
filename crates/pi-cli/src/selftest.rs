//! Offline storage and mock stream selftests.

use std::rc::Rc;
use pi_chord::types::Ctx;
use pi_durable::storage::jsonl::{JsonlStorage, JsonlStorageOptions};
use pi_durable::types::{ConversationRecord, EntryRecord, StorageWrite};
use serde_json::{json, Value};

use crate::fs_env::LocalFsEnv;
use crate::mock_llm::MockLlmTransport;
use crate::timer::DeterministicHostTimer;

/// Create a deterministic `Ctx` for selftests.
pub fn create_test_ctx() -> Ctx {
    Ctx {
        aborted: false,
        abort_reason: None,
        root_id: "pi-cli-selftest".to_string(),
        code_version: 1,
        principal: Value::Null,
    }
}

/// Exercise `LocalFsEnv` + `JsonlStorage` (open -> commit -> close -> reopen -> verify).
pub fn run_storage_selftest() -> Result<String, String> {
    let ctx = create_test_ctx();
    let mut fs = LocalFsEnv::new();

    let temp_dir = pi_durable::env::FileSystem::create_temp_dir(&mut fs, Some("pi_cli_storage_"), &ctx)
        .map_err(|e| format!("Failed to create temp dir: {e}"))?;

    let conv_id = 1.0;
    let entry_id = 2.0;
    {
        let fs_box = Box::new(LocalFsEnv::new());
        let mut storage = JsonlStorage::open(&temp_dir, fs_box, &ctx, JsonlStorageOptions { fsync: false })
            .map_err(|e| format!("Failed to open storage: {}", e.message))?;

        let writes = vec![
            StorageWrite::Conversation {
                value: ConversationRecord {
                    id: conv_id,
                    parent: None,
                    owner: None,
                },
            },
            StorageWrite::Entry {
                value: EntryRecord {
                    id: entry_id,
                    conversation_id: conv_id,
                    kind: "user_message".to_string(),
                    model: None,
                    data: Some(json!({ "text": "hello pi offline" })),
                    head: None,
                    edits: None,
                    by_task_id: None,
                },
            },
        ];

        let mut adopted = Vec::new();
        let seq = storage
            .commit(&writes, &mut |s| adopted.push(s), &ctx)
            .map_err(|e| format!("Failed to commit writes: {}", e.message))?;

        if seq < 1.0 {
            return Err(format!("Invalid commit sequence: {seq}"));
        }

        storage.close(&ctx);
    }

    {
        let fs_box = Box::new(LocalFsEnv::new());
        let storage = JsonlStorage::open(&temp_dir, fs_box, &ctx, JsonlStorageOptions { fsync: false })
            .map_err(|e| format!("Failed to reopen storage: {}", e.message))?;

        let conv = storage
            .conversation(&json!(conv_id), &ctx)
            .map_err(|e| format!("Failed to read conversation: {}", e.message))?
            .ok_or_else(|| "Conversation not found after reopen".to_string())?;

        if conv.id != conv_id {
            return Err(format!("Conversation id mismatch: expected {conv_id}, got {}", conv.id));
        }

        let entry = storage
            .entry(&json!(entry_id), &ctx)
            .map_err(|e| format!("Failed to read entry: {}", e.message))?
            .ok_or_else(|| "Entry not found after reopen".to_string())?;

        if entry.entry.id != entry_id {
            return Err(format!("Entry id mismatch: expected {entry_id}, got {}", entry.entry.id));
        }

        let text = entry
            .entry
            .data
            .as_ref()
            .and_then(|d| d.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("");

        if text != "hello pi offline" {
            return Err(format!("Entry data mismatch: expected 'hello pi offline', got '{text}'"));
        }
    }

    let _ = pi_durable::env::FileSystem::remove(
        &mut fs,
        &temp_dir,
        Some(pi_durable::env::RemoveOptions {
            recursive: Some(true),
            force: Some(true),
        }),
        &ctx,
    );

    Ok("[storage] jsonl verified: conversation_id=1 entries=1".to_string())
}

/// Exercise `MockLlmTransport` + `pi-ai` deterministic model streaming.
pub fn run_stream_selftest() -> Result<String, String> {
    let timer = DeterministicHostTimer::with_initial_ms(1_700_000_000_000);
    let transport = Rc::new(MockLlmTransport::default_fixture());

    let provider = pi_ai::providers_openai::openai_provider(transport.clone())
        .map_err(|e| format!("Failed to create openai provider: {:?}", e))?;
    if provider.id != "openai" {
        return Err(format!("Unexpected provider ID: {}", provider.id));
    }

    let model_val = pi_ai::models_generated::models_catalog("openai")
        .and_then(|v| v.get("gpt-4o-mini"))
        .ok_or_else(|| "Model gpt-4o-mini not found in openai catalog".to_string())?;
    let model: pi_ai::types::Model = serde_json::from_value(model_val.clone())
        .map_err(|e| format!("Failed to deserialize model gpt-4o-mini: {e}"))?;

    let user_msg = pi_ai::types::Message::User(pi_ai::types::UserMessage {
        content: pi_ai::types::UserContent::Str("Hello pi".to_string()),
        timestamp: timer.now_ms(),
    });

    let runtime = pi_ai::identity::RuntimeInfo {
        platform: "linux".to_string(),
        runtime: None,
        arch: "x64".to_string(),
        node_zlib_zstd: false,
    };

    let options = json!({ "apiKey": "sk-mock-offline-key" });
    let result = pi_ai::openai_responses::stream(
        &model,
        &[user_msg],
        Some(&options),
        &*transport,
        timer.now_ms(),
        &runtime,
    );

    let event_count = result.events.len();
    if event_count != 5 {
        return Err(format!(
            "Unexpected stream event count: expected 5, got {}",
            event_count
        ));
    }

    let mut accumulated_text = String::new();
    for ev in &result.events {
        if let Some(delta) = ev.get("delta").and_then(Value::as_str) {
            accumulated_text.push_str(delta);
        }
    }

    if accumulated_text.is_empty() {
        return Err("Stream produced no text delta (missing output_text.delta chunk)".to_string());
    }

    if accumulated_text != "Hello from pi offline mock stream!" {
        return Err(format!(
            "Unexpected delta text: '{accumulated_text}', events: {:?}",
            result.events
        ));
    }

    Ok(format!(
        "[stream] mock llm stream verified: events={} text=\"{}\"",
        event_count, accumulated_text
    ))
}
