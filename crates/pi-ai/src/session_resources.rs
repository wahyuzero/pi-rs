use std::cell::RefCell;

use crate::lazy::LazyError;

type CleanupFn = Box<dyn Fn(Option<&str>) -> Result<(), LazyError>>;

thread_local! {
    static SESSION_RESOURCE_CLEANUPS: RefCell<Vec<(u64, CleanupFn)>> = const { RefCell::new(Vec::new()) };
    static NEXT_HANDLE: RefCell<u64> = const { RefCell::new(1) };
}

pub fn register_session_resource_cleanup(
    cleanup: impl Fn(Option<&str>) -> Result<(), LazyError> + 'static,
) -> u64 {
    let handle = NEXT_HANDLE.with(|slot| {
        let mut next = slot.borrow_mut();
        let handle = *next;
        *next += 1;
        handle
    });
    SESSION_RESOURCE_CLEANUPS.with(|slot| {
        slot.borrow_mut().push((handle, Box::new(cleanup)));
    });
    handle
}

pub fn unregister_session_resource_cleanup(handle: u64) {
    SESSION_RESOURCE_CLEANUPS.with(|slot| {
        slot.borrow_mut().retain(|(h, _)| *h != handle);
    });
}

#[cfg(test)]
fn session_resource_cleanup_count() -> usize {
    SESSION_RESOURCE_CLEANUPS.with(|slot| slot.borrow().len())
}

pub fn cleanup_session_resources(session_id: Option<&str>) -> Result<(), LazyError> {
    let errors: Vec<LazyError> = SESSION_RESOURCE_CLEANUPS.with(|slot| {
        let cleanups = slot.borrow();
        cleanups
            .iter()
            .filter_map(|(_, f)| f(session_id).err())
            .collect()
    });
    if !errors.is_empty() {
        return Err(LazyError::ErrorInstance(
            "Failed to cleanup session resources".to_string(),
        ));
    }
    Ok(())
}

pub fn aggregate_error_message() -> &'static str {
    "Failed to cleanup session resources"
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn register_unregister_cleanup_and_order() {
        let log = std::rc::Rc::new(RefCell::new(Vec::new()));
        let h1 = register_session_resource_cleanup({
            let log = log.clone();
            move |session_id| {
                log.borrow_mut().push(format!("a:{}", session_id.unwrap_or("-")));
                Ok(())
            }
        });
        let h2 = register_session_resource_cleanup({
            let log = log.clone();
            move |session_id| {
                log.borrow_mut().push(format!("b:{}", session_id.unwrap_or("-")));
                Ok(())
            }
        });
        cleanup_session_resources(Some("s1")).unwrap();
        assert_eq!(*log.borrow(), vec!["a:s1".to_string(), "b:s1".to_string()]);
        unregister_session_resource_cleanup(h1);
        assert_eq!(session_resource_cleanup_count(), 1);
        unregister_session_resource_cleanup(h2);
        assert_eq!(session_resource_cleanup_count(), 0);
        unregister_session_resource_cleanup(h1);
        assert_eq!(session_resource_cleanup_count(), 0);
    }

    #[test]
    fn error_collected_aggregate() {
        let h = register_session_resource_cleanup(|_| {
            Err(LazyError::Raw(json!("cleanup failed")))
        });
        let err = cleanup_session_resources(None).unwrap_err();
        assert_eq!(err.message(), aggregate_error_message());
        let log = std::rc::Rc::new(RefCell::new(false));
        register_session_resource_cleanup({
            let log = log.clone();
            move |_| {
                *log.borrow_mut() = true;
                Ok(())
            }
        });
        let _ = cleanup_session_resources(None);
        assert!(*log.borrow());
        unregister_session_resource_cleanup(h);
        let _ = cleanup_session_resources(None);
    }
}
