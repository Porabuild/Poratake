//! Export composition for the image editor. Annotations go through the shared
//! rasterizer in `crate::render`, the same one the video editor composites
//! with, so a saved or copied image matches the editor preview.

use image::RgbaImage;
use tiny_skia::Pixmap;

use crate::editor::annotations::Annotation;
use crate::editor::effects::ExtraAnnotation;
use crate::editor::wallpaper::WallpaperSettings;
#[cfg(test)]
use crate::render::canvas::paint_rounded_shadow;
#[cfg(test)]
use crate::render::canvas::rounded_rect_path;
use crate::render::canvas::Canvas;
use crate::render::color_detection::balance_pixmap;
use crate::render::{annotations as annotation_renderer, gradient};
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use tiny_skia::{Color, FillRule};

#[cfg(any(test, feature = "parity"))]
pub use crate::render::color_detection::balance_rgba as balance_bounds;

mod backdrop;
mod backdrop_cache;
mod layers;

pub(crate) use backdrop::preview_backdrop_scale;
#[cfg(target_os = "macos")]
pub use backdrop::render_rounded_preview_with_pixmap;
pub use backdrop::{
    backdrop_needs_primary_pixmap, from_rgba, redact_region, render_backdrop_cached, to_rgba,
};
#[cfg(test)]
pub use backdrop::{from_dynamic_image, render_backdrop};
pub use backdrop_cache::clear_caches;
#[cfg(test)]
pub(crate) use backdrop_cache::has_cached_pure_background;
pub(crate) use backdrop_cache::render_image;
pub use layers::image_shadow;

use backdrop::into_rgba;
#[cfg(test)]
use backdrop_cache::{
    composite_tiles, paint_backdrop, paint_background_source, pure_background_key,
    PureBackgroundCache,
};
use layers::{
    balance_crop, compose_framed_layers, compose_layered_wallpaper, compose_layers,
    compose_wallpaper,
};

#[cfg(test)]
mod attachment_tests;
#[cfg(test)]
mod layer_tests;
#[cfg(test)]
mod redaction_tests;
#[cfg(test)]
mod tests;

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
    compose_base_with_extras(
        base,
        width,
        height,
        annotations,
        &[],
        wallpaper,
        layers,
        frame_scale,
    )
}

pub(crate) fn draw_extras_with_source(
    canvas: &mut Canvas,
    extras: &[ExtraAnnotation],
    bounds: (f64, f64, f64, f64),
    corners: f32,
) {
    if extras.is_empty() {
        return;
    }
    let source = extras
        .iter()
        .any(|item| matches!(item, ExtraAnnotation::Magnifier { .. }))
        .then(|| canvas.pixmap().clone());
    crate::editor::effects::draw_all_extras(canvas, source.as_ref(), extras, bounds, corners, None);
}

pub(crate) fn compose_base_with_extras(
    base: Option<CompositionBase<'_>>,
    width: u32,
    height: u32,
    annotations: &[Annotation],
    extras: &[ExtraAnnotation],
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
            extras,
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
        compose_layered_wallpaper(
            primary,
            wallpaper,
            layers,
            annotations,
            extras,
            frame_scale,
            offset,
        )
    } else {
        None
    };
    if let Some(composed) = layered_wallpaper {
        return into_rgba(composed);
    }

    let composited_primary = base.is_some() && composites_primary_backdrop(wallpaper, layers);
    if !composited_primary {
        annotation_renderer::draw_all_screenshot(&mut canvas, annotations, frame_scale);
        draw_extras_with_source(
            &mut canvas,
            extras,
            (0.0, 0.0, f64::from(width), f64::from(height)),
            0.0,
        );
        if !annotations.is_empty() || !extras.is_empty() {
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
    let corners = if wallpaper.inset <= 0.0
        && crate::render::window_frame::theme(&wallpaper.window_frame.style).is_none()
    {
        wallpaper.corners.max(0.0) as f32
    } else {
        0.0
    };
    draw_extras_with_source(
        &mut canvas,
        extras,
        (
            f64::from(crop.left),
            f64::from(crop.top),
            f64::from(width.saturating_sub(crop.left + crop.right)),
            f64::from(height.saturating_sub(crop.top + crop.bottom)),
        ),
        corners,
    );
    into_rgba(canvas.into_pixmap())
}
