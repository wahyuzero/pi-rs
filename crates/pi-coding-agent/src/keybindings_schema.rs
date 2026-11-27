use std::sync::OnceLock;

use crate::key_id_schema::keybinding_value_schema;
use crate::typebox::{type_object_additional, type_string, AdditionalProperties, TypeBox};

pub const APP_KEYBINDINGS: [(&str, &str); 43] = [
    ("app.interrupt", "Cancel or abort"),
    ("app.clear", "Clear editor"),
    ("app.exit", "Exit when editor is empty"),
    ("app.suspend", "Suspend to background"),
    ("app.thinking.cycle", "Cycle thinking level"),
    ("app.thinking.save", "Save thinking level"),
    ("app.model.cycleForward", "Cycle to next model"),
    ("app.model.cycleBackward", "Cycle to previous model"),
    ("app.model.select", "Open model selector"),
    ("app.tools.expand", "Toggle tool output"),
    ("app.thinking.toggle", "Toggle thinking blocks"),
    ("app.session.toggleNamedFilter", "Toggle named session filter"),
    ("app.editor.external", "Open external editor"),
    ("app.message.copy", "Copy selection or last assistant message"),
    ("app.message.followUp", "Queue follow-up message"),
    ("app.message.dequeue", "Restore queued messages"),
    (
        "app.clipboard.pasteImage",
        "Paste files on macOS, images, or text from clipboard",
    ),
    ("app.session.new", "Start a new session"),
    ("app.session.tree", "Open session tree"),
    ("app.session.fork", "Fork current session"),
    ("app.session.resume", "Resume a session"),
    ("app.tree.foldOrUp", "Fold tree branch or move up"),
    ("app.tree.unfoldOrDown", "Unfold tree branch or move down"),
    ("app.tree.editLabel", "Edit tree label"),
    ("app.tree.toggleLabelTimestamp", "Toggle tree label timestamps"),
    ("app.session.togglePath", "Toggle session path display"),
    ("app.session.toggleSort", "Toggle session sort mode"),
    ("app.session.rename", "Rename session"),
    ("app.session.delete", "Delete session"),
    (
        "app.session.deleteNoninvasive",
        "Delete session when query is empty",
    ),
    ("app.models.save", "Save model selection"),
    ("app.models.enableAll", "Enable all models"),
    ("app.models.clearAll", "Clear all models"),
    ("app.models.toggleProvider", "Toggle all models for provider"),
    ("app.models.reorderUp", "Move model up in order"),
    ("app.models.reorderDown", "Move model down in order"),
    ("app.tree.filter.default", "Tree filter: default view"),
    ("app.tree.filter.noTools", "Tree filter: hide tool results"),
    ("app.tree.filter.userOnly", "Tree filter: user messages only"),
    ("app.tree.filter.labeledOnly", "Tree filter: labeled entries only"),
    ("app.tree.filter.all", "Tree filter: show all entries"),
    ("app.tree.filter.cycleForward", "Tree filter: cycle forward"),
    ("app.tree.filter.cycleBackward", "Tree filter: cycle backward"),
];

pub fn keybindings_schema() -> &'static TypeBox {
    static SCHEMA: OnceLock<TypeBox> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        let mut properties: Vec<(&str, bool, TypeBox)> =
            vec![("$schema", true, type_string())];
        for (id, _description) in pi_tui::keybindings::tui_keybindings() {
            properties.push((Box::leak(id.into_boxed_str()), true, keybinding_value_schema()));
        }
        for (id, _description) in APP_KEYBINDINGS {
            properties.push((id, true, keybinding_value_schema()));
        }
        type_object_additional(
            properties,
            AdditionalProperties::Schema(Box::new(keybinding_value_schema())),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typebox;
    use serde_json::json;

    fn v(s: &str) -> serde_json::Value {
        serde_json::from_str(s).expect("json")
    }

    #[test]
    fn property_list_90_with_schema_first() {
        let schema = keybindings_schema();
        let TypeBox::ObjectAdditional { properties, .. } = schema else {
            panic!("must be ObjectAdditional");
        };
        assert_eq!(properties.len(), 91, "$schema + 47 TUI + 43 APP = 91 (KEYBINDINGS table 90)");
        assert_eq!(properties[0].0, "$schema");
        assert_eq!(properties[1].0, "tui.editor.cursorUp");
        assert!(properties.iter().any(|(k, _)| *k == "app.session.new"));
        assert!(properties.iter().any(|(k, _)| *k == "tui.altScreen.top"));
    }

    #[test]
    fn check_known_unknown_and_bad() {
        let schema = keybindings_schema();
        assert!(typebox::check(schema, &v(r#"{"app.session.new":"ctrl+n","extension.action":["alt+x"]}"#)));
        assert!(typebox::check(schema, &v(r#"{"extension.action":"ctrl+n"}"#)));
        assert!(typebox::check(
            schema,
            &v(r#"{"$schema":"https://pi.dev/schemas/keybindings.schema.json","app.session.new":"ctrl+n"}"#)
        ));
        // bad known → properties path (3 error: type/anyOf).
        let errs = typebox::errors(schema, &v(r#"{"app.session.new":42}"#));
        assert_eq!(errs.len(), 3);
        assert_eq!(errs[0]["schemaPath"], "#/properties/app.session.new/anyOf/0");
        let errs = typebox::errors(schema, &v(r#"{"extension.action":"ctrl+not-a-key"}"#));
        assert_eq!(errs.len(), 4);
        assert_eq!(errs[0]["keyword"], "pattern");
        assert_eq!(errs[0]["schemaPath"], "#/additionalProperties/anyOf/0");
        assert_eq!(errs[3]["keyword"], "additionalProperties");
        assert_eq!(
            errs[3]["params"]["additionalProperties"],
            json!(["extension.action"])
        );
        // array bad item → items error + anyOf + additionalProperties.
        let errs = typebox::errors(schema, &v(r#"{"extension.action":["ctrl+n",42]}"#));
        assert_eq!(errs.len(), 4);
        assert_eq!(errs[1]["instancePath"], "/extension.action/1");
        assert_eq!(errs[1]["schemaPath"], "#/additionalProperties/anyOf/1/items");
        let errs = typebox::errors(schema, &v(r#"{"$schema":42}"#));
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0]["schemaPath"], "#/properties/$schema");
    }
}
