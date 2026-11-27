use serde_json::Map;
use std::collections::HashMap;
use std::sync::OnceLock;

pub const PROVIDER_IDS: &[&str] = &[
    "amazon-bedrock",
    "ant-ling",
    "anthropic",
    "azure",
    "baseten",
    "cerebras",
    "cloudflare-ai-gateway",
    "cloudflare-workers-ai",
    "deepseek",
    "fireworks",
    "github-copilot",
    "google",
    "google-vertex",
    "groq",
    "huggingface",
    "kimi-coding",
    "meta",
    "minimax",
    "minimax-cn",
    "mistral",
    "moonshotai",
    "moonshotai-cn",
    "nvidia",
    "openai",
    "openai-codex",
    "opencode",
    "opencode-go",
    "openrouter",
    "qwen-token-plan",
    "qwen-token-plan-cn",
    "qwen-token-plan-individual",
    "radius",
    "together",
    "typesafe",
    "vercel-ai-gateway",
    "xai",
    "xiaomi",
    "xiaomi-token-plan-ams",
    "xiaomi-token-plan-cn",
    "xiaomi-token-plan-sgp",
    "zai",
    "zai-coding-cn",
];

const SHARD_JSON: &[&str] = &[
    include_str!("../data/catalog-data/amazon-bedrock.json"),
    include_str!("../data/catalog-data/ant-ling.json"),
    include_str!("../data/catalog-data/anthropic.json"),
    include_str!("../data/catalog-data/azure.json"),
    include_str!("../data/catalog-data/baseten.json"),
    include_str!("../data/catalog-data/cerebras.json"),
    include_str!("../data/catalog-data/cloudflare-ai-gateway.json"),
    include_str!("../data/catalog-data/cloudflare-workers-ai.json"),
    include_str!("../data/catalog-data/deepseek.json"),
    include_str!("../data/catalog-data/fireworks.json"),
    include_str!("../data/catalog-data/github-copilot.json"),
    include_str!("../data/catalog-data/google.json"),
    include_str!("../data/catalog-data/google-vertex.json"),
    include_str!("../data/catalog-data/groq.json"),
    include_str!("../data/catalog-data/huggingface.json"),
    include_str!("../data/catalog-data/kimi-coding.json"),
    include_str!("../data/catalog-data/meta.json"),
    include_str!("../data/catalog-data/minimax.json"),
    include_str!("../data/catalog-data/minimax-cn.json"),
    include_str!("../data/catalog-data/mistral.json"),
    include_str!("../data/catalog-data/moonshotai.json"),
    include_str!("../data/catalog-data/moonshotai-cn.json"),
    include_str!("../data/catalog-data/nvidia.json"),
    include_str!("../data/catalog-data/openai.json"),
    include_str!("../data/catalog-data/openai-codex.json"),
    include_str!("../data/catalog-data/opencode.json"),
    include_str!("../data/catalog-data/opencode-go.json"),
    include_str!("../data/catalog-data/openrouter.json"),
    include_str!("../data/catalog-data/qwen-token-plan.json"),
    include_str!("../data/catalog-data/qwen-token-plan-cn.json"),
    include_str!("../data/catalog-data/qwen-token-plan-individual.json"),
    include_str!("../data/catalog-data/radius.json"),
    include_str!("../data/catalog-data/together.json"),
    include_str!("../data/catalog-data/typesafe.json"),
    include_str!("../data/catalog-data/vercel-ai-gateway.json"),
    include_str!("../data/catalog-data/xai.json"),
    include_str!("../data/catalog-data/xiaomi.json"),
    include_str!("../data/catalog-data/xiaomi-token-plan-ams.json"),
    include_str!("../data/catalog-data/xiaomi-token-plan-cn.json"),
    include_str!("../data/catalog-data/xiaomi-token-plan-sgp.json"),
    include_str!("../data/catalog-data/zai.json"),
    include_str!("../data/catalog-data/zai-coding-cn.json"),
];

fn shards() -> &'static HashMap<String, Map<String, serde_json::Value>> {
    static SHARDS: OnceLock<HashMap<String, Map<String, serde_json::Value>>> = OnceLock::new();
    SHARDS.get_or_init(|| {
        let mut map: HashMap<String, Map<String, serde_json::Value>> = HashMap::new();
        for (id, json) in PROVIDER_IDS.iter().zip(SHARD_JSON.iter()) {
            let parsed: serde_json::Value = serde_json::from_str(json)
                .expect("model catalog shard must be valid JSON");
            let groups = match parsed {
                serde_json::Value::Object(obj) => obj,
                other => panic!("model catalog shard must be a ModelGroups object, got: {}", other),
            };
            map.insert((*id).to_string(), groups);
        }
        map
    })
}

pub fn provider_groups(provider: &str) -> Option<&'static Map<String, serde_json::Value>> {
    shards().get(provider)
}

pub fn provider_ids() -> impl Iterator<Item = &'static str> {
    PROVIDER_IDS.iter().copied()
}
