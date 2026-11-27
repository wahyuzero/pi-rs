use pi_ai::jssemantics::utf16_len;
use pi_chord::delta::{Draft, Seg};
use pi_chord::errors::ChordFailure;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum AssignPlan {
    Append { text: String },
    Keep,
    Fields(Vec<(PlanKey, AssignPlan)>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlanKey {
    Name(String),
    Index(f64),
}

fn same_value_zero(left: f64, right: f64) -> bool {
    left == right || (left.is_nan() && right.is_nan())
}

fn plan_for_name<'a>(fields: &'a [(PlanKey, AssignPlan)], name: &str) -> Option<&'a AssignPlan> {
    fields
        .iter()
        .find(|(key, _)| matches!(key, PlanKey::Name(candidate) if candidate == name))
        .map(|(_, plan)| plan)
}

fn plan_for_index<'a>(fields: &'a [(PlanKey, AssignPlan)], index: f64) -> Option<&'a AssignPlan> {
    fields
        .iter()
        .find(|(key, _)| matches!(key, PlanKey::Index(candidate) if same_value_zero(*candidate, index)))
        .map(|(_, plan)| plan)
}

pub fn assign_json(
    draft: &Draft,
    target: &[Seg],
    target_is_array: bool,
    key: &Seg,
    value: &Value,
    plan: Option<&AssignPlan>,
) -> Result<(), ChordFailure> {
    if matches!(plan, Some(AssignPlan::Keep)) {
        return Ok(());
    }
    let mut child = target.to_vec();
    child.push(key.clone());
    let current = draft.read_value(&child)?;
    let fields = match plan {
        Some(AssignPlan::Fields(fields)) => Some(fields),
        _ => None,
    };
    if let (Some(Value::Object(_)), Value::Object(value_map)) = (&current, value) {
        for name in draft.read_keys(&child)?.unwrap_or_default() {
            if !value_map.contains_key(&name) {
                let mut deletion = child.clone();
                deletion.push(Seg::Key(name));
                draft.delete(&deletion)?;
            }
        }
        for (name, item) in value_map {
            let child_plan = fields.and_then(|fields| plan_for_name(fields, name));
            assign_json(draft, &child, false, &Seg::Key(name.clone()), item, child_plan)?;
        }
        return Ok(());
    }
    if let (Some(Value::Array(current_items)), Value::Array(value_items)) = (&current, value) {
        if current_items.len() <= value_items.len() {
            for (index, item) in value_items.iter().enumerate() {
                if index < current_items.len() {
                    let child_plan =
                        fields.and_then(|fields| plan_for_index(fields, index as f64));
                    assign_json(draft, &child, true, &Seg::Index(index as f64), item, child_plan)?;
                } else {
                    draft.array_push(&child, vec![item.clone()])?;
                }
            }
            return Ok(());
        }
    }
    if let Some(AssignPlan::Append { text }) = plan {
        if let (Some(Value::String(current_text)), Value::String(value_text)) = (&current, value) {
            if !target_is_array
                && utf16_len(current_text) + utf16_len(text) == utf16_len(value_text)
            {
                draft.append_text_at(target, &key.to_js_string(), text)?;
                return Ok(());
            }
        }
    }
    if slot_changed(&current, value) {
        draft.set(&child, value.clone())?;
    }
    Ok(())
}

