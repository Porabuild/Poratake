use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) struct PlaybackClock {
    pub(super) started: Instant,
    pub(super) playhead: f64,
}

impl PlaybackClock {
    pub(super) fn position(self, now: Instant) -> f64 {
        self.playhead + now.saturating_duration_since(self.started).as_secs_f64()
    }
}
