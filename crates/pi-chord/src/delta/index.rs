use serde_json::Value;

use crate::errors::ChordFailure;

#[derive(Clone, Debug, PartialEq)]
pub enum Seg {
    Key(String),
    Index(f64),
}

impl Seg {
    pub fn to_js_string(&self) -> String {
        match self {
            Seg::Key(key) => key.clone(),
            Seg::Index(index) => crate::jscompat::js_number_to_string(*index),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Seg::Key(key) => Value::String(key.clone()),
            Seg::Index(index) => crate::jscompat::js_number_value(*index),
        }
    }

    pub fn cache_key(&self) -> String {
        match self {
            Seg::Key(key) => key.clone(),
            Seg::Index(index) => crate::jscompat::js_number_to_string(*index),
        }
    }

}

/// `Path` (index.ts:15).
pub type Path = Vec<Seg>;
pub type NonEmptyPath = Vec<Seg>;

#[derive(Clone, Debug, PartialEq)]
pub enum PathRef {
    Path(Path),
    Id(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Replace(Value),
    /// `["s", path, value]`.
    Set(NonEmptyPath, Value),
    /// `["d", path]`.
    Delete(NonEmptyPath),
    /// `["a", path, text]`.
    Append(NonEmptyPath, String),
    /// `["t", path, count]`.
    Truncate(NonEmptyPath, f64),
    /// `["p", path, index, remove, items]`.
    Splice(Path, f64, f64, Vec<Value>),
    /// `["m", path, permutation]` — `new[i] = old[permutation[i]]`.
    Permute(Path, Vec<f64>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum WireOp {
    Replace(Value),
    Define(f64, Path),
    Set(Option<PathRef>, Value),
    Delete(Option<PathRef>),
    Append(Option<PathRef>, String),
    Truncate(Option<PathRef>, f64),
    Splice(Option<PathRef>, f64, f64, Vec<Value>),
    Permute(Option<PathRef>, Vec<f64>),
}

pub const RESERVED_SEGMENTS: [&str; 3] = ["__proto__", "constructor", "prototype"];

pub fn path_to_json(path: &[Seg]) -> Value {
    Value::Array(path.iter().map(Seg::to_json).collect())
}

pub fn path_from_json(value: &Value) -> Option<Path> {
    let items = value.as_array()?;
    let mut path = Vec::with_capacity(items.len());
    for item in items {
        if let Some(key) = item.as_str() {
            path.push(Seg::Key(key.to_string()));
        } else if let Some(index) = item.as_f64() {
            path.push(Seg::Index(index));
        } else {
            return None;
        }
    }
    Some(path)
}

pub fn unsafe_path_error(segment: &Seg) -> ChordFailure {
    ChordFailure::Generic(format!(
        "{} path segment: {}",
        UNSAFE_SEGMENT_WORD,
        segment.to_js_string()
    ))
}

const UNSAFE_SEGMENT_WORD: &str = "unsafe";

pub fn path_error(path: &Value) -> ChordFailure {
    ChordFailure::Generic(format!("unresolvable path: {}", crate::jscompat::js_json_stringify(path)))
}

fn type_error(message: impl Into<String>) -> ChordFailure {
    ChordFailure::Type(message.into())
}

/// `isReplace` (index.ts:70).
pub fn is_replace(op: &Op) -> bool {
    matches!(op, Op::Replace(_))
}

pub fn is_base(ops: &[Op]) -> bool {
    matches!(ops.first(), Some(Op::Replace(_)))
}

// ─── assertValidOp (index.ts:166) ────────────────────────────────────────────

pub fn assert_valid_op(op: &Value) -> Result<Op, ChordFailure> {
    let Some(items) = op.as_array() else {
        return Err(type_error("op is not a tuple"));
    };
    if items.is_empty() {
        return Err(type_error("op is not a tuple"));
    }
    let verb = items[0].as_str().unwrap_or("");
    let arity_error = |name: &str| type_error(format!("{} arity", name));
    match verb {
        "r" => {
            if items.len() != 2 {
                return Err(arity_error("r"));
            }
            Ok(Op::Replace(items[1].clone()))
        }
        "s" => {
            if items.len() != 3 {
                return Err(arity_error("s"));
            }
            assert_path_arg(&items[1], true)?;
            Ok(Op::Set(
                path_from_json(&items[1]).expect("validated by assert_path_arg"),
                items[2].clone(),
            ))
        }
        "d" => {
            if items.len() != 2 {
                return Err(arity_error("d"));
            }
            assert_path_arg(&items[1], true)?;
            Ok(Op::Delete(path_from_json(&items[1]).expect("validated by assert_path_arg")))
        }
        "a" => {
            if items.len() != 3 || items[2].as_str().is_none() {
                return Err(type_error("a shape"));
            }
            assert_path_arg(&items[1], true)?;
            Ok(Op::Append(
                path_from_json(&items[1]).expect("validated by assert_path_arg"),
                items[2].as_str().unwrap().to_string(),
            ))
        }
        "t" => {
            let valid_count = items[2].as_f64().map(|n| is_js_integer(n) && n >= 0.0).unwrap_or(false);
            if items.len() != 3 || !valid_count {
                return Err(type_error("t shape"));
            }
            assert_path_arg(&items[1], true)?;
            Ok(Op::Truncate(
                path_from_json(&items[1]).expect("validated by assert_path_arg"),
                items[2].as_f64().unwrap(),
            ))
        }
        "p" => {
            if items.len() != 5 {
                return Err(arity_error("p"));
            }
            assert_path_arg(&items[1], false)?;
            if !items[2].as_f64().map(|n| is_js_integer(n) && n >= 0.0).unwrap_or(false) {
                return Err(type_error("p index"));
            }
            if !items[3].as_f64().map(|n| is_js_integer(n) && n >= 0.0).unwrap_or(false) {
                return Err(type_error("p remove"));
            }
            if !items[4].is_array() {
                return Err(type_error("p items"));
            }
            Ok(Op::Splice(
                path_from_json(&items[1]).expect("validated by assert_path_arg"),
                items[2].as_f64().unwrap(),
                items[3].as_f64().unwrap(),
                items[4].as_array().unwrap().clone(),
            ))
        }
        "m" => {
            if items.len() != 3 {
                return Err(arity_error("m"));
            }
            assert_path_arg(&items[1], false)?;
            let permutation = assert_permutation(&items[2])?;
            Ok(Op::Permute(
                path_from_json(&items[1]).expect("validated by assert_path_arg"),
                permutation,
            ))
        }
        other => Err(type_error(format!("unknown op verb: {}", other))),
    }
}

/// `Number.isInteger`.
fn is_js_integer(n: f64) -> bool {
    n.is_finite() && n.fract() == 0.0
}

fn assert_path_arg(p: &Value, non_empty: bool) -> Result<(), ChordFailure> {
    if !p.is_array() {
        return Err(type_error("path is not an array"));
    }
    if non_empty && p.as_array().unwrap().is_empty() {
        return Err(type_error("path is empty"));
    }
    assert_safe_path_value(p)
}

/// `assertPermutation` (index.ts:213) — `m permutation is not an array` /
/// `m permutation is not a bijection`.
fn assert_permutation(value: &Value) -> Result<Vec<f64>, ChordFailure> {
    let Some(items) = value.as_array() else {
        return Err(type_error("m permutation is not an array"));
    };
    let length = items.len();
    let mut seen = vec![false; length];
    let mut out = Vec::with_capacity(length);
    for item in items {
        let Some(index) = item.as_f64() else {
            return Err(type_error("m permutation is not a bijection"));
        };
        if !is_js_integer(index) || index < 0.0 || index >= length as f64 {
            return Err(type_error("m permutation is not a bijection"));
        }
        let at = index as usize;
        if seen[at] {
            return Err(type_error("m permutation is not a bijection"));
        }
        seen[at] = true;
        out.push(index);
    }
    Ok(out)
}

/// `assertSafePath` (index.ts:293).
pub fn assert_safe_path(path: &[Seg]) -> Result<(), ChordFailure> {
    for seg in path {
        match seg {
            Seg::Key(key) => {
                if RESERVED_SEGMENTS.contains(&key.as_str()) {
                    return Err(unsafe_path_error(seg));
                }
            }
            Seg::Index(index) => {
                if !is_js_integer(*index) || *index < 0.0 {
                    return Err(unsafe_path_error(seg));
                }
            }
        }
    }
    Ok(())
}

fn assert_safe_path_value(p: &Value) -> Result<(), ChordFailure> {
    let path = path_from_json(p).ok_or_else(|| type_error("path is not an array"))?;
    assert_safe_path(&path)
}

// ─── assertValidWireOp (index.ts:225) ────────────────────────────────────────

pub fn assert_valid_wire_op(op: &Value) -> Result<WireOp, ChordFailure> {
    let Some(items) = op.as_array() else {
        return Err(type_error("op is not a tuple"));
    };
    if items.is_empty() {
        return Err(type_error("op is not a tuple"));
    }
    let verb = items[0].as_str().unwrap_or("");
    let ok_ref = |r: &Value| -> Result<PathRef, ChordFailure> {
        if let Some(id) = r.as_f64() {
            if !is_js_integer(id) || id < 0.0 {
                return Err(type_error("bad path id"));
            }
            return Ok(PathRef::Id(id));
        }
        if !r.is_array() {
            return Err(type_error("path is not an array"));
        }
        assert_safe_path_value(r)?;
        Ok(PathRef::Path(path_from_json(r).expect("already validated")))
    };
    let arity_error = |name: &str| type_error(format!("{} arity", name));
    match verb {
        "r" => {
            if items.len() != 2 {
                return Err(arity_error("r"));
            }
            Ok(WireOp::Replace(items[1].clone()))
        }
        "#" => {
            let valid = items.len() == 3
                && items[1].as_f64().map(|n| is_js_integer(n) && n >= 0.0).unwrap_or(false)
                && items[2].is_array();
            if !valid {
                return Err(type_error("# shape"));
            }
            assert_safe_path_value(&items[2])?;
            Ok(WireOp::Define(
                items[1].as_f64().unwrap(),
                path_from_json(&items[2]).expect("already validated"),
            ))
        }
        "s" => {
            if items.len() == 3 {
                let r = ok_ref(&items[1])?;
                Ok(WireOp::Set(Some(r), items[2].clone()))
            } else if items.len() == 2 {
                Ok(WireOp::Set(None, items[1].clone()))
            } else {
                Err(arity_error("s"))
            }
        }
        "d" => {
            if items.len() == 2 {
                let r = ok_ref(&items[1])?;
                Ok(WireOp::Delete(Some(r)))
            } else if items.len() == 1 {
                Ok(WireOp::Delete(None))
            } else {
                Err(arity_error("d"))
            }
        }
        "a" => {
            if items.len() == 3 {
                let r = ok_ref(&items[1])?;
                let Some(text) = items[2].as_str() else {
                    return Err(type_error("a value"));
                };
                Ok(WireOp::Append(Some(r), text.to_string()))
            } else if items.len() == 2 {
                let Some(text) = items[1].as_str() else {
                    return Err(type_error("a value"));
                };
                Ok(WireOp::Append(None, text.to_string()))
            } else {
                Err(arity_error("a"))
            }
        }
        "t" => {
            let integer = |v: &Value| v.as_f64().map(|n| is_js_integer(n) && n >= 0.0).unwrap_or(false);
            if items.len() == 3 {
                let r = ok_ref(&items[1])?;
                if !integer(&items[2]) {
                    return Err(type_error("t count"));
                }
                Ok(WireOp::Truncate(Some(r), items[2].as_f64().unwrap()))
            } else if items.len() == 2 {
                if !integer(&items[1]) {
                    return Err(type_error("t count"));
                }
                Ok(WireOp::Truncate(None, items[1].as_f64().unwrap()))
            } else {
                Err(arity_error("t"))
            }
        }
        "p" => {
            let (index, remove, items_value) = match items.len() {
                5 => (Some(items[2].clone()), Some(items[3].clone()), Some(items[4].clone())),
                4 => (Some(items[1].clone()), Some(items[2].clone()), Some(items[3].clone())),
                _ => (None, None, None),
            };
            let Some(items_value) = items_value else {
                return Err(type_error("p arity"));
            };
            let r = if items.len() == 5 { Some(ok_ref(&items[1])?) } else { None };
            if !index.as_ref().map(|v| v.as_f64().map(|n| is_js_integer(n) && n >= 0.0).unwrap_or(false)).unwrap_or(false) {
                return Err(type_error("p index"));
            }
            if !remove.as_ref().map(|v| v.as_f64().map(|n| is_js_integer(n) && n >= 0.0).unwrap_or(false)).unwrap_or(false) {
                return Err(type_error("p remove"));
            }
            if !items_value.is_array() {
                return Err(type_error("p items"));
            }
            Ok(WireOp::Splice(
                r,
                index.unwrap().as_f64().unwrap(),
                remove.unwrap().as_f64().unwrap(),
                items_value.as_array().unwrap().clone(),
            ))
        }
        "m" => {
            let r = if items.len() == 3 { Some(ok_ref(&items[1])?) } else if items.len() == 2 { None } else {
                return Err(arity_error("m"));
            };
            let permutation = assert_permutation(items.last().unwrap())?;
            Ok(WireOp::Permute(r, permutation))
        }
        other => Err(type_error(format!("unknown op verb: {}", other))),
    }
}

// ─── Overlap & ownedSlice (index.ts:87/118) ──────────────────────────────────

pub fn overlap(a: &str, b: &str, scan: usize) -> usize {
    overlap_full(a, b, scan, 64, 8)
}

pub fn overlap_full(a: &str, b: &str, scan: usize, probe: usize, max_candidates: usize) -> usize {
    let a16: Vec<u16> = a.encode_utf16().collect();
    let b16: Vec<u16> = b.encode_utf16().collect();
    if a16.is_empty() || b16.is_empty() || scan == 0 {
        return 0;
    }
    let tail: &[u16] = if a16.len() > scan { &a16[a16.len() - scan..] } else { &a16[..] };

    let mut h = probe.min(b16.len());
    loop {
        let head = &b16[..h];
        let mut tried = 0usize;
        let mut k = index_of(tail, head, 0);
        while let Some(at) = k {
            tried += 1;
            if tried > max_candidates {
                break;
            }
            let n = tail.len() - at;
            if n <= b16.len() && tail[at..] == b16[..n] {
                return n;
            }
            k = index_of(tail, head, at + 1);
        }
        if h == 1 {
            break;
        }
        h = 1;
    }
    0
}

fn index_of(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() || from > haystack.len() {
        return None;
    }
    if from + needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&at| &haystack[at..at + needle.len()] == needle)
}

pub fn owned_slice(text: &str, start: usize) -> String {
    owned_slice_end(text, start, text.encode_utf16().count())
}

pub fn owned_slice_end(text: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let start = start.min(units.len());
    let end = end.min(units.len()).max(start);
    String::from_utf16_lossy(&units[start..end])
}

pub fn js_slice_utf16(text: &str, start: usize) -> String {
    owned_slice_end(text, start, usize::MAX)
}

// ─── Applier (index.ts:322-544) ──────────────────────────────────────────────

pub fn apply(target: Option<Value>, ops: &[Op]) -> Result<Value, ChordFailure> {
    apply_ops(target, ops)
}

fn apply_ops(target: Option<Value>, ops: &[Op]) -> Result<Value, ChordFailure> {
    let mut root = target;

    for op in ops {
        match op {
            Op::Replace(value) => {
                root = Some(value.clone());
                continue;
            }
            Op::Splice(path, index, remove, items) => {
                let container = if path.is_empty() {
                    root.clone().ok_or_else(|| path_error(&Value::Array(vec![])))?
                } else {
                    resolve(&root.clone().unwrap_or(Value::Null), path)?
                };
                let mut array = match container {
                    Value::Array(array) => array,
                    _ => return Err(path_error(&path_to_json(path))),
                };
                let index = (*index as usize).min(array.len());
                let remove = (*remove as usize).min(array.len() - index);
                array.splice(index..index + remove, Vec::<Value>::new());
                let chunk_size = 10_000;
                let mut offset = 0usize;
                while offset < items.len() {
                    let end = (offset + chunk_size).min(items.len());
                    let chunk: Vec<Value> = items[offset..end].to_vec();
                    let at = (index + offset).min(array.len());
                    array.splice(at..at, chunk);
                    offset = end;
                }
                set_container(&mut root, path, Value::Array(array))?;
                continue;
            }
            Op::Permute(path, permutation) => {
                let container = if path.is_empty() {
                    root.clone().ok_or_else(|| path_error(&Value::Array(vec![])))?
                } else {
                    resolve(&root.clone().unwrap_or(Value::Null), path)?
                };
                let mut array = match container {
                    Value::Array(array) => array,
                    _ => return Err(path_error(&path_to_json(path))),
                };
                if array.len() != permutation.len() {
                    return Err(path_error(&path_to_json(path)));
                }
                let previous = array.clone();
                for (index, source) in permutation.iter().enumerate() {
                    array[index] = previous[*source as usize].clone();
                }
                set_container(&mut root, path, Value::Array(array))?;
                continue;
            }
            _ => {}
        }

        let (path, action) = match op {
            Op::Set(path, value) => (path, ('s', Some(value))),
            Op::Delete(path) => (path, ('d', None)),
            Op::Append(path, text) => (path, ('a', Some(&Value::String(text.clone())))),
            Op::Truncate(path, count) => (path, ('t', Some(&Value::from(*count)))),
            _ => unreachable!("handled above"),
        };
        let parent_path = &path[..path.len() - 1];
        let key = path[path.len() - 1].clone();
        let parent = resolve(&root.clone().unwrap_or(Value::Null), parent_path)?;
        match (&parent, &key) {
            (Value::Array(_), Seg::Key(_)) => return Err(unsafe_path_error(&key)),
            (Value::Array(array), Seg::Index(index)) => {
                if *index > array.len() as f64 {
                    return Err(unsafe_path_error(&key));
                }
            }
            _ => {}
        }
        let mut new_parent = parent.clone();
        match action {
            ('s', Some(value)) => write_key(&mut new_parent, &key, value.clone()),
            ('d', _) => match (&mut new_parent, &key) {
                (Value::Array(array), Seg::Index(index)) => {
                    let at = *index as usize;
                    if at >= array.len() {
                        return Err(path_error(&path_to_json(path)));
                    }
                    array.remove(at);
                }
                (Value::Object(object), _) => {
                    object.shift_remove(&key.cache_key());
                }
                _ => return Err(path_error(&path_to_json(path))),
            },
            ('a', Some(Value::String(text))) => {
                let current = read_key(&new_parent, &key);
                let Some(Value::String(current)) = current else {
                    return Err(path_error(&path_to_json(path)));
                };
                write_key(&mut new_parent, &key, Value::String(format!("{}{}", current, text)));
            }
            ('t', Some(Value::Number(count))) => {
                let current = read_key(&new_parent, &key);
                let Some(Value::String(current)) = current else {
                    return Err(path_error(&path_to_json(path)));
                };
                let count = count.as_f64().unwrap_or(0.0) as usize;
                write_key(&mut new_parent, &key, Value::String(js_slice_utf16(&current, count)));
            }
            _ => unreachable!("op type covered"),
        }
        set_container(&mut root, parent_path, new_parent)?;
    }
    Ok(root.unwrap_or(Value::Null))
}

fn set_container(root: &mut Option<Value>, path: &[Seg], container: Value) -> Result<(), ChordFailure> {
    if path.is_empty() {
        *root = Some(container);
        return Ok(());
    }
    let current = root.clone().unwrap_or(Value::Null);
    let mut updated = current;
    write_at(&mut updated, path, container)?;
    *root = Some(updated);
    Ok(())
}

fn resolve(root: &Value, path: &[Seg]) -> Result<Value, ChordFailure> {
    let node = resolve_value(root, path)?;
    match node {
        Value::Object(_) | Value::Array(_) => Ok(node),
        _ => Err(path_error(&path_to_json(path))),
    }
}

/// `resolveValue` (index.ts:527) — own properties only.
fn resolve_value(root: &Value, path: &[Seg]) -> Result<Value, ChordFailure> {
    let mut node = root.clone();
    for seg in path {
        let is_container = matches!(node, Value::Object(_) | Value::Array(_));
        if !is_container {
            return Err(path_error(&path_to_json(path)));
        }
        if let Value::Array(_) = node {
            if matches!(seg, Seg::Key(_)) {
                return Err(unsafe_path_error(seg));
            }
        }
        let read = read_key(&node, seg);
        let Some(value) = read else {
            return Err(path_error(&path_to_json(path)));
        };
        node = value;
    }
    Ok(node)
}

fn read_key(container: &Value, key: &Seg) -> Option<Value> {
    match (container, key) {
        (Value::Object(object), _) => object.get(&key.cache_key()).cloned(),
        (Value::Array(array), Seg::Index(index)) => {
            let at = *index as usize;
            if *index >= 0.0 && at < array.len() && index.fract() == 0.0 {
                Some(array[at].clone())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn write_key(container: &mut Value, key: &Seg, value: Value) {
    match (container, key) {
        (Value::Object(object), _) => {
            object.insert(key.cache_key(), value);
        }
        (Value::Array(array), Seg::Index(index)) => {
            let at = *index as usize;
            if *index >= 0.0 && index.fract() == 0.0 && at < array.len() {
                array[at] = value;
            } else if *index >= 0.0 && index.fract() == 0.0 && at == array.len() {
                array.push(value);
            }
        }
        _ => {}
    }
}

fn write_at(root: &mut Value, path: &[Seg], container: Value) -> Result<(), ChordFailure> {
    let Some(last) = path.last() else {
        *root = container;
        return Ok(());
    };
    if path.len() == 1 {
        write_key(root, last, container);
        return Ok(());
    }
    let Some(mut next) = read_key(root, &path[0]) else {
        return Err(path_error(&path_to_json(path)));
    };
    write_at(&mut next, &path[1..], container)?;
    write_key(root, &path[0], next);
    Ok(())
}

// ─── applyImmutable / applyImmutableBatches (index.ts:423-525) ───────────────

pub fn apply_immutable(target: Option<Value>, ops: &[Op]) -> Result<Value, ChordFailure> {
    apply_immutable_batches(target, std::iter::once(ops))
}

pub fn apply_immutable_batches<'a, I>(target: Option<Value>, batches: I) -> Result<Value, ChordFailure>
where
    I: IntoIterator<Item = &'a [Op]>,
{
    let mut root = target.unwrap_or(Value::Null);
    let mut owned: Vec<Vec<Seg>> = Vec::new();
    for ops in batches {
        for op in ops {
            if let Op::Replace(value) = op {
                root = value.clone();
                continue;
            }
            if let Op::Splice(path, index, delete_count, items) = op {
                if let Some(appended) = append_copy_op(&root, path, *index, *delete_count, items, &mut owned) {
                    root = appended;
                    continue;
                }
            }
            let copy_path: &[Seg] = match op {
                Op::Splice(path, ..) | Op::Permute(path, _) => path,
                Op::Set(path, _) | Op::Delete(path) | Op::Append(path, _) | Op::Truncate(path, _) => {
                    &path[..path.len() - 1]
                }
                Op::Replace(_) => unreachable!("handled above"),
            };
            root = copy_containers(root, copy_path, &mut owned)?;
            root = apply_ops(Some(root), std::slice::from_ref(op))?;
        }
    }
    Ok(root)
}

fn append_copy_op(
    root: &Value,
    path: &[Seg],
    index: f64,
    delete_count: f64,
    items: &[Value],
    owned: &mut Vec<Vec<Seg>>,
) -> Option<Value> {
    if delete_count != 0.0 {
        return None;
    }
    let mut target = root.clone();
    for seg in path {
        let valid = match seg {
            Seg::Key(key) => !RESERVED_SEGMENTS.contains(&key.as_str())
                && matches!(target, Value::Object(_)),
            Seg::Index(index) => index.fract() == 0.0 && *index >= 0.0 && matches!(target, Value::Array(_)),
        };
        if !valid || !has_own(&target, seg) {
            return None;
        }
        target = read_key(&target, seg).expect("has_own confirmed");
    }
    let array = target.as_array()?;
    if owned.iter().any(|p| p == path) || index != array.len() as f64 {
        return None;
    }
    let mut appended = array.clone();
    appended.extend(items.iter().cloned());
    owned.push(path.to_vec());
    if path.is_empty() {
        return Some(Value::Array(appended));
    }
    let parent_path = &path[..path.len() - 1];
    let copied_root = copy_containers(root.clone(), parent_path, owned).ok()?;
    let mut parent = resolve(&copied_root, parent_path).ok()?;
    write_key(&mut parent, path.last()?, Value::Array(appended));
    let mut result = copied_root;
    write_at(&mut result, parent_path, parent).ok()?;
    Some(result)
}

fn has_own(container: &Value, key: &Seg) -> bool {
    read_key(container, key).is_some()
}

fn copy_containers(root: Value, path: &[Seg], owned: &mut Vec<Vec<Seg>>) -> Result<Value, ChordFailure> {
    let copy = |value: &Value| -> Result<Value, ChordFailure> {
        match value {
            Value::Array(array) => Ok(Value::Array(array.clone())),
            Value::Object(_) => Ok(value.clone()),
            _ => Err(path_error(&path_to_json(path))),
        }
    };
    if !matches!(root, Value::Object(_) | Value::Array(_)) {
        return Err(path_error(&path_to_json(path)));
    }
    let mut copied_root = root;
    if !owned.iter().any(|p| p.is_empty()) {
        let copied = copy(&copied_root)?;
        owned.push(Vec::new());
        copied_root = copied;
    }
    let mut destination = copied_root.clone();
    for (depth, segment) in path.iter().enumerate() {
        if !has_own(&destination, segment) {
            return Err(path_error(&path_to_json(path)));
        }
        if matches!(destination, Value::Array(_)) && matches!(segment, Seg::Key(_)) {
            return Err(unsafe_path_error(segment));
        }
        let child = read_key(&destination, segment).expect("has_own confirmed");
        if !matches!(child, Value::Object(_) | Value::Array(_)) {
            return Err(path_error(&path_to_json(path)));
        }
        let child_path = path[..=depth].to_vec();
        if owned.iter().any(|p| *p == child_path) {
            destination = child;
            continue;
        }
        let copied_child = copy(&child)?;
        owned.push(child_path.clone());
        write_at_path(&mut copied_root, &child_path, copied_child.clone());
        destination = copied_child;
    }
    Ok(copied_root)
}

fn write_at_path(root: &mut Value, path: &[Seg], value: Value) {
    let mut node = root;
    for seg in path {
        node = match (node, seg) {
            (Value::Object(map), seg) => map
                .get_mut(&seg.cache_key())
                .expect("segment container exists"),
            (Value::Array(array), Seg::Index(index)) => {
                &mut array[*index as usize]
            }
            _ => unreachable!("container guaranteed by copy_containers"),
        };
    }
    *node = value;
}

// ─── Codec (index.ts:560-742) ────────────────────────────────────────────────

/// `pathKey` (index.ts:560) — `JSON.stringify(path)`.
fn path_key(path: &[Seg]) -> String {
    crate::jscompat::js_json_stringify(&path_to_json(path))
}

#[derive(Default)]
pub struct Encoder {
    seen: Vec<String>,
    ids: Vec<(String, f64)>,
    next_id: f64,
    previous: Option<String>,
}

impl Encoder {
    pub fn new() -> Encoder {
        Encoder::default()
    }

    /// `encode(ops)` (index.ts:576).
    pub fn encode(&mut self, ops: &[Op]) -> Vec<WireOp> {
        self.previous = None;
        let mut out: Vec<WireOp> = Vec::new();
        for op in ops {
            if let Op::Replace(value) = op {
                out.push(WireOp::Replace(value.clone()));
                self.seen.clear();
                self.ids.clear();
                self.next_id = 0.0;
                self.previous = None;
                continue;
            }
            let path: &[Seg] = match op {
                Op::Set(path, _)
                | Op::Delete(path)
                | Op::Append(path, _)
                | Op::Truncate(path, _)
                | Op::Splice(path, ..)
                | Op::Permute(path, _) => path,
                Op::Replace(_) => unreachable!("handled above"),
            };
            let key = path_key(path);

            if self.previous.as_deref() == Some(key.as_str()) {
                match op {
                    Op::Set(_, value) => out.push(WireOp::Set(None, value.clone())),
                    Op::Delete(_) => out.push(WireOp::Delete(None)),
                    Op::Append(_, text) => out.push(WireOp::Append(None, text.clone())),
                    Op::Truncate(_, count) => out.push(WireOp::Truncate(None, *count)),
                    Op::Splice(_, index, remove, items) => {
                        out.push(WireOp::Splice(None, *index, *remove, items.clone()))
                    }
                    Op::Permute(_, permutation) => {
                        out.push(WireOp::Permute(None, permutation.clone()))
                    }
                    Op::Replace(_) => unreachable!("handled above"),
                }
                continue;
            }

            let mut r: PathRef = PathRef::Path(path.to_vec());
            if let Some((_, id)) = self.ids.iter().find(|(k, _)| *k == key) {
                r = PathRef::Id(*id);
            } else if self.seen.iter().any(|k| k == &key) {
                let id = self.next_id;
                self.next_id += 1.0;
                self.ids.push((key.clone(), id));
                out.push(WireOp::Define(id, path.to_vec()));
                r = PathRef::Id(id);
            } else {
                self.seen.push(key.clone());
            }

            match op {
                Op::Set(_, value) => out.push(WireOp::Set(Some(r), value.clone())),
                Op::Delete(_) => out.push(WireOp::Delete(Some(r))),
                Op::Append(_, text) => out.push(WireOp::Append(Some(r), text.clone())),
                Op::Truncate(_, count) => out.push(WireOp::Truncate(Some(r), *count)),
                Op::Splice(_, index, remove, items) => {
                    out.push(WireOp::Splice(Some(r), *index, *remove, items.clone()))
                }
                Op::Permute(_, permutation) => out.push(WireOp::Permute(Some(r), permutation.clone())),
                Op::Replace(_) => unreachable!("handled above"),
            }
            self.previous = Some(key);
        }
        out
    }
}

#[derive(Default)]
pub struct Decoder {
    paths: Vec<(f64, Path)>,
}

impl Decoder {
    pub fn new() -> Decoder {
        Decoder::default()
    }

    /// `decode(wire)` (index.ts:674).
    pub fn decode(&mut self, wire: &[Value]) -> Result<Vec<Op>, ChordFailure> {
        let mut previous: Option<Path> = None;
        let mut out: Vec<Op> = Vec::new();
        for op_value in wire {
            let wire_op = assert_valid_wire_op(op_value)?;
            match wire_op {
                WireOp::Define(id, path) => {
                    self.paths.retain(|(existing, _)| *existing != id);
                    self.paths.push((id, path));
                    continue;
                }
                WireOp::Replace(value) => {
                    out.push(Op::Replace(value));
                    self.paths.clear();
                    previous = None;
                    continue;
                }
                _ => {}
            }

            let short = match &wire_op {
                WireOp::Delete(r) => r.is_none(),
                WireOp::Set(r, _) | WireOp::Append(r, _) | WireOp::Truncate(r, _) | WireOp::Permute(r, _) => {
                    r.is_none()
                }
                WireOp::Splice(r, ..) => r.is_none(),
                _ => false,
            };

            let path: Path = if short {
                let Some(previous) = previous.clone() else {
                    return Err(path_error(&Value::Array(vec![])));
                };
                previous
            } else {
                let r = match &wire_op {
                    WireOp::Set(Some(r), _)
                    | WireOp::Delete(Some(r))
                    | WireOp::Append(Some(r), _)
                    | WireOp::Truncate(Some(r), _)
                    | WireOp::Splice(Some(r), ..)
                    | WireOp::Permute(Some(r), _) => r,
                    _ => unreachable!("short=false implies ref exists"),
                };
                let path = match r {
                    PathRef::Id(id) => {
                        let Some((_, resolved)) = self.paths.iter().find(|(existing, _)| existing == id) else {
                            return Err(path_error(&crate::jscompat::js_number_value(*id)));
                        };
                        resolved.clone()
                    }
                    PathRef::Path(path) => path.clone(),
                };
                previous = Some(path.clone());
                path
            };

            if !matches!(wire_op, WireOp::Splice(..) | WireOp::Permute(..)) && path.is_empty() {
                return Err(path_error(&path_to_json(&path)));
            }
            match wire_op {
                WireOp::Set(_, value) => out.push(Op::Set(path, value)),
                WireOp::Delete(_) => out.push(Op::Delete(path)),
                WireOp::Append(_, text) => out.push(Op::Append(path, text)),
                WireOp::Truncate(_, count) => out.push(Op::Truncate(path, count)),
                WireOp::Splice(_, index, remove, items) => {
                    out.push(Op::Splice(path, index, remove, items))
                }
                WireOp::Permute(_, permutation) => out.push(Op::Permute(path, permutation)),
                _ => unreachable!("r/# handled above"),
            }
        }
        Ok(out)
    }
}

pub fn op_to_json(op: &Op) -> Value {
    match op {
        Op::Replace(value) => Value::Array(vec![Value::String("r".to_string()), value.clone()]),
        Op::Set(path, value) => Value::Array(vec![
            Value::String("s".to_string()),
            path_to_json(path),
            value.clone(),
        ]),
        Op::Delete(path) => Value::Array(vec![Value::String("d".to_string()), path_to_json(path)]),
        Op::Append(path, text) => Value::Array(vec![
            Value::String("a".to_string()),
            path_to_json(path),
            Value::String(text.clone()),
        ]),
        Op::Truncate(path, count) => Value::Array(vec![
            Value::String("t".to_string()),
            path_to_json(path),
            crate::jscompat::js_number_value(*count),
        ]),
        Op::Splice(path, index, remove, items) => Value::Array(vec![
            Value::String("p".to_string()),
            path_to_json(path),
            crate::jscompat::js_number_value(*index),
            crate::jscompat::js_number_value(*remove),
            Value::Array(items.clone()),
        ]),
        Op::Permute(path, permutation) => Value::Array(vec![
            Value::String("m".to_string()),
            path_to_json(path),
            Value::Array(permutation.iter().map(|n| crate::jscompat::js_number_value(*n)).collect()),
        ]),
    }
}

pub fn wire_op_to_json(op: &WireOp) -> Value {
    match op {
        WireOp::Replace(value) => Value::Array(vec![Value::String("r".to_string()), value.clone()]),
        WireOp::Define(id, path) => Value::Array(vec![
            Value::String("#".to_string()),
            crate::jscompat::js_number_value(*id),
            path_to_json(path),
        ]),
        WireOp::Set(Some(r), value) => Value::Array(vec![
            Value::String("s".to_string()),
            path_ref_to_json(r),
            value.clone(),
        ]),
        WireOp::Set(None, value) => {
            Value::Array(vec![Value::String("s".to_string()), value.clone()])
        }
        WireOp::Delete(Some(r)) => {
            Value::Array(vec![Value::String("d".to_string()), path_ref_to_json(r)])
        }
        WireOp::Delete(None) => Value::Array(vec![Value::String("d".to_string())]),
        WireOp::Append(Some(r), text) => Value::Array(vec![
            Value::String("a".to_string()),
            path_ref_to_json(r),
            Value::String(text.clone()),
        ]),
        WireOp::Append(None, text) => {
            Value::Array(vec![Value::String("a".to_string()), Value::String(text.clone())])
        }
        WireOp::Truncate(Some(r), count) => Value::Array(vec![
            Value::String("t".to_string()),
            path_ref_to_json(r),
            crate::jscompat::js_number_value(*count),
        ]),
        WireOp::Truncate(None, count) => Value::Array(vec![
            Value::String("t".to_string()),
            crate::jscompat::js_number_value(*count),
        ]),
        WireOp::Splice(Some(r), index, remove, items) => Value::Array(vec![
            Value::String("p".to_string()),
            path_ref_to_json(r),
            crate::jscompat::js_number_value(*index),
            crate::jscompat::js_number_value(*remove),
            Value::Array(items.clone()),
        ]),
        WireOp::Splice(None, index, remove, items) => Value::Array(vec![
            Value::String("p".to_string()),
            crate::jscompat::js_number_value(*index),
            crate::jscompat::js_number_value(*remove),
            Value::Array(items.clone()),
        ]),
        WireOp::Permute(Some(r), permutation) => Value::Array(vec![
            Value::String("m".to_string()),
            path_ref_to_json(r),
            Value::Array(permutation.iter().map(|n| crate::jscompat::js_number_value(*n)).collect()),
        ]),
        WireOp::Permute(None, permutation) => Value::Array(vec![
            Value::String("m".to_string()),
            Value::Array(permutation.iter().map(|n| crate::jscompat::js_number_value(*n)).collect()),
        ]),
    }
}

fn path_ref_to_json(r: &PathRef) -> Value {
    match r {
        PathRef::Path(path) => path_to_json(path),
        PathRef::Id(id) => crate::jscompat::js_number_value(*id),
    }
}
