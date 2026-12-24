use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use image::RgbaImage;
use tiny_skia::{Color, Pixmap};

use crate::editor::wallpaper::WallpaperSettings;
use crate::render::canvas::Canvas;
use crate::render::{color, gradient};

use super::PreviewEdgeImage;

const BACKDROP_CACHE_LIMIT: usize = 2;
const BACKDROP_CACHE_MAX_BYTES: usize = 96 * 1024 * 1024;
const LIVE_BACKGROUND_MAX_SIDE: u32 = 1024;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PureBackgroundKey {
    gradient: Option<(String, Vec<String>, u64)>,
    background_image: Option<gradient::ImageSourceKey>,
    blur_bits: u64,
    noise_bits: u64,
    width: u32,
    height: u32,
}

pub(super) struct PureBackgroundCache {
    pub(super) entries: VecDeque<(PureBackgroundKey, Arc<Pixmap>)>,
    pub(super) bytes: usize,
}

impl PureBackgroundCache {
    pub(super) const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
        }
    }

    fn get(&mut self, key: &PureBackgroundKey) -> Option<Arc<Pixmap>> {
        let index = self.entries.iter().position(|(cached, _)| cached == key)?;
        let entry = self.entries.remove(index)?;
        let pixmap = entry.1.clone();
        self.entries.push_front(entry);
        Some(pixmap)
    }

    pub(super) fn insert(&mut self, key: PureBackgroundKey, pixmap: Arc<Pixmap>) {
        self.entries.retain(|(cached, existing)| {
            let keep = cached != &key
                && cached.gradient == key.gradient
                && cached.background_image == key.background_image
                && cached.blur_bits == key.blur_bits
                && cached.width == key.width
                && cached.height == key.height;
            if !keep {
                self.bytes = self.bytes.saturating_sub(existing.data().len());
            }
            keep
        });
        let bytes = pixmap.data().len();
        if bytes > BACKDROP_CACHE_MAX_BYTES {
            return;
        }
        let remaining = BACKDROP_CACHE_MAX_BYTES.saturating_sub(bytes);
        while self.bytes > remaining || self.entries.len() >= BACKDROP_CACHE_LIMIT {
            let Some((_, stale)) = self.entries.pop_back() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(stale.data().len());
        }
        self.bytes += bytes;
        self.entries.push_front((key, pixmap));
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}

static PURE_BACKGROUND_CACHE: Mutex<PureBackgroundCache> = Mutex::new(PureBackgroundCache::new());

pub fn clear_caches() {
    if let Ok(mut cache) = PURE_BACKGROUND_CACHE.lock() {
        cache.clear();
    }
    gradient::clear_image_cache();
}

#[cfg(test)]
pub(crate) fn has_cached_pure_background(wallpaper: &WallpaperSettings) -> bool {
    let key = pure_background_key(wallpaper, 1, 1, wallpaper.noise);
    PURE_BACKGROUND_CACHE.lock().is_ok_and(|cache| {
        cache
            .entries
            .iter()
            .any(|(cached, _)| cached.gradient == key.gradient)
    })
}

pub(super) fn pure_background_key(
    wallpaper: &WallpaperSettings,
    width: u32,
    height: u32,
    noise: f64,
) -> PureBackgroundKey {
    PureBackgroundKey {
        gradient: wallpaper.gradient.as_ref().map(|gradient| {
            (
                gradient.id.clone(),
                gradient.colors.clone(),
                gradient.angle.to_bits(),
            )
        }),
        background_image: wallpaper
            .background_image
            .as_deref()
            .map(gradient::image_source_key),
        blur_bits: wallpaper.background_blur.to_bits(),
        noise_bits: noise.to_bits(),
        width,
        height,
    }
}

