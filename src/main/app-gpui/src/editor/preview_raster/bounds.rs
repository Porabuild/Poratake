use tiny_skia::Pixmap;

use crate::editor::annotations::{
    arrow_curve_control, arrow_head_size, number_size_config, Annotation,
};
#[cfg(test)]
use crate::render::annotations as renderer;
#[cfg(test)]
use crate::render::annotations::ScreenshotPaint;
use crate::render::canvas::Canvas;

#[cfg(test)]
use super::{Patch, MAX_PATCH_DIMENSION};
use super::{Surface, MAX_PATCH_PIXELS};

#[cfg(test)]
pub fn is_rasterized(annotation: &Annotation) -> bool {
    matches!(
        annotation,
        Annotation::Pen { .. }
            | Annotation::Highlight { .. }
            | Annotation::Rectangle { .. }
            | Annotation::Circle { .. }
            | Annotation::Line { .. }
            | Annotation::Arrow { .. }
            | Annotation::Number { .. }
            | Annotation::Text { .. }
    )
}

pub(super) fn padded(bounds: (f64, f64, f64, f64), padding: f64) -> (f64, f64, f64, f64) {
    (
        bounds.0 - padding,
        bounds.1 - padding,
        bounds.2 + padding,
        bounds.3 + padding,
    )
}

#[cfg(test)]
pub(super) fn replay_bounds<'a>(
    target: (f64, f64, f64, f64),
    paints: impl DoubleEndedIterator<Item = ScreenshotPaint<'a>>,
    surface: &Surface,
) -> (f64, f64, f64, f64) {
    let mut sample = target;
    let limits = surface.bounds();
    let content = surface.content_bounds();
    for paint in paints.rev() {
        let ScreenshotPaint::Annotation(
            annotation @ Annotation::Redact {
                style, intensity, ..
            },
        ) = paint
        else {
            continue;
        };
        let effect = padded(annotation.bounds(), 2.);
        let overlap = (
            sample.0.max(effect.0),
            sample.1.max(effect.1),
            sample.2.min(effect.2),
            sample.3.min(effect.3),
        );
        if overlap.2 <= overlap.0 || overlap.3 <= overlap.1 {
            continue;
        }
        let (block, radius) = crate::editor::annotations::redact_intensity(*intensity);
        let padding = match style.as_str() {
            "pixelate" => (block * surface.native_scale).round().max(1.) + 2.,
            "blur" => {
                let sigma = (radius * surface.native_scale).round().max(1.) as f32;
                (crate::render::blur::box_radius(sigma) * 3 + 2) as f64
            }
            _ => continue,
        };
        let dependency = padded(overlap, padding);
        let dependency = (
            dependency.0.max(content.0),
            dependency.1.max(content.1),
            dependency.2.min(content.2),
            dependency.3.min(content.3),
        );
        if dependency.2 <= dependency.0 || dependency.3 <= dependency.1 {
            continue;
        }
        sample = (
            sample.0.min(dependency.0).max(limits.0),
            sample.1.min(dependency.1).max(limits.1),
            sample.2.max(dependency.2).min(limits.2),
            sample.3.max(dependency.3).min(limits.3),
        );
    }
    sample
}

