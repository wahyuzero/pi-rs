use std::rc::Rc;

use serde_json::{json, Value};

use crate::errors::{JsError, ThrownValue};
use crate::session::transaction::TaskDefinitionRef;

pub use crate::harness::agent::INSTRUCTIONS_KEY;

pub fn section_key_matches(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes[1..].iter().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_' || *byte == b'-')
}

#[derive(Debug, Clone)]
pub struct RegistryTool {
    pub name: String,
    pub callers: Option<Vec<String>>,
    pub deferred: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct RegistrySection {
    pub key: String,
}

#[derive(Clone)]
pub struct HookRegistration {
    pub task: String,
    pub handlers: Value,
}

pub type ToolWrapFn = Rc<dyn Fn(&Value) -> Result<Value, ThrownValue>>;

pub type SectionWrapFn = Rc<dyn Fn(&RegistrySection) -> Result<RegistrySection, ThrownValue>>;

#[derive(Clone)]
pub struct ToolWrap {
    pub tool: String,
    pub wrap: ToolWrapFn,
}

#[derive(Clone)]
pub struct SectionWrap {
    pub section: String,
    pub wrap: SectionWrapFn,
}

#[derive(Clone)]
pub enum WrapEntry {
    Tool(ToolWrap),
    Section(SectionWrap),
}

#[derive(Clone)]
pub struct AnyTask {
    pub definition: TaskDefinitionRef,
}

#[derive(Clone)]
pub struct Extension {
    pub name: String,
    pub tools: Vec<RegistryTool>,
    pub sections: Vec<RegistrySection>,
    pub tasks: Vec<Rc<AnyTask>>,
    pub hooks: Vec<HookRegistration>,
    /// `extension.wraps ?? []` — wrap tool/section (resolveAgent).
    pub wraps: Vec<WrapEntry>,
    pub wire: Value,
}

pub fn builtin_tasks() -> Vec<AnyTask> {
    fn constant_task(name: &str, version: f64, initial: Value) -> AnyTask {
        AnyTask {
            definition: TaskDefinitionRef {
                name: name.to_string(),
                version,
                initial: Rc::new(move |_input: &Value| Ok(initial.clone())),
                phases: Rc::new(Vec::new()),
            },
        }
    }
    vec![
        constant_task("pi.generation", 1.0, json!({"phase": "prepare", "attempt": 1})),
        constant_task("pi.tool", 2.0, json!({"phase": "call"})),
        constant_task("pi.compaction", 1.0, json!({"phase": "select"})),
    ]
}

fn plain_error(message: String) -> ThrownValue {
    ThrownValue::Error(JsError { name: "Error".to_string(), message })
}

fn type_error(message: String) -> ThrownValue {
    ThrownValue::Error(JsError { name: "TypeError".to_string(), message })
}

pub struct RegistrySnapshot {
    extensions: Vec<Rc<Extension>>,
    by_name: Vec<(String, Rc<Extension>)>,
    tasks: Vec<(String, Rc<AnyTask>)>,
}

impl RegistrySnapshot {
    pub fn new(extensions: Vec<Rc<Extension>>) -> Result<RegistrySnapshot, ThrownValue> {
        let mut by_name: Vec<(String, Rc<Extension>)> = Vec::new();
        let mut tasks: Vec<(String, Rc<AnyTask>)> = Vec::new();
        for task in builtin_tasks() {
            tasks.push((task.definition.name.clone(), Rc::new(task)));
        }
        for extension in &extensions {
            match by_name.iter_mut().find(|(existing, _)| *existing == extension.name) {
                Some(slot) => slot.1 = Rc::clone(extension),
                None => by_name.push((extension.name.clone(), Rc::clone(extension))),
            }
            for task in &extension.tasks {
                let name = task.definition.name.clone();
                if tasks.iter().any(|(existing, _)| *existing == name) {
                    return Err(plain_error(format!(
                        "Task {} of extension {} is already installed",
                        name, extension.name
                    )));
                }
                tasks.push((name, Rc::clone(task)));
            }
        }
        Ok(RegistrySnapshot { extensions, by_name, tasks })
    }

