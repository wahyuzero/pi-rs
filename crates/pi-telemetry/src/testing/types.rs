use crate::memory::TelemetryContext;

pub struct TelemetryAdapterFixture {
    pub context: TelemetryContext,
}

impl TelemetryAdapterFixture {
    pub fn in_memory() -> Self {
        TelemetryAdapterFixture {
            context: TelemetryContext::in_memory(
                "conformance-scope",
                std::rc::Rc::new(crate::memory::FixedClock::new(1_700_000_000_000.0, 1000.0)),
            ),
        }
    }
}

pub type TelemetryAdapterFixtureFactory = dyn Fn() -> TelemetryAdapterFixture;

pub struct TelemetryAdapterConformanceCase {
    pub group: &'static str,
    pub name: &'static str,
    pub run: Box<dyn Fn()>,
}
