use crate::interactive::platform_state;

#[derive(Debug, Clone, Copy, Default)]
pub struct KeyTextFormatOptions {
    pub capitalize: bool,
}

/// `formatKeyPart(part, options)` — darwin + alt → "option".
fn format_key_part(part: &str, options: &KeyTextFormatOptions) -> String {
    let display_part = if platform_state::platform() == "darwin" && part.to_lowercase() == "alt" {
        "option".to_string()
    } else {
        part.to_string()
    };
    if options.capitalize {
        let mut chars = display_part.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        }
    } else {
        display_part
    }
}

pub fn format_key_text(key: &str, options: &KeyTextFormatOptions) -> String {
    key.split('/')
        .map(|k| {
            k.split('+')
                .map(|part| format_key_part(part, options))
                .collect::<Vec<_>>()
                .join("+")
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn format_keys(keys: &[String], options: &KeyTextFormatOptions) -> String {
    if keys.is_empty() {
        return String::new();
    }
    format_key_text(&keys.join("/"), options)
}

pub fn key_text(keybinding: &str) -> String {
    let keys = pi_tui::keybindings::get_keybindings().get_keys(keybinding);
    format_keys(&keys, &KeyTextFormatOptions::default())
}

/// `keyDisplayText(keybinding)` — capitalize.
pub fn key_display_text(keybinding: &str) -> String {
    let keys = pi_tui::keybindings::get_keybindings().get_keys(keybinding);
    format_keys(&keys, &KeyTextFormatOptions { capitalize: true })
}

/// `keyHint(keybinding, description)`.
pub fn key_hint(keybinding: &str, description: &str) -> Result<String, String> {
    let theme = crate::interactive::theme::global_theme()?;
    Ok(format!(
        "{}{}",
        theme.fg("dim", &key_text(keybinding))?,
        theme.fg("muted", &format!(" {description}"))?
    ))
}

/// `rawKeyHint(key, description)`.
pub fn raw_key_hint(key: &str, description: &str) -> Result<String, String> {
    let theme = crate::interactive::theme::global_theme()?;
    Ok(format!(
        "{}{}",
        theme.fg("dim", &format_key_text(key, &KeyTextFormatOptions::default()))?,
        theme.fg("muted", &format!(" {description}"))?
    ))
}
