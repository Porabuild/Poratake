use std::path::Path;
use std::sync::Arc;

use gpui::{Context, Window};
use herogpui::components::InputState;
use herogpui::{gpui, AppContext};

#[cfg(all(feature = "parity", target_os = "macos"))]
use crate::editor::annotations::Annotation;
use crate::ui::chrome;
use crate::ui::colors::Tool;

use super::state::{PersistedEditorState, PresetDraft};
use super::EditorWindow;

impl EditorWindow {
    pub(super) fn sync_snapshot(&mut self, cx: &mut Context<Self>) {
        let wallpaper = self.wallpaper.for_scale(self.native_scale);
        let live_background = self.resolve_live_background(&wallpaper, cx);
        {
            let mut snap = self.snapshot.borrow_mut();
            snap.redact_patches = self.redact_patches_by_id();
            snap.crop = self.crop;
            snap.wallpaper = wallpaper.clone();
            snap.frame_scale = self.native_scale;
            snap.backdrop = self.backdrop.clone();
            snap.backdrop_composite = self.backdrop_composite;
            snap.rounded_matte = self.rounded_matte.clone();
            snap.backdrop_tiles = self.backdrop_tiles.clone();
            snap.preview_edges = self.preview_edges.clone();
            snap.live_background = live_background;
            snap.inset_color = self.inset_color.clone();
            snap.selected = self.selected_annotations.clone();
            snap.moving = self.move_original.is_some();
            snap.resizing = self
                .resize_state
                .as_ref()
                .is_some_and(|state| state.original.is_some());
            snap.editing_text = self.text_editor.as_ref().map(|(id, _)| id.clone());
            snap.marquee = self.marquee.map(|(start, current)| {
                let left = f64::from(start.x).min(f64::from(current.x));
                let top = f64::from(start.y).min(f64::from(current.y));
                let right = f64::from(start.x).max(f64::from(current.x));
                let bottom = f64::from(start.y).max(f64::from(current.y));
                (left, top, right - left, bottom - top)
            });
            snap.balance_crop = self.balance_crop;
            if snap.layers != self.layers {
                snap.layers.clone_from(&self.layers);
            }
            snap.spacing = wallpaper.spacing;
            snap.image = self.image.clone();
            snap.image_tiles = self.image_tiles.clone();
            snap.image_width = self.image_width;
            snap.image_height = self.image_height;
            snap.image_opaque = self.image_opaque;
            snap.zoom = self.zoom;
            snap.annotations = self.history.current().to_vec();
            snap.draft = self.draft.clone();
            snap.extra_annotations = self.extra_history.current().to_vec();
            snap.draft_extra = self.draft_extra.clone();
            snap.editing_callout = self.callout_text_editor.as_ref().map(|(id, _)| id.clone());
            snap.tool = self.tool;
            snap.color_hex = self.color_hex.clone();
            snap.stroke_width = self.stroke_width;
        }
        self.persist_editor_state(cx);
    }

    pub(super) fn is_interactive_transform(&self) -> bool {
        self.move_original.is_some()
            || self.extra_move_original.is_some()
            || self
                .resize_state
                .as_ref()
                .is_some_and(|state| state.original.is_some())
            || self
                .extra_resize_state
                .as_ref()
                .is_some_and(|state| state.original.is_some())
            || self.marquee.is_some()
            || self.crop_drag.is_some()
            || (self.drag_start.is_some()
                && (self.draft.is_some() || self.draft_extra.is_some() || self.tool == Tool::Crop))
    }

    pub(super) fn sync_interactive_snapshot(&mut self) {
        let mut snap = self.snapshot.borrow_mut();
        let current = self.history.current();
        if snap.annotations.len() == current.len()
            && snap
                .annotations
                .iter()
                .zip(current.iter())
                .all(|(a, b)| a.id() == b.id())
        {
            if self.move_original.is_some() || self.resize_state.is_some() {
                for (dst, src) in snap.annotations.iter_mut().zip(current.iter()) {
                    if self.selected_annotations.iter().any(|id| dst.id() == id) {
                        if self.move_original.is_some() {
                            dst.set_translated_from(src, 0.0, 0.0);
                        } else {
                            *dst = src.clone();
                        }
                    }
                }
            }
        } else {
            snap.annotations = current.to_vec();
        }
        snap.extra_annotations = self.extra_history.current().to_vec();
        snap.draft = self.draft.clone();
        snap.draft_extra = self.draft_extra.clone();
        snap.editing_callout = self.callout_text_editor.as_ref().map(|(id, _)| id.clone());
        snap.crop = self.crop;
        snap.marquee = self.marquee.map(|(start, current)| {
            let left = f64::from(start.x).min(f64::from(current.x));
            let top = f64::from(start.y).min(f64::from(current.y));
            let right = f64::from(start.x).max(f64::from(current.x));
            let bottom = f64::from(start.y).max(f64::from(current.y));
            (left, top, right - left, bottom - top)
        });
        snap.selected = self.selected_annotations.clone();
        snap.moving = self.move_original.is_some() || self.extra_move_original.is_some();
        snap.resizing = self
            .resize_state
            .as_ref()
            .is_some_and(|state| state.original.is_some())
            || self
                .extra_resize_state
                .as_ref()
                .is_some_and(|state| state.original.is_some());
    }

