use gpui::{Context, ExternalPaths, Pixels, Window};
use herogpui::gpui;

use crate::editor::annotations::{Annotation, Point, ResizeHandle};
use crate::editor::effects::{extra_at, ExtraAnnotation, ExtraHandle};

use super::geometry::{apply_resize, drop_edge_for_point, resize_crop_rect};
use super::state::{
    encode_image_data_url, is_image_path, CropDrag, ExtraResizeState, ResizeState, UndoScope,
};
use super::EditorWindow;

impl EditorWindow {
    pub(super) fn annotation_id(&mut self) -> String {
        self.next_id += 1;
        format!("ann-{}", self.next_id)
    }

    pub(super) fn annotation_at(&self, point: Point) -> Option<String> {
        crate::render::annotations::screenshot_annotation_at(
            self.history.current(),
            (f64::from(point.x), f64::from(point.y)),
            self.zoom,
        )
        .map(|annotation| annotation.id().to_string())
    }

    pub(super) fn annotation_or_extra_at(&self, point: Point) -> Option<String> {
        if let Some(extra) = extra_at(
            self.extra_history.current(),
            f64::from(point.x),
            f64::from(point.y),
            self.zoom,
        ) {
            return Some(extra.id().to_string());
        }
        self.annotation_at(point)
    }

    pub fn toggle_capture_mode(&mut self, cx: &mut Context<Self>) {
        self.capture_mode = !self.capture_mode;
        cx.notify();
    }

    /// Captures a fresh area and attaches it to one of the capture's edges —
    /// the `handleCaptureAndAttach` flow. The editor hides itself first so the
    /// new pixels never contain it, and the coordinator re-shows it once the
    /// capture lands or the overlay is dismissed.
    pub fn attach_layer(
        &mut self,
        edge: crate::editor::layers::Edge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let coordinator = crate::state::coordinator(cx);
        if coordinator.read(cx).has_pending_editor_attach() {
            return;
        }
        self.capture_mode = false;
        let handle = window.window_handle();
        let editor = cx.entity().downgrade();
        coordinator.update(cx, |coordinator, _| {
            coordinator.begin_editor_attach(handle, editor, edge);
        });
        crate::system::window_visibility::hide(window);
        crate::capture::start_area_selection(
            crate::capture::intent::CaptureIntent::EditorAttach,
            cx,
        );
        cx.notify();
    }

    pub fn push_image_layer(
        &mut self,
        image_url: String,
        natural_width: f64,
        natural_height: f64,
        edge: crate::editor::layers::Edge,
        cx: &mut Context<Self>,
    ) {
        let id = format!("layer-{}-{}", self.layers.len() + 1, self.next_layer_id());
        self.layers.push(crate::editor::layers::ImageLayer {
            id,
            image_url,
            natural_width,
            natural_height,
            edge,
        });
        self.refresh_backdrop(cx);
        self.sync_snapshot(cx);
        cx.notify();
    }

