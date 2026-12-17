use std::sync::Arc;

use image::RgbaImage;
use tiny_skia::{Color, FillRule, Pixmap};

use crate::editor::annotations::Annotation;
use crate::editor::wallpaper::WallpaperSettings;
use crate::render::canvas::{paint_rounded_shadow, rounded_rect_path, Canvas};
use crate::render::color_detection::balance_pixmap;
use crate::render::{annotations as annotation_renderer, color, gradient};

use super::backdrop_cache::{
    composite_tiles, live_background_from_cache, paint_backdrop, preview_edge_image, render_image,
};
use super::layers::{
    balance_crop, compose_framed_layers, compose_layered_wallpaper, compose_wallpaper,
    image_shadow, image_shadow_at_scale,
};
use super::{composites_primary_backdrop, framed_composite_required, PreviewEdgeImage};

pub struct BackdropRender {
    pub backdrop: Arc<gpui::RenderImage>,
    pub preview_edges: Vec<PreviewEdgeImage>,
    pub composite: bool,
    pub live_background: Option<Arc<gpui::RenderImage>>,
}

pub fn backdrop_needs_primary_pixmap(
    wallpaper: &WallpaperSettings,
    layers: &[crate::editor::layers::ImageLayer],
) -> bool {
    composites_primary_backdrop(wallpaper, layers)
        || framed_composite_required(wallpaper, layers)
        || (wallpaper.supports_edge_preview(!layers.is_empty()) && !layers.is_empty())
}

pub(crate) fn preview_backdrop_scale(
    wallpaper: &WallpaperSettings,
    size: (u32, u32),
    layers: &[crate::editor::layers::ImageLayer],
    physical_zoom: f64,
) -> f64 {
    if !composites_primary_backdrop(wallpaper, layers)
        || wallpaper.balance
        || wallpaper.inset > 0.0
        || wallpaper.background_blur > 0.0
        || wallpaper.noise > 0.0
        || crate::render::window_frame::theme(&wallpaper.window_frame.style).is_some()
        || size.0.max(size.1) > 16384
    {
        return 1.0;
    }
    (physical_zoom * 8.0).ceil().clamp(2.0, 8.0) / 8.0
}

/// Renders just the wallpaper backdrop at `width` x `height`, for the editor
/// preview to show behind the image.
#[cfg(test)]
pub fn render_backdrop(
    wallpaper: &WallpaperSettings,
    width: u32,
    height: u32,
    image_width: f64,
    image_height: f64,
    inset_color: Option<String>,
    layers: &[crate::editor::layers::ImageLayer],
    base: Option<&image::DynamicImage>,
    frame_scale: f64,
    stage_background: [u8; 3],
) -> Option<(
    std::sync::Arc<gpui::RenderImage>,
    Vec<PreviewEdgeImage>,
    bool,
)> {
    let rendered = render_backdrop_cached(
        wallpaper,
        width,
        height,
        image_width,
        image_height,
        inset_color,
        layers,
        base,
        None,
        None,
        frame_scale,
        stage_background,
        false,
        1.0,
    )?;
    Some((
        rendered.backdrop,
        rendered.preview_edges,
        rendered.composite,
    ))
}

