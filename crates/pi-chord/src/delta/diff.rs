use serde_json::Value;

use super::index::{owned_slice_end, overlap, Op, RESERVED_SEGMENTS, Seg};

const DEFAULT_OVERLAP_SCAN: usize = 65_536;
const MAX_DELTA_OPERATIONS: usize = 4_096;

struct DiffState {
    operations: Vec<Op>,
    overflowed: bool,
}

fn emit_operation(state: &mut DiffState, operation: Op) {
    if state.overflowed {
        return;
    }
    if state.operations.len() >= MAX_DELTA_OPERATIONS {
        state.overflowed = true;
        return;
    }
    state.operations.push(operation);
}

fn is_container(value: &Value) -> bool {
    matches!(value, Value::Object(_) | Value::Array(_))
}

fn emit_set(state: &mut DiffState, path: &[Seg], value: &Value) {
    if path.is_empty() {
        emit_operation(state, Op::Replace(value.clone()));
    } else {
        emit_operation(state, Op::Set(path.to_vec(), value.clone()));
    }
}

fn equal_json(left: &Value, right: &Value) -> bool {
    if std::ptr::eq(left, right) {
        return true;
    }
    if !is_container(left) || !is_container(right) || left.is_array() != right.is_array() {
        return false;
    }
    match (left, right) {
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return false;
            }
            a.iter().zip(b.iter()).all(|(x, y)| equal_json(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            if a.len() != b.len() {
                return false;
            }
            a.iter().all(|(key, value)| b.get(key).map(|other| equal_json(value, other)).unwrap_or(false))
        }
        _ => false,
    }
}

fn permutation(before: &[Value], after: &[Value]) -> Option<Vec<f64>> {
    if before.len() != after.len() {
        return None;
    }
    let mut positions: Vec<(Value, Vec<usize>)> = Vec::new();
    for (index, value) in before.iter().enumerate() {
        if let Some(entry) = positions.iter_mut().find(|(v, _)| js_value_key_eq(v, value)) {
            entry.1.push(index);
        } else {
            positions.push((value.clone(), vec![index]));
        }
    }
    let mut result = Vec::with_capacity(after.len());
    for value in after {
        let entry = positions
            .iter_mut()
            .find(|(v, _)| js_value_key_eq(v, value))
            .filter(|(_, indices)| !indices.is_empty());
        let Some((_, indices)) = entry else {
            return None;
        };
        let at = indices.remove(0);
        result.push(at as f64);
    }
    Some(result)
}

fn js_value_key_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(_) | Value::Array(_), _) | (_, Value::Object(_) | Value::Array(_)) => false,
        _ => a == b,
    }
}

fn emit_string(state: &mut DiffState, before: &str, after: &str, path: &[Seg]) {
    if before == after {
        return;
    }
    let before16 = before.encode_utf16().count();
    let after16 = after.encode_utf16().count();
    if after16 > before16 && starts_with_utf16(after, before) {
        emit_operation(state, Op::Append(path.to_vec(), owned_slice_end(after, before16, usize::MAX)));
        return;
    }
    let shared = overlap(before, after, DEFAULT_OVERLAP_SCAN);
    if shared == 0 {
        emit_operation(state, Op::Set(path.to_vec(), Value::String(after.to_string())));
        return;
    }
    emit_operation(state, Op::Truncate(path.to_vec(), (before16 - shared) as f64));
    if after16 > shared {
        emit_operation(state, Op::Append(path.to_vec(), owned_slice_end(after, shared, usize::MAX)));
    }
}

fn starts_with_utf16(haystack: &str, prefix: &str) -> bool {
    let hay: Vec<u16> = haystack.encode_utf16().collect();
    let pre: Vec<u16> = prefix.encode_utf16().collect();
    hay.len() >= pre.len() && hay[..pre.len()] == pre[..]
}

type ArrayMatch = (usize, usize);

const MAX_IDENTITY_CANDIDATES: usize = 200_000;
const MAX_SEMANTIC_CELLS: usize = 65_536;