    pub(super) fn next_layer_id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1);
        self.next_id
    }

    pub(super) fn update_drop_edge(
        &mut self,
        position: gpui::Point<Pixels>,
        bounds: gpui::Bounds<Pixels>,
    ) {
        let edge = drop_edge_for_point(position, bounds);
        if self.drop_edge != Some(edge) {
            self.drop_edge = Some(edge);
        }
    }

    /// Attaches the first image from an OS file drop to the hovered edge —
    /// the `handleImageDrop` flow.
    pub(super) fn handle_image_drop(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        let edge = self.drop_edge.take();
        let Some(edge) = edge else {
            cx.notify();
            return;
        };
        let Some(path) = paths.0.iter().find(|path| is_image_path(path)).cloned() else {
            cx.notify();
            return;
        };
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let bytes = std::fs::read(&path).ok()?;
                    let image = image::load_from_memory(&bytes).ok()?;
                    let data_url = encode_image_data_url(&path, &bytes);
                    Some((data_url, image.width() as f64, image.height() as f64))
                })
                .await;
            let _ = entity.update(cx, |this, cx| {
                if this.base_image.is_none() {
                    return;
                }
                match loaded {
                    Some((data_url, width, height)) => {
                        this.push_image_layer(data_url, width, height, edge, cx);
                    }
                    None => {
                        crate::windows::toast::Toast::show(
                            cx,
                            "Could not attach",
                            "That file could not be read as an image.",
                        );
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    #[cfg(feature = "parity")]
    pub fn clear_layers(&mut self, cx: &mut Context<Self>) {
        if self.layers.is_empty() {
            return;
        }
        self.layers.clear();
        self.refresh_backdrop(cx);
        self.sync_snapshot(cx);
        cx.notify();
    }

    pub(super) fn update_crop_drag(&mut self, point: Point) {
        let Some(drag) = self.crop_drag else {
            return;
        };
        let image_width = f64::from(self.image_width);
        let image_height = f64::from(self.image_height);
        match drag {
            CropDrag::Move { start, rect } => {
                let dx = f64::from(point.x) - f64::from(start.x);
                let dy = f64::from(point.y) - f64::from(start.y);
                self.crop = Some((
                    (rect.0 + dx).clamp(0.0, image_width - rect.2),
                    (rect.1 + dy).clamp(0.0, image_height - rect.3),
                    rect.2,
                    rect.3,
                ));
            }
            CropDrag::Resize {
                corner,
                start,
                rect,
            } => {
                let dx = f64::from(point.x) - f64::from(start.x);
                let dy = f64::from(point.y) - f64::from(start.y);
                self.crop = Some(resize_crop_rect(
                    rect,
                    corner,
                    dx,
                    dy,
                    image_width,
                    image_height,
                ));
            }
        }
    }

    pub(super) fn move_selected(&mut self, point: Point) {
        let Some(origin) = self.move_origin else {
            return;
        };
        if self.selected_annotations.is_empty() {
            return;
        }
        if point == origin {
            return;
        }
        let has_regular = self.history.current().iter().any(|annotation| {
            self.selected_annotations
                .iter()
                .any(|id| annotation.id() == id)
        });
        let has_extra = self
            .extra_history
            .current()
            .iter()
            .any(|extra| self.selected_annotations.iter().any(|id| extra.id() == id));
        if !has_regular && !has_extra {
            self.move_origin = Some(point);
            return;
        }
        if has_regular {
            let (start, original) = self
                .move_original
                .get_or_insert_with(|| (origin, self.history.current().to_vec()));
            let total_dx = (point.x - start.x) as f64;
            let total_dy = (point.y - start.y) as f64;
            for (dst, src) in self.history.current_mut().iter_mut().zip(original.iter()) {
                if self.selected_annotations.iter().any(|id| dst.id() == id) {
                    dst.set_translated_from(src, total_dx, total_dy);
                }
            }
        }
        if has_extra {
            let (start, original) = self
                .extra_move_original
                .get_or_insert_with(|| (origin, self.extra_history.current().to_vec()));
            let total_dx = (point.x - start.x) as f64;
            let total_dy = (point.y - start.y) as f64;
            let mut moved = original.clone();
            for item in &mut moved {
                if self.selected_annotations.iter().any(|id| item.id() == id) {
                    item.translate(total_dx, total_dy);
                }
            }
            self.extra_history.replace_present_without_history(moved);
        }
        self.move_origin = Some(point);
    }

    pub(super) fn selected_extra_handle_at(&self, point: Point) -> Option<ExtraHandle> {
        let [id] = self.selected_annotations.as_slice() else {
            return None;
        };
        let extra = self
            .extra_history
            .current()
            .iter()
            .find(|extra| extra.id() == id)?;
        extra.handle_at(
            f64::from(point.x),
            f64::from(point.y),
            6.0 / f64::from(self.zoom),
        )
    }

    pub(super) fn begin_extra_resize(&mut self, handle: ExtraHandle, point: Point) {
        let [id] = self.selected_annotations.as_slice() else {
            return;
        };
        if !self
            .extra_history
            .current()
            .iter()
            .any(|item| item.id() == id)
        {
            return;
        }
        self.extra_resize_state = Some(ExtraResizeState {
            id: id.clone(),
            handle,
            start: point,
            last: point,
            original: None,
        });
    }

    pub(super) fn resize_extra_selected(&mut self, point: Point) {
        let Some(mut state) = self.extra_resize_state.take() else {
            return;
        };
        if point != state.last {
            let mut items = self.extra_history.current().to_vec();
            let orig_snapshot = state.original.is_none().then(|| items.clone());
            if let Some(target) = items.iter_mut().find(|item| item.id() == state.id) {
                let mut candidate = target.clone();
                candidate.apply_resize(state.handle, f64::from(point.x), f64::from(point.y));
                if &candidate != target {
                    if let Some(snapshot) = orig_snapshot {
                        state.original = Some(snapshot);
                    }
                    *target = candidate;
                    self.extra_history.replace_present_without_history(items);
                }
            }
            state.last = point;
        }
        self.extra_resize_state = Some(state);
    }

    pub(super) fn selected_handle_at(&self, point: Point) -> Option<ResizeHandle> {
        let [id] = self.selected_annotations.as_slice() else {
            return None;
        };
        let annotation = self
            .history
            .current()
            .iter()
            .find(|annotation| annotation.id() == id)?;
        annotation.handle_at(point, 6.0 / f64::from(self.zoom))
    }

    pub(super) fn begin_resize(&mut self, handle: ResizeHandle, point: Point) {
        let [id] = self.selected_annotations.as_slice() else {
            return;
        };
        let id = id.clone();
        let Some(annotation) = self
            .history
            .current()
            .iter()
            .find(|annotation| annotation.id() == id)
            .cloned()
        else {
            return;
        };
        let mut state = ResizeState {
            handle,
            start: point,
            last: point,
            original: None,
            anchor: None,
            initial_drag: None,
            initial_font_size: None,
            initial_size: None,
            center: None,
            initial_rotation: None,
            start_angle: None,
        };
        match &annotation {
            Annotation::Rectangle {
                x,
                y,
                width,
                height,
                ..
            }
            | Annotation::Redact {
                x,
                y,
                width,
                height,
                ..
            } => {
                let (visual_left, visual_top, visual_right, visual_bottom) = (
                    width.min(0.0) + x,
                    height.min(0.0) + y,
                    width.max(0.0) + x,
                    height.max(0.0) + y,
                );
                let (anchor, drag) = match handle {
                    ResizeHandle::TopLeft => {
                        ((visual_right, visual_bottom), (visual_left, visual_top))
                    }
                    ResizeHandle::TopRight => {
                        ((visual_left, visual_bottom), (visual_right, visual_top))
                    }
                    ResizeHandle::BottomLeft => {
                        ((visual_right, visual_top), (visual_left, visual_bottom))
                    }
                    ResizeHandle::BottomRight => {
                        ((visual_left, visual_top), (visual_right, visual_bottom))
                    }
                    _ => return,
                };
                state.anchor = Some(anchor);
                state.initial_drag = Some(drag);
            }
            Annotation::Text { .. } => {
                let Some(text_box) = annotation.text_box() else {
                    return;
                };
                state.initial_font_size = match &annotation {
                    Annotation::Text { font_size, .. } => Some(*font_size),
                    _ => None,
                };
                state.initial_size = Some((text_box.width, text_box.height));
                state.center = Some((text_box.center_x, text_box.center_y));
                state.initial_rotation = Some(text_box.rotation);
                if handle == ResizeHandle::Rotate {
                    state.start_angle = Some(
                        (f64::from(point.y) - text_box.center_y)
                            .atan2(f64::from(point.x) - text_box.center_x),
                    );
                } else if handle != ResizeHandle::BottomRight {
                    return;
                }
            }
            Annotation::Circle { .. } => match handle {
                ResizeHandle::TopLeft
                | ResizeHandle::TopRight
                | ResizeHandle::BottomLeft
                | ResizeHandle::BottomRight => {}
                _ => return,
            },
            Annotation::Line { .. } => match handle {
                ResizeHandle::Start | ResizeHandle::End => {}
                _ => return,
            },
            Annotation::Arrow { .. } => match handle {
                ResizeHandle::Start | ResizeHandle::End | ResizeHandle::Bend => {}
                _ => return,
            },
            Annotation::Pen { .. } | Annotation::Highlight { .. } | Annotation::Number { .. } => {
                return;
            }
        }
        self.resize_state = Some(state);
    }

    pub(super) fn resize_selected(&mut self, point: Point) {
        let Some(mut state) = self.resize_state.take() else {
            return;
        };
        let dx = f64::from(point.x) - f64::from(state.last.x);
        let dy = f64::from(point.y) - f64::from(state.last.y);
        let total_dx = f64::from(point.x) - f64::from(state.start.x);
        let total_dy = f64::from(point.y) - f64::from(state.start.y);
        if dx == 0.0 && dy == 0.0 {
            self.resize_state = Some(state);
            return;
        }
        if let [id] = self.selected_annotations.as_slice() {
            if let Some(index) = self
                .history
                .current()
                .iter()
                .position(|annotation| annotation.id() == id)
            {
                if state.original.is_none() {
                    let mut candidate = self.history.current()[index].clone();
                    apply_resize(&mut candidate, &state, dx, dy, total_dx, total_dy, point);
                    if candidate != self.history.current()[index] {
                        state.original = Some(self.history.current().to_vec());
                        self.history.current_mut()[index] = candidate;
                    }
                } else {
                    apply_resize(
                        &mut self.history.current_mut()[index],
                        &state,
                        dx,
                        dy,
                        total_dx,
                        total_dy,
                        point,
                    );
                }
            }
        }
        state.last = point;
        self.resize_state = Some(state);
    }

    pub fn delete_selected_annotation(&mut self, cx: &mut Context<Self>) {
        self.finish_active_transform(cx);
        if self.selected_annotations.is_empty() {
            return;
        }
        let selected = std::mem::take(&mut self.selected_annotations);
        let mut annotations: Vec<Annotation> = self
            .history
            .current()
            .iter()
            .filter(|annotation| !selected.iter().any(|id| annotation.id() == id))
            .cloned()
            .collect();
        self.renumber_annotations(&mut annotations);
        let reg_changed = annotations != self.history.current();

        let extras: Vec<ExtraAnnotation> = self
            .extra_history
            .current()
            .iter()
            .filter(|extra| !selected.iter().any(|id| extra.id() == id))
            .cloned()
            .collect();
        let extra_changed = extras != self.extra_history.current();

        match (reg_changed, extra_changed) {
            (true, true) => {
                self.history.push(annotations);
                self.extra_history.push(extras);
                self.record_undo_scope(UndoScope::Both);
            }
            (true, false) => self.push_annotations(annotations, cx),
            (false, true) => self.push_extras(extras, cx),
            (false, false) => {}
        }
        self.refresh_raster_patches();
        self.sync_snapshot(cx);
        cx.notify();
    }

    pub fn copy_selected_annotation(&mut self, cx: &mut Context<Self>) -> bool {
        self.finish_active_transform(cx);
        if self.selected_annotations.is_empty() {
            return false;
        }
        let copied: Vec<Annotation> = self
            .history
            .current()
            .iter()
            .filter(|annotation| {
                self.selected_annotations
                    .iter()
                    .any(|id| annotation.id() == id)
            })
            .cloned()
            .collect();
        let copied_extras: Vec<ExtraAnnotation> = self
            .extra_history
            .current()
            .iter()
            .filter(|extra| self.selected_annotations.iter().any(|id| extra.id() == id))
            .cloned()
            .collect();
        if copied.is_empty() && copied_extras.is_empty() {
            return false;
        }
        self.annotation_clipboard = copied;
        self.extra_clipboard = copied_extras;
        true
    }

    pub fn cut_selected_annotation(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.copy_selected_annotation(cx) {
            return false;
        }
        self.delete_selected_annotation(cx);
        true
    }

    pub fn select_all_annotations(&mut self, cx: &mut Context<Self>) {
        self.finish_active_transform(cx);
        if self.text_editor.is_some() || self.callout_text_editor.is_some() {
            return;
        }
        self.selected_annotations = self
            .history
            .current()
            .iter()
            .map(|annotation| annotation.id().to_string())
            .chain(
                self.extra_history
                    .current()
                    .iter()
                    .map(|extra| extra.id().to_string()),
            )
            .collect();
        self.sync_snapshot(cx);
        cx.notify();
    }

    pub fn paste_annotations(&mut self, cx: &mut Context<Self>) {
        self.finish_active_transform(cx);
        if self.annotation_clipboard.is_empty() && self.extra_clipboard.is_empty() {
            return;
        }
        const PASTE_OFFSET: f64 = 12.0;
        let mut annotations = self.history.current().to_vec();
        let mut extras = self.extra_history.current().to_vec();
        let mut pasted_ids = Vec::new();
        let had_reg = !self.annotation_clipboard.is_empty();
        let had_extra = !self.extra_clipboard.is_empty();
        for source in self.annotation_clipboard.clone() {
            let mut copy = source;
            let id = self.annotation_id();
            match &mut copy {
                Annotation::Pen { id: value, .. }
                | Annotation::Highlight { id: value, .. }
                | Annotation::Rectangle { id: value, .. }
                | Annotation::Circle { id: value, .. }
                | Annotation::Line { id: value, .. }
                | Annotation::Arrow { id: value, .. }
                | Annotation::Text { id: value, .. }
                | Annotation::Number { id: value, .. }
                | Annotation::Redact { id: value, .. } => *value = id.clone(),
            }
            copy.translate(PASTE_OFFSET, PASTE_OFFSET);
            pasted_ids.push(id);
            annotations.push(copy);
        }
        for source in self.extra_clipboard.clone() {
            let mut copy = source;
            let id = self.annotation_id();
            copy.set_id(id.clone());
            copy.translate(PASTE_OFFSET, PASTE_OFFSET);
            pasted_ids.push(id);
            extras.push(copy);
        }
        match (had_reg, had_extra) {
            (true, true) => {
                self.history.push(annotations);
                self.extra_history.push(extras);
                self.record_undo_scope(UndoScope::Both);
            }
            (true, false) => self.push_annotations(annotations, cx),
            (false, true) => self.push_extras(extras, cx),
            (false, false) => {}
        }
        self.selected_annotations = pasted_ids;
        self.refresh_raster_patches();
        self.sync_snapshot(cx);
        cx.notify();
    }
}
