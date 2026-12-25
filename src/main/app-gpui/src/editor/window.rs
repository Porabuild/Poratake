//! Editor window entity — owns editor state, wires the title bar and canvas
//! together, and hosts the color palette popover.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    div, prelude::*, px, Context, DragMoveEvent, ExternalPaths, FileDropEvent,
    ModifiersChangedEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Render,
    ScrollEvent, Styled, Subscription, Window,
};
use herogpui::gpui;

use crate::editor::actions;
#[cfg(test)]
use crate::editor::annotations::{self, ResizeHandle};
use crate::editor::annotations::{Annotation, AnnotationHistory, Point};
use crate::editor::base_image::BaseImage;
use crate::editor::canvas::{CanvasSnapshot, EditorCanvas, LiveBackground};
use crate::editor::effects::{
    ExtraAnnotation, ExtraAnnotationHistory, ExtraTool, MagnifierShape, DEFAULT_MAGNIFIER_ZOOM,
    DEFAULT_SPOTLIGHT_OPACITY, DEFAULT_SPOTLIGHT_RADIUS,
};
#[cfg(test)]
use crate::editor::options::EditorOption;
use crate::editor::options::ZOOM_STEP;
use crate::editor::text_input::InlineTextState;
use crate::editor::title_bar::TitleBar;
use crate::theme::vars::active_theme;
#[cfg(test)]
use crate::ui::chrome;
use crate::ui::colors::Tool;
use crate::ui::confirmation::{self, Confirmation};

mod geometry;
use geometry::to_canvas_point;
#[cfg(test)]
use geometry::{
    apply_resize, build_segment, build_shape, crop_handle_at, drop_edge_for_point,
    normalize_crop_rect, point_in_crop_rect, resize_crop_rect,
};

mod backdrop;
mod export_io;
mod interaction;
mod options_actions;
mod snapshot;
mod state;
mod stroke_text;
mod zoom;

#[cfg(any(test, feature = "parity"))]
use state::load_editor_image;
use state::{
    is_image_path, BackdropKey, CropCorner, CropDrag, EditorStateWriter, ExtraResizeState,
    LiveBackgroundKey, PreCropState, PresetDraft, ResizeState, UndoScope, CROP_MIN_SIZE,
};
#[cfg(test)]
use state::{
    redact_patch_bounds, render_image_from_base, render_redact_patch, ScreenshotComposition,
    BACKGROUND_DEFAULT_COLORS,
};
pub use state::{
    BackgroundDraft, BackgroundDraftType, BACKGROUND_MAX_COLORS, BACKGROUND_MIN_COLORS,
    BACKGROUND_PALETTE,
};
pub(crate) use state::{PersistedEditorState, PreparedScreenshot};
use zoom::{build_handlers, zoom_control};

