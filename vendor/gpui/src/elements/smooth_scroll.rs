use crate::{IsZero, Pixels, Point, ScrollEvent, ScrollSource, point, px};
use gpui_scheduler::Instant;

const TIME_CONSTANT_SECS: f32 = 0.045;
const MAX_STEP_DT_SECS: f32 = 0.1;
const SNAP_EPSILON: f32 = 0.5;

#[derive(Debug, Default)]
pub(crate) struct SmoothScrollState {
    target: Point<Pixels>,
    last_tick: Option<Instant>,
    active: bool,
    frame_scheduled: bool,
}

pub(crate) fn should_smooth_wheel(event: &ScrollEvent, reduce_motion: bool) -> bool {
    !reduce_motion && !event.delta.precise() && event.source == ScrollSource::Pointer
}

fn axis_next(
    current: Pixels,
    prev_target: Pixels,
    active: bool,
    delta: Pixels,
    max: Pixels,
) -> (Pixels, bool) {
    let min = -max;
    let prev = if active {
        prev_target.clamp(min, Pixels::ZERO)
    } else {
        current
    };
    let remaining = prev - current;
    let reversing = active
        && ((remaining > Pixels::ZERO && delta < Pixels::ZERO)
            || (remaining < Pixels::ZERO && delta > Pixels::ZERO));
    let base = if reversing { current } else { prev };
    let next = (base + delta).clamp(min, Pixels::ZERO);
    let moved = !delta.is_zero() && next != prev;
    (next, moved)
}

fn step_axis(current: Pixels, target: Pixels, alpha: f32) -> Pixels {
    let remaining = target - current;
    if remaining.abs() <= px(SNAP_EPSILON) {
        return target;
    }
    let stepped = current + remaining * alpha;
    if (target - stepped).abs() <= px(SNAP_EPSILON) {
        target
    } else {
        stepped
    }
}

impl SmoothScrollState {
    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    pub(crate) fn cancel(&mut self) {
        self.active = false;
        self.last_tick = None;
    }

    pub(crate) fn mark_frame_scheduled(&mut self) -> bool {
        if self.frame_scheduled {
            return false;
        }
        self.frame_scheduled = true;
        true
    }

    pub(crate) fn clear_frame_scheduled(&mut self) {
        self.frame_scheduled = false;
    }

    pub(crate) fn clamp_target(&mut self, max_offset: Point<Pixels>) {
        if !self.active {
            return;
        }
        self.target.x = self.target.x.clamp(-max_offset.x, Pixels::ZERO);
        self.target.y = self.target.y.clamp(-max_offset.y, Pixels::ZERO);
    }

    pub(crate) fn finish(&mut self, max_offset: Point<Pixels>) -> Point<Pixels> {
        let target = point(
            self.target.x.clamp(-max_offset.x, Pixels::ZERO),
            self.target.y.clamp(-max_offset.y, Pixels::ZERO),
        );
        self.cancel();
        target
    }

    pub(crate) fn apply_wheel_delta(
        &mut self,
        current: Point<Pixels>,
        delta: Point<Pixels>,
        max_offset: Point<Pixels>,
        now: Instant,
    ) -> bool {
        let max_x = max_offset.x.max(Pixels::ZERO);
        let max_y = max_offset.y.max(Pixels::ZERO);
        let clamped_current = point(
            current.x.clamp(-max_x, Pixels::ZERO),
            current.y.clamp(-max_y, Pixels::ZERO),
        );
        let (next_x, moved_x) = axis_next(
            clamped_current.x,
            self.target.x,
            self.active,
            delta.x,
            max_x,
        );
        let (next_y, moved_y) = axis_next(
            clamped_current.y,
            self.target.y,
            self.active,
            delta.y,
            max_y,
        );
        if !moved_x && !moved_y {
            return false;
        }
        self.target = point(next_x, next_y);
        self.active = true;
        if self.last_tick.is_none() {
            self.last_tick = Some(now);
        }
        true
    }

