pub const DEFAULT_DURATION_MS: f64 = 1000.0;

pub struct FlashEntry {
    pub id: f64,
    pub message: String,
    pub timer: Option<f64>,
}

pub struct AltScreenFlashContainer {
    pub entries: Vec<FlashEntry>,
    pub next_id: f64,
}

impl Default for AltScreenFlashContainer {
    fn default() -> Self {
        Self::new()
    }
}

impl AltScreenFlashContainer {
    pub fn new() -> Self {
        AltScreenFlashContainer { entries: Vec::new(), next_id: 0.0 }
    }

    pub fn clear_entries(&mut self) {
        self.entries.clear();
    }
}
