use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::editor::annotations::Annotation;
use crate::render::annotations::ScreenshotPaint;

#[cfg(test)]
use super::bounds::{bounds_overlap, clipped_patch_bounds, patch_bounds, raster_bounds};
#[cfg(test)]
use super::cache::FrameKeys;
#[cfg(test)]
use super::Surface;

pub(super) fn hash_of(paint: &ScreenshotPaint<'_>) -> u64 {
    let mut hasher = DefaultHasher::new();
    match paint {
        ScreenshotPaint::Annotation(annotation) => {
            hasher.write_u8(0);
            hash_annotation(annotation, &mut hasher);
        }
        ScreenshotPaint::BlackoutOverlay(annotation) => {
            hasher.write_u8(1);
            hash_annotation(annotation, &mut hasher);
        }
    }
    hasher.finish()
}

pub(super) fn hash_annotation(annotation: &Annotation, hasher: &mut DefaultHasher) {
    match annotation {
        Annotation::Pen {
            id,
            points,
            stroke,
            stroke_width,
        } => {
            hasher.write_u8(1);
            id.hash(hasher);
            hasher.write_usize(points.len());
            for value in points {
                hasher.write_u64(value.to_bits());
            }
            stroke.hash(hasher);
            hasher.write_u64(stroke_width.to_bits());
        }
        Annotation::Highlight {
            id,
            points,
            fill,
            opacity,
            stroke_width,
        } => {
            hasher.write_u8(2);
            id.hash(hasher);
            hasher.write_usize(points.len());
            for value in points {
                hasher.write_u64(value.to_bits());
            }
            fill.hash(hasher);
            hasher.write_u64(opacity.to_bits());
            hasher.write_u64(stroke_width.to_bits());
        }
        Annotation::Rectangle {
            id,
            x,
            y,
            width,
            height,
            stroke,
            stroke_width,
            fill,
        } => {
            hasher.write_u8(3);
            id.hash(hasher);
            hasher.write_u64(x.to_bits());
            hasher.write_u64(y.to_bits());
            hasher.write_u64(width.to_bits());
            hasher.write_u64(height.to_bits());
            stroke.hash(hasher);
            hasher.write_u64(stroke_width.to_bits());
            fill.hash(hasher);
        }
        Annotation::Circle {
            id,
            x,
            y,
            radius,
            stroke,
            stroke_width,
            fill,
        } => {
            hasher.write_u8(4);
            id.hash(hasher);
            hasher.write_u64(x.to_bits());
            hasher.write_u64(y.to_bits());
            hasher.write_u64(radius.to_bits());
            stroke.hash(hasher);
            hasher.write_u64(stroke_width.to_bits());
            fill.hash(hasher);
        }
        Annotation::Line {
            id,
            points,
            stroke,
            stroke_width,
        } => {
            hasher.write_u8(5);
            id.hash(hasher);
            for value in points {
                hasher.write_u64(value.to_bits());
            }
            stroke.hash(hasher);
            hasher.write_u64(stroke_width.to_bits());
        }
        Annotation::Arrow {
            id,
            points,
            stroke,
            stroke_width,
            arrow_style,
            bend_offset,
        } => {
            hasher.write_u8(6);
            id.hash(hasher);
            for value in points {
                hasher.write_u64(value.to_bits());
            }
            stroke.hash(hasher);
            hasher.write_u64(stroke_width.to_bits());
            arrow_style.hash(hasher);
            match bend_offset {
                Some(offset) => {
                    hasher.write_u8(1);
                    hasher.write_u64(offset.x.to_bits());
                    hasher.write_u64(offset.y.to_bits());
                }
                None => hasher.write_u8(0),
            }
        }
        Annotation::Text {
            id,
            x,
            y,
            text,
            font_size,
            fill,
            font_family,
            background_color,
            background_opacity,
            background_padding,
            background_radius,
            rotation,
        } => {
            hasher.write_u8(7);
            id.hash(hasher);
            hasher.write_u64(x.to_bits());
            hasher.write_u64(y.to_bits());
            text.hash(hasher);
            hasher.write_u64(font_size.to_bits());
            fill.hash(hasher);
            font_family.hash(hasher);
            background_color.hash(hasher);
            background_opacity.map(f64::to_bits).hash(hasher);
            match background_padding {
                Some(offset) => {
                    hasher.write_u8(1);
                    hasher.write_u64(offset.x.to_bits());
                    hasher.write_u64(offset.y.to_bits());
                }
                None => hasher.write_u8(0),
            }
            background_radius.map(f64::to_bits).hash(hasher);
            rotation.map(f64::to_bits).hash(hasher);
        }
        Annotation::Number {
            id,
            x,
            y,
            value,
            display_value,
            fill,
            size,
        } => {
            hasher.write_u8(8);
            id.hash(hasher);
            hasher.write_u64(x.to_bits());
            hasher.write_u64(y.to_bits());
            hasher.write_u64(value.to_bits());
            display_value.hash(hasher);
            fill.hash(hasher);
            size.hash(hasher);
        }
        Annotation::Redact {
            id,
            x,
            y,
            width,
            height,
            style,
            intensity,
        } => {
            hasher.write_u8(9);
            id.hash(hasher);
            hasher.write_u64(x.to_bits());
            hasher.write_u64(y.to_bits());
            hasher.write_u64(width.to_bits());
            hasher.write_u64(height.to_bits());
            style.hash(hasher);
            hasher.write_u64(intensity.to_bits());
        }
    }
}