pub struct EditorWindow {
    pub image: Option<Arc<gpui::RenderImage>>,
    pub(crate) base_image: Option<Arc<BaseImage>>,
    base_pixmap: Option<(std::sync::Weak<BaseImage>, Arc<tiny_skia::Pixmap>, bool)>,
    pub is_copied: bool,
    copy_pending: bool,
    pin_pending: bool,
    confirmation: Option<Confirmation>,
    copy_task: Option<gpui::Task<()>>,
    pub image_width: f32,
    pub image_height: f32,
    image_opaque: bool,
    pub file_path: String,
    pub tool: Tool,
    pub extra_tool: Option<ExtraTool>,
    pub color_hex: String,
    pub stroke_width: f64,
    pub arrow_style: String,
    pub highlight_color: String,
    pub highlight_opacity: f64,
    pub number_style: String,
    pub number_size: String,
    pub number_start_value: f64,
    pub text_background: bool,
    pub text_font_size: f64,
    pub text_font_family: String,
    pub redact_style: String,
    pub redact_intensity: f64,
    pub shape_fill_mode: String,
    pub spotlight_opacity: f64,
    pub spotlight_radius: f64,
    pub magnifier_zoom: f64,
    pub magnifier_shape: MagnifierShape,
    pub zoom: f32,
    pub history: AnnotationHistory,
    pub draft: Option<Annotation>,
    pub extra_history: ExtraAnnotationHistory,
    pub draft_extra: Option<ExtraAnnotation>,
    pub drag_start: Option<Point>,
    pending_pointer_update: Option<Point>,
    pending_stroke_points: Vec<Point>,
    pending_stroke_shift: bool,
    pointer_update_scheduled: bool,
    text_editor: Option<(String, gpui::Entity<InlineTextState>)>,
    callout_text_editor: Option<(String, gpui::Entity<InlineTextState>)>,
    auto_redact_pending: bool,
    undo_log: Vec<UndoScope>,
    redo_log: Vec<UndoScope>,
    /// The pending crop rectangle in image coordinates.
    crop: Option<(f64, f64, f64, f64)>,
    crop_drag: Option<CropDrag>,
    pre_crop: Option<PreCropState>,
    /// The zoom control's measured rect, so its `backdrop-blur-md` can sample
    /// the capture underneath it. Measured rather than computed because the
    /// bar's width follows its label.
    pub(crate) zoom_bar_bounds: std::rc::Rc<std::cell::RefCell<Option<gpui::Bounds<gpui::Pixels>>>>,
    /// The blurred crop behind the zoom control, rebuilt only when the sampled
    /// region moves.
    zoom_backdrop: Option<crate::editor::zoom_backdrop::ZoomBackdrop>,
    zoom_backdrop_requested: Option<crate::editor::zoom_backdrop::BackdropKey>,
    fit_for: Option<(gpui::Size<Pixels>, bool, (f32, f32))>,
    pub wallpaper: crate::editor::wallpaper::WallpaperSettings,
    native_scale: f64,
    window_scale: f64,
    wallpaper_preset_id: String,
    background_editor: Option<BackgroundDraft>,
    background_editor_generation: u64,
    background_picker_open: bool,
    background_previews: crate::editor::background::BackgroundPreviews,
    preset_draft: Option<PresetDraft>,
    sheet_closing: bool,
    sheet_close_task: Option<gpui::Task<()>>,
    pub cloud_upload: crate::cloud::UploadState,
    cloud_upload_reset: Option<gpui::Task<()>>,
    redact_patches: std::collections::HashMap<String, crate::editor::canvas::RedactPatch>,
    pub snapshot: SnapshotCell,
    pub bounds: Rc<RefCell<Option<gpui::Bounds<Pixels>>>>,
    /// Images attached to the capture's edges.
    layers: Vec<crate::editor::layers::ImageLayer>,
    /// Whether the edge overlay for attaching a capture is showing.
    capture_mode: bool,
    meta_held: bool,
    /// The edge a dragged image would attach to, while an OS drag hovers the
    /// stage — the `useImageDrop` state.
    drop_edge: Option<crate::editor::layers::Edge>,
    /// The margin the balance option trims, recomputed when it is turned on.
    balance_crop: Option<(f32, f32, f32, f32)>,
    selected_annotations: Vec<String>,
    move_origin: Option<Point>,
    move_original: Option<(Point, Vec<Annotation>)>,
    resize_state: Option<ResizeState>,
    extra_move_original: Option<(Point, Vec<ExtraAnnotation>)>,
    extra_resize_state: Option<ExtraResizeState>,
    marquee: Option<(Point, Point)>,
    annotation_clipboard: Vec<Annotation>,
    extra_clipboard: Vec<ExtraAnnotation>,
    /// The rasterized wallpaper backdrop and the settings it was made for,
    /// so it is only re-rendered when the wallpaper actually changes.
    backdrop: Option<Arc<gpui::RenderImage>>,
    backdrop_composite: bool,
    rounded_matte: Option<Arc<gpui::RenderImage>>,
    backdrop_tiles: Vec<crate::editor::export::PreviewEdgeImage>,
    preview_edges: Vec<crate::editor::export::PreviewEdgeImage>,
    image_tiles: Vec<crate::editor::export::PreviewEdgeImage>,
    retired_preview_edges: Vec<Arc<gpui::RenderImage>>,
    backdrop_key: Option<BackdropKey>,
    rendered_backdrop_key: Option<BackdropKey>,
    live_background_cache: Option<(LiveBackgroundKey, Arc<gpui::RenderImage>)>,
    backdrop_in_flight: bool,
    backdrop_pending: bool,
    inset_color: Option<String>,
    /// The stage's scroll position, which ctrl-drag pans.
    stage_scroll: gpui::ScrollHandle,
    /// Pointer position and scroll offset a pan started from.
    pan_origin: Option<(gpui::Point<Pixels>, gpui::Point<Pixels>)>,
    next_id: u32,
    editor_state_writer: Arc<EditorStateWriter>,
    requested_editor_state: Option<PersistedEditorState>,
    editor_state_write_task: Option<gpui::Task<()>>,
    pub focus_handle: gpui::FocusHandle,
    save_dialog_open: bool,
    bounds_sub: Option<Subscription>,
    activation_sub: Option<Subscription>,
}