fn same_value(left: &Value, right: &Value) -> bool {
    equal_json(left, right)
}

fn lcs_matches(
    before: &[Value],
    after: &[Value],
    equal: impl Fn(&Value, &Value) -> bool,
    max_cells: usize,
) -> Option<Vec<ArrayMatch>> {
    if before.is_empty() || after.is_empty() {
        return Some(Vec::new());
    }
    if before.len() * after.len() > max_cells {
        return None;
    }
    let width = after.len() + 1;
    let mut lengths = vec![0u32; (before.len() + 1) * width];
    for left in (0..before.len()).rev() {
        for right in (0..after.len()).rev() {
            let at = left * width + right;
            lengths[at] = if equal(&before[left], &after[right]) {
                lengths[(left + 1) * width + right + 1] + 1
            } else {
                lengths[(left + 1) * width + right].max(lengths[left * width + right + 1])
            };
        }
    }
    let mut matches: Vec<ArrayMatch> = Vec::new();
    let mut left = 0usize;
    let mut right = 0usize;
    while left < before.len() && right < after.len() {
        if equal(&before[left], &after[right])
            && lengths[left * width + right] == lengths[(left + 1) * width + right + 1] + 1
        {
            matches.push((left, right));
            left += 1;
            right += 1;
        } else if lengths[(left + 1) * width + right] >= lengths[left * width + right + 1] {
            left += 1;
        } else {
            right += 1;
        }
    }
    Some(matches)
}

fn semantically_aligned(_left: &Value, _right: &Value) -> bool {
    false
}

