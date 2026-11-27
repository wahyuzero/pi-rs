use std::cell::RefCell;
use std::rc::Rc;

use pi_chord::context::Context;
use serde_json::Value;

use crate::errors::{JsError, ThrownValue};
use crate::types::{Cursor, Page};

pub struct Waiter<T> {
    state: Rc<RefCell<Option<Result<T, ThrownValue>>>>,
}

impl<T> Clone for Waiter<T> {
    fn clone(&self) -> Self {
        Waiter { state: Rc::clone(&self.state) }
    }
}

impl<T> Waiter<T> {
    pub(crate) fn new() -> Waiter<T> {
        Waiter { state: Rc::new(RefCell::new(None)) }
    }

    pub(crate) fn settled(result: Result<T, ThrownValue>) -> Waiter<T>
    where
        T: Clone,
    {
        let waiter = Waiter::new();
        waiter.settle(result);
        waiter
    }

    pub(crate) fn settle(&self, result: Result<T, ThrownValue>)
    where
        T: Clone,
    {
        let mut state = self.state.borrow_mut();
        if state.is_none() {
            *state = Some(result);
        }
    }

    pub fn is_settled(&self) -> bool {
        self.state.borrow().is_some()
    }

    pub fn result(&self) -> Option<Result<T, ThrownValue>>
    where
        T: Clone,
    {
        self.state.borrow().clone()
    }
}

pub struct Waiters<K, T> {
    sets: Vec<(K, Vec<Waiter<T>>)>,
}

impl<K: PartialEq + Clone, T: Clone> Waiters<K, T> {
    pub fn new() -> Waiters<K, T> {
        Waiters { sets: Vec::new() }
    }

    pub fn add(&mut self, key: K, context: &Context) -> Waiter<T> {
        let waiter = Waiter::new();
        let signal = context.abort_state();
        if signal.aborted {
            let reason = ThrownValue::Json(signal.reason.unwrap_or(Value::Null));
            waiter.settle(Err(reason));
            return waiter;
        }
        match self.sets.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, set)) => set.push(waiter.clone()),
            None => self.sets.push((key, vec![waiter.clone()])),
        }
        waiter
    }

    pub fn cancel(&mut self, waiter: &Waiter<T>, reason: ThrownValue) {
        if waiter.is_settled() {
            return;
        }
        waiter.settle(Err(reason));
        self.sets.retain_mut(|(_, set)| {
            set.retain(|candidate| !Rc::ptr_eq(&candidate.state, &waiter.state));
            !set.is_empty()
        });
    }

    pub fn keys(&self) -> Vec<K> {
        self.sets.iter().map(|(key, _)| key.clone()).collect()
    }

    pub fn resolve(&mut self, key: &K, value: T) {
        if let Some(at) = self.sets.iter().position(|(existing, _)| existing == key) {
            let (_, set) = self.sets.remove(at);
            for waiter in set {
                waiter.settle(Ok(value.clone()));
            }
        }
    }

    pub fn reject_all(&mut self, error: ThrownValue) {
        let sets = std::mem::take(&mut self.sets);
        for (_, set) in sets {
            for waiter in set {
                waiter.settle(Err(error.clone()));
            }
        }
    }
}

pub fn scan_all<T, E>(mut scan: impl FnMut(Option<&Cursor>) -> Result<Page<T>, E>) -> Result<Vec<T>, E> {
    let mut items: Vec<T> = Vec::new();
    let mut cursor: Option<Cursor> = None;
    loop {
        let page = scan(cursor.as_ref())?;
        items.extend(page.items);
        cursor = page.next;
        if cursor.is_none() {
            return Ok(items);
        }
    }
}

pub fn closed_error(failure: Option<&ThrownValue>) -> ThrownValue {
    match failure {
        Some(_) => ThrownValue::Error(JsError {
            name: "SessionFailed".to_string(),
            message: "Session failed after a storage error; close and reopen it".to_string(),
        }),
        None => ThrownValue::Error(JsError { name: "Error".to_string(), message: "Harness is closed".to_string() }),
    }
}

