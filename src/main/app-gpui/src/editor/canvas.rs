use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    canvas, div, img, prelude::*, px, App, Hsla, Pixels, RenderOnce, ScrollEvent, ScrollHandle,
    Styled,
};
use herogpui::gpui;

use crate::editor::annotations::Annotation;
use crate::theme::color::Srgba;
use crate::theme::vars::active_theme;
use crate::ui::colors::Tool;

mod annotations;
mod drawing;
mod overlays;
#[cfg(test)]
mod tests;

use annotations::{paint_annotations, paint_selection_handles};
use drawing::{set_paint_origin, HALO_OPACITY};
pub use overlays::{capture_edge_overlay, drop_zone_overlay};
use overlays::{crop_overlay, selection_outlines};

/// Everything the canvas needs to draw one frame; owned by the window entity
/// and read at render time through the shared cell.
pub type SnapshotCell = Rc<RefCell<CanvasSnapshot>>;

#[derive(Clone)]
pub struct RedactPatch {
    pub image: std::sync::Arc<gpui::RenderImage>,
}

#[derive(Clone, Default)]
pub enum LiveBackground {
    #[default]
    None,
    Solid(Hsla),
    LinearGradient {
        angle: f32,
        from: Hsla,
        to: Hsla,
    },
    Image {
        image: std::sync::Arc<gpui::RenderImage>,
        cover: bool,
    },
}

pub struct CanvasSnapshot {
    pub image: Option<std::sync::Arc<gpui::RenderImage>>,
    pub image_tiles: Vec<crate::editor::export::PreviewEdgeImage>,
    /// Redacted pixels for committed redactions, rendered from the same code
    /// the export uses so the preview shows exactly what is written out.
    pub redact_patches: std::collections::HashMap<String, RedactPatch>,
    pub image_width: f32,
    pub image_height: f32,
    pub image_opaque: bool,
    pub zoom: f32,
    pub annotations: Vec<Annotation>,
    /// Annotation currently being drawn, in image coordinates.
    pub draft: Option<Annotation>,
    pub tool: Tool,
    pub color_hex: String,
    pub stroke_width: f64,
    /// The pending crop rectangle in image coordinates.
    pub crop: Option<(f64, f64, f64, f64)>,
    pub wallpaper: crate::editor::wallpaper::WallpaperSettings,
    pub frame_scale: f64,
    /// The wallpaper backdrop, rendered by the same rasterizer the export
    /// uses. A gradient could be drawn with GPUI, but a background image with
    /// blur and grain could not, and preview and export have to agree.
    pub backdrop: Option<std::sync::Arc<gpui::RenderImage>>,
    pub backdrop_composite: bool,
    pub rounded_matte: Option<std::sync::Arc<gpui::RenderImage>>,
    pub backdrop_tiles: Vec<crate::editor::export::PreviewEdgeImage>,
    pub preview_edges: Vec<crate::editor::export::PreviewEdgeImage>,
    pub live_background: LiveBackground,
    pub inset_color: Option<String>,
    /// The annotation the select tool has picked, outlined on the canvas.
    pub selected: Vec<String>,
    pub moving: bool,
    pub resizing: bool,
    /// The text annotation being re-edited, hidden while its draft shows.
    pub editing_text: Option<String>,
    /// The in-progress marquee selection in image coordinates.
    pub marquee: Option<(f64, f64, f64, f64)>,
    /// `(left, top, right, bottom)` the balance option trims from the image.
    /// The frame is shifted and clipped by it so the preview matches the file.
    pub balance_crop: Option<(f32, f32, f32, f32)>,
    /// Images attached to the capture's edges. They are painted into the
    /// backdrop; the snapshot carries them so the layout can place the capture
    /// inside the group they form.
    pub layers: Vec<crate::editor::layers::ImageLayer>,
    pub spacing: f64,
    pub extra_annotations: Vec<crate::editor::effects::ExtraAnnotation>,
    pub draft_extra: Option<crate::editor::effects::ExtraAnnotation>,
    pub editing_callout: Option<String>,
}

#[derive(IntoElement)]
pub struct EditorCanvas {
    pub snapshot: SnapshotCell,
    pub bounds_cell: Rc<RefCell<Option<gpui::Bounds<Pixels>>>>,
    pub scroll: ScrollHandle,
    pub text_overlay: Option<gpui::AnyElement>,
}

