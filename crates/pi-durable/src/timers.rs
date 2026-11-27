use std::cell::Cell;
use std::rc::Rc;

pub type TimerCallback = Rc<dyn Fn()>;

pub type Disarm = Box<dyn Fn()>;

#[derive(Debug, Clone, Copy, Default)]
pub struct SetTimerOptions {
    pub background: bool,
}

pub trait SetTimer {
    fn set_timer(
        &mut self,
        callback: TimerCallback,
        delay_ms: f64,
        options: SetTimerOptions,
    ) -> Result<Option<Disarm>, String>;
}

pub const MAX_TIMER_DELAY: f64 = 2_147_483_647.0;

pub fn native_timer(callback: TimerCallback, delay_ms: f64, _options: SetTimerOptions) -> Disarm {
    let _ = (callback, delay_ms);
    Box::new(move || {
    })
}

pub struct Timers {
    arm: Arm,
    reported: Rc<Cell<bool>>,
    report: Rc<dyn Fn(&str)>,
}

enum Arm {
    Host(Box<dyn SetTimer>),
    Native,
}

pub const DECLINED_FOREGROUND_MESSAGE: &str =
    "HarnessOptions.setTimer declined a timer that paces work; using setTimeout";

impl Timers {
    /// `hostTimers(setTimer, report)` (timers.ts:55-84).
    pub fn new(set_timer: Option<Box<dyn SetTimer>>, report: Rc<dyn Fn(&str)>) -> Timers {
        Timers {
            arm: match set_timer {
                Some(host) => Arm::Host(host),
                None => Arm::Native,
            },
            reported: Rc::new(Cell::new(false)),
            report,
        }
    }

    fn fall_back(&self, message: &str) {
        if self.reported.get() {
            return;
        }
        self.reported.set(true);
        (self.report)(message);
    }

    pub fn foreground(&mut self, callback: TimerCallback, delay_ms: f64) -> Disarm {
        let mut host_disarm: Option<Disarm> = None;
        match &mut self.arm {
            Arm::Host(host) => match host.set_timer(Rc::clone(&callback), delay_ms, SetTimerOptions { background: false }) {
                Ok(Some(disarm)) => host_disarm = Some(disarm),
                Ok(None) => {
                    self.fall_back(DECLINED_FOREGROUND_MESSAGE);
                }
                Err(message) => {
                    self.fall_back(&message);
                }
            },
            Arm::Native => {}
        }
        if let Some(disarm) = host_disarm {
            return disarm;
        }
        // `return nativeTimer(callback, delayMs, {background:false})!`
        native_timer(callback, delay_ms, SetTimerOptions { background: false })
    }

    pub fn background(&mut self, callback: TimerCallback, delay_ms: f64) -> Option<Disarm> {
        match &mut self.arm {
            Arm::Host(host) => match host.set_timer(Rc::clone(&callback), delay_ms, SetTimerOptions { background: true }) {
                Ok(disarm) => disarm,
                Err(message) => {
                    (self.report)(&message);
                    None
                }
            },
            Arm::Native => Some(native_timer(callback, delay_ms, SetTimerOptions { background: true })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct ScriptedHost {
        calls: RefCell<Vec<(f64, bool)>>,
        result: Result<bool, String>,
    }

    impl SetTimer for ScriptedHost {
        fn set_timer(
            &mut self,
            _callback: TimerCallback,
            delay_ms: f64,
            options: SetTimerOptions,
        ) -> Result<Option<Disarm>, String> {
            self.calls.borrow_mut().push((delay_ms, options.background));
            match &self.result {
                Ok(true) => Ok(Some(Box::new(|| {}))),
                Ok(false) => Ok(None),
                Err(message) => Err(message.clone()),
            }
        }
    }

    fn report_log() -> (Rc<RefCell<Vec<String>>>, Rc<dyn Fn(&str)>) {
        let log = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&log);
        (log, Rc::new(move |message: &str| sink.borrow_mut().push(message.to_string())))
    }

    #[test]
    fn foreground_host_armed_restores_disarm_host() {
        let host = ScriptedHost { calls: RefCell::new(Vec::new()), result: Ok(true) };
        let (log, report) = report_log();
        let mut timers = Timers::new(Some(Box::new(host)), report);
        let _disarm = timers.foreground(Rc::new(|| {}), 10.0);
        assert!(log.borrow().is_empty(), "host success produces no report");
    }

    #[test]
    fn foreground_decline_fallback_with_report_once() {
        let host = ScriptedHost { calls: RefCell::new(Vec::new()), result: Ok(false) };
        let (log, report) = report_log();
        let mut timers = Timers::new(Some(Box::new(host)), report);
        let _a = timers.foreground(Rc::new(|| {}), 1.0);
        let _b = timers.foreground(Rc::new(|| {}), 2.0);
        assert_eq!(log.borrow().len(), 1, "reported once (fallback)");
        assert_eq!(log.borrow()[0], DECLINED_FOREGROUND_MESSAGE);
    }

    #[test]
    fn foreground_throw_reports_message_host() {
        let host = ScriptedHost { calls: RefCell::new(Vec::new()), result: Err("host exploded".to_string()) };
        let (log, report) = report_log();
        let mut timers = Timers::new(Some(Box::new(host)), report);
        let _a = timers.foreground(Rc::new(|| {}), 1.0);
        assert_eq!(log.borrow().as_slice(), ["host exploded".to_string()].as_slice());
    }

    #[test]
    fn background_decline_without_report_and_throw_reports() {
        let host = ScriptedHost { calls: RefCell::new(Vec::new()), result: Ok(false) };
        let (log, report) = report_log();
        let mut timers = Timers::new(Some(Box::new(host)), report);
        let declined = timers.background(Rc::new(|| {}), 1.0);
        assert!(declined.is_none());
        assert!(log.borrow().is_empty(), "background decline produces no report");
    }

    #[test]
    fn background_throw_reports_each_occurrence() {
        let host = ScriptedHost { calls: RefCell::new(Vec::new()), result: Err("bad host".to_string()) };
        let (log, report) = report_log();
        let mut timers = Timers::new(Some(Box::new(host)), report);
        assert!(timers.background(Rc::new(|| {}), 1.0).is_none());
        assert!(timers.background(Rc::new(|| {}), 2.0).is_none());
        assert_eq!(log.borrow().len(), 2, "background throw reports every occurrence");
    }

    #[test]
    fn native_timer_arm_deterministic() {
        let (log, report) = report_log();
        let mut timers = Timers::new(None, report);
        let _a = timers.foreground(Rc::new(|| {}), 5.0);
        let _b = timers.background(Rc::new(|| {}), 5.0);
        assert!(log.borrow().is_empty());
    }
}