pub fn render_backdrop_cached(
    wallpaper: &WallpaperSettings,
    width: u32,
    height: u32,
    image_width: f64,
    image_height: f64,
    inset_color: Option<String>,
    layers: &[crate::editor::layers::ImageLayer],
    base: Option<&image::DynamicImage>,
    base_pixmap: Option<(&Pixmap, bool)>,
    precomputed_balance: Option<Option<crate::render::color_detection::ContentBounds>>,
    frame_scale: f64,
    stage_background: [u8; 3],
    include_live_background: bool,
    raster_scale: f64,
) -> Option<BackdropRender> {
    let resolve_balance = |primary: &Pixmap| {
        if !wallpaper.balance {
            return None;
        }
        match precomputed_balance {
            Some(bounds) => bounds,
            None => balance_pixmap(primary.as_ref()),
        }
    };
    let owned_primary;
    if composites_primary_backdrop(wallpaper, layers) {
        let (primary_ref, primary_opaque) = match base_pixmap {
            Some(cached) => cached,
            None => {
                owned_primary = gradient::premultiply_dynamic_image(base?)?;
                (&owned_primary.0, owned_primary.1)
            }
        };
        let cropped =
            resolve_balance(primary_ref).and_then(|bounds| balance_crop(primary_ref, bounds));
        let primary = cropped.as_ref().unwrap_or(primary_ref);
        let composite = compose_wallpaper(
            primary,
            primary_opaque,
            wallpaper,
            frame_scale,
            Some(inset_color),
            false,
            raster_scale,
        );
        let tiles = if composite.width() > 16384 || composite.height() > 16384 {
            composite_tiles(&composite, stage_background, 8192)?
        } else {
            Vec::new()
        };
        let live_background = include_live_background
            .then(|| live_background_from_cache(wallpaper, composite.width(), composite.height()))
            .flatten();
        return Some(BackdropRender {
            backdrop: render_image(&composite),
            preview_edges: tiles,
            composite: true,
            live_background,
        });
    }
    if framed_composite_required(wallpaper, layers) {
        let primary_ref = match base_pixmap {
            Some((pixmap, _)) => pixmap,
            None => {
                owned_primary = gradient::premultiply_dynamic_image(base?)?;
                &owned_primary.0
            }
        };
        let balance = resolve_balance(primary_ref);
        let cropped = balance.and_then(|bounds| balance_crop(primary_ref, bounds));
        let primary = cropped.as_ref().unwrap_or(primary_ref);
        let offset = balance
            .map(|bounds| (bounds.left as f32, bounds.top as f32))
            .unwrap_or_default();
        let composite = compose_framed_layers(
            primary,
            wallpaper,
            layers,
            &[],
            &[],
            frame_scale,
            offset,
            inset_color,
        )?;
        let tiles = if composite.width() > 16384 || composite.height() > 16384 {
            composite_tiles(&composite, stage_background, 8192)?
        } else {
            Vec::new()
        };
        let live_background = include_live_background
            .then(|| live_background_from_cache(wallpaper, composite.width(), composite.height()))
            .flatten();
        return Some(BackdropRender {
            backdrop: render_image(&composite),
            preview_edges: tiles,
            composite: true,
            live_background,
        });
    }
    if wallpaper.supports_edge_preview(!layers.is_empty()) && !layers.is_empty() {
        let primary_ref = match base_pixmap {
            Some((pixmap, _)) => pixmap,
            None => {
                owned_primary = gradient::premultiply_dynamic_image(base?)?;
                &owned_primary.0
            }
        };
        let cropped =
            resolve_balance(primary_ref).and_then(|bounds| balance_crop(primary_ref, bounds));
        let primary = cropped.as_ref().unwrap_or(primary_ref);
        let composite = compose_layered_wallpaper(
            primary,
            wallpaper,
            layers,
            &[],
            &[],
            frame_scale,
            (0.0, 0.0),
        )?;
        let tiles = if composite.width() > 16384 || composite.height() > 16384 {
            composite_tiles(&composite, stage_background, 8192)?
        } else {
            Vec::new()
        };
        let live_background = include_live_background
            .then(|| live_background_from_cache(wallpaper, composite.width(), composite.height()))
            .flatten();
        return Some(BackdropRender {
            backdrop: render_image(&composite),
            preview_edges: tiles,
            composite: true,
            live_background,
        });
    }
    let edge_preview = wallpaper.supports_edge_preview(!layers.is_empty());
    let mut canvas = wallpaper_backdrop(wallpaper, width, height, edge_preview, stage_background)?;
    let live_background = include_live_background
        .then(|| live_background_from_cache(wallpaper, canvas.width(), canvas.height()))
        .flatten();

    if edge_preview && crate::render::window_frame::theme(&wallpaper.window_frame.style).is_none() {
        if let Some(shadow) = image_shadow(wallpaper.shadow) {
            let (_, (offset_x, offset_y, _, _)) = crate::editor::wallpaper::layout(
                wallpaper,
                image_width,
                image_height,
                frame_scale,
                !layers.is_empty(),
            );
            paint_rounded_shadow(
                &mut canvas,
                (
                    offset_x.round() as f32,
                    offset_y.round() as f32,
                    image_width as f32,
                    image_height as f32,
                ),
                wallpaper.corners.max(0.0) as f32,
                shadow,
                Color::TRANSPARENT,
            )?;
        }
    }

    // Attached images are static, so they belong to the backdrop; only the
    // primary capture and its annotations stay live.
    if !layers.is_empty() {
        let (_, (offset_x, offset_y, _, _)) = crate::editor::wallpaper::layout(
            wallpaper,
            image_width,
            image_height,
            frame_scale,
            !layers.is_empty(),
        );
        let layout = crate::editor::layers::compute(
            image_width,
            image_height,
            layers,
            wallpaper.spacing.max(0.0),
        );
        for (id, rect) in &layout.layers {
            let Some(source) = layers
                .iter()
                .find(|layer| &layer.id == id)
                .and_then(|layer| gradient::load_image_cached(&layer.image_url))
            else {
                continue;
            };
            canvas.draw_pixmap(
                source.as_ref().as_ref(),
                (offset_x + rect.x) as f32,
                (offset_y + rect.y) as f32,
                rect.width as f32,
                rect.height as f32,
            );
        }
    }

    // The inset band belongs to the backdrop too; the live canvas draws the
    // image on top of it.
    if let Some(color_value) = inset_color.filter(|_| wallpaper.inset > 0.0) {
        let (_, (offset_x, offset_y, _, _)) = crate::editor::wallpaper::layout(
            wallpaper,
            image_width,
            image_height,
            frame_scale,
            !layers.is_empty(),
        );
        let inset = wallpaper.inset as f32;
        if let Some(path) = rounded_rect_path(
            offset_x.round() as f32 - inset,
            offset_y.round() as f32 - inset,
            image_width as f32 + inset * 2.0,
            image_height as f32 + inset * 2.0,
            wallpaper.corners.max(0.0) as f32,
        ) {
            canvas.save();
            let fill = color::parse_or(&color_value, Color::from_rgba8(255, 255, 255, 255));
            if let Some(shadow) = image_shadow(wallpaper.shadow) {
                if paint_rounded_shadow(
                    &mut canvas,
                    (
                        offset_x.round() as f32 - inset,
                        offset_y.round() as f32 - inset,
                        image_width as f32 + inset * 2.0,
                        image_height as f32 + inset * 2.0,
                    ),
                    wallpaper.corners.max(0.0) as f32,
                    shadow,
                    fill,
                )
                .is_none()
                {
                    canvas.set_shadow(Some(shadow));
                    canvas.fill_path(&path, fill, FillRule::Winding);
                }
            } else {
                canvas.fill_path(&path, fill, FillRule::Winding);
            }
            canvas.restore();
        }
    }

    // The frame's chrome belongs to the backdrop; the live canvas draws the
    // image and its annotations inside it.
    let mut edge_tiles = None;
    if crate::render::window_frame::theme(&wallpaper.window_frame.style).is_some() {
        let (_, (offset_x, offset_y, _, _)) = crate::editor::wallpaper::layout(
            wallpaper,
            image_width,
            image_height,
            frame_scale,
            !layers.is_empty(),
        );
        crate::render::window_frame::render_chrome(
            &mut canvas,
            offset_x.round(),
            offset_y.round(),
            image_width,
            image_height,
            &wallpaper.window_frame.style,
            image_shadow_at_scale(wallpaper.shadow, frame_scale),
            frame_scale,
            0.0,
            None,
            None,
            !edge_preview,
        );
        if edge_preview {
            edge_tiles = crate::render::window_frame::preview_edges(
                canvas.pixmap(),
                offset_x.round(),
                offset_y.round(),
                image_width,
                image_height,
                &wallpaper.window_frame.style,
                frame_scale,
            );
            if edge_tiles.is_none() {
                crate::render::window_frame::render_outline(
                    &mut canvas,
                    offset_x.round(),
                    offset_y.round(),
                    image_width,
                    image_height,
                    &wallpaper.window_frame.style,
                    frame_scale,
                );
            }
        }
    } else if edge_preview {
        let (_, (offset_x, offset_y, _, _)) = crate::editor::wallpaper::layout(
            wallpaper,
            image_width,
            image_height,
            frame_scale,
            !layers.is_empty(),
        );
        edge_tiles = crate::render::canvas::preview_clip_edges(
            canvas.pixmap(),
            offset_x.round(),
            offset_y.round(),
            image_width,
            image_height,
            0.0,
            wallpaper.corners,
            None,
        );
    }
    Some(BackdropRender {
        backdrop: render_image(canvas.pixmap()),
        preview_edges: edge_tiles
            .into_iter()
            .flatten()
            .map(preview_edge_image)
            .collect(),
        composite: false,
        live_background,
    })
}

