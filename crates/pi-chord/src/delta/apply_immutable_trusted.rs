use serde_json::Value;

use super::index::{path_error, path_to_json, Op, Seg};

struct TrustedState {
    root: Value,
    owned: Vec<Vec<Seg>>,
}

/// `applyImmutableTrusted(target, operations)` (apply-immutable-trusted.ts:15).
pub fn apply_immutable_trusted(target: &Value, operations: &[Op]) -> Result<Value, crate::errors::ChordFailure> {
    let mut state = TrustedState { root: target.clone(), owned: Vec::new() };
    for operation in operations {
        match operation {
            Op::Replace(value) => {
                state.root = value.clone();
                continue;
            }
            Op::Splice(path, ..) | Op::Permute(path, _) => {
                let copied = copy_path(&mut state, path, path.len())?;
                let Value::Array(array) = copied else {
                    return Err(crate::errors::ChordFailure::Type(
                        "Trusted array operation target is not an array".to_string(),
                    ));
                };
                if let Op::Splice(_, index, remove, items) = operation {
                    let mut array = array;
                    splice_trusted(&mut array, *index as usize, *remove as usize, items);
                    write_copied(&mut state, path, Value::Array(array))?;
                } else if let Op::Permute(_, permutation) = operation {
                    let mut array = array;
                    permute_trusted(&mut array, permutation)?;
                    write_copied(&mut state, path, Value::Array(array))?;
                }
                continue;
            }
            _ => {}
        }

        let (path, action) = match operation {
            Op::Set(path, value) => (path, ('s', value)),
            Op::Delete(path) => (path, ('d', &Value::Null)),
            Op::Append(path, text) => (path, ('a', &Value::String(text.clone()))),
            Op::Truncate(path, count) => (path, ('t', &Value::from(*count))),
            _ => unreachable!("handled above"),
        };
        let copied = copy_path(&mut state, path, path.len() - 1)?;
        let key = path[path.len() - 1].clone();
        match action {
            ('s', value) => {
                let mut updated = copied.clone();
                write_key(&mut updated, &key, value.clone());
                write_parent(&mut state, path, updated);
            }
            ('d', _) => {
                let updated = if copied.is_array() {
                    let Seg::Index(index) = &key else {
                        return Err(crate::errors::ChordFailure::Type(
                            "Trusted array deletion key is not numeric".to_string(),
                        ));
                    };
                    let mut array = copied.clone();
                    if let Value::Array(items) = &mut array {
                        splice_trusted(items, *index as usize, 1, &[]);
                    }
                    array
                } else {
                    let mut object = copied.clone();
                    if let Value::Object(map) = &mut object {
                        map.shift_remove(&key.cache_key());
                    }
                    object
                };
                write_parent(&mut state, path, updated);
            }
            ('a', Value::String(text)) => {
                let current = read_container(&copied, &key);
                let Some(Value::String(current)) = current else {
                    return Err(crate::errors::ChordFailure::Type(
                        "Trusted append target is not a string".to_string(),
                    ));
                };
                let mut updated = copied.clone();
                write_key(&mut updated, &key, Value::String(format!("{}{}", current, text)));
                write_parent(&mut state, path, updated);
            }
            ('t', value) => {
                let current = read_container(&copied, &key);
                let Some(Value::String(current)) = current else {
                    return Err(crate::errors::ChordFailure::Type(
                        "Trusted truncate target is not a string".to_string(),
                    ));
                };
                let count = value.as_f64().unwrap_or(0.0) as usize;
                let mut updated = copied.clone();
                write_key(&mut updated, &key, Value::String(super::index::js_slice_utf16(&current, count)));
                write_parent(&mut state, path, updated);
            }
            _ => unreachable!("action covered"),
        }
    }
    Ok(state.root)
}

