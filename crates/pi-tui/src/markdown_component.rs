use crate::component::Component;
use crate::markdown_lexer::{lex, trim_partial_closing_fences, ListStart, Token};
use crate::terminal_image;
use crate::utils::{
    apply_background_to_line, js_loop_count, js_repeat_checked, js_repeat_count,
    visible_width, wrap_text_with_ansi,
};
use js_semantics::js_trim;
use std::sync::Arc;

type StyleFn = Arc<dyn Fn(&str) -> String + Send + Sync>;

#[derive(Clone, Default)]
pub struct DefaultTextStyle {
    pub color: Option<StyleFn>,
    pub bg_color: Option<StyleFn>,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub underline: bool,
}

#[derive(Clone)]
pub struct MarkdownTheme {
    pub heading: StyleFn,
    pub link: StyleFn,
    pub link_url: StyleFn,
    pub code: StyleFn,
    pub code_block: StyleFn,
    pub code_block_border: StyleFn,
    pub quote: StyleFn,
    pub quote_border: StyleFn,
    pub hr: StyleFn,
    pub list_bullet: StyleFn,
    pub bold: StyleFn,
    pub italic: StyleFn,
    pub strikethrough: StyleFn,
    pub underline: StyleFn,
    pub code_block_indent: Option<String>,
}

pub type MarkdownTransformFn = Arc<dyn Fn(&str, f64) -> String + Send + Sync>;

#[derive(Clone, Default)]
pub struct MarkdownOptions {
    pub preserve_ordered_list_markers: bool,
    pub preserve_backslash_escapes: bool,
    pub render_latex: bool,
    /// `options.transform?.(text, contentWidth) ?? text` (markdown.ts:311).
    pub transform: Option<MarkdownTransformFn>,
}

