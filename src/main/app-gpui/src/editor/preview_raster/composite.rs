use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use gpui::RenderImage;
use herogpui::gpui;
use tiny_skia::Pixmap;

use crate::editor::annotations::Annotation;
use crate::editor::effects::{draw_all_extras, hash_extras, ExtraAnnotation};
use crate::render::annotations as renderer;
use crate::render::annotations::ScreenshotPaint;
use crate::render::canvas::Canvas;

#[cfg(test)]
use super::bounds::patch;
use super::bounds::{draw_backdrop, fit_scale, padded, raster_bounds};
#[cfg(test)]
use super::cache::FrameKeys;
use super::cache::{
    render_image, CompositeEntry, Entry, CACHE, COMPOSITE_CACHE, DRAG_CACHE, FRAME, RETIRED_IMAGES,
};
#[cfg(test)]
use super::hash::fingerprint;
use super::hash::hash_of;
use super::sprites::draw_sprite_annotation;
use super::{
    LayerBacking, LayerSlot, PatchImage, RoundedClip, Surface, MAX_INTERACTIVE_BLUR_PIXELS,
    MAX_PATCH_DIMENSION,
};

const MAX_COMPOSITE_PIXELS: f64 = 33_554_432.0;

fn reads_background(paint: ScreenshotPaint<'_>) -> bool {
    match paint.annotation() {
        Annotation::Highlight { .. } => true,
        Annotation::Redact { style, .. } => style != "blackout",
        _ => false,
    }
}

fn hash_rounded_clip(clip: Option<RoundedClip<'_>>, hasher: &mut DefaultHasher) {
    if let Some(clip) = clip {
        hasher.write_u8(1);
        hasher.write_u32(clip.width);
        hasher.write_u32(clip.height);
        hasher.write_i64(clip.offset_x);
        hasher.write_i64(clip.offset_y);
        for edge in clip.edges {
            edge.image.id.hash(hasher);
        }
    } else {
        hasher.write_u8(0);
    }
}

pub(super) fn composite_surface_key(
    surface: &Surface,
    reads_surface: bool,
    transparent_only: bool,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write_u8(u8::from(transparent_only));
    hasher.write_u8(u8::from(reads_surface));
    hasher.write_u64(surface.native_scale.to_bits());
    hash_rounded_clip(surface.rounded_clip, &mut hasher);
    surface.align_to_composition_grid.hash(&mut hasher);
    if surface.align_to_composition_grid {
        let (x, y) = surface.composition_origin();
        hasher.write_u64(x.to_bits());
        hasher.write_u64(y.to_bits());
    }
    if reads_surface {
        surface.image_id.hash(&mut hasher);
        hasher.write_u32(surface.width);
        hasher.write_u32(surface.height);
        hasher.write_u64(surface.offset_x.to_bits());
        hasher.write_u64(surface.offset_y.to_bits());
        hasher.write_u8(u8::from(surface.source_is_composed));
        hasher.write_u8(u8::from(surface.pixels.is_some()));
        surface.matte.hash(&mut hasher);
        surface.composite_backdrop.hash(&mut hasher);
        if let Some((image, x, y)) = surface.matte_image {
            image.id.hash(&mut hasher);
            hasher.write_u64(x.to_bits());
            hasher.write_u64(y.to_bits());
        }
    }
    hasher.finish()
}

fn blit_pixmap_region(
    src: &Pixmap,
    src_origin: (f64, f64),
    dst: &mut Pixmap,
    dst_origin: (f64, f64),
) {
    let dx = (src_origin.0 - dst_origin.0).round() as i64;
    let dy = (src_origin.1 - dst_origin.1).round() as i64;
    let src_w = i64::from(src.width());
    let src_h = i64::from(src.height());
    let dst_w = i64::from(dst.width());
    let dst_h = i64::from(dst.height());
    let x0 = dx.max(0);
    let y0 = dy.max(0);
    let x1 = (dx + src_w).min(dst_w);
    let y1 = (dy + src_h).min(dst_h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let copy_bytes = (x1 - x0) as usize * 4;
    let src_stride = src_w as usize * 4;
    let dst_stride = dst_w as usize * 4;
    let src_x = (x0 - dx) as usize * 4;
    let dst_x = x0 as usize * 4;
    let src_data = src.data();
    let dst_data = dst.data_mut();
    for y in y0..y1 {
        let sy = (y - dy) as usize * src_stride + src_x;
        let dst_offset = y as usize * dst_stride + dst_x;
        dst_data[dst_offset..dst_offset + copy_bytes]
            .copy_from_slice(&src_data[sy..sy + copy_bytes]);
    }
}

fn configure_composite_canvas(
    canvas: &mut Canvas,
    surface: &Surface,
    device_x: f64,
    device_y: f64,
    scale: f64,
) {
    let (surface_left, surface_top, surface_right, surface_bottom) = surface.content_bounds();
    let composition_origin = surface.composition_origin();
    canvas.translate(-device_x as f32, -device_y as f32);
    canvas.scale(scale as f32, scale as f32);
    canvas.set_screenshot_surface((
        (surface_left * scale - device_x).floor() as i32,
        (surface_top * scale - device_y).floor() as i32,
        (surface_right * scale - device_x).ceil() as i32,
        (surface_bottom * scale - device_y).ceil() as i32,
    ));
    canvas.set_pixel_grid_origin(composition_origin);
    if surface.align_to_composition_grid {
        canvas.set_patch_path_anchor(
            (
                (composition_origin.0 * scale) as f32,
                (composition_origin.1 * scale) as f32,
            ),
            (device_x as f32, device_y as f32),
        );
    }
}

pub(super) fn seed_surface_pixels(
    canvas: &mut Canvas,
    surface: &Surface,
    bounds: (f64, f64, f64, f64),
) {
    if let Some(pixels) = surface.pixels {
        draw_backdrop(
            canvas,
            surface,
            pixels,
            bounds,
            tiny_skia::BlendMode::DestinationOver,
        );
    }
    if surface.composite_backdrop || surface.matte_image.is_some() {
        if let Some((image, offset_x, offset_y)) = surface.matte_image {
            if let Some(pixels) = image.as_bytes(0) {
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
                    bounds,
                    tiny_skia::BlendMode::DestinationOver,
                );
            }
        }
    }
}

