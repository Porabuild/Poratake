//! Export composition for the image editor. Annotations go through the shared
//! rasterizer in `crate::render`, the same one the video editor composites
//! with, so a saved or copied image matches the editor preview.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use image::RgbaImage;
use tiny_skia::{Color, FillRule, Pixmap};

use crate::editor::annotations::Annotation;
use crate::editor::wallpaper::WallpaperSettings;
use crate::render::canvas::{paint_rounded_shadow, rounded_rect_path, Canvas, Shadow};
use crate::render::color_detection::balance_pixmap;
use crate::render::{annotations as annotation_renderer, color, gradient};

#[cfg(any(test, feature = "parity"))]
pub use crate::render::color_detection::balance_rgba as balance_bounds;

#[derive(Clone)]
pub struct PreviewEdgeImage {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub inset_x: u32,
    pub inset_y: u32,
    pub image: std::sync::Arc<gpui::RenderImage>,
}

pub fn composites_wallpaper_effects(
    wallpaper: &WallpaperSettings,
    layers: &[crate::editor::layers::ImageLayer],
) -> bool {
    layers.is_empty()
        && !wallpaper.balance
        && (wallpaper.shadow > 0.0
            || crate::render::window_frame::theme(&wallpaper.window_frame.style).is_some()
            || (wallpaper.inset > 0.0 && wallpaper.corners > 0.0))
}

pub fn composites_primary_backdrop(
    wallpaper: &WallpaperSettings,
    layers: &[crate::editor::layers::ImageLayer],
) -> bool {
    layers.is_empty()
        && wallpaper.is_active(false)
        && ((!wallpaper.balance
            && (composites_wallpaper_effects(wallpaper, layers)
                || (wallpaper.corners <= 0.0
                    && wallpaper.shadow <= 0.0
                    && crate::render::window_frame::theme(&wallpaper.window_frame.style)
                        .is_none())))
            || (wallpaper.balance
                && crate::render::window_frame::theme(&wallpaper.window_frame.style).is_none()
                && (wallpaper.corners > 0.0 || wallpaper.shadow > 0.0)))
}

fn framed_composite_required(
    wallpaper: &WallpaperSettings,
    layers: &[crate::editor::layers::ImageLayer],
) -> bool {
    crate::render::window_frame::theme(&wallpaper.window_frame.style).is_some()
        && (!layers.is_empty() || (wallpaper.balance && wallpaper.inset > 0.0))
}

/// Renders the base image plus every annotation into a fresh RGBA buffer at
/// natural size, on its wallpaper backdrop when one is set.
pub fn compose(
    base: Option<&image::DynamicImage>,
    width: u32,
    height: u32,
    annotations: &[Annotation],
    wallpaper: &WallpaperSettings,
    frame_scale: f64,
) -> RgbaImage {
    compose_with_layers(
        base,
        width,
        height,
        annotations,
        wallpaper,
        &[],
        frame_scale,
    )
}

/// The full composition, including any images attached to the capture's edges.
pub fn compose_with_layers(
    base: Option<&image::DynamicImage>,
    width: u32,
    height: u32,
    annotations: &[Annotation],
    wallpaper: &WallpaperSettings,
    layers: &[crate::editor::layers::ImageLayer],
    frame_scale: f64,
) -> RgbaImage {
    compose_base(
        base.map(CompositionBase::Decoded),
        width,
        height,
        annotations,
        wallpaper,
        layers,
        frame_scale,
    )
}

pub(crate) enum CompositionBase<'a> {
    Decoded(&'a image::DynamicImage),
    Editor(&'a crate::editor::base_image::BaseImage),
}

pub(crate) fn compose_base(
    base: Option<CompositionBase<'_>>,
    width: u32,
    height: u32,
    annotations: &[Annotation],
    wallpaper: &WallpaperSettings,
    layers: &[crate::editor::layers::ImageLayer],
    frame_scale: f64,
) -> RgbaImage {
    let (width, height) = match base.as_ref() {
        Some(CompositionBase::Decoded(image)) => (image.width().max(1), image.height().max(1)),
        Some(CompositionBase::Editor(image)) => (image.width().max(1), image.height().max(1)),
        None => (width.max(1), height.max(1)),
    };

    let primary = match base.as_ref() {
        Some(CompositionBase::Decoded(image)) => gradient::premultiply_dynamic_image(image),
        Some(CompositionBase::Editor(image)) => image.premultiplied(),
        None => Pixmap::new(width, height).map(|pixmap| (pixmap, false)),
    };
    let Some((mut annotated, mut annotated_opaque)) = primary else {
        return RgbaImage::new(width, height);
    };
    let mut canvas = Canvas::from_pixmap(annotated);
    let original_balance = wallpaper
        .balance
        .then(|| balance_pixmap(canvas.pixmap().as_ref()))
        .flatten();
    let original_inset_color = layers.is_empty().then(|| {
        (wallpaper.inset > 0.0)
            .then(|| {
                crate::render::color_detection::dominant_inset_color(
                    canvas.pixmap().as_ref(),
                    original_balance.unwrap_or_default(),
                )
            })
            .flatten()
    });
    if framed_composite_required(wallpaper, layers) {
        let cropped = original_balance.and_then(|bounds| balance_crop(canvas.pixmap(), bounds));
        let primary = cropped.as_ref().unwrap_or(canvas.pixmap());
        let offset = original_balance
            .map(|bounds| (bounds.left as f32, bounds.top as f32))
            .unwrap_or_default();
        if let Some(composed) = compose_framed_layers(
            primary,
            wallpaper,
            layers,
            annotations,
            frame_scale,
            offset,
            original_inset_color.clone().flatten(),
        ) {
            return into_rgba(composed);
        }
    }
    let layered_wallpaper = if !layers.is_empty() && wallpaper.supports_edge_preview(true) {
        let cropped = original_balance.and_then(|bounds| balance_crop(canvas.pixmap(), bounds));
        let primary = cropped.as_ref().unwrap_or(canvas.pixmap());
        let offset = original_balance
            .map(|bounds| (bounds.left as f32, bounds.top as f32))
            .unwrap_or_default();
        compose_layered_wallpaper(primary, wallpaper, layers, annotations, frame_scale, offset)
    } else {
        None
    };
    if let Some(composed) = layered_wallpaper {
        return into_rgba(composed);
    }

    let composited_primary = base.is_some() && composites_primary_backdrop(wallpaper, layers);
    if !composited_primary {
        annotation_renderer::draw_all_screenshot(&mut canvas, annotations, frame_scale);
        if !annotations.is_empty() {
            annotated_opaque = false;
        }
    }
    annotated = canvas.into_pixmap();

    // Attached images sit around the annotated capture, before the wallpaper
    // frames the whole group.
    if !layers.is_empty() {
        if let Some(combined) = compose_layers(&annotated, layers, wallpaper.spacing.max(0.0)) {
            annotated = combined;
            annotated_opaque = false;
        }
    }

    if !wallpaper.is_active(!layers.is_empty()) {
        return into_rgba(annotated);
    }

    // `balance` trims the uniform border away before the image is placed, so
    // the content sits centred inside the wallpaper rather than the artwork.
    if wallpaper.balance {
        let bounds = if layers.is_empty() {
            original_balance
        } else {
            balance_pixmap(annotated.as_ref())
        };
        if let Some(cropped) = bounds.and_then(|bounds| balance_crop(&annotated, bounds)) {
            annotated = cropped;
        }
    }
    let composed = compose_wallpaper(
        &annotated,
        annotated_opaque,
        wallpaper,
        frame_scale,
        original_inset_color,
        !layers.is_empty(),
        1.0,
    );
    if !composited_primary {
        return into_rgba(composed);
    }
    let (_, (offset_x, offset_y, _, _)) = crate::editor::wallpaper::layout(
        wallpaper,
        annotated.width() as f64,
        annotated.height() as f64,
        frame_scale,
        false,
    );
    let mut canvas = Canvas::from_pixmap(composed);
    let title_bar =
        crate::render::window_frame::title_bar_height(&wallpaper.window_frame.style, frame_scale);
    let crop = original_balance.unwrap_or_default();
    canvas.translate(
        offset_x.round() as f32 - crop.left as f32,
        (offset_y.round() + title_bar) as f32 - crop.top as f32,
    );
    annotation_renderer::draw_all_screenshot(&mut canvas, annotations, frame_scale);
    into_rgba(canvas.into_pixmap())
}

/// Lays the primary image and its attached layers out on one surface.
fn compose_layers(
    primary: &Pixmap,
    layers: &[crate::editor::layers::ImageLayer],
    spacing: f64,
) -> Option<Pixmap> {
    use crate::editor::layers;

    let layout = layers::compute(
        primary.width() as f64,
        primary.height() as f64,
        layers,
        spacing,
    );
    let mut canvas = Canvas::new(
        layout.width.round().max(1.0) as u32,
        layout.height.round().max(1.0) as u32,
    )?;

    canvas.draw_pixmap(
        primary.as_ref(),
        layout.primary.x as f32,
        layout.primary.y as f32,
        layout.primary.width as f32,
        layout.primary.height as f32,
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
            rect.x as f32,
            rect.y as f32,
            rect.width as f32,
            rect.height as f32,
        );
    }

    Some(canvas.into_pixmap())
}

fn blit_opaque_aligned(canvas: &mut Canvas, image: tiny_skia::PixmapRef<'_>, x: u32, y: u32) {
    let canvas_width = canvas.width() as usize;
    let canvas_height = canvas.height() as usize;
    let img_width = image.width() as usize;
    let img_height = image.height() as usize;
    let x = x as usize;
    let y = y as usize;
    if x >= canvas_width || y >= canvas_height {
        return;
    }
    let copy_w = img_width.min(canvas_width - x);
    let copy_h = img_height.min(canvas_height - y);
    let row_bytes = copy_w * 4;
    let src_stride = img_width * 4;
    let dst_stride = canvas_width * 4;
    let src = image.data();
    let dst = canvas.pixmap_mut().data_mut();
    for row in 0..copy_h {
        let src_off = row * src_stride;
        let dst_off = (y + row) * dst_stride + x * 4;
        dst[dst_off..dst_off + row_bytes].copy_from_slice(&src[src_off..src_off + row_bytes]);
    }
}

fn paint_shadow_only(
    canvas: &mut Canvas,
    path: &tiny_skia::Path,
    rect: (f32, f32, f32, f32),
    radius: f32,
    shadow: Option<Shadow>,
) {
    let Some(shadow) = shadow else {
        return;
    };
    if paint_rounded_shadow(canvas, rect, radius, shadow, Color::TRANSPARENT).is_none() {
        canvas.set_shadow(Some(shadow));
        canvas.fill_path(path, Color::TRANSPARENT, FillRule::Winding);
        canvas.set_shadow(None);
    }
}

fn draw_unframed_image(
    canvas: &mut Canvas,
    image: tiny_skia::PixmapRef<'_>,
    rect: (f32, f32, f32, f32),
    radius: f32,
    shadow: Option<Shadow>,
    is_opaque: bool,
) {
    let (x, y, width, height) = rect;
    let Some(path) = rounded_rect_path(x, y, width, height, radius) else {
        return;
    };
    canvas.save();
    paint_shadow_only(canvas, &path, rect, radius, shadow);
    if radius > 0.0 {
        canvas.clip_path(&path, FillRule::Winding);
        canvas.draw_pixmap(image, x, y, width, height);
    } else if is_opaque
        && canvas.transform().is_identity()
        && canvas.global_alpha() >= 1.0
        && x >= 0.0
        && y >= 0.0
        && x.fract() == 0.0
        && y.fract() == 0.0
        && width == image.width() as f32
        && height == image.height() as f32
    {
        blit_opaque_aligned(canvas, image, x as u32, y as u32);
    } else {
        canvas.draw_pixmap(image, x, y, width, height);
    }
    canvas.restore();
}

fn draw_inset_image(
    canvas: &mut Canvas,
    image: tiny_skia::PixmapRef<'_>,
    rect: (f32, f32, f32, f32),
    radius: f32,
    shadow: Option<Shadow>,
    inset: f32,
    inset_color: Option<&str>,
) {
    if inset <= 0.0 {
        draw_unframed_image(canvas, image, rect, radius, shadow, false);
        return;
    }
    let (x, y, width, height) = rect;
    let Some(path) = rounded_rect_path(x, y, width, height, radius) else {
        return;
    };
    let content_width = (width - inset * 2.0).max(0.0);
    let content_height = (height - inset * 2.0).max(0.0);
    let fill = inset_color.map(|value| color::parse_or(value, Color::WHITE));
    canvas.save();
    if let Some(fill) = fill {
        if radius > inset {
            if let Some(mut framed) =
                Canvas::new(width.ceil().max(1.0) as u32, height.ceil().max(1.0) as u32)
            {
                framed.fill_all(fill);
                framed.draw_pixmap(image, inset, inset, content_width, content_height);
                paint_shadow_only(canvas, &path, rect, radius, shadow);
                canvas.clip_path(&path, FillRule::Winding);
                canvas.draw_pixmap(
                    framed.pixmap().as_ref(),
                    x,
                    y,
                    framed.width() as f32,
                    framed.height() as f32,
                );
                canvas.restore();
                return;
            }
        }
        if shadow
            .is_none_or(|shadow| paint_rounded_shadow(canvas, rect, radius, shadow, fill).is_none())
        {
            canvas.set_shadow(shadow);
            canvas.fill_path(&path, fill, FillRule::Winding);
            canvas.set_shadow(None);
        }
    } else {
        paint_shadow_only(canvas, &path, rect, radius, shadow);
    }
    canvas.clip_path(&path, FillRule::Winding);
    canvas.draw_pixmap(image, x + inset, y + inset, content_width, content_height);
    canvas.restore();
}