fn slot_changed(current: &Option<Value>, value: &Value) -> bool {
    match current {
        None => true,
        Some(current) => match (current, value) {
            (Value::Object(_), _)
            | (Value::Array(_), _)
            | (_, Value::Object(_))
            | (_, Value::Array(_)) => true,
            (Value::String(left), Value::String(right)) => left != right,
            (Value::Bool(left), Value::Bool(right)) => left != right,
            (Value::Null, Value::Null) => false,
            (Value::Number(left), Value::Number(right)) => {
                let left = left.as_f64().unwrap_or(f64::NAN);
                let right = right.as_f64().unwrap_or(f64::NAN);
                left != right
            }
            _ => true,
        },
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use pi_chord::delta::track;
    use serde_json::json;

    fn fields(entries: Vec<(Value, AssignPlan)>) -> AssignPlan {
        AssignPlan::Fields(
            entries
                .into_iter()
                .map(|(key, plan)| match key {
                    Value::String(name) => (PlanKey::Name(name), plan),
                    Value::Number(index) => (PlanKey::Index(index.as_f64().unwrap_or(0.0)), plan),
                    other => panic!("invalid plan key: {other}"),
                })
                .collect(),
        )
    }

    fn run(initial: Value, calls: Vec<(&str, Value, Option<AssignPlan>)>) -> (Value, Vec<Value>) {
        let tracker = track(initial).expect("valid root");
        let change = tracker.begin_change();
        let draft = change.draft().expect("draft is open");
        let root_is_array = tracker.value().is_array();
        for (key, value, plan) in calls {
            assign_json(&draft, &[], root_is_array, &Seg::Key(key.to_string()), &value, plan.as_ref())
                .expect("valid assign");
        }
        let prepared = change.prepare().expect("prepare");
        let ops = prepared.ops.iter().map(op_json).collect::<Vec<Value>>();
        tracker.adopt(prepared).expect("adopt");
        (tracker.value(), ops)
    }

    fn op_json(op: &pi_chord::delta::Op) -> Value {
        pi_chord::delta::op_to_json(op)
    }

    #[test]
    fn flat_only_key_changed_and_same_primitive_skipped() {
        let (value, ops) = run(
            json!({"text":"hi","n":1}),
            vec![("text", json!("hello"), None), ("n", json!(1), None)],
        );
        assert_eq!(value, json!({"text":"hello","n":1}));
        assert_eq!(ops, vec![json!(["s",["text"],"hello"])]);
    }

    #[test]
    fn nested_delete_set_and_keep_plan() {
        let (value, ops) = run(
            json!({"msg":{"a":1,"b":2,"c":3},"old":{"text":"old","other":1}}),
            vec![
                ("msg", json!({"b":2,"c":30,"d":4}), None),
                (
                    "old",
                    json!({"text":"new"}),
                    Some(fields(vec![(json!("text"), AssignPlan::Keep)])),
                ),
            ],
        );
        assert_eq!(value, json!({"msg":{"b":2,"c":30,"d":4},"old":{"text":"old"}}));
        assert_eq!(
            ops,
            vec![
                json!(["s",["msg","c"],30]),
                json!(["s",["msg","d"],4]),
                json!(["d",["msg","a"]]),
                json!(["d",["old","other"]]),
            ]
        );
    }

    #[test]
    fn append_plan_length_only_not_content() {
        let (value, ops) = run(
            json!({"msg":{"text":"hel"},"lie":"hel"}),
            vec![
                (
                    "msg",
                    json!({"text":"hello"}),
                    Some(fields(vec![(json!("text"), AssignPlan::Append { text: "lo".into() })])),
                ),
                ("lie", json!("hexlo"), Some(AssignPlan::Append { text: "lo".into() })),
            ],
        );
        assert_eq!(value, json!({"msg":{"text":"hello"},"lie":"hello"}));
        assert_eq!(
            ops,
            vec![json!(["a",["lie"],"lo"]), json!(["a",["msg","text"],"lo"])]
        );
    }

    #[test]
    fn append_plan_length_mismatch_falls_to_set() {
        let (value, ops) = run(
            json!({"t":"😀"}),
            vec![("t", json!("😀x"), Some(AssignPlan::Append { text: "!!".into() }))],
        );
        assert_eq!(value, json!({"t":"😀x"}));
        assert_eq!(ops, vec![json!(["a",["t"],"x"])]);
    }

    #[test]
    fn array_grows_recursive_and_shrinks() {
        let (value, ops) = run(
            json!({"list":[1,2],"same":[{"a":1},{"b":2}],"shrink":[1,2,3]}),
            vec![
                ("list", json!([1,2,3,4]), None),
                ("same", json!([{"a":10},{"b":2}]), None),
                ("shrink", json!([1]), None),
            ],
        );
        assert_eq!(
            value,
            json!({"list":[1,2,3,4],"same":[{"a":10},{"b":2}],"shrink":[1]})
        );
        assert_eq!(
            ops,
            vec![
                json!(["s",["shrink"],[1]]),
                json!(["p",["list"],2,0,[3,4]]),
                json!(["s",["same",0,"a"],10]),
            ]
        );
    }

    #[test]
    fn array_member_string_skips_append_plan() {
        let (value, ops) = run(
            json!({"list":["hel"],"deep":[{"t":"hel"},{"t":"x"}]}),
            vec![
                (
                    "list",
                    json!(["hello"]),
                    Some(fields(vec![(json!(0), AssignPlan::Append { text: "lo".into() })])),
                ),
                (
                    "deep",
                    json!([{"t":"hello"},{"t":"x"}]),
                    Some(fields(vec![(
                        json!(0),
                        fields(vec![(json!("t"), AssignPlan::Append { text: "lo".into() })]),
                    )])),
                ),
            ],
        );
        assert_eq!(value, json!({"list":["hello"],"deep":[{"t":"hello"},{"t":"x"}]}));
        assert_eq!(
            ops,
            vec![json!(["a",["list",0],"lo"]), json!(["a",["deep",0,"t"],"lo"])]
        );
    }

    #[test]
    fn hostile_proto_key_data_plain_and_fold_reserved() {
        let (value, ops) = run(
            json!({"a":1,"obj":{"a":1}}),
            vec![
                ("obj", json!({"__proto__":1,"x":2}), None),
                ("inner", json!({"deep":{"__proto__":5}}), None),
            ],
        );
        assert_eq!(
            value,
            json!({"a":1,"obj":{"__proto__":1,"x":2},"inner":{"deep":{"__proto__":5}}})
        );
        assert_eq!(
            ops,
            vec![
                json!(["s",["inner"],{"deep":{"__proto__":5}}]),
                json!(["s",["obj"],{"__proto__":1,"x":2}]),
            ]
        );
    }

    #[test]
    fn string_without_plan_distinguished_emit_chord() {
        let (value, ops) = run(
            json!({"t":"hel","d":"abcdefgh","x":"aaa"}),
            vec![("t", json!("hello-world"), None), ("d", json!("xyzefgh"), None), ("x", json!("bbb"), None)],
        );
        assert_eq!(value, json!({"t":"hello-world","d":"xyzefgh","x":"bbb"}));
        assert_eq!(
            ops,
            vec![
                json!(["a",["t"],"lo-world"]),
                json!(["s",["d"],"xyzefgh"]),
                json!(["s",["x"],"bbb"]),
            ]
        );
    }

    #[test]
    fn equality_primitive_js_zero_negative_and_decimal() {
        let (value, ops) = run(
            json!({"z":0,"n":1}),
            vec![("z", json!(-0.0), None), ("n", json!(1.0), None)],
        );
        assert_eq!(value, json!({"z":0,"n":1}));
        assert!(ops.is_empty());
    }

    #[test]
    fn slot_empty_and_null_value() {
        let (value, ops) = run(
            json!({"n":{"a":1}}),
            vec![("fresh", json!({"x":1}), None), ("n", json!(Value::Null), None)],
        );
        assert_eq!(value, json!({"n":null,"fresh":{"x":1}}));
        assert_eq!(ops, vec![json!(["s",["fresh"],{"x":1}]), json!(["s",["n"],null])]);
    }
}
