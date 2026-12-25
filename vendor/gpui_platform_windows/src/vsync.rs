use std::{
    sync::LazyLock,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use gpui::FrameRequestSource;
use gpui_util::ResultExt;
use windows::Win32::{
    Foundation::HWND,
    Graphics::Dwm::{DWM_TIMING_INFO, DwmFlush, DwmGetCompositionTimingInfo},
    System::Performance::QueryPerformanceFrequency,
};

static QPC_TICKS_PER_SECOND: LazyLock<u64> = LazyLock::new(|| {
    let mut frequency = 0;
    // On systems that run Windows XP or later, the function will always succeed and
    // will thus never return zero.
    unsafe { QueryPerformanceFrequency(&mut frequency).unwrap() };
    frequency as u64
});

const VSYNC_INTERVAL_THRESHOLD: Duration = Duration::from_millis(1);
const DEFAULT_VSYNC_INTERVAL: Duration = Duration::from_micros(16_666); // ~60Hz

pub(crate) struct VSyncProvider {
    interval: Duration,
    f: Box<dyn Fn() -> bool>,
}

impl VSyncProvider {
    pub(crate) fn new() -> Self {
        let interval = get_dwm_interval()
            .context("Failed to get DWM interval")
            .log_err()
            .unwrap_or(DEFAULT_VSYNC_INTERVAL);
        let f = Box::new(|| unsafe { DwmFlush().is_ok() });
        Self { interval, f }
    }

    pub(crate) fn wait_for_vsync(&self) -> FrameRequestSource {
        let vsync_start = Instant::now();
        let wait_succeeded = (self.f)();
        let elapsed = vsync_start.elapsed();
        // DwmFlush and DCompositionWaitForCompositorClock returns very early
        // instead of waiting until vblank when the monitor goes to sleep or is
        // unplugged (nothing to present due to desktop occlusion). We use 1ms as
        // a threshold for the duration of the wait functions and fallback to
        // Sleep() if it returns before that. This could happen during normal
        // operation for the first call after the vsync thread becomes non-idle,
        // but it shouldn't happen often.
        if !wait_succeeded || elapsed < VSYNC_INTERVAL_THRESHOLD {
            log::trace!("VSyncProvider::wait_for_vsync() took less time than expected");
            std::thread::sleep(self.interval);
            FrameRequestSource::LocalSchedule
        } else {
            FrameRequestSource::NativeCallback
        }
    }
}

fn resolve_dwm_interval(
    qpc_period: u64,
    qpc_freq: u64,
    refresh_den: u64,
    refresh_num: u64,
) -> Duration {
    let interval = retrieve_duration(qpc_period, qpc_freq);
    if interval >= VSYNC_INTERVAL_THRESHOLD {
        return interval;
    }
    let fallback = retrieve_duration(refresh_den, refresh_num);
    if fallback < VSYNC_INTERVAL_THRESHOLD {
        DEFAULT_VSYNC_INTERVAL
    } else {
        fallback
    }
}

fn get_dwm_interval() -> Result<Duration> {
    let mut timing_info = DWM_TIMING_INFO {
        cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut timing_info) }?;
    Ok(resolve_dwm_interval(
        timing_info.qpcRefreshPeriod,
        *QPC_TICKS_PER_SECOND,
        timing_info.rateRefresh.uiDenominator as u64,
        timing_info.rateRefresh.uiNumerator as u64,
    ))
}

#[inline]
fn retrieve_duration(counts: u64, ticks_per_second: u64) -> Duration {
    if ticks_per_second == 0 {
        return DEFAULT_VSYNC_INTERVAL;
    }
    let micros = (counts as u128) * 1_000_000 / ticks_per_second as u128;
    Duration::from_micros(micros.min(u64::MAX as u128) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_dwm_interval_clamps_degenerate_refresh_rates() {
        assert_eq!(
            resolve_dwm_interval(60, 10_000_000, 0, 60),
            DEFAULT_VSYNC_INTERVAL
        );
        assert_eq!(
            resolve_dwm_interval(60, 10_000_000, 1, 5_000),
            DEFAULT_VSYNC_INTERVAL
        );
        assert_eq!(
            resolve_dwm_interval(60, 10_000_000, 1, 60),
            Duration::from_micros(16_666)
        );
        assert_eq!(
            resolve_dwm_interval(166_667, 10_000_000, 1, 144),
            Duration::from_micros(16_666)
        );
    }

    #[test]
    fn retrieve_duration_handles_refresh_rates_and_zero() {
        assert_eq!(retrieve_duration(1, 60), Duration::from_micros(16_666));
        assert_eq!(retrieve_duration(1, 144), Duration::from_micros(6_944));
        assert_eq!(retrieve_duration(1, 0), DEFAULT_VSYNC_INTERVAL);
        assert_eq!(
            retrieve_duration(166_667, 10_000_000),
            Duration::from_micros(16_666)
        );
    }

    #[test]
    fn successful_compositor_wait_reports_native_callback() {
        let provider = VSyncProvider {
            interval: Duration::ZERO,
            f: Box::new(|| {
                std::thread::sleep(VSYNC_INTERVAL_THRESHOLD * 2);
                true
            }),
        };

        assert_eq!(
            provider.wait_for_vsync(),
            FrameRequestSource::NativeCallback
        );
    }

    #[test]
    fn failed_compositor_wait_reports_local_schedule_even_after_threshold() {
        let provider = VSyncProvider {
            interval: Duration::ZERO,
            f: Box::new(|| {
                std::thread::sleep(VSYNC_INTERVAL_THRESHOLD * 2);
                false
            }),
        };

        assert_eq!(provider.wait_for_vsync(), FrameRequestSource::LocalSchedule);
    }
}
