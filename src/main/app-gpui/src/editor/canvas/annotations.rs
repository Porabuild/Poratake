use gpui::{px, Hsla, Pixels};
use herogpui::gpui;

use crate::editor::annotations::{normalize_rect, Annotation, Point};
use crate::editor::preview_raster;
use crate::theme::color::Srgba;

use super::drawing::{
    at_point, draw_annotation, draw_extra_selection_handles, draw_selection_handles, ellipse_path,
    halo_ellipse, halo_rect, paint_blackout_quad, paint_fast_rectangle, paint_selection_halo,
    stroked, HALO_STROKE,
};
use super::CanvasSnapshot;

pub(super) fn paint_selection_handles(
    window: &mut gpui::Window,
    snapshot: &CanvasSnapshot,
    primary: Hsla,
    primary_fg: Hsla,
) {
    let [selected] = snapshot.selected.as_slice() else {
        return;
    };
    if let Some(annotation) = snapshot
        .annotations
        .iter()
        .find(|annotation| annotation.id() == selected)
    {
        draw_selection_handles(window, annotation, snapshot.zoom, primary, primary_fg);
        return;
    }
    if let Some(extra) = snapshot
        .draft_extra
        .as_ref()
        .filter(|extra| extra.id() == selected)
        .or_else(|| {
            snapshot
                .extra_annotations
                .iter()
                .find(|extra| extra.id() == selected)
        })
    {
        draw_extra_selection_handles(window, extra, snapshot.zoom, primary, primary_fg);
    }
}