fn paint_backdrop_uncached(
    canvas: &mut Canvas,
    wallpaper: &WallpaperSettings,
    width: f32,
    height: f32,
    excluded: Option<(u32, u32, u32, u32)>,
) {
    if wallpaper.has_background() && wallpaper.background_blur > 0.0 {
        let sigma = ((wallpaper.background_blur / 100.0) * 50.0) as f32;
        let expansion = sigma * 2.;
        let blur_padding = u32::try_from(crate::render::blur::box_radius(sigma))
            .unwrap_or(u32::MAX)
            .saturating_mul(3);
        let padding = (expansion.ceil() as u32).max(blur_padding);
        let expanded = padding.checked_mul(2).and_then(|extra| {
            Canvas::new(
                canvas.width().checked_add(extra)?,
                canvas.height().checked_add(extra)?,
            )
        });
        if let Some(mut expanded) = expanded {
            let shift = padding as f32 - expansion;
            expanded.translate(shift, shift);
            paint_background_source_excluding(
                &mut expanded,
                wallpaper,
                width + expansion * 2.,
                height + expansion * 2.,
                None,
            );
            crate::render::blur::blur_transparent(expanded.pixmap_mut(), sigma);
            canvas.draw_pixmap(
                expanded.pixmap().as_ref(),
                -(padding as f32),
                -(padding as f32),
                expanded.width() as f32,
                expanded.height() as f32,
            );
        } else {
            paint_background_source_excluding(canvas, wallpaper, width, height, None);
            crate::render::blur::blur(canvas.pixmap_mut(), sigma);
        }
    } else {
        paint_background_source_excluding(canvas, wallpaper, width, height, excluded);
    }
}

pub(super) fn paint_backdrop(
    canvas: &mut Canvas,
    wallpaper: &WallpaperSettings,
    width: f32,
    height: f32,
) {
    paint_backdrop_excluding(canvas, wallpaper, width, height, None);
}

pub(super) fn paint_backdrop_excluding(
    canvas: &mut Canvas,
    wallpaper: &WallpaperSettings,
    width: f32,
    height: f32,
    excluded: Option<(u32, u32, u32, u32)>,
) {
    let cacheable = wallpaper.has_background()
        && canvas.is_identity_unclipped()
        && (width - canvas.width() as f32).abs() < f32::EPSILON
        && (height - canvas.height() as f32).abs() < f32::EPSILON;
    if !cacheable {
        paint_backdrop_uncached(canvas, wallpaper, width, height, excluded);
        if wallpaper.has_background() {
            gradient::overlay_noise(canvas, width, height, wallpaper.noise, NOISE_SEED);
        }
        return;
    }

    let (pixel_width, pixel_height) = (canvas.width(), canvas.height());
    let final_key = pure_background_key(wallpaper, pixel_width, pixel_height, wallpaper.noise);
    if let Some(cached) = PURE_BACKGROUND_CACHE
        .lock()
        .ok()
        .and_then(|mut cache| cache.get(&final_key))
    {
        canvas
            .pixmap_mut()
            .data_mut()
            .copy_from_slice(cached.data());
        return;
    }

    let has_hole = excluded.is_some() && wallpaper.background_blur <= 0.0;
    if has_hole {
        paint_backdrop_uncached(canvas, wallpaper, width, height, excluded);
        if wallpaper.noise > 0.0 {
            gradient::overlay_noise(canvas, width, height, wallpaper.noise, NOISE_SEED);
        }
        return;
    }

    let base_key = if wallpaper.noise > 0.0 {
        Some(pure_background_key(
            wallpaper,
            pixel_width,
            pixel_height,
            0.0,
        ))
    } else {
        None
    };
    let reused_base = base_key.as_ref().and_then(|key| {
        PURE_BACKGROUND_CACHE
            .lock()
            .ok()
            .and_then(|mut cache| cache.get(key))
    });
    if let Some(cached) = reused_base {
        canvas
            .pixmap_mut()
            .data_mut()
            .copy_from_slice(cached.data());
    } else {
        paint_backdrop_uncached(canvas, wallpaper, width, height, None);
        if let Some(key) = base_key {
            if let Ok(mut cache) = PURE_BACKGROUND_CACHE.lock() {
                cache.insert(key, Arc::new(canvas.pixmap().clone()));
            }
        }
    }

    if wallpaper.noise > 0.0 {
        gradient::overlay_noise(canvas, width, height, wallpaper.noise, NOISE_SEED);
    }
    if let Ok(mut cache) = PURE_BACKGROUND_CACHE.lock() {
        cache.insert(final_key, Arc::new(canvas.pixmap().clone()));
    }
}