fn wallpaper_backdrop(
    wallpaper: &WallpaperSettings,
    width: u32,
    height: u32,
    edge_preview: bool,
    stage_background: [u8; 3],
) -> Option<Canvas> {
    let mut canvas = Canvas::new(width.max(1), height.max(1))?;
    if !wallpaper.has_background() {
        canvas.fill_all(Color::from_rgba8(
            stage_background[0],
            stage_background[1],
            stage_background[2],
            255,
        ));
    }
    paint_backdrop(&mut canvas, wallpaper, width as f32, height as f32);
    if edge_preview && wallpaper.has_background() {
        let mut builder = tiny_skia::PathBuilder::new();
        builder.push_rect(tiny_skia::Rect::from_xywh(
            0.0,
            0.0,
            width as f32,
            height as f32,
        )?);
        canvas.fill_path_blended(
            &builder.finish()?,
            Color::from_rgba8(
                stage_background[0],
                stage_background[1],
                stage_background[2],
                255,
            ),
            FillRule::Winding,
            tiny_skia::BlendMode::DestinationOver,
        );
    }
    Some(canvas)
}

#[cfg(target_os = "macos")]
pub fn render_rounded_preview_with_pixmap(
    primary: &Pixmap,
    opaque: bool,
    wallpaper: &WallpaperSettings,
    frame_scale: f64,
) -> Option<std::sync::Arc<gpui::RenderImage>> {
    let composed = compose_wallpaper(primary, opaque, wallpaper, frame_scale, None, false, 1.0);
    Some(render_image(&composed))
}

