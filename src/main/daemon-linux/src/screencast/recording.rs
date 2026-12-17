use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::Result;
use image::RgbaImage;
use poratake_daemon_common::geometry::{CaptureRect, DisplayOrigin, PixelFitRect};

use crate::recording_input::{CursorTimeline, area_cursor_position};

use super::frames::CapturedFrame;
use super::geometry::{SourceExtent, SourceRegion, source_crop_with_tolerance};
use super::source::{CaptureCursor, SourceKind, SourceRequest};
use super::{FRAME_TIMEOUT, ScreencastCapture};

const FALLBACK_REQUEST_SCALE: f64 = 1.0;

pub struct RecordingSource {
    screencast: ScreencastCapture,
    region: Option<CaptureRect>,
    size: (u32, u32),
    crop_slot: Arc<Mutex<Option<PixelFitRect>>>,
    cursor_timeline: Arc<CursorTimeline>,
    cached_frame: Mutex<Option<(u64, RgbaImage)>>,
}

impl RecordingSource {
    pub fn open(region: CaptureRect, frame_rate: u32) -> Result<Self> {
        let region = region.has_positive_size().then_some(region);
        let crop_slot: Arc<Mutex<Option<PixelFitRect>>> = Arc::new(Mutex::new(None));
        let cursor_timeline = Arc::new(CursorTimeline::new(CaptureRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }));

        let sink_crop = crop_slot.clone();
        let sink_timeline = cursor_timeline.clone();
        let cursor_sink = Arc::new(move |cursor_x: i32, cursor_y: i32| {
            let Some(crop) = *sink_crop.lock().unwrap() else {
                return;
            };
            let source_rect = CaptureRect {
                x: crop.x as i32,
                y: crop.y as i32,
                width: crop.width as i32,
                height: crop.height as i32,
            };
            let frame_rect = CaptureRect {
                x: 0,
                y: 0,
                width: source_rect.width,
                height: source_rect.height,
            };
            if let Some((nx, ny)) = area_cursor_position(
                (f64::from(cursor_x), f64::from(cursor_y)),
                source_rect,
                frame_rect,
            ) {
                sink_timeline.record_move(nx, ny);
            }
        });

        let screencast = ScreencastCapture::open_with_cursor(
            SourceRequest {
                kind: SourceKind::Monitor,
                cursor: CaptureCursor::Metadata,
                frame_rate,
                target: region,
            },
            Some(cursor_sink),
        )?;
        let first = screencast.latest_frame(Instant::now() + FRAME_TIMEOUT)?;
        let crop = frame_crop(&screencast, region, &first)?;
        *crop_slot.lock().unwrap() = Some(crop);
        cursor_timeline.set_frame(CaptureRect {
            x: 0,
            y: 0,
            width: crop.width as i32,
            height: crop.height as i32,
        });
        let cropped = first.crop(crop);
        let size = (crop.width, crop.height);
        Ok(Self {
            screencast,
            region,
            size,
            crop_slot,
            cursor_timeline,
            cached_frame: Mutex::new(Some((first.sequence, cropped))),
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn cursor_timeline(&self) -> Arc<CursorTimeline> {
        self.cursor_timeline.clone()
    }

    pub fn next_frame(&self) -> Result<RgbaImage> {
        let frame = self
            .screencast
            .latest_frame(Instant::now() + FRAME_TIMEOUT)?;
        if let Some((sequence, cached)) = self.cached_frame.lock().unwrap().as_ref()
            && *sequence == frame.sequence
        {
            return Ok(cached.clone());
        }
        let crop = frame_crop(&self.screencast, self.region, &frame)?;
        *self.crop_slot.lock().unwrap() = Some(crop);
        let cropped = frame.crop(crop);
        *self.cached_frame.lock().unwrap() = Some((frame.sequence, cropped.clone()));
        Ok(cropped)
    }
}

fn frame_crop(
    screencast: &ScreencastCapture,
    region: Option<CaptureRect>,
    frame: &CapturedFrame,
) -> Result<PixelFitRect> {
    frame_crop_for(
        screencast.extent(frame),
        screencast.info().position.unwrap_or_default(),
        region,
    )
}

fn frame_crop_for(
    extent: SourceExtent,
    origin: DisplayOrigin,
    region: Option<CaptureRect>,
) -> Result<PixelFitRect> {
    let Some(rect) = region else {
        return Ok(extent.full());
    };
    let scale = extent
        .logical_size
        .filter(|(width, _)| *width > 0)
        .map(|(width, _)| f64::from(extent.pixel_size.0) / f64::from(width))
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .unwrap_or(FALLBACK_REQUEST_SCALE);
    let region = SourceRegion {
        rect,
        origin,
        scale,
    };
    Ok(source_crop_with_tolerance(
        region,
        extent,
        0.5 + 0.5 / scale,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_crop_clamps_rounded_far_edges_at_125_percent_scale() {
        let right_edge = frame_crop_for(
            SourceExtent {
                pixel_size: (1922, 100),
                logical_size: Some((1538, 80)),
            },
            DisplayOrigin::default(),
            Some(CaptureRect {
                x: 0,
                y: 0,
                width: 1923,
                height: 100,
            }),
        )
        .expect("rounded right edge crop");
        assert_eq!(
            right_edge,
            PixelFitRect {
                x: 0,
                y: 0,
                width: 1922,
                height: 100,
            }
        );

        let bottom_edge = frame_crop_for(
            SourceExtent {
                pixel_size: (100, 1082),
                logical_size: Some((80, 866)),
            },
            DisplayOrigin::default(),
            Some(CaptureRect {
                x: 0,
                y: 0,
                width: 100,
                height: 1083,
            }),
        )
        .expect("rounded bottom edge crop");
        assert_eq!(
            bottom_edge,
            PixelFitRect {
                x: 0,
                y: 0,
                width: 100,
                height: 1082,
            }
        );
    }
}
