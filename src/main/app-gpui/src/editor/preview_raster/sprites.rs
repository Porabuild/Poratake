use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::editor::annotations::Annotation;
use crate::render::annotations as renderer;
#[cfg(test)]
use crate::render::annotations::ScreenshotPaint;
use crate::render::canvas::Canvas;

#[cfg(test)]
use super::bounds::patch;
use super::bounds::{fit_scale, padded, raster_bounds};
use super::cache::{render_image, SpriteEntry, FRAME, SPRITE_CACHE};
#[cfg(test)]
use super::cache::{Entry, FrameKeys, DRAG_CACHE};
#[cfg(test)]
use super::hash::fingerprint;
#[cfg(test)]
use super::MAX_INTERACTIVE_BLUR_PIXELS;
use super::{PatchImage, Surface, MAX_PATCH_DIMENSION};

pub(super) fn empty_surface() -> Surface<'static> {
    Surface {
        image_id: None,
        width: 0,
        height: 0,
        offset_x: 0.0,
        offset_y: 0.0,
        source_is_composed: false,
        align_to_composition_grid: false,
        native_scale: 1.0,
        rounded_clip: None,
        pixels: None,
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    }
}

fn quantize_coord(value: f64) -> i64 {
    (value * 1024.0).round() as i64
}

fn hash_sprite_geometry(annotation: &Annotation, hasher: &mut DefaultHasher) -> bool {
    let (ax, ay) = annotation.anchor();
    match annotation {
        Annotation::Pen {
            points,
            stroke,
            stroke_width,
            ..
        } => {
            hasher.write_u8(1);
            stroke.hash(hasher);
            hasher.write_u64(stroke_width.to_bits());
            hasher.write_usize(points.len());
            for pair in points.as_chunks::<2>().0 {
                hasher.write_i64(quantize_coord(pair[0] - ax));
                hasher.write_i64(quantize_coord(pair[1] - ay));
            }
            true
        }
        Annotation::Highlight {
            points,
            fill,
            opacity,
            stroke_width,
            ..
        } => {
            hasher.write_u8(2);
            fill.hash(hasher);
            hasher.write_u64(opacity.to_bits());
            hasher.write_u64(stroke_width.to_bits());
            hasher.write_usize(points.len());
            for pair in points.as_chunks::<2>().0 {
                hasher.write_i64(quantize_coord(pair[0] - ax));
                hasher.write_i64(quantize_coord(pair[1] - ay));
            }
            true
        }
        Annotation::Rectangle {
            width,
            height,
            stroke,
            stroke_width,
            fill,
            ..
        } => {
            hasher.write_u8(3);
            hasher.write_i64(quantize_coord(*width));
            hasher.write_i64(quantize_coord(*height));
            stroke.hash(hasher);
            hasher.write_u64(stroke_width.to_bits());
            fill.hash(hasher);
            true
        }
        Annotation::Circle {
            radius,
            stroke,
            stroke_width,
            fill,
            ..
        } => {
            hasher.write_u8(4);
            hasher.write_i64(quantize_coord(*radius));
            stroke.hash(hasher);
            hasher.write_u64(stroke_width.to_bits());
            fill.hash(hasher);
            true
        }
        Annotation::Line {
            points,
            stroke,
            stroke_width,
            ..
        } => {
            hasher.write_u8(5);
            hasher.write_i64(quantize_coord(points[2] - points[0]));
            hasher.write_i64(quantize_coord(points[3] - points[1]));
            stroke.hash(hasher);
            hasher.write_u64(stroke_width.to_bits());
            true
        }
        Annotation::Arrow {
            points,
            stroke,
            stroke_width,
            arrow_style,
            bend_offset,
            ..
        } => {
            hasher.write_u8(6);
            hasher.write_i64(quantize_coord(points[2] - points[0]));
            hasher.write_i64(quantize_coord(points[3] - points[1]));
            stroke.hash(hasher);
            hasher.write_u64(stroke_width.to_bits());
            arrow_style.hash(hasher);
            match bend_offset {
                Some(offset) => {
                    hasher.write_u8(1);
                    hasher.write_i64(quantize_coord(offset.x));
                    hasher.write_i64(quantize_coord(offset.y));
                }
                None => hasher.write_u8(0),
            }
            true
        }
        Annotation::Text {
            text,
            font_size,
            fill,
            font_family,
            background_color,
            background_opacity,
            background_padding,
            background_radius,
            rotation,
            ..
        } => {
            hasher.write_u8(7);
            text.hash(hasher);
            hasher.write_u64(font_size.to_bits());
            fill.hash(hasher);
            font_family.hash(hasher);
            background_color.hash(hasher);
            background_opacity.map(f64::to_bits).hash(hasher);
            match background_padding {
                Some(offset) => {
                    hasher.write_u8(1);
                    hasher.write_i64(quantize_coord(offset.x));
                    hasher.write_i64(quantize_coord(offset.y));
                }
                None => hasher.write_u8(0),
            }
            background_radius.map(f64::to_bits).hash(hasher);
            rotation.map(quantize_coord).hash(hasher);
            true
        }
        Annotation::Number {
            display_value,
            fill,
            size,
            ..
        } => {
            hasher.write_u8(8);
            display_value.hash(hasher);
            fill.hash(hasher);
            size.hash(hasher);
            true
        }
        Annotation::Redact { .. } => false,
    }
}

