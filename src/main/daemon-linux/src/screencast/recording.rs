use std::time::Instant;

use anyhow::Result;
use image::RgbaImage;
use poratake_daemon_common::geometry::{CaptureRect, PixelFitRect};

use super::frames::CapturedFrame;
use super::geometry::{SourceRegion, source_crop};
use super::source::{CaptureCursor, SourceKind, SourceRequest};
use super::{FRAME_TIMEOUT, ScreencastCapture};

const FALLBACK_REQUEST_SCALE: f64 = 1.0;

pub struct RecordingSource {
    screencast: ScreencastCapture,
    region: Option<CaptureRect>,
    size: (u32, u32),
}

impl RecordingSource {
    pub fn open(region: CaptureRect, frame_rate: u32) -> Result<Self> {
        let screencast = ScreencastCapture::open(SourceRequest {
            kind: SourceKind::Monitor,
            cursor: CaptureCursor::Hidden,
            frame_rate,
        })?;
        let region = region.has_positive_size().then_some(region);
        let first = screencast.latest_frame(Instant::now() + FRAME_TIMEOUT)?;
        let crop = frame_crop(&screencast, region, &first)?;
        Ok(Self {
            screencast,
            region,
            size: (crop.width, crop.height),
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn next_frame(&self) -> Result<RgbaImage> {
        let frame = self
            .screencast
            .latest_frame(Instant::now() + FRAME_TIMEOUT)?;
        Ok(frame.crop(frame_crop(&self.screencast, self.region, &frame)?))
    }
}

fn frame_crop(
    screencast: &ScreencastCapture,
    region: Option<CaptureRect>,
    frame: &CapturedFrame,
) -> Result<PixelFitRect> {
    let extent = screencast.extent(frame);
    let Some(rect) = region else {
        return Ok(extent.full());
    };
    let scale = extent
        .logical_size
        .filter(|(width, _)| *width > 0)
        .map(|(width, _)| f64::from(frame.image.width()) / f64::from(width))
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .unwrap_or(FALLBACK_REQUEST_SCALE);
    let region = SourceRegion {
        rect,
        origin: screencast.info().position.unwrap_or_default(),
        scale,
    };
    Ok(source_crop(region, extent)?)
}