pub(super) fn raster_bounds(
    annotation: &Annotation,
    surface: &Surface,
    scale: f64,
) -> Option<(f64, f64, f64, f64)> {
    match annotation {
        Annotation::Pen { stroke_width, .. } => {
            Some(padded(annotation.bounds(), stroke_width * 2.0 + 2.0))
        }
        Annotation::Highlight { stroke_width, .. } => {
            Some(padded(annotation.bounds(), stroke_width / 2.0 + 2.0))
        }
        Annotation::Rectangle { stroke_width, .. }
        | Annotation::Circle { stroke_width, .. }
        | Annotation::Line { stroke_width, .. } => {
            Some(padded(annotation.bounds(), stroke_width / 2.0 + 2.0))
        }
        Annotation::Arrow {
            points,
            stroke_width,
            arrow_style,
            bend_offset,
            ..
        } => {
            let mut bounds = annotation.bounds();
            if let Some((x, y)) = arrow_curve_control(points, arrow_style.as_deref(), *bend_offset)
            {
                bounds = (
                    bounds.0.min(x),
                    bounds.1.min(y),
                    bounds.2.max(x),
                    bounds.3.max(y),
                );
            }
            Some(padded(
                bounds,
                arrow_head_size(*stroke_width) + stroke_width / 2.0 + 2.0,
            ))
        }
        Annotation::Number { size, .. } => {
            let (_, font_size) = number_size_config(size);
            Some(padded(annotation.bounds(), font_size))
        }
        Annotation::Text { font_size, .. } => {
            let text_box = annotation.text_box()?;
            let radians = text_box.rotation.to_radians();
            let (sin, cos) = (radians.sin().abs(), radians.cos().abs());
            let width = text_box.width * cos + text_box.height * sin;
            let height = text_box.width * sin + text_box.height * cos;
            Some(padded(
                (
                    text_box.center_x - width / 2.0,
                    text_box.center_y - height / 2.0,
                    text_box.center_x + width / 2.0,
                    text_box.center_y + height / 2.0,
                ),
                font_size / 2.0 + 4.0,
            ))
        }
        Annotation::Redact {
            style, intensity, ..
        } => {
            if style != "blur" {
                return Some(padded(annotation.bounds(), 1.0));
            }
            let padding = (crate::editor::annotations::redact_intensity(*intensity).1
                * surface.native_scale)
                .round()
                .max(1.0)
                * 2.0
                + 2.0 / scale;
            let target = annotation.bounds();
            let mut bounds = padded(target, padding);
            let (left_limit, top_limit, right_limit, bottom_limit) = surface.content_bounds();
            let left = target.0.floor().max(left_limit);
            let top = target.1.floor().max(top_limit);
            let right = target.2.ceil().min(right_limit);
            let bottom = target.3.ceil().min(bottom_limit);
            if right > left {
                let source_left = (left - padding).max(left_limit);
                bounds.2 = bounds
                    .2
                    .max((source_left + right - left + padding * 2.0).min(right_limit));
            }
            if bottom > top {
                let source_top = (top - padding).max(top_limit);
                bounds.3 = bounds
                    .3
                    .max((source_top + bottom - top + padding * 2.0).min(bottom_limit));
            }
            Some(bounds)
        }
    }
}

#[cfg(test)]
pub(super) fn bounds_overlap(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    a.0 < b.2 && a.2 > b.0 && a.1 < b.3 && a.3 > b.1
}

pub(super) fn fit_scale(width: f64, height: f64, scale: f64) -> f64 {
    let pixels = width * scale * height * scale;
    if pixels <= MAX_PATCH_PIXELS {
        return scale;
    }
    scale * (MAX_PATCH_PIXELS / pixels).sqrt()
}