#[cfg(test)]
fn dependency_hash(
    keys: &FrameKeys,
    paint: ScreenshotPaint<'_>,
    beneath: &[ScreenshotPaint<'_>],
    surface: &Surface,
    scale: f64,
    padding: f64,
) -> Option<u64> {
    if surface.pixels.is_none() || beneath.is_empty() {
        return Some(0);
    }
    let sample = patch_bounds(paint, beneath, surface, scale, padding)
        .and_then(|bounds| clipped_patch_bounds(surface, bounds))
        .map(|bounds| bounds.sample);
    let mut running = 0u64;
    for (earlier_index, earlier) in beneath.iter().enumerate() {
        if let Some(sample) = sample {
            if let Some(other) = raster_bounds(earlier.annotation(), surface, scale) {
                if !bounds_overlap(other, sample) {
                    continue;
                }
            }
        }
        running = running.rotate_left(7) ^ *keys.hashes.get(earlier_index)?;
    }
    Some(running)
}

#[cfg(test)]
pub(super) fn fingerprint(
    keys: &FrameKeys,
    index: usize,
    paint: ScreenshotPaint<'_>,
    beneath: &[ScreenshotPaint<'_>],
    surface: &Surface,
    scale: f64,
    padding: f64,
) -> Option<u64> {
    let mut hasher = DefaultHasher::new();
    hasher.write_u64(*keys.hashes.get(index)?);
    hasher.write_u64(dependency_hash(
        keys, paint, beneath, surface, scale, padding,
    )?);
    hasher.write_u64(scale.to_bits());
    hasher.write_u32(surface.width);
    hasher.write_u32(surface.height);
    hasher.write_u64(surface.offset_x.to_bits());
    hasher.write_u64(surface.offset_y.to_bits());
    hasher.write_u8(u8::from(surface.source_is_composed));
    hasher.write_u8(u8::from(surface.align_to_composition_grid));
    hasher.write_u64(surface.native_scale.to_bits());
    if let Some(clip) = surface.rounded_clip {
        hasher.write_u8(1);
        hasher.write_u32(clip.width);
        hasher.write_u32(clip.height);
        hasher.write_i64(clip.offset_x);
        hasher.write_i64(clip.offset_y);
        for edge in clip.edges {
            edge.image.id.hash(&mut hasher);
        }
    } else {
        hasher.write_u8(0);
    }
    hasher.write_u8(u8::from(surface.pixels.is_some()));
    surface.matte.hash(&mut hasher);
    surface.composite_backdrop.hash(&mut hasher);
    surface.image_id.hash(&mut hasher);
    if let Some((image, x, y)) = surface.matte_image {
        image.id.hash(&mut hasher);
        hasher.write_u64(x.to_bits());
        hasher.write_u64(y.to_bits());
    }
    Some(hasher.finish())
}
