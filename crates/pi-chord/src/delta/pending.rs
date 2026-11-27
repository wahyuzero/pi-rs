use serde_json::Value;

use super::index::{path_to_json, Op, Seg};

/// `MAX_PENDING_OPS` (pending.ts:12).
pub const MAX_PENDING_OPS: usize = 10_000;

/// `PendingTake` (pending.ts:9).
#[derive(Clone, Debug, PartialEq)]
pub enum PendingTake {
    Ops { ops: Vec<Op> },
    Replace,
}

enum State {
    Empty,
    Batch(Vec<Op>),
    Folding {
        ops: Vec<Op>,
        leaves: Vec<(String, usize)>,
    },
    Replace,
}

/// `PendingOps` (pending.ts:51).
pub struct PendingOps {
    state: State,
}

impl Default for PendingOps {
    fn default() -> Self {
        PendingOps { state: State::Empty }
    }
}

impl PendingOps {
    pub fn new() -> PendingOps {
        PendingOps { state: State::Empty }
    }

    /// `push(ops)` (pending.ts:55).
    pub fn push(&mut self, ops: &[Op]) {
        if ops.is_empty() {
            return;
        }
        if matches!(ops[0], Op::Replace(_)) {
            self.state = State::Batch(ops.to_vec());
            return;
        }
        match std::mem::replace(&mut self.state, State::Empty) {
            State::Empty => self.state = State::Batch(ops.to_vec()),
            State::Batch(previous) => {
                let mut folding = State::Folding { ops: Vec::new(), leaves: Vec::new() };
                if Self::fold(&mut folding, &previous) {
                    Self::fold(&mut folding, ops);
                }
                self.state = folding;
            }
            State::Folding { ops: existing_ops, leaves: existing_leaves } => {
                let mut folding = State::Folding { ops: existing_ops, leaves: existing_leaves };
                Self::fold(&mut folding, ops);
                self.state = folding;
            }
            State::Replace => self.state = State::Replace,
        }
    }

    pub fn size(&self) -> usize {
        match &self.state {
            State::Empty => 0,
            State::Replace => 1,
            State::Batch(ops) => ops.len(),
            State::Folding { ops, .. } => ops.len(),
        }
    }

    pub fn take(&mut self) -> PendingTake {
        match std::mem::replace(&mut self.state, State::Empty) {
            State::Empty => PendingTake::Ops { ops: Vec::new() },
            State::Batch(ops) => PendingTake::Ops { ops },
            State::Folding { ops, .. } => PendingTake::Ops { ops },
            State::Replace => PendingTake::Replace,
        }
    }

    fn fold(state: &mut State, ops: &[Op]) -> bool {
        if !matches!(state, State::Folding { .. }) {
            return true;
        }
        let State::Folding { ops: fold_ops, leaves } = state else {
            return true;
        };
        for op in ops {
            match op {
                Op::Replace(_) => {
                    fold_ops.clear();
                    leaves.clear();
                }
                Op::Append(_path, _) => {
                    if merge_leaf(op, fold_ops, leaves) {
                        continue;
                    }
                }
                Op::Set(_path, value) => {
                    if is_primitive(value) {
                        if merge_leaf(op, fold_ops, leaves) {
                            continue;
                        }
                    } else if !leaves.is_empty() {
                        leaves.clear();
                    }
                }
                _ => {
                    if !leaves.is_empty() {
                        leaves.clear();
                    }
                }
            }
            fold_ops.push(op.clone());
            if fold_ops.len() > MAX_PENDING_OPS {
                *state = State::Replace;
                return false;
            }
        }
        true
    }
}

fn is_primitive(value: &Value) -> bool {
    !matches!(value, Value::Object(_) | Value::Array(_))
}

fn merge_leaf(op: &Op, fold_ops: &mut Vec<Op>, leaves: &mut Vec<(String, usize)>) -> bool {
    let path = match op {
        Op::Append(path, _) | Op::Set(path, _) => path,
        _ => return false,
    };
    let key = path_key(path);
    let at = leaves.iter().find(|(k, _)| *k == key).map(|(_, at)| *at);
    if let Some(at) = at {
        let merged = merge_leaf_pair(&fold_ops[at], op);
        if let Some(merged) = merged {
            fold_ops[at] = merged;
            return true;
        }
    }
    if let Some(entry) = leaves.iter_mut().find(|(k, _)| *k == key) {
        entry.1 = fold_ops.len();
    } else {
        leaves.push((key, fold_ops.len()));
    }
    false
}

/// `pathKey` (pending.ts:162) — `JSON.stringify(path)` (injektif).
fn path_key(path: &[Seg]) -> String {
    crate::jscompat::js_json_stringify(&path_to_json(path))
}

fn merge_leaf_pair(previous: &Op, next: &Op) -> Option<Op> {
    match (previous, next) {
        (_, Op::Set(path, value)) => Some(Op::Set(path.clone(), value.clone())),
        (Op::Append(path, text), Op::Append(_, appended)) => {
            Some(Op::Append(path.clone(), format!("{}{}", text, appended)))
        }
        (Op::Set(path, Value::String(text)), Op::Append(_, appended)) => {
            Some(Op::Set(path.clone(), Value::String(format!("{}{}", text, appended))))
        }
        _ => None,
    }
}