    pub fn without_builtins() -> RegistrySnapshot {
        RegistrySnapshot { extensions: Vec::new(), by_name: Vec::new(), tasks: Vec::new() }
    }

    pub fn installed(&self) -> &[Rc<Extension>] {
        &self.extensions
    }

    pub fn extension(&self, name: &str) -> Option<Rc<Extension>> {
        self.by_name.iter().find(|(existing, _)| existing == name).map(|(_, extension)| Rc::clone(extension))
    }

    pub fn tools(&self) -> Vec<(&Rc<Extension>, &RegistryTool)> {
        let mut out = Vec::new();
        for extension in &self.extensions {
            for tool in &extension.tools {
                out.push((extension, tool));
            }
        }
        out
    }

    pub fn sections(&self) -> Vec<(&Rc<Extension>, &RegistrySection)> {
        let mut out = Vec::new();
        for extension in &self.extensions {
            for section in &extension.sections {
                out.push((extension, section));
            }
        }
        out
    }

    pub fn tasks(&self) -> Vec<&Rc<AnyTask>> {
        self.tasks.iter().map(|(_, task)| task).collect()
    }

    pub fn task(&self, name: &str) -> Option<&Rc<AnyTask>> {
        self.tasks.iter().find(|(existing, _)| existing == name).map(|(_, task)| task)
    }
}

type Listener = Rc<dyn Fn()>;

pub struct Registry {
    current: Rc<RegistrySnapshot>,
    listeners: Vec<Option<Listener>>,
}

impl Default for Registry {
    fn default() -> Self {
        Registry::new()
    }
}

impl Registry {
    pub fn new() -> Registry {
        Registry { current: Rc::new(RegistrySnapshot::new(Vec::new()).expect("initial registry without extensions")), listeners: Vec::new() }
    }

    pub fn snapshot(&self) -> Rc<RegistrySnapshot> {
        Rc::clone(&self.current)
    }

    pub fn subscribe(&mut self, listener: Listener) -> usize {
        self.listeners.push(Some(listener));
        self.listeners.len() - 1
    }

    pub fn unsubscribe(&mut self, token: usize) {
        if token < self.listeners.len() {
            self.listeners[token] = None;
        }
    }

    pub fn install(&mut self, extension: Extension) -> Result<(), ThrownValue> {
        validate_extension(&extension)?;
        let current = self.current.installed();
        let at = current.iter().position(|installed| installed.name == extension.name);
        let mut next: Vec<Rc<Extension>> = current.iter().map(Rc::clone).collect();
        let extension = Rc::new(extension);
        match at {
            None => next.push(Rc::clone(&extension)),
            Some(at) => next[at] = Rc::clone(&extension),
        }
        self.publish(next)
    }

    pub fn uninstall(&mut self, name: &str) -> Result<(), ThrownValue> {
        let current = self.current.installed();
        if !current.iter().any(|installed| installed.name == name) {
            return Ok(());
        }
        let next: Vec<Rc<Extension>> = current.iter().filter(|installed| installed.name != name).map(Rc::clone).collect();
        self.publish(next)
    }