fn draw_paint_onto_composite(
    canvas: &mut Canvas,
    paint: ScreenshotPaint<'_>,
    surface: &Surface,
    canvas_device_x: f64,
    canvas_device_y: f64,
    scale: f64,
    transparent_only: bool,
) {
    let annotation = paint.annotation();
    if transparent_only {
        if matches!(annotation, Annotation::Highlight { .. }) {
            draw_sprite_annotation(canvas, annotation);
            return;
        }
        if matches!(annotation, Annotation::Redact { style, .. } if style != "blackout") {
            return;
        }
    }
    match annotation {
        Annotation::Highlight { .. } if surface.pixels.is_some() => {
            if let Some(h_bounds) = raster_bounds(annotation, surface, scale) {
                let limits = surface.bounds();
                let clipped = (
                    h_bounds.0.max(limits.0),
                    h_bounds.1.max(limits.1),
                    h_bounds.2.min(limits.2),
                    h_bounds.3.min(limits.3),
                );
                if clipped.2 > clipped.0 && clipped.3 > clipped.1 {
                    seed_surface_pixels(canvas, surface, clipped);
                }
            }
            renderer::draw_screenshot_paint(canvas, paint, surface.native_scale);
        }
        Annotation::Redact {
            style, intensity, ..
        } if (style == "blur" || style == "pixelate") && surface.pixels.is_some() => {
            let Some(sample) = raster_bounds(annotation, surface, scale) else {
                return;
            };
            let limits = surface.bounds();
            let sample = (
                sample.0.max(limits.0),
                sample.1.max(limits.1),
                sample.2.min(limits.2),
                sample.3.min(limits.3),
            );
            if sample.2 <= sample.0 || sample.3 <= sample.1 {
                return;
            }
            let target = annotation.bounds();
            let target = (
                target.0.max(sample.0),
                target.1.max(sample.1),
                target.2.min(sample.2),
                target.3.min(sample.3),
            );
            if target.2 <= target.0 || target.3 <= target.1 {
                return;
            }
            if scale < 1.0 {
                draw_scaled_redact_strips(
                    canvas,
                    ScaledRedactStrip {
                        paint,
                        style,
                        intensity: *intensity,
                        surface,
                        canvas_device: (canvas_device_x, canvas_device_y),
                        scale,
                        sample,
                        target,
                    },
                );
                return;
            }
            let (sx0, sy0, sw, sh) = surface.device_rect(sample, scale);
            let Some(mut scratch) = Canvas::new(sw, sh) else {
                return;
            };
            blit_pixmap_region(
                canvas.pixmap(),
                (canvas_device_x, canvas_device_y),
                scratch.pixmap_mut(),
                (sx0, sy0),
            );
            configure_composite_canvas(&mut scratch, surface, sx0, sy0, scale);
            seed_surface_pixels(&mut scratch, surface, sample);
            renderer::draw_screenshot_paint(&mut scratch, paint, surface.native_scale);
            let (tx0, ty0, tw, th) = surface.device_rect(target, scale);
            let Some(rect) = tiny_skia::IntRect::from_xywh(
                (tx0 - sx0).round() as i32,
                (ty0 - sy0).round() as i32,
                tw,
                th,
            ) else {
                return;
            };
            if let Some(mut cropped) = scratch.into_pixmap().clone_rect(rect) {
                apply_surface_matte(&mut cropped, surface.matte);
                blit_pixmap_region(
                    &cropped,
                    (tx0, ty0),
                    canvas.pixmap_mut(),
                    (canvas_device_x, canvas_device_y),
                );
            }
        }
        _ => renderer::draw_screenshot_paint(canvas, paint, surface.native_scale),
    }
}

fn apply_surface_matte(pixmap: &mut Pixmap, matte: Option<[u8; 3]>) {
    let Some([red, green, blue]) = matte else {
        return;
    };
    let Some(fill_rect) =
        tiny_skia::Rect::from_xywh(0., 0., pixmap.width() as f32, pixmap.height() as f32)
    else {
        return;
    };
    let mut matte_paint = tiny_skia::Paint::default();
    matte_paint.set_color_rgba8(red, green, blue, 255);
    matte_paint.blend_mode = tiny_skia::BlendMode::DestinationOver;
    pixmap.fill_rect(
        fill_rect,
        &matte_paint,
        tiny_skia::Transform::identity(),
        None,
    );
}

