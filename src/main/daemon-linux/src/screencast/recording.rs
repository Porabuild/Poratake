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
    cursor_timeline: Option<Arc<CursorTimeline>>,
    cached_frame: Mutex<Option<(u64, Arc<RgbaImage>)>>,
}

fn recording_cursor_mode(capture_cursor: bool) -> CaptureCursor {
    if capture_cursor {
        CaptureCursor::Embedded
    } else {
        CaptureCursor::Metadata
    }
}

impl RecordingSource {
    pub fn open(
        region: CaptureRect,
        frame_rate: u32,
        capture_cursor: bool,
        track_cursor: bool,
    ) -> Result<Self> {
        let region = region.has_positive_size().then_some(region);
        let crop_slot: Arc<Mutex<Option<PixelFitRect>>> = Arc::new(Mutex::new(None));
        let (cursor_timeline, cursor_sink) = if track_cursor {
            let timeline = Arc::new(CursorTimeline::new(CaptureRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            }));
            let sink_crop = crop_slot.clone();
            let sink_timeline = timeline.clone();
            let sink: super::stream::CursorSink = Arc::new(move |cursor_x: i32, cursor_y: i32| {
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
            (Some(timeline), Some(sink))
        } else {
            (None, None)
        };

        let screencast = ScreencastCapture::open_with_cursor(
            SourceRequest {
                kind: SourceKind::Monitor,
                cursor: recording_cursor_mode(capture_cursor),
                frame_rate,
                target: region,
            },
            cursor_sink,
        )?;
        let first = screencast.latest_frame(Instant::now() + FRAME_TIMEOUT)?;
        let crop = frame_crop(&screencast, region, &first)?;
        *crop_slot.lock().unwrap() = Some(crop);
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
            crop_slot,
            cursor_timeline,
            cached_frame: Mutex::new(Some((first.sequence, cropped))),
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn cursor_timeline(&self) -> Option<Arc<CursorTimeline>> {
        self.cursor_timeline.clone()
    }

    pub fn next_frame(&self) -> Result<Arc<RgbaImage>> {
        let frame = self
            .screencast
            .latest_frame(Instant::now() + FRAME_TIMEOUT)?;
        resolve_cached_frame(&self.cached_frame, &frame, || {
            let crop = frame_crop(&self.screencast, self.region, &frame)?;
            *self.crop_slot.lock().unwrap() = Some(crop);
            Ok(crop)
        })
    }
}

fn resolve_cached_frame(
    cache: &Mutex<Option<(u64, Arc<RgbaImage>)>>,
    frame: &CapturedFrame,
    compute_crop: impl FnOnce() -> Result<PixelFitRect>,
) -> Result<Arc<RgbaImage>> {
    if let Some((sequence, cached)) = cache.lock().unwrap().as_ref()
        && *sequence == frame.sequence
    {
        return Ok(cached.clone());
    }
    let crop = compute_crop()?;
    let cropped = frame.crop_shared(crop);
    *cache.lock().unwrap() = Some((frame.sequence, cropped.clone()));
    Ok(cropped)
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
        let first = resolve_cached_frame(&cache, &frame1, || {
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

        let repeated = resolve_cached_frame(&cache, &frame1, || {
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
        let sub = resolve_cached_frame(&cache, &frame2, || {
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

        let sub_repeated = resolve_cached_frame(&cache, &frame2, || {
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
}
