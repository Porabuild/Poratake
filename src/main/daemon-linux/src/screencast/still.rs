use std::time::Instant;

use anyhow::Result;
use image::RgbaImage;
use poratake_daemon_common::geometry::{DisplayCaptureContext, DisplayOrigin};

use super::geometry::{SourceRegion, source_crop};
use super::source::{CaptureCursor, SourceKind, SourceRequest};
use super::{FRAME_TIMEOUT, ScreencastCapture};

const STILL_FRAME_RATE: u32 = 30;

fn logical_origin(origin: DisplayOrigin, scale: f64) -> DisplayOrigin {
    DisplayOrigin {
        x: (f64::from(origin.x) / scale).round() as i32,
        y: (f64::from(origin.y) / scale).round() as i32,
    }
}

pub fn capture_area(capture: &DisplayCaptureContext) -> Result<RgbaImage> {
    let screencast = ScreencastCapture::open(SourceRequest {
        kind: SourceKind::Monitor,
        cursor: CaptureCursor::Hidden,
        frame_rate: STILL_FRAME_RATE,
    })?;
    let frame = screencast.latest_frame(Instant::now() + FRAME_TIMEOUT)?;
    let crop = source_crop(
        SourceRegion {
            rect: capture.rect,
            origin: logical_origin(capture.display_origin(), capture.scale_factor),
            scale: capture.scale_factor,
        },
        screencast.extent(&frame),
    )?;
    Ok(frame.crop(crop))
}