    pub(super) fn current_persisted_state(&self) -> PersistedEditorState {
        PersistedEditorState {
            annotations: self.history.current().to_vec(),
            extra_annotations: self.extra_history.current().to_vec(),
            wallpaper: self.wallpaper.clone(),
            layers: self.layers.clone(),
        }
    }

    pub(super) fn persist_editor_state(&mut self, cx: &mut Context<Self>) {
        if self.file_path.is_empty()
            || self.draft.is_some()
            || self.draft_extra.is_some()
            || self.move_origin.is_some()
            || self.resize_state.is_some()
            || self.extra_resize_state.is_some()
        {
            return;
        }
        if self.requested_editor_state.as_ref().is_some_and(|prev| {
            prev.wallpaper == self.wallpaper
                && prev.layers == self.layers
                && prev.annotations == self.history.current()
                && prev.extra_annotations == self.extra_history.current()
        }) {
            return;
        }

        let state = self.current_persisted_state();
        self.requested_editor_state = Some(state.clone());
        let writer = self.editor_state_writer.clone();
        let revision = writer.next_revision();
        let path = std::path::PathBuf::from(&self.file_path);
        self.editor_state_write_task = Some(cx.spawn(async move |editor, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            let written = cx
                .background_executor()
                .spawn(async move { writer.write(&path, state, revision) })
                .await;
            if !written {
                let _ = editor.update(cx, |editor, _| editor.requested_editor_state = None);
            }
        }));
    }

    pub(super) fn force_persist_editor_state(&mut self) {
        self.editor_state_write_task.take();
        if self.file_path.is_empty() {
            return;
        }
        let state = self.current_persisted_state();
        let revision = self.editor_state_writer.next_revision();
        self.editor_state_writer
            .write(Path::new(&self.file_path), state, revision);
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn add_annotation_for_parity(&mut self, cx: &mut Context<Self>) {
        let mut annotations = self.history.current().to_vec();
        annotations.push(Annotation::Rectangle {
            id: self.annotation_id(),
            x: 24.,
            y: 24.,
            width: 80.,
            height: 60.,
            stroke: "#ff0000".into(),
            stroke_width: 3.,
            fill: None,
        });
        self.push_annotations(annotations, cx);
        self.sync_snapshot(cx);
        cx.notify();
    }
}

impl EditorWindow {
    /// The canvas at 1x, wallpaper frame and attached layers included -- the
    /// `canvasWidth`/`canvasHeight` that `useContentDimensions` reports.
    pub(super) fn content_size(&self) -> (f32, f32) {
        let wallpaper = self.wallpaper.for_scale(self.native_scale);
        let (image_width, image_height) = crate::editor::wallpaper::balanced_size(
            f64::from(self.image_width),
            f64::from(self.image_height),
            self.balance_crop,
            !self.layers.is_empty()
                && !wallpaper.supports_edge_preview(true)
                && crate::render::window_frame::theme(&wallpaper.window_frame.style).is_none(),
        );
        let title_bar = if self.layers.is_empty() {
            0.0
        } else {
            crate::render::window_frame::title_bar_height(
                &wallpaper.window_frame.style,
                self.native_scale,
            )
        };
        let group = crate::editor::layers::compute_with_title_bar(
            image_width,
            image_height,
            &self.layers,
            wallpaper.spacing.max(0.0),
            wallpaper.layer_inset(!self.layers.is_empty()),
            title_bar,
        );
        if wallpaper.is_active_with_layers(!self.layers.is_empty()) {
            let ((width, height), _) = crate::editor::wallpaper::layout(
                &wallpaper,
                group.width,
                group.height,
                self.native_scale,
                !self.layers.is_empty(),
            );
            (width as f32, height as f32)
        } else {
            (group.width as f32, group.height as f32)
        }
    }