pub type SnapshotCell = Rc<RefCell<CanvasSnapshot>>;

impl EditorWindow {
    #[cfg(any(test, feature = "parity"))]
    pub fn from_file(path: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::from_prepared(path, None, load_editor_image(path), window, cx)
    }

    #[cfg(test)]
    pub(crate) fn from_file_with_state(
        path: &str,
        persisted: PersistedEditorState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::from_prepared(path, Some(persisted), load_editor_image(path), window, cx)
    }

    pub(crate) fn from_prepared(
        path: &str,
        persisted: Option<PersistedEditorState>,
        prepared: Option<PreparedScreenshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let persisted =
            persisted.unwrap_or_else(|| PersistedEditorState::load_for_screenshot(path));
        let (width, height) = prepared
            .as_ref()
            .map_or((0., 0.), PreparedScreenshot::dimensions);
        let (base_image, image, image_tiles) = prepared.map_or_else(
            || (None, None, Vec::new()),
            |prepared| {
                let image = prepared.base.render_image();
                (Some(prepared.base), Some(image), prepared.tiles)
            },
        );
        let prefs = crate::state::try_state(cx)
            .map(|service| service.config.get().editor)
            .unwrap_or_default();
        let persisted_snapshot = persisted.clone();
        let next_id = persisted
            .annotations
            .iter()
            .map(|annotation| annotation.id())
            .chain(persisted.extra_annotations.iter().map(ExtraAnnotation::id))
            .filter_map(|id| id.strip_prefix("ann-"))
            .filter_map(|id| id.parse::<u32>().ok())
            .max()
            .unwrap_or(0);
        let image_opaque = base_image.as_deref().is_some_and(BaseImage::is_opaque);
        let mut editor = Self {
            image,
            base_image,
            base_pixmap: None,
            layers: persisted.layers,
            capture_mode: false,
            meta_held: false,
            drop_edge: None,
            balance_crop: None,
            selected_annotations: Vec::new(),
            move_origin: None,
            move_original: None,
            resize_state: None,
            extra_move_original: None,
            extra_resize_state: None,
            marquee: None,
            annotation_clipboard: Vec::new(),
            extra_clipboard: Vec::new(),
            backdrop: None,
            backdrop_composite: false,
            rounded_matte: None,
            backdrop_tiles: Vec::new(),
            preview_edges: Vec::new(),
            image_tiles,
            retired_preview_edges: Vec::new(),
            backdrop_key: None,
            rendered_backdrop_key: None,
            live_background_cache: None,
            backdrop_in_flight: false,
            backdrop_pending: false,
            inset_color: None,
            stage_scroll: gpui::ScrollHandle::new(),
            pan_origin: None,
            is_copied: false,
            copy_pending: false,
            pin_pending: false,
            confirmation: None,
            copy_task: None,
            image_width: width,
            image_height: height,
            image_opaque,
            file_path: path.to_string(),
            tool: Tool::from_id(&prefs.last_tool)
                .filter(|tool| *tool != Tool::Wallpaper)
                .unwrap_or(Tool::Select),
            extra_tool: None,
            color_hex: prefs.color.clone(),
            stroke_width: prefs.stroke_width,
            arrow_style: prefs.arrow_style.clone(),
            highlight_color: prefs.highlight_color.clone(),
            highlight_opacity: prefs.highlight_opacity,
            number_style: prefs.number_style.clone(),
            number_size: prefs.number_size.clone(),
            number_start_value: prefs.number_start_value,
            text_background: prefs.text_background,
            text_font_size: prefs.text_font_size,
            text_font_family: prefs.text_font_family.clone(),
            redact_style: prefs.redact_style.clone(),
            redact_intensity: prefs.redact_intensity,
            shape_fill_mode: prefs.shape_fill_mode.clone(),
            spotlight_opacity: DEFAULT_SPOTLIGHT_OPACITY,
            spotlight_radius: DEFAULT_SPOTLIGHT_RADIUS,
            magnifier_zoom: DEFAULT_MAGNIFIER_ZOOM,
            magnifier_shape: MagnifierShape::Circle,
            zoom: 1.0,
            history: AnnotationHistory::new(persisted.annotations),
            draft: None,
            extra_history: ExtraAnnotationHistory::with_initial(persisted.extra_annotations),
            draft_extra: None,
            drag_start: None,
            pending_pointer_update: None,
            pending_stroke_points: Vec::new(),
            pending_stroke_shift: false,
            pointer_update_scheduled: false,
            text_editor: None,
            callout_text_editor: None,
            auto_redact_pending: false,
            undo_log: Vec::new(),
            redo_log: Vec::new(),
            crop: None,
            crop_drag: None,
            pre_crop: None,
            zoom_bar_bounds: Rc::new(RefCell::new(None)),
            fit_for: None,
            zoom_backdrop: None,
            zoom_backdrop_requested: None,
            wallpaper: persisted.wallpaper,
            native_scale: crate::editor::wallpaper::native_scale(
                f64::from(width),
                f64::from(height),
                f64::from(window.scale_factor()),
            ),
            window_scale: f64::from(window.scale_factor()),
            wallpaper_preset_id: String::new(),
            background_editor: None,
            background_editor_generation: 0,
            background_picker_open: false,
            background_previews: crate::editor::background::BackgroundPreviews::default(),
            preset_draft: None,
            sheet_closing: false,
            sheet_close_task: None,
            cloud_upload: crate::cloud::UploadState::Idle,
            cloud_upload_reset: None,
            redact_patches: std::collections::HashMap::new(),
            snapshot: Rc::new(RefCell::new(CanvasSnapshot {
                image: None,
                image_tiles: Vec::new(),
                redact_patches: std::collections::HashMap::new(),
                image_width: width,
                image_height: height,
                image_opaque,
                zoom: 1.0,
                annotations: Vec::new(),
                draft: None,
                tool: Tool::from_id(&prefs.last_tool)
                    .filter(|tool| *tool != Tool::Wallpaper)
                    .unwrap_or(Tool::Select),
                color_hex: prefs.color.clone(),
                stroke_width: prefs.stroke_width,
                crop: None,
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
            })),
            bounds: Rc::new(RefCell::new(None)),
            next_id,
            editor_state_writer: Arc::new(EditorStateWriter {
                revision: 0.into(),
                persisted: parking_lot::Mutex::new(Some(persisted_snapshot.clone())),
            }),
            requested_editor_state: Some(persisted_snapshot),
            editor_state_write_task: None,
            focus_handle: cx.focus_handle(),
            save_dialog_open: false,
            bounds_sub: None,
            activation_sub: None,
        };
        editor.activation_sub = Some(cx.observe_window_activation(window, |editor, window, cx| {
            if window.is_window_active() || !editor.meta_held {
                return;
            }
            editor.meta_held = false;
            cx.notify();
        }));
        editor.bounds_sub = Some(cx.observe_window_bounds(window, |_, window, _cx| {
            if window.is_maximized() {
                return;
            }
            let size = window.bounds().size;
            crate::config::window_state::set(
                crate::config::window_state::SCREENSHOT_EDITOR,
                f32::from(size.width),
                f32::from(size.height),
            );
        }));
        if editor.layers.is_empty()
            || editor.wallpaper.supports_edge_preview(true)
            || crate::render::window_frame::theme(&editor.wallpaper.window_frame.style).is_some()
        {
            editor.refresh_balance_crop();
        }
        editor.refresh_raster_patches();
        editor.sync_snapshot(cx);
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = weak.update(cx, |editor, _| {
                editor.force_persist_editor_state();
                editor.release_gpu_resources(window);
            });
            crate::system::memory::reclaim_idle_memory();
            true
        });
        window.focus(&editor.focus_handle, cx);
        editor
    }
}

