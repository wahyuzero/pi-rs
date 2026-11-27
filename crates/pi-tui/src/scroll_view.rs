use crate::component::Component;
use crate::layout::LayoutComponent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarMode {
    Hidden,
    Auto,
    Always,
}

pub const SCROLLBAR_THUMB_STYLE_DEFAULT: &str = "\x1b[37m{}\x1b[39m";
pub const SCROLLBAR_TRACK_STYLE_DEFAULT: &str = "\x1b[90m{}\x1b[39m";

pub struct ScrollView {
    pub child: LayoutComponent,
    pub follow_end: bool,
    pub primary: bool,
    pub overscroll: Overscroll,
    pub scrollbar: ScrollbarMode,
    pub scrollbar_hide_delay_ms: f64,
    current_scroll_top: f64,
    content_height: f64,
    current_viewport_height: f64,
    following_end: bool,
    follow_suppressed_at_end: bool,
    transient_scrollbar_visible: bool,
    scrollbar_active: bool,
    has_render_callback: bool,
    pending_request_render: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overscroll {
    Chain,
    Contain,
}

impl ScrollView {
    pub fn new(child: LayoutComponent, options: &serde_json::Value) -> Result<Self, String> {
        let obj = options.as_object();
        let get_bool = |key: &str| -> Result<Option<bool>, String> {
            match obj.and_then(|o| o.get(key)) {
                None | Some(serde_json::Value::Null) => Ok(None),
                Some(v @ serde_json::Value::Bool(_)) => Ok(v.as_bool()),
                Some(_) => Err("invalid input for layout.renderFrame".to_string()),
            }
        };
        if let Some(axis) = obj.and_then(|o| o.get("axis")) {
            let Some(axis) = axis.as_str() else {
                return Err("invalid input for layout.renderFrame".to_string());
            };
            // `if (options.axis !== undefined && options.axis !== "vertical") throw`
            if axis != "vertical" {
                return Err(format!("Unsupported ScrollView axis: {axis}"));
            }
        }
        let follow_end = obj.and_then(|o| o.get("follow")).and_then(serde_json::Value::as_str) == Some("end");
        let scrollbar = match obj.and_then(|o| o.get("scrollbar")) {
            None | Some(serde_json::Value::Null) => ScrollbarMode::Hidden,
            Some(serde_json::Value::String(s)) => match s.as_str() {
                "auto" => ScrollbarMode::Auto,
                "always" => ScrollbarMode::Always,
                _ => ScrollbarMode::Hidden,
            },
            Some(_) => ScrollbarMode::Hidden,
        };
        let hide_delay = match obj.and_then(|o| o.get("scrollbarHideDelayMs")) {
            None | Some(serde_json::Value::Null) => 1000.0,
            Some(v) => v.as_f64().ok_or_else(|| "invalid input for layout.renderFrame".to_string())?,
        };
        Ok(Self {
            child,
            follow_end,
            primary: get_bool("primary")?.unwrap_or(false),
            overscroll: if obj.and_then(|o| o.get("overscroll")).and_then(serde_json::Value::as_str) == Some("contain") {
                Overscroll::Contain
            } else {
                Overscroll::Chain
            },
            scrollbar,
            scrollbar_hide_delay_ms: hide_delay.floor().max(0.0),
            current_scroll_top: 0.0,
            content_height: 0.0,
            current_viewport_height: 0.0,
            following_end: follow_end,
            follow_suppressed_at_end: false,
            transient_scrollbar_visible: false,
            scrollbar_active: false,
            has_render_callback: false,
            pending_request_render: false,
        })
    }

    pub fn has_render_callback(&self) -> bool {
        self.has_render_callback
    }

    pub fn take_pending_request_render(&mut self) -> bool {
        std::mem::take(&mut self.pending_request_render)
    }

    fn request_render_callback(&mut self) {
        if self.has_render_callback {
            self.pending_request_render = true;
        }
    }

    /// `get scrollTop()`.
    pub fn scroll_top(&self) -> f64 {
        self.current_scroll_top
    }

    /// `get isFollowingEnd()`.
    pub fn is_following_end(&self) -> bool {
        self.following_end
    }

    /// `get viewportHeight()`.
    pub fn viewport_height(&self) -> f64 {
        self.current_viewport_height
    }

    /// `get isScrollbarVisible()`.
    pub fn is_scrollbar_visible(&self) -> bool {
        if self.scrollbar == ScrollbarMode::Always {
            return self.current_viewport_height > 0.0;
        }
        self.scrollbar == ScrollbarMode::Auto
            && self.content_height > self.current_viewport_height
            && self.transient_scrollbar_visible
    }

    /// `get isScrollbarActive()`.
    pub fn is_scrollbar_active(&self) -> bool {
        self.scrollbar_active
    }

    pub fn get_content_width(&self, width: f64) -> f64 {
        if self.scrollbar == ScrollbarMode::Always && width > 1.0 {
            width - 1.0
        } else {
            width
        }
    }

    fn mark_scrollbar_activity(&mut self) {
        if self.scrollbar != ScrollbarMode::Auto || self.content_height <= self.current_viewport_height {
            return;
        }
        self.transient_scrollbar_visible = true;
        let _ = self.scrollbar_hide_delay_ms; // timer — timing (dok header)
    }

