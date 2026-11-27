use std::cell::RefCell;

use crate::types::{AgentError, StreamFn};

thread_local! {
    static DEFAULT_STREAM_FN: RefCell<Option<StreamFn>> = const { RefCell::new(None) };
}

/// `setDefaultStreamFn` (stream-fn.ts:11-13).
pub fn set_default_stream_fn(stream_fn: Option<StreamFn>) {
    DEFAULT_STREAM_FN.with(|slot| {
        *slot.borrow_mut() = stream_fn;
    });
}

pub fn get_default_stream_fn() -> Result<StreamFn, AgentError> {
    DEFAULT_STREAM_FN.with(|slot| match &*slot.borrow() {
        Some(stream_fn) => Ok(stream_fn.clone()),
        None => Err(AgentError(
            "No default stream function configured. Pass streamFn explicitly or call setDefaultStreamFn()."
                .to_string(),
        )),
    })
}