pub fn optional_extension(extension: Option<&str>) -> Value {
    match extension {
        None => Value::Object(serde_json::Map::new()),
        Some(extension) => {
            let mut object = serde_json::Map::new();
            object.insert("extension".to_string(), Value::String(extension.to_string()));
            Value::Object(object)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::error_message;
    use pi_chord::context::{background_context, with_abort_signal, AbortState};
    use serde_json::json;

    #[test]
    fn waiters_settle_once_and_key_missing() {
        let mut waiters: Waiters<f64, Value> = Waiters::new();
        let first = waiters.add(1.0, &background_context());
        let second = waiters.add(1.0, &background_context());
        let other = waiters.add(2.0, &background_context());
        assert_eq!(waiters.keys(), vec![1.0, 2.0]);
        waiters.resolve(&1.0, json!({"n": 11}));
        assert_eq!(waiters.keys(), vec![2.0]);
        assert_eq!(first.result().unwrap().unwrap(), json!({"n": 11}));
        assert_eq!(second.result().unwrap().unwrap(), json!({"n": 11}));
        assert!(other.result().is_none());
        waiters.resolve(&1.0, json!("late"));
        assert_eq!(first.result().unwrap().unwrap(), json!({"n": 11}));
    }

    #[test]
    fn waiters_pre_aborted_not_registered() {
        let mut waiters: Waiters<f64, Value> = Waiters::new();
        let context = with_abort_signal(
            AbortState { aborted: true, reason: Some(json!("nope")) },
            background_context(),
        );
        let waiter = waiters.add(7.0, &context);
        assert_eq!(waiter.result().unwrap().unwrap_err().is_error(), false);
        assert_eq!(error_message(&waiter.result().unwrap().unwrap_err()), "nope");
        assert!(waiters.keys().is_empty());
    }

    #[test]
    fn waiters_cancel_settled_noop_and_reject_all() {
        let mut waiters: Waiters<f64, Value> = Waiters::new();
        let settled = waiters.add(3.0, &background_context());
        waiters.resolve(&3.0, json!("kept"));
        waiters.cancel(&settled, ThrownValue::Json(json!("late")));
        assert_eq!(settled.result().unwrap().unwrap(), json!("kept"));
        let pending = waiters.add(4.0, &background_context());
        waiters.reject_all(ThrownValue::Error(JsError { name: "Error".to_string(), message: "closed".into() }));
        let error = pending.result().unwrap().unwrap_err();
        assert_eq!(error_message(&error), "closed");
        assert!(waiters.keys().is_empty());
    }

    #[test]
    fn scan_all_do_while() {
        let pages: Vec<Vec<i32>> = vec![vec![1, 2], vec![3], vec![]];
        let mut calls = 0;
        let items = scan_all(|_cursor: Option<&Cursor>| -> Result<Page<i32>, ()> {
            let page = pages[calls].clone();
            calls += 1;
            Ok(Page { items: page, next: if calls < pages.len() { Some(Cursor::new()) } else { None } })
        })
        .unwrap();
        assert_eq!(items, vec![1, 2, 3]);
        assert_eq!(calls, 3);
    }

    #[test]
    fn closed_error_two_shapes() {
        let plain = closed_error(None);
        assert_eq!(error_message(&plain), "Harness is closed");
        let failed = closed_error(Some(&ThrownValue::Json(json!("boom"))));
        assert_eq!(
            error_message(&failed),
            "Session failed after a storage error; close and reopen it"
        );
    }

    #[test]
    fn optional_extension_two_shapes() {
        assert_eq!(optional_extension(None), json!({}));
        assert_eq!(optional_extension(Some("editor")), json!({"extension": "editor"}));
    }
}
