use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::Result;
use image::{Rgba, RgbaImage};
use poratake_daemon_common::geometry::{CaptureRect, DisplayOrigin, PixelFitRect, fit_rect_pixels};

use crate::recording_input::{
    CursorTimeline, area_cursor_position, window_cursor_position_in_bounds,
};

use super::frames::CapturedFrame;
use super::geometry::{SourceExtent, SourceRegion, source_crop_with_tolerance};
use super::source::{CaptureCursor, SourceKind, SourceRequest};
use super::{FRAME_TIMEOUT, ScreencastCapture};

const FALLBACK_REQUEST_SCALE: f64 = 1.0;

pub struct RecordingSource {
    screencast: ScreencastCapture,
    region: Option<CaptureRect>,
    size: (u32, u32),
    window_mode: bool,
    crop_slot: Arc<Mutex<Option<PixelFitRect>>>,
    cursor_timeline: Option<Arc<CursorTimeline>>,
    cached_frame: Mutex<Option<(u64, Arc<RgbaImage>)>>,
}

#[derive(Clone, Copy, Debug)]
struct CursorMapping {
    crop: PixelFitRect,
    canvas_size: (u32, u32),
    window_mode: bool,
}

fn project_wayland_cursor(
    cursor_x: i32,
    cursor_y: i32,
    mapping: CursorMapping,
) -> Option<(f64, f64)> {
    let source_rect = CaptureRect {
        x: mapping.crop.x as i32,
        y: mapping.crop.y as i32,
        width: mapping.crop.width as i32,
        height: mapping.crop.height as i32,
    };
    let frame_rect = CaptureRect {
        x: 0,
        y: 0,
        width: source_rect.width,
        height: source_rect.height,
    };
    if mapping.window_mode
        && (mapping.crop.width, mapping.crop.height) != mapping.canvas_size
        && mapping.canvas_size.0 > 0
        && mapping.canvas_size.1 > 0
    {
        return window_cursor_position_in_bounds(
            (f64::from(cursor_x), f64::from(cursor_y)),
            source_rect,
            CaptureRect {
                x: 0,
                y: 0,
                width: mapping.canvas_size.0 as i32,
                height: mapping.canvas_size.1 as i32,
            },
        );
    }
    area_cursor_position(
        (f64::from(cursor_x), f64::from(cursor_y)),
        source_rect,
        frame_rect,
    )
}

fn recording_cursor_mode(capture_cursor: bool) -> CaptureCursor {
    if capture_cursor {
        CaptureCursor::Embedded
    } else {
        CaptureCursor::Metadata
    }
}

fn recording_region(region: CaptureRect, window_mode: bool) -> Option<CaptureRect> {
    if window_mode {
        return None;
    }
    region.has_positive_size().then_some(region)
}

impl RecordingSource {
    pub fn open(
        region: CaptureRect,
        frame_rate: u32,
        capture_cursor: bool,
        track_cursor: bool,
        window_mode: bool,
    ) -> Result<Self> {
        let kind = SourceKind::for_recording(window_mode);
        let region = recording_region(region, window_mode);
        let crop_slot: Arc<Mutex<Option<PixelFitRect>>> = Arc::new(Mutex::new(None));
        let canvas_slot: Arc<Mutex<Option<(u32, u32)>>> = Arc::new(Mutex::new(None));
        let (cursor_timeline, cursor_sink) = if track_cursor {
            let timeline = Arc::new(CursorTimeline::new(CaptureRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            }));
            let sink_crop = crop_slot.clone();
            let sink_canvas = canvas_slot.clone();
            let sink_timeline = timeline.clone();
            let sink: super::stream::CursorSink = Arc::new(move |cursor_x: i32, cursor_y: i32| {
                let Some(crop) = *sink_crop.lock().unwrap() else {
                    return;
                };
                let canvas_size = sink_canvas
                    .lock()
                    .unwrap()
                    .unwrap_or((crop.width, crop.height));
                if let Some((nx, ny)) = project_wayland_cursor(
                    cursor_x,
                    cursor_y,
                    CursorMapping {
                        crop,
                        canvas_size,
                        window_mode,
                    },
                ) {
                    sink_timeline.record_move(nx, ny);
                }
            });
            (Some(timeline), Some(sink))
        } else {
            (None, None)
        };

