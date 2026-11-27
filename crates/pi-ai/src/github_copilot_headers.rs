use crate::types::{Message, TextOrImage, ToolResultContent, UserContent};

pub fn infer_copilot_initiator(messages: &[Message]) -> &'static str {
    let last = messages.last();
    match last {
        Some(m) if m.role() != "user" => "agent",
        _ => "user",
    }
}

pub fn has_copilot_vision_input(messages: &[Message]) -> bool {
    messages.iter().any(|msg| match msg {
        Message::User(u) => match &u.content {
            UserContent::Blocks(blocks) => blocks.iter().any(|c| matches!(c, TextOrImage::Image(_))),
            _ => false,
        },
        Message::ToolResult(t) => match &t.content {
            ToolResultContent::Blocks(blocks) => {
                blocks.iter().any(|c| matches!(c, TextOrImage::Image(_)))
            }
            _ => false,
        },
        _ => false,
    })
}

pub fn build_copilot_dynamic_headers(messages: &[Message], has_images: bool) -> Vec<(&'static str, &'static str)> {
    let mut headers: Vec<(&'static str, &'static str)> = Vec::new();
    headers.push(("X-Initiator", infer_copilot_initiator(messages)));
    headers.push(("Openai-Intent", "conversation-edits"));
    if has_images {
        headers.push(("Copilot-Vision-Request", "true"));
    }
    headers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initiator_empty_and_roles() {
        assert_eq!(infer_copilot_initiator(&[]), "user");
    }
}