pub(super) fn draw_sprite_annotation(canvas: &mut Canvas, annotation: &Annotation) {
    if let Annotation::Highlight {
        points,
        fill,
        opacity,
        stroke_width,
        ..
    } = annotation
    {
        let outline = renderer::highlighter_outline(points, *stroke_width);
        let Some((first, rest)) = outline.split_first() else {
            return;
        };
        let mut builder = tiny_skia::PathBuilder::new();
        builder.move_to(first.0 as f32, first.1 as f32);
        for point in rest {
            builder.line_to(point.0 as f32, point.1 as f32);
        }
        builder.close();
        let Some(path) = builder.finish() else {
            return;
        };
        canvas.save();
        let previous_alpha = canvas.global_alpha();
        canvas.set_global_alpha(previous_alpha * *opacity as f32);
        canvas.fill_path(
            &path,
            crate::render::color::parse_or(fill, tiny_skia::Color::BLACK),
            tiny_skia::FillRule::Winding,
        );
        canvas.restore();
        return;
    }
    renderer::draw(canvas, annotation);
}

pub fn sprite_image(annotation: &Annotation, scale: f64) -> Option<PatchImage> {
    if scale <= 0.0 || matches!(annotation, Annotation::Redact { .. }) {
        return None;
    }
    let mut hasher = DefaultHasher::new();
    hasher.write_u8(0);
    if !hash_sprite_geometry(annotation, &mut hasher) {
        return None;
    }
    hasher.write_u64(scale.to_bits());
    let key = hasher.finish();
    let (ax, ay) = annotation.anchor();
    let frame = FRAME.with(|frame| frame.get());
    let cached = SPRITE_CACHE.with(|cache| {
        cache.borrow_mut().get_mut(&key).map(|entry| {
            entry.frame = frame;
            PatchImage {
                image: entry.image.clone(),
                x: ax + entry.local_x,
                y: ay + entry.local_y,
                width: entry.width,
                height: entry.height,
            }
        })
    });
    if let Some(cached) = cached {
        return Some(cached);
    }

    let mut local = annotation.clone();
    local.translate(-ax, -ay);
    let surface = empty_surface();
    let bounds = raster_bounds(&local, &surface, scale)?;
    let raw_width = (bounds.2 - bounds.0).max(1.0);
    let raw_height = (bounds.3 - bounds.1).max(1.0);
    let sprite_scale = fit_scale(raw_width, raw_height, scale)
        .min((MAX_PATCH_DIMENSION - 1.0) / raw_width)
        .min((MAX_PATCH_DIMENSION - 1.0) / raw_height);
    if sprite_scale <= 0.0 {
        return None;
    }
    let device_x = (bounds.0 * sprite_scale).floor();
    let device_y = (bounds.1 * sprite_scale).floor();
    let width = ((bounds.2 * sprite_scale).ceil() - device_x).max(1.0) as u32;
    let height = ((bounds.3 * sprite_scale).ceil() - device_y).max(1.0) as u32;
    let mut canvas = Canvas::new(width, height)?;
    canvas.translate(-device_x as f32, -device_y as f32);
    canvas.scale(sprite_scale as f32, sprite_scale as f32);
    draw_sprite_annotation(&mut canvas, &local);
    let image = render_image(canvas.pixmap());
    let local_x = device_x / sprite_scale;
    let local_y = device_y / sprite_scale;
    let patch_width = f64::from(width) / sprite_scale;
    let patch_height = f64::from(height) / sprite_scale;
    SPRITE_CACHE.with(|cache| {
        cache.borrow_mut().insert(
            key,
            SpriteEntry {
                image: image.clone(),
                local_x,
                local_y,
                width: patch_width,
                height: patch_height,
                frame,
            },
        );
    });
    Some(PatchImage {
        image,
        x: ax + local_x,
        y: ay + local_y,
        width: patch_width,
        height: patch_height,
    })
}