impl Render for EditorWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let theme = active_theme(cx);
        let native_scale = crate::editor::wallpaper::native_scale(
            f64::from(self.image_width),
            f64::from(self.image_height),
            f64::from(window.scale_factor()),
        );
        let mut scale_or_layout_changed = false;
        if self.native_scale != native_scale {
            self.native_scale = native_scale;
            self.refresh_raster_patches();
            scale_or_layout_changed = true;
        }
        let window_scale = f64::from(window.scale_factor());
        if self.window_scale != window_scale {
            self.window_scale = window_scale;
            self.retire_backdrop();
            self.backdrop_key = None;
            scale_or_layout_changed = true;
        }
        let zoom_before = self.zoom;
        self.fit_to_window(window, cx);
        if self.zoom != zoom_before {
            scale_or_layout_changed = true;
        }
        for image in self.retired_preview_edges.drain(..) {
            let _ = window.drop_image(image);
        }
        if scale_or_layout_changed || !self.is_interactive_transform() {
            self.refresh_backdrop(cx);
            self.sync_snapshot(cx);
        } else {
            self.sync_interactive_snapshot();
        }
        self.refresh_zoom_backdrop(window, cx);

        let handlers = build_handlers(&weak);
        let shortcuts = crate::state::state(cx)
            .config
            .read(|config| config.shortcuts.clone());

        let sheet_open = self.tool == Tool::Wallpaper;
        if sheet_open {
            self.ensure_background_previews(cx);
        }
        if self.sheet_closing {
            self.schedule_sheet_unmount(cx);
        }
        let sheet_mounted = sheet_open || self.sheet_closing;
        let preset_draft = self.preset_draft.as_ref().map(|draft| {
            let name = draft.field.read(cx).value().to_string();
            (draft.field.clone(), name)
        });
        let capture_overlay = actions::capture_overlay_visible(self.capture_mode, self.meta_held);

        let snapshot_cell = self.snapshot.clone();
        let bounds_cell = self.bounds.clone();

        let down_entity = cx.entity().downgrade();
        let move_entity = cx.entity().downgrade();
        let up_entity = cx.entity().downgrade();

        let root = div()
            .id("editor-window")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .font_family(crate::ui::font::UI_FONT)
            .text_color(theme.foreground)
            .track_focus(&self.focus_handle)
            .on_modifiers_changed(cx.listener(
                |this, event: &ModifiersChangedEvent, _window, cx| {
                    let held = actions::is_meta_held(&event.modifiers, cx);
                    if this.meta_held == held {
                        return;
                    }
                    this.meta_held = held;
                    cx.notify();
                },
            ));
        let root = if self.text_editor.is_none() && self.callout_text_editor.is_none() {
            root.key_context("Editor")
        } else {
            root
        };

        let content = root
            .on_action(
                cx.listener(|this, _: &actions::ToolSelect, _, cx| this.set_tool(Tool::Select, cx)),
            )
            .on_action(
                cx.listener(|this, _: &actions::ToolPen, _, cx| this.set_tool(Tool::Pen, cx)),
            )
            .on_action(cx.listener(|this, _: &actions::ToolHighlight, _, cx| {
                this.set_tool(Tool::Highlight, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::ToolRectangle, _, cx| {
                this.set_tool(Tool::Rectangle, cx)
            }))
            .on_action(
                cx.listener(|this, _: &actions::ToolCircle, _, cx| this.set_tool(Tool::Circle, cx)),
            )
            .on_action(
                cx.listener(|this, _: &actions::ToolLine, _, cx| this.set_tool(Tool::Line, cx)),
            )
            .on_action(
                cx.listener(|this, _: &actions::ToolArrow, _, cx| this.set_tool(Tool::Arrow, cx)),
            )
            .on_action(
                cx.listener(|this, _: &actions::ToolText, _, cx| this.set_tool(Tool::Text, cx)),
            )
            .on_action(
                cx.listener(|this, _: &actions::ToolNumber, _, cx| this.set_tool(Tool::Number, cx)),
            )
            .on_action(
                cx.listener(|this, _: &actions::ToolRedact, _, cx| this.set_tool(Tool::Redact, cx)),
            )
            .on_action(
                cx.listener(|this, _: &actions::ToolCrop, _, cx| this.set_tool(Tool::Crop, cx)),
            )
            .on_action(cx.listener(|this, _: &actions::ToolWallpaper, _, cx| {
                this.set_tool(Tool::Wallpaper, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::ExtraSpotlight, _, cx| {
                this.set_extra_tool(ExtraTool::Spotlight, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &actions::ExtraCallout, _, cx| {
                this.set_extra_tool(ExtraTool::Callout, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &actions::ExtraMagnifier, _, cx| {
                this.set_extra_tool(ExtraTool::Magnifier, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &actions::AutoRedact, _, cx| {
                this.run_auto_redact(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::Undo, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &actions::Redo, _, cx| this.redo(cx)))
            .on_action(
                cx.listener(|this, _: &actions::SaveScreenshot, window, cx| {
                    this.save_as(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &actions::PrintScreenshot, _, cx| {
                this.print(cx);
            }))
            .on_action(
                cx.listener(|this, _: &actions::DeleteScreenshot, window, cx| {
                    this.delete_file(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &actions::ApplyCrop, _, cx| {
                if this.crop.is_some() {
                    this.apply_crop(cx);
                } else {
                    this.commit_active_text(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &actions::CancelCrop, _, cx| {
                if this.crop.is_some() {
                    this.cancel_crop(cx);
                } else if this.callout_text_editor.is_some() {
                    this.cancel_callout_text(cx);
                } else if this.text_editor.is_some() {
                    this.cancel_text(cx);
                } else if this.draft.is_some() || this.draft_extra.is_some() {
                    this.draft = None;
                    this.draft_extra = None;
                    this.sync_snapshot(cx);
                    cx.notify();
                } else {
                    this.finish_active_transform(cx);
                    this.selected_annotations.clear();
                    this.move_origin = None;
                    this.move_original = None;
                    this.extra_move_original = None;
                    this.resize_state = None;
                    this.extra_resize_state = None;
                    this.sync_snapshot(cx);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &actions::ToggleCaptureMode, _, cx| {
                this.toggle_capture_mode(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::CloudUpload, _, cx| {
                this.upload_to_cloud(cx);
            }))
            .on_action(
                cx.listener(|this, _: &actions::CopyAnnotation, window, cx| {
                    if !this.copy_selected_annotation(cx) {
                        this.copy_to_clipboard(window, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &actions::CutAnnotation, _, cx| {
                this.cut_selected_annotation(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::PasteAnnotation, _, cx| {
                this.paste_annotations(cx);
            }))
            .on_action(
                cx.listener(|this, _: &actions::SelectAllAnnotations, _, cx| {
                    this.select_all_annotations(cx);
                }),
            )
            .on_action(cx.listener(|this, _: &actions::DeleteAnnotation, _, cx| {
                this.delete_selected_annotation(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::ZoomIn, _, cx| {
                this.set_zoom(this.zoom + ZOOM_STEP, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &actions::ZoomOut, _, cx| {
                this.set_zoom(this.zoom - ZOOM_STEP, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &actions::ZoomReset, _, cx| {
                this.set_zoom(1.0, cx);
                cx.notify();
            }))
            .child(TitleBar {
                options: self.tool_options_state(),
                highlight_color: self.highlight_color.clone().into(),
                shortcuts: shortcuts.editor.clone(),
                cloud_upload_shortcut: shortcuts.editor_actions.upload_to_cloud.clone().into(),
                can_undo: !self.undo_log.is_empty() || self.history.can_undo(),
                can_redo: !self.redo_log.is_empty() || self.history.can_redo(),
                is_copied: self.is_copied,
                is_copying: self.copy_pending,
                is_pinning: self.pin_pending,
                is_uploading: self.cloud_upload == crate::cloud::UploadState::Uploading,
                is_upload_done: self.cloud_upload == crate::cloud::UploadState::Success,
                is_capture_mode: self.capture_mode,
                is_auto_redacting: self.auto_redact_pending,
                handlers: handlers.clone(),
            })
            .child(
                div()
                    .id("editor-body")
                    .relative()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .when(sheet_mounted, |el| {
                        el.child(crate::editor::wallpaper_sheet::render(
                            &crate::editor::wallpaper_sheet::SheetState {
                                wallpaper: &self.wallpaper,
                                has_layers: !self.layers.is_empty(),
                                preset_id: &self.wallpaper_preset_id,
                                draft: self.background_editor.as_ref(),
                                background_picker_open: self.background_picker_open,
                                previews: &self.background_previews,
                                preset_draft: preset_draft.as_ref().map(|(field, name)| {
                                    crate::editor::wallpaper_sheet::PresetDraftView {
                                        field,
                                        name: name.as_str(),
                                    }
                                }),
                                closing: self.sheet_closing,
                            },
                            &handlers,
                            window,
                            cx,
                        ))
                    })
                    .child(
                        div()
                            .id("canvas-area")
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_hidden()
                            .cursor(if self.extra_tool.is_some() {
                                gpui::CursorStyle::Crosshair
                            } else {
                                crate::editor::options::tool_cursor(self.tool)
                            })
                            .child(EditorCanvas::new(
                                snapshot_cell,
                                bounds_cell,
                                self.stage_scroll.clone(),
                                self.active_text_overlay(cx),
                            ))
                            .when(capture_overlay, |el| {
                                let entity = cx.entity().downgrade();
                                el.child(crate::editor::canvas::capture_edge_overlay(
                                    &theme,
                                    std::rc::Rc::new(move |edge, window, cx| {
                                        if let Some(entity) = entity.upgrade() {
                                            entity.update(cx, |editor, cx| {
                                                editor.attach_layer(edge, window, cx)
                                            });
                                        }
                                    }),
                                ))
                            })
                            .when(self.drop_edge.is_some(), |el| {
                                el.child(crate::editor::canvas::drop_zone_overlay(
                                    self.drop_edge,
                                    &theme,
                                ))
                            })
                            .on_drag_move::<ExternalPaths>(cx.listener(
                                |this, event: &DragMoveEvent<ExternalPaths>, _window, cx| {
                                    if !event.drag(cx).0.iter().any(|path| is_image_path(path)) {
                                        if this.drop_edge.take().is_some() {
                                            cx.notify();
                                        }
                                        return;
                                    }
                                    let before = this.drop_edge;
                                    this.update_drop_edge(event.event.position, event.bounds);
                                    if this.drop_edge != before {
                                        cx.notify();
                                    }
                                },
                            ))
                            .on_drop::<ExternalPaths>(cx.listener(
                                |this, paths: &ExternalPaths, _window, cx| {
                                    this.handle_image_drop(paths, cx);
                                },
                            ))
                            .on_file_drop_exit(cx.listener(
                                |this, _event: &FileDropEvent, _window, cx| {
                                    if this.drop_edge.take().is_some() {
                                        cx.notify();
                                    }
                                },
                            ))
                            .on_mouse_down(gpui::MouseButton::Left, {
                                let entity = down_entity;
                                move |event: &MouseDownEvent, window, cx| {
                                    entity
                                        .update(cx, |editor, cx| {
                                            // Ctrl/Cmd-drag pans the stage instead of
                                            // drawing, matching `usePanOnDrag`.
                                            if event.modifiers.secondary(cx) {
                                                editor.pan_origin = Some((
                                                    event.position,
                                                    editor.stage_scroll.offset(),
                                                ));
                                                return;
                                            }
                                            if editor.text_editor.is_some()
                                                || editor.callout_text_editor.is_some()
                                            {
                                                editor.commit_active_text(cx);
                                                window.focus(&editor.focus_handle, cx);
                                                window.prevent_default();
                                                return;
                                            }
                                            let bounds = *editor.bounds.borrow();
                                            let point = to_canvas_point(
                                                event.position,
                                                bounds,
                                                editor.zoom,
                                            );
                                            if event.click_count >= 2 && editor.tool != Tool::Crop {
                                                if let Some(id) = editor.callout_at(point) {
                                                    editor.begin_callout_reedit(&id, window, cx);
                                                    cx.notify();
                                                    return;
                                                }
                                                if let Some(id) = editor.text_annotation_at(point) {
                                                    editor.begin_text_reedit(&id, window, cx);
                                                    cx.notify();
                                                    return;
                                                }
                                            }
                                            editor.start_stroke(
                                                point,
                                                event.modifiers.shift,
                                                window,
                                                cx,
                                            );
                                            cx.notify();
                                        })
                                        .ok();
                                }
                            })
                            .on_mouse_move({
                                let entity = move_entity;
                                move |event: &MouseMoveEvent, window, cx| {
                                    let position = event.position;
                                    entity
                                        .update(cx, |editor, cx| {
                                            if let Some((pointer, offset)) = editor.pan_origin {
                                                editor.stage_scroll.set_offset(gpui::point(
                                                    offset.x + (position.x - pointer.x),
                                                    offset.y + (position.y - pointer.y),
                                                ));
                                                cx.notify();
                                                return;
                                            }
                                            if let Some((_, field)) = editor
                                                .callout_text_editor
                                                .clone()
                                                .or_else(|| editor.text_editor.clone())
                                            {
                                                if field.read(cx).is_selecting() {
                                                    field.update(cx, |state, cx| {
                                                        if state.update_drag_selection(position) {
                                                            cx.notify();
                                                        }
                                                    });
                                                    return;
                                                }
                                            }
                                            if editor.has_active_pointer_drag() {
                                                let bounds = *editor.bounds.borrow();
                                                let point =
                                                    to_canvas_point(position, bounds, editor.zoom);
                                                editor.queue_pointer_update(
                                                    point,
                                                    event.modifiers.shift,
                                                    window,
                                                    cx,
                                                );
                                            }
                                        })
                                        .ok();
                                }
                            })
                            .on_mouse_up(gpui::MouseButton::Left, {
                                let entity = up_entity;
                                move |event: &MouseUpEvent, window, cx| {
                                    entity
                                        .update(cx, |editor, cx| {
                                            if let Some((pointer, offset)) =
                                                editor.pan_origin.take()
                                            {
                                                editor.stage_scroll.set_offset(gpui::point(
                                                    offset.x + (event.position.x - pointer.x),
                                                    offset.y + (event.position.y - pointer.y),
                                                ));
                                            } else if editor.has_active_pointer_drag() {
                                                let point = to_canvas_point(
                                                    event.position,
                                                    *editor.bounds.borrow(),
                                                    editor.zoom,
                                                );
                                                editor.queue_pointer_update(
                                                    point,
                                                    event.modifiers.shift,
                                                    window,
                                                    cx,
                                                );
                                            }
                                            if let Some((_, field)) = editor
                                                .callout_text_editor
                                                .clone()
                                                .or_else(|| editor.text_editor.clone())
                                            {
                                                field.update(cx, |state, _| state.end_selection());
                                                return;
                                            }
                                            editor.apply_pending_pointer_update(cx);
                                            editor.finish_stroke_in_window(Some(window), cx);
                                            cx.notify();
                                        })
                                        .ok();
                                }
                            })
                            .on_scroll({
                                let entity = cx.entity().downgrade();
                                move |event: &ScrollEvent, _window, cx| {
                                    if !event.modifiers.secondary(cx) {
                                        return;
                                    }
                                    let delta = event.delta.pixel_delta(px(36.0)).y;
                                    entity
                                        .update(cx, |editor, cx| {
                                            let step = if delta > Pixels::ZERO {
                                                -ZOOM_STEP
                                            } else if delta < Pixels::ZERO {
                                                ZOOM_STEP
                                            } else {
                                                return;
                                            };
                                            editor.set_zoom(editor.zoom + step, cx);
                                            cx.stop_propagation();
                                            cx.notify();
                                        })
                                        .ok();
                                }
                            })
                            .child(zoom_control(
                                self.zoom,
                                self.zoom_backdrop.as_ref().map(|b| b.image()),
                                self.zoom_bar_bounds.clone(),
                                &handlers,
                                &theme,
                            )),
                    ),
            );
        let content = div()
            .relative()
            .size_full()
            .child(content)
            .child(confirmation::render(
                self.confirmation.as_ref(),
                "editor-delete-confirmation",
                window,
                cx,
            ));
        crate::ui::window_root::focus_root(content, window, cx)
    }
}

impl EditorWindow {
    pub(super) fn close_window(&mut self, persist: bool, window: &mut Window) {
        if persist {
            self.force_persist_editor_state();
        } else {
            self.file_path.clear();
        }
        self.release_gpu_resources(window);
        crate::system::memory::reclaim_idle_memory();
        window.remove_window();
    }
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        self.force_persist_editor_state();
        crate::system::memory::reclaim_idle_memory();
    }
}

#[cfg(test)]
mod tests;