    pub(super) fn fit_to_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sheet_open = self.tool == Tool::Wallpaper;
        let viewport = window.viewport_size();
        let content = self.content_size();
        if self.fit_for == Some((viewport, sheet_open, content)) {
            return;
        }
        self.fit_for = Some((viewport, sheet_open, content));

        let (width, height) = content;
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        self.set_zoom(
            crate::editor::zoom_fit::optimal_zoom(viewport, width, height, sheet_open),
            cx,
        );
    }

    /// Rebuilds the zoom control's `backdrop-blur-md` from the previous frame's
    /// measurements, and asks for one more frame when it changed so the new crop
    /// is actually shown.
    pub(super) fn refresh_zoom_backdrop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::editor::zoom_backdrop;

        let key = (|| {
            let bar = (*self.zoom_bar_bounds.borrow())?;
            let content = (*self.bounds.borrow())?;
            let base = self.base_image.as_ref()?;
            zoom_backdrop::sample_rect(
                bar,
                content,
                self.zoom,
                base.width() as f32,
                base.height() as f32,
            )
        })();

        let Some(key) = key else {
            self.zoom_backdrop_requested = None;
            if let Some(previous) = self.zoom_backdrop.take() {
                let _ = window.drop_image(previous.image());
                cx.notify();
            }
            return;
        };
        if self.zoom_backdrop.as_ref().is_some_and(|b| b.key() == key)
            || self.zoom_backdrop_requested == Some(key)
        {
            return;
        }
        let Some(base) = self.base_image.clone() else {
            return;
        };
        let base_ptr = Arc::as_ptr(&base);
        self.zoom_backdrop_requested = Some(key);
        cx.spawn(async move |entity, cx| {
            let built = cx
                .background_executor()
                .spawn(async move { zoom_backdrop::build(key, &base) })
                .await;
            let _ = entity.update(cx, |this, cx| {
                if this.zoom_backdrop_requested != Some(key) {
                    return;
                }
                if this
                    .base_image
                    .as_ref()
                    .is_none_or(|current| Arc::as_ptr(current) != base_ptr)
                {
                    this.zoom_backdrop_requested = None;
                    return;
                }
                this.zoom_backdrop_requested = None;
                let Some(next) = built else {
                    return;
                };
                if this
                    .zoom_backdrop
                    .as_ref()
                    .is_some_and(|current| current.key() == next.key())
                {
                    return;
                }
                if let Some(previous) = this.zoom_backdrop.replace(next) {
                    cx.drop_image(previous.image(), None);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl EditorWindow {
    pub(super) fn open_preset_draft(&mut self, cx: &mut Context<Self>) {
        let field = cx.new(|cx| InputState::new(cx));
        let subscription = cx.observe(&field, |_, _, cx| cx.notify());
        self.preset_draft = Some(PresetDraft {
            field,
            _subscription: subscription,
        });
    }

    pub(super) fn ensure_background_previews(&mut self, cx: &mut Context<Self>) {
        let size =
            chrome::wallpaper_tile_size(chrome::WALLPAPER_SHEET_WIDTH, chrome::WALLPAPER_SHEET_PAD);
        if crate::system::capabilities::is_supported(
            crate::system::capabilities::Feature::DesktopWallpaper,
        ) && !self.background_previews.desktop_requested()
        {
            self.background_previews.request_desktop();
            let daemon = crate::state::state(cx).daemon;
            cx.spawn(async move |entity, cx| {
                let (source, image) = cx
                    .background_executor()
                    .spawn(async move {
                        let Some(source) = crate::editor::background::desktop_wallpaper(&daemon)
                        else {
                            return (None, None);
                        };
                        let image = crate::editor::background::preview_image(&source, size);
                        (image.is_some().then_some(source), image)
                    })
                    .await;
                let _ = entity.update(cx, |editor, cx| {
                    editor.background_previews.set_desktop(source, image);
                    cx.notify();
                });
            })
            .detach();
        }

        let customs = crate::state::state(cx)
            .config
            .get()
            .wallpaper
            .custom_backgrounds;
        for background in customs {
            let crate::config::schema::CustomBackgroundData::Image { data } = &background.data
            else {
                continue;
            };
            if self.background_previews.custom_requested(&background.id) {
                continue;
            }
            self.background_previews.request_custom(&background.id);
            let id = background.id.clone();
            let source = data.image_url.clone();
            cx.spawn(async move |entity, cx| {
                let image = cx
                    .background_executor()
                    .spawn(async move { crate::editor::background::preview_image(&source, size) })
                    .await;
                let _ = entity.update(cx, |editor, cx| {
                    editor.background_previews.set_custom(&id, image);
                    cx.notify();
                });
            })
            .detach();
        }
    }
}
