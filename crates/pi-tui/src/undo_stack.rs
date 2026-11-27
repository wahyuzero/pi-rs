#[derive(Debug, Default)]
pub struct UndoStack<S> {
    stack: Vec<S>,
}

impl<S: Clone> UndoStack<S> {
    /// Push deep-clone snapshot.
    pub fn push(&mut self, state: &S) {
        self.stack.push(state.clone());
    }

    pub fn pop(&mut self) -> Option<S> {
        self.stack.pop()
    }

    pub fn clear(&mut self) {
        self.stack.clear();
    }

    /// `get length`.
    pub fn len(&self) -> usize {
        self.stack.len()
    }

    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_on_push() {
        let mut stack: UndoStack<Vec<u8>> = UndoStack::default();
        let state = vec![1, 2, 3];
        stack.push(&state);
        stack.pop();
        assert_eq!(state, vec![1, 2, 3]);
        assert_eq!(stack.len(), 0);
        assert!(stack.pop().is_none());
    }
}
