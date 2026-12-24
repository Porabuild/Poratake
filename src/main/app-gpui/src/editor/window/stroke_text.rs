use std::rc::Rc;
use std::sync::Arc;

use gpui::{div, prelude::*, px, Context, Styled, Window};
use herogpui::gpui;

use crate::editor::annotations::{self, Annotation, Point};
use crate::editor::effects::{extra_at, ExtraAnnotation, ExtraTool, DEFAULT_CALLOUT_RADIUS};
use crate::editor::text_input::{InlineTextInput, InlineTextState};
use crate::theme::vars::active_theme;
use crate::ui::colors::Tool;

use super::geometry::{
    build_segment, build_shape, crop_handle_at, normalize_crop_rect, point_in_crop_rect,
};
use super::state::{CropDrag, PreCropState, UndoScope};
use super::EditorWindow;

impl EditorWindow {
    pub(super) fn has_active_pointer_drag(&self) -> bool {
        self.move_origin.is_some()
            || self.drag_start.is_some()
            || self.resize_state.is_some()
            || self.extra_resize_state.is_some()
            || self.marquee.is_some()
            || self.crop_drag.is_some()
    }

    pub(super) fn start_stroke(
        &mut self,
        point: Point,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_active_transform(cx);
        let tool = self.tool;
        if tool != Tool::Crop {
            if let Some(handle) = self.selected_handle_at(point) {
                self.begin_resize(handle, point);
                self.sync_snapshot(cx);
                cx.notify();
                return;
            }
            if let Some(handle) = self.selected_extra_handle_at(point) {
                self.begin_extra_resize(handle, point);
                self.sync_snapshot(cx);
                cx.notify();
                return;
            }
        }
        if let Some(extra_tool) = self.extra_tool {
            self.drag_start = Some(point);
            let id = self.annotation_id();
            let px = f64::from(point.x);
            let py = f64::from(point.y);
            self.draft_extra = Some(match extra_tool {
                ExtraTool::Spotlight => ExtraAnnotation::Spotlight {
                    id,
                    x: px,
                    y: py,
                    width: 0.0,
                    height: 0.0,
                    radius: self.spotlight_radius,
                    dim_opacity: self.spotlight_opacity,
                },
                ExtraTool::Callout => ExtraAnnotation::Callout {
                    id,
                    x: px,
                    y: py,
                    width: 0.0,
                    height: 0.0,
                    tip_x: (px - 16.0).max(4.0),
                    tip_y: py + 24.0,
                    text: String::new(),
                    fill: self.color_hex.clone(),
                    stroke: "#ffffff".to_string(),
                    text_color: String::new(),
                    font_size: self.text_font_size,
                    stroke_width: self.stroke_width.clamp(1.0, 6.0),
                    radius: DEFAULT_CALLOUT_RADIUS,
                },
                ExtraTool::Magnifier => ExtraAnnotation::Magnifier {
                    id,
                    x: px,
                    y: py,
                    width: 0.0,
                    height: 0.0,
                    zoom_factor: self.magnifier_zoom,
                    stroke: self.color_hex.clone(),
                    stroke_width: self.stroke_width.clamp(2.0, 8.0),
                    shape: self.magnifier_shape,
                },
            });
            self.sync_snapshot(cx);
            return;
        }
        let (color, stroke_width) = if tool == Tool::Highlight {
            (self.highlight_color.clone(), self.stroke_width * 2.5)
        } else {
            (self.color_hex.clone(), self.stroke_width)
        };
        match tool {
            Tool::Pen => {
                self.drag_start = Some(point);
                self.draft = Some(Annotation::Pen {
                    id: self.annotation_id(),
                    points: vec![point.x as f64, point.y as f64],
                    stroke: color,
                    stroke_width,
                });
            }
            Tool::Highlight => {
                self.drag_start = Some(point);
                self.draft = Some(Annotation::Highlight {
                    id: self.annotation_id(),
                    points: vec![point.x as f64, point.y as f64],
                    fill: color,
                    opacity: self.highlight_opacity,
                    stroke_width,
                });
            }
            Tool::Number => {
                let value = self.next_number_value();
                self.drag_start = None;
                let annotation = Annotation::Number {
                    id: self.annotation_id(),
                    x: point.x as f64,
                    y: point.y as f64,
                    value,
                    display_value: crate::editor::options::number_display_value(
                        value,
                        &self.number_style,
                    ),
                    fill: color,
                    size: self.number_size.clone(),
                };
                let mut annotations = self.history.current().to_vec();
                annotations.push(annotation);
                self.push_annotations(annotations, cx);
            }
            Tool::Text => {
                self.drag_start = None;
                if let Some(id) = self.text_annotation_at(point) {
                    self.begin_text_reedit(&id, window, cx);
                    return;
                }
                self.begin_text(point, color, cx);
                self.focus_text_editor(window, cx);
            }
            Tool::Crop => {
                if let Some(rect) = self.crop {
                    let normalized = normalize_crop_rect(rect);
                    let tolerance = 8.0 / f64::from(self.zoom);
                    if let Some(corner) = crop_handle_at(normalized, point, tolerance) {
                        self.crop = Some(normalized);
                        self.crop_drag = Some(CropDrag::Resize {
                            corner,
                            start: point,
                            rect: normalized,
                        });
                    } else if point_in_crop_rect(normalized, point) {
                        self.crop = Some(normalized);
                        self.crop_drag = Some(CropDrag::Move {
                            start: point,
                            rect: normalized,
                        });
                    } else {
                        self.drag_start = Some(point);
                        self.crop = Some((
                            point.x.clamp(0.0, self.image_width) as f64,
                            point.y.clamp(0.0, self.image_height) as f64,
                            0.0,
                            0.0,
                        ));
                    }
                } else {
                    self.drag_start = Some(point);
                    self.crop = Some((
                        point.x.clamp(0.0, self.image_width) as f64,
                        point.y.clamp(0.0, self.image_height) as f64,
                        0.0,
                        0.0,
                    ));
                }
            }
            Tool::Redact => {
                self.drag_start = Some(point);
                self.draft = Some(Annotation::Redact {
                    id: self.annotation_id(),
                    x: point.x as f64,
                    y: point.y as f64,
                    width: 0.0,
                    height: 0.0,
                    style: self.redact_style.clone(),
                    intensity: self.redact_intensity,
                });
            }
            Tool::Rectangle | Tool::Circle => {
                self.drag_start = Some(point);
                let fill = (self.shape_fill_mode == "filled").then(|| color.clone());
                self.draft = Some(build_shape(
                    tool,
                    self.annotation_id(),
                    point,
                    point,
                    &color,
                    stroke_width,
                    fill,
                ));
            }
            Tool::Line | Tool::Arrow => {
                self.drag_start = Some(point);
                let arrow_style = (tool == Tool::Arrow).then(|| self.arrow_style.clone());
                self.draft = Some(build_segment(
                    tool,
                    self.annotation_id(),
                    point,
                    point,
                    &color,
                    stroke_width,
                    arrow_style,
                ));
            }
            Tool::Select => {
                if shift {
                    if let Some(id) = self.annotation_or_extra_at(point) {
                        if let Some(index) = self
                            .selected_annotations
                            .iter()
                            .position(|selected| selected == &id)
                        {
                            self.selected_annotations.remove(index);
                        } else {
                            self.selected_annotations.push(id);
                        }
                    }
                } else if let Some(id) = self.annotation_or_extra_at(point) {
                    if !self.selected_annotations.contains(&id) {
                        self.selected_annotations = vec![id];
                    }
                    self.move_origin = Some(point);
                    self.move_original = None;
                    self.extra_move_original = None;
                } else {
                    self.marquee = Some((point, point));
                }
            }
            _ => {}
        }
        self.sync_snapshot(cx);
    }