struct ScaledRedactStrip<'a> {
    paint: ScreenshotPaint<'a>,
    style: &'a str,
    intensity: f64,
    surface: &'a Surface<'a>,
    canvas_device: (f64, f64),
    scale: f64,
    sample: (f64, f64, f64, f64),
    target: (f64, f64, f64, f64),
}

fn draw_scaled_redact_strips(canvas: &mut Canvas, strip: ScaledRedactStrip<'_>) {
    let ScaledRedactStrip {
        paint,
        style,
        intensity,
        surface,
        canvas_device: (canvas_device_x, canvas_device_y),
        scale,
        sample,
        target,
    } = strip;
    let (block, radius) = crate::editor::annotations::redact_intensity(intensity);
    let pad = if style == "pixelate" {
        (block * surface.native_scale).round().max(1.0) + 2.0
    } else {
        (radius * surface.native_scale * 4.0).ceil().max(1.0) + 4.0
    };
    let strip_width = (sample.2 - sample.0).ceil().max(1.0);
    let max_band_height =
        ((super::MAX_PATCH_PIXELS / strip_width).floor() - pad * 2.0).clamp(64.0, 1024.0);
    let inv_scale = (1.0 / scale) as f32;
    let source_paint = tiny_skia::PixmapPaint {
        opacity: 1.0,
        blend_mode: tiny_skia::BlendMode::Source,
        quality: tiny_skia::FilterQuality::Bilinear,
    };
    let prior_canvas = canvas
        .pixmap()
        .data()
        .iter()
        .skip(3)
        .step_by(4)
        .any(|&alpha| alpha != 0)
        .then(|| canvas.pixmap().clone());
    let mut y0 = target.1;
    while y0 < target.3 {
        let y1 = (y0 + max_band_height).min(target.3);
        let strip_sample = (
            sample.0,
            (y0 - pad).max(sample.1),
            sample.2,
            (y1 + pad).min(sample.3),
        );
        let (sx0, sy0, sw, sh) = surface.device_rect(strip_sample, 1.0);
        let Some(mut scratch) = Canvas::new(sw, sh) else {
            return;
        };
        if let Some(prior) = &prior_canvas {
            let prior_transform = tiny_skia::Transform::from_translate(
                canvas_device_x as f32 * inv_scale - sx0 as f32,
                canvas_device_y as f32 * inv_scale - sy0 as f32,
            )
            .pre_scale(inv_scale, inv_scale);
            scratch.pixmap_mut().draw_pixmap(
                0,
                0,
                prior.as_ref(),
                &source_paint,
                prior_transform,
                None,
            );
        }
        configure_composite_canvas(&mut scratch, surface, sx0, sy0, 1.0);
        seed_surface_pixels(&mut scratch, surface, strip_sample);
        renderer::draw_screenshot_paint(&mut scratch, paint, surface.native_scale);
        let mut finished = scratch.into_pixmap();
        apply_surface_matte(&mut finished, surface.matte);
        let (tx0, ty0, tw, th) = surface.device_rect((target.0, y0, target.2, y1), scale);
        let Some(mut scaled_strip) = Pixmap::new(tw, th) else {
            return;
        };
        let scale_f = scale as f32;
        let down_transform = tiny_skia::Transform::from_translate(
            sx0 as f32 * scale_f - tx0 as f32,
            sy0 as f32 * scale_f - ty0 as f32,
        )
        .pre_scale(scale_f, scale_f);
        scaled_strip.draw_pixmap(0, 0, finished.as_ref(), &source_paint, down_transform, None);
        blit_pixmap_region(
            &scaled_strip,
            (tx0, ty0),
            canvas.pixmap_mut(),
            (canvas_device_x, canvas_device_y),
        );
        y0 = y1;
    }
}

pub(super) fn apply_rounded_clip_to_pixmap(
    pixmap: &Pixmap,
    clip: RoundedClip<'_>,
    device_x: f64,
    device_y: f64,
    scale: f64,
) -> Option<Pixmap> {
    let mut masked = pixmap.clone();
    let mut mask = tiny_skia::Mask::new(masked.width(), masked.height())?;
    let edges = clip
        .edges
        .iter()
        .map(|edge| Some((edge, edge.image.as_bytes(0)?)))
        .collect::<Option<Vec<_>>>()?;
    let stride = masked.width() as usize;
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
    masked.apply_mask(&mask);
    Some(masked)
}

fn composite_render_image(
    pixmap: &Pixmap,
    surface: &Surface,
    device_x: f64,
    device_y: f64,
    scale: f64,
) -> Arc<RenderImage> {
    if let Some(clip) = surface.rounded_clip {
        if let Some(masked) = apply_rounded_clip_to_pixmap(pixmap, clip, device_x, device_y, scale)
        {
            return render_image(&masked);
        }
    }
    render_image(pixmap)
}

