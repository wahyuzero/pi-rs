/// `CLOUDFLARE_WORKERS_AI_BASE_URL` (cloudflare.ts:3).
pub const CLOUDFLARE_WORKERS_AI_BASE_URL: &str =
    "https://api.cloudflare.com/client/v4/accounts/{CLOUDFLARE_ACCOUNT_ID}/ai/v1";

/// `CLOUDFLARE_WORKERS_AI_REST_BASE_URL` (cloudflare.ts:7).
pub const CLOUDFLARE_WORKERS_AI_REST_BASE_URL: &str =
    "https://api.cloudflare.com/client/v4/accounts/{CLOUDFLARE_ACCOUNT_ID}/ai";

/// `CLOUDFLARE_AI_GATEWAY_COMPAT_BASE_URL` (cloudflare.ts:11).
pub const CLOUDFLARE_AI_GATEWAY_COMPAT_BASE_URL: &str =
    "https://gateway.ai.cloudflare.com/v1/{CLOUDFLARE_ACCOUNT_ID}/{CLOUDFLARE_GATEWAY_ID}/compat";

/// `CLOUDFLARE_AI_GATEWAY_OPENAI_BASE_URL` (cloudflare.ts:15).
pub const CLOUDFLARE_AI_GATEWAY_OPENAI_BASE_URL: &str =
    "https://gateway.ai.cloudflare.com/v1/{CLOUDFLARE_ACCOUNT_ID}/{CLOUDFLARE_GATEWAY_ID}/openai";

/// `CLOUDFLARE_AI_GATEWAY_ANTHROPIC_BASE_URL` (cloudflare.ts:19).
pub const CLOUDFLARE_AI_GATEWAY_ANTHROPIC_BASE_URL: &str =
    "https://gateway.ai.cloudflare.com/v1/{CLOUDFLARE_ACCOUNT_ID}/{CLOUDFLARE_GATEWAY_ID}/anthropic";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_placeholder() {
        assert!(CLOUDFLARE_WORKERS_AI_BASE_URL.contains("{CLOUDFLARE_ACCOUNT_ID}"));
        assert!(CLOUDFLARE_AI_GATEWAY_COMPAT_BASE_URL.contains("{CLOUDFLARE_GATEWAY_ID}"));
    }
}
