use std::fmt;

use poratake_daemon_common::geometry::{CaptureRect, DisplayOrigin, PixelFitRect};

const CONTAINMENT_TOLERANCE: f64 = 1e-6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceExtent {
    pub pixel_size: (u32, u32),
    pub logical_size: Option<(u32, u32)>,
}

impl SourceExtent {
    pub fn full(self) -> PixelFitRect {
        PixelFitRect {
            x: 0,
            y: 0,
            width: self.pixel_size.0,
            height: self.pixel_size.1,
        }
    }

    fn logical(self, request_scale: f64) -> (f64, f64) {
        match self.logical_size {
            Some(size) if size != self.pixel_size => (f64::from(size.0), f64::from(size.1)),
            _ => (
                f64::from(self.pixel_size.0) / request_scale,
                f64::from(self.pixel_size.1) / request_scale,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceRegion {
    pub rect: CaptureRect,
    pub origin: DisplayOrigin,
    pub scale: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CropError {
    EmptyRegion,
    EmptySource,
    OutsideSource,
}

impl fmt::Display for CropError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::EmptyRegion => "capture area must have positive dimensions",
            Self::EmptySource => "the shared source has no pixels",
            Self::OutsideSource => {
                "capture area does not fit the portal source; select the same display in the system prompt"
            }
        })
    }
}

impl std::error::Error for CropError {}

#[cfg(test)]
pub fn source_crop(region: SourceRegion, source: SourceExtent) -> Result<PixelFitRect, CropError> {
    source_crop_with_tolerance(region, source, 0.0)
}

pub fn source_crop_with_tolerance(
    region: SourceRegion,
    source: SourceExtent,
    far_edge_tolerance: f64,
) -> Result<PixelFitRect, CropError> {
    if !region.rect.has_positive_size() || !region.scale.is_finite() || region.scale <= 0.0 {
        return Err(CropError::EmptyRegion);
    }
    if source.pixel_size.0 == 0 || source.pixel_size.1 == 0 {
        return Err(CropError::EmptySource);
    }
    let (logical_width, logical_height) = source.logical(region.scale);
    let (x, width) = pixel_span(
        Span {
            start: region.rect.x,
            length: region.rect.width,
            origin: region.origin.x,
        },
        region.scale,
        logical_width,
        source.pixel_size.0,
        far_edge_tolerance,
    )?;
    let (y, height) = pixel_span(
        Span {
            start: region.rect.y,
            length: region.rect.height,
            origin: region.origin.y,
        },
        region.scale,
        logical_height,
        source.pixel_size.1,
        far_edge_tolerance,
    )?;
    Ok(PixelFitRect {
        x,
        y,
        width,
        height,
    })
}

struct Span {
    start: i32,
    length: i32,
    origin: i32,
}

fn pixel_span(
    span: Span,
    request_scale: f64,
    logical_extent: f64,
    pixels: u32,
    far_edge_tolerance: f64,
) -> Result<(u32, u32), CropError> {
    let first = f64::from(span.start) / request_scale - f64::from(span.origin);
    let last = f64::from(span.start + span.length) / request_scale - f64::from(span.origin);
    if first < -CONTAINMENT_TOLERANCE
        || first >= logical_extent
        || last > logical_extent + far_edge_tolerance + CONTAINMENT_TOLERANCE
    {
        return Err(CropError::OutsideSource);
    }
    let pixel_count = f64::from(pixels);
    let pixels_per_unit = pixel_count / logical_extent;
    let begin = (first * pixels_per_unit).round().clamp(0.0, pixel_count) as u32;
    let end = (last * pixels_per_unit).round().clamp(0.0, pixel_count) as u32;
    let size = end.saturating_sub(begin).max(1);
    Ok((begin.min(pixels - size), size))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(x: i32, y: i32, width: i32, height: i32, origin: (i32, i32)) -> SourceRegion {
        SourceRegion {
            rect: CaptureRect {
                x,
                y,
                width,
                height,
            },
            origin: DisplayOrigin {
                x: origin.0,
                y: origin.1,
            },
            scale: 1.0,
        }
    }

    fn crop(x: u32, y: u32, width: u32, height: u32) -> PixelFitRect {
        PixelFitRect {
            x,
            y,
            width,
            height,
        }
    }

    fn extent(pixels: (u32, u32), logical: Option<(u32, u32)>) -> SourceExtent {
        SourceExtent {
            pixel_size: pixels,
            logical_size: logical,
        }
    }

    #[test]
    fn maps_an_unscaled_region_one_to_one() {
        assert_eq!(
            source_crop(
                region(100, 50, 200, 80, (0, 0)),
                extent((1920, 1080), Some((1920, 1080)))
            ),
            Ok(crop(100, 50, 200, 80))
        );
    }

    #[test]
    fn scales_logical_coordinates_to_hidpi_pixels() {
        assert_eq!(
            source_crop(
                region(100, 50, 200, 80, (0, 0)),
                extent((3840, 2160), Some((1920, 1080)))
            ),
            Ok(crop(200, 100, 400, 160))
        );
    }

    #[test]
    fn rounds_fractional_scales_to_the_nearest_pixel_edges() {
        assert_eq!(
            source_crop(
                region(1, 1, 3, 3, (0, 0)),
                extent((1920, 1080), Some((1280, 720)))
            ),
            Ok(crop(2, 2, 4, 4))
        );
    }

    #[test]
    fn keeps_a_region_touching_the_far_edge_inside_the_frame() {
        assert_eq!(
            source_crop(
                region(1279, 719, 1, 1, (0, 0)),
                extent((1920, 1080), Some((1280, 720)))
            ),
            Ok(crop(1919, 1079, 1, 1))
        );
        assert_eq!(
            source_crop(
                region(0, 0, 1280, 720, (0, 0)),
                extent((1920, 1080), Some((1280, 720)))
            ),
            Ok(crop(0, 0, 1920, 1080))
        );
    }

    #[test]
    fn subtracts_a_non_zero_monitor_position() {
        assert_eq!(
            source_crop(
                region(-2550, 190, 100, 50, (-2560, 180)),
                extent((5120, 2880), Some((2560, 1440)))
            ),
            Ok(crop(20, 20, 200, 100))
        );
    }

    #[test]
    fn subtracts_a_logical_monitor_position_from_physical_coordinates() {
        let mut physical = region(-5100, 380, 200, 100, (-2560, 180));
        physical.scale = 2.0;
        assert_eq!(
            source_crop(physical, extent((5120, 2880), Some((2560, 1440)))),
            Ok(crop(20, 20, 200, 100))
        );
    }

    #[test]
    fn divides_by_the_request_scale_when_the_portal_omits_the_logical_size() {
        let mut physical = region(200, 100, 400, 200, (0, 0));
        physical.scale = 2.0;
        assert_eq!(
            source_crop(physical, extent((3840, 2160), None)),
            Ok(crop(200, 100, 400, 200))
        );
        assert_eq!(
            source_crop(region(10, 10, 5, 5, (0, 0)), extent((640, 480), None)),
            Ok(crop(10, 10, 5, 5))
        );
    }

    #[test]
    fn divides_a_portal_size_equal_to_the_frame_by_the_request_scale() {
        let source = extent((1920, 1200), Some((1920, 1200)));
        let mut screen = region(0, 0, 1920, 1200, (0, 0));
        screen.scale = 2.0;
        assert_eq!(source_crop(screen, source), Ok(crop(0, 0, 1920, 1200)));
        let mut area = region(240, 160, 600, 440, (0, 0));
        area.scale = 2.0;
        assert_eq!(source_crop(area, source), Ok(crop(240, 160, 600, 440)));
    }

    #[test]
    fn keeps_the_monitor_origin_when_the_portal_reports_pixels() {
        let mut area = region(2160, 160, 600, 440, (960, 0));
        area.scale = 2.0;
        assert_eq!(
            source_crop(area, extent((1920, 1200), Some((1920, 1200)))),
            Ok(crop(240, 160, 600, 440))
        );
    }

    #[test]
    fn rejects_a_region_outside_a_monitor_the_portal_reports_in_pixels() {
        let mut beyond = region(0, 0, 3840, 2400, (0, 0));
        beyond.scale = 2.0;
        assert_eq!(
            source_crop(beyond, extent((1920, 1200), Some((1920, 1200)))),
            Err(CropError::OutsideSource)
        );
    }

    #[test]
    fn rejects_a_region_partially_outside_the_shared_source() {
        let source = extent((1920, 1080), Some((1920, 1080)));
        for outside in [
            region(1900, 0, 40, 40, (0, 0)),
            region(-5, 0, 40, 40, (0, 0)),
            region(0, 1060, 40, 40, (0, 0)),
            region(1910, 0, 40, 40, (1920, 0)),
        ] {
            let error = source_crop(outside, source).expect_err("outside the source");
            assert_eq!(error, CropError::OutsideSource);
            assert!(error.to_string().contains("select the same display"));
        }
    }

    #[test]
    fn rejects_empty_regions_and_sources() {
        assert_eq!(
            source_crop(region(0, 0, 0, 10, (0, 0)), extent((10, 10), None)),
            Err(CropError::EmptyRegion)
        );
        let mut unscaled = region(0, 0, 5, 5, (0, 0));
        unscaled.scale = 0.0;
        assert_eq!(
            source_crop(unscaled, extent((10, 10), None)),
            Err(CropError::EmptyRegion)
        );
        assert_eq!(
            source_crop(region(0, 0, 5, 5, (0, 0)), extent((0, 10), None)),
            Err(CropError::EmptySource)
        );
    }

    #[test]
    fn full_extent_covers_every_pixel() {
        assert_eq!(
            extent((1366, 768), Some((1366, 768))).full(),
            crop(0, 0, 1366, 768)
        );
    }
}