fn composite_rect_geometry(
    surface: &Surface,
    region: (f64, f64, f64, f64),
) -> Option<(f64, f64, f64, u32, u32)> {
    let raw_w = (region.2 - region.0).max(1.0);
    let raw_h = (region.3 - region.1).max(1.0);
    let pixels = raw_w * raw_h;
    let area_scale = if pixels <= MAX_COMPOSITE_PIXELS {
        1.0
    } else {
        (MAX_COMPOSITE_PIXELS / pixels).sqrt()
    };
    let composite_scale = area_scale
        .min((MAX_PATCH_DIMENSION - 1.0) / raw_w)
        .min((MAX_PATCH_DIMENSION - 1.0) / raw_h);
    if composite_scale <= 0.0 {
        return None;
    }
    let (device_x, device_y, width, height) = surface.device_rect(region, composite_scale);
    Some((composite_scale, device_x, device_y, width, height))
}

fn clamp_bounds(
    bounds: (f64, f64, f64, f64),
    limits: (f64, f64, f64, f64),
) -> Option<(f64, f64, f64, f64)> {
    let clamped = (
        bounds.0.max(limits.0),
        bounds.1.max(limits.1),
        bounds.2.min(limits.2),
        bounds.3.min(limits.3),
    );
    (clamped.2 > clamped.0 && clamped.3 > clamped.1).then_some(clamped)
}

fn union_bounds(
    acc: Option<(f64, f64, f64, f64)>,
    next: (f64, f64, f64, f64),
) -> (f64, f64, f64, f64) {
    match acc {
        Some(existing) => (
            existing.0.min(next.0),
            existing.1.min(next.1),
            existing.2.max(next.2),
            existing.3.max(next.3),
        ),
        None => next,
    }
}

fn over_opaque(top: u8, alpha: u8, below: u8) -> u8 {
    let below = u32::from(below) * (255 - u32::from(alpha)) + 127;
    top.saturating_add((below / 255) as u8)
}

fn opaque_under(source: [u8; 4], matte: Option<[u8; 3]>) -> Option<[u8; 3]> {
    let [blue, green, red, alpha] = source;
    if alpha == 255 {
        return Some([red, green, blue]);
    }
    let matte = matte?;
    let premultiply = |value: u8| ((u32::from(value) * u32::from(alpha) + 127) / 255) as u8;
    Some([
        over_opaque(premultiply(red), alpha, matte[0]),
        over_opaque(premultiply(green), alpha, matte[1]),
        over_opaque(premultiply(blue), alpha, matte[2]),
    ])
}

fn resolve_row(
    layer: &[[u8; 4]],
    source: &[[u8; 4]],
    output: &mut [[u8; 4]],
    matte: Option<[u8; 3]>,
) -> bool {
    for ((&[red, green, blue, alpha], &source), output) in layer.iter().zip(source).zip(output) {
        if alpha == 0 && source[3] == 255 {
            *output = source;
            continue;
        }
        let Some(under) = opaque_under(source, matte) else {
            return false;
        };
        *output = [
            over_opaque(blue, alpha, under[2]),
            over_opaque(green, alpha, under[1]),
            over_opaque(red, alpha, under[0]),
            255,
        ];
    }
    true
}

fn resolve_over_image(
    pixmap: &Pixmap,
    surface: &Surface,
    device_x: f64,
    device_y: f64,
) -> Option<Arc<RenderImage>> {
    if surface.rounded_clip.is_some() || surface.matte_image.is_some() {
        return None;
    }
    let pixel_offset = |device: f64, offset: f64| {
        let position = device + offset;
        let whole = position.round();
        ((position - whole).abs() < 1e-3 && whole >= 0.).then_some(whole as usize)
    };
    let left = pixel_offset(device_x, surface.offset_x)?;
    let top = pixel_offset(device_y, surface.offset_y)?;
    let (width, height) = (pixmap.width() as usize, pixmap.height() as usize);
    let stride = surface.width as usize;
    if left + width > stride || top + height > surface.height as usize {
        return None;
    }
    let source = surface.pixels?.as_chunks::<4>().0;
    if source.len() < stride * surface.height as usize {
        return None;
    }
    let mut output = image::RgbaImage::new(pixmap.width(), pixmap.height());
    let workers = crate::render::canvas::strip_workers(pixmap.width(), pixmap.height()).max(1);
    let strip = height.div_ceil(workers);
    let strip_count = height.div_ceil(strip);
    let failed = std::sync::atomic::AtomicBool::new(false);
    let layer_all = pixmap.data().as_chunks::<4>().0;
    let out_ptr = output.as_mut_ptr() as usize;
    let out_len = output.len();
    let matte = surface.matte;
    crate::render::blur::run_parallel(strip_count, |index| {
        let row_start = index * strip;
        let row_end = (row_start + strip).min(height);
        let pixel_start = row_start * width;
        let pixel_end = row_end * width;
        let layer_slice = &layer_all[pixel_start..pixel_end];
        let out_slice = unsafe {
            let bytes = std::slice::from_raw_parts_mut(
                (out_ptr + pixel_start * 4) as *mut u8,
                (pixel_end - pixel_start) * 4,
            );
            debug_assert!(pixel_end * 4 <= out_len);
            bytes.as_chunks_mut::<4>().0
        };
        let src_start = (top + row_start) * stride;
        let src_end = (top + row_end) * stride;
        let src_slice = &source[src_start..src_end];
        let ok = layer_slice
            .chunks_exact(width)
            .zip(out_slice.chunks_exact_mut(width))
            .zip(src_slice.chunks_exact(stride))
            .all(|((layer, output), source)| {
                resolve_row(layer, &source[left..left + width], output, matte)
            });
        if !ok {
            failed.store(true, std::sync::atomic::Ordering::Release);
        }
    });
    if failed.load(std::sync::atomic::Ordering::Acquire) {
        return None;
    }
    Some(Arc::new(RenderImage::new(smallvec::smallvec![
        image::Frame::new(output)
    ])))
}

