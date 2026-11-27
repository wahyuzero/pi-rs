use serde_json::{json, Value};

pub fn create_coding_tools() -> Value {
    json!({
        "name": "coding-tools",
        "tools": [
            crate::tools::read::read_registration_value(),
            crate::tools::write::write_registration_value(),
            crate::tools::edit::create_edit_tool(),
            crate::tools::bash::create_bash_tool(),
        ],
    })
}

pub fn coding_tools() -> Value {
    create_coding_tools()
}