    pub(crate) fn tick(
        &mut self,
        current: Point<Pixels>,
        max_offset: Point<Pixels>,
        now: Instant,
    ) -> Option<Point<Pixels>> {
        if !self.active {
            return None;
        }
        let max_x = max_offset.x.max(Pixels::ZERO);
        let max_y = max_offset.y.max(Pixels::ZERO);
        self.target.x = self.target.x.clamp(-max_x, Pixels::ZERO);
        self.target.y = self.target.y.clamp(-max_y, Pixels::ZERO);
        let clamped_current = point(
            current.x.clamp(-max_x, Pixels::ZERO),
            current.y.clamp(-max_y, Pixels::ZERO),
        );
        let dt = self
            .last_tick
            .map(|last| {
                if now > last {
                    now.duration_since(last).as_secs_f32()
                } else {
                    0.0
                }
            })
            .unwrap_or(0.0)
            .clamp(0.0, MAX_STEP_DT_SECS);
        self.last_tick = Some(now);
        let alpha = if dt > 0.0 {
            1.0 - (-dt / TIME_CONSTANT_SECS).exp()
        } else {
            0.0
        };
        let next = point(
            step_axis(clamped_current.x, self.target.x, alpha).clamp(-max_x, Pixels::ZERO),
            step_axis(clamped_current.y, self.target.y, alpha).clamp(-max_y, Pixels::ZERO),
        );
        if next == self.target {
            self.cancel();
        }
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn smooth_scroll_converges_across_ticks() {
        let start = Instant::now();
        let max = point(px(0.0), px(500.0));
        let mut state = SmoothScrollState::default();
        assert!(state.apply_wheel_delta(
            point(px(0.0), px(0.0)),
            point(px(0.0), px(-60.0)),
            max,
            start
        ));
        let mut current = point(px(0.0), px(0.0));
        let first = state
            .tick(current, max, start + Duration::from_millis(16))
            .unwrap();
        assert!(first.y < px(0.0) && first.y > px(-60.0));
        current = first;
        for step in 2..=30 {
            let Some(next) = state.tick(current, max, start + Duration::from_millis(step * 16))
            else {
                break;
            };
            current = next;
        }
        assert_eq!(current.y, px(-60.0));
        assert!(!state.is_active());
    }

    #[test]
    fn smooth_scroll_accumulates_and_reverses_from_current_position() {
        let start = Instant::now();
        let max = point(px(0.0), px(500.0));
        let mut state = SmoothScrollState::default();
        assert!(state.apply_wheel_delta(
            point(px(0.0), px(0.0)),
            point(px(0.0), px(-60.0)),
            max,
            start
        ));
        assert!(state.apply_wheel_delta(
            point(px(0.0), px(0.0)),
            point(px(0.0), px(-60.0)),
            max,
            start
        ));
        assert_eq!(state.target.y, px(-120.0));
        let mid = state
            .tick(
                point(px(0.0), px(0.0)),
                max,
                start + Duration::from_millis(16),
            )
            .unwrap();
        assert!(state.apply_wheel_delta(
            mid,
            point(px(0.0), px(20.0)),
            max,
            start + Duration::from_millis(16)
        ));
        assert_eq!(
            state.target.y,
            (mid.y + px(20.0)).clamp(-max.y, Pixels::ZERO)
        );
    }

    #[test]
    fn smooth_scroll_rejects_boundary_deltas_and_clamps_or_cancels() {
        let start = Instant::now();
        let max = point(px(0.0), px(100.0));
        let mut state = SmoothScrollState::default();
        assert!(!state.apply_wheel_delta(
            point(px(0.0), px(0.0)),
            point(px(0.0), px(60.0)),
            max,
            start
        ));
        assert!(!state.is_active());
        assert!(state.apply_wheel_delta(
            point(px(0.0), px(0.0)),
            point(px(0.0), px(-80.0)),
            max,
            start
        ));
        assert!(state.apply_wheel_delta(
            point(px(0.0), px(0.0)),
            point(px(0.0), px(-80.0)),
            max,
            start
        ));
        assert_eq!(state.target.y, px(-100.0));
        assert!(!state.apply_wheel_delta(
            point(px(0.0), px(0.0)),
            point(px(0.0), px(-60.0)),
            max,
            start
        ));
        state.clamp_target(point(px(0.0), px(40.0)));
        assert_eq!(state.target.y, px(-40.0));
        state.cancel();
        assert!(!state.is_active());
        assert!(state.tick(point(px(0.0), px(0.0)), max, start).is_none());
    }
}
