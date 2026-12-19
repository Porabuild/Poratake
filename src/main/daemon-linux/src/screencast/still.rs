use std::time::Instant;

use anyhow::Result;
use image::RgbaImage;
use poratake_daemon_common::file_url::decode_file_url;
use poratake_daemon_common::geometry::{DisplayCaptureContext, DisplayOrigin, PixelFitRect};

pub use super::geometry::SourceExtent;
use super::geometry::{CropError, SourceRegion, source_crop_with_tolerance};
use super::outputs::{list_outputs, split_composite_frame};
use super::source::{CaptureCursor, SourceKind, SourceRequest};
use super::{FRAME_TIMEOUT, ScreencastCapture};

const STILL_FRAME_RATE: u32 = 30;

fn logical_origin(origin: DisplayOrigin, scale: f64) -> DisplayOrigin {
    DisplayOrigin {
        x: (f64::from(origin.x) / scale).round() as i32,
        y: (f64::from(origin.y) / scale).round() as i32,
    }
}

#[cfg(test)]
pub fn capture_crop(
    capture: &DisplayCaptureContext,
    extent: SourceExtent,
) -> Result<PixelFitRect, CropError> {
    capture_crop_on(capture, extent, None)
}

pub fn capture_crop_on(
    capture: &DisplayCaptureContext,
    extent: SourceExtent,
    stream_position: Option<DisplayOrigin>,
) -> Result<PixelFitRect, CropError> {
    if capture.full_display {
        if extent.pixel_size.0 == 0 || extent.pixel_size.1 == 0 {
            return Err(CropError::EmptySource);
        }
        return Ok(extent.full());
    }
    let scale = capture.scale_factor;
    let origin = stream_position.unwrap_or_else(|| logical_origin(capture.display_origin(), scale));
    source_crop_with_tolerance(
        SourceRegion {
            rect: capture.rect,
            origin,
            scale,
        },
        extent,
        0.5 + 0.5 / scale,
    )
}

pub fn capture_area(capture: &DisplayCaptureContext) -> Result<RgbaImage> {
    let scale = capture.scale_factor.max(0.1);
    let target = (!capture.full_display).then_some(poratake_daemon_common::geometry::CaptureRect {
        x: (f64::from(capture.rect.x) / scale).round() as i32,
        y: (f64::from(capture.rect.y) / scale).round() as i32,
        width: (f64::from(capture.rect.width) / scale).round().max(1.0) as i32,
        height: (f64::from(capture.rect.height) / scale).round().max(1.0) as i32,
    });
    let screencast = ScreencastCapture::open(SourceRequest {
        kind: SourceKind::Monitor,
        cursor: CaptureCursor::Hidden,
        frame_rate: STILL_FRAME_RATE,
        target,
    })?;
    let frame = screencast.latest_frame(Instant::now() + FRAME_TIMEOUT)?;
    let crop = capture_crop_on(
        capture,
        screencast.extent(&frame),
        screencast.info().position,
    )?;
    Ok(frame.crop(crop))
}

pub fn capture_display_frames() -> Result<Vec<(RgbaImage, DisplayOrigin, (u32, u32))>> {
    if let Ok(image) = portal_screenshot_image() {
        let outputs = list_outputs();
        return Ok(split_composite_frame(&image, &outputs));
    }
    Ok(ScreencastCapture::capture_all_monitors(STILL_FRAME_RATE)?)
}

pub fn capture_window() -> Result<RgbaImage> {
    let screencast = ScreencastCapture::open(SourceRequest {
        kind: SourceKind::Window,
        cursor: CaptureCursor::Hidden,
        frame_rate: STILL_FRAME_RATE,
        target: None,
    })?;
    let frame = screencast.latest_frame(Instant::now() + FRAME_TIMEOUT)?;
    Ok((*frame.image).clone())
}