#[cfg(not(any(target_os = "macos", windows)))]
fn preview_tile(tile: &crate::editor::export::PreviewEdgeImage, zoom: f32) -> impl IntoElement {
    let size = tile.image.size(0);
    div()
        .absolute()
        .left(px(tile.x as f32 * zoom))
        .top(px(tile.y as f32 * zoom))
        .w(px(tile.width as f32 * zoom))
        .h(px(tile.height as f32 * zoom))
        .overflow_hidden()
        .child(
            img(tile.image.clone())
                .object_fit(gpui::ObjectFit::Fill)
                .absolute()
                .left(px(-(tile.inset_x as f32) * zoom))
                .top(px(-(tile.inset_y as f32) * zoom))
                .w(px(u32::from(size.width) as f32 * zoom))
                .h(px(u32::from(size.height) as f32 * zoom)),
        )
}

#[cfg(any(target_os = "macos", windows))]
fn paint_image_tiles(
    window: &mut gpui::Window,
    bounds: gpui::Bounds<Pixels>,
    source_width: f32,
    source_height: f32,
    tiles: &[crate::editor::export::PreviewEdgeImage],
) {
    let scale = window.scale_factor();
    let snap = |value: f32| (value.abs() - 0.5).ceil().copysign(value);
    let left = snap(f32::from(bounds.left()) * scale);
    let top = snap(f32::from(bounds.top()) * scale);
    let right = snap(f32::from(bounds.right()) * scale).max(left);
    let bottom = snap(f32::from(bounds.bottom()) * scale).max(top);
    let (sx, sy) = (
        (right - left) / source_width,
        (bottom - top) / source_height,
    );
    for tile in tiles {
        let tile_size = tile.image.size(0);
        let x1 = snap(left + tile.x as f32 * sx);
        let y1 = snap(top + tile.y as f32 * sy);
        let x2 = snap(left + (tile.x + tile.width) as f32 * sx);
        let y2 = snap(top + (tile.y + tile.height) as f32 * sy);
        let visible = gpui::Bounds::from_corners(
            gpui::point(px(x1 / scale), px(y1 / scale)),
            gpui::point(px(x2 / scale), px(y2 / scale)),
        );
        let on_screen = visible.intersect(&window.content_mask().bounds);
        if on_screen.size.width <= Pixels::ZERO || on_screen.size.height <= Pixels::ZERO {
            continue;
        }
        let origin_x = left + (tile.x - tile.inset_x) as f32 * sx;
        let origin_y = top + (tile.y - tile.inset_y) as f32 * sy;
        let image_bounds = gpui::Bounds {
            origin: gpui::point(px(origin_x / scale), px(origin_y / scale)),
            size: gpui::size(
                px(u32::from(tile_size.width) as f32 * sx / scale),
                px(u32::from(tile_size.height) as f32 * sy / scale),
            ),
        };
        let _ = window.paint_image(
            visible,
            image_bounds,
            gpui::Corners::default(),
            tile.image.clone(),
            0,
            false,
        );
    }
}

impl EditorCanvas {
    pub fn new(
        snapshot: SnapshotCell,
        bounds_cell: Rc<RefCell<Option<gpui::Bounds<Pixels>>>>,
        scroll: ScrollHandle,
        text_overlay: Option<gpui::AnyElement>,
    ) -> Self {
        Self {
            snapshot,
            bounds_cell,
            scroll,
            text_overlay,
        }
    }
}