fn downscale_preview(pixmap: &Pixmap) -> Option<Arc<gpui::RenderImage>> {
    let max_side = pixmap.width().max(pixmap.height());
    if max_side <= LIVE_BACKGROUND_MAX_SIDE {
        return Some(render_image(pixmap));
    }
    let scale = LIVE_BACKGROUND_MAX_SIDE as f32 / max_side as f32;
    let target_w = ((pixmap.width() as f32 * scale).round() as u32).max(1);
    let target_h = ((pixmap.height() as f32 * scale).round() as u32).max(1);
    let mut scaled = Pixmap::new(target_w, target_h)?;
    scaled.draw_pixmap(
        0,
        0,
        pixmap.as_ref(),
        &tiny_skia::PixmapPaint {
            quality: tiny_skia::FilterQuality::Bilinear,
            ..Default::default()
        },
        tiny_skia::Transform::from_scale(
            target_w as f32 / pixmap.width() as f32,
            target_h as f32 / pixmap.height() as f32,
        ),
        None,
    );
    Some(render_image(&scaled))
}

pub(super) fn live_background_from_cache(
    wallpaper: &WallpaperSettings,
    width: u32,
    height: u32,
) -> Option<Arc<gpui::RenderImage>> {
    if !wallpaper.has_background() {
        return None;
    }
    if wallpaper.background_blur <= 0.0 && wallpaper.noise <= 0.0 {
        if let Some(source) = wallpaper.background_image.as_deref() {
            let image = gradient::load_image_cached(source)?;
            return downscale_preview(image.as_ref());
        }
        if let Some(preset) = wallpaper.gradient.as_ref() {
            if crate::editor::wallpaper_svg::is_preset(&preset.id) || preset.colors.len() <= 2 {
                return None;
            }
        }
    }
    let key = pure_background_key(wallpaper, width.max(1), height.max(1), wallpaper.noise);
    let pixmap = PURE_BACKGROUND_CACHE
        .lock()
        .ok()
        .and_then(|mut cache| cache.get(&key))?;
    downscale_preview(pixmap.as_ref())
}

/// The grain is deterministic so the preview and the exported file agree.
const NOISE_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

#[cfg(test)]
pub(super) fn paint_background_source(
    canvas: &mut Canvas,
    wallpaper: &WallpaperSettings,
    width: f32,
    height: f32,
) {
    paint_background_source_excluding(canvas, wallpaper, width, height, None);
}

pub(super) fn paint_background_source_excluding(
    canvas: &mut Canvas,
    wallpaper: &WallpaperSettings,
    width: f32,
    height: f32,
    excluded: Option<(u32, u32, u32, u32)>,
) {
    if let Some(source) = wallpaper.background_image.as_deref() {
        if let Some(image) = gradient::load_image_cached(source) {
            gradient::fill_image_high_quality_excluding(
                canvas,
                image.as_ref().as_ref(),
                width,
                height,
                excluded,
            );
            return;
        }
    }
    let Some(preset) = wallpaper.gradient.as_ref() else {
        if wallpaper.background_image.is_some() {
            canvas.fill_all(Color::from_rgba8(24, 24, 27, 255));
        }
        return;
    };
    let option = gradient::GradientOption {
        id: preset.id.clone(),
        name: String::new(),
        colors: preset.colors.clone(),
        angle: preset.angle,
    };
    if option.is_renderable() {
        gradient::fill_excluding(canvas, &option, width, height, excluded);
        return;
    }
    let single = preset
        .colors
        .first()
        .map(|value| color::parse_or(value, Color::from_rgba8(24, 24, 27, 255)))
        .unwrap_or(Color::from_rgba8(24, 24, 27, 255));
    canvas.fill_all(single);
}