pub(super) fn paint_annotations(
    window: &mut gpui::Window,
    bounds: gpui::Bounds<Pixels>,
    #[cfg_attr(
        target_os = "linux",
        expect(
            unused_variables,
            reason = "the Linux renderer rounds source rectangles"
        )
    )]
    stage_bounds: Option<gpui::Bounds<Pixels>>,
    snapshot: &CanvasSnapshot,
    halo: Hsla,
    stage_background: [u8; 3],
    stage_surface: [u8; 3],
    transparent_backdrop: bool,
) {
    let origin = bounds.origin;
    let zoom = snapshot.zoom;
    let align_to_composition_grid = snapshot.backdrop_composite
        && !snapshot.layers.is_empty()
        && crate::render::window_frame::theme(&snapshot.wallpaper.window_frame.style).is_some();
    let (surface_image, offset_x, offset_y) = if snapshot.backdrop_composite {
        let (width, height) = crate::editor::wallpaper::balanced_size(
            f64::from(snapshot.image_width),
            f64::from(snapshot.image_height),
            snapshot.balance_crop,
            false,
        );
        let layer_inset = snapshot.wallpaper.layer_inset(!snapshot.layers.is_empty());
        let title_bar = crate::render::window_frame::title_bar_height(
            &snapshot.wallpaper.window_frame.style,
            snapshot.frame_scale,
        );
        let layer_title_bar = if snapshot.layers.is_empty() {
            0.0
        } else {
            title_bar
        };
        let layout = crate::editor::layers::compute_with_title_bar(
            width,
            height,
            &snapshot.layers,
            snapshot.spacing.max(0.0),
            layer_inset,
            layer_title_bar,
        );
        let (canvas, (x, y, _, _)) = crate::editor::wallpaper::layout(
            &snapshot.wallpaper,
            layout.width,
            layout.height,
            snapshot.frame_scale,
            !snapshot.layers.is_empty(),
        );
        let (x, y) = if align_to_composition_grid {
            crate::editor::wallpaper::centered_raster_offset(canvas, (x, y))
        } else {
            (x.round(), y.round())
        };
        let (crop_left, crop_top, _, _) = snapshot.balance_crop.unwrap_or_default();
        (
            snapshot.backdrop.as_ref(),
            x + layout.primary.x + layer_inset - f64::from(crop_left),
            y + layout.primary.y + layer_inset + title_bar - f64::from(crop_top),
        )
    } else {
        (snapshot.image.as_ref(), 0.0, 0.0)
    };
    let surface = preview_raster::Surface {
        image_id: surface_image.map(|image| image.id),
        width: surface_image.map_or(snapshot.image_width.max(0.0) as u32, |image| {
            image.size(0).width.into()
        }),
        height: surface_image.map_or(snapshot.image_height.max(0.0) as u32, |image| {
            image.size(0).height.into()
        }),
        offset_x,
        offset_y,
        source_is_composed: snapshot.backdrop_composite,
        align_to_composition_grid,
        native_scale: snapshot.frame_scale,
        rounded_clip: None,
        pixels: surface_image.and_then(|image| image.as_bytes(0)),
        matte: snapshot.backdrop_composite.then_some(stage_background),
        matte_image: None,
        composite_backdrop: false,
    };
    let framed_active = snapshot
        .wallpaper
        .is_active_with_layers(!snapshot.layers.is_empty());
    let (stage_clip, matte_image) = if snapshot.backdrop_composite {
        (
            (
                -surface.offset_x,
                -surface.offset_y,
                f64::from(surface.width) - surface.offset_x,
                f64::from(surface.height) - surface.offset_y,
            ),
            None,
        )
    } else if framed_active {
        let (width, height) = crate::editor::wallpaper::balanced_size(
            f64::from(snapshot.image_width),
            f64::from(snapshot.image_height),
            snapshot.balance_crop,
            !snapshot.layers.is_empty()
                && !snapshot.wallpaper.supports_edge_preview(true)
                && crate::render::window_frame::theme(&snapshot.wallpaper.window_frame.style)
                    .is_none(),
        );
        let layer_inset = snapshot.wallpaper.layer_inset(!snapshot.layers.is_empty());
        let title_bar = crate::render::window_frame::title_bar_height(
            &snapshot.wallpaper.window_frame.style,
            snapshot.frame_scale,
        );
        let layer_title_bar = if snapshot.layers.is_empty() {
            0.0
        } else {
            title_bar
        };
        let group = crate::editor::layers::compute_with_title_bar(
            width,
            height,
            &snapshot.layers,
            snapshot.spacing.max(0.0),
            layer_inset,
            layer_title_bar,
        );
        let ((canvas_w, canvas_h), (x, y, _, _)) = crate::editor::wallpaper::layout(
            &snapshot.wallpaper,
            group.width,
            group.height,
            snapshot.frame_scale,
            !snapshot.layers.is_empty(),
        );
        let (crop_left, crop_top, _, _) = snapshot.balance_crop.unwrap_or_default();
        let (x, y) = if snapshot.rounded_matte.is_some()
            || crate::editor::export::composites_primary_backdrop(
                &snapshot.wallpaper,
                &snapshot.layers,
            )
            || (crate::render::window_frame::theme(&snapshot.wallpaper.window_frame.style)
                .is_some()
                && snapshot.layers.is_empty()
                && !snapshot.wallpaper.balance)
        {
            (x.round(), y.round())
        } else {
            (x, y)
        };
        let origin_x = x + group.primary.x + layer_inset - f64::from(crop_left);
        let origin_y = y + group.primary.y + layer_inset + title_bar - f64::from(crop_top);
        let matte = if transparent_backdrop {
            snapshot
                .rounded_matte
                .as_deref()
                .or(snapshot.backdrop.as_deref())
                .map(|image| (image, origin_x, origin_y))
        } else {
            None
        };
        let (stage_w, stage_h) = if let Some((image, _, _)) = matte {
            let size = image.size(0);
            (
                f64::from(u32::from(size.width)),
                f64::from(u32::from(size.height)),
            )
        } else {
            (canvas_w.round(), canvas_h.round())
        };
        (
            (-origin_x, -origin_y, stage_w - origin_x, stage_h - origin_y),
            matte,
        )
    } else {
        (
            (
                0.0,
                0.0,
                f64::from(snapshot.image_width),
                f64::from(snapshot.image_height),
            ),
            None,
        )
    };
    let redaction_surface = preview_raster::Surface {
        matte: Some(if matte_image.is_some() {
            stage_background
        } else {
            stage_surface
        }),
        matte_image,
        rounded_clip: snapshot.rounded_matte.as_ref().and_then(|_| {
            matte_image.map(|(_, x, y)| preview_raster::RoundedClip {
                width: snapshot.image_width as u32,
                height: snapshot.image_height as u32,
                offset_x: x as i64,
                offset_y: y as i64,
                edges: &snapshot.preview_edges,
            })
        }),
        composite_backdrop: matte_image.is_some()
            && crate::editor::export::composites_primary_backdrop(
                &snapshot.wallpaper,
                &snapshot.layers,
            ),
        ..surface
    };
    let scale = f64::from(zoom) * f64::from(window.scale_factor());
    let interactive_transform = snapshot.moving || snapshot.resizing;
    let editor_id = snapshot.image.as_ref().map(|image| image.id);
    preview_raster::advance_frame();

    let committed_paints = crate::render::annotations::screenshot_paints(
        snapshot
            .annotations
            .iter()
            .filter(|annotation| snapshot.editing_text.as_deref() != Some(annotation.id())),
    );
    let draft = snapshot.draft.as_ref().filter(|annotation| {
        snapshot.editing_text.as_deref() != Some(annotation.id())
            && !matches!(
                annotation,
                Annotation::Redact { width, height, .. }
                    if width.abs() <= 0.0 || height.abs() <= 0.0
            )
    });

    let needs_backdrop_matte = !snapshot.image_opaque
        || snapshot.rounded_matte.is_some()
        || redaction_surface.composite_backdrop
        || committed_paints
            .iter()
            .map(|paint| paint.annotation())
            .chain(draft)
            .any(|annotation| match annotation {
                Annotation::Redact { style, .. } if style != "blackout" => {
                    let (l, t, r, b) = annotation.bounds();
                    l < 0.0
                        || t < 0.0
                        || r > f64::from(snapshot.image_width)
                        || b > f64::from(snapshot.image_height)
                }
                _ => false,
            });

    let stable_surface = preview_raster::Surface {
        matte_image: if needs_backdrop_matte {
            redaction_surface.matte_image
        } else {
            None
        },
        rounded_clip: redaction_surface.rounded_clip,
        composite_backdrop: redaction_surface.composite_backdrop,
        matte: if snapshot.backdrop_composite {
            surface.matte
        } else if needs_backdrop_matte {
            redaction_surface.matte
        } else {
            None
        },
        ..surface
    };
    let composite_surface = if snapshot.backdrop_composite {
        &surface
    } else {
        &stable_surface
    };

    let layer_backing = if cfg!(any(target_os = "macos", windows))
        && (!framed_active || snapshot.backdrop.is_some())
        && (snapshot.backdrop_composite || snapshot.balance_crop.is_none())
    {
        preview_raster::LayerBacking::Image
    } else {
        preview_raster::LayerBacking::Effects
    };

    let paint_effect = |window: &mut gpui::Window, patch: preview_raster::PatchImage| {
        paint_patch(
            window,
            origin,
            zoom,
            patch.image,
            patch.x,
            patch.y,
            patch.width,
            patch.height,
            None,
        );
    };
    let paint_layer = |window: &mut gpui::Window, patch: preview_raster::PatchImage| {
        #[cfg(any(target_os = "macos", windows))]
        if let Some((visible, image)) =
            stage_patch_bounds(window, stage_bounds.unwrap_or(bounds), stage_clip, &patch)
        {
            let _ = window.paint_image(
                visible,
                image,
                gpui::Corners::default(),
                patch.image,
                0,
                false,
            );
            return;
        }
        paint_effect(window, patch);
    };

    let settled_layer = |slot: preview_raster::LayerSlot, annotation: &Annotation| {
        if matches!(
            annotation,
            Annotation::Highlight { .. } | Annotation::Redact { .. }
        ) {
            return None;
        }
        preview_raster::composite_layer(
            editor_id,
            slot,
            &[crate::render::annotations::ScreenshotPaint::Annotation(
                annotation,
            )],
            composite_surface,
            stage_clip,
            preview_raster::LayerBacking::Transparent,
        )
    };

    let selected_single = match snapshot.selected.as_slice() {
        [single] => Some(single.as_str()),
        _ => None,
    };

    if let Some(selected_id) = selected_single {
        let mut below_paints = Vec::new();
        let mut above_paints = Vec::new();
        let mut selected_ann: Option<&Annotation> = None;
        for paint in &committed_paints {
            if paint.annotation().id() == selected_id {
                if selected_ann.is_none() {
                    selected_ann = Some(paint.annotation());
                }
            } else if selected_ann.is_none() {
                below_paints.push(*paint);
            } else {
                above_paints.push(*paint);
            }
        }
        let above_has_effect_redact = above_paints.iter().any(|paint| {
            matches!(
                paint,
                crate::render::annotations::ScreenshotPaint::Annotation(Annotation::Redact {
                    style,
                    ..
                }) if style == "blur" || style == "pixelate"
            )
        });
        let selected_overlay = selected_ann.is_some_and(|annotation| {
            matches!(
                annotation,
                Annotation::Highlight { .. }
                    | Annotation::Redact { .. }
                    | Annotation::Rectangle { .. }
                    | Annotation::Circle { .. }
            )
        });
        let above_blends_with_selection = above_has_effect_redact
            || above_paints
                .iter()
                .any(|paint| matches!(paint.annotation(), Annotation::Highlight { .. }));
        if !interactive_transform && above_blends_with_selection {
            if let Some(patch) = preview_raster::composite_layer(
                editor_id,
                preview_raster::LayerSlot::Committed,
                &committed_paints,
                composite_surface,
                stage_clip,
                layer_backing,
            ) {
                paint_layer(window, patch);
            }
            if let Some(annotation) = selected_ann {
                paint_overlay_selection_halo(window, origin, annotation, zoom, scale, halo, false);
            }
        } else {
            let has_below = !below_paints.is_empty();
            if let Some(patch) = preview_raster::composite_layer(
                editor_id,
                preview_raster::LayerSlot::Below,
                &below_paints,
                composite_surface,
                stage_clip,
                layer_backing,
            ) {
                paint_layer(window, patch);
            }
            if let Some(annotation) = selected_ann {
                if !selected_overlay {
                    paint_selection_halo(
                        window,
                        origin,
                        annotation,
                        zoom,
                        scale,
                        halo,
                        snapshot.moving,
                    );
                }
                let settled_layer = settled_layer(preview_raster::LayerSlot::Selected, annotation);
                match settled_layer {
                    Some(patch) => paint_layer(window, patch),
                    None => paint_active_annotation(
                        window,
                        origin,
                        editor_id,
                        has_below.then_some(preview_raster::LayerSlot::Below),
                        annotation,
                        composite_surface,
                        zoom,
                        scale,
                        interactive_transform,
                    ),
                }
            }
            if let Some(patch) = preview_raster::composite_layer(
                editor_id,
                preview_raster::LayerSlot::Above,
                &above_paints,
                composite_surface,
                stage_clip,
                preview_raster::LayerBacking::Transparent,
            ) {
                paint_layer(window, patch);
            }
            if above_has_effect_redact {
                for paint in &above_paints {
                    if matches!(
                        paint,
                        crate::render::annotations::ScreenshotPaint::Annotation(
                            Annotation::Redact { style, .. }
                        ) if style == "blur" || style == "pixelate"
                    ) {
                        if let Some(patch) = preview_raster::effect_over_layer(
                            editor_id,
                            has_below.then_some(preview_raster::LayerSlot::Below),
                            *paint,
                            composite_surface,
                            scale,
                            interactive_transform,
                        ) {
                            paint_effect(window, patch);
                        }
                    }
                }
            }
            if selected_overlay {
                if let Some(annotation) = selected_ann {
                    paint_overlay_selection_halo(
                        window,
                        origin,
                        annotation,
                        zoom,
                        scale,
                        halo,
                        snapshot.moving,
                    );
                }
            }
        }
    } else if interactive_transform && snapshot.selected.len() >= 2 {
        let mut stationary_paints = Vec::new();
        let mut active_annotations: Vec<&Annotation> = Vec::new();
        for paint in &committed_paints {
            if snapshot
                .selected
                .iter()
                .any(|id| id == paint.annotation().id())
            {
                if matches!(
                    paint,
                    crate::render::annotations::ScreenshotPaint::Annotation(_)
                ) {
                    active_annotations.push(paint.annotation());
                }
            } else {
                stationary_paints.push(*paint);
            }
        }
        let has_below = !stationary_paints.is_empty();
        if let Some(patch) = preview_raster::composite_layer(
            editor_id,
            preview_raster::LayerSlot::Below,
            &stationary_paints,
            composite_surface,
            stage_clip,
            layer_backing,
        ) {
            paint_layer(window, patch);
        }
        for annotation in active_annotations {
            paint_active_annotation(
                window,
                origin,
                editor_id,
                has_below.then_some(preview_raster::LayerSlot::Below),
                annotation,
                composite_surface,
                zoom,
                scale,
                true,
            );
        }
    } else if let Some(patch) = preview_raster::composite_layer(
        editor_id,
        preview_raster::LayerSlot::Committed,
        &committed_paints,
        composite_surface,
        stage_clip,
        layer_backing,
    ) {
        paint_layer(window, patch);
    }

    if let Some(draft) = draft {
        let base_slot = (!committed_paints.is_empty() && selected_single.is_none())
            .then_some(preview_raster::LayerSlot::Committed);
        match settled_layer(preview_raster::LayerSlot::Draft, draft) {
            Some(patch) => paint_layer(window, patch),
            None => paint_draft_annotation(
                window,
                origin,
                editor_id,
                base_slot,
                draft,
                composite_surface,
                zoom,
                scale,
                halo,
            ),
        }
    }

    if !snapshot.extra_annotations.is_empty() || snapshot.draft_extra.is_some() {
        let image_rect = match snapshot.balance_crop {
            Some((left, top, right, bottom)) => (
                f64::from(left),
                f64::from(top),
                f64::from(snapshot.image_width - left - right).max(1.0),
                f64::from(snapshot.image_height - top - bottom).max(1.0),
            ),
            None => (
                0.0,
                0.0,
                f64::from(snapshot.image_width),
                f64::from(snapshot.image_height),
            ),
        };
        let image_corners = if !snapshot
            .wallpaper
            .is_active_with_layers(!snapshot.layers.is_empty())
            || crate::render::window_frame::theme(&snapshot.wallpaper.window_frame.style).is_some()
        {
            0.0
        } else if snapshot.layers.is_empty() {
            if snapshot.wallpaper.inset <= 0.0 {
                snapshot.wallpaper.corners.max(0.0) as f32
            } else {
                0.0
            }
        } else {
            (snapshot.wallpaper.corners.max(0.0) - snapshot.wallpaper.inset.max(0.0)).max(0.0)
                as f32
        };
        if let Some(patch) = preview_raster::extras_layer(
            editor_id,
            &committed_paints,
            &snapshot.extra_annotations,
            snapshot.draft_extra.as_ref(),
            snapshot.editing_callout.as_deref(),
            image_rect,
            image_corners,
            composite_surface,
            stage_clip,
            interactive_transform,
        ) {
            paint_layer(window, patch);
        }
        let paint_extra_halo =
            |window: &mut gpui::Window, extra: &crate::editor::effects::ExtraAnnotation| {
                if snapshot.selected.iter().any(|id| id == extra.id()) {
                    let (rx, ry, rw, rh) = extra.rect();
                    halo_rect(window, rx, ry, rw, rh, HALO_STROKE, zoom, halo);
                }
            };
        let mut draft_used = false;
        for extra in &snapshot.extra_annotations {
            if let Some(draft) = snapshot
                .draft_extra
                .as_ref()
                .filter(|draft| draft.id() == extra.id())
            {
                draft_used = true;
                paint_extra_halo(window, draft);
            } else {
                paint_extra_halo(window, extra);
            }
        }
        if !draft_used {
            if let Some(draft) = snapshot.draft_extra.as_ref() {
                paint_extra_halo(window, draft);
            }
        }
    }
    preview_raster::end_frame(window);
}

