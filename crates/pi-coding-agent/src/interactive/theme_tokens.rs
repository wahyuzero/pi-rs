#[derive(Debug, Clone, Copy)]
pub struct ThemeTokenDescriptor {
    /// `"foreground" | "background"`.
    pub slot: &'static str,
    pub description: &'static str,
    pub fallback: Option<&'static str>,
}

pub fn validate_theme_tokens(tokens: &[(&str, ThemeTokenDescriptor)]) {
    for (name, descriptor) in tokens {
        let Some(fallback_name) = descriptor.fallback else {
            continue;
        };
        let Some((_, fallback)) = tokens.iter().find(|(n, _)| *n == fallback_name) else {
            panic!("Theme token {name} has unknown fallback {fallback_name}");
        };
        if fallback.slot != descriptor.slot {
            panic!("Theme token {name} has fallback {fallback_name} in a different color slot");
        }
    }
}

pub const THEME_TOKENS: &[(&str, ThemeTokenDescriptor)] = &[
    ("accent", ThemeTokenDescriptor { slot: "foreground", description: "Primary accent color (logo, selected items, cursor)", fallback: None }),
    ("border", ThemeTokenDescriptor { slot: "foreground", description: "Normal borders", fallback: None }),
    ("borderAccent", ThemeTokenDescriptor { slot: "foreground", description: "Highlighted borders", fallback: None }),
    ("borderMuted", ThemeTokenDescriptor { slot: "foreground", description: "Subtle borders", fallback: None }),
    ("success", ThemeTokenDescriptor { slot: "foreground", description: "Success states", fallback: None }),
    ("error", ThemeTokenDescriptor { slot: "foreground", description: "Error states", fallback: None }),
    ("warning", ThemeTokenDescriptor { slot: "foreground", description: "Warning states", fallback: None }),
    ("muted", ThemeTokenDescriptor { slot: "foreground", description: "Secondary/dimmed text", fallback: None }),
    ("dim", ThemeTokenDescriptor { slot: "foreground", description: "Very dimmed text (more subtle than muted)", fallback: None }),
    ("text", ThemeTokenDescriptor { slot: "foreground", description: "Default text color (usually empty string)", fallback: None }),
    ("thinkingText", ThemeTokenDescriptor { slot: "foreground", description: "Thinking block text color", fallback: None }),
    ("scrollbarTrack", ThemeTokenDescriptor { slot: "foreground", description: "Fullscreen scrollbar track foreground (falls back to muted when omitted)", fallback: Some("muted") }),
    ("scrollbarThumb", ThemeTokenDescriptor { slot: "foreground", description: "Fullscreen scrollbar thumb foreground (falls back to text when omitted)", fallback: Some("text") }),
    ("selectedBg", ThemeTokenDescriptor { slot: "background", description: "Selected item background", fallback: None }),
    ("searchMatchBg", ThemeTokenDescriptor { slot: "background", description: "Transcript search match background and current-match text (falls back to selectedBg when omitted)", fallback: Some("selectedBg") }),
    ("searchMatchText", ThemeTokenDescriptor { slot: "foreground", description: "Transcript search match text and current-match background (falls back to text when omitted)", fallback: Some("text") }),
    ("userMessageBg", ThemeTokenDescriptor { slot: "background", description: "User message background", fallback: None }),
    ("userMessageText", ThemeTokenDescriptor { slot: "foreground", description: "User message text color", fallback: None }),
    ("customMessageBg", ThemeTokenDescriptor { slot: "background", description: "Custom message background (hook-injected messages)", fallback: None }),
    ("customMessageText", ThemeTokenDescriptor { slot: "foreground", description: "Custom message text color", fallback: None }),
    ("customMessageLabel", ThemeTokenDescriptor { slot: "foreground", description: "Custom message type label color", fallback: None }),
    ("toolPendingBg", ThemeTokenDescriptor { slot: "background", description: "Tool execution box (pending state)", fallback: None }),
    ("toolSuccessBg", ThemeTokenDescriptor { slot: "background", description: "Tool execution box (success state)", fallback: None }),
    ("toolErrorBg", ThemeTokenDescriptor { slot: "background", description: "Tool execution box (error state)", fallback: None }),
    ("toolTitle", ThemeTokenDescriptor { slot: "foreground", description: "Tool execution box title color", fallback: None }),
    ("toolOutput", ThemeTokenDescriptor { slot: "foreground", description: "Tool execution box output text color", fallback: None }),
    ("mdHeading", ThemeTokenDescriptor { slot: "foreground", description: "Markdown heading text", fallback: None }),
    ("mdLink", ThemeTokenDescriptor { slot: "foreground", description: "Markdown link text", fallback: None }),
    ("mdLinkUrl", ThemeTokenDescriptor { slot: "foreground", description: "Markdown link URL", fallback: None }),
    ("mdCode", ThemeTokenDescriptor { slot: "foreground", description: "Markdown inline code", fallback: None }),
    ("mdCodeBlock", ThemeTokenDescriptor { slot: "foreground", description: "Markdown code block content", fallback: None }),
    ("mdCodeBlockBorder", ThemeTokenDescriptor { slot: "foreground", description: "Markdown code block fences", fallback: None }),
    ("mdQuote", ThemeTokenDescriptor { slot: "foreground", description: "Markdown blockquote text", fallback: None }),
    ("mdQuoteBorder", ThemeTokenDescriptor { slot: "foreground", description: "Markdown blockquote border", fallback: None }),
    ("mdHr", ThemeTokenDescriptor { slot: "foreground", description: "Markdown horizontal rule", fallback: None }),
    ("mdListBullet", ThemeTokenDescriptor { slot: "foreground", description: "Markdown list bullets/numbers", fallback: None }),
    ("toolDiffAdded", ThemeTokenDescriptor { slot: "foreground", description: "Added lines in tool diffs", fallback: None }),
    ("toolDiffRemoved", ThemeTokenDescriptor { slot: "foreground", description: "Removed lines in tool diffs", fallback: None }),
    ("toolDiffContext", ThemeTokenDescriptor { slot: "foreground", description: "Context lines in tool diffs", fallback: None }),
    ("syntaxComment", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: comments", fallback: None }),
    ("syntaxKeyword", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: keywords", fallback: None }),
    ("syntaxFunction", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: function names", fallback: None }),
    ("syntaxVariable", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: variable names", fallback: None }),
    ("syntaxString", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: string literals", fallback: None }),
    ("syntaxNumber", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: number literals", fallback: None }),
    ("syntaxType", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: type names", fallback: None }),
    ("syntaxOperator", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: operators", fallback: None }),
    ("syntaxPunctuation", ThemeTokenDescriptor { slot: "foreground", description: "Syntax highlighting: punctuation", fallback: None }),
    ("thinkingOff", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: off", fallback: None }),
    ("thinkingMinimal", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: minimal", fallback: None }),
    ("thinkingLow", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: low", fallback: None }),
    ("thinkingMedium", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: medium", fallback: None }),
    ("thinkingHigh", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: high", fallback: None }),
    ("thinkingXhigh", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: xhigh", fallback: None }),
    ("thinkingMax", ThemeTokenDescriptor { slot: "foreground", description: "Thinking level border: max (falls back to thinkingXhigh when omitted)", fallback: Some("thinkingXhigh") }),
    ("bashMode", ThemeTokenDescriptor { slot: "foreground", description: "Editor border color in bash mode", fallback: None }),
];

pub fn token_slot(token: &str) -> Option<&'static str> {
    THEME_TOKENS
        .iter()
        .find(|(name, _)| *name == token)
        .map(|(_, d)| d.slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_tokens_valid() {
        validate_theme_tokens(THEME_TOKENS);
        assert_eq!(THEME_TOKENS.len(), 56);
    }
}