impl RenderOnce for EditorCanvas {
    fn render(self, _window: &mut gpui::Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let snap = self.snapshot.borrow();

        let content_width = px(snap.image_width * snap.zoom);
        let content_height = px(snap.image_height * snap.zoom);

        let wallpaper = snap.wallpaper.clone();
        let frame_scale = snap.frame_scale;
        let has_backdrop = snap.backdrop.is_some();
        let framed_active = wallpaper.is_active_with_layers(!snap.layers.is_empty());
        let live_fallback = framed_active && !has_backdrop;
        let has_preview_edges = !snap.preview_edges.is_empty();
        let layered_composite = snap.backdrop_composite;
        let rounded_composite = snap.rounded_matte.is_some();
        let composited_primary =
            crate::editor::export::composites_primary_backdrop(&wallpaper, &snap.layers);
        let stage_annotations = layered_composite
            || rounded_composite
            || (has_backdrop && snap.image.is_some() && composited_primary);
        let overlay_above = has_preview_edges || stage_annotations;
        let window_frame =
            crate::render::window_frame::theme(&wallpaper.window_frame.style).is_some();
        let layer_title_bar = if snap.layers.is_empty() {
            0.0
        } else {
            crate::render::window_frame::title_bar_height(
                &wallpaper.window_frame.style,
                frame_scale,
            )
        };
        let balanced_unframed = wallpaper.balance
            && !window_frame
            && snap.layers.is_empty()
            && wallpaper.corners <= 0.0
            && wallpaper.shadow <= 0.0;
        let inset_unframed = !window_frame
            && snap.layers.is_empty()
            && wallpaper.corners <= 0.0
            && wallpaper.shadow <= 0.0;
        let transparent_backdrop = live_fallback
            || (framed_active
                && (snap.layers.is_empty() || overlay_above)
                && (!wallpaper.balance
                    || balanced_unframed
                    || layered_composite
                    || (window_frame && has_preview_edges))
                && (wallpaper.inset <= 0.0 || inset_unframed || layered_composite)
                && (wallpaper.corners <= 0.0 || overlay_above)
                && (window_frame || wallpaper.shadow <= 0.0 || overlay_above));
        let frame_surface = if framed_active {
            theme.surface
        } else {
            theme.background
        };
        let live_image_corners = if live_fallback && snap.layers.is_empty() {
            if window_frame {
                let frame_inset = if !wallpaper.balance {
                    wallpaper.inset.max(0.0) as f32
                } else {
                    0.0
                };
                let radius =
                    (crate::render::window_frame::corner_radius(&wallpaper.window_frame.style)
                        * frame_scale) as f32;
                let bottom = px((radius - frame_inset).max(0.0) * snap.zoom);
                gpui::Corners {
                    top_left: Pixels::ZERO,
                    top_right: Pixels::ZERO,
                    bottom_right: bottom,
                    bottom_left: bottom,
                }
            } else {
                let inset = wallpaper.inset.max(0.0) as f32;
                let radius = wallpaper.corners.max(0.0) as f32;
                gpui::Corners::all(px((radius - inset).max(0.0) * snap.zoom))
            }
        } else {
            gpui::Corners::default()
        };
        let live_crop = if live_fallback {
            snap.balance_crop
        } else {
            None
        };
        let live_zoom = snap.zoom;
        let stage_bounds = Rc::new(RefCell::new(None));
        let mut frame = div()
            .relative()
            .w(content_width)
            .h(content_height)
            .when(
                !wallpaper.is_active(!snap.layers.is_empty()) && !layered_composite,
                |el| el.shadow_md(),
            )
            .when(
                wallpaper.corners > 0.0 && !overlay_above && !live_fallback,
                |el| {
                    el.rounded(px(wallpaper.corners as f32 * snap.zoom))
                        .overflow_hidden()
                },
            )
            .when(wallpaper.shadow > 0.0 && !transparent_backdrop, |el| {
                el.shadow_2xl()
            })
            .when(!transparent_backdrop, |el| el.bg(frame_surface));

        if !layered_composite && !rounded_composite && !snap.image_tiles.is_empty() {
            #[cfg(any(target_os = "macos", windows))]
            {
                let tiles = snap.image_tiles.clone();
                let (width, height) = (snap.image_width, snap.image_height);
                frame = frame.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            paint_image_tiles(window, bounds, width, height, &tiles);
                        },
                    )
                    .absolute()
                    .inset_0(),
                );
            }
            #[cfg(not(any(target_os = "macos", windows)))]
            for tile in &snap.image_tiles {
                frame = frame.child(preview_tile(tile, snap.zoom));
            }
        } else if !layered_composite && !rounded_composite {
            if let Some(image) = snap.image.clone() {
                frame = frame.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            let visible = if let Some((left, top, right, bottom)) = live_crop {
                                gpui::Bounds {
                                    origin: gpui::point(
                                        bounds.origin.x + px(left * live_zoom),
                                        bounds.origin.y + px(top * live_zoom),
                                    ),
                                    size: gpui::size(
                                        (bounds.size.width - px((left + right) * live_zoom))
                                            .max(Pixels::ZERO),
                                        (bounds.size.height - px((top + bottom) * live_zoom))
                                            .max(Pixels::ZERO),
                                    ),
                                }
                            } else {
                                bounds
                            };
                            let _ = window.paint_image(
                                visible,
                                bounds,
                                live_image_corners,
                                image,
                                0,
                                false,
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                );
            }
        }

        drop(snap);

        let mut decorations = div().absolute().inset_0();
        for outline in selection_outlines(&self.snapshot.borrow(), &theme) {
            decorations = decorations.child(outline);
        }

        if let Some((x, y, width, height)) = self.snapshot.borrow().marquee {
            let zoom = self.snapshot.borrow().zoom;
            decorations = decorations.child(
                div()
                    .absolute()
                    .left(px(x as f32 * zoom))
                    .top(px(y as f32 * zoom))
                    .w(px(width as f32 * zoom))
                    .h(px(height as f32 * zoom))
                    .bg(theme.primary.opacity(0.1))
                    .border_1()
                    .border_color(theme.primary),
            );
        }

        let mut decorations = Some(decorations);
        if !overlay_above {
            frame = frame.child(decorations.take().unwrap());
        }

        // Annotation overlay paints every committed annotation plus the draft.
        let overlay_snapshot = self.snapshot.clone();
        let recorder = self.bounds_cell.clone();
        let frame_stage_bounds = stage_bounds.clone();
        let (primary, primary_fg) = (theme.primary, theme.primary_foreground);
        let background = gpui::Rgba::from(theme.background);
        let stage_background = [background.r, background.g, background.b]
            .map(|channel| (channel * 255.).round() as u8);
        let surface = gpui::Rgba::from(
            if transparent_backdrop && self.snapshot.borrow().backdrop.is_none() {
                theme.surface_secondary
            } else {
                frame_surface
            },
        );
        let stage_surface =
            [surface.r, surface.g, surface.b].map(|channel| (channel * 255.).round() as u8);
        frame = frame.child(
            canvas(
                move |bounds, _window, _cx| {
                    *recorder.borrow_mut() = Some(bounds);
                },
                move |bounds, (), window, _cx| {
                    set_paint_origin(bounds.origin);
                    let snapshot = overlay_snapshot.borrow();
                    if !stage_annotations {
                        paint_annotations(
                            window,
                            bounds,
                            *frame_stage_bounds.borrow(),
                            &snapshot,
                            primary.opacity(HALO_OPACITY),
                            stage_background,
                            stage_surface,
                            transparent_backdrop,
                        );
                    }
                    if !overlay_above {
                        paint_selection_handles(window, &snapshot, primary, primary_fg);
                    }
                    set_paint_origin(gpui::point(px(0.0), px(0.0)));
                },
            )
            .absolute()
            .inset_0(),
        );

        let snap = self.snapshot.borrow();
        let (zoom, image_width, image_height) =
            (snap.zoom, snap.image_width as f64, snap.image_height as f64);
        drop(snap);

        let layers = self.snapshot.borrow().layers.clone();
        let spacing = self.snapshot.borrow().spacing.max(0.0);
        let (layout_width, layout_height) = crate::editor::wallpaper::balanced_size(
            image_width,
            image_height,
            self.snapshot.borrow().balance_crop,
            !layers.is_empty()
                && !wallpaper.supports_edge_preview(true)
                && crate::render::window_frame::theme(&wallpaper.window_frame.style).is_none(),
        );
        let layer_inset = wallpaper.layer_inset(!layers.is_empty());
        let group = crate::editor::layers::compute_with_title_bar(
            layout_width,
            layout_height,
            &layers,
            spacing,
            layer_inset,
            layer_title_bar,
        );
        let framed = wallpaper.is_active_with_layers(!layers.is_empty());
        let snapped_composition = composited_primary
            || rounded_composite
            || layered_composite
            || (window_frame && layers.is_empty() && !wallpaper.balance);

        let (stage_width, stage_height) = if framed {
            let ((canvas_width, canvas_height), _) = crate::editor::wallpaper::layout(
                &wallpaper,
                group.width,
                group.height,
                frame_scale,
                !layers.is_empty(),
            );
            let (canvas_width, canvas_height) = if snapped_composition {
                (canvas_width.round(), canvas_height.round())
            } else {
                (canvas_width, canvas_height)
            };
            (
                px(canvas_width as f32 * zoom),
                px(canvas_height as f32 * zoom),
            )
        } else {
            (
                px(image_width as f32 * zoom),
                px(image_height as f32 * zoom),
            )
        };

        let stage_child: gpui::AnyElement = if framed {
            let ((canvas_width, canvas_height), (offset_x, offset_y, _, _)) =
                crate::editor::wallpaper::layout(
                    &wallpaper,
                    group.width,
                    group.height,
                    frame_scale,
                    !layers.is_empty(),
                );
            let (offset_x, offset_y) =
                match (snapped_composition, window_frame && !layers.is_empty()) {
                    (true, true) => crate::editor::wallpaper::centered_raster_offset(
                        (canvas_width, canvas_height),
                        (offset_x, offset_y),
                    ),
                    (true, false) => (offset_x.round(), offset_y.round()),
                    (false, _) => (offset_x, offset_y),
                };
            let (canvas_width, canvas_height) = if snapped_composition {
                (canvas_width.round(), canvas_height.round())
            } else {
                (canvas_width, canvas_height)
            };
            // The capture sits wherever the group's layout put it.
            let (offset_x, offset_y) = (
                offset_x + group.primary.x + layer_inset,
                offset_y + group.primary.y + layer_inset,
            );
            let measured_stage = stage_bounds.clone();
            let mut backdrop = div()
                .relative()
                .w(px(canvas_width as f32 * zoom))
                .h(px(canvas_height as f32 * zoom))
                .shadow_md()
                .bg(theme.background)
                .overflow_hidden()
                .child(
                    canvas(
                        move |bounds, _, _| {
                            *measured_stage.borrow_mut() = Some(bounds);
                            #[cfg(feature = "parity")]
                            crate::ui::parity::record("editor-stage", vec![bounds]);
                        },
                        |_, (), _, _| (),
                    )
                    .absolute()
                    .inset_0(),
                );
            let rendered = self.snapshot.borrow().backdrop.clone();
            let live_bg = self.snapshot.borrow().live_background.clone();
            let inset_color_hex = self.snapshot.borrow().inset_color.clone();
            backdrop = match rendered {
                Some(_) if layered_composite && has_preview_edges => backdrop,
                #[cfg(any(target_os = "macos", windows))]
                Some(image) if !self.snapshot.borrow().backdrop_tiles.is_empty() => {
                    let tiles = self.snapshot.borrow().backdrop_tiles.clone();
                    let size = image.size(0);
                    let (width, height) =
                        (u32::from(size.width) as f32, u32::from(size.height) as f32);
                    backdrop.child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, (), window, _| {
                                paint_image_tiles(window, bounds, width, height, &tiles);
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                }
                Some(image) => backdrop.child(
                    img(image)
                        .object_fit(gpui::ObjectFit::Fill)
                        .absolute()
                        .inset_0()
                        .w(px(canvas_width as f32 * zoom))
                        .h(px(canvas_height as f32 * zoom)),
                ),
                None => match live_bg {
                    LiveBackground::Image { image, cover } => backdrop.child(
                        img(image)
                            .object_fit(if cover {
                                gpui::ObjectFit::Cover
                            } else {
                                gpui::ObjectFit::Fill
                            })
                            .absolute()
                            .inset_0()
                            .w(px(canvas_width as f32 * zoom))
                            .h(px(canvas_height as f32 * zoom)),
                    ),
                    LiveBackground::LinearGradient { angle, from, to } => {
                        backdrop.bg(gpui::linear_gradient(
                            angle,
                            gpui::linear_color_stop(from, 0.0),
                            gpui::linear_color_stop(to, 1.0),
                        ))
                    }
                    LiveBackground::Solid(color) => backdrop.bg(color),
                    LiveBackground::None => backdrop,
                },
            };
            // A window frame's title bar sits between the padding and the
            // image, so the image starts below it.
            let title_bar = if wallpaper.balance && window_frame && layers.is_empty() {
                crate::render::window_frame::TITLE_BAR_HEIGHT * frame_scale
            } else {
                crate::render::window_frame::title_bar_height(
                    &wallpaper.window_frame.style,
                    frame_scale,
                )
            };
            let crop = self.snapshot.borrow().balance_crop;
            let (crop_left, crop_top, crop_right, crop_bottom) =
                crop.unwrap_or((0.0, 0.0, 0.0, 0.0));
            let visible_width = (image_width as f32 - crop_left - crop_right).max(0.0);
            let visible_height = (image_height as f32 - crop_top - crop_bottom).max(0.0);
            let cropped_frame = div()
                .absolute()
                .left(px(-crop_left * zoom))
                .top(px(-crop_top * zoom))
                .child(frame);
            if live_fallback && layers.is_empty() {
                backdrop = backdrop.child(live_preview_card(
                    &wallpaper,
                    frame_scale,
                    zoom,
                    offset_x as f32,
                    offset_y as f32,
                    visible_width,
                    visible_height,
                    title_bar as f32,
                    inset_color_hex.as_deref(),
                    cropped_frame,
                ));
            } else {
                backdrop = backdrop.child(
                    div()
                        .absolute()
                        .left(px(offset_x as f32 * zoom))
                        .top(px((offset_y + title_bar) as f32 * zoom))
                        .w(px(visible_width * zoom))
                        .h(px(visible_height * zoom))
                        .overflow_hidden()
                        .child(cropped_frame),
                );
            }
            if layered_composite {
                #[cfg(any(target_os = "macos", windows))]
                if let Some(image) = self.snapshot.borrow().backdrop.as_ref() {
                    let tiles = self.snapshot.borrow().preview_edges.clone();
                    if !tiles.is_empty() {
                        let size = image.size(0);
                        let (width, height) =
                            (u32::from(size.width) as f32, u32::from(size.height) as f32);
                        backdrop = backdrop.child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, (), window, _| {
                                    paint_image_tiles(window, bounds, width, height, &tiles);
                                },
                            )
                            .absolute()
                            .inset_0(),
                        );
                    }
                }
                #[cfg(not(any(target_os = "macos", windows)))]
                for edge in &self.snapshot.borrow().preview_edges {
                    backdrop = backdrop.child(preview_tile(edge, zoom));
                }
            }
            let mut stage = div()
                .relative()
                .w(px(canvas_width as f32 * zoom))
                .h(px(canvas_height as f32 * zoom))
                .child(backdrop);
            if let Some(decorations) = decorations {
                let handle_snapshot = self.snapshot.clone();
                stage = stage.child(
                    div()
                        .absolute()
                        .left(px((offset_x as f32 - crop_left) * zoom))
                        .top(px((offset_y as f32 + title_bar as f32 - crop_top) * zoom))
                        .w(content_width)
                        .h(content_height)
                        .child(decorations)
                        .child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, (), window, _cx| {
                                    set_paint_origin(bounds.origin);
                                    let mask = gpui::ContentMask {
                                        bounds: gpui::Bounds {
                                            origin: gpui::point(
                                                bounds.origin.x
                                                    - px((offset_x as f32 - crop_left) * zoom),
                                                bounds.origin.y
                                                    - px((offset_y as f32 + title_bar as f32
                                                        - crop_top)
                                                        * zoom),
                                            ),
                                            size: gpui::size(
                                                px(canvas_width as f32 * zoom),
                                                px(canvas_height as f32 * zoom),
                                            ),
                                        },
                                    };
                                    window.with_content_mask(Some(mask), |window| {
                                        if stage_annotations {
                                            paint_annotations(
                                                window,
                                                bounds,
                                                *stage_bounds.borrow(),
                                                &handle_snapshot.borrow(),
                                                primary.opacity(HALO_OPACITY),
                                                stage_background,
                                                stage_surface,
                                                transparent_backdrop,
                                            );
                                        }
                                        if !layered_composite && !rounded_composite {
                                            for edge in &handle_snapshot.borrow().preview_edges {
                                                let edge_bounds = gpui::Bounds {
                                                    origin: gpui::point(
                                                        mask.bounds.origin.x
                                                            + px(edge.x as f32 * zoom),
                                                        mask.bounds.origin.y
                                                            + px(edge.y as f32 * zoom),
                                                    ),
                                                    size: gpui::size(
                                                        px(edge.width as f32 * zoom),
                                                        px(edge.height as f32 * zoom),
                                                    ),
                                                };
                                                let _ = window.paint_image(
                                                    edge_bounds,
                                                    edge_bounds,
                                                    gpui::Corners::default(),
                                                    edge.image.clone(),
                                                    0,
                                                    false,
                                                );
                                            }
                                        }
                                    });
                                    paint_selection_handles(
                                        window,
                                        &handle_snapshot.borrow(),
                                        primary,
                                        primary_fg,
                                    );
                                    set_paint_origin(gpui::point(px(0.0), px(0.0)));
                                },
                            )
                            .absolute()
                            .inset_0(),
                        ),
                );
            }
            if let Some(text_overlay) = self.text_overlay {
                stage = stage.child(
                    div()
                        .absolute()
                        .left(px((offset_x as f32 - crop_left) * zoom))
                        .top(px((offset_y as f32 + title_bar as f32 - crop_top) * zoom))
                        .w(content_width)
                        .h(content_height)
                        .child(text_overlay),
                );
            }
            if let Some(crop) = self.snapshot.borrow().crop {
                let stage_w = canvas_width as f32 * zoom;
                let stage_h = canvas_height as f32 * zoom;
                let origin = (
                    (offset_x as f32 - crop_left) * zoom,
                    (offset_y as f32 + title_bar as f32 - crop_top) * zoom,
                );
                stage = stage.child(crop_overlay(crop, origin, (stage_w, stage_h), zoom, &theme));
            }
            stage.into_any_element()
        } else {
            let mut unframed = div()
                .relative()
                .w(content_width)
                .h(content_height)
                .child(frame)
                .children(self.text_overlay);
            if let Some(crop) = self.snapshot.borrow().crop {
                let stage_w = image_width as f32 * zoom;
                let stage_h = image_height as f32 * zoom;
                unframed = unframed.child(crop_overlay(
                    crop,
                    (0.0, 0.0),
                    (stage_w, stage_h),
                    zoom,
                    &theme,
                ));
            }
            unframed.into_any_element()
        };

        // The scroll container is the window-sized viewport; the content box
        // inside it is at least as large as the viewport so a small image stays
        // centred, and grows with the zoom so a large one can be scrolled.
        div()
            .id("editor-stage")
            .track_scroll(&self.scroll)
            .size_full()
            .overflow_scroll()
            .on_scroll(|event: &ScrollEvent, window, cx| {
                if event.modifiers.secondary(cx) {
                    window.prevent_default();
                }
            })
            .bg(theme.background)
            .child(
                div()
                    .min_w_full()
                    .min_h_full()
                    .w(stage_width)
                    .h(stage_height)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(stage_child),
            )
    }
}