    pub(super) fn extend_stroke(&mut self, point: Point) {
        let Some(start) = self.drag_start else {
            return;
        };
        if let Some(draft_extra) = self.draft_extra.as_mut() {
            let sx = f64::from(start.x);
            let sy = f64::from(start.y);
            let w = f64::from(point.x) - sx;
            let h = f64::from(point.y) - sy;
            let (rx, ry, rw, rh) = annotations::normalize_rect(sx, sy, w, h);
            match draft_extra {
                ExtraAnnotation::Spotlight {
                    x,
                    y,
                    width,
                    height,
                    ..
                }
                | ExtraAnnotation::Magnifier {
                    x,
                    y,
                    width,
                    height,
                    ..
                } => {
                    *x = rx;
                    *y = ry;
                    *width = rw;
                    *height = rh;
                }
                ExtraAnnotation::Callout {
                    x,
                    y,
                    width,
                    height,
                    tip_x,
                    tip_y,
                    ..
                } => {
                    *x = rx;
                    *y = ry;
                    *width = rw;
                    *height = rh;
                    *tip_x = (rx - 18.0).max(6.0);
                    *tip_y = ry + rh + 24.0;
                }
            }
            self.sync_interactive_snapshot();
            return;
        }
        let tool = self.tool;
        let color = self.color_hex.clone();
        let stroke_width = self.stroke_width;
        let shape_fill = (self.shape_fill_mode == "filled").then(|| color.clone());
        let arrow_style = self.arrow_style.clone();
        if tool == Tool::Crop {
            if let Some((x, y, width, height)) = &mut self.crop {
                let clamped_x = point.x.clamp(0.0, self.image_width) as f64;
                let clamped_y = point.y.clamp(0.0, self.image_height) as f64;
                *width = clamped_x - *x;
                *height = clamped_y - *y;
            }
            self.sync_interactive_snapshot();
            return;
        }

        match (&mut self.draft, tool) {
            (Some(draft @ (Annotation::Pen { .. } | Annotation::Highlight { .. })), _) => {
                draft.push_point(point);
            }
            (
                Some(Annotation::Redact {
                    x,
                    y,
                    width,
                    height,
                    ..
                }),
                Tool::Redact,
            ) => {
                // The renderer keeps the signed extent it was dragged with and
                // normalizes on render, so a backwards drag round-trips.
                *x = start.x as f64;
                *y = start.y as f64;
                *width = (point.x - start.x) as f64;
                *height = (point.y - start.y) as f64;
            }
            (Some(draft @ Annotation::Rectangle { .. }), Tool::Rectangle)
            | (Some(draft @ Annotation::Circle { .. }), Tool::Circle) => {
                *draft = build_shape(
                    tool,
                    draft.id().to_string(),
                    start,
                    point,
                    &color,
                    stroke_width,
                    shape_fill.clone(),
                );
            }
            (Some(draft @ Annotation::Line { .. }), Tool::Line)
            | (Some(draft @ Annotation::Arrow { .. }), Tool::Arrow) => {
                *draft = build_segment(
                    tool,
                    draft.id().to_string(),
                    start,
                    point,
                    &color,
                    stroke_width,
                    (tool == Tool::Arrow).then(|| arrow_style.clone()),
                );
            }
            _ => {}
        }
        self.sync_interactive_snapshot();
    }

