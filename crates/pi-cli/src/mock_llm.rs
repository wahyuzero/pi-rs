//! Offline deterministic mock LLM transport for SSE replay.

use std::sync::Mutex;
use pi_ai::openai_completions::{OpenAiApiError, OpenAiStreamResponse};
use pi_ai::openai_responses::OpenAiResponsesHttp;
use serde_json::Value;

const DEFAULT_FIXTURE_SSE: &str = include_str!("../fixtures/openai_response_stream.sse");

/// Offline LLM transport that replays SSE event chunks from a fixture.
pub struct MockLlmTransport {
    chunks: Vec<Value>,
    pub call_count: Mutex<usize>,
}

impl Default for MockLlmTransport {
    fn default() -> Self {
        Self::default_fixture()
    }
}

impl MockLlmTransport {
    /// Construct from raw SSE text.
    pub fn from_sse_str(sse_content: &str) -> Self {
        let chunks = Self::parse_sse_to_chunks(sse_content);
        Self {
            chunks,
            call_count: Mutex::new(0),
        }
    }

    /// Construct from a fixture file on disk, falling back to the default fixture on error.
    pub fn from_fixture_file(path: &str) -> Self {
        if let Ok(content) = std::fs::read_to_string(path) {
            Self::from_sse_str(&content)
        } else {
            Self::default_fixture()
        }
    }

    /// Construct from the embedded default fixture.
    pub fn default_fixture() -> Self {
        Self::from_sse_str(DEFAULT_FIXTURE_SSE)
    }

    /// Parse SSE text into a list of JSON event chunks.
    pub fn parse_sse_to_chunks(sse_content: &str) -> Vec<Value> {
        let mut chunks = Vec::new();
        for line in sse_content.split('\n') {
            let trimmed = line.trim();
            if let Some(payload) = trimmed.strip_prefix("data:") {
                let json_str = payload.trim();
                if json_str.is_empty() || json_str == "[DONE]" {
                    continue;
                }
                if let Ok(val) = serde_json::from_str::<Value>(json_str) {
                    chunks.push(val);
                }
            }
        }
        chunks
    }

    /// Total request calls recorded by this transport.
    pub fn total_calls(&self) -> usize {
        *self.call_count.lock().unwrap()
    }
}

impl OpenAiResponsesHttp for MockLlmTransport {
    fn responses_create_with_response(
        &self,
        _params: &Value,
        _request_options: &Value,
    ) -> Result<OpenAiStreamResponse, OpenAiApiError> {
        let mut count = self.call_count.lock().unwrap();
        *count += 1;
        Ok(OpenAiStreamResponse {
            status: 200,
            chunks: self.chunks.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_mock_llm_parse_sse_order() {
        let sse = "\
data: {\"seq\": 1}

data: {\"seq\": 2}
data: {\"seq\": 3}
";
        let chunks = MockLlmTransport::parse_sse_to_chunks(sse);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].get("seq").and_then(Value::as_i64), Some(1));
        assert_eq!(chunks[1].get("seq").and_then(Value::as_i64), Some(2));
        assert_eq!(chunks[2].get("seq").and_then(Value::as_i64), Some(3));
    }

    #[test]
    fn test_mock_llm_multi_data_and_empty_lines() {
        let sse = "\
\n\
\n\
event: message\n\
data: {\"id\": \"msg-1\"}\n\
\n\
data:   {\"id\": \"msg-2\"}  \n\
data: \n\
data: [DONE]\n\
\n\
";
        let chunks = MockLlmTransport::parse_sse_to_chunks(sse);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0]["id"], "msg-1");
        assert_eq!(chunks[1]["id"], "msg-2");
    }

    #[test]
    fn test_mock_llm_default_fixture_contains_delta() {
        let transport = MockLlmTransport::default_fixture();
        assert_eq!(transport.chunks.len(), 5);

        let delta_chunk = transport
            .chunks
            .iter()
            .find(|c| c.get("type").and_then(Value::as_str) == Some("response.output_text.delta"));
        assert!(
            delta_chunk.is_some(),
            "Default fixture must contain a response.output_text.delta chunk"
        );
        let delta_text = delta_chunk
            .unwrap()
            .get("delta")
            .and_then(Value::as_str)
            .unwrap_or("");
        assert_eq!(delta_text, "Hello from pi offline mock stream!");
    }

    #[test]
    fn test_mock_llm_call_count() {
        let transport = MockLlmTransport::default_fixture();
        assert_eq!(transport.total_calls(), 0);
        let resp = transport
            .responses_create_with_response(&json!({}), &json!({}))
            .expect("mock response ok");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.chunks.len(), 5);
        assert_eq!(transport.total_calls(), 1);
    }
}
