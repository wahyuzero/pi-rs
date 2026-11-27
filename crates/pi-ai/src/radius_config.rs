/// `DEFAULT_RADIUS_GATEWAY` (radius-config.ts:5).
pub const DEFAULT_RADIUS_GATEWAY: &str = "https://radius.pi.dev";

pub fn normalize_radius_gateway_url(value: &str) -> String {
    let b = value.as_bytes();
    let starts_with_scheme = (b.len() >= 7 && b[..7].eq_ignore_ascii_case(b"http://"))
        || (b.len() >= 8 && b[..8].eq_ignore_ascii_case(b"https://"));
    let with_scheme: String = if starts_with_scheme {
        value.to_string()
    } else {
        format!("https://{value}")
    };
    with_scheme.trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_gateway_url() {
        assert_eq!(
            normalize_radius_gateway_url(DEFAULT_RADIUS_GATEWAY),
            "https://radius.pi.dev"
        );
        assert_eq!(
            normalize_radius_gateway_url("radius.pi.dev"),
            "https://radius.pi.dev"
        );
        assert_eq!(
            normalize_radius_gateway_url("HTTPS://Radius.Example.COM///"),
            "HTTPS://Radius.Example.COM"
        );
        assert_eq!(
            normalize_radius_gateway_url("http://x.test//"),
            "http://x.test"
        );
    }
}