    pub(super) fn queue_pointer_update(
        &mut self,
        point: Point,
        shift: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            self.draft,
            Some(Annotation::Pen { .. } | Annotation::Highlight { .. })
        ) {
            self.pending_stroke_points.push(point);
            self.pending_stroke_shift = shift;
        } else {
            self.pending_pointer_update = Some(point);
        }
        if self.pointer_update_scheduled {
            return;
        }
        self.pointer_update_scheduled = true;
        let editor = cx.entity().downgrade();
        window.on_next_frame(move |_window, cx| {
            let _ = editor.update(cx, |editor, cx| {
                editor.apply_pending_pointer_update(cx);
                cx.notify();
            });
        });
    }

    pub(super) fn apply_pending_pointer_update(&mut self, _cx: &mut Context<Self>) {
        self.pointer_update_scheduled = false;
        if let Some(point) = self.pending_pointer_update.take() {
            if self.resize_state.is_some() {
                self.resize_selected(point);
                self.sync_interactive_snapshot();
                return;
            }
            if self.extra_resize_state.is_some() {
                self.resize_extra_selected(point);
                self.sync_interactive_snapshot();
                return;
            }
            if self.move_origin.is_some() {
                self.move_selected(point);
                self.sync_interactive_snapshot();
                return;
            }
            if self.marquee.is_some() {
                if let Some((_, current)) = self.marquee.as_mut() {
                    *current = point;
                }
                self.sync_interactive_snapshot();
                return;
            }
            if self.crop_drag.is_some() {
                self.update_crop_drag(point);
                self.sync_interactive_snapshot();
                return;
            }
            if self.drag_start.is_some() {
                self.extend_stroke(point);
            }
        }
        if self.drag_start.is_none() || self.pending_stroke_points.is_empty() {
            self.pending_stroke_points.clear();
            return;
        }
        let points = std::mem::take(&mut self.pending_stroke_points);
        let shift = std::mem::replace(&mut self.pending_stroke_shift, false);
        let Some(draft @ (Annotation::Pen { .. } | Annotation::Highlight { .. })) = &mut self.draft
        else {
            return;
        };
        let mut changed = false;
        if shift {
            if let Some(last) = points.last() {
                draft.constrain_to_axis(*last);
                changed = true;
            }
        } else {
            for point in points {
                changed |= draft.push_point(point);
            }
        }
        if changed {
            self.sync_interactive_snapshot();
        }
    }

    pub fn apply_crop(&mut self, cx: &mut Context<Self>) {
        self.commit_active_text(cx);
        self.finish_active_transform(cx);
        let Some((x, y, width, height)) = self.crop.take() else {
            return;
        };
        let (left, top) = (
            if width < 0.0 { x + width } else { x },
            if height < 0.0 { y + height } else { y },
        );
        let (crop_width, crop_height) = (width.abs(), height.abs());
        if crop_width < 1.0 || crop_height < 1.0 {
            self.sync_snapshot(cx);
            cx.notify();
            return;
        }

        let pre_crop = self.base_image.clone().map(|base_image| PreCropState {
            base_image,
            width: self.image_width,
            height: self.image_height,
            annotations: self.history.current().to_vec(),
            extra_annotations: self.extra_history.current().to_vec(),
        });

        if let Some(base) = &self.base_image {
            let cropped = base.crop(
                left.max(0.0) as u32,
                top.max(0.0) as u32,
                crop_width as u32,
                crop_height as u32,
            );
            self.image_width = cropped.width() as f32;
            self.image_height = cropped.height() as f32;

            self.replace_image(cropped.render_image());
            self.base_image = Some(Arc::new(cropped));
            self.zoom_backdrop_requested = None;
            self.inset_color = None;
            self.balance_crop = None;
            self.refresh_balance_crop();
        }

        let mut annotations = self.history.current().to_vec();
        for annotation in &mut annotations {
            annotation.translate(-left, -top);
        }
        annotations.retain(|annotation| {
            let (min_x, min_y, max_x, max_y) = annotation.bounds();
            max_x >= 0.0 && max_y >= 0.0 && min_x <= crop_width && min_y <= crop_height
        });
        let mut extras = self.extra_history.current().to_vec();
        extras.retain_mut(|item| item.apply_crop(left, top, crop_width, crop_height));
        self.history.push(annotations);
        self.extra_history.push(extras);
        self.record_undo_scope(UndoScope::Both);
        self.pre_crop = pre_crop;

        self.refresh_raster_patches();
        self.sync_snapshot(cx);
        cx.notify();
    }

    pub fn cancel_crop(&mut self, cx: &mut Context<Self>) {
        self.crop = None;
        self.crop_drag = None;
        self.drag_start = None;
        self.sync_snapshot(cx);
        cx.notify();
    }

    pub(super) fn begin_text(&mut self, point: Point, color: String, cx: &mut Context<Self>) {
        self.commit_text(cx);
        self.selected_annotations.clear();
        let id = self.annotation_id();
        self.draft = Some(Annotation::Text {
            id: id.clone(),
            x: point.x as f64,
            y: point.y as f64,
            text: String::new(),
            font_size: self.text_font_size,
            fill: color,
            font_family: Some(self.text_font_family.clone()),
            background_color: self
                .text_background
                .then(|| annotations::TEXT_BG_COLOR.to_string()),
            background_opacity: None,
            background_padding: self.text_background.then_some(annotations::Offset {
                x: annotations::TEXT_BG_PADDING_X,
                y: annotations::TEXT_BG_PADDING_Y,
            }),
            background_radius: self.text_background.then_some(annotations::TEXT_BG_RADIUS),
            rotation: None,
        });

        let field = cx.new(|cx| InlineTextState::new(cx));
        self.text_editor = Some((id, field));
        self.sync_snapshot(cx);
        cx.notify();
    }

    pub(super) fn text_annotation_at(&self, point: Point) -> Option<String> {
        let id = self.annotation_at(point)?;
        matches!(
            self.history
                .current()
                .iter()
                .find(|annotation| annotation.id() == id),
            Some(Annotation::Text { .. })
        )
        .then_some(id)
    }

    pub fn cancel_text(&mut self, cx: &mut Context<Self>) {
        if self.text_editor.take().is_none() {
            return;
        }
        self.draft = None;
        self.sync_snapshot(cx);
        cx.notify();
    }

    /// Commits the in-progress text annotation, dropping it when empty.
    /// A draft that matches a committed annotation is a re-edit: the text is
    /// replaced, or the annotation deleted when emptied.
    pub fn commit_text(&mut self, cx: &mut Context<Self>) {
        self.finish_active_transform(cx);
        let Some((_, _)) = self.text_editor.take() else {
            return;
        };
        let Some(draft) = self.draft.take() else {
            self.sync_snapshot(cx);
            cx.notify();
            return;
        };
        if let Annotation::Text { id, text, .. } = &draft {
            let mut annotations = self.history.current().to_vec();
            if annotations.iter().any(|annotation| annotation.id() == id) {
                if text.trim().is_empty() {
                    annotations.retain(|annotation| annotation.id() != id);
                    self.selected_annotations.retain(|selected| selected != id);
                } else if let Some(existing) = annotations
                    .iter_mut()
                    .find(|annotation| annotation.id() == id)
                {
                    *existing = draft;
                }
                if annotations != self.history.current() {
                    self.push_annotations(annotations, cx);
                    self.refresh_raster_patches();
                }
            } else if !text.trim().is_empty() {
                annotations.push(draft);
                self.push_annotations(annotations, cx);
            }
        }
        self.sync_snapshot(cx);
        cx.notify();
    }

    pub(super) fn begin_text_reedit(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_text(cx);
        let Some(existing) = self
            .history
            .current()
            .iter()
            .find(|annotation| annotation.id() == id)
            .cloned()
        else {
            return;
        };
        let Annotation::Text { text, .. } = &existing else {
            return;
        };
        let text = text.clone();
        self.draft = Some(existing);
        let field = cx.new(|cx| InlineTextState::with_value(cx, text));
        self.text_editor = Some((id.to_string(), field));
        self.sync_snapshot(cx);
        cx.notify();
        self.focus_text_editor(window, cx);
    }

    pub(super) fn callout_at(&self, point: Point) -> Option<String> {
        extra_at(
            self.extra_history.current(),
            f64::from(point.x),
            f64::from(point.y),
            self.zoom,
        )
        .filter(|extra| matches!(extra, ExtraAnnotation::Callout { .. }))
        .map(|extra| extra.id().to_string())
    }

    pub(super) fn begin_callout_reedit(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_active_text(cx);
        let Some(ExtraAnnotation::Callout { text, .. }) = self
            .extra_history
            .current()
            .iter()
            .find(|extra| extra.id() == id)
        else {
            return;
        };
        let text = text.clone();
        self.draft_extra = self
            .extra_history
            .current()
            .iter()
            .find(|extra| extra.id() == id)
            .cloned();
        let field = cx.new(|cx| InlineTextState::with_value(cx, text));
        self.callout_text_editor = Some((id.to_string(), field));
        self.sync_snapshot(cx);
        cx.notify();
        self.focus_callout_editor(window, cx);
    }

    pub(super) fn focus_callout_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, field)) = &self.callout_text_editor else {
            return;
        };
        let focus = field.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.prevent_default();
    }

    pub fn commit_callout_text(&mut self, cx: &mut Context<Self>) {
        let Some((id, field)) = self.callout_text_editor.take() else {
            return;
        };
        let text = field.read(cx).value().to_string();
        let draft = self.draft_extra.take();
        let mut extras = self.extra_history.current().to_vec();
        if let Some(existing) = extras.iter_mut().find(|extra| extra.id() == id) {
            let mut next = draft.unwrap_or_else(|| existing.clone());
            if let ExtraAnnotation::Callout { text: body, .. } = &mut next {
                *body = text;
            }
            if existing != &next {
                *existing = next;
                self.push_extras(extras, cx);
            }
        }
        self.sync_snapshot(cx);
        cx.notify();
    }

    pub fn commit_active_text(&mut self, cx: &mut Context<Self>) {
        self.commit_text(cx);
        self.commit_callout_text(cx);
    }

    pub fn cancel_callout_text(&mut self, cx: &mut Context<Self>) {
        if self.callout_text_editor.take().is_some() {
            self.draft_extra = None;
            self.sync_snapshot(cx);
            cx.notify();
        }
    }

    pub(super) fn active_text_overlay(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        self.callout_editor_overlay(cx)
            .or_else(|| self.text_editor_overlay(cx))
    }

    pub(super) fn callout_editor_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (editing_id, field) = self.callout_text_editor.as_ref()?;
        let item = self.draft_extra.as_ref().or_else(|| {
            self.extra_history
                .current()
                .iter()
                .find(|extra| extra.id() == editing_id)
        })?;
        let ExtraAnnotation::Callout {
            x,
            y,
            width,
            height,
            fill,
            text_color,
            font_size,
            radius,
            ..
        } = item
        else {
            return None;
        };
        let (rx, ry, rw, rh) = annotations::normalize_rect(*x, *y, *width, *height);
        let owner = cx.entity().downgrade();
        let commit_owner = owner.clone();
        let cancel_owner = owner.clone();
        let resolved_color = if text_color.trim().is_empty() {
            crate::render::color::contrast_color(fill)
        } else {
            crate::render::color::parse_or(text_color, crate::render::color::contrast_color(fill))
        };
        let rgba = resolved_color.to_color_u8();
        let text_hsla = gpui::rgba(
            (u32::from(rgba.red()) << 24)
                | (u32::from(rgba.green()) << 16)
                | (u32::from(rgba.blue()) << 8)
                | u32::from(rgba.alpha()),
        )
        .into();
        let bg_hsla = crate::theme::color::Srgba::parse(fill).to_hsla();
        let theme = active_theme(cx);
        let pad_x_img = (rw * 0.1).clamp(6.0, 14.0).min((rw * 0.25).max(2.0));
        let text_top_img = ((rh - *font_size) / 2.0).max(2.0);
        let pad_y_img = text_top_img.min(8.0);
        let radius_px = (*radius as f32 * self.zoom).max(2.0);
        let focus_handle = field.read(cx).focus_handle(cx);
        Some(
            div()
                .absolute()
                .left(px(rx as f32 * self.zoom))
                .top(px(ry as f32 * self.zoom))
                .w(px((rw as f32 * self.zoom).max(16.0)))
                .h(px((rh as f32 * self.zoom).max(16.0)))
                .rounded(px(radius_px))
                .bg(bg_hsla)
                .border(px(1.5))
                .border_color(theme.primary.opacity(0.85))
                .overflow_hidden()
                .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    window.prevent_default();
                    window.focus(&focus_handle, cx);
                })
                .child(InlineTextInput {
                    state: field.clone(),
                    x: pad_x_img,
                    y: text_top_img,
                    zoom: self.zoom,
                    font_size: *font_size,
                    font_family: crate::editor::text_render::ui_family("sans"),
                    text_color: text_hsla,
                    background_color: None,
                    padding_x: pad_x_img as f32 * self.zoom,
                    padding_y: pad_y_img as f32 * self.zoom,
                    radius: 0.0,
                    border_color: gpui::transparent_black(),
                    selection_color: theme.primary.opacity(0.28),
                    on_change: Rc::new(move |value, _window, app| {
                        let value = value.to_string();
                        if let Some(owner) = owner.upgrade() {
                            owner.update(app, |editor, cx| {
                                if let Some(ExtraAnnotation::Callout { text, .. }) =
                                    &mut editor.draft_extra
                                {
                                    *text = value;
                                }
                                editor.sync_snapshot(cx);
                                cx.notify();
                            });
                        }
                    }),
                    on_commit: Rc::new(move |window, app| {
                        if let Some(owner) = commit_owner.upgrade() {
                            owner.update(app, |editor, cx| {
                                editor.commit_callout_text(cx);
                                window.focus(&editor.focus_handle, cx);
                            });
                        }
                    }),
                    on_cancel: Rc::new(move |window, app| {
                        if let Some(owner) = cancel_owner.upgrade() {
                            owner.update(app, |editor, cx| {
                                editor.cancel_callout_text(cx);
                                window.focus(&editor.focus_handle, cx);
                            });
                        }
                    }),
                })
                .into_any_element(),
        )
    }

    pub(super) fn text_editor_overlay(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (_, field) = self.text_editor.as_ref()?;
        let Some(Annotation::Text {
            x,
            y,
            font_size,
            fill,
            font_family,
            background_color,
            background_padding,
            background_radius,
            ..
        }) = &self.draft
        else {
            return None;
        };
        let owner = cx.entity().downgrade();
        let commit_owner = owner.clone();
        let cancel_owner = owner.clone();
        let family = font_family
            .as_deref()
            .unwrap_or(annotations::DEFAULT_TEXT_FONT);
        let text_color = crate::theme::color::Srgba::parse(fill).to_hsla();
        let bg_color = background_color
            .as_deref()
            .map(|bg| crate::theme::color::Srgba::parse(bg).to_hsla());
        let (padding_x, padding_y) = if bg_color.is_some() {
            let padding = background_padding.unwrap_or(annotations::Offset {
                x: annotations::TEXT_BG_PADDING_X,
                y: annotations::TEXT_BG_PADDING_Y,
            });
            (padding.x as f32 * self.zoom, padding.y as f32 * self.zoom)
        } else {
            (3.0, 1.0)
        };
        let radius = if bg_color.is_some() {
            background_radius.unwrap_or(annotations::TEXT_BG_RADIUS) as f32 * self.zoom
        } else {
            2.0
        };
        let theme = active_theme(cx);
        Some(
            InlineTextInput {
                state: field.clone(),
                x: *x,
                y: *y,
                zoom: self.zoom,
                font_size: *font_size,
                font_family: crate::editor::text_render::ui_family(family),
                text_color,
                background_color: bg_color,
                padding_x,
                padding_y,
                radius,
                border_color: theme.primary.opacity(0.8),
                selection_color: theme.primary.opacity(0.28),
                on_change: Rc::new(move |value, _window, app| {
                    let value = value.to_string();
                    if let Some(owner) = owner.upgrade() {
                        owner.update(app, |editor, cx| {
                            if let Some(Annotation::Text { text, .. }) = &mut editor.draft {
                                *text = value.clone();
                            }
                            editor.sync_snapshot(cx);
                            cx.notify();
                        });
                    }
                }),
                on_commit: Rc::new(move |window, app| {
                    if let Some(owner) = commit_owner.upgrade() {
                        owner.update(app, |editor, cx| {
                            editor.commit_text(cx);
                            window.focus(&editor.focus_handle, cx);
                        });
                    }
                }),
                on_cancel: Rc::new(move |window, app| {
                    if let Some(owner) = cancel_owner.upgrade() {
                        owner.update(app, |editor, cx| {
                            editor.cancel_text(cx);
                            window.focus(&editor.focus_handle, cx);
                        });
                    }
                }),
            }
            .into_any_element(),
        )
    }

    pub(super) fn next_number_value(&self) -> f64 {
        let placed = self
            .history
            .current()
            .iter()
            .filter(|annotation| matches!(annotation, Annotation::Number { .. }))
            .count();
        self.number_start_value + placed as f64
    }

    pub(super) fn finish_annotation_edit(
        &mut self,
        original: Option<Vec<Annotation>>,
        returned: bool,
    ) -> bool {
        let Some(original) = original else {
            return false;
        };
        if returned {
            self.history.replace_current(original);
            return false;
        }
        let updated = self.history.current().to_vec();
        self.history.replace_current(original);
        if updated != self.history.current() {
            self.history.push(updated);
            return true;
        }
        false
    }

    pub(super) fn finish_extra_edit(
        &mut self,
        original: Option<Vec<ExtraAnnotation>>,
        returned: bool,
    ) -> bool {
        let Some(original) = original else {
            return false;
        };
        if returned {
            self.extra_history.replace_present_without_history(original);
            return false;
        }
        let updated = self.extra_history.current().to_vec();
        self.extra_history.replace_present_without_history(original);
        if updated != self.extra_history.current() {
            self.extra_history.push(updated);
            return true;
        }
        false
    }

    pub(super) fn finish_active_transform(&mut self, cx: &mut Context<Self>) {
        if self.move_origin.is_some()
            || self.resize_state.is_some()
            || self.extra_resize_state.is_some()
            || self.crop_drag.is_some()
        {
            self.apply_pending_pointer_update(cx);
            self.finish_stroke(cx);
        }
    }

    pub(super) fn finish_stroke(&mut self, cx: &mut Context<Self>) {
        self.finish_stroke_in_window(None, cx);
    }

    pub(super) fn finish_stroke_in_window(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.crop_drag.take().is_some() {
            self.sync_snapshot(cx);
            return;
        }
        if let Some(origin) = self.move_origin.take() {
            let reg_orig = self.move_original.take();
            let extra_orig = self.extra_move_original.take();
            let reg_returned = reg_orig.as_ref().is_some_and(|(start, _)| *start == origin);
            let extra_returned = extra_orig
                .as_ref()
                .is_some_and(|(start, _)| *start == origin);
            let reg_pushed = self.finish_annotation_edit(reg_orig.map(|(_, a)| a), reg_returned);
            let extra_pushed = self.finish_extra_edit(extra_orig.map(|(_, e)| e), extra_returned);
            match (reg_pushed, extra_pushed) {
                (true, true) => self.record_undo_scope(UndoScope::Both),
                (true, false) => self.record_undo_scope(UndoScope::Annotations),
                (false, true) => self.record_undo_scope(UndoScope::Extras),
                (false, false) => {}
            }
            self.refresh_raster_patches();
            self.sync_snapshot(cx);
            return;
        }
        if let Some(state) = self.resize_state.take() {
            if self.finish_annotation_edit(state.original, state.last == state.start) {
                self.record_undo_scope(UndoScope::Annotations);
            }
            self.refresh_raster_patches();
            self.sync_snapshot(cx);
            return;
        }
        if let Some(state) = self.extra_resize_state.take() {
            if self.finish_extra_edit(state.original, state.last == state.start) {
                self.record_undo_scope(UndoScope::Extras);
            }
            self.sync_snapshot(cx);
            return;
        }
        if let Some((start, current)) = self.marquee.take() {
            let left = f64::from(start.x).min(f64::from(current.x));
            let top = f64::from(start.y).min(f64::from(current.y));
            let right = f64::from(start.x).max(f64::from(current.x));
            let bottom = f64::from(start.y).max(f64::from(current.y));
            if right - left > 5.0 || bottom - top > 5.0 {
                self.selected_annotations = self
                    .history
                    .current()
                    .iter()
                    .filter(|annotation| {
                        let (a_left, a_top, a_right, a_bottom) = annotation.bounds();
                        a_left <= right && a_right >= left && a_top <= bottom && a_bottom >= top
                    })
                    .map(|annotation| annotation.id().to_string())
                    .chain(
                        self.extra_history
                            .current()
                            .iter()
                            .filter(|extra| {
                                let (a_left, a_top, a_right, a_bottom) = extra.full_bounds();
                                a_left <= right
                                    && a_right >= left
                                    && a_top <= bottom
                                    && a_bottom >= top
                            })
                            .map(|extra| extra.id().to_string()),
                    )
                    .collect();
            } else {
                self.selected_annotations.clear();
            }
            self.sync_snapshot(cx);
            return;
        }
        if self.text_editor.is_some() || self.callout_text_editor.is_some() {
            self.drag_start = None;
            return;
        }
        if let Some(mut draft_extra) = self.draft_extra.take() {
            self.drag_start = None;
            let (rx, ry, rw, rh) = draft_extra.rect();
            let mut commit_id: Option<String> = None;
            let mut edit_callout_id: Option<String> = None;
            match &mut draft_extra {
                ExtraAnnotation::Callout {
                    id,
                    x,
                    y,
                    width,
                    height,
                    tip_x,
                    tip_y,
                    ..
                } => {
                    if rw < 6.0 && rh < 6.0 {
                        *x = (rx - 16.0).clamp(4.0, (f64::from(self.image_width) - 164.0).max(4.0));
                        *y = (ry - 68.0).max(4.0);
                        *width = 160.0;
                        *height = 52.0;
                        *tip_x = rx;
                        *tip_y = ry;
                    } else {
                        *x = rx;
                        *y = ry;
                        *width = rw;
                        *height = rh;
                    }
                    commit_id = Some(id.clone());
                    edit_callout_id = Some(id.clone());
                }
                ExtraAnnotation::Spotlight {
                    id,
                    x,
                    y,
                    width,
                    height,
                    ..
                }
                | ExtraAnnotation::Magnifier {
                    id,
                    x,
                    y,
                    width,
                    height,
                    ..
                } => {
                    if rw > 4.0 && rh > 4.0 {
                        *x = rx;
                        *y = ry;
                        *width = rw;
                        *height = rh;
                        commit_id = Some(id.clone());
                    }
                }
            }
            if let Some(id) = commit_id {
                let mut extras = self.extra_history.current().to_vec();
                extras.push(draft_extra);
                self.push_extras(extras, cx);
                self.selected_annotations = vec![id];
                self.sync_snapshot(cx);
                if let (Some(callout_id), Some(window)) = (edit_callout_id, window) {
                    self.begin_callout_reedit(&callout_id, window, cx);
                }
                return;
            }
            self.sync_snapshot(cx);
            return;
        }
        if let Some(draft) = self.draft.take() {
            let has_extent = match &draft {
                Annotation::Pen { points, .. } | Annotation::Highlight { points, .. } => {
                    points.len() > 2
                }
                Annotation::Rectangle { width, height, .. }
                | Annotation::Redact { width, height, .. } => {
                    width.abs() > 1.0 || height.abs() > 1.0
                }
                Annotation::Circle { radius, .. } => *radius > 1.0,
                Annotation::Line { points, .. } | Annotation::Arrow { points, .. } => {
                    (points[0] - points[2]).abs() > 1.0 || (points[1] - points[3]).abs() > 1.0
                }
                Annotation::Number { .. } => true,
                Annotation::Text { text, .. } => !text.trim().is_empty(),
            };
            if has_extent {
                let mut annotations = self.history.current().to_vec();
                annotations.push(draft);
                self.push_annotations(annotations, cx);
                self.refresh_raster_patches();
            }
        }
        if self.tool == Tool::Crop && self.drag_start.is_some() {
            if let Some((_, _, width, height)) = self.crop {
                if width.abs() < 2.0 || height.abs() < 2.0 {
                    self.crop = None;
                }
            }
        }
        self.drag_start = None;
        self.sync_snapshot(cx);
    }
}