#[cfg(test)]
pub fn patch(
    paint: ScreenshotPaint<'_>,
    beneath: &[ScreenshotPaint<'_>],
    surface: &Surface,
    scale: f64,
) -> Option<Patch> {
    patch_padded(paint, beneath, surface, scale, 0.)
}

#[cfg(test)]
pub(super) fn paint_target_bounds(
    annotation: &Annotation,
    bounds: (f64, f64, f64, f64),
    composition_origin: (f64, f64),
) -> (f64, f64, f64, f64) {
    match annotation {
        Annotation::Redact {
            x,
            y,
            width,
            height,
            style,
            ..
        } if style == "blackout" => {
            let target = annotation.bounds();
            let (x, y, width, height) =
                renderer::screenshot_blackout_rect(*x, *y, *width, *height, composition_origin);
            (
                target.0.min(x),
                target.1.min(y),
                target.2.max(x + width),
                target.3.max(y + height),
            )
        }
        Annotation::Redact { .. } => annotation.bounds(),
        _ => bounds,
    }
}

#[cfg(test)]
pub(super) fn patch_padded(
    paint: ScreenshotPaint<'_>,
    beneath: &[ScreenshotPaint<'_>],
    surface: &Surface,
    scale: f64,
    padding: f64,
) -> Option<Patch> {
    let bounds = patch_bounds(paint, beneath, surface, scale, padding)?;
    render_patch(paint, beneath, surface, bounds.sample, bounds.target, scale)
}

#[cfg(test)]
pub(super) struct PatchBounds {
    pub(super) sample: (f64, f64, f64, f64),
    pub(super) target: (f64, f64, f64, f64),
}

#[cfg(test)]
pub(super) fn patch_bounds(
    paint: ScreenshotPaint<'_>,
    beneath: &[ScreenshotPaint<'_>],
    surface: &Surface,
    scale: f64,
    padding: f64,
) -> Option<PatchBounds> {
    if scale <= 0.0 {
        return None;
    }
    let (surface_left, surface_top, surface_right, surface_bottom) = surface.bounds();
    let (surface_width, surface_height) =
        (surface_right - surface_left, surface_bottom - surface_top);
    let minimum_scale = fit_scale(surface_width, surface_height, scale)
        .min((MAX_PATCH_DIMENSION - 1.0) / surface_width)
        .min((MAX_PATCH_DIMENSION - 1.0) / surface_height);
    let composition_origin = surface.composition_origin();
    let annotation = paint.annotation();
    let bounds = raster_bounds(annotation, surface, minimum_scale)?;
    let target = paint_target_bounds(annotation, bounds, composition_origin);
    let target = padded(target, padding);
    let mut sample = (
        bounds.0.min(target.0),
        bounds.1.min(target.1),
        bounds.2.max(target.2),
        bounds.3.max(target.3),
    );
    loop {
        let previous = sample;
        for earlier in beneath {
            let earlier = earlier.annotation();
            if !matches!(earlier, Annotation::Redact { .. }) {
                continue;
            }
            let Some(other) = raster_bounds(earlier, surface, minimum_scale) else {
                continue;
            };
            if sample.0 < other.2 && sample.2 > other.0 && sample.1 < other.3 && sample.3 > other.1
            {
                sample = (
                    sample.0.min(other.0),
                    sample.1.min(other.1),
                    sample.2.max(other.2),
                    sample.3.max(other.3),
                );
            }
        }
        if sample == previous {
            break;
        }
    }
    Some(PatchBounds { sample, target })
}

#[cfg(test)]
pub(super) fn clipped_patch_bounds(surface: &Surface, bounds: PatchBounds) -> Option<PatchBounds> {
    let PatchBounds { sample, target } = bounds;
    let (surface_left, surface_top, surface_right, surface_bottom) = surface.bounds();
    let left = sample.0.max(surface_left);
    let top = sample.1.max(surface_top);
    let right = sample.2.min(surface_right);
    let bottom = sample.3.min(surface_bottom);
    if right <= left || bottom <= top {
        return None;
    }

    let target = (
        target.0.max(left),
        target.1.max(top),
        target.2.min(right),
        target.3.min(bottom),
    );
    if target.2 <= target.0 || target.3 <= target.1 {
        return None;
    }
    Some(PatchBounds {
        sample: (left, top, right, bottom),
        target,
    })
}

#[cfg(test)]
pub(super) fn patch_scale(bounds: &PatchBounds, scale: f64) -> f64 {
    fit_scale(
        bounds.sample.2 - bounds.sample.0,
        bounds.sample.3 - bounds.sample.1,
        scale,
    )
    .min((MAX_PATCH_DIMENSION - 1.0) / (bounds.target.2 - bounds.target.0))
    .min((MAX_PATCH_DIMENSION - 1.0) / (bounds.target.3 - bounds.target.1))
}

#[cfg(test)]
pub(super) fn render_patch(
    paint: ScreenshotPaint<'_>,
    beneath: &[ScreenshotPaint<'_>],
    surface: &Surface,
    sample: (f64, f64, f64, f64),
    target: (f64, f64, f64, f64),
    scale: f64,
) -> Option<Patch> {
    let bounds = clipped_patch_bounds(surface, PatchBounds { sample, target })?;
    let scale = patch_scale(&bounds, scale);
    let target = bounds.target;
    let (surface_left, surface_top, surface_right, surface_bottom) = surface.content_bounds();
    let composition_origin = surface.composition_origin();
    let (phase_x, phase_y) = surface.device_phase(scale);
    let (device_x, device_y, width, height) = surface.device_rect(bounds.sample, scale);
    let sample_x = device_x + phase_x;
    let sample_y = device_y + phase_y;
    let (render_x, render_y, render_width, render_height) = if let Some(clip) = surface.rounded_clip
    {
        let x = device_x.max(0.);
        let y = device_y.max(0.);
        let right = (device_x + f64::from(width)).min((f64::from(clip.width) * scale).ceil());
        let bottom = (device_y + f64::from(height)).min((f64::from(clip.height) * scale).ceil());
        if right <= x || bottom <= y {
            return None;
        }
        (x, y, (right - x) as u32, (bottom - y) as u32)
    } else {
        (device_x, device_y, width, height)
    };

    let mut canvas = Canvas::new(render_width, render_height)?;
    canvas.translate(-render_x as f32, -render_y as f32);
    canvas.scale(scale as f32, scale as f32);
    canvas.set_screenshot_surface((
        (surface_left * scale - render_x).floor() as i32,
        (surface_top * scale - render_y).floor() as i32,
        (surface_right * scale - render_x).ceil() as i32,
        (surface_bottom * scale - render_y).ceil() as i32,
    ));
    canvas.set_pixel_grid_origin(composition_origin);
    canvas.set_patch_path_anchor(
        (
            (composition_origin.0 * scale) as f32,
            (composition_origin.1 * scale) as f32,
        ),
        (render_x as f32, render_y as f32),
    );

    let draw_matte = |canvas: &mut Canvas| {
        let Some((image, offset_x, offset_y)) = surface.matte_image else {
            return;
        };
        let Some(pixels) = image.as_bytes(0) else {
            return;
        };
        let background = Surface {
            image_id: Some(image.id),
            width: image.size(0).width.into(),
            height: image.size(0).height.into(),
            offset_x,
            offset_y,
            source_is_composed: true,
            align_to_composition_grid: false,
            native_scale: surface.native_scale,
            rounded_clip: None,
            pixels: Some(pixels),
            matte: None,
            matte_image: None,
            composite_backdrop: false,
        };
        draw_backdrop(
            canvas,
            &background,
            pixels,
            bounds.sample,
            tiny_skia::BlendMode::DestinationOver,
        );
    };
    if let Some(pixels) = surface.pixels {
        draw_backdrop(
            &mut canvas,
            surface,
            pixels,
            bounds.sample,
            tiny_skia::BlendMode::SourceOver,
        );
    }
    if surface.composite_backdrop {
        draw_matte(&mut canvas);
    }
    if surface.pixels.is_some() {
        for earlier in beneath {
            if let Some(other) = raster_bounds(earlier.annotation(), surface, scale) {
                if !bounds_overlap(other, bounds.sample) {
                    continue;
                }
            }
            renderer::draw_screenshot_paint(&mut canvas, *earlier, surface.native_scale);
        }
    }
    renderer::draw_screenshot_paint(&mut canvas, paint, surface.native_scale);
    if let Some(clip) = surface.rounded_clip {
        let rendered = canvas.into_pixmap();
        canvas = Canvas::new(width, height)?;
        canvas.translate(-device_x as f32, -device_y as f32);
        canvas.scale(scale as f32, scale as f32);
        let (offset_x, offset_y) = (
            (render_x - device_x) as usize,
            (render_y - device_y) as usize,
        );
        let row_width = render_width as usize * 4;
        for row in 0..render_height as usize {
            let source = row * row_width;
            let target = ((row + offset_y) * width as usize + offset_x) * 4;
            canvas.pixmap_mut().data_mut()[target..target + row_width]
                .copy_from_slice(&rendered.data()[source..source + row_width]);
        }
        let mut mask = tiny_skia::Mask::new(canvas.width(), canvas.height())?;
        let edges = clip
            .edges
            .iter()
            .map(|edge| Some((edge, edge.image.as_bytes(0)?)))
            .collect::<Option<Vec<_>>>()?;
        let stride = canvas.width() as usize;
        let columns: Vec<_> = (0..stride)
            .map(|x| ((x as f64 + 0.5 + device_x) / scale).floor() as i64)
            .collect();
        for (row_index, row) in mask.data_mut().chunks_exact_mut(stride).enumerate() {
            let y = ((row_index as f64 + 0.5 + device_y) / scale).floor() as i64;
            if y < 0 || y >= i64::from(clip.height) {
                continue;
            }
            let y = y + clip.offset_y;
            for (&x, alpha) in columns.iter().zip(row) {
                if x < 0 || x >= i64::from(clip.width) {
                    continue;
                }
                *alpha = 255;
                let x = x + clip.offset_x;
                for (edge, pixels) in &edges {
                    let (left, top) = (i64::from(edge.x), i64::from(edge.y));
                    if x < left
                        || y < top
                        || x >= left + i64::from(edge.width)
                        || y >= top + i64::from(edge.height)
                    {
                        continue;
                    }
                    let size = edge.image.size(0);
                    let offset = (((y - top) as usize + edge.inset_y as usize)
                        * u32::from(size.width) as usize
                        + (x - left) as usize
                        + edge.inset_x as usize)
                        * 4
                        + 3;
                    *alpha = 255 - *pixels.get(offset)?;
                    break;
                }
            }
        }
        canvas.pixmap_mut().apply_mask(&mask);
    }
    if !surface.composite_backdrop {
        draw_matte(&mut canvas);
    }

    let target_left = (target.0 * scale + phase_x).floor().max(sample_x);
    let target_top = (target.1 * scale + phase_y).floor().max(sample_y);
    let target_right = (target.2 * scale + phase_x)
        .ceil()
        .min(sample_x + f64::from(width));
    let target_bottom = (target.3 * scale + phase_y)
        .ceil()
        .min(sample_y + f64::from(height));
    let target_width = (target_right - target_left) as u32;
    let target_height = (target_bottom - target_top) as u32;
    let rect = tiny_skia::IntRect::from_xywh(
        (target_left - sample_x) as i32,
        (target_top - sample_y) as i32,
        target_width,
        target_height,
    )?;
    let mut pixmap = canvas.into_pixmap().clone_rect(rect)?;
    if let Some([red, green, blue]) = surface.matte {
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(red, green, blue, 255);
        paint.blend_mode = tiny_skia::BlendMode::DestinationOver;
        pixmap.fill_rect(
            tiny_skia::Rect::from_xywh(0., 0., target_width as f32, target_height as f32)?,
            &paint,
            tiny_skia::Transform::identity(),
            None,
        );
    }
    Some(Patch {
        pixmap,
        x: (target_left - phase_x) / scale,
        y: (target_top - phase_y) / scale,
        width: f64::from(target_width) / scale,
        height: f64::from(target_height) / scale,
    })
}

pub(super) fn draw_backdrop(
    canvas: &mut Canvas,
    surface: &Surface,
    pixels: &[u8],
    bounds: (f64, f64, f64, f64),
    blend: tiny_skia::BlendMode,
) {
    let (left, top, right, bottom) = bounds;
    let x0 = ((left + surface.offset_x) as u32).saturating_sub(1);
    let y0 = ((top + surface.offset_y) as u32).saturating_sub(1);
    let x1 = ((right + surface.offset_x).ceil() as u32 + 1).min(surface.width);
    let y1 = ((bottom + surface.offset_y).ceil() as u32 + 1).min(surface.height);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let stride = surface.width as usize * 4;
    if pixels.len() < surface.height as usize * stride {
        return;
    }
    let (crop_width, crop_height) = (x1 - x0, y1 - y0);
    let Some(mut crop) = Pixmap::new(crop_width, crop_height) else {
        return;
    };
    let target = crop.data_mut();
    let rounding = if surface.source_is_composed { 127 } else { 0 };
    for row in 0..crop_height as usize {
        let from = (y0 as usize + row) * stride + x0 as usize * 4;
        let to = row * crop_width as usize * 4;
        for column in 0..crop_width as usize {
            let source = from + column * 4;
            let pixel = to + column * 4;
            let alpha = pixels[source + 3];
            if alpha == 255 {
                target[pixel] = pixels[source + 2];
                target[pixel + 1] = pixels[source + 1];
                target[pixel + 2] = pixels[source];
                target[pixel + 3] = 255;
            } else if alpha == 0 {
                target[pixel..pixel + 4].fill(0);
            } else {
                let alpha_u32 = alpha as u32;
                let premultiply = |value: u8| ((value as u32 * alpha_u32 + rounding) / 255) as u8;
                target[pixel] = premultiply(pixels[source + 2]);
                target[pixel + 1] = premultiply(pixels[source + 1]);
                target[pixel + 2] = premultiply(pixels[source]);
                target[pixel + 3] = alpha;
            }
        }
    }
    canvas.draw_pixmap_blended(
        crop.as_ref(),
        (f64::from(x0) - surface.offset_x) as f32,
        (f64::from(y0) - surface.offset_y) as f32,
        crop_width as f32,
        crop_height as f32,
        blend,
    );
}