fn draw_inset_layer(
    canvas: &mut Canvas,
    image: tiny_skia::PixmapRef<'_>,
    rect: (f32, f32, f32, f32),
    radius: f32,
    shadow: Option<Shadow>,
    inset: f32,
) {
    let inset_color = (inset > 0.0)
        .then(|| {
            crate::render::color_detection::dominant_inset_color(
                image,
                crate::render::color_detection::ContentBounds::default(),
            )
        })
        .flatten();
    draw_inset_image(
        canvas,
        image,
        rect,
        radius,
        shadow,
        inset,
        inset_color.as_deref(),
    );
}

fn compose_layered_wallpaper(
    primary: &Pixmap,
    wallpaper: &WallpaperSettings,
    layers: &[crate::editor::layers::ImageLayer],
    annotations: &[Annotation],
    frame_scale: f64,
    crop_offset: (f32, f32),
) -> Option<Pixmap> {
    let inset = wallpaper.layer_inset(true);
    let layout = crate::editor::layers::compute_with_inset(
        f64::from(primary.width()),
        f64::from(primary.height()),
        layers,
        wallpaper.spacing.max(0.0),
        inset,
    );
    let ((width, height), (offset_x, offset_y, _, _)) =
        crate::editor::wallpaper::layout(wallpaper, layout.width, layout.height, frame_scale, true);
    let (width, height) = (
        width.round().max(1.0) as u32,
        height.round().max(1.0) as u32,
    );
    let mut canvas = Canvas::new(width, height)?;
    paint_backdrop(&mut canvas, wallpaper, width as f32, height as f32);
    let radius = wallpaper.corners.max(0.0) as f32;
    let shadow = image_shadow(wallpaper.shadow);
    let rect = |rect: crate::editor::layers::LayerRect| {
        (
            (offset_x.round() + rect.x) as f32,
            (offset_y.round() + rect.y) as f32,
            rect.width as f32,
            rect.height as f32,
        )
    };
    let primary_rect = rect(layout.primary);
    draw_inset_layer(
        &mut canvas,
        primary.as_ref(),
        primary_rect,
        radius,
        shadow,
        inset as f32,
    );
    for (id, layer_rect) in layout.layers {
        let Some(source) = layers
            .iter()
            .find(|layer| layer.id == id)
            .and_then(|layer| gradient::load_image_cached(&layer.image_url))
        else {
            continue;
        };
        draw_inset_layer(
            &mut canvas,
            source.as_ref().as_ref(),
            rect(layer_rect),
            radius,
            shadow,
            inset as f32,
        );
    }
    canvas.translate(
        primary_rect.0 + inset as f32 - crop_offset.0,
        primary_rect.1 + inset as f32 - crop_offset.1,
    );
    annotation_renderer::draw_all_screenshot(&mut canvas, annotations, frame_scale);
    Some(canvas.into_pixmap())
}

fn compose_framed_layers(
    primary: &Pixmap,
    wallpaper: &WallpaperSettings,
    layers: &[crate::editor::layers::ImageLayer],
    annotations: &[Annotation],
    frame_scale: f64,
    crop_offset: (f32, f32),
    primary_inset_color: Option<String>,
) -> Option<Pixmap> {
    let inset = wallpaper.inset.max(0.0);
    let title_bar =
        crate::render::window_frame::title_bar_height(&wallpaper.window_frame.style, frame_scale);
    let layout = crate::editor::layers::compute_with_title_bar(
        f64::from(primary.width()),
        f64::from(primary.height()),
        layers,
        wallpaper.spacing.max(0.0),
        inset,
        title_bar,
    );
    let ((width, height), (offset_x, offset_y, _, _)) =
        crate::editor::wallpaper::layout(wallpaper, layout.width, layout.height, frame_scale, true);
    let (offset_x, offset_y) = if layers.is_empty() {
        (offset_x.round(), offset_y.round())
    } else {
        crate::editor::wallpaper::centered_raster_offset((width, height), (offset_x, offset_y))
    };
    let (width, height) = (
        width.round().max(1.0) as u32,
        height.round().max(1.0) as u32,
    );
    let mut canvas = Canvas::new(width, height)?;
    paint_backdrop(&mut canvas, wallpaper, width as f32, height as f32);

    let primary_inset_color = primary_inset_color.or_else(|| {
        (inset > 0.0).then(|| {
            crate::render::color_detection::dominant_inset_color(
                primary.as_ref(),
                crate::render::color_detection::ContentBounds::default(),
            )
        })?
    });
    let render_layer = |canvas: &mut Canvas,
                        image: tiny_skia::PixmapRef<'_>,
                        rect: crate::editor::layers::LayerRect,
                        inset_color: Option<&str>| {
        let content_width = (rect.width - inset * 2.0).max(0.0);
        let content_height = (rect.height - title_bar - inset * 2.0).max(0.0);
        crate::render::window_frame::render(
            canvas,
            image,
            offset_x + rect.x,
            offset_y + rect.y,
            content_width,
            content_height,
            &wallpaper.window_frame.style,
            image_shadow_at_scale(wallpaper.shadow, frame_scale),
            frame_scale,
            inset,
            inset_color,
        );
    };
    render_layer(
        &mut canvas,
        primary.as_ref(),
        layout.primary,
        primary_inset_color.as_deref(),
    );
    for (id, rect) in layout.layers {
        let Some(image) = layers
            .iter()
            .find(|layer| layer.id == id)
            .and_then(|layer| gradient::load_image_cached(&layer.image_url))
        else {
            continue;
        };
        let inset_color = if inset > 0.0 {
            crate::render::color_detection::dominant_inset_color(
                image.as_ref().as_ref(),
                crate::render::color_detection::ContentBounds::default(),
            )
        } else {
            None
        };
        render_layer(
            &mut canvas,
            image.as_ref().as_ref(),
            rect,
            inset_color.as_deref(),
        );
    }
    canvas.translate(
        (offset_x + layout.primary.x + inset) as f32 - crop_offset.0,
        (offset_y + layout.primary.y + title_bar + inset) as f32 - crop_offset.1,
    );
    annotation_renderer::draw_all_screenshot(&mut canvas, annotations, frame_scale);
    Some(canvas.into_pixmap())
}

/// Crops the uniform margin the balance option removes, or `None` when there
/// is nothing to trim.
fn balance_crop(
    image: &Pixmap,
    bounds: crate::render::color_detection::ContentBounds,
) -> Option<Pixmap> {
    let width = image.width().checked_sub(bounds.left + bounds.right)?;
    let height = image.height().checked_sub(bounds.top + bounds.bottom)?;
    if width == 0 || height == 0 {
        return None;
    }

    let mut cropped = Pixmap::new(width, height)?;
    let source = image.data();
    let target = cropped.data_mut();
    for row in 0..height {
        let from = (((row + bounds.top) * image.width() + bounds.left) * 4) as usize;
        let to = (row * width * 4) as usize;
        let span = (width * 4) as usize;
        target[to..to + span].copy_from_slice(&source[from..from + span]);
    }
    Some(cropped)
}

fn opaque_occluded_rect(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    canvas_width: u32,
    canvas_height: u32,
) -> Option<(u32, u32, u32, u32)> {
    let margin = if radius > 0.0 { radius.ceil() } else { 0.0 };
    let left = (x + margin).ceil().max(0.0) as u32;
    let top = (y + margin).ceil().max(0.0) as u32;
    let right = ((x + width - margin).floor().max(0.0) as u32).min(canvas_width);
    let bottom = ((y + height - margin).floor().max(0.0) as u32).min(canvas_height);
    if right <= left || bottom <= top {
        return None;
    }
    Some((left, top, right - left, bottom - top))
}

fn compose_wallpaper(
    image: &Pixmap,
    image_opaque: bool,
    wallpaper: &WallpaperSettings,
    frame_scale: f64,
    original_inset_color: Option<Option<String>>,
    has_layers: bool,
    raster_scale: f64,
) -> Pixmap {
    let (image_width, image_height) = (image.width() as f64, image.height() as f64);
    let ((canvas_width, canvas_height), (offset_x, offset_y, _, _)) =
        crate::editor::wallpaper::layout(
            wallpaper,
            image_width,
            image_height,
            frame_scale,
            has_layers,
        );
    let (canvas_width, canvas_height) = (
        (canvas_width.round() * raster_scale).round().max(1.0) as u32,
        (canvas_height.round() * raster_scale).round().max(1.0) as u32,
    );

    let Some(mut canvas) = Canvas::new(canvas_width, canvas_height) else {
        return image.clone();
    };

    let radius = (wallpaper.corners.max(0.0) * raster_scale) as f32;
    let (offset_x, offset_y) = (
        (offset_x.round() * raster_scale) as f32,
        (offset_y.round() * raster_scale) as f32,
    );
    let (image_width, image_height) = (image_width * raster_scale, image_height * raster_scale);

    // An inset lays the image on a band of its own dominant border colour, so
    // a screenshot with a light background does not float on the wallpaper.
    let inset = wallpaper.inset.max(0.0) as f32;
    let inset_color = (inset > 0.0)
        .then(|| {
            original_inset_color.unwrap_or_else(|| {
                crate::render::color_detection::dominant_inset_color(
                    image.as_ref(),
                    crate::render::color_detection::ContentBounds::default(),
                )
            })
        })
        .flatten();

    let is_framed = crate::render::window_frame::theme(&wallpaper.window_frame.style).is_some();
    let occluded =
        if image_opaque && !is_framed && wallpaper.background_blur <= 0.0 && wallpaper.noise <= 0.0
        {
            if inset_color.is_some() {
                opaque_occluded_rect(
                    offset_x - inset,
                    offset_y - inset,
                    image_width as f32 + inset * 2.0,
                    image_height as f32 + inset * 2.0,
                    radius,
                    canvas_width,
                    canvas_height,
                )
            } else {
                opaque_occluded_rect(
                    offset_x,
                    offset_y,
                    image_width as f32,
                    image_height as f32,
                    radius,
                    canvas_width,
                    canvas_height,
                )
            }
        } else {
            None
        };

    paint_backdrop_excluding(
        &mut canvas,
        wallpaper,
        canvas_width as f32,
        canvas_height as f32,
        occluded,
    );

    // A window frame replaces the plain rounded rect with its own chrome.
    if is_framed {
        let frame_inset = if !has_layers && !wallpaper.balance {
            inset
        } else {
            0.0
        };
        crate::render::window_frame::render(
            &mut canvas,
            image.as_ref(),
            f64::from(offset_x - frame_inset),
            f64::from(offset_y - frame_inset),
            image_width,
            image_height,
            &wallpaper.window_frame.style,
            image_shadow_at_scale(wallpaper.shadow, frame_scale),
            frame_scale,
            f64::from(frame_inset),
            inset_color.as_deref(),
        );
        return canvas.into_pixmap();
    }

    if inset_color.is_none() {
        draw_unframed_image(
            &mut canvas,
            image.as_ref(),
            (offset_x, offset_y, image_width as f32, image_height as f32),
            radius,
            image_shadow_at_scale(wallpaper.shadow, raster_scale),
            image_opaque,
        );
        return canvas.into_pixmap();
    }

    draw_inset_image(
        &mut canvas,
        image.as_ref(),
        (
            offset_x - inset,
            offset_y - inset,
            image_width as f32 + inset * 2.0,
            image_height as f32 + inset * 2.0,
        ),
        radius,
        image_shadow(wallpaper.shadow),
        inset,
        inset_color.as_deref(),
    );

    canvas.into_pixmap()
}

pub fn image_shadow(shadow: f64) -> Option<Shadow> {
    if shadow <= 0.0 {
        return None;
    }
    let alpha = (0.2 + (shadow / 100.0) * 0.3).clamp(0.0, 1.0) as f32;
    Some(Shadow {
        color: color::with_alpha(Color::from_rgba8(0, 0, 0, 255), alpha),
        blur: ((shadow / 100.0) * 50.0) as f32,
        offset_x: 0.0,
        offset_y: ((shadow / 100.0) * 15.0) as f32,
    })
}

fn image_shadow_at_scale(shadow: f64, scale: f64) -> Option<Shadow> {
    image_shadow(shadow).map(|mut shadow| {
        shadow.blur *= scale as f32;
        shadow.offset_y *= scale as f32;
        shadow
    })
}

const BACKDROP_CACHE_LIMIT: usize = 2;
const BACKDROP_CACHE_MAX_BYTES: usize = 24 * 1024 * 1024;
const LIVE_BACKGROUND_MAX_SIDE: u32 = 1024;

#[derive(Clone, PartialEq, Eq)]
struct PureBackgroundKey {
    gradient: Option<(String, Vec<String>, u64)>,
    background_image: Option<gradient::ImageSourceKey>,
    blur_bits: u64,
    noise_bits: u64,
    width: u32,
    height: u32,
}

struct PureBackgroundCache {
    entries: VecDeque<(PureBackgroundKey, Arc<Pixmap>)>,
    bytes: usize,
}