        let screencast = ScreencastCapture::open_with_cursor(
            SourceRequest {
                kind,
                cursor: recording_cursor_mode(capture_cursor),
                frame_rate,
                target: region,
            },
            cursor_sink,
        )?;
        let first = screencast.latest_frame(Instant::now() + FRAME_TIMEOUT)?;
        let crop = frame_crop(&screencast, region, &first)?;
        *crop_slot.lock().unwrap() = Some(crop);
        *canvas_slot.lock().unwrap() = Some((crop.width, crop.height));
        if let Some(timeline) = cursor_timeline.as_ref() {
            timeline.set_frame(CaptureRect {
                x: 0,
                y: 0,
                width: crop.width as i32,
                height: crop.height as i32,
            });
        }
        let cropped = first.crop_shared(crop);
        let size = (crop.width, crop.height);
        Ok(Self {
            screencast,
            region,
            size,
            window_mode,
            crop_slot,
            cursor_timeline,
            cached_frame: Mutex::new(Some((first.sequence, cropped))),
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn logical_origin(&self) -> DisplayOrigin {
        self.screencast.info().position.unwrap_or_default()
    }

    pub fn scale(&self) -> (f64, f64) {
        let Some((logical_w, logical_h)) = self.screencast.info().logical_size else {
            return (FALLBACK_REQUEST_SCALE, FALLBACK_REQUEST_SCALE);
        };
        if logical_w == 0 || logical_h == 0 {
            return (FALLBACK_REQUEST_SCALE, FALLBACK_REQUEST_SCALE);
        }
        let sx = f64::from(self.size.0) / f64::from(logical_w);
        let sy = f64::from(self.size.1) / f64::from(logical_h);
        if sx.is_finite() && sx > 0.0 && sy.is_finite() && sy > 0.0 {
            (sx, sy)
        } else {
            (FALLBACK_REQUEST_SCALE, FALLBACK_REQUEST_SCALE)
        }
    }

    pub fn cursor_timeline(&self) -> Option<Arc<CursorTimeline>> {
        self.cursor_timeline.clone()
    }

    pub fn next_frame(&self) -> Result<Arc<RgbaImage>> {
        let frame = self
            .screencast
            .latest_frame(Instant::now() + FRAME_TIMEOUT)?;
        let fit_target = self.window_mode.then_some(self.size);
        resolve_cached_frame(&self.cached_frame, &frame, fit_target, || {
            let crop = frame_crop(&self.screencast, self.region, &frame)?;
            *self.crop_slot.lock().unwrap() = Some(crop);
            Ok(crop)
        })
    }
}

fn fit_window_frame_shared(image: Arc<RgbaImage>, target: (u32, u32)) -> Arc<RgbaImage> {
    if image.dimensions() == target {
        return image;
    }
    let fit = fit_rect_pixels(image.dimensions(), target);
    let mut canvas = RgbaImage::from_pixel(target.0, target.1, Rgba([0, 0, 0, 255]));
    if fit.width == 0 || fit.height == 0 {
        return Arc::new(canvas);
    }
    if fit.width == image.width() && fit.height == image.height() {
        image::imageops::overlay(
            &mut canvas,
            image.as_ref(),
            i64::from(fit.x),
            i64::from(fit.y),
        );
        return Arc::new(canvas);
    }
    let resized = image::imageops::resize(
        image.as_ref(),
        fit.width,
        fit.height,
        image::imageops::FilterType::Triangle,
    );
    image::imageops::overlay(&mut canvas, &resized, i64::from(fit.x), i64::from(fit.y));
    Arc::new(canvas)
}

fn resolve_cached_frame(
    cache: &Mutex<Option<(u64, Arc<RgbaImage>)>>,
    frame: &CapturedFrame,
    fit_target: Option<(u32, u32)>,
    compute_crop: impl FnOnce() -> Result<PixelFitRect>,
) -> Result<Arc<RgbaImage>> {
    if let Some((sequence, cached)) = cache.lock().unwrap().as_ref()
        && *sequence == frame.sequence
    {
        return Ok(cached.clone());
    }
    let crop = compute_crop()?;
    let cropped = frame.crop_shared(crop);
    let resolved = match fit_target {
        Some(target) => fit_window_frame_shared(cropped, target),
        None => cropped,
    };
    *cache.lock().unwrap() = Some((frame.sequence, resolved.clone()));
    Ok(resolved)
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

    #[test]
    fn cached_frame_reuses_arc_on_full_crop_and_repeated_sequences() {
        let cache = Mutex::new(None);
        let full_image = Arc::new(
            RgbaImage::from_raw(
                2,
                2,
                vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255],
            )
            .expect("image"),
        );
        let frame1 = CapturedFrame {
            image: full_image.clone(),
            sequence: 1,
        };
        let mut crop_calls = 0_usize;
        let first = resolve_cached_frame(&cache, &frame1, None, || {
            crop_calls += 1;
            Ok(PixelFitRect {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            })
        })
        .expect("first full frame");
        assert!(Arc::ptr_eq(&first, &full_image));
        assert_eq!(crop_calls, 1);

        let repeated = resolve_cached_frame(&cache, &frame1, None, || {
            crop_calls += 1;
            Ok(PixelFitRect {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            })
        })
        .expect("repeated full frame");
        assert!(Arc::ptr_eq(&repeated, &first));
        assert_eq!(crop_calls, 1);

        let frame2 = CapturedFrame {
            image: full_image,
            sequence: 2,
        };
        let sub = resolve_cached_frame(&cache, &frame2, None, || {
            crop_calls += 1;
            Ok(PixelFitRect {
                x: 1,
                y: 0,
                width: 1,
                height: 2,
            })
        })
        .expect("sub-rect frame");
        assert_eq!(sub.dimensions(), (1, 2));
        assert_eq!(sub.as_raw(), &vec![4, 5, 6, 255, 10, 11, 12, 255]);
        assert_eq!(crop_calls, 2);

        let sub_repeated = resolve_cached_frame(&cache, &frame2, None, || {
            crop_calls += 1;
            unreachable!("cache hit must not recompute crop")
        })
        .expect("repeated sub-rect frame");
        assert!(Arc::ptr_eq(&sub_repeated, &sub));
        assert_eq!(crop_calls, 2);
    }

    #[test]
    fn recording_cursor_mode_maps_capture_cursor_to_embedded_or_metadata() {
        assert_eq!(recording_cursor_mode(true), CaptureCursor::Embedded);
        assert_eq!(recording_cursor_mode(false), CaptureCursor::Metadata);
    }

    #[test]
    fn recording_region_clears_monitor_rect_in_window_mode() {
        let rect = CaptureRect {
            x: 100,
            y: 50,
            width: 800,
            height: 600,
        };
        assert_eq!(recording_region(rect, true), None);
        assert_eq!(recording_region(rect, false), Some(rect));
        assert_eq!(
            recording_region(
                CaptureRect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 600,
                },
                false,
            ),
            None
        );
    }