pub(super) fn paint_active_annotation(
    window: &mut gpui::Window,
    origin: gpui::Point<Pixels>,
    editor_id: Option<gpui::ImageId>,
    base_slot: Option<preview_raster::LayerSlot>,
    annotation: &Annotation,
    surface: &preview_raster::Surface,
    zoom: f32,
    scale: f64,
    interactive: bool,
) {
    if matches!(annotation, Annotation::Redact { style, .. } if style == "blackout") {
        paint_blackout_quad(window, origin, annotation, zoom);
        return;
    }
    if interactive {
        if matches!(annotation, Annotation::Rectangle { .. }) {
            paint_fast_rectangle(window, origin, annotation, zoom);
            return;
        }
        if matches!(
            annotation,
            Annotation::Circle { .. } | Annotation::Line { .. } | Annotation::Arrow { .. }
        ) {
            draw_annotation(window, annotation, zoom);
            return;
        }
    }
    let needs_effect_layer = match annotation {
        Annotation::Redact { style, .. } => style == "blur" || style == "pixelate",
        Annotation::Highlight { .. } => !interactive,
        _ => false,
    };
    if needs_effect_layer {
        if let Some(patch) = preview_raster::effect_over_layer(
            editor_id,
            base_slot,
            crate::render::annotations::ScreenshotPaint::Annotation(annotation),
            surface,
            scale,
            interactive,
        ) {
            paint_patch(
                window,
                origin,
                zoom,
                patch.image,
                patch.x,
                patch.y,
                patch.width,
                patch.height,
                None,
            );
        }
        return;
    }
    if let Some(patch) = preview_raster::sprite_image(annotation, scale) {
        paint_patch(
            window,
            origin,
            zoom,
            patch.image,
            patch.x,
            patch.y,
            patch.width,
            patch.height,
            None,
        );
    }
}