pub fn halo_sprite_image(
    annotation: &Annotation,
    scale: f64,
    halo_stroke_width: f32,
    rgba: [u8; 4],
) -> Option<PatchImage> {
    if scale <= 0.0
        || !matches!(
            annotation,
            Annotation::Pen { .. } | Annotation::Highlight { .. }
        )
    {
        return None;
    }
    let mut hasher = DefaultHasher::new();
    hasher.write_u8(1);
    if !hash_sprite_geometry(annotation, &mut hasher) {
        return None;
    }
    hasher.write_u64(scale.to_bits());
    hasher.write_u32(halo_stroke_width.to_bits());
    hasher.write(&rgba);
    let key = hasher.finish();
    let (ax, ay) = annotation.anchor();
    let frame = FRAME.with(|frame| frame.get());
    let cached = SPRITE_CACHE.with(|cache| {
        cache.borrow_mut().get_mut(&key).map(|entry| {
            entry.frame = frame;
            PatchImage {
                image: entry.image.clone(),
                x: ax + entry.local_x,
                y: ay + entry.local_y,
                width: entry.width,
                height: entry.height,
            }
        })
    });
    if let Some(cached) = cached {
        return Some(cached);
    }

    let mut local = annotation.clone();
    local.translate(-ax, -ay);
    let surface = empty_surface();
    let bounds = padded(
        raster_bounds(&local, &surface, scale)?,
        f64::from(halo_stroke_width) + 2.0,
    );
    let raw_width = (bounds.2 - bounds.0).max(1.0);
    let raw_height = (bounds.3 - bounds.1).max(1.0);
    let sprite_scale = fit_scale(raw_width, raw_height, scale)
        .min((MAX_PATCH_DIMENSION - 1.0) / raw_width)
        .min((MAX_PATCH_DIMENSION - 1.0) / raw_height);
    if sprite_scale <= 0.0 {
        return None;
    }
    let device_x = (bounds.0 * sprite_scale).floor();
    let device_y = (bounds.1 * sprite_scale).floor();
    let width = ((bounds.2 * sprite_scale).ceil() - device_x).max(1.0) as u32;
    let height = ((bounds.3 * sprite_scale).ceil() - device_y).max(1.0) as u32;
    let mut canvas = Canvas::new(width, height)?;
    canvas.translate(-device_x as f32, -device_y as f32);
    canvas.scale(sprite_scale as f32, sprite_scale as f32);
    let color = tiny_skia::Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
    let stroke = tiny_skia::Stroke {
        width: halo_stroke_width,
        line_cap: tiny_skia::LineCap::Round,
        line_join: tiny_skia::LineJoin::Round,
        ..tiny_skia::Stroke::default()
    };
    let path = match &local {
        Annotation::Pen {
            points,
            stroke_width,
            ..
        } => {
            let outline = renderer::pen_outline(points, *stroke_width);
            let first = outline.first()?;
            let mut builder = tiny_skia::PathBuilder::new();
            builder.move_to(first.0 as f32, first.1 as f32);
            for (control, end) in renderer::freehand_segments(&outline) {
                builder.quad_to(
                    control.0 as f32,
                    control.1 as f32,
                    end.0 as f32,
                    end.1 as f32,
                );
            }
            builder.close();
            builder.finish()?
        }
        Annotation::Highlight {
            points,
            stroke_width,
            ..
        } => {
            let outline = renderer::highlighter_outline(points, *stroke_width);
            let (first, rest) = outline.split_first()?;
            let mut builder = tiny_skia::PathBuilder::new();
            builder.move_to(first.0 as f32, first.1 as f32);
            for point in rest {
                builder.line_to(point.0 as f32, point.1 as f32);
            }
            builder.close();
            builder.finish()?
        }
        _ => return None,
    };
    canvas.stroke_path(&path, color, &stroke);
    let image = render_image(canvas.pixmap());
    let local_x = device_x / sprite_scale;
    let local_y = device_y / sprite_scale;
    let patch_width = f64::from(width) / sprite_scale;
    let patch_height = f64::from(height) / sprite_scale;
    SPRITE_CACHE.with(|cache| {
        cache.borrow_mut().insert(
            key,
            SpriteEntry {
                image: image.clone(),
                local_x,
                local_y,
                width: patch_width,
                height: patch_height,
                frame,
            },
        );
    });
    Some(PatchImage {
        image,
        x: ax + local_x,
        y: ay + local_y,
        width: patch_width,
        height: patch_height,
    })
}