impl PureBackgroundCache {
    const fn new() -> Self {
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

    fn insert(&mut self, key: PureBackgroundKey, pixmap: Arc<Pixmap>) {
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

    fn clear(&mut self) {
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

fn pure_background_key(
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

fn paint_backdrop(canvas: &mut Canvas, wallpaper: &WallpaperSettings, width: f32, height: f32) {
    paint_backdrop_excluding(canvas, wallpaper, width, height, None);
}

fn paint_backdrop_excluding(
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

fn live_background_from_cache(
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
fn paint_background_source(
    canvas: &mut Canvas,
    wallpaper: &WallpaperSettings,
    width: f32,
    height: f32,
) {
    paint_background_source_excluding(canvas, wallpaper, width, height, None);
}

fn paint_background_source_excluding(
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

fn unpremultiply_to_bgra(source: &[u8], target: &mut [u8]) {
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

fn to_bgra(source: &Pixmap) -> RgbaImage {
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

fn preview_edge_image(edge: crate::render::canvas::PreviewEdge) -> PreviewEdgeImage {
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

fn composite_tiles(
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
#[allow(clippy::too_many_arguments)]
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

#[allow(clippy::too_many_arguments)]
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
        let composite =
            compose_layered_wallpaper(primary, wallpaper, layers, &[], frame_scale, (0.0, 0.0))?;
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

fn into_rgba(source: Pixmap) -> RgbaImage {
    let (width, height) = (source.width(), source.height());
    let mut pixels = source.take();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        if pixel[3] != 255 {
            *pixel = straight_alpha(*pixel);
        }
    }
    RgbaImage::from_raw(width, height, pixels).expect("pixmap has four bytes per pixel")
}

fn straight_alpha([r, g, b, alpha]: [u8; 4]) -> [u8; 4] {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::wallpaper::preset;

    #[test]
    fn pure_background_cache_evicts_stale_sizes_on_resize() {
        let mut cache = PureBackgroundCache::new();
        let settings = WallpaperSettings {
            gradient: preset("crimson-wave"),
            ..Default::default()
        };
        for step in 0..30u32 {
            let width = 64 + step * 2;
            let height = 48 + step * 2;
            let key = pure_background_key(&settings, width, height, 0.0);
            let pixmap = Arc::new(Pixmap::new(width, height).unwrap());
            cache.insert(key, pixmap);
            assert_eq!(cache.entries.len(), 1);
            assert_eq!(cache.bytes, (width * height * 4) as usize);
        }
        let noise_key = pure_background_key(&settings, 122, 106, 40.0);
        cache.insert(noise_key, Arc::new(Pixmap::new(122, 106).unwrap()));
        assert_eq!(cache.entries.len(), 2);
        cache.clear();
        assert_eq!(cache.entries.len(), 0);
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn blurred_translucent_background_keeps_its_alpha() {
        for alpha in [0, 64, 128, 255] {
            let settings = WallpaperSettings {
                gradient: Some(crate::editor::wallpaper::GradientOption {
                    id: "test".into(),
                    colors: vec![format!("#204060{alpha:02x}"), format!("#e0c080{alpha:02x}")],
                    angle: 0.,
                }),
                background_blur: 40.,
                ..Default::default()
            };
            let mut canvas = Canvas::new(64, 64).unwrap();
            paint_backdrop(&mut canvas, &settings, 64., 64.);
            assert!(canvas
                .pixmap()
                .pixels()
                .iter()
                .all(|pixel| pixel.alpha() <= alpha));
            assert_eq!(canvas.pixmap().pixel(32, 32).unwrap().alpha(), alpha);
            if alpha == 128 {
                let mut sharp = Canvas::new(64, 64).unwrap();
                let mut unblurred_settings = settings.clone();
                unblurred_settings.background_blur = 0.;
                paint_backdrop(&mut sharp, &unblurred_settings, 64., 64.);
                assert_ne!(canvas.pixmap().data(), sharp.pixmap().data());
            }
        }
    }

    #[test]
    fn blurred_image_background_uses_expanded_cover_geometry() {
        use base64::Engine;

        let source = RgbaImage::from_fn(64, 48, |x, y| {
            let shade = if (x / 16 + y / 16) % 2 == 0 { 0 } else { 255 };
            image::Rgba([shade, shade, shade, 255])
        });
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(source)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let settings = WallpaperSettings {
            background_image: Some(format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes.into_inner())
            )),
            background_blur: 40.,
            ..Default::default()
        };
        let mut canvas = Canvas::new(320, 180).unwrap();
        paint_backdrop(&mut canvas, &settings, 320., 180.);
        for (x, y, expected) in [(40, 0, 47), (80, 0, 210), (40, 90, 210), (80, 90, 42)] {
            let actual = canvas.pixmap().pixel(x, y).unwrap().red();
            assert!(
                actual.abs_diff(expected) <= 8,
                "{x},{y}: {actual} vs {expected}"
            );
        }
    }

    #[test]
    fn image_wallpaper_scaling_matches_high_quality_canvas_samples() {
        use base64::Engine;

        let source = RgbaImage::from_fn(64, 48, |x, y| {
            image::Rgba([
                ((x * 37 + y * 3) % 256) as u8,
                ((y * 53 + x * 5) % 256) as u8,
                ((x * 11 + y * 7) % 256) as u8,
                ((x * 19 + y * 17) % 256) as u8,
            ])
        });
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(source)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let settings = WallpaperSettings {
            background_image: Some(format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes.into_inner())
            )),
            ..Default::default()
        };
        let mut canvas = Canvas::new(320, 180).unwrap();
        canvas.translate(-40., -40.);
        paint_background_source(&mut canvas, &settings, 400., 260.);
        let output = to_rgba(canvas.pixmap());
        for (x, y, expected) in [
            (40, 0, [240, 34, 202, 135]),
            (100, 30, [89, 84, 84, 143]),
            (160, 90, [222, 131, 98, 244]),
            (120, 120, [200, 94, 219, 193]),
        ] {
            let actual = output.get_pixel(x, y).0;
            assert!(
                actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 4),
                "{x},{y}: {actual:?} vs {expected:?}"
            );
        }
    }

    #[test]
    fn source_canvas_matches_drawing_onto_an_empty_canvas() {
        let (width, height) = (256, 64);
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([(x * 37) as u8, (y * 51) as u8, (x ^ y) as u8, x as u8])
        }));
        let source = from_dynamic_image(&base).unwrap();
        let annotation = Annotation::Rectangle {
            id: "overlay".into(),
            x: 72.5,
            y: 14.25,
            width: 108.5,
            height: 25.25,
            stroke: "#da243b".into(),
            stroke_width: 2.0,
            fill: Some("#2a859b80".into()),
        };
        for annotations in [&[][..], std::slice::from_ref(&annotation)] {
            let mut previous = Canvas::new(width, height).unwrap();
            previous.draw_pixmap(source.as_ref(), 0.0, 0.0, width as f32, height as f32);
            annotation_renderer::draw_all_screenshot(&mut previous, annotations, 1.0);
            let actual = compose_with_layers(
                Some(&base),
                width,
                height,
                annotations,
                &WallpaperSettings::default(),
                &[],
                1.0,
            );
            assert_eq!(actual, to_rgba(previous.pixmap()));
        }
    }

    #[test]
    fn borrowed_border_samples_match_premultiplied_images() {
        use crate::render::color_detection;

        for border_alpha in [0, 1, 127, 128, 254, 255] {
            for content_alpha in [127, 128, 199, 255] {
                let source = RgbaImage::from_fn(56, 64, |x, y| {
                    if (17..36).contains(&x) && (19..39).contains(&y) {
                        image::Rgba([42, 111, 183, content_alpha])
                    } else {
                        image::Rgba([181, 182, 183, border_alpha])
                    }
                });
                let old_pixmap = from_rgba(&source).unwrap();
                let borrowed = balance_bounds(&source);
                assert_eq!(
                    borrowed,
                    balance_pixmap(old_pixmap.as_ref()),
                    "border alpha {border_alpha}, content alpha {content_alpha}",
                );
                for crop in [
                    color_detection::ContentBounds::default(),
                    color_detection::ContentBounds {
                        top: 19,
                        right: 20,
                        bottom: 25,
                        left: 17,
                    },
                ] {
                    assert_eq!(
                        color_detection::dominant_inset_color_rgba(&source, crop),
                        color_detection::dominant_inset_color(old_pixmap.as_ref(), crop),
                        "border alpha {border_alpha}, content alpha {content_alpha}, crop {crop:?}",
                    );
                }
                if border_alpha == 255 && content_alpha == 255 {
                    assert_eq!(
                        borrowed.unwrap(),
                        crate::render::color_detection::ContentBounds {
                            top: 9,
                            right: 10,
                            bottom: 15,
                            left: 7,
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn converts_dynamic_rgba_and_rgb_sources_identically() {
        let rgba = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(256, 1, |x, _| {
            image::Rgba([x as u8, 255 - x as u8, 80, x as u8])
        }));
        let rgb = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(256, 1, |x, _| {
            image::Rgb([x as u8, 255 - x as u8, 80])
        }));
        for source in [rgba, rgb] {
            let actual = from_dynamic_image(&source).unwrap();
            let expected = from_rgba(&source.to_rgba8()).unwrap();
            assert_eq!(actual.data(), expected.data());
        }
    }

    #[test]
    fn tiled_preview_shadow_matches_the_full_rasterizer() {
        let cases = (0..40u32).map(|index| {
            (
                1 + (index * 103) % 900,
                1 + (index * 137) % 600,
                ((index * 47) % 401) as f32,
                [1.0, 10.0, 50.0, 100.0, 200.0, 300.0][index as usize % 6],
                (index * 11) % 60,
            )
        });
        for (width, height, radius, strength, padding) in [
            (640, 360, 24.0, 50.0, 40),
            (1170, 452, 279.0, 100.0, 13),
            (15_534, 10, 0.0, 300.0, 13),
        ]
        .into_iter()
        .chain(cases)
        {
            let shadow = image_shadow(strength).unwrap();
            let mut expected = Canvas::new(width + padding * 2, height + padding * 2).unwrap();
            let mut actual = Canvas::new(width + padding * 2, height + padding * 2).unwrap();
            let background = Color::from_rgba8(36, 104, 172, 255);
            expected.fill_all(background);
            actual.fill_all(background);
            let path = rounded_rect_path(
                padding as f32,
                padding as f32,
                width as f32,
                height as f32,
                radius,
            )
            .unwrap();
            expected.set_shadow(Some(shadow));
            expected.fill_path(&path, Color::WHITE, FillRule::Winding);
            paint_rounded_shadow(
                &mut actual,
                (padding as f32, padding as f32, width as f32, height as f32),
                radius,
                shadow,
                Color::WHITE,
            )
            .unwrap();
            assert!(
                expected
                    .pixmap()
                    .data()
                    .iter()
                    .zip(actual.pixmap().data())
                    .all(|(expected, actual)| expected.abs_diff(*actual) <= 2),
                "{width}x{height}, radius {radius}, shadow {strength}, padding {padding}"
            );
        }
    }

    #[test]
    fn large_screenshot_shadows_survive_export_and_png_reopen() {
        for (horizontal, radius) in [(true, 0.0), (false, 0.0), (true, 24.0), (false, 24.0)] {
            let settings = WallpaperSettings {
                padding: 40.0,
                corners: radius,
                shadow: 50.0,
                ..WallpaperSettings::default()
            };
            let (width, height) = if horizontal {
                (17_000, 100)
            } else {
                (100, 17_000)
            };
            let (reference_width, reference_height) = if horizontal {
                (1_200, 100)
            } else {
                (100, 1_200)
            };
            let make_image = |width, height| {
                image::DynamicImage::ImageRgba8(RgbaImage::from_fn(width, height, |x, y| {
                    image::Rgba([
                        200,
                        30,
                        60,
                        if (x / 20 + y / 20) % 3 == 0 { 128 } else { 255 },
                    ])
                }))
            };
            let mut reference = Canvas::new(reference_width + 80, reference_height + 80).unwrap();
            let path = rounded_rect_path(
                40.0,
                40.0,
                reference_width as f32,
                reference_height as f32,
                radius as f32,
            )
            .unwrap();
            reference.set_shadow(image_shadow(settings.shadow));
            reference.fill_path(&path, Color::WHITE, FillRule::Winding);
            let reference = to_rgba(reference.pixmap());
            let base = make_image(width, height);
            let output = compose(Some(&base), width, height, &[], &settings, 1.0);
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(output.clone())
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            let reopened = image::load_from_memory(png.get_ref()).unwrap().to_rgba8();
            assert_eq!(reopened, output);
            let (_, tiles, composite) = render_backdrop(
                &settings,
                output.width(),
                output.height(),
                f64::from(width),
                f64::from(height),
                None,
                &[],
                Some(&base),
                1.0,
                [24, 24, 27],
            )
            .unwrap();
            assert!(composite);
            assert!(!tiles.is_empty());
            let mut preview = RgbaImage::new(output.width(), output.height());
            for tile in tiles {
                let mut pixels = tile.image.as_bytes(0).unwrap().to_vec();
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
                let size = tile.image.size(0);
                let pixels =
                    RgbaImage::from_raw(size.width.into(), size.height.into(), pixels).unwrap();
                let interior = image::imageops::crop_imm(
                    &pixels,
                    tile.inset_x,
                    tile.inset_y,
                    tile.width,
                    tile.height,
                );
                image::imageops::replace(
                    &mut preview,
                    &interior.to_image(),
                    tile.x.into(),
                    tile.y.into(),
                );
            }
            let mut expected = RgbaImage::from_pixel(
                output.width(),
                output.height(),
                image::Rgba([24, 24, 27, 255]),
            );
            image::imageops::overlay(&mut expected, &reopened, 0, 0);
            for y in 0..output.height() {
                for x in 0..output.width() {
                    let near_left = (40..40 + radius as u32 + 2).contains(&x);
                    let near_right = (40 + width - radius as u32 - 2..40 + width).contains(&x);
                    let near_top = (40..40 + radius as u32 + 2).contains(&y);
                    let near_bottom = (40 + height - radius as u32 - 2..40 + height).contains(&y);
                    let tolerance =
                        if radius > 0.0 && (near_left || near_right) && (near_top || near_bottom) {
                            3
                        } else {
                            2
                        };
                    assert!(
                        preview
                            .get_pixel(x, y)
                            .0
                            .iter()
                            .zip(expected.get_pixel(x, y).0)
                            .all(|(actual, expected)| actual.abs_diff(expected) <= tolerance),
                        "preview differs at {x},{y}, horizontal {horizontal}, radius {radius}: {:?} vs {:?}",
                        preview.get_pixel(x, y).0,
                        expected.get_pixel(x, y).0
                    );
                }
            }
            let center = if horizontal {
                (output.width() / 2, 35)
            } else {
                (35, output.height() / 2)
            };
            assert!(output.get_pixel(center.0, center.1).0[3] > 0);
            for cross in 0..40 {
                let (actual, expected) = if horizontal {
                    ((output.width() / 2, cross), (reference.width() / 2, cross))
                } else {
                    (
                        (cross, output.height() / 2),
                        (cross, reference.height() / 2),
                    )
                };
                assert!(
                    output
                        .get_pixel(actual.0, actual.1)
                        .0
                        .iter()
                        .zip(reference.get_pixel(expected.0, expected.1).0)
                        .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                    "middle shadow differs, horizontal {horizontal}, radius {radius}, {cross}"
                );
            }
            for cross in 0..180 {
                for distance in 0..200 {
                    let points = if horizontal {
                        [
                            ((distance, cross), (distance, cross)),
                            (
                                (output.width() - 1 - distance, cross),
                                (reference.width() - 1 - distance, cross),
                            ),
                        ]
                    } else {
                        [
                            ((cross, distance), (cross, distance)),
                            (
                                (cross, output.height() - 1 - distance),
                                (cross, reference.height() - 1 - distance),
                            ),
                        ]
                    };
                    for (actual, expected) in points {
                        if (40..40 + width).contains(&actual.0)
                            && (40..40 + height).contains(&actual.1)
                        {
                            continue;
                        }
                        assert!(
                            output
                                .get_pixel(actual.0, actual.1)
                                .0
                                .iter()
                                .zip(reference.get_pixel(expected.0, expected.1).0)
                                .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                            "horizontal {horizontal}, {actual:?}, {expected:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn large_inset_and_framed_shadows_match_smaller_exports() {
        for (style, inset, corners, shadow, horizontal) in [
            ("none", 6.0, 0.0, 50.0, true),
            ("none", 6.0, 0.0, 50.0, false),
            ("none", 6.0, 24.0, 50.0, true),
            ("none", 6.0, 24.0, 50.0, false),
            ("windows-dark", 0.0, 0.0, 50.0, true),
            ("windows-dark", 0.0, 0.0, 50.0, false),
            ("macos-light", 0.0, 0.0, 50.0, true),
            ("macos-light", 0.0, 0.0, 50.0, false),
            ("windows-dark", 0.0, 0.0, 0.0, true),
            ("windows-dark", 0.0, 0.0, 0.0, false),
        ] {
            let mut settings = WallpaperSettings {
                padding: 40.0,
                shadow,
                inset,
                corners,
                ..WallpaperSettings::default()
            };
            settings.window_frame.style = style.into();
            let (width, height) = if horizontal {
                (17_000, 100)
            } else {
                (100, 17_000)
            };
            let (reference_width, reference_height) = if horizontal {
                (1_200, 100)
            } else {
                (100, 1_200)
            };
            let make_image = |width, height| {
                image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
                    width,
                    height,
                    image::Rgba([200, 30, 60, 255]),
                ))
            };
            let source = make_image(width, height);
            let output = compose(Some(&source), width, height, &[], &settings, 1.0);
            let title_height = crate::render::window_frame::title_bar_height(style, 1.0) as u32;
            let mut reference = Canvas::new(
                reference_width + 80 + inset as u32 * 2,
                reference_height + title_height + 80 + inset as u32 * 2,
            )
            .unwrap();
            let radius = if style == "none" {
                corners as f32
            } else {
                crate::render::window_frame::corner_radius(style) as f32
            };
            let path = rounded_rect_path(
                40.0,
                40.0,
                reference_width as f32 + inset as f32 * 2.0,
                (reference_height + title_height) as f32 + inset as f32 * 2.0,
                radius,
            )
            .unwrap();
            reference.set_shadow(image_shadow(settings.shadow));
            reference.fill_path(&path, Color::WHITE, FillRule::Winding);
            let reference = to_rgba(reference.pixmap());
            let shadow_y = 35;
            if shadow > 0.0 {
                assert!(reference.get_pixel(reference.width() / 2, shadow_y).0[3] > 0);
                assert!(
                    output.get_pixel(output.width() / 2, shadow_y).0[3] > 0,
                    "missing shadow for {style}, inset {inset}, horizontal {horizontal}"
                );
            }
            for y in 0..shadow_y + 1 {
                assert!(
                    output
                        .get_pixel(output.width() / 2, y)
                        .0
                        .iter()
                        .zip(reference.get_pixel(reference.width() / 2, y).0)
                        .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                    "shadow differs for {style}, inset {inset}, horizontal {horizontal}, y {y}"
                );
            }
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(output.clone())
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            assert_eq!(
                image::load_from_memory(png.get_ref()).unwrap().to_rgba8(),
                output
            );
            let inset_color = if inset > 0.0 {
                let pixels = from_rgba(&source.to_rgba8()).unwrap();
                crate::render::color_detection::dominant_inset_color(
                    pixels.as_ref(),
                    crate::render::color_detection::ContentBounds::default(),
                )
            } else {
                None
            };
            assert_eq!(inset_color.is_some(), inset > 0.0);
            let (preview, tiles, composite) = render_backdrop(
                &settings,
                output.width(),
                output.height(),
                f64::from(width),
                f64::from(height),
                inset_color,
                &[],
                Some(&source),
                1.0,
                [24, 24, 27],
            )
            .unwrap();
            let mut pixels = preview.as_bytes(0).unwrap().to_vec();
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            let pixels = RgbaImage::from_raw(output.width(), output.height(), pixels).unwrap();
            let mut actual = RgbaImage::from_pixel(
                output.width(),
                output.height(),
                image::Rgba([24, 24, 27, 255]),
            );
            image::imageops::overlay(&mut actual, &pixels, 0, 0);
            let mut expected = RgbaImage::from_pixel(
                output.width(),
                output.height(),
                image::Rgba([24, 24, 27, 255]),
            );
            image::imageops::overlay(&mut expected, &output, 0, 0);
            assert!(composite);
            assert!(!tiles.is_empty());
            for (x, y) in [
                (40, 40),
                (45, 45),
                (55, 42),
                (42, 55),
                (output.width() - 41, 40),
                (40, output.height() - 41),
                (output.width() - 41, output.height() - 41),
            ] {
                let tile = tiles
                    .iter()
                    .find(|tile| {
                        (tile.x..tile.x + tile.width).contains(&x)
                            && (tile.y..tile.y + tile.height).contains(&y)
                    })
                    .unwrap();
                let bytes = tile.image.as_bytes(0).unwrap();
                let stride = u32::from(tile.image.size(0).width);
                let offset = (((y - tile.y + tile.inset_y) * stride + x - tile.x + tile.inset_x)
                    * 4) as usize;
                let pixel = [
                    bytes[offset + 2],
                    bytes[offset + 1],
                    bytes[offset],
                    bytes[offset + 3],
                ];
                assert!(pixel
                    .iter()
                    .zip(expected.get_pixel(x, y).0)
                    .all(|(actual, expected)| actual.abs_diff(expected) <= 2));
            }
            for y in 0..shadow_y + 1 {
                let x = output.width() / 2;
                assert!(
                    actual
                        .get_pixel(x, y)
                        .0
                        .iter()
                        .zip(expected.get_pixel(x, y).0)
                        .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                    "preview shadow differs for {style}, inset {inset}, horizontal {horizontal}, y {y}"
                );
            }
        }
    }

    #[test]
    fn converts_premultiplied_pixels_across_all_alpha_values() {
        let source = RgbaImage::from_fn(256, 256, |x, y| {
            image::Rgba([x as u8, (255 - x) as u8, (x ^ y) as u8, y as u8])
        });
        let pixmap = from_rgba(&source).unwrap();
        let restored = to_rgba(&pixmap);
        for (original, actual) in source.pixels().zip(restored.pixels()) {
            let alpha = u32::from(original.0[3]);
            let mut expected = [0, 0, 0, original.0[3]];
            if alpha != 0 {
                for (channel, value) in original.0[..3].iter().enumerate() {
                    let premultiplied = u32::from(*value) * alpha / 255;
                    expected[channel] = ((premultiplied * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
            assert_eq!(actual.0, expected);
        }
    }

    #[test]
    fn round_trips_rgba_through_a_pixmap() {
        let mut source = RgbaImage::new(2, 1);
        source.put_pixel(0, 0, image::Rgba([200, 100, 50, 255]));
        source.put_pixel(1, 0, image::Rgba([10, 20, 30, 128]));
        let pixmap = from_rgba(&source).expect("pixmap");
        let restored = to_rgba(&pixmap);
        assert_eq!(restored.get_pixel(0, 0).0, [200, 100, 50, 255]);
        let second = restored.get_pixel(1, 0).0;
        assert_eq!(second[3], 128);
        assert!((second[0] as i32 - 10).abs() <= 2, "{second:?}");
    }

    #[test]
    fn composed_rgba_reuses_the_pixmap_storage_with_the_same_pixels() {
        let source = RgbaImage::from_raw(
            3,
            1,
            vec![200, 100, 50, 255, 10, 20, 30, 128, 40, 50, 60, 0],
        )
        .unwrap();
        let pixmap = from_rgba(&source).unwrap();
        let allocation = pixmap.data().as_ptr();
        let expected = to_rgba(&pixmap);
        let actual = into_rgba(pixmap);
        assert_eq!(actual.as_raw().as_ptr(), allocation);
        assert_eq!(actual, expected);
    }

    #[test]
    fn wallpaper_grows_the_export_canvas() {
        let mut settings = WallpaperSettings::default();
        settings.set_gradient(preset("ocean"));
        settings.padding = 20.0;

        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            40,
            30,
            image::Rgba([255, 0, 0, 255]),
        ));
        let composed = compose(Some(&base), 40, 30, &[], &settings, 1.0);
        assert_eq!(composed.dimensions(), (80, 70));
        assert_eq!(composed.get_pixel(40, 35).0, [255, 0, 0, 255]);
        assert_ne!(composed.get_pixel(2, 2).0, [255, 0, 0, 255]);
    }

    #[test]
    fn fitted_wallpaper_rasters_keep_the_composition_geometry() {
        let mut settings = WallpaperSettings::default();
        settings.set_gradient(preset("ocean"));
        settings.padding = 8.0;
        settings.corners = 4.0;
        settings.shadow = 20.0;
        let mut source = Pixmap::new(120, 80).unwrap();
        source.fill(Color::from_rgba8(200, 40, 50, 255));
        let full = compose_wallpaper(&source, true, &settings, 1.0, None, false, 1.0);
        let dimensions = (full.width(), full.height());
        let scale = preview_backdrop_scale(&settings, dimensions, &[], 0.5);
        let preview = compose_wallpaper(&source, true, &settings, 1.0, None, false, scale);
        assert_eq!((preview.width() * 2, preview.height() * 2), dimensions);
        assert_eq!(full.pixel(64, 48), preview.pixel(32, 24));
        assert_ne!(preview.pixel(0, 0), preview.pixel(32, 24));
        assert_eq!(preview_backdrop_scale(&settings, dimensions, &[], 1.0), 1.0);
        settings.noise = 1.0;
        assert_eq!(preview_backdrop_scale(&settings, dimensions, &[], 0.5), 1.0);
    }

    #[test]
    fn translucent_wallpaper_keeps_its_alpha_in_the_saved_image() {
        use base64::Engine as _;

        let background = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            64,
            64,
            image::Rgba([32, 96, 160, 128]),
        ));
        let mut bytes = std::io::Cursor::new(Vec::new());
        background
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let source = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes.get_ref())
        );
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            100,
            80,
            image::Rgba([240, 80, 64, 255]),
        ));
        for scale in [1.25, 2.] {
            for image_background in [false, true] {
                let mut settings = WallpaperSettings::default();
                if image_background {
                    settings.set_background_image(Some(source.clone()));
                } else {
                    settings.set_gradient(Some(crate::editor::wallpaper::GradientOption {
                        id: "alpha-background".into(),
                        colors: vec!["#2060a080".into(), "#2060a080".into()],
                        angle: 0.,
                    }));
                }
                settings.padding = 20.;
                let saved = compose(Some(&base), 100, 80, &[], &settings.for_scale(scale), scale);
                assert_eq!(saved.get_pixel(0, 0).0[3], 128);
            }
        }
    }

    #[test]
    fn an_inactive_wallpaper_leaves_the_image_alone() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            8,
            8,
            image::Rgba([1, 2, 3, 255]),
        ));
        let composed = compose(Some(&base), 8, 8, &[], &WallpaperSettings::default(), 1.0);
        assert_eq!(composed.dimensions(), (8, 8));
        assert_eq!(composed.get_pixel(4, 4).0, [1, 2, 3, 255]);
    }

    #[test]
    fn rounded_corners_clip_the_image() {
        let mut settings = WallpaperSettings::default();
        settings.set_gradient(preset("slate"));
        settings.padding = 10.0;
        settings.corners = 30.0;

        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            60,
            60,
            image::Rgba([255, 0, 0, 255]),
        ));
        let composed = compose(Some(&base), 60, 60, &[], &settings, 1.0);
        // The image's own corner is cut away, its centre is not.
        assert_ne!(composed.get_pixel(11, 11).0[0], 255);
        assert_eq!(composed.get_pixel(40, 40).0, [255, 0, 0, 255]);
    }

    #[test]
    fn rounded_corners_clip_annotations_and_redactions() {
        let mut settings = WallpaperSettings::default();
        settings.set_gradient(preset("slate"));
        settings.padding = 10.0;
        settings.corners = 30.0;
        let annotations = vec![
            Annotation::Rectangle {
                id: "fill".into(),
                x: 0.0,
                y: 0.0,
                width: 60.0,
                height: 60.0,
                stroke: "#00ff00".into(),
                stroke_width: 1.0,
                fill: Some("#00ff00".into()),
            },
            Annotation::Redact {
                id: "blackout".into(),
                x: 0.0,
                y: 0.0,
                width: 24.0,
                height: 24.0,
                style: "blackout".into(),
                intensity: 5.0,
            },
        ];
        for alpha in [128, 255] {
            let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
                60,
                60,
                image::Rgba([255, 0, 0, alpha]),
            ));
            let clean = compose(Some(&base), 60, 60, &[], &settings, 1.0);
            let annotated = compose(Some(&base), 60, 60, &annotations, &settings, 1.0);
            assert_eq!(annotated.get_pixel(10, 10), clean.get_pixel(10, 10));
            assert_eq!(annotated.get_pixel(30, 30).0, [0, 0, 0, 255]);
            assert_eq!(annotated.get_pixel(40, 40).0, [0, 255, 0, 255]);
        }
    }

