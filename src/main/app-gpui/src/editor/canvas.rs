use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    canvas, div, img, prelude::*, px, App, Hsla, PathBuilder, Pixels, RenderOnce, ScrollHandle,
    Styled,
};
use herogpui::gpui;

use crate::editor::annotations::{
    arrow_curve_control, arrow_head_size, normalize_rect, number_size_config, Annotation, Offset,
    Point, ResizeHandle, TextBox,
};
use crate::editor::preview_raster;
use crate::theme::color::Srgba;
use crate::theme::vars::active_theme;
use crate::ui::colors::Tool;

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

#[cfg(not(target_os = "macos"))]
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

#[cfg(target_os = "macos")]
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
            #[cfg(target_os = "macos")]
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
            #[cfg(not(target_os = "macos"))]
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
                #[cfg(target_os = "macos")]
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
                #[cfg(target_os = "macos")]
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
                #[cfg(not(target_os = "macos"))]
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
                stage = stage.child(crop_overlay(crop, origin, (stage_w, stage_h), zoom));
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
                unframed = unframed.child(crop_overlay(crop, (0.0, 0.0), (stage_w, stage_h), zoom));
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

fn paint_selection_handles(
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

fn paint_annotations(
    window: &mut gpui::Window,
    bounds: gpui::Bounds<Pixels>,
    _stage_bounds: Option<gpui::Bounds<Pixels>>,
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
        #[cfg(target_os = "macos")]
        if let Some((visible, image)) =
            stage_patch_bounds(window, _stage_bounds.unwrap_or(bounds), stage_clip, &patch)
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
        if !interactive_transform && above_has_effect_redact {
            if let Some(patch) = preview_raster::composite_layer(
                editor_id,
                preview_raster::LayerSlot::Committed,
                &committed_paints,
                composite_surface,
                stage_clip,
                false,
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
                false,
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
                paint_active_annotation(
                    window,
                    origin,
                    editor_id,
                    has_below.then_some(preview_raster::LayerSlot::Below),
                    annotation,
                    composite_surface,
                    zoom,
                    scale,
                    interactive_transform,
                );
            }
            if let Some(patch) = preview_raster::composite_layer(
                editor_id,
                preview_raster::LayerSlot::Above,
                &above_paints,
                composite_surface,
                stage_clip,
                true,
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
            false,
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
        false,
    ) {
        paint_layer(window, patch);
    }

    if let Some(draft) = draft {
        let base_slot = (!committed_paints.is_empty() && selected_single.is_none())
            .then_some(preview_raster::LayerSlot::Committed);
        paint_draft_annotation(
            window,
            origin,
            editor_id,
            base_slot,
            draft,
            composite_surface,
            zoom,
            scale,
            halo,
        );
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

fn paint_active_annotation(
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

fn paint_draft_annotation(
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

fn paint_draft_polyline(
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

fn paint_overlay_selection_halo(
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

#[cfg(target_os = "macos")]
fn stage_patch_bounds(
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
        let inner_start = px((f32::from(first) * scale).ceil() / scale);
        let inner_end = px((f32::from(last) * scale).floor() / scale);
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

fn paint_patch(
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

pub fn draw_annotation(window: &mut gpui::Window, annotation: &Annotation, scale: f32) {
    match annotation {
        Annotation::Pen { .. }
        | Annotation::Highlight { .. }
        | Annotation::Number { .. }
        | Annotation::Text { .. } => {}
        Annotation::Redact {
            x,
            y,
            width,
            height,
            style,
            ..
        } => {
            let (left, top, width, height) = normalize_rect(*x, *y, *width, *height);
            let a = Point {
                x: left as f32,
                y: top as f32,
            };
            let b = Point {
                x: (left + width) as f32,
                y: (top + height) as f32,
            };
            let mut builder = PathBuilder::fill();
            for (index, point) in rect_points(a, b).iter().enumerate() {
                if index == 0 {
                    builder.move_to(at_point(point, scale));
                } else {
                    builder.line_to(at_point(point, scale));
                }
            }
            builder.close();
            // Committed redactions paint their rasterized patch above; this
            // is the drag preview, before the pixels have been resolved.
            let preview = if style == "blackout" { 1.0 } else { 0.85 };
            if let Ok(path) = builder.build() {
                window.paint_path(path, Srgba::parse("#000000").to_hsla().opacity(preview));
            }
        }
        Annotation::Line {
            points,
            stroke,
            stroke_width,
            ..
        } => {
            let start = Point {
                x: points[0] as f32,
                y: points[1] as f32,
            };
            let end = Point {
                x: points[2] as f32,
                y: points[3] as f32,
            };

            let mut builder = stroked(*stroke_width as f32 * scale);
            builder.move_to(at_point(&start, scale));
            builder.line_to(at_point(&end, scale));

            finish(builder, window, stroke);
        }
        Annotation::Arrow {
            points,
            stroke,
            stroke_width,
            arrow_style,
            bend_offset,
            ..
        } => {
            let geometry =
                arrow_geometry(points, arrow_style.as_deref(), *bend_offset, *stroke_width);
            let width = *stroke_width as f32;
            let color = Srgba::parse(stroke).to_hsla();
            paint_arrow(window, &geometry, width, width, scale, color);
        }
        Annotation::Rectangle {
            x,
            y,
            width,
            height,
            stroke,
            fill,
            stroke_width,
            ..
        } => {
            let (left, top, width, height) = normalize_rect(*x, *y, *width, *height);
            let a = Point {
                x: left as f32,
                y: top as f32,
            };
            let b = Point {
                x: (left + width) as f32,
                y: (top + height) as f32,
            };
            if let Some(fill_color) = fill {
                let mut builder = PathBuilder::fill();
                for (index, point) in rect_points(a, b).iter().enumerate() {
                    if index == 0 {
                        builder.move_to(at_point(point, scale));
                    } else {
                        builder.line_to(at_point(point, scale));
                    }
                }
                builder.close();
                finish_fill(builder, window, fill_color);
            }
            outline_rect(window, a, b, stroke, *stroke_width, scale);
        }
        Annotation::Circle {
            x,
            y,
            radius,
            stroke,
            fill,
            stroke_width,
            ..
        } => {
            let rx = *radius as f32;
            let ry = rx;
            let cx = *x as f32;
            let cy = *y as f32;

            if let Some(fill_color) = fill {
                if let Some(path) = ellipse_path(cx, cy, rx, ry, scale) {
                    window.paint_path(path, Srgba::parse(fill_color).to_hsla());
                }
            }
            if let Some(path) = ellipse_stroke_path(cx, cy, rx, ry, scale, *stroke_width as f32) {
                window.paint_path(path, Srgba::parse(stroke).to_hsla());
            }
        }
    }
}

struct ArrowGeometry {
    start: Point,
    end: Point,
    control: Option<Point>,
    head_length: f32,
    double: bool,
}

fn arrow_geometry(
    points: &[f64; 4],
    arrow_style: Option<&str>,
    bend_offset: Option<Offset>,
    stroke_width: f64,
) -> ArrowGeometry {
    ArrowGeometry {
        start: Point {
            x: points[0] as f32,
            y: points[1] as f32,
        },
        end: Point {
            x: points[2] as f32,
            y: points[3] as f32,
        },
        control: arrow_curve_control(points, arrow_style, bend_offset).map(|(x, y)| Point {
            x: x as f32,
            y: y as f32,
        }),
        head_length: arrow_head_size(stroke_width) as f32,
        double: matches!(arrow_style, Some("double" | "double-curved")),
    }
}

fn paint_arrow(
    window: &mut gpui::Window,
    geometry: &ArrowGeometry,
    line_width: f32,
    head_width: f32,
    scale: f32,
    color: Hsla,
) {
    let ArrowGeometry {
        start,
        end,
        control,
        head_length,
        double,
    } = geometry;

    let mut line = stroked(line_width * scale);
    line.move_to(at_point(start, scale));
    match control {
        Some(control) => line.curve_to(at_point(end, scale), at_point(control, scale)),
        None => line.line_to(at_point(end, scale)),
    }
    if let Ok(path) = line.build() {
        window.paint_path(path, color);
    }

    let mut head = stroked(head_width * scale);
    let end_angle = match control {
        Some(control) => (end.y - control.y).atan2(end.x - control.x),
        None => (end.y - start.y).atan2(end.x - start.x),
    };
    push_arrow_head(&mut head, end, end_angle, *head_length, scale);
    if *double {
        let start_angle = match control {
            Some(control) => (start.y - control.y).atan2(start.x - control.x),
            None => (start.y - end.y).atan2(start.x - end.x),
        };
        push_arrow_head(&mut head, start, start_angle, *head_length, scale);
    }
    if let Ok(path) = head.build() {
        window.paint_path(path, color);
    }
}

const HALO_STROKE: f32 = 6.0;
const HALO_OPACITY: f32 = 0.8;
const HALO_ARROW_HEAD_STROKE: f32 = 4.0;
const HALO_NUMBER_OFFSET: f32 = 3.0;
const HALO_PEN_STROKE: f32 = 2.0;
const HALO_HIGHLIGHT_STROKE: f32 = 3.0;
const HALO_TEXT_STROKE: f32 = 4.0;

fn halo_stroke(stroke_width: f64) -> f32 {
    stroke_width as f32 + HALO_STROKE
}

fn number_halo_radius(size: &str) -> f32 {
    number_size_config(size).0 as f32 + HALO_NUMBER_OFFSET
}

fn text_halo_rect(text_box: &TextBox) -> (f64, f64, f64, f64) {
    let inset = f64::from(HALO_TEXT_STROKE) / 2.0;
    (
        text_box.x - inset,
        text_box.y - inset,
        text_box.width + inset * 2.0,
        text_box.height + inset * 2.0,
    )
}

fn paint_fast_rectangle(
    window: &mut gpui::Window,
    origin: gpui::Point<Pixels>,
    annotation: &Annotation,
    zoom: f32,
) {
    let Annotation::Rectangle {
        x,
        y,
        width,
        height,
        stroke,
        fill,
        stroke_width,
        ..
    } = annotation
    else {
        return;
    };
    let (left, top, width, height) = normalize_rect(*x, *y, *width, *height);
    if let Some(fill_color) = fill {
        if width > 0.0 && height > 0.0 {
            let fill_bounds = gpui::Bounds {
                origin: gpui::point(
                    origin.x + px(left as f32 * zoom),
                    origin.y + px(top as f32 * zoom),
                ),
                size: gpui::size(px(width as f32 * zoom), px(height as f32 * zoom)),
            };
            window.paint_quad(
                gpui::fill(fill_bounds, Srgba::parse(fill_color).to_hsla())
                    .corner_radii(px(1.0 * zoom)),
            );
        }
    }
    let stroke_w = *stroke_width as f32;
    if stroke_w > 0.0 {
        let half = stroke_w / 2.0;
        let stroke_bounds = gpui::Bounds {
            origin: gpui::point(
                origin.x + px((left as f32 - half) * zoom),
                origin.y + px((top as f32 - half) * zoom),
            ),
            size: gpui::size(
                px((width as f32 + stroke_w) * zoom),
                px((height as f32 + stroke_w) * zoom),
            ),
        };
        window.paint_quad(
            gpui::outline(
                stroke_bounds,
                Srgba::parse(stroke).to_hsla(),
                gpui::BorderStyle::Solid,
            )
            .border_widths(px(stroke_w * zoom))
            .corner_radii(px((1.0 + half) * zoom)),
        );
    }
}

fn paint_blackout_quad(
    window: &mut gpui::Window,
    origin: gpui::Point<Pixels>,
    annotation: &Annotation,
    zoom: f32,
) {
    let Annotation::Redact {
        x,
        y,
        width,
        height,
        ..
    } = annotation
    else {
        return;
    };
    let (left, top, width, height) = normalize_rect(*x, *y, *width, *height);
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let region = gpui::Bounds {
        origin: gpui::point(
            origin.x + px(left as f32 * zoom),
            origin.y + px(top as f32 * zoom),
        ),
        size: gpui::size(px(width as f32 * zoom), px(height as f32 * zoom)),
    };
    window.paint_quad(gpui::fill(region, gpui::black()).corner_radii(px(2.0 * zoom)));
}

fn paint_selection_halo(
    window: &mut gpui::Window,
    origin: gpui::Point<Pixels>,
    annotation: &Annotation,
    zoom: f32,
    scale: f64,
    color: Hsla,
    fast_freehand: bool,
) {
    if fast_freehand {
        let halo_width = match annotation {
            Annotation::Pen { .. } => Some(HALO_PEN_STROKE),
            Annotation::Highlight { .. } => Some(HALO_HIGHLIGHT_STROKE),
            _ => None,
        };
        if let Some(stroke_width) = halo_width {
            let rgba = gpui::Rgba::from(color);
            let bytes = [
                (rgba.r * 255.0).round() as u8,
                (rgba.g * 255.0).round() as u8,
                (rgba.b * 255.0).round() as u8,
                (rgba.a * 255.0).round() as u8,
            ];
            if let Some(patch) =
                preview_raster::halo_sprite_image(annotation, scale, stroke_width, bytes)
            {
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
                return;
            }
        }
    }
    draw_selection_halo(window, annotation, zoom, color);
}

fn draw_selection_halo(
    window: &mut gpui::Window,
    annotation: &Annotation,
    scale: f32,
    color: Hsla,
) {
    match annotation {
        Annotation::Rectangle {
            x,
            y,
            width,
            height,
            stroke_width,
            ..
        } => halo_rect(
            window,
            *x,
            *y,
            *width,
            *height,
            halo_stroke(*stroke_width),
            scale,
            color,
        ),
        Annotation::Redact {
            x,
            y,
            width,
            height,
            ..
        } => halo_rect(window, *x, *y, *width, *height, HALO_STROKE, scale, color),
        Annotation::Circle {
            x,
            y,
            radius,
            stroke_width,
            ..
        } => halo_ellipse(
            window,
            *x as f32,
            *y as f32,
            *radius as f32,
            halo_stroke(*stroke_width),
            scale,
            color,
        ),
        Annotation::Number { x, y, size, .. } => halo_ellipse(
            window,
            *x as f32,
            *y as f32,
            number_halo_radius(size),
            HALO_STROKE,
            scale,
            color,
        ),
        Annotation::Line {
            points,
            stroke_width,
            ..
        } => {
            let mut builder = stroked(halo_stroke(*stroke_width) * scale);
            builder.move_to(at_point(
                &Point {
                    x: points[0] as f32,
                    y: points[1] as f32,
                },
                scale,
            ));
            builder.line_to(at_point(
                &Point {
                    x: points[2] as f32,
                    y: points[3] as f32,
                },
                scale,
            ));
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        }
        Annotation::Arrow {
            points,
            stroke_width,
            arrow_style,
            bend_offset,
            ..
        } => {
            let geometry =
                arrow_geometry(points, arrow_style.as_deref(), *bend_offset, *stroke_width);
            paint_arrow(
                window,
                &geometry,
                halo_stroke(*stroke_width),
                *stroke_width as f32 + HALO_ARROW_HEAD_STROKE,
                scale,
                color,
            );
        }
        Annotation::Text { .. } => {
            let Some(text_box) = annotation.text_box() else {
                return;
            };
            let (left, top, width, height) = text_halo_rect(&text_box);
            let radians = text_box.rotation.to_radians() as f32;
            let (sin, cos) = radians.sin_cos();
            let (center_x, center_y) = ((left + width / 2.0) as f32, (top + height / 2.0) as f32);
            let (half_w, half_h) = ((width / 2.0) as f32, (height / 2.0) as f32);
            let corners = [
                (-half_w, -half_h),
                (half_w, -half_h),
                (half_w, half_h),
                (-half_w, half_h),
            ]
            .map(|(dx, dy)| Point {
                x: center_x + dx * cos - dy * sin,
                y: center_y + dx * sin + dy * cos,
            });
            halo_polygon(window, &corners, HALO_TEXT_STROKE, scale, color);
        }
        Annotation::Pen {
            points,
            stroke_width,
            ..
        } => {
            let outline = crate::render::annotations::pen_outline(points, *stroke_width);
            let Some(first) = outline.first() else {
                return;
            };
            let mut builder = stroked(HALO_PEN_STROKE * scale);
            builder.move_to(at_outline_point(*first, scale));
            for (control, end) in crate::render::annotations::freehand_segments(&outline) {
                builder.curve_to(
                    at_outline_point(end, scale),
                    at_outline_point(control, scale),
                );
            }
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        }
        Annotation::Highlight {
            points,
            stroke_width,
            ..
        } => {
            let outline = crate::render::annotations::highlighter_outline(points, *stroke_width);
            let corners: Vec<Point> = outline
                .iter()
                .map(|(x, y)| Point {
                    x: *x as f32,
                    y: *y as f32,
                })
                .collect();
            halo_polygon(window, &corners, HALO_HIGHLIGHT_STROKE, scale, color);
        }
    }
}

fn halo_rect(
    window: &mut gpui::Window,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    stroke_width: f32,
    scale: f32,
    color: Hsla,
) {
    let (left, top, width, height) = normalize_rect(x, y, width, height);
    let corners = [
        Point {
            x: left as f32,
            y: top as f32,
        },
        Point {
            x: (left + width) as f32,
            y: top as f32,
        },
        Point {
            x: (left + width) as f32,
            y: (top + height) as f32,
        },
        Point {
            x: left as f32,
            y: (top + height) as f32,
        },
    ];
    halo_polygon(window, &corners, stroke_width, scale, color);
}

fn halo_ellipse(
    window: &mut gpui::Window,
    cx: f32,
    cy: f32,
    radius: f32,
    stroke_width: f32,
    scale: f32,
    color: Hsla,
) {
    if let Some(path) = ellipse_stroke_path(cx, cy, radius, radius, scale, stroke_width) {
        window.paint_path(path, color);
    }
}

fn halo_polygon(
    window: &mut gpui::Window,
    corners: &[Point],
    stroke_width: f32,
    scale: f32,
    color: Hsla,
) {
    let Some(first) = corners.first() else {
        return;
    };
    let mut builder = stroked(stroke_width * scale);
    builder.move_to(at_point(first, scale));
    for corner in corners.iter().skip(1).chain(std::iter::once(first)) {
        builder.line_to(at_point(corner, scale));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn at_outline_point(point: (f64, f64), scale: f32) -> gpui::Point<Pixels> {
    at_point(
        &Point {
            x: point.0 as f32,
            y: point.1 as f32,
        },
        scale,
    )
}

fn draw_selection_handles(
    window: &mut gpui::Window,
    annotation: &Annotation,
    scale: f32,
    primary: Hsla,
    primary_fg: Hsla,
) {
    const HANDLE_SIZE: f32 = 12.0;
    const HANDLE_STROKE: f32 = 2.0;
    if scale <= 0.0 {
        return;
    }
    let half = HANDLE_SIZE / 2.0 / scale;
    let stroke = HANDLE_STROKE / scale;
    for (handle, x, y) in annotation.handles() {
        let (x, y) = (x as f32, y as f32);
        match handle {
            ResizeHandle::TopLeft
            | ResizeHandle::TopRight
            | ResizeHandle::BottomLeft
            | ResizeHandle::BottomRight => {
                let rotation = match annotation {
                    Annotation::Text { .. } => annotation
                        .text_box()
                        .map(|text_box| text_box.rotation)
                        .unwrap_or(0.0) as f32,
                    _ => 0.0,
                };
                handle_square(
                    window, x, y, half, rotation, scale, primary_fg, primary, stroke,
                );
            }
            ResizeHandle::Start | ResizeHandle::End => {
                handle_circle(window, x, y, half, scale, primary_fg, primary, stroke);
            }
            ResizeHandle::Bend => {
                if let Annotation::Arrow { points, .. } = annotation {
                    let mid = Point {
                        x: ((points[0] + points[2]) / 2.0) as f32,
                        y: ((points[1] + points[3]) / 2.0) as f32,
                    };
                    connector_line(window, &mid, &Point { x, y }, scale, primary);
                }
                handle_circle(
                    window,
                    x,
                    y,
                    half - 1.0 / scale,
                    scale,
                    primary,
                    primary_fg,
                    stroke,
                );
            }
            ResizeHandle::Rotate => {
                if let Some(text_box) = annotation.text_box() {
                    let rotation = text_box.rotation.to_radians();
                    let (sin, cos) = rotation.sin_cos();
                    let top = Point {
                        x: (text_box.center_x + sin * text_box.height / 2.0) as f32,
                        y: (text_box.center_y - cos * text_box.height / 2.0) as f32,
                    };
                    connector_line(window, &top, &Point { x, y }, scale, primary);
                }
                handle_circle(window, x, y, half, scale, primary, primary_fg, stroke);
            }
        }
    }
}

fn draw_extra_selection_handles(
    window: &mut gpui::Window,
    extra: &crate::editor::effects::ExtraAnnotation,
    scale: f32,
    primary: Hsla,
    primary_fg: Hsla,
) {
    const HANDLE_SIZE: f32 = 12.0;
    const HANDLE_STROKE: f32 = 2.0;
    if scale <= 0.0 {
        return;
    }
    let half = HANDLE_SIZE / 2.0 / scale;
    let stroke = HANDLE_STROKE / scale;
    for (_, x, y) in extra.handle_positions() {
        handle_square(
            window, x as f32, y as f32, half, 0.0, scale, primary_fg, primary, stroke,
        );
    }
    if let Some((tip_x, tip_y)) = extra.callout_tip() {
        handle_circle(
            window,
            tip_x as f32,
            tip_y as f32,
            half,
            scale,
            primary,
            primary_fg,
            stroke,
        );
    }
}

fn handle_square(
    window: &mut gpui::Window,
    x: f32,
    y: f32,
    half: f32,
    rotation_deg: f32,
    scale: f32,
    fill: Hsla,
    stroke: Hsla,
    stroke_width: f32,
) {
    let rotation = rotation_deg.to_radians();
    let (sin, cos) = rotation.sin_cos();
    let corners =
        [(-half, -half), (half, -half), (half, half), (-half, half)].map(|(dx, dy)| Point {
            x: x + dx * cos - dy * sin,
            y: y + dx * sin + dy * cos,
        });
    let mut filled = PathBuilder::fill();
    for (index, corner) in corners.iter().enumerate() {
        if index == 0 {
            filled.move_to(at_point(corner, scale));
        } else {
            filled.line_to(at_point(corner, scale));
        }
    }
    filled.close();
    if let Ok(path) = filled.build() {
        window.paint_path(path, fill);
    }
    let mut outlined = PathBuilder::stroke(px(stroke_width * scale));
    for (index, corner) in corners.iter().chain(corners.first()).enumerate() {
        if index == 0 {
            outlined.move_to(at_point(corner, scale));
        } else {
            outlined.line_to(at_point(corner, scale));
        }
    }
    if let Ok(path) = outlined.build() {
        window.paint_path(path, stroke);
    }
}

fn handle_circle(
    window: &mut gpui::Window,
    x: f32,
    y: f32,
    radius: f32,
    scale: f32,
    fill: Hsla,
    stroke: Hsla,
    stroke_width: f32,
) {
    if let Some(path) = ellipse_path(x, y, radius, radius, scale) {
        window.paint_path(path, fill);
    }
    if let Some(path) = ellipse_stroke_path(x, y, radius, radius, scale, stroke_width) {
        window.paint_path(path, stroke);
    }
}

fn connector_line(window: &mut gpui::Window, from: &Point, to: &Point, scale: f32, color: Hsla) {
    let mut builder = PathBuilder::stroke(px(1.0));
    builder.move_to(at_point(from, scale));
    builder.line_to(at_point(to, scale));
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn outline_rect(
    window: &mut gpui::Window,
    a: Point,
    b: Point,
    stroke: &str,
    stroke_width: f64,
    scale: f32,
) {
    let mut builder = stroked(stroke_width as f32 * scale);
    let corners = [
        Point { x: a.x, y: a.y },
        Point { x: b.x, y: a.y },
        Point { x: b.x, y: b.y },
        Point { x: a.x, y: b.y },
        Point { x: a.x, y: a.y },
    ];
    for (index, point) in corners.iter().enumerate() {
        if index == 0 {
            builder.move_to(at_point(point, scale));
        } else {
            builder.line_to(at_point(point, scale));
        }
    }
    builder.close();
    finish(builder, window, stroke);
}

fn rect_points(a: Point, b: Point) -> [Point; 5] {
    [a, Point { x: b.x, y: a.y }, b, Point { x: a.x, y: b.y }, a]
}

fn ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32, scale: f32) -> Option<gpui::Path> {
    if rx <= 0.0 || ry <= 0.0 {
        return None;
    }
    let (origin_x, origin_y) = paint_origin();
    let center = gpui::point(px(origin_x + cx * scale), px(origin_y + cy * scale));
    let radii = gpui::point(px(rx * scale), px(ry * scale));
    let mut builder = PathBuilder::fill();
    builder.move_to(gpui::point(center.x - radii.x, center.y));
    builder.arc_to(
        radii,
        px(0.0),
        true,
        true,
        gpui::point(center.x + radii.x, center.y),
    );
    builder.arc_to(
        radii,
        px(0.0),
        true,
        true,
        gpui::point(center.x - radii.x, center.y),
    );
    builder.close();
    builder.build().ok()
}

fn ellipse_stroke_path(
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    scale: f32,
    stroke_width: f32,
) -> Option<gpui::Path> {
    if rx <= 0.0 || ry <= 0.0 {
        return None;
    }
    let (origin_x, origin_y) = paint_origin();
    let center = gpui::point(px(origin_x + cx * scale), px(origin_y + cy * scale));
    let radii = gpui::point(px(rx * scale), px(ry * scale));
    let mut builder = PathBuilder::stroke(px(stroke_width * scale));
    set_round(&mut builder);
    builder.move_to(gpui::point(center.x - radii.x, center.y));
    builder.arc_to(
        radii,
        px(0.0),
        true,
        true,
        gpui::point(center.x + radii.x, center.y),
    );
    builder.arc_to(
        radii,
        px(0.0),
        true,
        true,
        gpui::point(center.x - radii.x, center.y),
    );
    builder.build().ok()
}

fn push_arrow_head(
    builder: &mut PathBuilder,
    tip_image: &Point,
    angle: f32,
    head_length: f32,
    scale: f32,
) {
    let spread = 0.5_f32; // ~28.6°, matches lucide-style arrow heads
    let tip = at_point(tip_image, scale);
    for delta in [
        angle + std::f32::consts::PI - spread,
        angle + std::f32::consts::PI + spread,
    ] {
        let wing = Point {
            x: tip_image.x + head_length * delta.cos(),
            y: tip_image.y + head_length * delta.sin(),
        };
        builder.move_to(tip);
        builder.line_to(at_point(&wing, scale));
    }
}

fn stroked(width: f32) -> PathBuilder {
    let mut builder = PathBuilder::stroke(px(width.max(1.0)));
    set_round(&mut builder);
    builder
}

fn set_round(builder: &mut PathBuilder) {
    if let gpui::PathStyle::Stroke(options) = &mut builder.style {
        options.line_cap = gpui::LineCap::Round;
        options.line_join = gpui::LineJoin::Round;
    }
}

fn at_point(point: &Point, scale: f32) -> gpui::Point<Pixels> {
    let (origin_x, origin_y) = paint_origin();
    gpui::point(
        px(origin_x + point.x * scale),
        px(origin_y + point.y * scale),
    )
}

thread_local! {
    /// The overlay's window-space origin for the frame being painted; the
    /// path builders below work in window coordinates, so every point is
    /// shifted by it.
    static PAINT_ORIGIN: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((0.0, 0.0)) };
}

fn set_paint_origin(origin: gpui::Point<Pixels>) {
    PAINT_ORIGIN.with(|cell| cell.set((f32::from(origin.x), f32::from(origin.y))));
}

fn paint_origin() -> (f32, f32) {
    PAINT_ORIGIN.with(|cell| cell.get())
}

fn finish(builder: PathBuilder, window: &mut gpui::Window, stroke_hex: &str) {
    if let Ok(path) = builder.build() {
        window.paint_path(path, Srgba::parse(stroke_hex).to_hsla());
    }
}

fn finish_fill(builder: PathBuilder, window: &mut gpui::Window, fill_hex: &str) {
    if let Ok(path) = builder.build() {
        window.paint_path(path, Srgba::parse(fill_hex).to_hsla());
    }
}

pub fn capture_edge_overlay(
    theme: &crate::theme::vars::ThemeVars,
    on_edge: std::rc::Rc<dyn Fn(crate::editor::layers::Edge, &mut gpui::Window, &mut App)>,
) -> gpui::AnyElement {
    use crate::editor::layers::Edge;

    const STRIP: f32 = 32.0;
    let edges: [(Edge, &str); 4] = [
        (Edge::Top, "top"),
        (Edge::Bottom, "bottom"),
        (Edge::Left, "left"),
        (Edge::Right, "right"),
    ];

    let mut overlay = div().absolute().inset_0();
    for (edge, name) in edges {
        let handler = on_edge.clone();
        let keyboard_handler = on_edge.clone();
        let focus_color = theme.accent;
        let group = gpui::SharedString::from(format!("capture-edge-{name}"));
        let indicator = div()
            .absolute()
            .bg(theme.accent)
            .opacity(0.0)
            .group_hover(group.clone(), |style| style.opacity(1.0));
        let indicator = match edge {
            Edge::Top => indicator.top_0().left_0().right_0().h(px(1.0)),
            Edge::Bottom => indicator.bottom_0().left_0().right_0().h(px(1.0)),
            Edge::Left => indicator.left_0().top_0().bottom_0().w(px(1.0)),
            Edge::Right => indicator.right_0().top_0().bottom_0().w(px(1.0)),
            Edge::Primary => indicator,
        };
        let mut strip = div()
            .id(group.clone())
            .role(gpui::accesskit::Role::Button)
            .aria_label(gpui::SharedString::from(format!(
                "Capture and attach at the {name} edge"
            )))
            .focusable()
            .tab_stop(true)
            .focus_visible(move |style| style.border_2().border_color(focus_color))
            .group(group.clone())
            .absolute()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_any_mouse_down(move |event, window, cx: &mut App| {
                if !matches!(
                    event.button,
                    gpui::MouseButton::Left | gpui::MouseButton::Right
                ) {
                    return;
                }
                cx.stop_propagation();
                handler(edge, window, cx);
            })
            .on_click(move |event, window, cx| {
                if event.is_keyboard() {
                    cx.stop_propagation();
                    keyboard_handler(edge, window, cx);
                }
            })
            .child(indicator)
            .child(
                div()
                    .size(px(24.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme.accent)
                    .text_color(theme.accent_foreground)
                    .opacity(0.4)
                    .group_hover(group, |style| style.opacity(1.0))
                    .child(crate::ui::icon::icon_element("camera", px(12.0))),
            );

        strip = match edge {
            Edge::Top => strip.top_0().left_0().right_0().h(px(STRIP)),
            Edge::Bottom => strip.bottom_0().left_0().right_0().h(px(STRIP)),
            Edge::Left => strip.left_0().top_0().bottom_0().w(px(STRIP)),
            Edge::Right => strip.right_0().top_0().bottom_0().w(px(STRIP)),
            Edge::Primary => strip,
        };
        overlay = overlay.child(strip);
    }
    #[cfg(feature = "parity")]
    let overlay = overlay.on_children_prepainted(|bounds, _, _| {
        crate::ui::parity::record("capture-edges", bounds);
    });
    overlay.into_any_element()
}

pub fn drop_zone_overlay(
    edge: Option<crate::editor::layers::Edge>,
    theme: &crate::theme::vars::ThemeVars,
) -> gpui::AnyElement {
    use crate::editor::layers::Edge;

    let overlay = div().absolute().inset_0().child(
        div()
            .absolute()
            .inset_0()
            .rounded(px(8.0))
            .border_2()
            .border_color(theme.primary.opacity(0.5))
            .bg(theme.primary.opacity(0.05)),
    );
    let Some(edge) = edge else {
        return overlay.into_any_element();
    };
    let zone = match edge {
        Edge::Top => div().absolute().top_0().left_0().right_0().h_1_4(),
        Edge::Bottom => div().absolute().bottom_0().left_0().right_0().h_1_4(),
        Edge::Left => div().absolute().left_0().top_0().bottom_0().w_1_4(),
        Edge::Right => div().absolute().right_0().top_0().bottom_0().w_1_4(),
        Edge::Primary => div().absolute().inset_0(),
    }
    .bg(theme.primary.opacity(0.15));
    let indicator = match edge {
        Edge::Top => div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(4.0))
            .rounded_b(px(4.0)),
        Edge::Bottom => div()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .h(px(4.0))
            .rounded_t(px(4.0)),
        Edge::Left => div()
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(px(4.0))
            .rounded_r(px(4.0)),
        Edge::Right => div()
            .absolute()
            .right_0()
            .top_0()
            .bottom_0()
            .w(px(4.0))
            .rounded_l(px(4.0)),
        Edge::Primary => div().absolute().inset_0(),
    }
    .bg(theme.primary);
    overlay.child(zone).child(indicator).into_any_element()
}

fn selection_outlines(
    snapshot: &CanvasSnapshot,
    theme: &crate::theme::vars::ThemeVars,
) -> Vec<gpui::AnyElement> {
    const PADDING: f32 = 4.0;
    if snapshot.selected.len() < 2 {
        return Vec::new();
    }
    let zoom = snapshot.zoom;
    snapshot
        .selected
        .iter()
        .filter_map(|id| {
            snapshot
                .annotations
                .iter()
                .find(|annotation| annotation.id() == id)
        })
        .map(|annotation| {
            let (left, top, right, bottom) = annotation.bounds();
            div()
                .absolute()
                .left(px(left as f32 * zoom - PADDING))
                .top(px(top as f32 * zoom - PADDING))
                .w(px((right - left) as f32 * zoom + PADDING * 2.0))
                .h(px((bottom - top) as f32 * zoom + PADDING * 2.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(theme.primary)
                .into_any_element()
        })
        .collect()
}

const CROP_HANDLE_SIZE: f32 = 8.0;
const CROP_HINT_GAP: f32 = 10.0;
const CROP_HINT_HEIGHT: f32 = 28.0;
const CROP_HINT_EST_WIDTH: f32 = 136.0;
const CROP_HINT_EDGE_PAD: f32 = 8.0;
const CROP_HINT_FONT_SIZE: f32 = crate::ui::chrome::TEXT_XS;

fn crop_overlay(
    crop: (f64, f64, f64, f64),
    origin: (f32, f32),
    stage_size: (f32, f32),
    zoom: f32,
) -> gpui::AnyElement {
    let (x, y, width, height) = crop;
    let dim = crate::ui::colors::black(0.5);
    let border = crate::ui::colors::white(0.85);
    let handle_fill = crate::ui::colors::white(1.0);
    let handle_border = crate::ui::colors::black(0.45);
    let (nx, ny, nw, nh) = (
        if width < 0.0 { x + width } else { x },
        if height < 0.0 { y + height } else { y },
        width.abs(),
        height.abs(),
    );
    let left_f = origin.0 + nx as f32 * zoom;
    let top_f = origin.1 + ny as f32 * zoom;
    let w_f = nw as f32 * zoom;
    let h_f = nh as f32 * zoom;
    let cut_left = left_f.clamp(0.0, stage_size.0);
    let cut_top = top_f.clamp(0.0, stage_size.1);
    let cut_right = (left_f + w_f).clamp(cut_left, stage_size.0);
    let cut_bottom = (top_f + h_f).clamp(cut_top, stage_size.1);
    let cut_w = cut_right - cut_left;
    let half_handle = CROP_HANDLE_SIZE * 0.5;
    let corners = [
        (
            left_f - half_handle,
            top_f - half_handle,
            gpui::CursorStyle::ResizeUpLeftDownRight,
        ),
        (
            left_f + w_f - half_handle,
            top_f - half_handle,
            gpui::CursorStyle::ResizeUpRightDownLeft,
        ),
        (
            left_f - half_handle,
            top_f + h_f - half_handle,
            gpui::CursorStyle::ResizeUpRightDownLeft,
        ),
        (
            left_f + w_f - half_handle,
            top_f + h_f - half_handle,
            gpui::CursorStyle::ResizeUpLeftDownRight,
        ),
    ];

    let mut overlay = div()
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(cut_left))
                .h_full()
                .bg(dim),
        )
        .child(
            div()
                .absolute()
                .left(px(cut_right))
                .top_0()
                .right_0()
                .h_full()
                .bg(dim),
        )
        .child(
            div()
                .absolute()
                .left(px(cut_left))
                .top_0()
                .w(px(cut_w))
                .h(px(cut_top))
                .bg(dim),
        )
        .child(
            div()
                .absolute()
                .left(px(cut_left))
                .top(px(cut_bottom))
                .w(px(cut_w))
                .bottom_0()
                .bg(dim),
        )
        .child(
            div()
                .absolute()
                .left(px(left_f))
                .top(px(top_f))
                .w(px(w_f))
                .h(px(h_f))
                .rounded(px(1.0))
                .border_1()
                .border_color(border)
                .cursor(gpui::CursorStyle::OpenHand),
        )
        .children(corners.into_iter().map(|(hx, hy, cursor)| {
            div()
                .absolute()
                .left(px(hx))
                .top(px(hy))
                .w(px(CROP_HANDLE_SIZE))
                .h(px(CROP_HANDLE_SIZE))
                .rounded(px(2.0))
                .bg(handle_fill)
                .border_1()
                .border_color(handle_border)
                .shadow(vec![gpui::BoxShadow {
                    color: crate::ui::colors::black(0.3),
                    offset: gpui::point(px(0.0), px(1.0)),
                    blur_radius: px(2.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .cursor(cursor)
        }));

    if nw >= 2.0 && nh >= 2.0 {
        overlay = overlay.child(crop_hint(left_f, top_f, w_f, h_f, stage_size));
    }

    overlay.into_any_element()
}

fn crop_hint_layout(
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    stage_width: f32,
    stage_height: f32,
) -> (f32, f32, f32) {
    let center_x = left + width * 0.5;
    let half_w = CROP_HINT_EST_WIDTH * 0.5;
    let clamped_cx = if stage_width > CROP_HINT_EST_WIDTH + CROP_HINT_EDGE_PAD * 2.0 {
        center_x.clamp(
            half_w + CROP_HINT_EDGE_PAD,
            stage_width - half_w - CROP_HINT_EDGE_PAD,
        )
    } else {
        stage_width * 0.5
    };
    let below = top + height + CROP_HINT_GAP;
    let hint_top = if below + CROP_HINT_HEIGHT <= stage_height {
        below
    } else if top >= CROP_HINT_GAP + CROP_HINT_HEIGHT {
        top - CROP_HINT_GAP - CROP_HINT_HEIGHT
    } else {
        (top + height - CROP_HINT_GAP - CROP_HINT_HEIGHT).max(top + CROP_HINT_GAP)
    };
    (clamped_cx - half_w, hint_top, CROP_HINT_EST_WIDTH)
}

fn crop_hint(left: f32, top: f32, width: f32, height: f32, stage_size: (f32, f32)) -> gpui::Div {
    let (hint_left, hint_top, hint_width) =
        crop_hint_layout(left, top, width, height, stage_size.0, stage_size.1);
    div()
        .absolute()
        .left(px(hint_left))
        .top(px(hint_top))
        .w(px(hint_width))
        .flex()
        .justify_center()
        .child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .rounded(px(crate::ui::chrome::RADIUS_3XL))
                .bg(crate::ui::colors::black(0.75))
                .border_1()
                .border_color(crate::ui::colors::white(0.14))
                .px(px(crate::ui::chrome::OVERLAY_LABEL_PX))
                .py(px(crate::ui::chrome::OVERLAY_LABEL_PY))
                .font_family(crate::ui::font::UI_FONT)
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_size(px(CROP_HINT_FONT_SIZE))
                .text_color(crate::ui::colors::white(0.92))
                .shadow_sm()
                .child("Press Enter to crop"),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, Context, Modifiers, MouseButton, Render, Window};
    use herogpui::test::TestWindowExt;

    struct CaptureEdgeSurface {
        edges: Rc<RefCell<Vec<crate::editor::layers::Edge>>>,
        bubbled: Rc<std::cell::Cell<usize>>,
    }

    impl Render for CaptureEdgeSurface {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let edges = self.edges.clone();
            let bubbled = self.bubbled.clone();
            let surface = div()
                .relative()
                .w(px(400.0))
                .h(px(300.0))
                .overflow_hidden()
                .on_any_mouse_down(move |_, _, _| bubbled.set(bubbled.get() + 1))
                .child(capture_edge_overlay(
                    &crate::theme::vars::ThemeVars::default(),
                    Rc::new(move |edge, _, _| edges.borrow_mut().push(edge)),
                ));
            crate::ui::window_root::focus_root(surface, window, cx)
        }
    }

    #[herogpui::test]
    fn capture_edges_accept_both_mouse_buttons_without_bubbling(cx: &mut gpui::TestAppContext) {
        use crate::editor::layers::Edge;

        let edges = Rc::new(RefCell::new(Vec::new()));
        let bubbled = Rc::new(std::cell::Cell::new(0));
        let (_view, cx) = herogpui::test::open_window(cx, {
            let edges = edges.clone();
            let bubbled = bubbled.clone();
            move |_, _| CaptureEdgeSurface { edges, bubbled }
        });
        cx.settle();
        for (edge, x, y) in [
            (Edge::Top, 200.0, 16.0),
            (Edge::Bottom, 200.0, 284.0),
            (Edge::Left, 16.0, 150.0),
            (Edge::Right, 384.0, 150.0),
        ] {
            let at = point(px(x), px(y));
            for button in [MouseButton::Left, MouseButton::Right] {
                cx.simulate_mouse_move(at, None, Modifiers::none());
                cx.simulate_mouse_down(at, button, Modifiers::none());
                cx.simulate_mouse_up(at, button, Modifiers::none());
                assert_eq!(edges.borrow_mut().pop(), Some(edge));
                assert_eq!(bubbled.get(), 0);
            }
        }
        let at = point(px(200.0), px(16.0));
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_mouse_down(at, MouseButton::Middle, Modifiers::none());
        assert!(edges.borrow().is_empty());
        assert_eq!(bubbled.get(), 1);
    }

    #[herogpui::test]
    fn capture_edges_can_be_activated_from_the_keyboard(cx: &mut gpui::TestAppContext) {
        use crate::editor::layers::Edge;

        let edges = Rc::new(RefCell::new(Vec::new()));
        let (_view, cx) = herogpui::test::open_window(cx, {
            let edges = edges.clone();
            move |_, _| CaptureEdgeSurface {
                edges,
                bubbled: Rc::new(std::cell::Cell::new(0)),
            }
        });
        cx.settle();
        for (edge, key, width, height) in [
            (Edge::Top, "enter", 400.0, 32.0),
            (Edge::Bottom, "space", 400.0, 32.0),
            (Edge::Left, "enter", 32.0, 300.0),
            (Edge::Right, "space", 32.0, 300.0),
        ] {
            cx.press("tab");
            cx.settle();
            cx.update(|window, _| {
                let scale = window.scale_factor();
                let quads = window.painted_quads();
                let border: Vec<_> = quads
                    .iter()
                    .filter(|quad| {
                        (quad.bounds.size.width.0 / scale - width).abs() < 0.01
                            && (quad.bounds.size.height.0 / scale - height).abs() < 0.01
                            && quad.border_widths.top.0 / scale >= 2.0
                            && quad.border_widths.right.0 / scale >= 2.0
                            && quad.border_widths.bottom.0 / scale >= 2.0
                            && quad.border_widths.left.0 / scale >= 2.0
                    })
                    .collect();
                let bounds = border
                    .first()
                    .expect("the focused strip must have a border")
                    .bounds;
                let (left, top, right, bottom) = (
                    bounds.left().0,
                    bounds.top().0,
                    bounds.right().0,
                    bounds.bottom().0,
                );
                for (x, y) in [
                    ((left + right) / 2.0, top + scale),
                    ((left + right) / 2.0, bottom - scale),
                    (left + scale, (top + bottom) / 2.0),
                    (right - scale, (top + bottom) / 2.0),
                ] {
                    assert!(
                        border.iter().any(|quad| {
                            let mask = quad.content_mask.bounds;
                            x >= mask.left().0
                                && x < mask.right().0
                                && y >= mask.top().0
                                && y < mask.bottom().0
                        }),
                        "the focused {edge:?} strip border must not be clipped"
                    );
                }
            });
            cx.press(key);
            assert_eq!(edges.borrow_mut().pop(), Some(edge));
            assert!(edges.borrow().is_empty());
        }
    }

    #[test]
    fn shape_halo_restrokes_six_pixels_wider() {
        assert_eq!(halo_stroke(2.0), 8.0);
        assert_eq!(halo_stroke(12.5), 18.5);
    }

    #[test]
    fn number_halo_is_three_pixels_outside_the_badge() {
        assert_eq!(number_halo_radius("small"), 17.0);
        assert_eq!(number_halo_radius("medium"), 21.0);
        assert_eq!(number_halo_radius("large"), 27.0);
    }

    #[test]
    fn text_halo_grows_by_half_its_stroke_on_every_side() {
        let text_box = TextBox {
            x: 10.0,
            y: 20.0,
            width: 100.0,
            height: 40.0,
            center_x: 60.0,
            center_y: 40.0,
            rotation: 0.0,
        };
        assert_eq!(text_halo_rect(&text_box), (8.0, 18.0, 104.0, 44.0));
    }

    #[test]
    fn circle_halo_follows_the_circle() {
        let circle = Annotation::Circle {
            id: "c".into(),
            x: 50.0,
            y: 60.0,
            radius: 30.0,
            stroke: "#ff0000".into(),
            stroke_width: 4.0,
            fill: None,
        };
        let Annotation::Circle {
            radius,
            stroke_width,
            ..
        } = &circle
        else {
            unreachable!();
        };
        assert!(ellipse_stroke_path(
            50.0,
            60.0,
            *radius as f32,
            *radius as f32,
            1.0,
            halo_stroke(*stroke_width),
        )
        .is_some());
        assert_eq!(halo_stroke(*stroke_width), 10.0);
    }

    #[test]
    fn arrow_halo_reuses_the_arrow_path() {
        let points = [0.0, 0.0, 100.0, 0.0];
        let geometry = arrow_geometry(&points, Some("double"), None, 4.0);
        assert!(geometry.double);
        assert!(geometry.control.is_none());
        assert_eq!(geometry.head_length, 20.0);
        assert_eq!(geometry.start.x, 0.0);
        assert_eq!(geometry.end.x, 100.0);
    }

    #[test]
    fn crop_hint_sits_centred_below_the_box() {
        let (left, top, width) = crop_hint_layout(40.0, 60.0, 200.0, 120.0, 800.0, 600.0);
        assert_eq!(left + width * 0.5, 140.0);
        assert_eq!(top, 190.0);
        assert_eq!(width, CROP_HINT_EST_WIDTH);
    }

    #[test]
    fn crop_hint_clamps_near_edges_and_flips_when_bottom_is_tight() {
        let (left, top, width) = crop_hint_layout(740.0, 200.0, 50.0, 100.0, 800.0, 600.0);
        assert!(left + width <= 800.0 - CROP_HINT_EDGE_PAD + 0.01);
        assert_eq!(top, 310.0);

        let (_, flipped_top, _) = crop_hint_layout(100.0, 500.0, 200.0, 95.0, 800.0, 600.0);
        assert_eq!(flipped_top, 500.0 - CROP_HINT_GAP - CROP_HINT_HEIGHT);

        let (_, inside_top, _) = crop_hint_layout(100.0, 0.0, 200.0, 600.0, 800.0, 600.0);
        assert_eq!(inside_top, 600.0 - CROP_HINT_GAP - CROP_HINT_HEIGHT);
    }

    struct CropOverlaySurface {
        snapshot: SnapshotCell,
        bounds: Rc<RefCell<Option<gpui::Bounds<Pixels>>>>,
        scroll: ScrollHandle,
    }

    impl Render for CropOverlaySurface {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let content = div().size_full().child(EditorCanvas::new(
                self.snapshot.clone(),
                self.bounds.clone(),
                self.scroll.clone(),
                None,
            ));
            crate::ui::window_root::focus_root(content, window, cx)
        }
    }

    #[herogpui::test]
    fn crop_overlay_paints_above_annotations_with_thin_neutral_chrome(
        cx: &mut gpui::TestAppContext,
    ) {
        let base_image = std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![
            image::Frame::new(image::RgbaImage::from_pixel(
                200,
                160,
                image::Rgba([40, 40, 40, 255]),
            ))
        ]));
        let snapshot = Rc::new(RefCell::new(CanvasSnapshot {
            image: Some(base_image),
            image_tiles: Vec::new(),
            redact_patches: std::collections::HashMap::new(),
            image_width: 200.0,
            image_height: 160.0,
            image_opaque: true,
            zoom: 1.0,
            annotations: Vec::new(),
            draft: None,
            tool: Tool::Crop,
            color_hex: "#ff0000".into(),
            stroke_width: 4.0,
            crop: Some((30.0, 20.0, 100.0, 80.0)),
            wallpaper: crate::editor::wallpaper::WallpaperSettings::default(),
            frame_scale: 1.0,
            backdrop: None,
            backdrop_composite: false,
            rounded_matte: None,
            backdrop_tiles: Vec::new(),
            preview_edges: Vec::new(),
            live_background: LiveBackground::None,
            inset_color: None,
            selected: Vec::new(),
            moving: false,
            resizing: false,
            editing_text: None,
            marquee: None,
            balance_crop: None,
            layers: Vec::new(),
            spacing: 0.0,
            extra_annotations: Vec::new(),
            draft_extra: None,
            editing_callout: None,
        }));
        let (view, cx) = herogpui::test::open_window(cx, {
            let snapshot = snapshot.clone();
            move |_, _| CropOverlaySurface {
                snapshot,
                bounds: Rc::new(RefCell::new(None)),
                scroll: ScrollHandle::new(),
            }
        });
        cx.settle();
        let order_without_annotations = cx.update(|window, cx| {
            let theme = active_theme(cx);
            let scale = window.scale_factor();
            let quads = window.painted_quads();
            let crop_box = quads
                .iter()
                .find(|quad| {
                    (quad.bounds.size.width.0 / scale - 100.0).abs() < 0.5
                        && (quad.bounds.size.height.0 / scale - 80.0).abs() < 0.5
                        && (quad.border_widths.top.0 / scale - 1.0).abs() < 0.1
                })
                .expect("crop box must paint with a 1px border");
            assert_ne!(
                crop_box.border_color, theme.primary,
                "crop border must be neutral rather than the accent color"
            );
            let handle_positions: std::collections::BTreeSet<(i32, i32)> = quads
                .iter()
                .filter(|quad| {
                    quad.order > crop_box.order
                        && (quad.bounds.size.width.0 / scale - CROP_HANDLE_SIZE).abs() < 0.5
                        && (quad.bounds.size.height.0 / scale - CROP_HANDLE_SIZE).abs() < 0.5
                        && (quad.border_widths.top.0 / scale - 1.0).abs() < 0.1
                })
                .map(|quad| {
                    assert_ne!(quad.border_color, theme.primary);
                    (
                        (quad.bounds.origin.x.0 / scale).round() as i32,
                        (quad.bounds.origin.y.0 / scale).round() as i32,
                    )
                })
                .collect();
            assert_eq!(handle_positions.len(), 4, "all four 8px handles must paint");
            crop_box.order
        });

        snapshot.borrow_mut().annotations = vec![
            Annotation::Rectangle {
                id: "r1".into(),
                x: 10.0,
                y: 10.0,
                width: 180.0,
                height: 140.0,
                stroke: "#ff0000".into(),
                stroke_width: 4.0,
                fill: Some("#ff0000".into()),
            },
            Annotation::Redact {
                id: "r2".into(),
                x: 20.0,
                y: 20.0,
                width: 120.0,
                height: 90.0,
                style: "blackout".into(),
                intensity: 10.0,
            },
        ];
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        cx.settle();

        cx.update(|window, _| {
            let scale = window.scale_factor();
            let crop_box = window
                .painted_quads()
                .into_iter()
                .find(|quad| {
                    (quad.bounds.size.width.0 / scale - 100.0).abs() < 0.5
                        && (quad.bounds.size.height.0 / scale - 80.0).abs() < 0.5
                        && (quad.border_widths.top.0 / scale - 1.0).abs() < 0.1
                })
                .expect("crop box must still paint with annotations present");
            assert!(
                crop_box.order > order_without_annotations,
                "crop overlay must paint after annotations"
            );
        });
    }
}