#[cfg(test)]
pub fn interactive_redact_image(
    keys: &FrameKeys,
    index: usize,
    paint: ScreenshotPaint<'_>,
    beneath: &[ScreenshotPaint<'_>],
    surface: &Surface,
    scale: f64,
) -> Option<PatchImage> {
    let fast_surface = Surface {
        rounded_clip: None,
        ..*surface
    };
    let render_scale = match paint.annotation() {
        Annotation::Redact { style, .. } if style == "blur" => {
            let base = scale.clamp(0.25, 1.0);
            if let Some(bounds) = raster_bounds(paint.annotation(), &fast_surface, base) {
                let width = (bounds.2 - bounds.0).max(1.0);
                let height = (bounds.3 - bounds.1).max(1.0);
                let pixels = width * base * height * base;
                if pixels > MAX_INTERACTIVE_BLUR_PIXELS {
                    (base * (MAX_INTERACTIVE_BLUR_PIXELS / pixels).sqrt()).max(0.25)
                } else {
                    base
                }
            } else {
                base
            }
        }
        _ => 1.0,
    };
    let key = fingerprint(keys, index, paint, beneath, &fast_surface, render_scale, 0.)?;
    let frame = FRAME.with(|frame| frame.get());
    let cached = DRAG_CACHE.with(|cache| {
        cache.borrow_mut().get_mut(&key).map(|entry| {
            entry.frame = frame;
            entry.patch.clone()
        })
    });
    if let Some(cached) = cached {
        return Some(cached);
    }

    let patch = patch(paint, beneath, &fast_surface, render_scale)?;
    let value = PatchImage {
        image: render_image(&patch.pixmap),
        x: patch.x,
        y: patch.y,
        width: patch.width,
        height: patch.height,
    };
    DRAG_CACHE.with(|cache| {
        cache.borrow_mut().insert(
            key,
            Entry {
                patch: value.clone(),
                frame,
            },
        )
    });
    Some(value)
}
