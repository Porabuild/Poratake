use tiny_skia::{Color, FillRule, Pixmap};

use crate::editor::annotations::Annotation;
use crate::editor::effects::ExtraAnnotation;
use crate::editor::wallpaper::WallpaperSettings;
use crate::render::canvas::{paint_rounded_shadow, rounded_rect_path, Canvas, Shadow};
use crate::render::{annotations as annotation_renderer, color, gradient};

use super::backdrop_cache::{paint_backdrop, paint_backdrop_excluding};
use super::draw_extras_with_source;

/// Lays the primary image and its attached layers out on one surface.
pub(super) fn compose_layers(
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

pub(super) fn compose_layered_wallpaper(
    primary: &Pixmap,
    wallpaper: &WallpaperSettings,
    layers: &[crate::editor::layers::ImageLayer],
    annotations: &[Annotation],
    extras: &[ExtraAnnotation],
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
    let inner_corners = if inset <= 0.0 {
        radius
    } else {
        (radius - inset as f32).max(0.0)
    };
    draw_extras_with_source(
        &mut canvas,
        extras,
        (
            f64::from(crop_offset.0),
            f64::from(crop_offset.1),
            f64::from(primary.width()),
            f64::from(primary.height()),
        ),
        inner_corners,
    );
    Some(canvas.into_pixmap())
}

pub(super) fn compose_framed_layers(
    primary: &Pixmap,
    wallpaper: &WallpaperSettings,
    layers: &[crate::editor::layers::ImageLayer],
    annotations: &[Annotation],
    extras: &[ExtraAnnotation],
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
    draw_extras_with_source(
        &mut canvas,
        extras,
        (
            f64::from(crop_offset.0),
            f64::from(crop_offset.1),
            f64::from(primary.width()),
            f64::from(primary.height()),
        ),
        0.0,
    );
    Some(canvas.into_pixmap())
}

/// Crops the uniform margin the balance option removes, or `None` when there
/// is nothing to trim.
pub(super) fn balance_crop(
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

pub(super) fn compose_wallpaper(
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

pub(super) fn image_shadow_at_scale(shadow: f64, scale: f64) -> Option<Shadow> {
    image_shadow(shadow).map(|mut shadow| {
        shadow.blur *= scale as f32;
        shadow.offset_y *= scale as f32;
        shadow
    })
}