pub(super) fn paint_draft_annotation(
    window: &mut gpui::Window,
    origin: gpui::Point<Pixels>,
    editor_id: Option<gpui::ImageId>,
    base_slot: Option<preview_raster::LayerSlot>,
    draft: &Annotation,
    surface: &preview_raster::Surface,
    zoom: f32,
    scale: f64,
    halo: Hsla,
) {
    match draft {
        Annotation::Pen {
            points,
            stroke,
            stroke_width,
            ..
        } => paint_draft_polyline(window, points, stroke, *stroke_width, 1.0, zoom),
        Annotation::Highlight {
            points,
            fill,
            opacity,
            stroke_width,
            ..
        } => paint_draft_polyline(window, points, fill, *stroke_width, *opacity as f32, zoom),
        Annotation::Rectangle { .. } => paint_fast_rectangle(window, origin, draft, zoom),
        Annotation::Circle { .. } | Annotation::Line { .. } | Annotation::Arrow { .. } => {
            draw_annotation(window, draft, zoom)
        }
        Annotation::Redact {
            x,
            y,
            width,
            height,
            style,
            ..
        } => {
            if style == "blackout" {
                paint_blackout_quad(window, origin, draft, zoom);
            } else if let Some(patch) = preview_raster::effect_over_layer(
                editor_id,
                base_slot,
                crate::render::annotations::ScreenshotPaint::Annotation(draft),
                surface,
                scale,
                true,
            ) {
                paint_patch(
                    window,
                    origin,
                    zoom,
                    patch.image,
                    patch.x,
                    patch.y,
                    patch.width,
                    patch.height,
                    None,
                );
            } else {
                draw_annotation(window, draft, zoom);
            }
            let (left, top, width, height) = normalize_rect(*x, *y, *width, *height);
            let region = gpui::Bounds {
                origin: gpui::point(
                    origin.x + px(left as f32 * zoom - 1.0),
                    origin.y + px(top as f32 * zoom - 1.0),
                ),
                size: gpui::size(
                    px(width as f32 * zoom + 2.0),
                    px(height as f32 * zoom + 2.0),
                ),
            };
            window.paint_quad(
                gpui::outline(region, halo, gpui::BorderStyle::Dashed)
                    .border_widths(px(1.0))
                    .corner_radii(px(2.0 * zoom)),
            );
        }
        Annotation::Text { .. } | Annotation::Number { .. } => {
            if let Some(patch) = preview_raster::sprite_image(draft, scale) {
                paint_patch(
                    window,
                    origin,
                    zoom,
                    patch.image,
                    patch.x,
                    patch.y,
                    patch.width,
                    patch.height,
                    None,
                );
            }
        }
    }
}