    #[test]
    fn an_attached_layer_widens_the_composition() {
        use crate::editor::layers::{Edge, ImageLayer};

        let attached = crate::util::test_paths::unique_temp("poratake-layer-test.png");
        let side = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            50,
            50,
            image::Rgba([0, 0, 255, 255]),
        ));
        side.save(&attached).expect("write");

        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            100,
            100,
            image::Rgba([255, 0, 0, 255]),
        ));
        let composed = compose_with_layers(
            Some(&base),
            100,
            100,
            &[],
            &WallpaperSettings::default(),
            &[ImageLayer {
                id: "a".into(),
                image_url: attached.to_string_lossy().to_string(),
                natural_width: 50.0,
                natural_height: 50.0,
                edge: Edge::Right,
            }],
            1.0,
        );

        // The side image is scaled to the capture's height and placed beside it.
        assert_eq!(composed.dimensions(), (200, 100));
        assert_eq!(composed.get_pixel(50, 50).0, [255, 0, 0, 255]);
        assert_eq!(composed.get_pixel(150, 50).0, [0, 0, 255, 255]);
        let _ = std::fs::remove_file(&attached);
    }

    #[test]
    fn attached_images_each_keep_their_own_inset_without_padding() {
        use crate::editor::layers::{Edge, ImageLayer};

        let attached = crate::util::test_paths::unique_temp("poratake-inset-layer.png");
        let mut side = RgbaImage::from_pixel(60, 60, image::Rgba([20, 40, 200, 255]));
        side.put_pixel(30, 30, image::Rgba([240, 220, 20, 255]));
        side.put_pixel(0, 40, image::Rgba([240, 20, 40, 0]));
        side.save(&attached).unwrap();
        let mut base = RgbaImage::from_pixel(60, 60, image::Rgba([20, 180, 40, 255]));
        base.put_pixel(30, 30, image::Rgba([240, 20, 40, 255]));
        let base = image::DynamicImage::ImageRgba8(base);
        let settings = WallpaperSettings {
            inset: 6.0,
            ..WallpaperSettings::default()
        };
        let annotations = [
            Annotation::Rectangle {
                id: "inset-annotation".into(),
                x: 5.0,
                y: 5.0,
                width: 10.0,
                height: 10.0,
                stroke: "#ff00ff".into(),
                stroke_width: 1.0,
                fill: Some("#ff00ff".into()),
            },
            Annotation::Rectangle {
                id: "inset-edge-annotation".into(),
                x: 55.0,
                y: 20.0,
                width: 25.0,
                height: 10.0,
                stroke: "#ff00ff".into(),
                stroke_width: 1.0,
                fill: Some("#ff00ff".into()),
            },
        ];
        let output = compose_with_layers(
            Some(&base),
            60,
            60,
            &annotations,
            &settings,
            &[ImageLayer {
                id: "right".into(),
                image_url: attached.to_string_lossy().into_owned(),
                natural_width: 60.0,
                natural_height: 60.0,
                edge: Edge::Right,
            }],
            1.0,
        );
        assert_eq!(output.dimensions(), (144, 72));
        assert_eq!(output.get_pixel(2, 36).0, [20, 180, 40, 255]);
        assert_eq!(output.get_pixel(74, 50).0, [20, 40, 200, 255]);
        assert_eq!(output.get_pixel(36, 36).0, [240, 20, 40, 255]);
        assert_eq!(output.get_pixel(108, 36).0, [240, 220, 20, 255]);
        assert_eq!(output.get_pixel(78, 46).0, [20, 40, 200, 255]);
        assert_eq!(output.get_pixel(16, 16).0, [255, 0, 255, 255]);
        assert_eq!(output.get_pixel(8, 8).0, [20, 180, 40, 255]);
        assert_eq!(output.get_pixel(80, 31).0, [255, 0, 255, 255]);
        for (edge, dimensions, primary, layer) in [
            (Edge::Left, (144, 72), (74, 36), (2, 36)),
            (Edge::Top, (72, 144), (36, 74), (36, 2)),
            (Edge::Bottom, (72, 144), (36, 2), (36, 74)),
        ] {
            let output = compose_with_layers(
                Some(&base),
                60,
                60,
                &[],
                &settings,
                &[ImageLayer {
                    id: "edge".into(),
                    image_url: attached.to_string_lossy().into_owned(),
                    natural_width: 60.0,
                    natural_height: 60.0,
                    edge,
                }],
                1.0,
            );
            assert_eq!(output.dimensions(), dimensions);
            assert_eq!(output.get_pixel(primary.0, primary.1).0, [20, 180, 40, 255]);
            assert_eq!(output.get_pixel(layer.0, layer.1).0, [20, 40, 200, 255]);
        }
        let _ = std::fs::remove_file(&attached);
    }

    #[test]
    fn attached_images_each_keep_their_own_rounded_corners() {
        use crate::editor::layers::{Edge, ImageLayer};
        use crate::editor::wallpaper::GradientOption;

        let attached = crate::util::test_paths::unique_temp("poratake-rounded-layer.png");
        RgbaImage::from_pixel(60, 60, image::Rgba([0, 0, 255, 255]))
            .save(&attached)
            .unwrap();
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            60,
            60,
            image::Rgba([255, 0, 0, 255]),
        ));
        let settings = WallpaperSettings {
            gradient: Some(GradientOption {
                id: "solid".into(),
                colors: vec!["#2468ac".into()],
                angle: 0.0,
            }),
            padding: 10.0,
            spacing: 20.0,
            corners: 20.0,
            ..WallpaperSettings::default()
        };
        let output = compose_with_layers(
            Some(&base),
            60,
            60,
            &[],
            &settings,
            &[ImageLayer {
                id: "right".into(),
                image_url: attached.to_string_lossy().to_string(),
                natural_width: 60.0,
                natural_height: 60.0,
                edge: Edge::Right,
            }],
            1.0,
        );
        let _ = std::fs::remove_file(&attached);
        assert_eq!(output.dimensions(), (160, 80));
        assert_eq!(output.get_pixel(40, 40).0, [255, 0, 0, 255]);
        assert_eq!(output.get_pixel(120, 40).0, [0, 0, 255, 255]);
        assert_eq!(output.get_pixel(69, 10).0, [36, 104, 172, 255]);
        assert_eq!(output.get_pixel(90, 10).0, [36, 104, 172, 255]);
    }

    #[test]
    fn annotations_remain_above_attached_images_and_shadows() {
        use crate::editor::layers::{Edge, ImageLayer};
        use crate::editor::wallpaper::GradientOption;

        let attached = crate::util::test_paths::unique_temp("poratake-annotation-layer.png");
        RgbaImage::from_pixel(60, 60, image::Rgba([0, 0, 255, 255]))
            .save(&attached)
            .unwrap();
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            60,
            60,
            image::Rgba([255, 0, 0, 255]),
        ));
        let settings = WallpaperSettings {
            gradient: Some(GradientOption {
                id: "solid".into(),
                colors: vec!["#2468ac".into()],
                angle: 0.0,
            }),
            padding: 20.0,
            shadow: 50.0,
            ..WallpaperSettings::default()
        };
        let annotations = [Annotation::Rectangle {
            id: "edge".into(),
            x: 50.0,
            y: 20.0,
            width: 20.0,
            height: 20.0,
            stroke: "#ff00ff".into(),
            stroke_width: 1.0,
            fill: Some("#ff00ff".into()),
        }];
        let layer = ImageLayer {
            id: "right".into(),
            image_url: attached.to_string_lossy().to_string(),
            natural_width: 60.0,
            natural_height: 60.0,
            edge: Edge::Right,
        };
        let output = compose_with_layers(
            Some(&base),
            60,
            60,
            &annotations,
            &settings,
            std::slice::from_ref(&layer),
            1.0,
        );
        let plain = compose_with_layers(
            Some(&base),
            60,
            60,
            &annotations,
            &WallpaperSettings::default(),
            std::slice::from_ref(&layer),
            1.0,
        );
        let _ = std::fs::remove_file(&attached);
        assert_eq!(output.get_pixel(78, 50).0, [255, 0, 255, 255]);
        assert_eq!(output.get_pixel(85, 50).0, [255, 0, 255, 255]);
        assert_eq!(output.get_pixel(95, 50).0, [0, 0, 255, 255]);
        assert_eq!(plain.get_pixel(58, 30).0, [255, 0, 255, 255]);
        assert_eq!(plain.get_pixel(65, 30).0, [255, 0, 255, 255]);
        assert_eq!(plain.get_pixel(75, 30).0, [0, 0, 255, 255]);
    }

    #[test]
    fn composite_tiles_reconstruct_a_two_dimensional_translucent_image() {
        let source = RgbaImage::from_fn(19, 19, |x, y| {
            image::Rgba([
                (x * 11) as u8,
                (y * 11) as u8,
                96,
                if (x + y) % 2 == 0 { 128 } else { 255 },
            ])
        });
        let composite = from_rgba(&source).unwrap();
        let tiles = composite_tiles(&composite, [240, 240, 240], 8).unwrap();
        assert_eq!(tiles.len(), 9);
        assert_eq!(
            (
                tiles[4].x,
                tiles[4].y,
                tiles[4].width,
                tiles[4].height,
                tiles[4].inset_x,
                tiles[4].inset_y
            ),
            (
                8,
                8,
                8,
                8,
                crate::editor::image_tiles::TILE_OVERLAP,
                crate::editor::image_tiles::TILE_OVERLAP
            )
        );
        let mut expected = composite.clone();
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(240, 240, 240, 255);
        paint.blend_mode = tiny_skia::BlendMode::DestinationOver;
        expected.fill_rect(
            tiny_skia::Rect::from_xywh(0., 0., 19., 19.).unwrap(),
            &paint,
            tiny_skia::Transform::identity(),
            None,
        );
        let expected = to_rgba(&expected);
        let mut assembled = RgbaImage::new(19, 19);
        for tile in tiles {
            let bytes = tile.image.as_bytes(0).unwrap();
            let stride = u32::from(tile.image.size(0).width) as usize * 4;
            for y in 0..tile.height {
                for x in 0..tile.width {
                    let index =
                        (y + tile.inset_y) as usize * stride + (x + tile.inset_x) as usize * 4;
                    assembled.put_pixel(
                        tile.x + x,
                        tile.y + y,
                        image::Rgba([
                            bytes[index + 2],
                            bytes[index + 1],
                            bytes[index],
                            bytes[index + 3],
                        ]),
                    );
                }
            }
        }
        assert_eq!(assembled, expected);
    }

    #[test]
    fn zero_padding_keeps_corner_and_shadow_effects() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            60,
            60,
            image::Rgba([255, 0, 0, 255]),
        ));
        let settings = WallpaperSettings {
            corners: 20.0,
            ..WallpaperSettings::default()
        };
        let rounded = compose(Some(&base), 60, 60, &[], &settings, 1.0);
        assert_eq!(rounded.dimensions(), (60, 60));
        assert_eq!(rounded.get_pixel(0, 0).0, [0, 0, 0, 0]);
        assert_eq!(rounded.get_pixel(30, 30).0, [255, 0, 0, 255]);

        let attached = crate::util::test_paths::unique_temp("poratake-zero-padding-layer.png");
        RgbaImage::from_pixel(60, 60, image::Rgba([0, 0, 255, 255]))
            .save(&attached)
            .unwrap();
        let layered = compose_with_layers(
            Some(&base),
            60,
            60,
            &[],
            &settings,
            &[crate::editor::layers::ImageLayer {
                id: "right".into(),
                image_url: attached.to_string_lossy().into_owned(),
                natural_width: 60.0,
                natural_height: 60.0,
                edge: crate::editor::layers::Edge::Right,
            }],
            1.0,
        );
        let _ = std::fs::remove_file(&attached);
        assert_eq!(layered.dimensions(), (120, 60));
        assert_eq!(layered.get_pixel(59, 0).0, [0, 0, 0, 0]);
        assert_eq!(layered.get_pixel(60, 0).0, [0, 0, 0, 0]);
        assert_eq!(layered.get_pixel(90, 30).0, [0, 0, 255, 255]);

        let transparent = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            60,
            60,
            image::Rgba([0, 0, 0, 0]),
        ));
        let settings = WallpaperSettings {
            shadow: 50.0,
            ..WallpaperSettings::default()
        };
        let shadowed = compose(Some(&transparent), 60, 60, &[], &settings, 1.0);
        assert_eq!(shadowed.dimensions(), (60, 60));
        let center = shadowed.get_pixel(30, 30).0;
        assert_eq!(&center[..3], &[0, 0, 0]);
        assert!(center[3] > 0);
    }

    #[test]
    fn shadowed_rounded_corners_have_no_white_fringe_and_stay_smooth() {
        let dark_image = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            160,
            120,
            image::Rgba([24, 24, 30, 255]),
        ));
        let mut without_shadow = WallpaperSettings {
            gradient: Some(crate::editor::wallpaper::GradientOption {
                id: "black".into(),
                colors: vec!["#000000".into()],
                angle: 0.0,
            }),
            padding: 39.0,
            corners: 49.0,
            shadow: 0.0,
            ..WallpaperSettings::default()
        };
        let mut with_shadow = without_shadow.clone();
        with_shadow.shadow = 73.0;

        let plain = compose(Some(&dark_image), 160, 120, &[], &without_shadow, 1.0);
        let shadowed = compose(Some(&dark_image), 160, 120, &[], &with_shadow, 1.0);
        assert_eq!(shadowed, plain);
        for pixel in shadowed.pixels() {
            assert!(
                pixel.0[0] <= 24 && pixel.0[1] <= 24 && pixel.0[2] <= 30,
                "unexpected bright artifact pixel: {:?}",
                pixel.0
            );
        }

        without_shadow.gradient = Some(crate::editor::wallpaper::GradientOption {
            id: "mid".into(),
            colors: vec!["#607080".into()],
            angle: 0.0,
        });
        with_shadow.gradient = without_shadow.gradient.clone();
        let shadowed_colored = compose(Some(&dark_image), 160, 120, &[], &with_shadow, 1.0);
        for pixel in shadowed_colored.pixels() {
            assert!(
                pixel.0[0] <= 0x60 && pixel.0[1] <= 0x70 && pixel.0[2] <= 0x80,
                "unexpected white fringe over colored wallpaper: {:?}",
                pixel.0
            );
        }

        with_shadow.gradient = None;
        let shadowed_transparent = compose(Some(&dark_image), 160, 120, &[], &with_shadow, 1.0);
        for pixel in shadowed_transparent.pixels() {
            assert!(
                pixel.0[0] <= 26 && pixel.0[1] <= 26 && pixel.0[2] <= 32,
                "unexpected bright fringe over transparent backdrop: {:?}",
                pixel.0
            );
        }
        assert!(shadowed_transparent.get_pixel(39 + 80, 39 + 120 + 5).0[3] > 0);
    }

    #[test]
    fn rounded_inset_corners_larger_than_inset_have_no_inset_fringe() {
        let mut raw = RgbaImage::from_pixel(120, 120, image::Rgba([255, 255, 255, 255]));
        for y in 0..50 {
            for x in 0..50 {
                raw.put_pixel(x, y, image::Rgba([20, 20, 24, 255]));
            }
        }
        let base = image::DynamicImage::ImageRgba8(raw);
        let settings = WallpaperSettings {
            gradient: Some(crate::editor::wallpaper::GradientOption {
                id: "black".into(),
                colors: vec!["#000000".into()],
                angle: 0.0,
            }),
            padding: 20.0,
            inset: 6.0,
            corners: 40.0,
            shadow: 60.0,
            ..WallpaperSettings::default()
        };
        let output = compose(Some(&base), 120, 120, &[], &settings, 1.0);
        for y in 26..50 {
            for x in 26..50 {
                let pixel = output.get_pixel(x, y).0;
                assert!(
                    pixel[0] <= 20 && pixel[1] <= 20 && pixel[2] <= 24,
                    "inset fringe at ({x},{y}): {pixel:?}"
                );
            }
        }
    }

    #[test]
    fn an_inset_lays_the_image_on_a_band_of_its_own_edge_colour() {
        let mut base = RgbaImage::from_pixel(60, 60, image::Rgba([10, 200, 10, 255]));
        // A distinct centre keeps the edge colour unambiguous.
        base.put_pixel(30, 30, image::Rgba([255, 255, 255, 255]));
        let base = image::DynamicImage::ImageRgba8(base);
        for (padding, background) in [(0, false), (20, true)] {
            let mut settings = WallpaperSettings::default();
            if background {
                settings.set_gradient(preset("slate"));
            }
            settings.padding = padding as f64;
            settings.inset = 6.0;
            let composed = compose(Some(&base), 60, 60, &[], &settings, 1.0);
            assert_eq!(composed.dimensions(), (72 + padding * 2, 72 + padding * 2));
            assert_eq!(
                composed.get_pixel(padding + 3, padding + 30).0,
                [10, 200, 10, 255]
            );
            assert_eq!(
                composed.get_pixel(padding + 36, padding + 36).0,
                [255, 255, 255, 255]
            );
        }
    }

    #[test]
    fn rounded_inset_surrounds_the_image_with_or_without_padding() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(60, 60, |x, y| {
            if (20..40).contains(&x) && (20..40).contains(&y) {
                image::Rgba([255, 255, 255, 255])
            } else {
                image::Rgba([10, 200, 10, 255])
            }
        }));
        for (padding, shadow) in [(0, 0.0), (20, 50.0)] {
            let settings = WallpaperSettings {
                padding: f64::from(padding),
                inset: 6.0,
                corners: 20.0,
                shadow,
                ..WallpaperSettings::default()
            };
            let composed = compose(Some(&base), 60, 60, &[], &settings, 1.0);
            assert_eq!(composed.dimensions(), (72 + padding * 2, 72 + padding * 2));
            assert_eq!(
                composed.get_pixel(padding + 3, padding + 36).0,
                [10, 200, 10, 255]
            );
            assert_eq!(
                composed.get_pixel(padding + 36, padding + 36).0,
                [255, 255, 255, 255]
            );
            if padding == 0 {
                assert_eq!(composed.get_pixel(0, 0).0[3], 0);
            } else {
                let shadow_alpha = composed.get_pixel(padding + 36, padding - 5).0[3];
                assert!((1..255).contains(&shadow_alpha));
            }
        }
    }

    #[test]
    fn balanced_zero_padding_preserves_unframed_effects() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(200, 160, |x, y| {
            if (40..160).contains(&x) && (30..130).contains(&y) {
                image::Rgba([64, 112, 192, 255])
            } else if (5..195).contains(&x) && (5..155).contains(&y) {
                image::Rgba([230, 230, 230, 255])
            } else {
                image::Rgba([255, 255, 255, 255])
            }
        }));
        for inset in [0, 8] {
            for shadow in [0., 50.] {
                let settings = WallpaperSettings {
                    balance: true,
                    corners: 20.,
                    inset: f64::from(inset),
                    shadow,
                    ..WallpaperSettings::default()
                };
                let composed = compose(Some(&base), 200, 160, &[], &settings, 1.);
                assert_eq!(composed.dimensions(), (140 + inset * 2, 120 + inset * 2));
                assert_eq!(
                    composed.get_pixel(70 + inset, 60 + inset).0,
                    [64, 112, 192, 255]
                );
                if inset > 0 {
                    assert_eq!(composed.get_pixel(4, 60 + inset).0, [230, 230, 230, 255]);
                }
                if shadow == 0. {
                    assert_eq!(composed.get_pixel(0, 0).0[3], 0);
                }
            }
        }
    }

    #[test]
    fn balanced_inset_uses_the_source_border_even_with_annotations() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(200, 160, |x, y| {
            if (40..160).contains(&x) && (30..130).contains(&y) {
                image::Rgba([64, 112, 192, 255])
            } else if (5..195).contains(&x) && (5..155).contains(&y) {
                image::Rgba([230, 230, 230, 255])
            } else {
                image::Rgba([255, 255, 255, 255])
            }
        }));
        let settings = WallpaperSettings {
            balance: true,
            padding: 20.0,
            inset: 8.0,
            ..WallpaperSettings::default()
        };
        let annotation = Annotation::Rectangle {
            id: "border".into(),
            x: 30.0,
            y: 20.0,
            width: 140.0,
            height: 120.0,
            stroke: "#ff00ff".into(),
            stroke_width: 3.0,
            fill: None,
        };
        let composed = compose(Some(&base), 200, 160, &[annotation], &settings, 1.0);
        assert_eq!(composed.dimensions(), (196, 176));
        assert_eq!(composed.get_pixel(23, 88).0, [230, 230, 230, 255]);
    }

    #[test]
    fn balanced_window_frame_preserves_inset_and_annotations() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(200, 160, |x, y| {
            if (40..160).contains(&x) && (30..130).contains(&y) {
                image::Rgba([64, 112, 192, 255])
            } else if (5..195).contains(&x) && (5..155).contains(&y) {
                image::Rgba([230, 230, 230, 255])
            } else {
                image::Rgba([255, 255, 255, 255])
            }
        }));
        let annotation = Annotation::Rectangle {
            id: "balanced-frame-inset".into(),
            x: 70.,
            y: 70.,
            width: 20.,
            height: 20.,
            stroke: "#ff00ff".into(),
            stroke_width: 1.,
            fill: Some("#ff00ff".into()),
        };
        for style in ["macos-light", "macos-dark"] {
            for padding in [0, 20] {
                let mut settings = WallpaperSettings {
                    balance: true,
                    padding: f64::from(padding),
                    inset: 8.,
                    shadow: 50.,
                    ..WallpaperSettings::default()
                };
                settings.window_frame.style = style.into();
                let composed = compose(
                    Some(&base),
                    200,
                    160,
                    std::slice::from_ref(&annotation),
                    &settings,
                    1.,
                );
                assert_eq!(
                    composed.dimensions(),
                    (156 + padding * 2, 164 + padding * 2)
                );
                assert_eq!(
                    composed.get_pixel(padding + 4, padding + 76).0,
                    [230, 230, 230, 255]
                );
                assert_eq!(
                    composed.get_pixel(padding + 58, padding + 96).0,
                    [255, 0, 255, 255]
                );
            }
        }
    }

    #[test]
    fn a_window_frame_preserves_the_inset_around_the_image() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 60, |x, y| {
            if (30..70).contains(&x) && (20..40).contains(&y) {
                image::Rgba([240, 60, 80, 255])
            } else {
                image::Rgba([40, 120, 180, 255])
            }
        }));
        for (padding, style) in [(0, "macos-light"), (10, "windows-dark")] {
            let mut settings = WallpaperSettings {
                padding: f64::from(padding),
                inset: 6.0,
                ..WallpaperSettings::default()
            };
            settings.window_frame.style = style.into();
            let composed = compose(Some(&base), 100, 60, &[], &settings, 1.0);
            assert_eq!(
                composed.dimensions(),
                (112 + padding * 2, 100 + padding * 2)
            );
            assert_eq!(
                composed.get_pixel(padding + 3, padding + 58).0,
                [40, 120, 180, 255]
            );
            assert_eq!(
                composed.get_pixel(padding + 56, padding + 64).0,
                [240, 60, 80, 255]
            );
        }
        let transparent = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 60, |x, y| {
            if (30..70).contains(&x) && (20..40).contains(&y) {
                image::Rgba([240, 60, 80, 255])
            } else {
                image::Rgba([0, 0, 0, 0])
            }
        }));
        for (shadow, band) in [(0.0, [0, 0, 0, 0]), (50.0, [18, 18, 18, 255])] {
            let mut settings = WallpaperSettings {
                padding: 10.0,
                inset: 6.0,
                shadow,
                ..WallpaperSettings::default()
            };
            settings.window_frame.style = "windows-dark".into();
            let composed = compose(Some(&transparent), 100, 60, &[], &settings, 1.0);
            assert_eq!(composed.dimensions(), (132, 120));
            assert_eq!(composed.get_pixel(13, 68).0, band);
            assert_eq!(composed.get_pixel(66, 74).0, [240, 60, 80, 255]);
        }
    }

    #[test]
    fn a_window_frame_grows_the_export_and_paints_its_chrome() {
        let mut settings = WallpaperSettings::default();
        settings.set_gradient(preset("slate"));
        settings.padding = 10.0;
        settings.window_frame.style = "windows-dark".into();

        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            100,
            60,
            image::Rgba([255, 0, 0, 255]),
        ));
        let composed = compose(Some(&base), 100, 60, &[], &settings, 1.0);
        // 28px of title bar sits between the padding and the image.
        assert_eq!(composed.dimensions(), (120, 108));
        assert_ne!(composed.get_pixel(60, 20).0, [255, 0, 0, 255]);
        assert_eq!(composed.get_pixel(60, 60).0, [255, 0, 0, 255]);
    }

    #[test]
    fn framed_unequal_top_attachment_matches_per_image_electron_layout() {
        use crate::editor::layers::{Edge, ImageLayer};

        let directory = tempfile::tempdir().unwrap();
        let attachment = directory.path().join("top-attachment.png");
        RgbaImage::from_pixel(40, 20, image::Rgba([240, 80, 64, 255]))
            .save(&attachment)
            .unwrap();
        let right_attachment = directory.path().join("right-attachment.png");
        RgbaImage::from_pixel(30, 40, image::Rgba([72, 192, 112, 255]))
            .save(&right_attachment)
            .unwrap();
        let layers = [
            ImageLayer {
                id: "top".into(),
                image_url: attachment.to_string_lossy().into_owned(),
                natural_width: 40.0,
                natural_height: 20.0,
                edge: Edge::Top,
            },
            ImageLayer {
                id: "right".into(),
                image_url: right_attachment.to_string_lossy().into_owned(),
                natural_width: 30.0,
                natural_height: 40.0,
                edge: Edge::Right,
            },
        ];
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            80,
            60,
            image::Rgba([64, 112, 192, 255]),
        ));
        let annotations = [Annotation::Redact {
            id: "primary-mask".into(),
            x: 10.0,
            y: 10.0,
            width: 5.0,
            height: 5.0,
            style: "blackout".into(),
            intensity: 5.0,
        }];
        let mut settings = WallpaperSettings::default();
        settings.window_frame.style = "windows-dark".into();

        let exported =
            compose_with_layers(Some(&base), 80, 60, &annotations, &settings, &layers, 1.0);

        let title_bar = 28;
        let primary_frame_height = 60 + title_bar;
        let layer_frame_height = (20 + title_bar) * 2;
        assert_eq!(
            exported.dimensions(),
            (119, primary_frame_height + layer_frame_height),
            "Electron lays out each image's title bar before scaling top and side attachments"
        );
        assert_eq!(
            exported.get_pixel(40, title_bar + 10).0,
            [240, 80, 64, 255],
            "the top image starts below its own title bar"
        );
        assert_eq!(
            exported.get_pixel(40, layer_frame_height + 10).0,
            [32, 32, 32, 255],
            "the primary image has its own title bar after the attachment frame"
        );
        assert_eq!(
            exported
                .get_pixel(40, layer_frame_height + title_bar + 10)
                .0,
            [64, 112, 192, 255],
            "the primary image starts below its own title bar"
        );
        assert_eq!(
            exported
                .get_pixel(85, layer_frame_height + title_bar + 10)
                .0,
            [72, 192, 112, 255],
            "the unequal right attachment matches the primary frame height"
        );
        assert_eq!(
            exported
                .get_pixel(12, layer_frame_height + title_bar + 12)
                .0,
            [0, 0, 0, 255],
            "primary annotations remain positioned in the framed image content"
        );

        let preview = render_backdrop(
            &settings,
            exported.width(),
            exported.height(),
            80.0,
            60.0,
            None,
            &layers,
            Some(&base),
            1.0,
            [24, 24, 27],
        )
        .unwrap()
        .0;
        let mut preview_pixels = preview.as_bytes(0).unwrap().to_vec();
        for pixel in preview_pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let preview =
            RgbaImage::from_raw(exported.width(), exported.height(), preview_pixels).unwrap();
        assert_eq!(
            preview.get_pixel(40, title_bar + 30).0,
            exported.get_pixel(40, title_bar + 30).0,
            "the attachment preview must match its exported pixels below the title bar"
        );
        assert_eq!(
            preview.get_pixel(85, layer_frame_height + title_bar + 10).0,
            exported
                .get_pixel(85, layer_frame_height + title_bar + 10)
                .0,
            "the side attachment preview must match its exported pixels"
        );
    }

    #[test]
    fn framed_balanced_attachments_crop_before_layout_and_match_preview() {
        use crate::editor::layers::{Edge, ImageLayer};

        let directory = tempfile::tempdir().unwrap();
        let top_path = directory.path().join("top.png");
        RgbaImage::from_pixel(40, 20, image::Rgba([240, 80, 64, 255]))
            .save(&top_path)
            .unwrap();
        let right_path = directory.path().join("right.png");
        RgbaImage::from_pixel(30, 40, image::Rgba([72, 192, 112, 255]))
            .save(&right_path)
            .unwrap();
        let layers = [
            ImageLayer {
                id: "top".into(),
                image_url: top_path.to_string_lossy().into_owned(),
                natural_width: 40.0,
                natural_height: 20.0,
                edge: Edge::Top,
            },
            ImageLayer {
                id: "right".into(),
                image_url: right_path.to_string_lossy().into_owned(),
                natural_width: 30.0,
                natural_height: 40.0,
                edge: Edge::Right,
            },
        ];
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 80, |x, y| {
            if (30..80).contains(&x) && (25..65).contains(&y) {
                image::Rgba([64, 112, 192, 255])
            } else if (10..90).contains(&x) && (10..70).contains(&y) {
                image::Rgba([235, 235, 235, 255])
            } else {
                image::Rgba([255, 255, 255, 255])
            }
        }));
        let bounds = balance_bounds(&base.to_rgba8()).unwrap();
        assert_eq!(
            bounds,
            crate::render::color_detection::ContentBounds {
                top: 15,
                right: 10,
                bottom: 5,
                left: 20,
            }
        );
        let base_pixmap = from_rgba(&base.to_rgba8()).unwrap();
        let uncropped_inset = crate::render::color_detection::dominant_inset_color(
            base_pixmap.as_ref(),
            crate::render::color_detection::ContentBounds::default(),
        );
        let cropped_inset =
            crate::render::color_detection::dominant_inset_color(base_pixmap.as_ref(), bounds);
        assert_eq!(uncropped_inset.as_deref(), Some("#ffffff"));
        assert_eq!(cropped_inset.as_deref(), Some("#ebebeb"));
        assert_ne!(uncropped_inset, cropped_inset);
        let annotations = [Annotation::Redact {
            id: "balanced-mask".into(),
            x: 35.0,
            y: 30.0,
            width: 5.0,
            height: 5.0,
            style: "blackout".into(),
            intensity: 5.0,
        }];
        let mut settings = WallpaperSettings {
            balance: true,
            inset: 4.0,
            spacing: 5.0,
            ..WallpaperSettings::default()
        };
        settings.window_frame.style = "windows-dark".into();

        let exported =
            compose_with_layers(Some(&base), 100, 80, &annotations, &settings, &layers, 1.0);
        assert_eq!(exported.dimensions(), (131, 192));
        assert_eq!(exported.get_pixel(2, 135).0, [235, 235, 235, 255]);
        assert_eq!(exported.get_pixel(40, 42).0, [240, 80, 64, 255]);
        assert_eq!(exported.get_pixel(20, 140).0, [64, 112, 192, 255]);
        assert_eq!(exported.get_pixel(90, 140).0, [72, 192, 112, 255]);
        assert_eq!(exported.get_pixel(20, 144).0, [0, 0, 0, 255]);

        let preview = render_backdrop(
            &settings,
            exported.width(),
            exported.height(),
            100.0,
            80.0,
            Some("#ebebeb".into()),
            &layers,
            Some(&base),
            1.0,
            [24, 24, 27],
        )
        .unwrap()
        .0;
        let mut preview_pixels = preview.as_bytes(0).unwrap().to_vec();
        for pixel in preview_pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let preview =
            RgbaImage::from_raw(exported.width(), exported.height(), preview_pixels).unwrap();
        for (x, y) in [(2, 135), (40, 42), (20, 140), (90, 140)] {
            assert_eq!(
                preview.get_pixel(x, y).0,
                exported.get_pixel(x, y).0,
                "balanced preview/export pixel at {x},{y}"
            );
        }
    }

    #[test]
    fn balanced_attachments_keep_their_individual_insets_and_corners() {
        use crate::editor::layers::{Edge, ImageLayer};

        let directory = tempfile::tempdir().unwrap();
        let attachment = directory.path().join("right.png");
        RgbaImage::from_pixel(20, 20, image::Rgba([240, 80, 64, 255]))
            .save(&attachment)
            .unwrap();
        let layers = [ImageLayer {
            id: "right".into(),
            image_url: attachment.to_string_lossy().into_owned(),
            natural_width: 20.,
            natural_height: 20.,
            edge: Edge::Right,
        }];
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 80, |x, y| {
            if (20..90).contains(&x) && (15..75).contains(&y) {
                image::Rgba([64, 112, 192, 255])
            } else {
                image::Rgba([255, 255, 255, 255])
            }
        }));
        for shadow in [0., 50.] {
            let settings = WallpaperSettings {
                balance: true,
                inset: 4.,
                corners: 12.,
                shadow,
                ..WallpaperSettings::default()
            };
            let output = compose_with_layers(Some(&base), 100, 80, &[], &settings, &layers, 1.);
            assert_eq!(output.dimensions(), (181, 83));
            assert_eq!(output.get_pixel(14, 14).0, [64, 112, 192, 255]);
            assert_eq!(output.get_pixel(122, 24).0, [240, 80, 64, 255]);
            if shadow == 0. {
                assert_eq!(output.get_pixel(0, 0).0[3], 0);
                assert_eq!(output.get_pixel(98, 0).0[3], 0);
            }
        }
    }

    #[test]
    fn zero_padding_balanced_unframed_attachment_preview_matches_export() {
        use crate::editor::layers::{Edge, ImageLayer};

        let directory = tempfile::tempdir().unwrap();
        let attachment_path = directory.path().join("right.png");
        RgbaImage::from_fn(20, 20, |x, y| {
            if x == 0 || y == 0 || x == 19 || y == 19 {
                image::Rgba([40, 200, 64, 255])
            } else {
                image::Rgba([240, 80, 64, 255])
            }
        })
        .save(&attachment_path)
        .unwrap();
        let layers = [ImageLayer {
            id: "right".into(),
            image_url: attachment_path.to_string_lossy().into_owned(),
            natural_width: 20.0,
            natural_height: 20.0,
            edge: Edge::Right,
        }];
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 80, |x, y| {
            if (20..90).contains(&x) && (15..75).contains(&y) {
                image::Rgba([64, 112, 192, 255])
            } else {
                image::Rgba([255, 255, 255, 255])
            }
        }));
        assert_eq!(
            balance_bounds(&base.to_rgba8()),
            Some(crate::render::color_detection::ContentBounds {
                top: 5,
                right: 0,
                bottom: 0,
                left: 10,
            })
        );
        for (scale, inset, expected_dimensions, sample_points) in [
            (
                1.0,
                4.0,
                (181, 83),
                [(1, 20), (14, 14), (99, 20), (122, 24)],
            ),
            (
                1.25,
                5.0,
                (185, 85),
                [(1, 20), (15, 15), (101, 20), (125, 25)],
            ),
        ] {
            let settings = WallpaperSettings {
                balance: true,
                inset: 4.0,
                ..WallpaperSettings::default()
            }
            .for_scale(scale);
            assert!(settings.is_active(true));
            assert!(settings.is_active_with_layers(true));
            assert_eq!(settings.layer_inset(true), inset);
            assert!(settings.supports_edge_preview(true));

            let exported =
                compose_with_layers(Some(&base), 100, 80, &[], &settings, &layers, scale);
            assert_eq!(exported.dimensions(), expected_dimensions);

            let (preview, _, composite) = render_backdrop(
                &settings,
                expected_dimensions.0,
                expected_dimensions.1,
                100.0,
                80.0,
                Some("#ffffff".into()),
                &layers,
                Some(&base),
                scale,
                [24, 24, 27],
            )
            .unwrap();
            assert!(composite);
            assert_eq!(
                (
                    u32::from(preview.size(0).width),
                    u32::from(preview.size(0).height)
                ),
                expected_dimensions
            );
            let mut preview_pixels = preview.as_bytes(0).unwrap().to_vec();
            for pixel in preview_pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            let preview =
                RgbaImage::from_raw(expected_dimensions.0, expected_dimensions.1, preview_pixels)
                    .unwrap();
            let changed = exported
                .pixels()
                .zip(preview.pixels())
                .filter(|(actual, expected)| actual != expected)
                .count();
            assert_eq!(changed, 0, "balanced attachment preview/export at {scale}x");

            let [(primary_border_x, primary_border_y), (primary_content_x, primary_content_y), (layer_border_x, layer_border_y), (layer_content_x, layer_content_y)] =
                sample_points;
            assert_eq!(
                exported.get_pixel(primary_border_x, primary_border_y).0,
                [255, 255, 255, 255]
            );
            assert_eq!(
                exported.get_pixel(primary_content_x, primary_content_y).0,
                [64, 112, 192, 255]
            );
            assert_eq!(
                exported.get_pixel(layer_border_x, layer_border_y).0,
                [40, 200, 64, 255]
            );
            assert_eq!(
                exported.get_pixel(layer_content_x, layer_content_y).0,
                [240, 80, 64, 255]
            );
        }
    }

    #[test]
    fn left_framed_attachment_matches_preview_at_fractional_scale() {
        use crate::editor::layers::{Edge, ImageLayer};

        let directory = tempfile::tempdir().unwrap();
        let attachment = directory.path().join("left.png");
        RgbaImage::from_pixel(40, 30, image::Rgba([240, 80, 64, 255]))
            .save(&attachment)
            .unwrap();
        let layers = [ImageLayer {
            id: "left".into(),
            image_url: attachment.to_string_lossy().into_owned(),
            natural_width: 40.0,
            natural_height: 30.0,
            edge: Edge::Left,
        }];
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            80,
            60,
            image::Rgba([64, 112, 192, 255]),
        ));
        let settings = WallpaperSettings {
            inset: 4.0,
            spacing: 6.0,
            ..WallpaperSettings::default()
        }
        .for_scale(1.25);
        let mut settings = settings;
        settings.window_frame.style = "macos-light".into();

        let exported = compose_with_layers(Some(&base), 80, 60, &[], &settings, &layers, 1.25);
        assert_eq!(exported.dimensions(), (168, 105));
        assert_eq!(exported.get_pixel(20, 45).0, [240, 80, 64, 255]);
        assert_eq!(exported.get_pixel(100, 45).0, [64, 112, 192, 255]);
        assert_eq!(exported.get_pixel(100, 10).0, [232, 232, 232, 255]);

        let preview = render_backdrop(
            &settings,
            exported.width(),
            exported.height(),
            80.0,
            60.0,
            None,
            &layers,
            Some(&base),
            1.25,
            [24, 24, 27],
        )
        .unwrap()
        .0;
        let mut preview_pixels = preview.as_bytes(0).unwrap().to_vec();
        for pixel in preview_pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let preview =
            RgbaImage::from_raw(exported.width(), exported.height(), preview_pixels).unwrap();
        for (x, y) in [(20, 45), (100, 45), (100, 10)] {
            assert_eq!(
                preview.get_pixel(x, y).0,
                exported.get_pixel(x, y).0,
                "fractional-scale left attachment preview/export pixel at {x},{y}"
            );
        }
    }

    #[test]
    fn a_blackout_redaction_paints_the_whole_region() {
        let mut canvas = RgbaImage::from_pixel(8, 8, image::Rgba([255, 255, 255, 255]));
        redact_region(&mut canvas, (2, 2, 4, 4), "blackout", 5.0, 1.0);
        assert_eq!(canvas.get_pixel(3, 3).0, [0, 0, 0, 255]);
        assert_eq!(canvas.get_pixel(0, 0).0, [255, 255, 255, 255]);
    }

    #[test]
    fn screenshot_redactions_filter_earlier_annotations_in_order() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            60,
            40,
            image::Rgba([255, 255, 255, 255]),
        ));
        let shape = Annotation::Rectangle {
            id: "shape".into(),
            x: 16.,
            y: 10.,
            width: 2.,
            height: 20.,
            stroke: "#ff0000".into(),
            stroke_width: 1.,
            fill: Some("#ff0000".into()),
        };
        for style in ["blackout", "pixelate", "blur"] {
            let redact = Annotation::Redact {
                id: style.into(),
                x: 10.,
                y: 5.,
                width: 30.,
                height: 30.,
                style: style.into(),
                intensity: 5.,
            };
            let compose_order = |annotations: &[Annotation]| {
                compose(
                    Some(&base),
                    60,
                    40,
                    annotations,
                    &WallpaperSettings::default(),
                    1.,
                )
            };
            let filtered = compose_order(&[shape.clone(), redact.clone()]);
            let above = compose_order(&[redact, shape.clone()]);
            let filtered_pixel = filtered.get_pixel(17, 20).0;
            let above_pixel = above.get_pixel(17, 20).0;
            assert_eq!(above_pixel, [255, 0, 0, 255], "{style}");
            if style == "blackout" {
                assert_eq!(filtered_pixel, [0, 0, 0, 255]);
            } else {
                assert!(filtered_pixel[1] > 0, "{style}: {filtered_pixel:?}");
            }
        }
    }

    #[test]
    fn overlapping_annotations_respect_composition_order() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            100,
            80,
            image::Rgba([64, 128, 192, 255]),
        ));
        let shape = Annotation::Rectangle {
            id: "shape".into(),
            x: 30.,
            y: 20.,
            width: 24.,
            height: 24.,
            stroke: "#ff00ff".into(),
            stroke_width: 1.,
            fill: Some("#ff00ff".into()),
        };
        let blur = Annotation::Redact {
            id: "blur".into(),
            x: 20.,
            y: 15.,
            width: 40.,
            height: 40.,
            style: "blur".into(),
            intensity: 2.,
        };
        let blackout = Annotation::Redact {
            id: "blackout".into(),
            x: 32.,
            y: 22.,
            width: 20.,
            height: 20.,
            style: "blackout".into(),
            intensity: 2.,
        };
        let highlight = Annotation::Highlight {
            id: "highlight".into(),
            points: vec![25., 30., 55., 30.],
            fill: "#ffff00".into(),
            opacity: 0.5,
            stroke_width: 10.,
        };
        for (annotations, expected, corner) in [
            (vec![shape.clone(), blur.clone()], [208, 31, 240, 255], None),
            (vec![blur, shape.clone()], [255, 0, 255, 255], None),
            (
                vec![shape.clone(), blackout.clone()],
                [0, 0, 0, 255],
                Some([0, 0, 0, 255]),
            ),
            (
                vec![blackout.clone(), shape.clone()],
                [255, 0, 255, 255],
                Some([255, 0, 255, 255]),
            ),
            (
                vec![highlight.clone(), shape.clone()],
                [255, 0, 255, 255],
                None,
            ),
            (vec![shape, highlight.clone()], [255, 0, 127, 255], None),
            (
                vec![highlight.clone(), blackout.clone()],
                [0, 0, 0, 255],
                None,
            ),
            (vec![blackout, highlight], [0, 0, 0, 255], None),
        ] {
            let output = compose(
                Some(&base),
                100,
                80,
                &annotations,
                &WallpaperSettings::default(),
                1.,
            );
            let actual = output.get_pixel(40, 30).0;
            assert!(
                actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
                "{annotations:?}: {actual:?} vs {expected:?}"
            );
            if let Some(expected) = corner {
                let actual = output.get_pixel(32, 22).0;
                assert!(
                    actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
                    "{annotations:?}: corner {actual:?} vs {expected:?}"
                );
            }
        }
    }

    #[test]
    fn redactions_sample_the_composited_wallpaper_and_inset() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 80, |x, y| {
            if (30..70).contains(&x) && (20..60).contains(&y) {
                image::Rgba([220, 70, 90, 128])
            } else {
                image::Rgba([40, 120, 180, 255])
            }
        }));
        for (background, inset, x) in [(true, 0., 32.), (false, 8., 32.), (true, 8., -5.)] {
            let mut settings = WallpaperSettings::default();
            settings.set_gradient(background.then(|| preset("ocean").unwrap()));
            settings.padding = 12.;
            settings.inset = inset;
            let annotations = [
                Annotation::Rectangle {
                    id: "before".into(),
                    x: 37.,
                    y: 26.,
                    width: 16.,
                    height: 16.,
                    stroke: "#ff00ff".into(),
                    stroke_width: 1.,
                    fill: Some("#ff00ff".into()),
                },
                Annotation::Redact {
                    id: "blur".into(),
                    x,
                    y: 22.,
                    width: 40.,
                    height: 30.,
                    style: "blur".into(),
                    intensity: 2.,
                },
            ];
            let unannotated = compose(Some(&base), 100, 80, &[], &settings, 1.);
            let mut expected = Canvas::from_pixmap(from_rgba(&unannotated).unwrap());
            let (_, (offset_x, offset_y, _, _)) =
                crate::editor::wallpaper::layout(&settings, 100., 80., 1., false);
            expected.translate(offset_x.round() as f32, offset_y.round() as f32);
            annotation_renderer::draw_all_screenshot(&mut expected, &annotations, 1.);
            let expected = to_rgba(expected.pixmap());
            let actual = compose(Some(&base), 100, 80, &annotations, &settings, 1.);
            let changed = actual
                .pixels()
                .zip(expected.pixels())
                .filter(|(actual, expected)| actual != expected)
                .count();
            assert_eq!(changed, 0, "background {background}, inset {inset}, x {x}");
        }
    }

    #[test]
    fn occluded_backdrop_and_cached_pixmap_match_full_composition_exactly() {
        use base64::Engine;

        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(240, 180, |x, y| {
            image::Rgba([((x * 5) & 255) as u8, ((y * 7) & 255) as u8, 180, 255])
        }));
        let wall = RgbaImage::from_fn(320, 240, |x, y| {
            image::Rgba([
                ((x * 3) & 255) as u8,
                ((y * 11) & 255) as u8,
                ((x + y) & 255) as u8,
                255,
            ])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(wall)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let data_url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(png.into_inner())
        );
        let (primary, opaque) = gradient::premultiply_dynamic_image(&base).unwrap();
        assert!(opaque);

        for (corners, shadow, inset, use_svg) in [
            (0.0, 0.0, 0.0, false),
            (24.0, 0.0, 0.0, false),
            (16.0, 50.0, 0.0, false),
            (12.0, 30.0, 10.0, false),
            (0.0, 0.0, 0.0, true),
            (20.0, 40.0, 0.0, true),
        ] {
            let mut settings = WallpaperSettings {
                padding: 40.0,
                corners,
                shadow,
                inset,
                ..WallpaperSettings::default()
            };
            if use_svg {
                settings.set_gradient(preset("violet-dune"));
            } else {
                settings.set_background_image(Some(data_url.clone()));
            }
            let occluded = compose_wallpaper(&primary, true, &settings, 1.0, None, false, 1.0);
            let full = compose_wallpaper(&primary, false, &settings, 1.0, None, false, 1.0);
            let w = full.width() as usize;
            for (idx, (a, b)) in occluded
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .zip(full.data().as_chunks::<4>().0.iter())
                .enumerate()
            {
                assert!(
                    a.iter().zip(b.iter()).all(|(x, y)| x.abs_diff(*y) <= 1),
                    "mismatch for corners={corners} shadow={shadow} inset={inset} svg={use_svg} at ({}, {}): occluded={a:?} vs full={b:?}",
                    idx % w,
                    idx / w
                );
            }

            let exported = compose(Some(&base), 240, 180, &[], &settings, 1.0);
            let inset_color = (inset > 0.0)
                .then(|| {
                    crate::render::color_detection::dominant_inset_color(
                        primary.as_ref(),
                        crate::render::color_detection::ContentBounds::default(),
                    )
                })
                .flatten();
            let ((w, h), _) = crate::editor::wallpaper::layout(&settings, 240.0, 180.0, 1.0, false);
            let (w, h) = (w.round() as u32, h.round() as u32);
            let a = render_backdrop(
                &settings,
                w,
                h,
                240.0,
                180.0,
                inset_color.clone(),
                &[],
                Some(&base),
                1.0,
                [24, 24, 27],
            )
            .unwrap();
            let b = render_backdrop_cached(
                &settings,
                w,
                h,
                240.0,
                180.0,
                inset_color,
                &[],
                Some(&base),
                Some((&primary, true)),
                None,
                1.0,
                [24, 24, 27],
                false,
                1.0,
            )
            .unwrap();
            assert_eq!(a.0.as_bytes(0), b.backdrop.as_bytes(0));
            assert_eq!(a.2, b.composite);
            if b.composite {
                let mut preview_rgba = b.backdrop.as_bytes(0).unwrap().to_vec();
                for pixel in preview_rgba.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
                assert!(
                    preview_rgba == exported.as_raw().as_slice(),
                    "preview/export mismatch for corners={corners} shadow={shadow} inset={inset} svg={use_svg}"
                );
            }
        }
    }

    #[test]
    fn screenshot_blur_matches_electron_over_wallpaper_and_inset() {
        use crate::editor::wallpaper::GradientOption;

        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 80, |x, y| {
            if (30..70).contains(&x) && (20..60).contains(&y) {
                image::Rgba([220, 70, 90, 128])
            } else {
                image::Rgba([40, 120, 180, 255])
            }
        }));
        let cases = [
            (
                true,
                0.,
                32.,
                [
                    (32, [96, 99, 150, 255]),
                    (40, [121, 90, 135, 255]),
                    (50, [127, 87, 131, 255]),
                    (71, [77, 106, 159, 255]),
                ],
            ),
            (
                false,
                8.,
                32.,
                [
                    (32, [98, 104, 152, 255]),
                    (40, [122, 97, 139, 255]),
                    (50, [129, 95, 135, 255]),
                    (71, [78, 109, 161, 255]),
                ],
            ),
            (
                true,
                8.,
                -5.,
                [
                    (-5, [38, 115, 178, 255]),
                    (0, [39, 118, 179, 255]),
                    (26, [70, 112, 165, 255]),
                    (34, [105, 103, 148, 255]),
                ],
            ),
        ];
        for (background, inset, x, samples) in cases {
            let mut settings = WallpaperSettings::default();
            settings.set_gradient(background.then(|| GradientOption {
                id: "solid".into(),
                colors: vec!["#2468ac".into()],
                angle: 0.,
            }));
            settings.padding = 12.;
            settings.inset = inset;
            let annotation = Annotation::Redact {
                id: "blur".into(),
                x,
                y: 22.,
                width: 40.,
                height: 30.,
                style: "blur".into(),
                intensity: 2.,
            };
            let actual = compose(Some(&base), 100, 80, &[annotation], &settings, 1.);
            let offset = (12. + inset) as i32;
            for (sample_x, expected) in samples {
                let pixel = actual
                    .get_pixel((offset + sample_x) as u32, (offset + 37) as u32)
                    .0;
                assert!(
                    pixel.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 3),
                    "background {background}, inset {inset}, x {sample_x}: {pixel:?} vs {expected:?}"
                );
            }
        }
    }

    #[test]
    fn removing_a_redaction_does_not_clip_other_annotations() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            100,
            80,
            image::Rgba([40, 120, 180, 255]),
        ));
        let mut settings = WallpaperSettings::default();
        settings.set_gradient(preset("ocean"));
        settings.padding = 12.;
        let shape = Annotation::Rectangle {
            id: "edge".into(),
            x: -6.,
            y: 24.,
            width: 12.,
            height: 12.,
            stroke: "#ff00ff".into(),
            stroke_width: 1.,
            fill: Some("#ff00ff".into()),
        };
        let redact = Annotation::Redact {
            id: "redact".into(),
            x: 60.,
            y: 20.,
            width: 10.,
            height: 10.,
            style: "blackout".into(),
            intensity: 2.,
        };
        let without = compose(
            Some(&base),
            100,
            80,
            std::slice::from_ref(&shape),
            &settings,
            1.,
        );
        let with = compose(Some(&base), 100, 80, &[shape, redact], &settings, 1.);
        assert_eq!(without.get_pixel(9, 42).0, [255, 0, 255, 255]);
        assert_eq!(with.get_pixel(9, 42), without.get_pixel(9, 42));
    }

    #[test]
    fn screenshot_pixelation_averages_fixed_size_blocks() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(30, 1, |x, _| {
            let red = match x {
                0..=7 => 10,
                8..=14 => 20,
                15..=22 => 30,
                _ => 40,
            };
            image::Rgba([red, 0, 0, 255])
        }));
        let annotation = Annotation::Redact {
            id: "pixelate".into(),
            x: 0.,
            y: 0.,
            width: 30.,
            height: 1.,
            style: "pixelate".into(),
            intensity: 5.,
        };
        let actual = compose(
            Some(&base),
            30,
            1,
            &[annotation],
            &WallpaperSettings::default(),
            1.,
        );
        for x in 0..30 {
            let expected = match x {
                0..=7 => 10,
                8..=15 => 21,
                16..=23 => 31,
                _ => 40,
            };
            assert_eq!(actual.get_pixel(x, 0).0, [expected, 0, 0, 255], "x={x}");
        }
    }

    #[test]
    fn screenshot_pixelation_matches_electron_with_alpha_clipping_and_scale() {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(30, 2, |x, y| {
            let red = match x {
                0..=7 => 10,
                8..=14 => 20,
                15..=22 => 30,
                _ => 40,
            };
            image::Rgba([
                red,
                if y == 0 { 100 } else { 200 },
                60,
                if x % 3 == 0 { 128 } else { 255 },
            ])
        }));
        for (start, scale, samples) in [
            (
                0.,
                1.,
                vec![
                    (0, [10, 150, 60, 207]),
                    (8, [21, 150, 60, 207]),
                    (16, [31, 150, 59, 223]),
                    (24, [40, 150, 60, 213]),
                ],
            ),
            (
                -3.,
                1.,
                vec![
                    (0, [10, 150, 60, 207]),
                    (8, [21, 150, 60, 207]),
                    (16, [31, 150, 59, 223]),
                    (24, [40, 150, 60, 213]),
                    (27, [40, 100, 60, 128]),
                    (29, [40, 100, 60, 255]),
                ],
            ),
            (
                0.,
                2.,
                vec![(0, [16, 150, 60, 207]), (16, [35, 150, 61, 219])],
            ),
        ] {
            let annotation = Annotation::Redact {
                id: "pixelate".into(),
                x: start,
                y: 0.,
                width: 30.,
                height: 2.,
                style: "pixelate".into(),
                intensity: 5.,
            };
            let actual = compose(
                Some(&base),
                30,
                2,
                &[annotation],
                &WallpaperSettings::default(),
                scale,
            );
            for (x, expected) in samples {
                let pixel = actual.get_pixel(x, 0).0;
                assert!(
                    pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
                    "x={x}, start={start}, scale={scale}: {pixel:?} vs {expected:?}"
                );
            }
        }
    }

    #[test]
    fn shadow_strength_follows_the_renderer_curve() {
        assert!(image_shadow(0.0).is_none());
        let shadow = image_shadow(100.0).expect("shadow");
        assert_eq!(shadow.blur, 50.0);
        assert_eq!(shadow.offset_y, 15.0);
        assert!((shadow.color.alpha() - 0.5).abs() < 0.01);
    }
}