pub fn composite_layer(
    editor_id: Option<gpui::ImageId>,
    slot: LayerSlot,
    paints: &[ScreenshotPaint<'_>],
    surface: &Surface,
    clip_bounds: (f64, f64, f64, f64),
    backing: LayerBacking,
) -> Option<PatchImage> {
    if paints.is_empty() {
        return None;
    }
    let paint_hashes: Vec<u64> = paints.iter().map(hash_of).collect();
    let limits = clip_bounds;
    let mut union: Option<(f64, f64, f64, f64)> = None;
    for paint in paints {
        let Some(bounds) = raster_bounds(paint.annotation(), surface, 1.0) else {
            continue;
        };
        let Some(bounds) = clamp_bounds(padded(bounds, 1.), limits) else {
            continue;
        };
        union = Some(union_bounds(union, bounds));
    }
    let union = union?;
    let (composite_scale, device_x, device_y, width, height) =
        composite_rect_geometry(surface, union)?;
    let transparent_only = backing == LayerBacking::Transparent;
    let reads_surface = backing == LayerBacking::Image
        || !transparent_only && paints.iter().any(|paint| reads_background(*paint));
    let surface_key = composite_surface_key(surface, reads_surface, transparent_only);
    let cache_key = (editor_id, slot);
    let frame = FRAME.with(|frame| frame.get());

    enum Action {
        Hit(PatchImage),
        Append(usize, Pixmap, f64, f64, Arc<RenderImage>),
        Rebuild(Option<Arc<RenderImage>>),
    }

    let action = COMPOSITE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(entry) = cache.get_mut(&cache_key) {
            if entry.surface_key == surface_key
                && entry.scale == composite_scale
                && entry.paint_hashes == paint_hashes
                && entry.device_x == device_x
                && entry.device_y == device_y
                && entry.pixmap.width() == width
                && entry.pixmap.height() == height
            {
                entry.frame = frame;
                return Action::Hit(PatchImage {
                    image: entry.image.clone(),
                    x: entry.x,
                    y: entry.y,
                    width: entry.width,
                    height: entry.height,
                });
            }
            if entry.surface_key == surface_key
                && entry.scale == composite_scale
                && entry.paint_hashes.len() < paint_hashes.len()
                && paint_hashes[..entry.paint_hashes.len()] == entry.paint_hashes[..]
            {
                let old = cache.remove(&cache_key).unwrap();
                return Action::Append(
                    old.paint_hashes.len(),
                    old.pixmap,
                    old.device_x,
                    old.device_y,
                    old.image,
                );
            }
            let old = cache.remove(&cache_key).unwrap();
            return Action::Rebuild(Some(old.image));
        }
        Action::Rebuild(None)
    });

    let (pixmap, retired_image) = match action {
        Action::Hit(patch) => return Some(patch),
        Action::Append(old_count, old_pixmap, old_dx, old_dy, old_image) => {
            let mut canvas = if old_dx == device_x
                && old_dy == device_y
                && old_pixmap.width() == width
                && old_pixmap.height() == height
            {
                Canvas::from_pixmap(old_pixmap)
            } else {
                let mut grown = Pixmap::new(width, height)?;
                blit_pixmap_region(
                    &old_pixmap,
                    (old_dx, old_dy),
                    &mut grown,
                    (device_x, device_y),
                );
                Canvas::from_pixmap(grown)
            };
            configure_composite_canvas(&mut canvas, surface, device_x, device_y, composite_scale);
            for paint in &paints[old_count..] {
                draw_paint_onto_composite(
                    &mut canvas,
                    *paint,
                    surface,
                    device_x,
                    device_y,
                    composite_scale,
                    transparent_only,
                );
            }
            (canvas.into_pixmap(), Some(old_image))
        }
        Action::Rebuild(old_image) => {
            let mut canvas = Canvas::new(width, height)?;
            configure_composite_canvas(&mut canvas, surface, device_x, device_y, composite_scale);
            for paint in paints {
                draw_paint_onto_composite(
                    &mut canvas,
                    *paint,
                    surface,
                    device_x,
                    device_y,
                    composite_scale,
                    transparent_only,
                );
            }
            (canvas.into_pixmap(), old_image)
        }
    };

    if let Some(old_image) = retired_image {
        RETIRED_IMAGES.with(|retired| retired.borrow_mut().push(old_image));
    }

    let image = (backing == LayerBacking::Image && composite_scale == 1.)
        .then(|| resolve_over_image(&pixmap, surface, device_x, device_y))
        .flatten()
        .unwrap_or_else(|| {
            composite_render_image(&pixmap, surface, device_x, device_y, composite_scale)
        });
    let x = device_x / composite_scale;
    let y = device_y / composite_scale;
    let patch_width = f64::from(width) / composite_scale;
    let patch_height = f64::from(height) / composite_scale;
    let mut content_hasher = DefaultHasher::new();
    surface_key.hash(&mut content_hasher);
    paint_hashes.hash(&mut content_hasher);
    let content_hash = content_hasher.finish();
    let result = PatchImage {
        image: image.clone(),
        x,
        y,
        width: patch_width,
        height: patch_height,
    };
    COMPOSITE_CACHE.with(|cache| {
        cache.borrow_mut().insert(
            cache_key,
            CompositeEntry {
                pixmap,
                image,
                device_x,
                device_y,
                x,
                y,
                width: patch_width,
                height: patch_height,
                scale: composite_scale,
                surface_key,
                paint_hashes,
                content_hash,
                frame,
            },
        );
    });
    Some(result)
}