fn live_box_shadow(shadow_value: f64, scale: f64, zoom: f32) -> Option<gpui::BoxShadow> {
    let shadow = crate::editor::export::image_shadow(shadow_value)?;
    let scale = scale as f32;
    Some(gpui::BoxShadow {
        color: gpui::hsla(0.0, 0.0, 0.0, shadow.color.alpha()),
        offset: gpui::point(px(0.0), px(shadow.offset_y * scale * zoom)),
        blur_radius: px((shadow.blur * 0.5) * scale * zoom),
        spread_radius: px(0.0),
        inset: false,
    })
}

fn live_preview_card(
    wallpaper: &crate::editor::wallpaper::WallpaperSettings,
    frame_scale: f64,
    zoom: f32,
    offset_x: f32,
    offset_y: f32,
    visible_width: f32,
    visible_height: f32,
    title_bar: f32,
    inset_color: Option<&str>,
    cropped_frame: gpui::Div,
) -> gpui::AnyElement {
    if let Some(frame_theme) = crate::render::window_frame::theme(&wallpaper.window_frame.style) {
        let frame_inset = if !wallpaper.balance {
            wallpaper.inset.max(0.0) as f32
        } else {
            0.0
        };
        let radius = (crate::render::window_frame::corner_radius(&wallpaper.window_frame.style)
            * frame_scale) as f32;
        let card_width = visible_width + frame_inset * 2.0;
        let card_height = visible_height + title_bar + frame_inset * 2.0;
        let content_bg = if frame_inset > 0.0 {
            inset_color
                .map(Srgba::parse)
                .unwrap_or_else(|| Srgba::parse(frame_theme.content))
                .to_hsla()
        } else {
            Srgba::parse(frame_theme.content).to_hsla()
        };
        let mut bar = div()
            .w_full()
            .h(px(title_bar * zoom))
            .bg(Srgba::parse(frame_theme.title_bar).to_hsla())
            .border_b_1()
            .border_color(Srgba::parse(frame_theme.title_bar_border).to_hsla())
            .rounded_t(px(radius * zoom))
            .flex()
            .flex_row()
            .items_center();
        if crate::render::window_frame::is_windows_frame(&wallpaper.window_frame.style) {
            let control = Srgba::parse(frame_theme.control).to_hsla();
            let step = (46.0 * frame_scale as f32 * zoom).max(12.0);
            let glyph = (9.0 * frame_scale as f32 * zoom).max(4.0);
            bar = bar.justify_end().child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .h_full()
                    .child(
                        div()
                            .w(px(step))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().w(px(glyph)).h(px(1.0)).bg(control)),
                    )
                    .child(
                        div()
                            .w(px(step))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .w(px(glyph))
                                    .h(px(glyph))
                                    .border_1()
                                    .border_color(control),
                            ),
                    )
                    .child(
                        div()
                            .w(px(step))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().w(px(glyph)).h(px(1.0)).bg(control)),
                    ),
            );
        } else {
            let dot = (12.0 * frame_scale as f32 * zoom).max(3.0);
            let gap = (8.0 * frame_scale as f32 * zoom).max(2.0);
            let lead = (13.0 * frame_scale as f32 * zoom).max(3.0);
            bar = bar.pl(px(lead)).gap(px(gap)).children(
                ["#FF5F57", "#FFBD2E", "#28C840"].into_iter().map(|hex| {
                    div()
                        .w(px(dot))
                        .h(px(dot))
                        .rounded(px(dot * 0.5))
                        .bg(Srgba::parse(hex).to_hsla())
                }),
            );
        }
        let inner_bottom = (radius - frame_inset).max(0.0);
        let mut card = div()
            .absolute()
            .left(px((offset_x - frame_inset) * zoom))
            .top(px((offset_y - frame_inset) * zoom))
            .w(px(card_width * zoom))
            .h(px(card_height * zoom))
            .rounded(px(radius * zoom))
            .bg(content_bg)
            .border_1()
            .border_color(Srgba::parse(frame_theme.frame_border).to_hsla());
        if let Some(shadow) = live_box_shadow(wallpaper.shadow, frame_scale, zoom) {
            card = card.shadow(vec![shadow]);
        }
        return card
            .child(bar)
            .child(
                div()
                    .absolute()
                    .left(px(frame_inset * zoom))
                    .top(px((title_bar + frame_inset) * zoom))
                    .w(px(visible_width * zoom))
                    .h(px(visible_height * zoom))
                    .when(inner_bottom > 0.0, |el| {
                        el.rounded_b(px(inner_bottom * zoom))
                    })
                    .overflow_hidden()
                    .child(cropped_frame),
            )
            .into_any_element();
    }

    let inset = wallpaper.inset.max(0.0) as f32;
    let radius = wallpaper.corners.max(0.0) as f32;
    let inner_radius = (radius - inset).max(0.0);
    let card_width = visible_width + inset * 2.0;
    let card_height = visible_height + inset * 2.0;
    let mut card = div()
        .absolute()
        .left(px((offset_x - inset) * zoom))
        .top(px((offset_y - inset) * zoom))
        .w(px(card_width * zoom))
        .h(px(card_height * zoom))
        .when(radius > 0.0, |el| el.rounded(px(radius * zoom)));
    if inset > 0.0 {
        let fill = inset_color
            .map(Srgba::parse)
            .unwrap_or_else(|| Srgba::from_hex("#ffffff"))
            .to_hsla();
        card = card.bg(fill);
    }
    if let Some(shadow) = live_box_shadow(wallpaper.shadow, 1.0, zoom) {
        card = card.shadow(vec![shadow]);
    }
    card.child(
        div()
            .absolute()
            .left(px(inset * zoom))
            .top(px(inset * zoom))
            .w(px(visible_width * zoom))
            .h(px(visible_height * zoom))
            .when(inner_radius > 0.0, |el| el.rounded(px(inner_radius * zoom)))
            .overflow_hidden()
            .child(cropped_frame),
    )
    .into_any_element()
}