    fn publish(&mut self, extensions: Vec<Rc<Extension>>) -> Result<(), ThrownValue> {
        let next = Rc::new(RegistrySnapshot::new(extensions)?);
        self.current = next;
        let snapshot: Vec<Listener> = self.listeners.iter().filter_map(Option::as_ref).cloned().collect();
        for listener in snapshot {
            listener();
        }
        Ok(())
    }
}

pub fn validate_extension(extension: &Extension) -> Result<(), ThrownValue> {
    let mut tools: Vec<&str> = Vec::new();
    for tool in &extension.tools {
        if tools.contains(&tool.name.as_str()) {
            return Err(plain_error(format!(
                "Extension {} has two tools named {}",
                extension.name, tool.name
            )));
        }
        tools.push(&tool.name);
    }
    let mut sections: Vec<&str> = Vec::new();
    for section in &extension.sections {
        if !section_key_matches(&section.key) {
            return Err(type_error(format!(
                "Section key {} must match /^[a-z][a-z0-9_-]*$/",
                json_stringify(&section.key)
            )));
        }
        if section.key == INSTRUCTIONS_KEY {
            return Err(plain_error(format!(
                "Section key {} is reserved for the agent's instructions",
                section.key
            )));
        }
        if sections.contains(&section.key.as_str()) {
            return Err(plain_error(format!(
                "Extension {} has two sections with key {}",
                extension.name, section.key
            )));
        }
        sections.push(&section.key);
    }
    Ok(())
}

fn json_stringify(key: &str) -> String {
    let mut out = String::new();
    pi_ai::jssemantics::write_json_string(key, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::error_message;
    use serde_json::json;

    fn ext(name: &str) -> Extension {
        Extension {
            name: name.to_string(),
            tools: Vec::new(),
            sections: Vec::new(),
            tasks: Vec::new(),
            hooks: Vec::new(),
            wraps: Vec::new(),
            wire: Value::Null,
        }
    }

    #[test]
    fn snapshot_by_name_last_wins() {
        let mut first = ext("dup");
        first.tools = vec![RegistryTool { name: "t1".into(), callers: None, deferred: None }];
        let mut second = ext("dup");
        second.tools = vec![RegistryTool { name: "t2".into(), callers: None, deferred: None }];
        let mut other = ext("solo");
        other.tools = vec![RegistryTool { name: "t3".into(), callers: None, deferred: None }];
        let snapshot =
            RegistrySnapshot::new(vec![Rc::new(first), Rc::new(other), Rc::new(second)]).expect("snapshot duplicate name");
        assert_eq!(snapshot.installed().len(), 3);
        assert_eq!(snapshot.extension("dup").expect("dup exists").tools[0].name, "t2");
        assert_eq!(snapshot.extension("solo").expect("solo exists").tools[0].name, "t3");
        assert!(snapshot.extension("missing").is_none());
    }

    #[test]
    fn builtin_tasks_ordered_and_version() {
        let tasks = builtin_tasks();
        let names: Vec<&str> = tasks.iter().map(|t| t.definition.name.as_str()).collect();
        assert_eq!(names, ["pi.generation", "pi.tool", "pi.compaction"]);
        assert_eq!(tasks[1].definition.version, 2.0);
        let snapshot = RegistrySnapshot::new(Vec::new()).expect("empty");
        let seen: Vec<String> = snapshot.tasks().iter().map(|t| t.definition.name.clone()).collect();
        assert_eq!(seen, names);
    }

    #[test]
    fn section_key_predicate() {
        assert!(section_key_matches("a"));
        assert!(section_key_matches("notes-1_x"));
        assert!(!section_key_matches(""));
        assert!(!section_key_matches("Bad"));
        assert!(!section_key_matches("1abc"));
        assert!(!section_key_matches("a b"));
    }

    #[test]
    fn validate_extension_message_byte_identical() {
        let mut duplicate = ext("dup");
        duplicate.tools = vec![RegistryTool { name: "same".into(), callers: None, deferred: None }, RegistryTool { name: "same".into(), callers: None, deferred: None }];
        assert_eq!(
            error_message(&validate_extension(&duplicate).unwrap_err()),
            "Extension dup has two tools named same"
        );
        let mut bad_key = ext("bad");
        bad_key.sections = vec![RegistrySection { key: "Bad Key".into() }];
        let error = validate_extension(&bad_key).unwrap_err();
        assert_eq!(error_message(&error), "Section key \"Bad Key\" must match /^[a-z][a-z0-9_-]*$/");
        assert_eq!(error_name(&error), "TypeError");
        let mut reserved = ext("res");
        reserved.sections = vec![RegistrySection { key: INSTRUCTIONS_KEY.into() }];
        assert_eq!(
            error_message(&validate_extension(&reserved).unwrap_err()),
            "Section key instructions is reserved for the agent's instructions"
        );
        let mut duplicate_section = ext("dupsec");
        duplicate_section.sections = vec![RegistrySection { key: "one".into() }, RegistrySection { key: "one".into() }];
        assert_eq!(
            error_message(&validate_extension(&duplicate_section).unwrap_err()),
            "Extension dupsec has two sections with key one"
        );
    }

    fn error_name(error: &ThrownValue) -> &str {
        match error {
            ThrownValue::Error(error) => &error.name,
            _ => "",
        }
    }

    #[test]
    fn install_replace_in_place_and_collision_throws() {
        let mut registry = Registry::new();
        let mut a = ext("a");
        a.tools = vec![RegistryTool { name: "t1".into(), callers: None, deferred: None }];
        registry.install(a).expect("install a");
        let mut b = ext("b");
        b.tasks = vec![Rc::new(AnyTask {
            definition: TaskDefinitionRef {
                name: "b.task".into(),
                version: 1.0,
                initial: Rc::new(|_| Ok(json!({}))),
                phases: Rc::new(Vec::new()),
            },
        })];
        registry.install(b).expect("install b");
        let mut a2 = ext("a");
        a2.tools = vec![RegistryTool { name: "t1b".into(), callers: None, deferred: None }];
        registry.install(a2).expect("replace a");
        let snapshot = registry.snapshot();
        let installed: Vec<String> = snapshot.installed().iter().map(|e| e.name.clone()).collect();
        assert_eq!(installed, ["a", "b"]);
        let tools: Vec<String> = snapshot.tools().iter().map(|(_, tool)| tool.name.clone()).collect();
        assert_eq!(tools, ["t1b"]);
        let mut shadow = ext("shadow");
        shadow.tasks = vec![Rc::new(AnyTask {
            definition: TaskDefinitionRef {
                name: "pi.generation".into(),
                version: 9.0,
                initial: Rc::new(|_| Ok(json!({}))),
                phases: Rc::new(Vec::new()),
            },
        })];
        let error = registry.install(shadow).unwrap_err();
        assert_eq!(error_message(&error), "Task pi.generation of extension shadow is already installed");
        assert_eq!(registry.snapshot().installed().len(), 2);
        let mut x = ext("x");
        x.tasks = vec![Rc::new(AnyTask {
            definition: TaskDefinitionRef {
                name: "b.task".into(),
                version: 1.0,
                initial: Rc::new(|_| Ok(json!({}))),
                phases: Rc::new(Vec::new()),
            },
        })];
        assert_eq!(
            error_message(&registry.install(x).unwrap_err()),
            "Task b.task of extension x is already installed"
        );
    }

    #[test]
    fn uninstall_unknown_without_listener() {
        let mut registry = Registry::new();
        let fired = Rc::new(std::cell::Cell::new(0u32));
        let counter = Rc::clone(&fired);
        registry.subscribe(Rc::new(move || counter.set(counter.get() + 1)));
        registry.uninstall("ghost").expect("unknown uninstall");
        assert_eq!(fired.get(), 0);
        registry.install(ext("a")).expect("install");
        registry.uninstall("a").expect("uninstall");
        assert_eq!(fired.get(), 2);
        assert!(registry.snapshot().installed().is_empty());
    }

    #[test]
    fn unsubscribe_by_slot_listener_other_remains_registered() {
        let mut registry = Registry::new();
        let a = Rc::new(std::cell::Cell::new(0u32));
        let b = Rc::new(std::cell::Cell::new(0u32));
        let token_a = {
            let a = Rc::clone(&a);
            registry.subscribe(Rc::new(move || a.set(a.get() + 1)))
        };
        let token_b = {
            let b = Rc::clone(&b);
            registry.subscribe(Rc::new(move || b.set(b.get() + 1)))
        };
        assert_ne!(token_a, token_b, "two listeners yield distinct tokens");
        registry.unsubscribe(token_a);
        registry.install(ext("x")).expect("first publish");
        assert_eq!(a.get(), 0, "listener A unsubscribed and does not fire");
        assert_eq!(b.get(), 1, "listener B remains registered and fires once");
        registry.unsubscribe(token_a);
        registry.install(ext("y")).expect("second publish");
        assert_eq!(a.get(), 0);
        assert_eq!(b.get(), 2, "B fires again without position shift");
        registry.unsubscribe(token_b);
        registry.install(ext("z")).expect("third publish");
        assert_eq!(b.get(), 2, "B stops after its own unsubscribe");
    }
}