pub(super) fn unpremultiply_to_bgra(source: &[u8], target: &mut [u8]) {
    for (pixel, output) in source
        .as_chunks::<4>()
        .0
        .iter()
        .zip(target.as_chunks_mut::<4>().0.iter_mut())
    {
        let alpha = pixel[3];
        *output = if alpha == 255 {
            [pixel[2], pixel[1], pixel[0], 255]
        } else if alpha == 0 {
            [0, 0, 0, 0]
        } else {
            let a = u32::from(alpha);
            let half = a / 2;
            [
                ((u32::from(pixel[2]) * 255 + half) / a).min(255) as u8,
                ((u32::from(pixel[1]) * 255 + half) / a).min(255) as u8,
                ((u32::from(pixel[0]) * 255 + half) / a).min(255) as u8,
                alpha,
            ]
        };
    }
}

pub(super) fn to_bgra(source: &Pixmap) -> RgbaImage {
    let width = source.width();
    let height = source.height();
    let mut target = RgbaImage::new(width, height);
    let src = source.data();
    let dst = target.as_mut();
    let workers = crate::render::canvas::strip_workers(width, height);
    if workers > 1 {
        let row_bytes = width as usize * 4;
        let chunk_bytes = (height as usize).div_ceil(workers) * row_bytes;
        std::thread::scope(|scope| {
            for (src_chunk, dst_chunk) in src.chunks(chunk_bytes).zip(dst.chunks_mut(chunk_bytes)) {
                scope.spawn(move || unpremultiply_to_bgra(src_chunk, dst_chunk));
            }
        });
        return target;
    }
    unpremultiply_to_bgra(src, dst);
    target
}

pub(crate) fn render_image(pixmap: &Pixmap) -> std::sync::Arc<gpui::RenderImage> {
    let buffer = to_bgra(pixmap);
    std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![
        image::Frame::new(buffer)
    ]))
}

pub(super) fn preview_edge_image(edge: crate::render::canvas::PreviewEdge) -> PreviewEdgeImage {
    PreviewEdgeImage {
        x: edge.x,
        y: edge.y,
        width: edge.pixels.width(),
        height: edge.pixels.height(),
        inset_x: 0,
        inset_y: 0,
        image: render_image(&edge.pixels),
    }
}

pub(super) fn composite_tiles(
    composite: &Pixmap,
    stage_background: [u8; 3],
    side: u32,
) -> Option<Vec<PreviewEdgeImage>> {
    let mut tiles = Vec::new();
    for y in (0..composite.height()).step_by(side as usize) {
        for x in (0..composite.width()).step_by(side as usize) {
            let right = (x + side).min(composite.width());
            let bottom = (y + side).min(composite.height());
            let overlap = crate::editor::image_tiles::TILE_OVERLAP;
            let source_x = x.saturating_sub(overlap);
            let source_y = y.saturating_sub(overlap);
            let source_right = right.saturating_add(overlap).min(composite.width());
            let source_bottom = bottom.saturating_add(overlap).min(composite.height());
            let mut pixels = composite.clone_rect(tiny_skia::IntRect::from_xywh(
                source_x as i32,
                source_y as i32,
                source_right - source_x,
                source_bottom - source_y,
            )?)?;
            let mut paint = tiny_skia::Paint::default();
            paint.set_color_rgba8(
                stage_background[0],
                stage_background[1],
                stage_background[2],
                255,
            );
            paint.blend_mode = tiny_skia::BlendMode::DestinationOver;
            pixels.fill_rect(
                tiny_skia::Rect::from_xywh(0., 0., pixels.width() as f32, pixels.height() as f32)?,
                &paint,
                tiny_skia::Transform::identity(),
                None,
            );
            tiles.push(PreviewEdgeImage {
                x,
                y,
                width: right - x,
                height: bottom - y,
                inset_x: x - source_x,
                inset_y: y - source_y,
                image: render_image(&pixels),
            });
        }
    }
    Some(tiles)
}
