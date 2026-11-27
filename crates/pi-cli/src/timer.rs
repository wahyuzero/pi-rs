//! Deterministic virtual host timer for CLI runtime and tests.

use std::sync::atomic::{AtomicU64, Ordering};

/// Deterministic virtual timer.
#[derive(Debug, Default)]
pub struct DeterministicHostTimer {
    time_ms: AtomicU64,
}

impl DeterministicHostTimer {
    /// Construct a timer starting at 0 ms.
    pub const fn new() -> Self {
        Self {
            time_ms: AtomicU64::new(0),
        }
    }

    /// Construct a timer seeded with an initial millisecond timestamp.
    pub fn with_initial_ms(initial_ms: u64) -> Self {
        Self {
            time_ms: AtomicU64::new(initial_ms),
        }
    }

    /// Return the current virtual time in milliseconds.
    pub fn now_ms(&self) -> f64 {
        self.time_ms.load(Ordering::SeqCst) as f64
    }

    /// Advance virtual time by `delta_ms`.
    pub fn advance_ms(&self, delta_ms: u64) -> f64 {
        let prev = self.time_ms.fetch_add(delta_ms, Ordering::SeqCst);
        (prev + delta_ms) as f64
    }

    /// Set virtual time to an explicit millisecond value.
    pub fn set_ms(&self, ms: u64) {
        self.time_ms.store(ms, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deterministic_timer_new() {
        let timer = DeterministicHostTimer::new();
        assert_eq!(timer.now_ms(), 0.0);
    }

    #[test]
    fn test_deterministic_timer_with_initial() {
        let timer = DeterministicHostTimer::with_initial_ms(1000);
        assert_eq!(timer.now_ms(), 1000.0);
        assert!(timer.now_ms() > 0.0);
    }

    #[test]
    fn test_deterministic_timer_advance() {
        let timer = DeterministicHostTimer::with_initial_ms(1000);
        let advanced = timer.advance_ms(500);
        assert_eq!(advanced, 1500.0);
        assert_eq!(timer.now_ms(), 1500.0);
    }

    #[test]
    fn test_deterministic_timer_set() {
        let timer = DeterministicHostTimer::new();
        timer.set_ms(2500);
        assert_eq!(timer.now_ms(), 2500.0);
    }
}
