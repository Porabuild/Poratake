use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use image::RgbaImage;
use poratake_daemon_common::geometry::PixelFitRect;

use super::pixels::crop_rgba;

#[derive(Debug)]
pub struct CapturedFrame {
    pub image: Arc<RgbaImage>,
    pub sequence: u64,
}

impl CapturedFrame {
    pub fn is_full_crop(&self, crop: PixelFitRect) -> bool {
        crop.x == 0
            && crop.y == 0
            && crop.width == self.image.width()
            && crop.height == self.image.height()
    }

    pub fn crop_shared(&self, crop: PixelFitRect) -> Arc<RgbaImage> {
        if self.is_full_crop(crop) {
            return self.image.clone();
        }
        Arc::new(crop_rgba(&self.image, crop))
    }

    pub fn crop(&self, crop: PixelFitRect) -> RgbaImage {
        if self.is_full_crop(crop) {
            return (*self.image).clone();
        }
        crop_rgba(&self.image, crop)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameWaitError {
    Ended(String),
    TimedOut,
}

impl fmt::Display for FrameWaitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended(reason) => formatter.write_str(reason),
            Self::TimedOut => formatter.write_str("no frame arrived in time"),
        }
    }
}

impl std::error::Error for FrameWaitError {}

#[derive(Default)]
pub struct FrameSlot {
    state: Mutex<SlotState>,
    changed: Condvar,
}

#[derive(Default)]
struct SlotState {
    latest: Option<Arc<CapturedFrame>>,
    published: u64,
    ended: Option<String>,
}

impl FrameSlot {
    pub fn publish(&self, image: RgbaImage) {
        let mut state = self.lock();
        if state.ended.is_some() {
            return;
        }
        state.published += 1;
        state.latest = Some(Arc::new(CapturedFrame {
            image: Arc::new(image),
            sequence: state.published,
        }));
        drop(state);
        self.changed.notify_all();
    }

    pub fn end(&self, reason: impl Into<String>) {
        let mut state = self.lock();
        if state.ended.is_none() {
            state.ended = Some(reason.into());
        }
        drop(state);
        self.changed.notify_all();
    }

    pub fn wait_newer(
        &self,
        after: u64,
        deadline: Instant,
    ) -> Result<Arc<CapturedFrame>, FrameWaitError> {
        let mut state = self.lock();
        loop {
            if let Some(reason) = &state.ended {
                return Err(FrameWaitError::Ended(reason.clone()));
            }
            if let Some(frame) = state.latest.as_ref().filter(|frame| frame.sequence > after) {
                return Ok(frame.clone());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(FrameWaitError::TimedOut);
            }
            state = self
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SlotState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn pixel(value: u8) -> RgbaImage {
        RgbaImage::from_raw(1, 1, vec![value, value, value, 255]).expect("image")
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    #[test]
    fn hands_out_the_latest_frame_and_repeats_it_until_a_newer_one_arrives() {
        let slot = FrameSlot::default();
        slot.publish(pixel(1));
        slot.publish(pixel(2));

        let latest = slot.wait_newer(0, later()).expect("latest frame");
        assert_eq!(latest.sequence, 2);
        assert_eq!(latest.image.as_raw()[0], 2);
        assert_eq!(slot.wait_newer(0, later()).expect("same frame").sequence, 2);
        assert_eq!(
            slot.wait_newer(2, Instant::now())
                .map(|frame| frame.sequence),
            Err(FrameWaitError::TimedOut)
        );
    }

    #[test]
    fn times_out_without_a_frame() {
        let slot = FrameSlot::default();
        assert_eq!(
            slot.wait_newer(0, Instant::now())
                .map(|frame| frame.sequence),
            Err(FrameWaitError::TimedOut)
        );
    }

    #[test]
    fn wakes_a_waiter_with_a_frame_published_on_another_thread() {
        let slot = Arc::new(FrameSlot::default());
        let producer = slot.clone();
        let waiter =
            std::thread::spawn(move || slot.wait_newer(0, later()).map(|frame| frame.sequence));

        producer.publish(pixel(7));

        assert_eq!(waiter.join().expect("waiter thread"), Ok(1));
    }

    #[test]
    fn reports_an_ended_stream_before_any_stale_frame() {
        let slot = Arc::new(FrameSlot::default());
        slot.publish(pixel(1));
        let ender = slot.clone();
        let waiter =
            std::thread::spawn(move || slot.wait_newer(1, later()).map(|frame| frame.sequence));

        ender.end("the screen share was stopped");
        ender.end("a later reason");

        assert_eq!(
            waiter.join().expect("waiter thread"),
            Err(FrameWaitError::Ended("the screen share was stopped".into()))
        );
        ender.publish(pixel(2));
        assert_eq!(
            ender.wait_newer(0, later()).map(|frame| frame.sequence),
            Err(FrameWaitError::Ended("the screen share was stopped".into()))
        );
    }

    #[test]
    fn crops_a_frame_to_a_pixel_rect() {
        let frame = CapturedFrame {
            image: Arc::new(
                RgbaImage::from_raw(2, 1, vec![1, 0, 0, 255, 2, 0, 0, 255]).expect("image"),
            ),
            sequence: 1,
        };
        let cropped = frame.crop(PixelFitRect {
            x: 1,
            y: 0,
            width: 1,
            height: 1,
        });
        assert_eq!(cropped.into_raw(), vec![2, 0, 0, 255]);
    }

    #[test]
    fn full_frame_crop_shared_reuses_arc_without_copying() {
        let frame = CapturedFrame {
            image: Arc::new(
                RgbaImage::from_raw(2, 1, vec![1, 0, 0, 255, 2, 0, 0, 255]).expect("image"),
            ),
            sequence: 1,
        };
        let full = frame.crop_shared(PixelFitRect {
            x: 0,
            y: 0,
            width: 2,
            height: 1,
        });
        assert!(Arc::ptr_eq(&frame.image, &full));
        let sub = frame.crop_shared(PixelFitRect {
            x: 1,
            y: 0,
            width: 1,
            height: 1,
        });
        assert!(!Arc::ptr_eq(&frame.image, &sub));
        assert_eq!(sub.as_raw(), &vec![2, 0, 0, 255]);
    }
}
