#[derive(Debug, Default)]
pub struct KillRing {
    ring: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KillRingPushOptions {
    pub prepend: bool,
    pub accumulate: bool,
}

impl KillRing {
    pub fn push(&mut self, text: &str, opts: KillRingPushOptions) {
        if text.is_empty() {
            return;
        }

        if opts.accumulate && !self.ring.is_empty() {
            let last = self.ring.pop().expect("non-empty ring guarded by is_empty()");
            self.ring.push(if opts.prepend {
                format!("{text}{last}")
            } else {
                format!("{last}{text}")
            });
        } else {
            self.ring.push(text.to_string());
        }
    }

    pub fn peek(&self) -> Option<&str> {
        self.ring.last().map(String::as_str)
    }

    pub fn rotate(&mut self) {
        if self.ring.len() > 1 {
            let last = self.ring.pop().expect("len > 1 guarded");
            self.ring.insert(0, last);
        }
    }

    /// `get length`.
    pub fn len(&self) -> usize {
        self.ring.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ring.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(prepend: bool, accumulate: bool) -> KillRingPushOptions {
        KillRingPushOptions { prepend, accumulate }
    }

    #[test]
    fn accumulate_and_rotate() {
        let mut ring = KillRing::default();
        ring.push("a", opts(false, false));
        ring.push("b", opts(false, true)); // accumulate → "ab"
        assert_eq!(ring.peek(), Some("ab"));
        ring.push("c", opts(true, true)); // prepend → "cab"
        assert_eq!(ring.peek(), Some("cab"));
        ring.push("", opts(false, false));
        assert_eq!(ring.len(), 1);
        ring.rotate();
        assert_eq!(ring.len(), 1);
    }
}
