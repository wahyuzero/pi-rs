use std::rc::Rc;
use std::sync::Arc;

use pi_tui::tui::TuiComponent;
use pi_tui::utils::{truncate_to_width, visible_width};

use crate::interactive::extensions_types::ContextUsage;
use crate::interactive::theme::Theme;
use crate::usage_totals::{add_usage_to_totals, create_usage_totals, UsageTotals};

#[derive(Debug, Clone, Default)]
pub struct FooterModelSnapshot {
    pub provider: Option<String>,
    pub id: Option<String>,
    pub context_window: Option<f64>,
    pub reasoning: bool,
}

pub trait FooterSessionView {
    /// `session.state.model`.
    fn state_model(&self) -> Option<FooterModelSnapshot>;
    /// `session.state.thinkingLevel`.
    fn thinking_level(&self) -> Option<String>;
    /// `session.routedModel` — (model, thinkingLevel?).
    fn routed_model(&self) -> Option<(FooterModelSnapshot, Option<String>)>;
    /// `session.sessionManager.getEntryCount()`.
    fn get_entry_count(&self) -> f64;
    /// `session.sessionManager.getSessionId()`.
    fn get_session_id(&self) -> String;
    /// `session.sessionManager.getLeafId()`.
    fn get_leaf_id(&self) -> Option<String>;
    fn get_entries(&self) -> Vec<serde_json::Value>;
    /// `session.sessionManager.getCwd()`.
    fn get_cwd(&self) -> String;
    /// `session.sessionManager.getSessionName()`.
    fn get_session_name(&self) -> Option<String>;
    /// `session.getContextUsage()`.
    fn get_context_usage(&self) -> Option<ContextUsage>;
    /// `session.modelRuntime.isUsingSubscription(provider)`.
    fn is_using_subscription(&self, provider: &str) -> bool;
}

pub trait ReadonlyFooterDataProvider {
    fn get_git_branch(&self) -> Option<String>;
    fn get_available_provider_count(&self) -> f64;
    /// Map insertion-order (JS Map) — entry (key, text).
    fn get_extension_statuses(&self) -> Vec<(String, String)>;
}

// ============================================================================
// path posix minimal (resolve/relative/isAbsolute — domain armed)
// ============================================================================

fn is_absolute(path: &str) -> bool {
    path.starts_with('/')
}

fn resolve_path(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    format!("/{}", segments.join("/"))
}

/// `path.relative(from, to)` posix.
fn relative_path(from: &str, to: &str) -> String {
    let from_resolved = resolve_path(from);
    let to_resolved = resolve_path(to);
    let from_segments: Vec<&str> = from_resolved.trim_start_matches('/').split('/').filter(|s| !s.is_empty()).collect();
    let to_segments: Vec<&str> = to_resolved.trim_start_matches('/').split('/').filter(|s| !s.is_empty()).collect();
    let mut common = 0usize;
    while common < from_segments.len()
        && common < to_segments.len()
        && from_segments[common] == to_segments[common]
    {
        common += 1;
    }
    let mut parts: Vec<String> = Vec::new();
    for _ in common..from_segments.len() {
        parts.push("..".to_string());
    }
    for segment in &to_segments[common..] {
        parts.push(segment.to_string());
    }
    if parts.is_empty() {
        return String::new();
    }
    parts.join("/")
}

fn js_to_fixed(x: f64, n: usize) -> String {
    if x.is_nan() || x.is_infinite() || x.abs() >= 1e21 {
        return js_semantics::js_number_to_string(x);
    }
    let factor = 10f64.powi(n as i32);
    let scaled = x.abs() * factor;
    let rounded = (scaled + 0.5).floor() as u128;
    let digits = rounded.to_string();
    let formatted = if n == 0 {
        digits
    } else if digits.len() <= n {
        format!("0.{}{}", "0".repeat(n - digits.len()), digits)
    } else {
        let (head, tail) = digits.split_at(digits.len() - n);
        format!("{head}.{tail}")
    };
    if x < 0.0 && rounded != 0 {
        format!("-{formatted}")
    } else {
        formatted
    }
}

