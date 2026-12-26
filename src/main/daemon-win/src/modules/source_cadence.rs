use super::video_pipeline::HNS_PER_SECOND_I64;

const MEASURE_WINDOW_HNS: i64 = HNS_PER_SECOND_I64 / 2;
const STILL_GAP_HNS: i64 = HNS_PER_SECOND_I64 / 8;
const ENTER_SOURCE_TIMING_PERCENT: i64 = 105;
const LEAVE_SOURCE_TIMING_PERCENT: i64 = 115;

pub struct SourceCadence {
    target_rate: i64,
    window_start: Option<i64>,
    last_observed: i64,
    frames: i64,
    keeps_source_timing: bool,
}

impl SourceCadence {
    pub fn new(target_rate: i64) -> Self {
        Self {
            target_rate,
            window_start: None,
            last_observed: 0,
            frames: 0,
            keeps_source_timing: false,
        }
    }

    pub fn observe(&mut self, elapsed: i64) {
        let gap = elapsed.saturating_sub(self.last_observed);
        self.last_observed = elapsed;
        let Some(start) = self.window_start.filter(|_| gap < STILL_GAP_HNS) else {
            self.window_start = Some(elapsed);
            self.frames = 0;
            return;
        };
        self.frames += 1;
        let window = elapsed.saturating_sub(start);
        if window < MEASURE_WINDOW_HNS {
            return;
        }

        let measured = self.frames.saturating_mul(HNS_PER_SECOND_I64 * 100);
        let expected = window.saturating_mul(self.target_rate);
        let limit = if self.keeps_source_timing {
            LEAVE_SOURCE_TIMING_PERCENT
        } else {
            ENTER_SOURCE_TIMING_PERCENT
        };
        self.keeps_source_timing = measured < expected.saturating_mul(limit);
        self.window_start = Some(elapsed);
        self.frames = 0;
    }

    pub fn keeps_source_timing(&self) -> bool {
        self.keeps_source_timing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(cadence: &mut SourceCadence, start: i64, rate: i64, seconds: i64) -> i64 {
        for index in 1..=rate * seconds {
            cadence.observe(start + index * HNS_PER_SECOND_I64 / rate);
        }
        start + seconds * HNS_PER_SECOND_I64
    }

    #[test]
    fn follows_sources_that_are_clearly_slower_or_faster_than_the_target() {
        let mut cadence = SourceCadence::new(120);
        let slow = feed(&mut cadence, 0, 100, 2);
        assert!(cadence.keeps_source_timing());
        feed(&mut cadence, slow, 200, 2);
        assert!(!cadence.keeps_source_timing());
    }

    #[test]
    fn keeps_its_mode_while_the_source_hovers_around_the_target() {
        let mut cadence = SourceCadence::new(120);
        let hovering = feed(&mut cadence, 0, 132, 2);
        assert!(!cadence.keeps_source_timing());
        let slow = feed(&mut cadence, hovering, 118, 2);
        assert!(cadence.keeps_source_timing());
        feed(&mut cadence, slow, 132, 2);
        assert!(cadence.keeps_source_timing());
    }

    #[test]
    fn a_still_period_does_not_change_the_mode() {
        for (rate, keeps_source_timing) in [(112, false), (40, true)] {
            let mut cadence = SourceCadence::new(60);
            let moving = feed(&mut cadence, 0, rate, 2);
            let idle = feed(&mut cadence, moving, 2, 3);
            assert_eq!(cadence.keeps_source_timing(), keeps_source_timing);
            for index in 1..=rate {
                cadence.observe(idle + index * HNS_PER_SECOND_I64 / rate);
                assert_eq!(cadence.keeps_source_timing(), keeps_source_timing);
            }
        }
    }

    #[test]
    fn a_source_at_the_target_rate_keeps_its_own_timing() {
        let mut cadence = SourceCadence::new(60);
        feed(&mut cadence, 0, 60, 4);
        assert!(cadence.keeps_source_timing());
    }

    #[test]
    fn halved_144hz_and_full_75hz_updates_stay_on_the_60fps_grid() {
        for rate in [72, 75] {
            let mut cadence = SourceCadence::new(60);
            let slow = feed(&mut cadence, 0, 50, 2);
            assert!(cadence.keeps_source_timing());
            feed(&mut cadence, slow, rate, 2);
            assert!(!cadence.keeps_source_timing());
        }
    }
}
