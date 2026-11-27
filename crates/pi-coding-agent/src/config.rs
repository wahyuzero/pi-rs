#[derive(Debug, Clone, Copy, Default)]
pub struct PkgView<'a> {
    pub name: Option<&'a str>,
    pub version: Option<&'a str>,
    pub pi_config_name: Option<&'a str>,
    pub pi_config_config_dir: Option<&'a str>,
}

/// `PACKAGE_NAME` (config.ts:578).
pub fn package_name(v: &PkgView<'_>) -> String {
    v.name.unwrap_or("@earendil-works/pi-coding-agent").to_string()
}

/// `APP_NAME` (config.ts:579).
pub fn app_name(v: &PkgView<'_>) -> String {
    v.pi_config_name.unwrap_or("pi").to_string()
}

pub fn app_title(v: &PkgView<'_>) -> String {
    match v.pi_config_name {
        Some(_) => app_name(v),
        None => "\u{3C0}".to_string(),
    }
}

/// `CONFIG_DIR_NAME` (config.ts:581).
pub fn config_dir_name(v: &PkgView<'_>) -> String {
    v.pi_config_config_dir.unwrap_or(".pi").to_string()
}

/// `VERSION` (config.ts:582).
pub fn version(v: &PkgView<'_>) -> String {
    v.version.unwrap_or("0.0.0").to_string()
}

/// `ENV_AGENT_DIR` (config.ts:585) — `${APP_NAME.toUpperCase()}_CODING_AGENT_DIR`.
pub fn env_agent_dir(app_name: &str) -> String {
    format!("{}_CODING_AGENT_DIR", app_name.to_uppercase())
}

/// `ENV_SESSION_DIR` (config.ts:586).
pub fn env_session_dir(app_name: &str) -> String {
    format!("{}_CODING_AGENT_SESSION_DIR", app_name.to_uppercase())
}

/// `getAgentDir()` (config.ts:605-611).
pub fn get_agent_dir(env_override: Option<&str>) -> String {
    if let Some(dir) = env_override {
        if !dir.is_empty() {
            let opts = crate::utils::paths::PathInputOptions {
                expand_tilde: Some(true),
                ..Default::default()
            };
            return crate::utils::paths::normalize_path(dir, &opts).unwrap_or_else(|_| dir.to_string());
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
    format!("{home}/.pi/agent")
}

pub fn default_pkg_view() -> PkgView<'static> {
    PkgView {
        name: Some("@earendil-works/pi-coding-agent"),
        version: Some("1.4.0"),
        pi_config_name: None,
        pi_config_config_dir: Some(".pi"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_constants() {
        let v = default_pkg_view();
        assert_eq!(package_name(&v), "@earendil-works/pi-coding-agent");
        assert_eq!(app_name(&v), "pi");
        assert_eq!(app_title(&v), "\u{3C0}");
        assert_eq!(config_dir_name(&v), ".pi");
        assert_eq!(version(&v), "1.4.0");
        assert_eq!(env_agent_dir("pi"), "PI_CODING_AGENT_DIR");
        assert_eq!(env_session_dir("pi"), "PI_CODING_AGENT_SESSION_DIR");
    }

    #[test]
    fn fallback_and_derivation() {
        let v = PkgView {
            pi_config_name: Some("tau"),
            pi_config_config_dir: Some(".tau"),
            ..Default::default()
        };
        assert_eq!(app_name(&v), "tau");
        assert_eq!(app_title(&v), "tau");
        assert_eq!(config_dir_name(&v), ".tau");
        assert_eq!(env_agent_dir("tau"), "TAU_CODING_AGENT_DIR");
        let v = PkgView::default();
        assert_eq!(package_name(&v), "@earendil-works/pi-coding-agent");
        assert_eq!(app_name(&v), "pi");
        assert_eq!(app_title(&v), "\u{3C0}");
        assert_eq!(config_dir_name(&v), ".pi");
        assert_eq!(version(&v), "0.0.0");
    }
}
