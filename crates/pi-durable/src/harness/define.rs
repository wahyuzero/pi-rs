use std::rc::Rc;

use pi_chord::context::Context;
use serde_json::Value;

use crate::errors::ThrownValue;
use crate::harness::prompt::PromptSection;
use crate::harness::registry::{HookRegistration, RegistryTool, SectionWrapFn, ToolWrap, ToolWrapFn};

pub type SectionRender = Rc<dyn Fn(&Context) -> Result<Option<String>, ThrownValue>>;

pub fn define_extension<E>(extension: E) -> E {
    extension
}

pub fn define_tool<T>(tool: T) -> T {
    tool
}

pub fn section(key: impl Into<String>, render: SectionRender, options: Option<&Value>) -> PromptSection {
    let tag = options.and_then(|options| options.get("tag")).and_then(Value::as_bool);
    PromptSection { key: key.into(), tag, render }
}

pub fn hook(task: &crate::harness::registry::AnyTask, handlers: Value) -> HookRegistration {
    HookRegistration { task: task.definition.name.clone(), handlers }
}

pub fn wrap_tool(tool: &RegistryTool, wrap: ToolWrapFn) -> ToolWrap {
    ToolWrap { tool: tool.name.clone(), wrap }
}

pub fn wrap_section(key: impl Into<String>, wrap: SectionWrapFn) -> crate::harness::registry::SectionWrap {
    crate::harness::registry::SectionWrap { section: key.into(), wrap }
}

#[cfg(test)]
fn test_section_wrap() -> SectionWrapFn {
    Rc::new(|section: &crate::harness::registry::RegistrySection| Ok(section.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::registry::AnyTask;
    use crate::session::transaction::TaskDefinitionRef;
    use serde_json::json;
    use std::rc::Rc as StdRc;

    fn task(name: &str) -> AnyTask {
        AnyTask {
            definition: TaskDefinitionRef {
                name: name.to_string(),
                version: 1.0,
                initial: StdRc::new(|_input: &Value| Ok(json!({}))),
                phases: StdRc::new(Vec::new()),
            },
        }
    }

    fn render() -> SectionRender {
        Rc::new(|_context: &Context| Ok(Some("body".to_string())))
    }

    #[test]
    fn identity_define_extension_and_define_tool() {
        let value = json!({"name": "ext", "extra": 1});
        assert_eq!(define_extension(value.clone()), value);
        assert_eq!(define_tool(json!(5)), json!(5));
    }

    #[test]
    fn section_tag_present_absent_and_primitive() {
        let plain = section("k", render(), None);
        assert_eq!(plain.key, "k");
        assert_eq!(plain.tag, None);
        assert_eq!(section("k", render(), Some(&Value::Null)).tag, None);
        assert_eq!(section("k", render(), Some(&json!(5))).tag, None);
        assert_eq!(section("k", render(), Some(&json!("x"))).tag, None);
        assert_eq!(section("k", render(), Some(&json!({"tag": false}))).tag, Some(false));
        assert_eq!(section("k", render(), Some(&json!({"tag": true}))).tag, Some(true));
        assert_eq!(section("k", render(), Some(&json!({}))).tag, None);
    }

    #[test]
    fn hook_wrap_reads_one_field() {
        let any_task = task("pi.generation");
        let registration = hook(&any_task, json!({"retry": true}));
        assert_eq!(registration.task, "pi.generation");
        assert_eq!(registration.handlers, json!({"retry": true}));

        let tool = RegistryTool { name: "bash".to_string(), callers: None, deferred: None };
        let wrap = wrap_tool(&tool, Rc::new(|tool: &Value| Ok(tool.clone())));
        assert_eq!(wrap.tool, "bash");

        let section_wrap = wrap_section("notes", test_section_wrap());
        assert_eq!(section_wrap.section, "notes");
    }
}