fn copy_path(
    state: &mut TrustedState,
    path: &[Seg],
    length: usize,
) -> Result<Value, crate::errors::ChordFailure> {
    if !matches!(state.root, Value::Object(_) | Value::Array(_)) {
        return Err(crate::errors::ChordFailure::Type(
            "Trusted operation root is not a container".to_string(),
        ));
    }
    if !state.owned.iter().any(|p| p.is_empty()) {
        let copied = shallow_copy(&state.root)?;
        state.owned.push(Vec::new());
        state.root = copied;
    }
    for depth in 0..length {
        let segment = &path[depth];
        let prefix: Vec<Seg> = path[..=depth].to_vec();
        let destination = if depth == 0 { state.root.clone() } else { read_owned(&state.root, &path[..depth]).expect("trusted path active") };
        let Some(child) = read_container(&destination, segment) else {
            return Err(crate::errors::ChordFailure::Type(
                "Trusted operation path is not a container".to_string(),
            ));
        };
        if !matches!(child, Value::Object(_) | Value::Array(_)) {
            return Err(crate::errors::ChordFailure::Type(
                "Trusted operation path is not a container".to_string(),
            ));
        }
        if state.owned.iter().any(|p| *p == prefix) {
            continue;
        }
        let copy = shallow_copy(&child)?;
        state.owned.push(prefix);
        // defineData(destination, segment, copy)
        if depth == 0 {
            write_key(&mut state.root, segment, copy);
        } else {
            let mut parent = read_owned(&state.root, &path[..depth]).expect("trusted path active");
            write_key(&mut parent, segment, copy);
            write_owned(&mut state.root, &path[..depth], parent);
        }
    }
    if length == 0 {
        Ok(state.root.clone())
    } else {
        read_owned(&state.root, &path[..length])
            .ok_or_else(|| path_error(&path_to_json(&path[..length])))
    }
}

fn write_copied(
    state: &mut TrustedState,
    path: &[Seg],
    container: Value,
) -> Result<(), crate::errors::ChordFailure> {
    write_owned(&mut state.root, path, container);
    Ok(())
}

fn write_parent(state: &mut TrustedState, path: &[Seg], updated: Value) {
    let parent_path: Vec<Seg> = path[..path.len() - 1].to_vec();
    if parent_path.is_empty() {
        state.root = updated;
    } else {
        write_owned(&mut state.root, &parent_path, updated);
    }
}

fn read_owned(root: &Value, path: &[Seg]) -> Option<Value> {
    let mut node = root.clone();
    for seg in path {
        node = read_container(&node, seg)?;
    }
    Some(node)
}

fn write_owned(root: &mut Value, path: &[Seg], value: Value) {
    if path.is_empty() {
        *root = value;
        return;
    }
    let Some(first) = path.first() else { return };
    if path.len() == 1 {
        write_key(root, first, value);
        return;
    }
    if let Some(mut child) = read_container(root, first) {
        write_owned(&mut child, &path[1..], value);
        write_key(root, first, child);
    }
}

fn shallow_copy(value: &Value) -> Result<Value, crate::errors::ChordFailure> {
    match value {
        Value::Array(array) => Ok(Value::Array(array.clone())),
        Value::Object(_) => Ok(value.clone()),
        _ => Err(crate::errors::ChordFailure::Type(
            "Trusted operation path is not a container".to_string(),
        )),
    }
}

fn read_container(container: &Value, key: &Seg) -> Option<Value> {
    match (container, key) {
        (Value::Object(object), _) => object.get(&key.cache_key()).cloned(),
        (Value::Array(array), Seg::Index(index)) => {
            let at = *index as usize;
            if *index >= 0.0 && index.fract() == 0.0 && at < array.len() {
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
            }
        }
        _ => {}
    }
}

/// `spliceTrusted` (apply-immutable-trusted.ts:104) — copyWithin semantics.
fn splice_trusted(target: &mut Vec<Value>, start: usize, remove: usize, items: &[Value]) {
    let old_length = target.len();
    let start = start.min(old_length);
    let remove = remove.min(old_length - start);
    let delta: isize = items.len() as isize - remove as isize;
    if delta > 0 {
        target.resize(old_length + delta as usize, Value::Null);
        let from = (start + remove).min(old_length);
        let to = start + items.len();
        let count = old_length - from;
        for offset in (0..count).rev() {
            target[to + offset] = target[from + offset].clone();
        }
    } else if delta < 0 {
        let from = (start + remove).min(old_length);
        let to = start + items.len();
        let count = old_length - from;
        for offset in 0..count {
            target[to + offset] = target[from + offset].clone();
        }
        target.truncate(old_length - ((-delta) as usize));
    }
    for (offset, item) in items.iter().enumerate() {
        target[start + offset] = item.clone();
    }
}

/// `permuteTrusted` (apply-immutable-trusted.ts:117).
fn permute_trusted(target: &mut Vec<Value>, permutation: &[f64]) -> Result<(), crate::errors::ChordFailure> {
    if target.len() != permutation.len() {
        return Err(crate::errors::ChordFailure::Type(
            "Trusted permutation length mismatch".to_string(),
        ));
    }
    let previous = target.clone();
    for (index, source) in permutation.iter().enumerate() {
        target[index] = previous[*source as usize].clone();
    }
    Ok(())
}