pub(super) fn paint_draft_polyline(
    window: &mut gpui::Window,
    points: &[f64],
    color_hex: &str,
    stroke_width: f64,
    opacity: f32,
    scale: f32,
) {
    let pairs = points.as_chunks::<2>().0;
    let Some(first) = pairs.first() else {
        return;
    };
    let color = Srgba::parse(color_hex).to_hsla().opacity(opacity);
    if pairs.len() == 1 {
        let radius = (stroke_width as f32 / 2.0).max(0.5);
        if let Some(path) = ellipse_path(first[0] as f32, first[1] as f32, radius, radius, scale) {
            window.paint_path(path, color);
        }
        return;
    }
    let mut builder = stroked(stroke_width as f32 * scale);
    builder.move_to(at_point(
        &Point {
            x: first[0] as f32,
            y: first[1] as f32,
        },
        scale,
    ));
    for pair in &pairs[1..] {
        builder.line_to(at_point(
            &Point {
                x: pair[0] as f32,
                y: pair[1] as f32,
            },
            scale,
        ));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

pub(super) fn paint_overlay_selection_halo(
    window: &mut gpui::Window,
    origin: gpui::Point<Pixels>,
    annotation: &Annotation,
    zoom: f32,
    scale: f64,
    halo: Hsla,
    fast_freehand: bool,
) {
    if let Annotation::Rectangle {
        x,
        y,
        width,
        height,
        stroke_width,
        ..
    } = annotation
    {
        let (x, y, width, height) = normalize_rect(*x, *y, *width, *height);
        let offset = *stroke_width as f32 / 2. + HALO_STROKE / 2.;
        let region = gpui::Bounds {
            origin: gpui::point(
                origin.x + px((x as f32 - offset) * zoom),
                origin.y + px((y as f32 - offset) * zoom),
            ),
            size: gpui::size(
                px((width as f32 + 2. * offset) * zoom),
                px((height as f32 + 2. * offset) * zoom),
            ),
        };
        window.paint_quad(
            gpui::outline(region, halo, gpui::BorderStyle::Solid)
                .border_widths(px(HALO_STROKE / 2. * zoom))
                .corner_radii(px((1. + offset) * zoom)),
        );
    } else if let Annotation::Circle {
        x,
        y,
        radius,
        stroke_width,
        ..
    } = annotation
    {
        let radius = *radius as f32 + *stroke_width as f32 / 2. + HALO_STROKE / 4.;
        halo_ellipse(
            window,
            *x as f32,
            *y as f32,
            radius,
            HALO_STROKE / 2.,
            zoom,
            halo,
        );
    } else {
        paint_selection_halo(window, origin, annotation, zoom, scale, halo, fast_freehand);
    }
}

#[cfg(any(target_os = "macos", windows))]
pub(super) fn stage_patch_bounds(
    window: &gpui::Window,
    stage: gpui::Bounds<Pixels>,
    clip: (f64, f64, f64, f64),
    patch: &preview_raster::PatchImage,
) -> Option<(gpui::Bounds<Pixels>, gpui::Bounds<Pixels>)> {
    if clip.2 <= clip.0 || clip.3 <= clip.1 {
        return None;
    }
    let scale = window.scale_factor();
    let axis = |start, end, length: f64, offset: f64, extent: f64| {
        let start = window.pixel_snap(start);
        let step = (window.pixel_snap(end) - start) / length as f32;
        let first = start + step * offset as f32;
        let last = first + step * extent as f32;
        let filter_inset = |inside: bool| if inside { step / 2. } else { Pixels::ZERO };
        let sampled_start = first + filter_inset(offset > 0.);
        let sampled_end = last - filter_inset(offset + extent < length);
        let inner_start = px((f32::from(sampled_start) * scale - 1e-3).ceil() / scale);
        let inner_end = px((f32::from(sampled_end) * scale + 1e-3).floor() / scale);
        (first, last, inner_start, inner_end)
    };
    let (left, right, x1, x2) = axis(
        stage.left(),
        stage.right(),
        clip.2 - clip.0,
        patch.x - clip.0,
        patch.width,
    );
    let (top, bottom, y1, y2) = axis(
        stage.top(),
        stage.bottom(),
        clip.3 - clip.1,
        patch.y - clip.1,
        patch.height,
    );
    if x1 >= x2 || y1 >= y2 {
        return None;
    }
    Some((
        gpui::Bounds::from_corners(gpui::point(x1, y1), gpui::point(x2, y2)),
        gpui::Bounds::from_corners(gpui::point(left, top), gpui::point(right, bottom)),
    ))
}

pub(super) fn paint_patch(
    window: &mut gpui::Window,
    origin: gpui::Point<Pixels>,
    zoom: f32,
    image: std::sync::Arc<gpui::RenderImage>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    background: Option<[u8; 3]>,
) {
    let region = gpui::Bounds {
        origin: gpui::point(
            origin.x + px(x as f32 * zoom),
            origin.y + px(y as f32 * zoom),
        ),
        size: gpui::size(px(width as f32 * zoom), px(height as f32 * zoom)),
    };
    if let Some([red, green, blue]) = background {
        let color = (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue);
        window.paint_quad(gpui::fill(region, gpui::rgb(color)));
    }
    let _ = window.paint_image(region, region, gpui::Corners::default(), image, 0, false);
}