pub fn effect_over_layer(
    editor_id: Option<gpui::ImageId>,
    base_slot: Option<LayerSlot>,
    paint: ScreenshotPaint<'_>,
    surface: &Surface,
    scale: f64,
    interactive: bool,
) -> Option<PatchImage> {
    let annotation = paint.annotation();
    let fast_surface = if interactive {
        Surface {
            rounded_clip: None,
            ..*surface
        }
    } else {
        *surface
    };
    let render_scale = match annotation {
        Annotation::Redact { style, .. } if style == "blur" => {
            if interactive {
                let base = scale.clamp(0.25, 1.0);
                if let Some(bounds) = raster_bounds(annotation, &fast_surface, base) {
                    let w = (bounds.2 - bounds.0).max(1.0);
                    let h = (bounds.3 - bounds.1).max(1.0);
                    let pixels = w * base * h * base;
                    if pixels > MAX_INTERACTIVE_BLUR_PIXELS {
                        (base * (MAX_INTERACTIVE_BLUR_PIXELS / pixels).sqrt()).max(0.25)
                    } else {
                        base
                    }
                } else {
                    base
                }
            } else {
                1.0
            }
        }
        Annotation::Redact { .. } => 1.0,
        _ => scale.clamp(0.25, 1.0),
    };

    let base_hash = base_slot
        .and_then(|slot| {
            COMPOSITE_CACHE.with(|cache| {
                cache
                    .borrow()
                    .get(&(editor_id, slot))
                    .map(|entry| entry.content_hash)
            })
        })
        .unwrap_or(0);
    let mut hasher = DefaultHasher::new();
    hasher.write_u8(201);
    hasher.write_u64(hash_of(&paint));
    hasher.write_u64(base_hash);
    hasher.write_u64(composite_surface_key(&fast_surface, true, false));
    hasher.write_u64(render_scale.to_bits());
    hasher.write_u8(u8::from(interactive));
    let key = hasher.finish();
    let frame = FRAME.with(|frame| frame.get());

    let cached = if interactive {
        DRAG_CACHE.with(|cache| {
            cache.borrow_mut().get_mut(&key).map(|entry| {
                entry.frame = frame;
                entry.patch.clone()
            })
        })
    } else {
        CACHE.with(|cache| {
            cache.borrow_mut().get_mut(&key).map(|entry| {
                entry.frame = frame;
                entry.patch.clone()
            })
        })
    };
    if let Some(cached) = cached {
        return Some(cached);
    }

    let sample = raster_bounds(annotation, &fast_surface, render_scale)?;
    let limits = fast_surface.bounds();
    let sample = (
        sample.0.max(limits.0),
        sample.1.max(limits.1),
        sample.2.min(limits.2),
        sample.3.min(limits.3),
    );
    if sample.2 <= sample.0 || sample.3 <= sample.1 {
        return None;
    }
    let target = if matches!(annotation, Annotation::Redact { .. }) {
        let t = annotation.bounds();
        (
            t.0.max(sample.0),
            t.1.max(sample.1),
            t.2.min(sample.2),
            t.3.min(sample.3),
        )
    } else {
        sample
    };
    if target.2 <= target.0 || target.3 <= target.1 {
        return None;
    }
    let raw_w = sample.2 - sample.0;
    let raw_h = sample.3 - sample.1;
    let actual_scale = fit_scale(raw_w, raw_h, render_scale)
        .min((MAX_PATCH_DIMENSION - 1.0) / raw_w)
        .min((MAX_PATCH_DIMENSION - 1.0) / raw_h);
    if actual_scale <= 0.0 {
        return None;
    }
    let (sx0, sy0, sw, sh) = fast_surface.device_rect(sample, actual_scale);
    let mut scratch = Canvas::new(sw, sh)?;
    configure_composite_canvas(&mut scratch, &fast_surface, sx0, sy0, actual_scale);

    if let Some(slot) = base_slot {
        COMPOSITE_CACHE.with(|cache| {
            let cache = cache.borrow();
            if let Some(base) = cache.get(&(editor_id, slot)) {
                if (base.scale - actual_scale).abs() < 1e-6 {
                    blit_pixmap_region(
                        &base.pixmap,
                        (base.device_x, base.device_y),
                        scratch.pixmap_mut(),
                        (sx0, sy0),
                    );
                } else {
                    scratch.draw_pixmap(
                        base.pixmap.as_ref(),
                        base.x as f32,
                        base.y as f32,
                        base.width as f32,
                        base.height as f32,
                    );
                }
            }
        });
    }
    seed_surface_pixels(&mut scratch, &fast_surface, sample);
    renderer::draw_screenshot_paint(&mut scratch, paint, fast_surface.native_scale);

    let (tx0, ty0, tw, th) = fast_surface.device_rect(target, actual_scale);
    let rect = tiny_skia::IntRect::from_xywh(
        (tx0 - sx0).round() as i32,
        (ty0 - sy0).round() as i32,
        tw,
        th,
    )?;
    let mut pixmap = scratch.into_pixmap().clone_rect(rect)?;
    if let Some([red, green, blue]) = fast_surface.matte {
        let mut matte_paint = tiny_skia::Paint::default();
        matte_paint.set_color_rgba8(red, green, blue, 255);
        matte_paint.blend_mode = tiny_skia::BlendMode::DestinationOver;
        pixmap.fill_rect(
            tiny_skia::Rect::from_xywh(0., 0., pixmap.width() as f32, pixmap.height() as f32)?,
            &matte_paint,
            tiny_skia::Transform::identity(),
            None,
        );
    }
    let image = composite_render_image(&pixmap, &fast_surface, tx0, ty0, actual_scale);
    let value = PatchImage {
        image,
        x: tx0 / actual_scale,
        y: ty0 / actual_scale,
        width: f64::from(pixmap.width()) / actual_scale,
        height: f64::from(pixmap.height()) / actual_scale,
    };
    if interactive {
        DRAG_CACHE.with(|cache| {
            cache.borrow_mut().insert(
                key,
                Entry {
                    patch: value.clone(),
                    frame,
                },
            );
        });
    } else {
        CACHE.with(|cache| {
            cache.borrow_mut().insert(
                key,
                Entry {
                    patch: value.clone(),
                    frame,
                },
            );
        });
    }
    Some(value)
}