fn portal_screenshot_image() -> Result<RgbaImage> {
    let response = async_io::block_on(async {
        let request = ashpd::desktop::screenshot::Screenshot::request()
            .interactive(false)
            .modal(false)
            .send()
            .await?;
        request.response()
    })?;
    let path = decode_file_url(response.uri().as_str())
        .ok_or_else(|| anyhow::anyhow!("portal screenshot returned a non-file URI"))?;
    let decoded = image::open(&path).map(|image| image.into_rgba8());
    let _ = std::fs::remove_file(&path);
    Ok(decoded?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use poratake_daemon_common::geometry::CaptureRect;

    fn display_capture(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        scale: f64,
    ) -> DisplayCaptureContext {
        DisplayCaptureContext::new(
            CaptureRect {
                x,
                y,
                width,
                height,
            },
            scale,
            DisplayOrigin::default(),
            None,
        )
    }

    fn extent(pixels: (u32, u32), logical: (u32, u32)) -> SourceExtent {
        SourceExtent {
            pixel_size: pixels,
            logical_size: Some(logical),
        }
    }

    #[test]
    fn full_display_ignores_the_application_rect_and_scale() {
        let capture = display_capture(0, 0, 960, 600, 1.0).with_full_display();

        assert_eq!(
            capture_crop(&capture, extent((1920, 1200), (1920, 1200))),
            Ok(PixelFitRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1200,
            })
        );
    }

    #[test]
    fn area_crop_keeps_the_bounded_mapping_at_fractional_scale() {
        let capture = display_capture(240, 160, 600, 440, 1.5);

        let crop = capture_crop(&capture, extent((1920, 1200), (1920, 1200)))
            .expect("fractional area crop");

        assert_eq!(
            crop,
            PixelFitRect {
                x: 240,
                y: 160,
                width: 600,
                height: 440,
            }
        );
        assert!(crop.x + crop.width <= 1920);
        assert!(crop.y + crop.height <= 1200);
    }

    #[test]
    fn rounded_right_edge_clamps_to_the_frame() {
        let capture = display_capture(0, 0, 1923, 100, 1.25);

        assert_eq!(
            capture_crop(&capture, extent((1922, 100), (1538, 80))),
            Ok(PixelFitRect {
                x: 0,
                y: 0,
                width: 1922,
                height: 100,
            })
        );
    }

    #[test]
    fn rounded_bottom_edge_clamps_to_the_frame() {
        let capture = display_capture(0, 0, 100, 1083, 1.25);

        assert_eq!(
            capture_crop(&capture, extent((100, 1082), (80, 866))),
            Ok(PixelFitRect {
                x: 0,
                y: 0,
                width: 100,
                height: 1082,
            })
        );
    }

    #[test]
    fn overflow_beyond_rounding_tolerance_is_rejected() {
        let capture = display_capture(0, 0, 1925, 100, 1.25);

        assert_eq!(
            capture_crop(&capture, extent((1922, 100), (1538, 80))),
            Err(CropError::OutsideSource)
        );
    }

    #[test]
    fn a_crop_starting_at_the_logical_extent_is_rejected() {
        let capture = display_capture(1920, 0, 1, 100, 2.0);

        assert_eq!(
            capture_crop(&capture, extent((1920, 100), (960, 50))),
            Err(CropError::OutsideSource)
        );
    }

    #[test]
    fn decodes_portal_file_uris_for_screenshots() {
        assert_eq!(
            decode_file_url("file:///tmp/Poratake%20Shot.png").as_deref(),
            Some("/tmp/Poratake Shot.png")
        );
        assert_eq!(
            decode_file_url("file://localhost/var/tmp/cap.png").as_deref(),
            Some("/var/tmp/cap.png")
        );
        assert_eq!(decode_file_url("https://example.com/a.png"), None);
    }

    #[test]
    fn multi_monitor_capture_uses_stream_position_when_display_origin_is_zero() {
        let capture = display_capture(2120, 160, 400, 300, 1.0);
        let crop = capture_crop_on(
            &capture,
            extent((2560, 1440), (2560, 1440)),
            Some(DisplayOrigin { x: 1920, y: 0 }),
        )
        .expect("stream position crop");
        assert_eq!(
            crop,
            PixelFitRect {
                x: 200,
                y: 160,
                width: 400,
                height: 300,
            }
        );
    }
}