pub fn theme_preset(name: &str) -> Result<MarkdownTheme, String> {
    let id: StyleFn = Arc::new(|t: &str| t.to_string());
    let wrap = |open: &str| -> StyleFn {
        let open = open.to_string();
        Arc::new(move |t: &str| format!("{open}{t}\x1b[0m"))
    };
    match name {
        "plain" => Ok(MarkdownTheme {
            heading: id.clone(),
            link: id.clone(),
            link_url: id.clone(),
            code: id.clone(),
            code_block: id.clone(),
            code_block_border: id.clone(),
            quote: id.clone(),
            quote_border: id.clone(),
            hr: id.clone(),
            list_bullet: id.clone(),
            bold: id.clone(),
            italic: id.clone(),
            strikethrough: id.clone(),
            underline: id,
            code_block_indent: None,
        }),
        "ansi" => Ok(MarkdownTheme {
            heading: wrap("\x1b[95m"),
            link: wrap("\x1b[94m"),
            link_url: wrap("\x1b[90m"),
            code: wrap("\x1b[36m"),
            code_block: wrap("\x1b[32m"),
            code_block_border: wrap("\x1b[90m"),
            quote: wrap("\x1b[2m"),
            quote_border: wrap("\x1b[90m"),
            hr: wrap("\x1b[90m"),
            list_bullet: wrap("\x1b[33m"),
            bold: wrap("\x1b[1m"),
            italic: wrap("\x1b[3m"),
            strikethrough: wrap("\x1b[9m"),
            underline: wrap("\x1b[4m"),
            code_block_indent: None,
        }),
        _ => Err(format!("invalid input for theme preset {name:?}")),
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MarkdownStyleSpec {
    pub color: bool,
    pub bg_color: bool,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub underline: bool,
}

pub fn style_preset(style: &MarkdownStyleSpec) -> DefaultTextStyle {
    DefaultTextStyle {
        color: if style.color {
            Some(Arc::new(|t: &str| format!("\x1b[31m{t}\x1b[39m")) as StyleFn)
        } else {
            None
        },
        bg_color: if style.bg_color {
            Some(Arc::new(|t: &str| format!("\x1b[41m{t}\x1b[49m")) as StyleFn)
        } else {
            None
        },
        bold: style.bold,
        italic: style.italic,
        strikethrough: style.strikethrough,
        underline: style.underline,
    }
}

struct InlineStyleContext {
    apply_text: StyleFn,
    style_prefix: String,
}

pub struct Markdown {
    pub text: String,
    pub padding_x: f64,
    pub padding_y: f64,
    pub default_text_style: Option<DefaultTextStyle>,
    pub theme: MarkdownTheme,
    pub options: MarkdownOptions,
}

impl Markdown {
    pub fn new(
        text: String,
        padding_x: f64,
        padding_y: f64,
        theme: MarkdownTheme,
        default_text_style: Option<DefaultTextStyle>,
        options: MarkdownOptions,
    ) -> Markdown {
        Markdown {
            text,
            padding_x,
            padding_y,
            default_text_style,
            theme,
            options,
        }
    }

    pub fn set_text(&mut self, text: String) {
        self.text = text;
        self.invalidate();
    }

    fn apply_default_style(&self, text: &str) -> String {
        let Some(style) = &self.default_text_style else {
            return text.to_string();
        };
        let mut styled = text.to_string();
        if let Some(color) = &style.color {
            styled = color(&styled);
        }
        if style.bold {
            styled = (self.theme.bold)(&styled);
        }
        if style.italic {
            styled = (self.theme.italic)(&styled);
        }
        if style.strikethrough {
            styled = (self.theme.strikethrough)(&styled);
        }
        if style.underline {
            styled = (self.theme.underline)(&styled);
        }
        styled
    }

    fn get_default_style_prefix(&mut self) -> String {
        let Some(style) = self.default_text_style.clone() else {
            return String::new();
        };
        let sentinel = "\u{0000}";
        let mut styled = sentinel.to_string();
        if let Some(color) = &style.color {
            styled = color(&styled);
        }
        if style.bold {
            styled = (self.theme.bold)(&styled);
        }
        if style.italic {
            styled = (self.theme.italic)(&styled);
        }
        if style.strikethrough {
            styled = (self.theme.strikethrough)(&styled);
        }
        if style.underline {
            styled = (self.theme.underline)(&styled);
        }
        sentinel_prefix(&styled)
    }

    fn get_style_prefix(&self, f: &StyleFn) -> String {
        let sentinel = "\u{0000}";
        let styled = f(sentinel);
        sentinel_prefix(&styled)
    }

    fn get_default_inline_style_context(&mut self) -> InlineStyleContext {
        let f: StyleFn = Arc::new(|t: &str| t.to_string());
        let _ = f;
        let prefix = self.get_default_style_prefix();
        let style = self.default_text_style.clone();
        let bold = self.theme.bold.clone();
        let italic = self.theme.italic.clone();
        let strike = self.theme.strikethrough.clone();
        let underline = self.theme.underline.clone();
        let apply: StyleFn = Arc::new(move |t: &str| {
            let Some(style) = &style else { return t.to_string() };
            let mut styled = t.to_string();
            if let Some(color) = &style.color {
                styled = color(&styled);
            }
            if style.bold {
                styled = bold(&styled);
            }
            if style.italic {
                styled = italic(&styled);
            }
            if style.strikethrough {
                styled = strike(&styled);
            }
            if style.underline {
                styled = underline(&styled);
            }
            styled
        });
        InlineStyleContext {
            apply_text: apply,
            style_prefix: prefix,
        }
    }

    fn render_token(
        &mut self,
        token: &Token,
        width: f64,
        next_token_type: Option<&str>,
        style_context: Option<&InlineStyleContext>,
    ) -> Result<Vec<String>, String> {
        let mut lines: Vec<String> = Vec::new();
        match token.kind.as_str() {
            "heading" => {
                let heading_level = token.depth.unwrap_or(0.0);
                let hashes = js_repeat_checked(heading_level)?;
                let heading_prefix = format!("{} ", "#".repeat(hashes));
                let h1 = self.theme.heading.clone();
                let bold = self.theme.bold.clone();
                let underline = self.theme.underline.clone();
                let heading_style_fn: StyleFn = if heading_level == 1.0 {
                    Arc::new(move |t: &str| h1(&bold(&underline(t))))
                } else {
                    Arc::new(move |t: &str| h1(&bold(t)))
                };
                let heading_style_context = InlineStyleContext {
                    apply_text: heading_style_fn.clone(),
                    style_prefix: self.get_style_prefix(&heading_style_fn),
                };
                let empty: Vec<Token> = Vec::new();
                let tokens = token.tokens.as_ref().unwrap_or(&empty);
                let heading_text =
                    self.render_inline_tokens(tokens, Some(&heading_style_context))?;
                let styled_heading = if heading_level >= 3.0 {
                    format!("{}{}", heading_style_fn(&heading_prefix), heading_text)
                } else {
                    heading_text
                };
                lines.push(styled_heading);
                if let Some(nt) = next_token_type {
                    if nt != "space" {
                        lines.push(String::new());
                    }
                }
            }
            "paragraph" => {
                let empty: Vec<Token> = Vec::new();
                let tokens = token.tokens.as_ref().unwrap_or(&empty);
                let paragraph_text = self.render_inline_tokens(tokens, style_context)?;
                lines.push(paragraph_text);
                if let Some(nt) = next_token_type {
                    if nt != "list" && nt != "space" {
                        lines.push(String::new());
                    }
                }
            }
            "text" => {
                let tokens = vec![token.clone()];
                lines.push(self.render_inline_tokens(&tokens, style_context)?);
            }
            "latexBlock" => {
                let pending = token.pending.unwrap_or(false);
                let raw = token.raw.clone();
                let rendered = if !pending && self.options.render_latex {
                    match crate::latex::render_latex(&token.text.clone().unwrap_or_default(), true) {
                        Ok(Some(rendered)) => rendered,
                        Ok(None) => raw.trim().to_string(),
                        Err(message) => return Err(message),
                    }
                } else {
                    raw.trim().to_string()
                };
                for line in rendered.split('\n') {
                    lines.push(self.apply_default_style(line));
                }
                if let Some(nt) = next_token_type {
                    if nt != "space" {
                        lines.push(String::new());
                    }
                }
            }
            "code" => {
                let indent = self
                    .theme
                    .code_block_indent
                    .clone()
                    .unwrap_or_else(|| "  ".to_string());
                let lang = token.lang.clone().unwrap_or_default();
                lines.push((self.theme.code_block_border)(&format!("```{lang}")));
                let code_text = token.text.as_deref().unwrap_or("");
                for code_line in code_text.split('\n') {
                    lines.push(format!("{indent}{}", (self.theme.code_block)(code_line)));
                }
                lines.push((self.theme.code_block_border)("```"));
                if let Some(nt) = next_token_type {
                    if nt != "space" {
                        lines.push(String::new());
                    }
                }
            }
            "list" => {
                let list_lines = self.render_list(token, 0.0, width, style_context)?;
                lines.extend(list_lines);
            }
            "table" => {
                let table_lines = self.render_table(token, width, next_token_type, style_context)?;
                lines.extend(table_lines);
            }
            "blockquote" => {
                let quote = self.theme.quote.clone();
                let italic = self.theme.italic.clone();
                let quote_style: StyleFn = Arc::new(move |t: &str| quote(&italic(t)));
                let quote_style_prefix = self.get_style_prefix(&quote_style);
                let prefix_for_reapply = quote_style_prefix.clone();
                let apply_quote_style = move |line: &str| -> String {
                    if prefix_for_reapply.is_empty() {
                        return quote_style(line);
                    }
                    let reapply = line.replace(
                        "\x1b[0m",
                        &format!("\x1b[0m{}", prefix_for_reapply),
                    );
                    quote_style(&reapply)
                };
                if width < 3.0 {
                    let empty: Vec<Token> = Vec::new();
                    let quote_tokens = token.tokens.as_ref().unwrap_or(&empty);
                    for i in 0..quote_tokens.len() {
                        let next = quote_tokens.get(i + 1).map(|t| t.kind.as_str());
                        for line in
                            self.render_token(&quote_tokens[i], width, next, style_context)?
                        {
                            lines.push(line);
                        }
                    }
                    return Ok(lines);
                }
                let quote_content_width = width - 2.0;
                let quote_inline_style_context = InlineStyleContext {
                    apply_text: Arc::new(|t: &str| t.to_string()),
                    style_prefix: quote_style_prefix.clone(),
                };
                let empty: Vec<Token> = Vec::new();
                let quote_tokens = token.tokens.as_ref().unwrap_or(&empty);
                let mut rendered_quote_lines: Vec<String> = Vec::new();
                for i in 0..quote_tokens.len() {
                    let next = quote_tokens.get(i + 1).map(|t| t.kind.as_str());
                    for line in self.render_token(
                        &quote_tokens[i],
                        quote_content_width,
                        next,
                        Some(&quote_inline_style_context),
                    )? {
                        rendered_quote_lines.push(line);
                    }
                }
                while rendered_quote_lines.last().map(|l| l.is_empty()).unwrap_or(false) {
                    rendered_quote_lines.pop();
                }
                for quote_line in &rendered_quote_lines {
                    let styled_line = apply_quote_style(quote_line);
                    for wrapped in wrap_text_with_ansi(&styled_line, quote_content_width) {
                        lines.push(format!(
                            "{}{}",
                            (self.theme.quote_border)("│ "),
                            wrapped
                        ));
                    }
                }
                if let Some(nt) = next_token_type {
                    if nt != "space" {
                        lines.push(String::new());
                    }
                }
            }
            "hr" => {
                let n = js_repeat_checked(width.min(80.0))?;
                lines.push((self.theme.hr)(&"─".repeat(n)));
                if let Some(nt) = next_token_type {
                    if nt != "space" {
                        lines.push(String::new());
                    }
                }
            }
            "html" => {
                lines.push(self.apply_default_style(js_trim(&token.raw)));
            }
            "space" => {
                lines.push(String::new());
            }
            other => {
                if let Some(text) = &token.text {
                    let _ = other;
                    lines.push(text.clone());
                }
            }
        }
        Ok(lines)
    }

    fn render_inline_tokens(
        &mut self,
        tokens: &[Token],
        style_context: Option<&InlineStyleContext>,
    ) -> Result<String, String> {
        let mut result = String::new();
        let resolved = match style_context {
            Some(sc) => InlineStyleContext {
                apply_text: sc.apply_text.clone(),
                style_prefix: sc.style_prefix.clone(),
            },
            None => self.get_default_inline_style_context(),
        };
        let style_prefix = resolved.style_prefix.clone();
        let apply_text = resolved.apply_text.clone();
        for token in tokens {
            match token.kind.as_str() {
                "latex" => {
                    let pending = token.pending.unwrap_or(false);
                    let rendered = if !pending && self.options.render_latex {
                        match crate::latex::render_latex(&token.text.clone().unwrap_or_default(), false) {
                            Ok(Some(rendered)) => rendered,
                            Ok(None) => token.raw.clone(),
                            Err(message) => return Err(message),
                        }
                    } else {
                        token.raw.clone()
                    };
                    result.push_str(&apply_with_newlines(&rendered, &apply_text));
                }
                "escape" => {
                    let content = if self.options.preserve_backslash_escapes {
                        token.raw.clone()
                    } else {
                        token.text.clone().unwrap_or_default()
                    };
                    result.push_str(&apply_with_newlines(&content, &apply_text));
                }
                "text" => {
                    let has_tokens = token.tokens.as_ref().map(|t| !t.is_empty()).unwrap_or(false);
                    if has_tokens {
                        result.push_str(&self.render_inline_tokens(
                            token.tokens.as_ref().expect("tokens"),
                            Some(&resolved),
                        )?);
                    } else {
                        let content = token.text.clone().unwrap_or_default();
                        result.push_str(&apply_with_newlines(&content, &apply_text));
                    }
                }
                "paragraph" => {
                    let empty: Vec<Token> = Vec::new();
                    let tokens = token.tokens.as_ref().unwrap_or(&empty);
                    result.push_str(&self.render_inline_tokens(tokens, Some(&resolved))?);
                }
                "strong" => {
                    let empty: Vec<Token> = Vec::new();
                    let tokens = token.tokens.as_ref().unwrap_or(&empty);
                    let bold_content = self.render_inline_tokens(tokens, Some(&resolved))?;
                    result.push_str(&format!("{}{}", (self.theme.bold)(&bold_content), style_prefix));
                }
                "em" => {
                    let empty: Vec<Token> = Vec::new();
                    let tokens = token.tokens.as_ref().unwrap_or(&empty);
                    let italic_content = self.render_inline_tokens(tokens, Some(&resolved))?;
                    result.push_str(&format!(
                        "{}{}",
                        (self.theme.italic)(&italic_content),
                        style_prefix
                    ));
                }
                "codespan" => {
                    let content = token.text.clone().unwrap_or_default();
                    result.push_str(&format!("{}{}", (self.theme.code)(&content), style_prefix));
                }
                "link" => {
                    let empty: Vec<Token> = Vec::new();
                    let tokens = token.tokens.as_ref().unwrap_or(&empty);
                    let link_text = self.render_inline_tokens(tokens, Some(&resolved))?;
                    let styled_link = (self.theme.link)(&(self.theme.underline)(&link_text));
                    if terminal_image::get_capabilities().hyperlinks {
                        let href = token.href.clone().unwrap_or_default();
                        result.push_str(&format!(
                            "{}{}",
                            terminal_image::hyperlink(&styled_link, &href),
                            style_prefix
                        ));
                    } else {
                        let href = token.href.clone().unwrap_or_default();
                        let href_for_comparison = href
                            .strip_prefix("mailto:")
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| href.clone());
                        let tok_text = token.text.clone().unwrap_or_default();
                        if tok_text == href || tok_text == href_for_comparison {
                            result.push_str(&format!("{}{}", styled_link, style_prefix));
                        } else {
                            result.push_str(&format!(
                                "{}{}{}",
                                styled_link,
                                (self.theme.link_url)(&format!(" ({href})")),
                                style_prefix
                            ));
                        }
                    }
                }
                "br" => {
                    result.push('\n');
                }
                "del" => {
                    let empty: Vec<Token> = Vec::new();
                    let tokens = token.tokens.as_ref().unwrap_or(&empty);
                    let del_content = self.render_inline_tokens(tokens, Some(&resolved))?;
                    result.push_str(&format!(
                        "{}{}",
                        (self.theme.strikethrough)(&del_content),
                        style_prefix
                    ));
                }
                "html" => {
                    let content = token.raw.clone();
                    result.push_str(&apply_with_newlines(&content, &apply_text));
                }
                other => {
                    if let Some(text) = &token.text {
                        let _ = other;
                        result.push_str(&apply_with_newlines(text, &apply_text));
                    }
                }
            }
        }
        while !style_prefix.is_empty() && result.ends_with(&style_prefix) {
            result.truncate(result.len() - style_prefix.len());
        }
        Ok(result)
    }

    fn get_ordered_list_marker(&self, item: &Token) -> Option<String> {
        let raw_units: Vec<u16> = item.raw.encode_utf16().collect();
        let mut i = 0usize;
        while i < raw_units.len() && i < 3 && raw_units[i] == b' ' as u16 {
            i += 1;
        }
        let start = i;
        while i < raw_units.len() && i - start < 9 && (b'0'..=b'9').contains(&(raw_units[i] as u8)) {
            i += 1;
        }
        if i == start || i - start > 9 {
            return None;
        }
        if i >= raw_units.len() || (raw_units[i] != b'.' as u16 && raw_units[i] != b')' as u16) {
            return None;
        }
        let marker_end = i + 1;
        if marker_end >= raw_units.len() || raw_units[marker_end] != b' ' as u16 {
            return None;
        }
        let mut j = marker_end;
        while j < raw_units.len() && (raw_units[j] == b' ' as u16 || raw_units[j] == b'\t' as u16) {
            j += 1;
        }
        if j == marker_end {
            return None;
        }
        Some(format!(
            "{} ",
            String::from_utf16_lossy(&raw_units[start..marker_end])
        ))
    }

    fn get_unordered_list_marker(&self, item: &Token) -> Option<String> {
        // /^(?: {0,3})([-+*])(?:[ \t]+|(?=\r?\n|$))/
        let raw_units: Vec<u16> = item.raw.encode_utf16().collect();
        let mut i = 0usize;
        while i < raw_units.len() && i < 3 && raw_units[i] == b' ' as u16 {
            i += 1;
        }
        if i >= raw_units.len() {
            return None;
        }
        let c = raw_units[i];
        if c != b'-' as u16 && c != b'+' as u16 && c != b'*' as u16 {
            return None;
        }
        if i + 1 < raw_units.len() && (raw_units[i + 1] == b' ' as u16 || raw_units[i + 1] == b'\t' as u16) {
            return Some(format!("{} ", c as u8 as char));
        }
        if i + 1 >= raw_units.len() {
            return Some(format!("{} ", c as u8 as char));
        }
        None
    }

    fn render_list(
        &mut self,
        token: &Token,
        depth: f64,
        width: f64,
        style_context: Option<&InlineStyleContext>,
    ) -> Result<Vec<String>, String> {
        let mut lines: Vec<String> = Vec::new();
        let indent_repeat = js_repeat_checked(depth)?;
        let indent = "    ".repeat(indent_repeat);
        let start_number = match token.start {
            Some(ListStart::Num(n)) => n,
            _ => 1.0,
        };
        let items = token.items.clone().unwrap_or_default();
        let ordered = token.ordered.unwrap_or(false);
        let loose = token.loose.unwrap_or(false);
        for (i, item) in items.iter().enumerate() {
            let is_last_item = i == items.len() - 1;
            let bullet = if ordered {
                if self.options.preserve_ordered_list_markers {
                    self.get_ordered_list_marker(item)
                        .unwrap_or_else(|| format!("{}. ", js_loop_number(start_number + i as f64)))
                } else {
                    format!("{}. ", js_loop_number(start_number + i as f64))
                }
            } else if self.options.preserve_ordered_list_markers {
                self.get_unordered_list_marker(item).unwrap_or_else(|| "- ".to_string())
            } else {
                "- ".to_string()
            };
            let task_marker = if item.task.unwrap_or(false) {
                if item.checked.unwrap_or(false) {
                    "[x] ".to_string()
                } else {
                    "[ ] ".to_string()
                }
            } else {
                String::new()
            };
            let marker = format!("{bullet}{task_marker}");
            let first_prefix = format!("{}{}", indent, (self.theme.list_bullet)(&marker));
            let continuation_prefix =
                format!("{}{}", indent, " ".repeat(visible_width(&marker)));
            let item_width = (width - visible_width(&first_prefix) as f64).max(1.0);
            let mut rendered_any_line = false;
            let item_tokens = item.tokens.clone().unwrap_or_default();
            for item_token in &item_tokens {
                if item_token.kind == "list" {
                    let nested = self.render_list(item_token, depth + 1.0, width, style_context)?;
                    lines.extend(nested);
                    rendered_any_line = true;
                    continue;
                }
                let item_lines =
                    self.render_token(item_token, item_width, None, style_context)?;
                for line in item_lines {
                    for wrapped in wrap_text_with_ansi(&line, item_width) {
                        let line_prefix = if rendered_any_line {
                            &continuation_prefix
                        } else {
                            &first_prefix
                        };
                        lines.push(format!("{line_prefix}{wrapped}"));
                        rendered_any_line = true;
                    }
                }
            }
            if !rendered_any_line {
                lines.push(first_prefix);
            }
            if loose && !is_last_item {
                lines.push(String::new());
            }
        }
        Ok(lines)
    }

    fn get_longest_word_width(&self, text: &str, max_width: Option<f64>) -> f64 {
        let mut longest = 0f64;
        let mut cur = String::new();
        let mut has = false;
        for ch in text.chars() {
            if js_semantics::is_js_ws(ch) {
                if !cur.is_empty() {
                    longest = longest.max(visible_width(&cur) as f64);
                    has = true;
                    cur.clear();
                }
            } else {
                cur.push(ch);
                has = true;
            }
        }
        if has && !cur.is_empty() {
            longest = longest.max(visible_width(&cur) as f64);
        }
        let _ = has;
        match max_width {
            None => longest,
            Some(mw) => longest.min(mw),
        }
    }

    fn wrap_cell_text(&self, text: &str, max_width: f64, style_prefix: &str) -> Vec<String> {
        let lines = wrap_text_with_ansi(text, max_width.max(1.0));
        lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let style_reset = if index < lines.len() - 1 {
                    "\x1b[22;23;24;25;27;28;29;39m"
                } else {
                    ""
                };
                format!("{line}{style_reset}{style_prefix}")
            })
            .collect()
    }

    fn render_table(
        &mut self,
        token: &Token,
        available_width: f64,
        next_token_type: Option<&str>,
        style_context: Option<&InlineStyleContext>,
    ) -> Result<Vec<String>, String> {
        let mut lines: Vec<String> = Vec::new();
        let header = token.header.clone().unwrap_or_default();
        let num_cols = header.len();
        if num_cols == 0 {
            return Ok(lines);
        }
        let border_overhead = 3.0 * num_cols as f64 + 1.0;
        let available_for_cells = available_width - border_overhead;
        if available_for_cells < num_cols as f64 {
            let mut fallback_lines: Vec<String> = if token.raw.is_empty() {
                Vec::new()
            } else {
                wrap_text_with_ansi(&token.raw, available_width)
            };
            if let Some(nt) = next_token_type {
                if nt != "space" {
                    fallback_lines.push(String::new());
                }
            }
            return Ok(fallback_lines);
        }
        let max_unbroken_word_width = 30.0;
        let mut natural_widths: Vec<f64> = Vec::new();
        let mut min_word_widths: Vec<f64> = Vec::new();
        for i in 0..num_cols {
            let header_text =
                self.render_inline_tokens(&header[i].tokens, style_context)?;
            natural_widths.push(visible_width(&header_text) as f64);
            min_word_widths.push(
                self.get_longest_word_width(&header_text, Some(max_unbroken_word_width))
                    .max(1.0),
            );
        }
        let rows = token.rows.clone().unwrap_or_default();
        for row in &rows {
            for (i, cell) in row.iter().enumerate() {
                if i >= num_cols {
                    break;
                }
                let cell_text = self.render_inline_tokens(&cell.tokens, style_context)?;
                natural_widths[i] = natural_widths[i].max(visible_width(&cell_text) as f64);
                min_word_widths[i] = min_word_widths[i].max(
                    self.get_longest_word_width(&cell_text, Some(max_unbroken_word_width)),
                );
            }
        }
        let mut min_column_widths = min_word_widths.clone();
        let mut min_cells_width: f64 = min_column_widths.iter().sum();
        if min_cells_width > available_for_cells {
            min_column_widths = vec![1.0; num_cols];
            let remaining = available_for_cells - num_cols as f64;
            if remaining > 0.0 {
                let total_weight: f64 = min_word_widths
                    .iter()
                    .map(|w| (w - 1.0).max(0.0))
                    .sum();
                let growth: Vec<f64> = min_word_widths
                    .iter()
                    .map(|w| {
                        let weight = (w - 1.0).max(0.0);
                        if total_weight > 0.0 {
                            ((weight / total_weight) * remaining).floor()
                        } else {
                            0.0
                        }
                    })
                    .collect();
                for i in 0..num_cols {
                    min_column_widths[i] += growth.get(i).copied().unwrap_or(0.0);
                }
                let allocated: f64 = growth.iter().sum();
                let mut leftover = remaining - allocated;
                let mut i = 0usize;
                while leftover > 0.0 && i < num_cols {
                    min_column_widths[i] += 1.0;
                    leftover -= 1.0;
                    i += 1;
                }
            }
            min_cells_width = min_column_widths.iter().sum();
        }
        let total_natural_width: f64 = natural_widths.iter().sum::<f64>() + border_overhead;
        let mut column_widths: Vec<f64>;
        if total_natural_width <= available_width {
            column_widths = natural_widths
                .iter()
                .enumerate()
                .map(|(i, w)| w.max(min_column_widths.get(i).copied().unwrap_or(0.0)))
                .collect();
        } else {
            let total_grow_potential: f64 = natural_widths
                .iter()
                .enumerate()
                .map(|(i, w)| (w - min_column_widths[i]).max(0.0))
                .sum();
            let extra_width = (available_for_cells - min_cells_width).max(0.0);
            column_widths = min_column_widths
                .iter()
                .enumerate()
                .map(|(i, min_w)| {
                    let natural = natural_widths[i];
                    let min_width_delta = (natural - min_w).max(0.0);
                    let mut grow = 0.0;
                    if total_grow_potential > 0.0 {
                        grow = ((min_width_delta / total_grow_potential) * extra_width).floor();
                    }
                    min_w + grow
                })
                .collect();
            let allocated: f64 = column_widths.iter().sum();
            let mut remaining = available_for_cells - allocated;
            while remaining > 0.0 {
                let mut grew = false;
                for i in 0..num_cols {
                    if remaining <= 0.0 {
                        break;
                    }
                    if column_widths[i] < natural_widths[i] {
                        column_widths[i] += 1.0;
                        remaining -= 1.0;
                        grew = true;
                    }
                }
                if !grew {
                    break;
                }
            }
        }
        let top: Vec<String> = column_widths
            .iter()
            .map(|w| -> Result<String, String> { Ok("─".repeat(js_repeat_checked(*w)?)) })
            .collect::<Result<Vec<_>, String>>()?;
        lines.push(format!("┌─{}─┐", top.join("─┬─")));
        // Header
        let style_prefix_str = style_context.map(|sc| sc.style_prefix.clone()).unwrap_or_default();
        let header_cell_lines: Vec<Vec<String>> = header
            .iter()
            .enumerate()
            .map(|(i, cell)| -> Result<Vec<String>, String> {
                let text = self.render_inline_tokens(&cell.tokens, style_context)?;
                Ok(self.wrap_cell_text(&text, column_widths[i], &style_prefix_str))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let header_line_count = header_cell_lines
            .iter()
            .map(|c| c.len())
            .max()
            .unwrap_or(0);
        for line_idx in 0..header_line_count {
            let row_parts: Vec<String> = header_cell_lines
                .iter()
                .enumerate()
                .map(|(col_idx, cell_lines)| {
                    let text = cell_lines.get(line_idx).cloned().unwrap_or_default();
                    let padded = format!(
                        "{}{}",
                        text,
                        " ".repeat(js_repeat_count(
                            (column_widths[col_idx] - visible_width(&text) as f64).max(0.0)
                        ))
                    );
                    (self.theme.bold)(&padded)
                })
                .collect();
            lines.push(format!("│ {} │", row_parts.join(" │ ")));
        }
        let separator_cells: Vec<String> = column_widths
            .iter()
            .map(|w| -> Result<String, String> { Ok("─".repeat(js_repeat_checked(*w)?)) })
            .collect::<Result<Vec<_>, String>>()?;
        let separator_line = format!("├─{}─┤", separator_cells.join("─┼─"));
        lines.push(separator_line.clone());
        for (row_index, row) in rows.iter().enumerate() {
            let row_cell_lines: Vec<Vec<String>> = row
                .iter()
                .enumerate()
                .map(|(i, cell)| -> Result<Vec<String>, String> {
                    let text = self.render_inline_tokens(&cell.tokens, style_context)?;
                    Ok(self.wrap_cell_text(&text, column_widths[i], &style_prefix_str))
                })
                .collect::<Result<Vec<_>, String>>()?;
            let row_line_count = row_cell_lines.iter().map(|c| c.len()).max().unwrap_or(0);
            for line_idx in 0..row_line_count {
                let row_parts: Vec<String> = row_cell_lines
                    .iter()
                    .enumerate()
                    .map(|(col_idx, cell_lines)| {
                        let text = cell_lines.get(line_idx).cloned().unwrap_or_default();
                        format!(
                            "{}{}",
                            text,
                            " ".repeat(js_repeat_count(
                                (column_widths[col_idx] - visible_width(&text) as f64).max(0.0)
                            ))
                        )
                    })
                    .collect();
                lines.push(format!("│ {} │", row_parts.join(" │ ")));
            }
            if row_index < rows.len() - 1 {
                lines.push(separator_line.clone());
            }
        }
        let bottom: Vec<String> = column_widths
            .iter()
            .map(|w| -> Result<String, String> { Ok("─".repeat(js_repeat_checked(*w)?)) })
            .collect::<Result<Vec<_>, String>>()?;
        lines.push(format!("└─{}─┘", bottom.join("─┴─")));
        if let Some(nt) = next_token_type {
            if nt != "space" {
                lines.push(String::new());
            }
        }
        Ok(lines)
    }
}

fn apply_with_newlines(text: &str, apply: &StyleFn) -> String {
    text.split('\n')
        .map(|segment| apply(segment))
        .collect::<Vec<_>>()
        .join("\n")
}

fn js_loop_number(n: f64) -> String {
    js_semantics::js_number_to_string(n)
}

fn sentinel_prefix(styled: &str) -> String {
    match styled.find('\u{0000}') {
        Some(idx) => styled[..idx].to_string(),
        None => String::new(),
    }
}

impl Component for Markdown {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        let content_width = (width - self.padding_x * 2.0).max(1.0);
        // options.transform?.(this.text, contentWidth) ?? this.text
        let text = match &self.options.transform {
            Some(transform) => transform(&self.text, content_width),
            None => self.text.clone(),
        };
        // text.trim() === "" — trim JS
        if text.is_empty() || js_trim(&text).is_empty() {
            return Ok(Vec::new());
        }
        // text.replace(/\t/g, "   ")
        let normalized_text = text.replace('\t', "   ");
        let mut tokens = lex(&normalized_text)?;
        trim_partial_closing_fences(&mut tokens);
        let mut rendered_lines: Vec<String> = Vec::new();
        for i in 0..tokens.len() {
            let next = tokens.get(i + 1).map(|t| t.kind.as_str());
            let token_lines = self.render_token(&tokens[i], content_width, next, None)?;
            rendered_lines.extend(token_lines);
        }
        let mut wrapped_lines: Vec<String> = Vec::new();
        for line in &rendered_lines {
            if terminal_image::is_image_line(line) {
                wrapped_lines.push(line.clone());
            } else {
                wrapped_lines.extend(wrap_text_with_ansi(line, content_width));
            }
        }
        // Margin + background
        let left_margin = " ".repeat(js_repeat_checked(self.padding_x)?);
        let right_margin = " ".repeat(js_repeat_checked(self.padding_x)?);
        let bg_fn = self.default_text_style.as_ref().and_then(|s| s.bg_color.clone());
        let mut content_lines: Vec<String> = Vec::new();
        for line in &wrapped_lines {
            if terminal_image::is_image_line(line) {
                content_lines.push(line.clone());
                continue;
            }
            let line_with_margins = format!("{left_margin}{line}{right_margin}");
            if let Some(bg) = &bg_fn {
                content_lines.push(apply_background_to_line(&line_with_margins, width, bg.as_ref()));
            } else {
                let visible_len = visible_width(&line_with_margins) as f64;
                let padding_needed = (width - visible_len).max(0.0);
                content_lines.push(format!(
                    "{line_with_margins}{}",
                    " ".repeat(js_repeat_count(padding_needed))
                ));
            }
        }
        let empty_line = " ".repeat(js_repeat_checked(width)?);
        let mut empty_lines: Vec<String> = Vec::new();
        for _ in 0..js_loop_count(self.padding_y) {
            let line = match &bg_fn {
                Some(bg) => apply_background_to_line(&empty_line, width, bg.as_ref()),
                None => empty_line.clone(),
            };
            empty_lines.push(line);
        }
        let mut result = empty_lines.clone();
        result.extend(content_lines);
        result.extend(empty_lines);
        crate::utils::flatten_lines(&result);
        Ok(if result.is_empty() { vec![String::new()] } else { result })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_md(text: &str, width: f64, theme: &str, px: f64, py: f64) -> Result<Vec<String>, String> {
        render_md_options(text, width, theme, MarkdownOptions::default(), px, py)
    }

    fn render_md_opts(
        text: &str,
        width: f64,
        theme: &str,
        options: MarkdownOptions,
    ) -> Result<Vec<String>, String> {
        render_md_options(text, width, theme, options, 0.0, 0.0)
    }

    fn render_md_options(
        text: &str,
        width: f64,
        theme: &str,
        options: MarkdownOptions,
        px: f64,
        py: f64,
    ) -> Result<Vec<String>, String> {
        let mut md = Markdown::new(
            text.to_string(),
            px,
            py,
            theme_preset(theme).expect("preset"),
            None,
            options,
        );
        md.render(width)
    }

    #[test]
    fn heading_paragraph_plain() {
        let lines = render_md("# Title\n\nPara with **bold** text.\n", 40.0, "plain", 0.0, 0.0).expect("render");
        assert_eq!(lines[0], "Title                                   ");
        assert_eq!(lines[1], "                                        ");
        assert_eq!(
            lines[2],
            "Para with bold text.                    "
        );
        for l in &lines {
            assert!(visible_width(l) <= 40);
        }
    }

    #[test]
    fn heading_ansi_theme_and_prefix_reapply() {
        let lines = render_md("# Title\n\n**bold** x\n", 40.0, "ansi", 0.0, 0.0).expect("render");
        // H1 = heading(underline(bold(prefix)))
        assert!(lines[0].starts_with("\x1b[95m"));
        assert!(lines[0].contains("\x1b[4m"));
        assert!(lines[2].contains("\x1b[1mbold\x1b[0m"));
    }

    #[test]
    fn blockquote_border_and_style_prefix() {
        let lines = render_md("> quoted **b** line\n", 30.0, "ansi", 0.0, 0.0).expect("render");
        assert!(lines[0].starts_with("\x1b[90m│ \x1b[0m"));
        assert!(lines[0].contains("\x1b[0m\x1b[2m\x1b[3m"));
    }

    #[test]
    fn blockquote_narrow_width_fallback() {
        let lines = render_md("> quote at width 2\n", 2.0, "plain", 0.0, 0.0).expect("render");
        assert!(lines.iter().all(|l| !l.contains('│')));
        let lines1 = render_md("> quote at width 1\n", 1.0, "plain", 0.0, 0.0).expect("render");
        assert!(lines1.iter().all(|l| !l.contains('│')));
    }

    #[test]
    fn list_bullets_and_continuation_indent() {
        let lines = render_md("- item one\n- item two\n", 22.0, "plain", 2.0, 0.0).expect("render");
        assert_eq!(lines[0], "  - item one          ");
        assert_eq!(lines[1], "  - item two          ");
        // ordered + nested
        let lines2 = render_md("1. first\n2. second\n   nested cont\n", 22.0, "plain", 0.0, 0.0)
            .expect("render");
        assert!(lines2[0].starts_with("1. first"));
        assert!(lines2[2].trim_end().starts_with("   nested"));
    }

    #[test]
    fn task_list_markers() {
        let lines = render_md("- [x] done\n- [ ] open\n", 18.0, "plain", 0.0, 0.0).expect("render");
        assert!(lines[0].contains("[x] done"));
        assert!(lines[1].contains("[ ] open"));
    }

    #[test]
    fn table_borders_and_widths() {
        let lines = render_md(
            "| col | another col | x |\n|---|---|---|\n| long cell content here | short | y |\n",
            36.0,
            "plain",
            0.0,
            0.0,
        )
        .expect("render");
        assert_eq!(lines[0], "┌──────────────────┬───────────┬───┐");
        assert_eq!(
            lines[1],
            "│ col              │ another\x1b[22;23;24;25;27;28;29;39m   │ x │"
        );
        assert_eq!(lines[2], "│                  │ col       │   │");
        assert_eq!(lines[3], "├──────────────────┼───────────┼───┤");
        assert_eq!(lines.last().expect("exists"), "└──────────────────┴───────────┴───┘");
    }

    #[test]
    fn hr_width_capped_at_80() {
        let lines = render_md("---\n", 120.0, "plain", 0.0, 0.0).expect("render");
        assert!(lines[0].starts_with(&"─".repeat(80)));
        assert_eq!(visible_width(&lines[0]) as f64, 120.0);
        let lines2 = render_md("---\n", 20.0, "plain", 0.0, 0.0).expect("render");
        assert_eq!(lines2[0], "─".repeat(20));
    }

    #[test]
    fn padding_and_background_convention() {
        let lines = render_md("para\n", 24.0, "plain", 2.0, 1.0).expect("render");
        assert_eq!(lines.len(), 3);
        assert!(lines[0].chars().all(|c| c == ' '));
        assert_eq!(visible_width(&lines[1]) as f64, 24.0);
        let mut md = Markdown::new(
            "bg text\n".to_string(),
            1.0,
            0.0,
            theme_preset("plain").expect("preset"),
            Some(DefaultTextStyle {
                bg_color: Some(Arc::new(|t: &str| format!("\x1b[41m{t}\x1b[49m"))),
                ..Default::default()
            }),
            MarkdownOptions::default(),
        );
        let bg_lines = md.render(20.0).expect("render");
        assert!(bg_lines[0].starts_with("\x1b[41m"));
        assert!(bg_lines[0].ends_with("\x1b[49m"));
    }

    #[test]
    fn hyperlink_branch_osc8() {
        use crate::terminal_image::{set_capabilities, TerminalCapabilities};
        set_capabilities(TerminalCapabilities {
            images: None,
            true_color: false,
            hyperlinks: true,
        });
        let lines = render_md("link [text](https://x.com) here\n", 60.0, "ansi", 0.0, 0.0)
            .expect("render");
        assert!(lines[0].contains("\x1b]8;;https://x.com\x1b\\"));
        set_capabilities(TerminalCapabilities {
            images: None,
            true_color: false,
            hyperlinks: false,
        });
        let lines2 = render_md("link [text](https://x.com) here\n", 60.0, "ansi", 0.0, 0.0)
            .expect("render");
        assert!(lines2[0].contains(" (https://x.com)"));
        let lines3 = render_md("see [https://x.com](https://x.com) ok\n", 70.0, "plain", 0.0, 0.0)
            .expect("render");
        assert!(!lines3[0].contains(" (https://x.com)"));
    }

    #[test]
    fn latex_render_enabled_via_markdown() {
        let lines = render_md_opts(
            "$x^2$ math\n",
            30.0,
            "plain",
            MarkdownOptions {
                render_latex: true,
                ..Default::default()
            },
        )
        .expect("render");
        assert!(lines[0].contains("x² math"), "{lines:?}");
        let lines2 = render_md_opts(
            "$\\Alpha$ raw\n",
            30.0,
            "plain",
            MarkdownOptions {
                render_latex: true,
                ..Default::default()
            },
        )
        .expect("render");
        assert!(lines2[0].contains("$\\Alpha$"), "{lines2:?}");
        let lines3 = render_md("$x^2$ math\n", 30.0, "plain", 0.0, 0.0).expect("render");
        assert!(lines3[0].contains("$x^2$"));
    }

    #[test]
    fn repeat_range_error_negative_padding() {
        let err = render_md("x\n", 20.0, "plain", -3.0, 0.0).expect_err("range error");
        assert_eq!(
            err,
            "String.prototype.repeat argument must be greater than or equal to 0 and not be Infinity"
        );
    }

    #[test]
    fn tab_normalization_and_empty_text() {
        let lines = render_md("tab\there\n", 20.0, "plain", 0.0, 0.0).expect("render");
        assert!(lines[0].contains("tab   here"));
        let empty = render_md("\n\n   \n", 10.0, "plain", 0.0, 0.0).expect("render");
        assert!(empty.is_empty());
    }

    #[test]
    fn ordered_marker_preserve() {
        let mut md = Markdown::new(
            "1. a\n2. b\n".to_string(),
            0.0,
            0.0,
            theme_preset("plain").expect("preset"),
            None,
            MarkdownOptions {
                preserve_ordered_list_markers: true,
                ..Default::default()
            },
        );
        let lines = md.render(16.0).expect("render");
        assert!(lines[0].starts_with("1. a"));
        assert!(lines[1].starts_with("2. b"));
    }
}

impl crate::tui::TuiComponent for Markdown {
    fn component_id(&self) -> &str {
        "markdown"
    }
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        crate::component::Component::render(self, width)
    }
    fn invalidate(&mut self) {
        // cache = perf-only; transform per-render.
    }
}
