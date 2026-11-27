use pi_ai::radius_config::{normalize_radius_gateway_url, DEFAULT_RADIUS_GATEWAY};

/// `RADIUS_PROVIDER_ID` (radius.ts:3).
pub const RADIUS_PROVIDER_ID: &str = "radius";

/// `ENV_RADIUS_GATEWAY` (radius.ts:4).
pub const ENV_RADIUS_GATEWAY: &str = "PI_RADIUS_GATEWAY";

pub fn radius_mcp_url() -> String {
    format!("{}/mcp", normalize_radius_gateway_url(DEFAULT_RADIUS_GATEWAY))
}

pub fn get_radius_gateway_url_from(env_value: Option<&str>) -> String {
    normalize_radius_gateway_url(env_value.unwrap_or(DEFAULT_RADIUS_GATEWAY))
}

pub fn get_radius_gateway_url() -> String {
    get_radius_gateway_url_from(std::env::var(ENV_RADIUS_GATEWAY).ok().as_deref())
}