pub fn extras_layer(
    editor_id: Option<gpui::ImageId>,
    committed_paints: &[ScreenshotPaint<'_>],
    extras: &[ExtraAnnotation],
    draft_extra: Option<&ExtraAnnotation>,
    editing_callout: Option<&str>,
    image_rect: (f64, f64, f64, f64),
    image_corners: f32,
    surface: &Surface,
    clip_bounds: (f64, f64, f64, f64),
    interactive: bool,
) -> Option<PatchImage> {
    if extras.is_empty() && draft_extra.is_none() {
        return None;
    }
    let resolved_extras: std::borrow::Cow<'_, [ExtraAnnotation]> = match draft_extra {
        None => std::borrow::Cow::Borrowed(extras),
        Some(draft) => {
            let mut merged = Vec::with_capacity(extras.len() + 1);
            let mut replaced = false;
            for item in extras {
                if item.id() == draft.id() {
                    merged.push(draft.clone());
                    replaced = true;
                } else {
                    merged.push(item.clone());
                }
            }
            if !replaced {
                merged.push(draft.clone());
            }
            std::borrow::Cow::Owned(merged)
        }
    };
    let extras = resolved_extras.as_ref();
    let has_spotlight = extras
        .iter()
        .any(|item| matches!(item, ExtraAnnotation::Spotlight { .. }));
    let has_magnifier = extras
        .iter()
        .any(|item| matches!(item, ExtraAnnotation::Magnifier { .. }));
    let mut union: Option<(f64, f64, f64, f64)> = if has_spotlight {
        clamp_bounds(
            (
                image_rect.0,
                image_rect.1,
                image_rect.0 + image_rect.2,
                image_rect.1 + image_rect.3,
            ),
            clip_bounds,
        )
    } else {
        None
    };
    for item in extras {
        let b = item.full_bounds();
        let pad = 28.0;
        let padded_item = (b.0 - pad, b.1 - pad, b.2 + pad, b.3 + pad);
        if let Some(clamped) = clamp_bounds(padded_item, clip_bounds) {
            union = Some(union_bounds(union, clamped));
        }
    }
    let union = union?;
    let fast_surface = if interactive {
        Surface {
            rounded_clip: None,
            ..*surface
        }
    } else {
        *surface
    };
    let (composite_scale, device_x, device_y, width, height) =
        composite_rect_geometry(&fast_surface, union)?;

    let mut hasher = DefaultHasher::new();
    hasher.write_u8(203);
    hash_extras(extras, editing_callout, &mut hasher);
    composite_surface_key(&fast_surface, has_magnifier, !has_magnifier).hash(&mut hasher);
    image_rect.0.to_bits().hash(&mut hasher);
    image_rect.1.to_bits().hash(&mut hasher);
    image_rect.2.to_bits().hash(&mut hasher);
    image_rect.3.to_bits().hash(&mut hasher);
    image_corners.max(0.0).to_bits().hash(&mut hasher);
    union.0.to_bits().hash(&mut hasher);
    union.1.to_bits().hash(&mut hasher);
    union.2.to_bits().hash(&mut hasher);
    union.3.to_bits().hash(&mut hasher);
    composite_scale.to_bits().hash(&mut hasher);
    u8::from(interactive).hash(&mut hasher);
    if has_magnifier {
        for paint in committed_paints {
            hash_of(paint).hash(&mut hasher);
        }
    }
    let key = hasher.finish();
    let frame = FRAME.with(|frame| frame.get());

    let cached = if interactive {
        DRAG_CACHE.with(|cache| {
            cache.borrow_mut().get_mut(&key).map(|entry| {
                entry.frame = frame;
                entry.patch.clone()
            })
        })
    } else {
        CACHE.with(|cache| {
            cache.borrow_mut().get_mut(&key).map(|entry| {
                entry.frame = frame;
                entry.patch.clone()
            })
        })
    };
    if let Some(cached) = cached {
        return Some(cached);
    }

    let magnifier_source = if has_magnifier {
        let mut src_canvas = Canvas::new(width, height)?;
        configure_composite_canvas(
            &mut src_canvas,
            &fast_surface,
            device_x,
            device_y,
            composite_scale,
        );
        seed_surface_pixels(&mut src_canvas, &fast_surface, union);
        let paint_hashes: Vec<u64> = committed_paints.iter().map(hash_of).collect();
        let committed_reads_surface = committed_paints
            .iter()
            .any(|paint| reads_background(*paint));
        let committed_surface_key =
            composite_surface_key(&fast_surface, committed_reads_surface, false);
        let reused_committed = COMPOSITE_CACHE.with(|cache| {
            cache
                .borrow()
                .get(&(editor_id, LayerSlot::Committed))
                .filter(|entry| {
                    entry.surface_key == committed_surface_key
                        && entry.scale == composite_scale
                        && entry.paint_hashes == paint_hashes
                })
                .map(|entry| (entry.pixmap.clone(), entry.device_x, entry.device_y))
        });
        if let Some((committed_pixmap, src_dx, src_dy)) = reused_committed {
            let paint = tiny_skia::PixmapPaint {
                opacity: 1.0,
                blend_mode: tiny_skia::BlendMode::SourceOver,
                quality: tiny_skia::FilterQuality::Nearest,
            };
            src_canvas.pixmap_mut().draw_pixmap(
                (src_dx - device_x).round() as i32,
                (src_dy - device_y).round() as i32,
                committed_pixmap.as_ref(),
                &paint,
                tiny_skia::Transform::identity(),
                None,
            );
        } else {
            for paint in committed_paints {
                draw_paint_onto_composite(
                    &mut src_canvas,
                    *paint,
                    &fast_surface,
                    device_x,
                    device_y,
                    composite_scale,
                    false,
                );
            }
        }
        Some(src_canvas.into_pixmap())
    } else {
        None
    };

    let mut extras_canvas = Canvas::new(width, height)?;
    configure_composite_canvas(
        &mut extras_canvas,
        &fast_surface,
        device_x,
        device_y,
        composite_scale,
    );
    draw_all_extras(
        &mut extras_canvas,
        magnifier_source.as_ref(),
        extras,
        image_rect,
        image_corners,
        editing_callout,
    );
    let pixmap = extras_canvas.into_pixmap();
    let value = PatchImage {
        image: composite_render_image(&pixmap, &fast_surface, device_x, device_y, composite_scale),
        x: device_x / composite_scale,
        y: device_y / composite_scale,
        width: f64::from(width) / composite_scale,
        height: f64::from(height) / composite_scale,
    };
    if interactive {
        DRAG_CACHE.with(|cache| {
            cache.borrow_mut().insert(
                key,
                Entry {
                    patch: value.clone(),
                    frame,
                },
            )
        });
    } else {
        CACHE.with(|cache| {
            cache.borrow_mut().insert(
                key,
                Entry {
                    patch: value.clone(),
                    frame,
                },
            )
        });
    }
    Some(value)
}

#[cfg(test)]
pub fn image(
    keys: &FrameKeys,
    index: usize,
    paint: ScreenshotPaint<'_>,
    beneath: &[ScreenshotPaint<'_>],
    surface: &Surface,
    scale: f64,
) -> Option<PatchImage> {
    let scale = if matches!(paint.annotation(), Annotation::Redact { style, .. } if style == "pixelate")
    {
        1.0
    } else {
        scale
    };
    let key = fingerprint(keys, index, paint, beneath, surface, scale, 0.)?;
    let frame = FRAME.with(|frame| frame.get());
    let cached = CACHE.with(|cache| {
        cache.borrow_mut().get_mut(&key).map(|entry| {
            entry.frame = frame;
            entry.patch.clone()
        })
    });
    if let Some(cached) = cached {
        return Some(cached);
    }

    let patch = patch(paint, beneath, surface, scale)?;
    let value = PatchImage {
        image: render_image(&patch.pixmap),
        x: patch.x,
        y: patch.y,
        width: patch.width,
        height: patch.height,
    };
    CACHE.with(|cache| {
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