fn lower_bound(values: &[usize], value: usize) -> usize {
    let mut low = 0usize;
    let mut high = values.len();
    while low < high {
        let middle = (low + high) / 2;
        if values[middle] < value {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

fn identity_subsequence(
    before: &[Value],
    before_start: usize,
    before_end: usize,
    after: &[Value],
    after_start: usize,
    after_end: usize,
) -> Option<Vec<ArrayMatch>> {
    let before_count = before_end - before_start;
    let after_count = after_end - after_start;
    let mut matches: Vec<ArrayMatch> = Vec::new();
    if after_count < before_count {
        let mut before_index = before_start;
        for after_index in after_start..after_end {
            while before_index < before_end && before[before_index] != after[after_index] {
                before_index += 1;
            }
            if before_index == before_end {
                return None;
            }
            matches.push((before_index, after_index));
            before_index += 1;
        }
        return Some(matches);
    }
    if before_count < after_count {
        let mut after_index = after_start;
        for before_index in before_start..before_end {
            while after_index < after_end && before[before_index] != after[after_index] {
                after_index += 1;
            }
            if after_index == after_end {
                return None;
            }
            matches.push((before_index, after_index));
            after_index += 1;
        }
        return Some(matches);
    }
    None
}

fn greedy_identity_anchors(
    positions: &[(&Value, Vec<usize>)],
    after: &[Value],
    after_start: usize,
    after_end: usize,
) -> Vec<ArrayMatch> {
    let mut matches: Vec<ArrayMatch> = Vec::new();
    let mut previous: isize = -1;
    for after_index in after_start..after_end {
        let Some((_, candidates)) = positions.iter().find(|(v, _)| js_value_key_eq(v, &after[after_index])) else {
            continue;
        };
        let at = lower_bound(candidates, (previous + 1) as usize);
        let Some(&before_index) = candidates.get(at) else {
            continue;
        };
        matches.push((before_index, after_index));
        previous = before_index as isize;
    }
    matches
}

fn identity_anchors(
    before: &[Value],
    before_start: usize,
    before_end: usize,
    after: &[Value],
    after_start: usize,
    after_end: usize,
) -> Vec<ArrayMatch> {
    let mut positions: Vec<(&Value, Vec<usize>)> = Vec::new();
    for index in before_start..before_end {
        let value = &before[index];
        if let Some((_, existing)) = positions.iter_mut().find(|(v, _)| std::ptr::eq(*v, value)) {
            existing.push(index);
        } else {
            positions.push((value, vec![index]));
        }
    }
    let mut candidate_count = 0usize;
    for index in after_start..after_end {
        candidate_count += positions
            .iter()
            .find(|(v, _)| js_value_key_eq(v, &after[index]))
            .map(|(_, indices)| indices.len())
            .unwrap_or(0);
        if candidate_count > MAX_IDENTITY_CANDIDATES {
            return greedy_identity_anchors(&positions, after, after_start, after_end);
        }
    }
    if candidate_count == 0 {
        return Vec::new();
    }

    struct MatchCandidate {
        before: usize,
        after: usize,
        previous: usize, // usize::MAX = -1
    }
    let mut candidates: Vec<MatchCandidate> = Vec::new();
    let mut tails: Vec<usize> = Vec::new();
    let mut tail_values: Vec<usize> = Vec::new();
    for after_index in after_start..after_end {
        let Some((_, before_positions)) = positions.iter().find(|(v, _)| js_value_key_eq(v, &after[after_index])) else {
            continue;
        };
        for &before_index in before_positions.iter().rev() {
            let at = lower_bound(&tail_values, before_index);
            let candidate_index = candidates.len();
            candidates.push(MatchCandidate {
                before: before_index,
                after: after_index,
                previous: if at == 0 { usize::MAX } else { tails[at - 1] },
            });
            if at == tails.len() {
                tails.push(candidate_index);
                tail_values.push(before_index);
            } else {
                tails[at] = candidate_index;
                tail_values[at] = before_index;
            }
        }
    }
    let mut matches: Vec<ArrayMatch> = Vec::new();
    let mut candidate_index = tails.last().copied().unwrap_or(usize::MAX);
    while candidate_index != usize::MAX {
        let candidate = &candidates[candidate_index];
        matches.push((candidate.before, candidate.after));
        candidate_index = candidate.previous;
    }
    matches.reverse();
    matches
}

/// `processArrayMatches` (diff.ts:255).
#[allow(clippy::too_many_arguments)]
fn process_array_matches(
    state: &mut DiffState,
    before: &[Value],
    after: &[Value],
    path: &[Seg],
    before_start: usize,
    before_end: usize,
    after_start: usize,
    after_end: usize,
    output_start: usize,
    matches: &[ArrayMatch],
) {
    let mut before_at = before_start;
    let mut after_at = after_start;
    let mut output_at = output_start;
    for &(before_match, after_match) in matches {
        if state.overflowed {
            return;
        }
        diff_array_region(
            state, before, after, path, before_at, before_match, after_at, after_match, output_at,
        );
        output_at += after_match - after_at;
        if !same_value(&before[before_match], &after[after_match]) {
            let mut child = path.to_vec();
            child.push(Seg::Index(output_at as f64));
            diff_value(state, &before[before_match], &after[after_match], &child);
        }
        output_at += 1;
        before_at = before_match + 1;
        after_at = after_match + 1;
    }
    if !state.overflowed {
        diff_array_region(state, before, after, path, before_at, before_end, after_at, after_end, output_at);
    }
}

/// `diffArrayRegion` (diff.ts:286).
#[allow(clippy::too_many_arguments)]
fn diff_array_region(
    state: &mut DiffState,
    before: &[Value],
    after: &[Value],
    path: &[Seg],
    mut before_start: usize,
    mut before_end: usize,
    mut after_start: usize,
    mut after_end: usize,
    mut output_start: usize,
) {
    if state.overflowed {
        return;
    }
    while before_start < before_end
        && after_start < after_end
        && same_value(&before[before_start], &after[after_start])
    {
        before_start += 1;
        after_start += 1;
        output_start += 1;
    }
    while before_start < before_end
        && after_start < after_end
        && same_value(&before[before_end - 1], &after[after_end - 1])
    {
        before_end -= 1;
        after_end -= 1;
    }
    let before_count = before_end - before_start;
    let after_count = after_end - after_start;
    if before_count == 0 && after_count == 0 {
        return;
    }
    if before_count == 0 || after_count == 0 {
        emit_operation(
            state,
            Op::Splice(
                path.to_vec(),
                output_start as f64,
                before_count as f64,
                after[after_start..after_end].to_vec(),
            ),
        );
        return;
    }

    if before_count == after_count {
        let positional: Vec<ArrayMatch> = (0..before_count)
            .filter(|&offset| same_value(&before[before_start + offset], &after[after_start + offset]))
            .map(|offset| (before_start + offset, after_start + offset))
            .collect();
        if !positional.is_empty() {
            process_array_matches(
                state, before, after, path, before_start, before_end, after_start, after_end,
                output_start, &positional,
            );
            return;
        }
    }

    let subsequence =
        identity_subsequence(before, before_start, before_end, after, after_start, after_end);
    if let Some(subsequence) = subsequence {
        if !subsequence.is_empty() {
            process_array_matches(
                state, before, after, path, before_start, before_end, after_start, after_end,
                output_start, &subsequence,
            );
            return;
        }
    }

    let identity =
        identity_anchors(before, before_start, before_end, after, after_start, after_end);
    if !identity.is_empty() {
        process_array_matches(
            state, before, after, path, before_start, before_end, after_start, after_end,
            output_start, &identity,
        );
        return;
    }

    let semantic = lcs_matches(
        &before[before_start..before_end],
        &after[after_start..after_end],
        semantically_aligned,
        MAX_SEMANTIC_CELLS,
    );
    if let Some(semantic) = semantic {
        if !semantic.is_empty() {
            let absolute: Vec<ArrayMatch> = semantic
                .iter()
                .map(|(b, a)| (before_start + b, after_start + a))
                .collect();
            process_array_matches(
                state, before, after, path, before_start, before_end, after_start, after_end,
                output_start, &absolute,
            );
            return;
        }
    }

    if before_count == 1 && after_count == 1 {
        let mut child = path.to_vec();
        child.push(Seg::Index(output_start as f64));
        diff_value(state, &before[before_start], &after[after_start], &child);
        return;
    }
    emit_operation(
        state,
        Op::Splice(
            path.to_vec(),
            output_start as f64,
            before_count as f64,
            after[after_start..after_end].to_vec(),
        ),
    );
}

fn diff_array(state: &mut DiffState, before: &[Value], after: &[Value], path: &[Seg]) {
    let before_value = Value::Array(before.to_vec());
    let after_value = Value::Array(after.to_vec());
    if equal_json(&before_value, &after_value) {
        return;
    }
    if before.len() == after.len()
        && before.len() > 1
        && !same_value(&before[0], &after[0])
        && !same_value(&before[before.len() - 1], &after[after.len() - 1])
    {
        if let Some(order) = permutation(before, after) {
            emit_operation(state, Op::Permute(path.to_vec(), order));
            return;
        }
    }
    diff_array_region(state, before, after, path, 0, before.len(), 0, after.len(), 0);
}

fn diff_object(state: &mut DiffState, before: &serde_json::Map<String, Value>, after: &serde_json::Map<String, Value>, path: &[Seg]) {
    let reserved = before
        .keys()
        .chain(after.keys())
        .any(|key| RESERVED_SEGMENTS.contains(&key.as_str()));
    if reserved {
        let before_value = Value::Object(before.clone());
        let after_value = Value::Object(after.clone());
        if !equal_json(&before_value, &after_value) {
            emit_set(state, path, &after_value);
        }
        return;
    }
    for (key, value) in after {
        if state.overflowed {
            return;
        }
        if let Some(before_value) = before.get(key) {
            let mut child = path.to_vec();
            child.push(Seg::Key(key.clone()));
            diff_value(state, before_value, value, &child);
        } else {
            let mut child = path.to_vec();
            child.push(Seg::Key(key.clone()));
            emit_set(state, &child, value);
        }
    }
    for (key, _value) in before {
        if state.overflowed {
            return;
        }
        if !after.contains_key(key) {
            let mut child = path.to_vec();
            child.push(Seg::Key(key.clone()));
            emit_operation(state, Op::Delete(child));
        }
    }
}

fn diff_value(state: &mut DiffState, before: &Value, after: &Value, path: &[Seg]) {
    if before == after || state.overflowed {
        return;
    }
    if let (Value::String(before_text), Value::String(after_text)) = (before, after) {
        if !path.is_empty() {
            emit_string(state, before_text, after_text, path);
            return;
        }
    }
    if let (Value::Array(before_items), Value::Array(after_items)) = (before, after) {
        diff_array(state, before_items, after_items, path);
        return;
    }
    if is_container(before) && is_container(after) && !before.is_array() && !after.is_array() {
        diff_object(
            state,
            before.as_object().unwrap(),
            after.as_object().unwrap(),
            path,
        );
        return;
    }
    emit_set(state, path, after);
}

fn json_cost(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::String(s) => s.encode_utf16().count() + 2,
        Value::Number(n) => crate::jscompat::js_number_to_string(n.as_f64().unwrap_or(0.0)).len(),
        Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Array(items) => {
            let mut cost = 2;
            for (index, item) in items.iter().enumerate() {
                cost += json_cost(item) + if index == 0 { 0 } else { 1 };
            }
            cost
        }
        Value::Object(map) => {
            let mut cost = 2;
            let mut index = 0usize;
            for (key, item) in map {
                cost += key.encode_utf16().count() + 3 + json_cost(item) + if index == 0 { 0 } else { 1 };
                index += 1;
            }
            cost
        }
    }
}

fn path_cost(path: &[Seg]) -> usize {
    let mut cost = 2;
    for (index, segment) in path.iter().enumerate() {
        let len = match segment {
            Seg::Key(key) => key.encode_utf16().count() + 2,
            Seg::Index(index) => crate::jscompat::js_number_to_string(*index).encode_utf16().count(),
        };
        cost += len + if index == 0 { 0 } else { 1 };
    }
    cost
}

fn operation_cost(operation: &Op) -> usize {
    match operation {
        Op::Replace(value) => 6 + json_cost(value),
        Op::Set(path, value) => 7 + path_cost(path) + json_cost(value),
        Op::Delete(path) => 6 + path_cost(path),
        Op::Append(path, text) => 7 + path_cost(path) + text.encode_utf16().count() + 2,
        Op::Truncate(path, count) => {
            7 + path_cost(path) + crate::jscompat::js_number_to_string(*count).encode_utf16().count()
        }
        Op::Splice(path, index, remove, items) => {
            10
                + path_cost(path)
                + crate::jscompat::js_number_to_string(*index).encode_utf16().count()
                + crate::jscompat::js_number_to_string(*remove).encode_utf16().count()
                + json_cost(&Value::Array(items.clone()))
        }
        Op::Permute(path, order) => {
            7 + path_cost(path) + json_cost(&Value::Array(order.iter().map(|n| crate::jscompat::js_number_value(*n)).collect()))
        }
    }
}

pub fn diff_revisions(before: &Value, after: &Value) -> Vec<Op> {
    let mut state = DiffState { operations: Vec::new(), overflowed: false };
    diff_value(&mut state, before, after, &[]);
    if state.overflowed {
        return vec![Op::Replace(after.clone())];
    }
    if state.operations.is_empty() || matches!(state.operations.first(), Some(Op::Replace(_))) {
        return state.operations;
    }
    let mut delta_cost = 2usize;
    for operation in &state.operations {
        delta_cost += operation_cost(operation) + 1;
    }
    if delta_cost < 65_536 {
        return state.operations;
    }
    let snapshot_cost = json_cost(after) + 6;
    if delta_cost >= snapshot_cost {
        vec![Op::Replace(after.clone())]
    } else {
        state.operations
    }
}
