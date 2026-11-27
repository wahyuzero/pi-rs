#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WheelScrollLines {
    Auto,
    Lines(f64),
}

const BURST_GAP_MS: f64 = 5.0;
const GESTURE_GAP_MS: f64 = 200.0;
const REFERENCE_GAP_MS: f64 = 100.0;
const MAX_AUTO_LINES: f64 = 6.0;

pub fn terminal_accelerates_wheel() -> bool {
    let no_ssh = std::env::var_os("SSH_CONNECTION").is_none()
        && std::env::var_os("SSH_CLIENT").is_none()
        && std::env::var_os("SSH_TTY").is_none();
    cfg!(target_os = "macos") && no_ssh
}

#[derive(Debug)]
pub struct WheelScrollAccelerator {
    lines: WheelScrollLines,
    accelerate: bool,
    last_time: f64,
    last_direction: i32,
    average_gap: Option<f64>,
    carry: f64,
}

impl Default for WheelScrollAccelerator {
    fn default() -> Self {
        Self::new(WheelScrollLines::Auto)
    }
}

impl WheelScrollAccelerator {
    /// `constructor(lines = "auto", accelerate = !terminalAcceleratesWheel())`.
    pub fn new(lines: WheelScrollLines) -> Self {
        let accelerate = !terminal_accelerates_wheel();
        Self { lines, accelerate, last_time: f64::NEG_INFINITY, last_direction: 0, average_gap: None, carry: 0.0 }
    }

    pub fn new_with_accelerate(lines: WheelScrollLines, accelerate: bool) -> Self {
        Self { lines, accelerate, last_time: f64::NEG_INFINITY, last_direction: 0, average_gap: None, carry: 0.0 }
    }

    #[cfg(test)]
    pub(crate) fn lines_snapshot(&self) -> WheelScrollLines {
        self.lines
    }

    pub fn set_lines(&mut self, lines: WheelScrollLines) {
        self.lines = lines;
        self.reset();
    }

    pub fn next(&mut self, direction: i32, now: f64) -> f64 {
        if self.lines != WheelScrollLines::Auto {
            let lines = match self.lines {
                WheelScrollLines::Lines(v) => v,
                WheelScrollLines::Auto => unreachable!("guarded by branch above"),
            };
            return if lines.is_finite() { 1.0f64.max(lines.floor()) } else { 1.0 };
        }
        if !self.accelerate {
            return 1.0;
        }

        let gap = now - self.last_time;
        let same_gesture = direction == self.last_direction && gap <= GESTURE_GAP_MS;
        self.last_time = now;
        self.last_direction = direction;
        if !same_gesture {
            self.average_gap = None;
            self.carry = 0.0;
            return 1.0;
        }
        if gap < BURST_GAP_MS {
            return 1.0;
        }

        self.average_gap = Some(match self.average_gap {
            None => gap,
            Some(avg) => (avg + gap) / 2.0,
        });
        let lines = MAX_AUTO_LINES.min(1.0f64.max(REFERENCE_GAP_MS / self.average_gap.expect("just populated")))
            + self.carry;
        let whole = lines.floor();
        self.carry = lines - whole;
        whole
    }

    fn reset(&mut self) {
        self.last_time = f64::NEG_INFINITY;
        self.last_direction = 0;
        self.average_gap = None;
        self.carry = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_acceleration() {
        let mut accel = WheelScrollAccelerator::new_with_accelerate(WheelScrollLines::Auto, true);
        assert_eq!(accel.next(1, 0.0), 1.0);
        assert_eq!(accel.next(1, 100.0), 1.0); // gap 100 → avg 100 → 100/100 = 1
        assert_eq!(accel.next(1, 150.0), 1.0); // avg 75 → 1.33 → floor 1, carry 1/3
        assert_eq!(accel.next(1, 200.0), 1.0); // avg 62.5 → 1.6+0.33 = 1.93 → 1
        assert_eq!(accel.next(1, 250.0), 2.0); // avg 56.25 → 1.78+0.93 = 2.71 → 2
        assert_eq!(accel.next(-1, 5000.0), 1.0);
    }

    #[test]
    fn fixed_lines_and_no_accel() {
        let mut fixed = WheelScrollAccelerator::new_with_accelerate(WheelScrollLines::Lines(3.0), true);
        assert_eq!(fixed.next(1, 0.0), 3.0);
        fixed.set_lines(WheelScrollLines::Lines(2.7));
        assert_eq!(fixed.next(1, 0.0), 2.0); // floor(2.7) = 2, max(1)
        let mut slow = WheelScrollAccelerator::new_with_accelerate(WheelScrollLines::Auto, false);
        assert_eq!(slow.next(1, 0.0), 1.0);
        assert_eq!(slow.next(1, 1.0), 1.0);
    }
}