    fn hide_transient_scrollbar(&mut self) {
        self.transient_scrollbar_visible = false;
    }

    /// `setScrollbarActive(active)`.
    pub fn set_scrollbar_active(&mut self, active: bool) {
        if active == self.scrollbar_active {
            return;
        }
        self.scrollbar_active = active;
        self.mark_scrollbar_activity();
        self.request_render_callback();
    }

    pub fn scroll_to(&mut self, scroll_top: f64, disable_follow: bool) {
        let requested = if scroll_top.is_finite() { js_trunc(scroll_top) } else { self.current_scroll_top };
        let max_scroll_top = 0.0f64.max(self.content_height - self.current_viewport_height);
        let next = 0.0f64.max(max_scroll_top.min(requested));
        let next_follow_suppressed_at_end = disable_follow && next == max_scroll_top;
        let next_following_end = !next_follow_suppressed_at_end && self.follow_end && next == max_scroll_top;
        if next == self.current_scroll_top
            && next_following_end == self.following_end
            && next_follow_suppressed_at_end == self.follow_suppressed_at_end
        {
            return;
        }
        let moved = next != self.current_scroll_top;
        self.current_scroll_top = next;
        self.following_end = next_following_end;
        self.follow_suppressed_at_end = next_follow_suppressed_at_end;
        if moved {
            self.mark_scrollbar_activity();
        }
        self.request_render_callback();
    }

    pub fn scroll_by(&mut self, lines: f64) -> f64 {
        let requested = if lines.is_finite() { js_trunc(lines) } else { 0.0 };
        if requested == 0.0 {
            return 0.0;
        }
        let max_scroll_top = 0.0f64.max(self.content_height - self.current_viewport_height);
        let start = if self.following_end { max_scroll_top } else { self.current_scroll_top };
        let next = 0.0f64.max(max_scroll_top.min(start + requested));
        let moved = next - start;
        let was_following_end = self.following_end;
        self.current_scroll_top = next;
        self.following_end = self.follow_end && next == max_scroll_top;
        self.follow_suppressed_at_end = false;
        let _ = was_following_end;
        if moved != 0.0 {
            self.mark_scrollbar_activity();
        }
        if moved != 0.0 || self.following_end != was_following_end {
            self.request_render_callback();
        }
        requested - moved
    }

    /// `scrollToStart()`.
    pub fn scroll_to_start(&mut self) {
        let changed = self.current_scroll_top != 0.0
            || self.following_end != (self.follow_end && self.content_height <= self.current_viewport_height);
        self.current_scroll_top = 0.0;
        self.following_end = self.follow_end && self.content_height <= self.current_viewport_height;
        self.follow_suppressed_at_end = false;
        if changed {
            self.mark_scrollbar_activity();
            self.request_render_callback();
        }
    }

    /// `scrollToEnd()`.
    pub fn scroll_to_end(&mut self) {
        let next = 0.0f64.max(self.content_height - self.current_viewport_height);
        let changed = self.current_scroll_top != next || self.following_end != self.follow_end;
        self.current_scroll_top = next;
        self.following_end = self.follow_end;
        self.follow_suppressed_at_end = false;
        if changed {
            self.mark_scrollbar_activity();
            self.request_render_callback();
        }
    }

    pub fn update_layout(&mut self, content_height: f64, viewport_height: f64) {
        self.has_render_callback = true;
        self.content_height = content_height.floor().max(0.0);
        self.current_viewport_height = viewport_height.floor().max(0.0);
        let max_scroll_top = 0.0f64.max(self.content_height - self.current_viewport_height);
        if self.following_end {
            self.current_scroll_top = max_scroll_top;
        } else {
            self.current_scroll_top = 0.0f64.max(max_scroll_top.min(self.current_scroll_top));
        }
        if self.current_scroll_top < max_scroll_top {
            self.follow_suppressed_at_end = false;
        }
        if self.follow_end && self.current_scroll_top == max_scroll_top && !self.follow_suppressed_at_end {
            self.following_end = true;
        }
        if self.content_height <= self.current_viewport_height {
            self.hide_transient_scrollbar();
        }
    }

    pub fn render_scroll(&mut self, width: f64) -> Result<Vec<String>, String> {
        let content_width = self.get_content_width(width);
        let lines = self.child.render(content_width)?;
        if content_width == width {
            Ok(lines)
        } else {
            Ok(lines.into_iter().map(|line| format!("{line} ")).collect())
        }
    }

    pub(crate) fn content_height_snapshot(&self) -> f64 {
        self.content_height
    }

    #[cfg(test)]
    pub(crate) fn state_snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "scrollTop": self.current_scroll_top,
            "contentHeight": self.content_height,
            "viewportHeight": self.current_viewport_height,
            "followingEnd": self.following_end,
            "followSuppressedAtEnd": self.follow_suppressed_at_end,
            "scrollbarVisible": self.is_scrollbar_visible(),
            "scrollbarActive": self.scrollbar_active,
        })
    }
}

fn js_trunc(value: f64) -> f64 {
    if value >= 0.0 {
        value.floor()
    } else {
        value.ceil()
    }
}