fn lenient_usage(value: &serde_json::Value) -> pi_ai::types::Usage {
    let f = |key: &str| value.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0);
    pi_ai::types::Usage {
        input: f("input"),
        output: f("output"),
        cache_read: f("cacheRead"),
        cache_write: f("cacheWrite"),
        cache_write_1h: None,
        reasoning: None,
        total_tokens: value
            .get("totalTokens")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        cost: pi_ai::types::UsageCost {
            input: 0.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write: 0.0,
            total: value
                .get("cost")
                .and_then(|c| c.get("total"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            total_from_provider: None,
        },
    }
}

pub fn sanitize_status_text(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c == '\r' || c == '\n' || c == '\t' {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    // replace(/ +/g, " ") + trim
    let mut collapsed = String::new();
    let mut prev_space = false;
    for c in out.chars() {
        if c == ' ' {
            if !prev_space {
                collapsed.push(' ');
            }
            prev_space = true;
        } else {
            collapsed.push(c);
            prev_space = false;
        }
    }
    collapsed.trim().to_string()
}

/// `formatTokens(count)` — 999 → "999", 9.9k, 999k, 9.9M, 999M.
pub fn format_tokens(count: f64) -> String {
    if count < 1000.0 {
        return js_semantics::js_number_to_string(count);
    }
    if count < 10000.0 {
        return format!("{}k", js_to_fixed(count / 1000.0, 1));
    }
    if count < 1000000.0 {
        return format!("{}k", ((count / 1000.0) + 0.5).floor() as i64);
    }
    if count < 10000000.0 {
        return format!("{}M", js_to_fixed(count / 1000000.0, 1));
    }
    format!("{}M", ((count / 1000000.0) + 0.5).floor() as i64)
}

/// `formatCwdForFooter(cwd, home)`.
pub fn format_cwd_for_footer(cwd: &str, home: Option<&str>) -> String {
    let Some(home) = home.filter(|h| !h.is_empty()) else { return cwd.to_string() };
    let resolved_cwd = resolve_path(cwd);
    let resolved_home = resolve_path(home);
    let relative_to_home = relative_path(&resolved_home, &resolved_cwd);
    let is_inside_home = relative_to_home.is_empty()
        || (relative_to_home != ".." && !relative_to_home.starts_with("../") && !is_absolute(&relative_to_home));
    if !is_inside_home {
        return cwd.to_string();
    }
    if relative_to_home.is_empty() {
        "~".to_string()
    } else {
        format!("~/{relative_to_home}")
    }
}

// ============================================================================
// FooterComponent
// ============================================================================

struct SessionStats {
    session_id: String,
    leaf_id: Option<String>,
    entry_count: f64,
    limits_model_key: String,
    usage_totals: UsageTotals,
    latest_cache_hit_rate: Option<f64>,
    context_usage: Option<ContextUsage>,
}

pub struct FooterComponent {
    auto_compact_enabled: bool,
    footer_data: Rc<dyn ReadonlyFooterDataProvider>,
    session_stats: Option<SessionStats>,
}

impl FooterComponent {
    pub fn new(_session: (), footer_data: Rc<dyn ReadonlyFooterDataProvider>) -> Self {
        Self { auto_compact_enabled: true, footer_data, session_stats: None }
    }

    /// `setAutoCompactEnabled(enabled)`.
    pub fn set_auto_compact_enabled(&mut self, enabled: bool) {
        self.auto_compact_enabled = enabled;
    }

    pub fn invalidate(&self) {}

    pub fn dispose(&self) {}

    /// `getSessionStats()` — usage totals + cache hit + context usage.
    fn get_session_stats(
        &mut self,
        session: &dyn FooterSessionView,
        limits_model_key: &str,
    ) -> SessionStats {
        let entry_count = session.get_entry_count();
        let session_id = session.get_session_id();
        let leaf_id = session.get_leaf_id();
        if let Some(cached) = &self.session_stats {
            if cached.session_id == session_id
                && cached.leaf_id == leaf_id
                && cached.entry_count == entry_count
                && cached.limits_model_key == limits_model_key
            {
                return SessionStats {
                    session_id: cached.session_id.clone(),
                    leaf_id: cached.leaf_id.clone(),
                    entry_count: cached.entry_count,
                    limits_model_key: cached.limits_model_key.clone(),
                    usage_totals: cached.usage_totals.clone(),
                    latest_cache_hit_rate: cached.latest_cache_hit_rate,
                    context_usage: cached.context_usage,
                };
            }
        }

        let mut usage_totals = create_usage_totals();
        let mut latest_cache_hit_rate: Option<f64> = None;
        for entry in session.get_entries() {
            let entry_type = entry.get("type").and_then(|t| t.as_str()).unwrap_or("");
            match entry_type {
                "usage" => {
                    if let Some(usage) = entry.get("usage") {
                        add_usage_to_totals(&mut usage_totals, &lenient_usage(usage));
                    }
                }
                "message" => {
                    let message = entry.get("message");
                    let role = message.and_then(|m| m.get("role")).and_then(|r| r.as_str());
                    match role {
                        Some("assistant") => {
                            if let Some(usage) = message.and_then(|m| m.get("usage")) {
                                let parsed = lenient_usage(usage);
                                let latest_prompt_tokens =
                                    parsed.input + parsed.cache_read + parsed.cache_write;
                                latest_cache_hit_rate = if latest_prompt_tokens > 0.0 {
                                    Some(parsed.cache_read / latest_prompt_tokens * 100.0)
                                } else {
                                    None
                                };
                                add_usage_to_totals(&mut usage_totals, &parsed);
                            }
                        }
                        Some("toolResult") => {
                            if let Some(usage) = message.and_then(|m| m.get("usage")) {
                                add_usage_to_totals(&mut usage_totals, &lenient_usage(usage));
                            }
                        }
                        _ => {}
                    }
                }
                "branch_summary" | "compaction" => {
                    if let Some(usage) = entry.get("usage") {
                        add_usage_to_totals(&mut usage_totals, &lenient_usage(usage));
                    }
                }
                _ => {}
            }
        }
        let context_usage = session.get_context_usage();
        let stats = SessionStats {
            session_id,
            leaf_id,
            entry_count,
            limits_model_key: limits_model_key.to_string(),
            usage_totals,
            latest_cache_hit_rate,
            context_usage,
        };
        self.session_stats = Some(SessionStats {
            session_id: stats.session_id.clone(),
            leaf_id: stats.leaf_id.clone(),
            entry_count: stats.entry_count,
            limits_model_key: stats.limits_model_key.clone(),
            usage_totals: stats.usage_totals.clone(),
            latest_cache_hit_rate: stats.latest_cache_hit_rate,
            context_usage: stats.context_usage,
        });
        stats
    }

    pub fn render(
        &mut self,
        width: f64,
        session: &dyn FooterSessionView,
        theme: &Arc<Theme>,
        env_home: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let limits_model_key = session
            .routed_model()
            .map(|(model, _)| model.id.unwrap_or_default())
            .or_else(|| session.state_model().map(|m| m.id.unwrap_or_default()))
            .unwrap_or_default();
        let stats = self.get_session_stats(session, &limits_model_key);
        let usage_totals = &stats.usage_totals;
        let latest_cache_hit_rate = stats.latest_cache_hit_rate;
        let context_usage = stats.context_usage;

        let state_model = session.state_model();
        let context_window = context_usage
            .map(|c| c.context_window)
            .or_else(|| state_model.as_ref().and_then(|m| m.context_window))
            .unwrap_or(0.0);
        let context_percent_value = context_usage
            .map(|c| c.percent)
            .unwrap_or(Some(0.0))
            .unwrap_or(0.0);
        let context_percent = match context_usage {
            None => js_to_fixed(0.0, 1),
            Some(c) => match c.percent {
                Some(_) => js_to_fixed(context_percent_value, 1),
                None => "?".to_string(),
            },
        };

        // pwd + ~
        let mut pwd = format_cwd_for_footer(&session.get_cwd(), env_home);
        if let Some(branch) = self.footer_data.get_git_branch() {
            pwd = format!("{pwd} ({branch})");
        }
        if let Some(session_name) = session.get_session_name() {
            pwd = format!("{pwd} • {session_name}");
        }

        // Stats parts
        let mut stats_parts: Vec<String> = Vec::new();
        if usage_totals.input != 0.0 {
            stats_parts.push(format!("↑{}", format_tokens(usage_totals.input)));
        }
        if usage_totals.output != 0.0 {
            stats_parts.push(format!("↓{}", format_tokens(usage_totals.output)));
        }
        if usage_totals.cache_read != 0.0 {
            stats_parts.push(format!("R{}", format_tokens(usage_totals.cache_read)));
        }
        if usage_totals.cache_write != 0.0 {
            stats_parts.push(format!("W{}", format_tokens(usage_totals.cache_write)));
        }
        if (usage_totals.cache_read > 0.0 || usage_totals.cache_write > 0.0) && latest_cache_hit_rate.is_some() {
            stats_parts.push(format!("CH{}%", js_to_fixed(latest_cache_hit_rate.unwrap(), 1)));
        }

        let using_subscription = match &state_model {
            Some(model) => {
                model.provider.as_deref() == Some("kimi-coding")
                    || model
                        .provider
                        .as_deref()
                        .map(|p| session.is_using_subscription(p))
                        .unwrap_or(false)
            }
            None => false,
        };
        if usage_totals.cost != 0.0 || using_subscription {
            let cost_str = format!(
                "${}{}",
                js_to_fixed(usage_totals.cost, 3),
                if using_subscription { " (sub)" } else { "" }
            );
            stats_parts.push(cost_str);
        }

        // Context percent colorize
        let auto_indicator = if self.auto_compact_enabled { " (auto)" } else { "" };
        let context_percent_display = if context_percent == "?" {
            format!("?/{}{auto_indicator}", format_tokens(context_window))
        } else {
            format!("{context_percent}%/{}{auto_indicator}", format_tokens(context_window))
        };
        let context_percent_str = if context_percent_value > 90.0 {
            theme.fg("error", &context_percent_display)?
        } else if context_percent_value > 70.0 {
            theme.fg("warning", &context_percent_display)?
        } else {
            context_percent_display
        };
        stats_parts.push(context_percent_str);

        let mut stats_left = stats_parts.join(" ");

        // Model name + thinking level
        let model_name = state_model
            .as_ref()
            .and_then(|m| m.id.clone())
            .unwrap_or_else(|| "no-model".to_string());
        let mut stats_left_width = visible_width(&stats_left) as f64;
        if stats_left_width > width {
            stats_left = truncate_to_width(&stats_left, width, "...", false);
            stats_left_width = visible_width(&stats_left) as f64;
        }
        let min_padding = 2.0;

        let mut right_side_without_provider = model_name.clone();
        if state_model.as_ref().map(|m| m.reasoning).unwrap_or(false) {
            let thinking_level = session.thinking_level().unwrap_or_else(|| "off".to_string());
            right_side_without_provider = if thinking_level == "off" {
                format!("{model_name} • thinking off")
            } else {
                format!("{model_name} • {thinking_level}")
            };
        }
        if let Some((routed_model, routed_level)) = session.routed_model() {
            let level = routed_level
                .map(|l| format!(" • {l}"))
                .unwrap_or_default();
            right_side_without_provider +=
                &format!(" → {}{}", routed_model.id.unwrap_or_default(), level);
        }

        let mut right_side = right_side_without_provider.clone();
        if self.footer_data.get_available_provider_count() > 1.0 {
            if let Some(model) = &state_model {
                if let Some(provider) = &model.provider {
                    let candidate = format!("({provider}) {right_side_without_provider}");
                    if stats_left_width + min_padding + visible_width(&candidate) as f64 > width {
                    } else {
                        right_side = candidate;
                    }
                }
            }
        }

        let right_side_width = visible_width(&right_side) as f64;
        let total_needed = stats_left_width + min_padding + right_side_width;

        let stats_line = if total_needed <= width {
            let padding = " ".repeat((width - stats_left_width - right_side_width) as usize);
            format!("{stats_left}{padding}{right_side}")
        } else {
            let available_for_right = width - stats_left_width - min_padding;
            if available_for_right > 0.0 {
                let truncated_right = truncate_to_width(&right_side, available_for_right, "", false);
                let truncated_right_width = visible_width(&truncated_right) as f64;
                let padding = " ".repeat(
                    ((width - stats_left_width - truncated_right_width).max(0.0)) as usize,
                );
                format!("{stats_left}{padding}{truncated_right}")
            } else {
                stats_left.clone()
            }
        };

        let dim_stats_left = theme.fg("dim", &stats_left)?;
        let remainder = stats_line[stats_left.len()..].to_string();
        let dim_remainder = theme.fg("dim", &remainder)?;

        let ellipsis = theme.fg("dim", "...")?;
        let pwd_line = truncate_to_width(&theme.fg("dim", &pwd)?, width, &ellipsis, false);
        let mut lines = vec![pwd_line, format!("{dim_stats_left}{dim_remainder}")];

        let extension_statuses = self.footer_data.get_extension_statuses();
        if !extension_statuses.is_empty() {
            let mut sorted: Vec<(String, String)> = extension_statuses;
            sorted.sort_by(|a, b| pi_tui::autocomplete::js_locale_compare(&a.0, &b.0));
            let status_line = sorted
                .iter()
                .map(|(_, text)| sanitize_status_text(text))
                .collect::<Vec<_>>()
                .join(" ");
            lines.push(truncate_to_width(&status_line, width, &ellipsis, false));
        }

        Ok(lines)
    }
}

impl TuiComponent for FooterComponent {
    fn component_id(&self) -> &str {
        "footer"
    }
    fn render(&mut self, _width: f64) -> Result<Vec<String>, String> {
        Err("footer: render via FooterComponent::render(session, theme)".to_string())
    }
    fn invalidate(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interactive::theme::get_theme_by_name;

    struct DummySession {
        cwd: String,
    }

    impl FooterSessionView for DummySession {
        fn state_model(&self) -> Option<FooterModelSnapshot> {
            None
        }
        fn thinking_level(&self) -> Option<String> {
            None
        }
        fn routed_model(&self) -> Option<(FooterModelSnapshot, Option<String>)> {
            None
        }
        fn get_entry_count(&self) -> f64 {
            0.0
        }
        fn get_session_id(&self) -> String {
            "s1".to_string()
        }
        fn get_leaf_id(&self) -> Option<String> {
            None
        }
        fn get_entries(&self) -> Vec<serde_json::Value> {
            Vec::new()
        }
        fn get_cwd(&self) -> String {
            self.cwd.clone()
        }
        fn get_session_name(&self) -> Option<String> {
            None
        }
        fn get_context_usage(&self) -> Option<ContextUsage> {
            None
        }
        fn is_using_subscription(&self, _provider: &str) -> bool {
            false
        }
    }

    struct DummyFooterData {
        statuses: Vec<(String, String)>,
    }

    impl ReadonlyFooterDataProvider for DummyFooterData {
        fn get_git_branch(&self) -> Option<String> {
            None
        }
        fn get_available_provider_count(&self) -> f64 {
            1.0
        }
        fn get_extension_statuses(&self) -> Vec<(String, String)> {
            self.statuses.clone()
        }
    }

    #[test]
    fn format_tokens_uses_js_to_fixed_round_half_up() {
        assert_eq!(format_tokens(999.0), "999");
        assert_eq!(format_tokens(1250.0), "1.3k");
        assert_eq!(format_tokens(1350.0), "1.4k");
        assert_eq!(format_tokens(10500.0), "11k");
        assert_eq!(format_tokens(1250000.0), "1.3M");
        assert_eq!(format_tokens(10500000.0), "11M");
    }

    #[test]
    fn format_cwd_for_footer_home_exact_is_tilde() {
        assert_eq!(format_cwd_for_footer("/home/u", Some("/home/u")), "~");
        assert_eq!(format_cwd_for_footer("/home/u/", Some("/home/u")), "~");
        assert_eq!(format_cwd_for_footer("/home/u/proj", Some("/home/u")), "~/proj");
        assert_eq!(format_cwd_for_footer("/tmp", Some("/home/u")), "/tmp");
        assert_eq!(format_cwd_for_footer("/home/u", None), "/home/u");
        assert_eq!(format_cwd_for_footer("/home/u", Some("")), "/home/u");
    }

    #[test]
    fn footer_extension_statuses_sorted_with_js_locale_compare() {
        let theme = get_theme_by_name("dark").expect("builtin dark theme");
        let data = Rc::new(DummyFooterData {
            statuses: vec![
                ("b".to_string(), "third".to_string()),
                ("A".to_string(), "upper".to_string()),
                ("a".to_string(), "lower".to_string()),
            ],
        });
        let mut footer = FooterComponent::new((), data);
        let session = DummySession {
            cwd: "/home/u".to_string(),
        };
        let lines = footer
            .render(80.0, &session, &theme, Some("/home/u"))
            .expect("render ok");
        assert_eq!(lines[2], "lower upper third");

        let mixed = Rc::new(DummyFooterData {
            statuses: vec![
                ("Ext2".to_string(), "E2".to_string()),
                ("ext10".to_string(), "e10".to_string()),
                ("ext2".to_string(), "e2".to_string()),
                ("0a".to_string(), "zero".to_string()),
            ],
        });
        let mut footer2 = FooterComponent::new((), mixed);
        let lines2 = footer2
            .render(80.0, &session, &theme, Some("/home/u"))
            .expect("render ok");
        assert_eq!(lines2[2], "zero e10 e2 E2");
    }
}