    #[test]
    fn window_mode_letterboxes_resized_frames_to_initial_dimensions() {
        let matching = Arc::new(RgbaImage::from_pixel(4, 4, Rgba([10, 20, 30, 255])));
        let same = fit_window_frame_shared(matching.clone(), (4, 4));
        assert!(Arc::ptr_eq(&matching, &same));

        let wider = Arc::new(RgbaImage::from_pixel(8, 4, Rgba([200, 100, 50, 255])));
        let fitted = fit_window_frame_shared(wider, (4, 4));
        assert_eq!(fitted.dimensions(), (4, 4));
        assert_eq!(fitted.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert_eq!(fitted.get_pixel(2, 2).0, [200, 100, 50, 255]);
        assert_eq!(fitted.get_pixel(0, 3).0, [0, 0, 0, 255]);
    }

    #[test]
    fn wayland_cursor_projects_into_letterboxed_window_canvas() {
        let crop = PixelFitRect {
            x: 0,
            y: 0,
            width: 800,
            height: 400,
        };
        let canvas = (800, 800);
        let top_left = project_wayland_cursor(
            0,
            0,
            CursorMapping {
                crop,
                canvas_size: canvas,
                window_mode: true,
            },
        )
        .unwrap();
        let center = project_wayland_cursor(
            400,
            200,
            CursorMapping {
                crop,
                canvas_size: canvas,
                window_mode: true,
            },
        )
        .unwrap();
        let non_window = project_wayland_cursor(
            0,
            0,
            CursorMapping {
                crop,
                canvas_size: canvas,
                window_mode: false,
            },
        )
        .unwrap();
        assert!((top_left.0 - 0.0).abs() < 1e-6);
        assert!((top_left.1 - 0.25).abs() < 1e-6);
        assert!((center.0 - 0.5).abs() < 1e-6);
        assert!((center.1 - 0.5).abs() < 1e-6);
        assert!((non_window.1 - 0.0).abs() < 1e-6);
    }
}