#[cfg(test)]
pub fn from_dynamic_image(source: &image::DynamicImage) -> Option<Pixmap> {
    gradient::premultiply_dynamic_image(source).map(|(pixmap, _)| pixmap)
}

/// Converts an `image` RGBA buffer into a premultiplied pixmap.
pub fn from_rgba(source: &RgbaImage) -> Option<Pixmap> {
    gradient::premultiply_rgba(source).map(|(pixmap, _)| pixmap)
}

/// Converts a premultiplied pixmap back into straight-alpha RGBA.
pub fn to_rgba(source: &Pixmap) -> RgbaImage {
    let mut target = RgbaImage::new(source.width(), source.height());
    for (pixel, output) in source
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(target.as_chunks_mut::<4>().0.iter_mut())
    {
        *output = straight_alpha(*pixel);
    }
    target
}

pub(super) fn into_rgba(source: Pixmap) -> RgbaImage {
    let (width, height) = (source.width(), source.height());
    let mut pixels = source.take();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        if pixel[3] != 255 {
            *pixel = straight_alpha(*pixel);
        }
    }
    RgbaImage::from_raw(width, height, pixels).expect("pixmap has four bytes per pixel")
}

pub(super) fn straight_alpha([r, g, b, alpha]: [u8; 4]) -> [u8; 4] {
    match alpha {
        0 => [0, 0, 0, 0],
        255 => [r, g, b, alpha],
        _ => {
            let alpha_u32 = u32::from(alpha);
            let channel =
                |value| ((u32::from(value) * 255 + alpha_u32 / 2) / alpha_u32).min(255) as u8;
            [channel(r), channel(g), channel(b), alpha]
        }
    }
}

/// Applies a redaction to a standalone RGBA region. The editor uses this to
/// rasterize the patch it shows under a committed redaction, so the preview
/// pixels are the ones the export writes.
pub fn redact_region(
    canvas: &mut RgbaImage,
    rect: (i64, i64, i64, i64),
    style: &str,
    intensity: f64,
    native_scale: f64,
) {
    let (x, y, width, height) = rect;
    let Some(pixmap) = from_rgba(canvas) else {
        return;
    };
    let mut surface = Canvas::from_pixmap(pixmap);
    annotation_renderer::draw_screenshot(
        &mut surface,
        &Annotation::Redact {
            id: String::new(),
            x: x as f64,
            y: y as f64,
            width: width as f64,
            height: height as f64,
            style: style.to_string(),
            intensity,
        },
        native_scale,
    );
    *canvas = into_rgba(surface.into_pixmap());
}
