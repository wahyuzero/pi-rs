use std::rc::Rc;

pub struct CountdownTimer {
    interval_active: bool,
    remaining_seconds: f64,
    render_requests: u64,
    on_tick: Rc<dyn Fn(f64)>,
    on_expire: Rc<dyn Fn()>,
}

impl CountdownTimer {
    pub fn new(timeout_ms: f64, on_tick: Rc<dyn Fn(f64)>, on_expire: Rc<dyn Fn()>) -> Self {
        let remaining_seconds = (timeout_ms / 1000.0).ceil();
        on_tick(remaining_seconds);
        let mut timer = Self {
            interval_active: true,
            remaining_seconds,
            render_requests: 0,
            on_tick,
            on_expire,
        };
        timer.interval_active = true;
        timer
    }

    pub fn tick(&mut self) {
        if !self.interval_active {
            return;
        }
        self.remaining_seconds -= 1.0;
        (self.on_tick)(self.remaining_seconds);
        self.render_requests += 1;
        if self.remaining_seconds <= 0.0 {
            self.dispose();
            (self.on_expire)();
        }
    }

    /// `dispose()`.
    pub fn dispose(&mut self) {
        self.interval_active = false;
    }

    pub fn state(&self) -> (f64, bool, u64) {
        (self.remaining_seconds, self.interval_active, self.render_requests)
    }
}
