pub struct HeldFrame<T> {
    frame: Option<(T, i64)>,
    settle_time: i64,
}

impl<T> HeldFrame<T> {
    pub fn new(frame_duration: i64) -> Self {
        Self {
            frame: None,
            settle_time: frame_duration + frame_duration / 2,
        }
    }

    pub fn hold(&mut self, frame: T, source_time: i64) {
        self.frame = Some((frame, source_time));
    }

    pub fn clear(&mut self) {
        self.frame = None;
    }

    pub fn take(&mut self) -> Option<T> {
        self.frame.take().map(|(frame, _)| frame)
    }

    pub fn take_settled(&mut self, now: i64) -> Option<T> {
        self.frame
            .take_if(|(_, source_time)| now.saturating_sub(*source_time) >= self.settle_time)
            .map(|(frame, _)| frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME_DURATION: i64 = 333_333;

    #[test]
    fn waits_for_the_next_frame_of_a_slow_source_before_settling() {
        let mut held = HeldFrame::new(FRAME_DURATION);
        held.hold("frame", 1_000_000);

        assert_eq!(held.take_settled(1_000_000 + FRAME_DURATION), None);
        assert_eq!(held.take_settled(1_000_000 + 499_999), Some("frame"));
        assert_eq!(held.take_settled(10_000_000), None);
    }

    #[test]
    fn a_newer_frame_replaces_the_held_one_and_restarts_the_wait() {
        let mut held = HeldFrame::new(FRAME_DURATION);
        held.hold("older", 0);
        held.hold("newer", 400_000);

        assert_eq!(held.take_settled(600_000), None);
        assert_eq!(held.take_settled(900_000), Some("newer"));
    }

    #[test]
    fn a_pause_takes_the_frame_at_once_and_clearing_drops_it() {
        let mut held = HeldFrame::new(FRAME_DURATION);
        held.hold("paused", 0);
        assert_eq!(held.take(), Some("paused"));

        held.hold("closed", 0);
        held.clear();
        assert_eq!(held.take(), None);
    }
}
