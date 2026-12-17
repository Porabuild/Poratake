use super::*;

impl VideoEditorWindow {
    pub(crate) fn preview_content_rect(&self) -> Option<drawing_overlay::Rect> {
        let composition = self.composition_size?;
        let bounds = (*self.preview_bounds.borrow())?;
        drawing_overlay::contain_rect(drawing_overlay::Rect::from_bounds(bounds), composition)
    }

    pub(super) fn composition_point(
        &self,
        position: gpui::Point<gpui::Pixels>,
        inside_only: bool,
    ) -> Option<crate::editor::annotations::Point> {
        let composition = self.composition_size?;
        let content = self.preview_content_rect()?;
        let (x, y) = (f32::from(position.x), f32::from(position.y));
        if inside_only && !content.contains(x, y) {
            return None;
        }
        drawing_overlay::to_composition((x, y), content, composition)
    }

    pub fn begin_drawing_stroke(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(point) = self.composition_point(position, true) else {
            return;
        };
        let tools = self.drawing_tools.clone();
        let id = self.next_timeline_id("annotation");
        if matches!(tools.active_tool.as_str(), "text" | "number") {
            let value = drawing_overlay::next_number_value(&self.state, &tools);
            let Some(annotation) = drawing_overlay::place(&tools, point, id, value) else {
                return;
            };
            let is_text = tools.active_tool == "text";
            self.add_drawing_annotation(annotation, cx);
            if is_text {
                let focus = self.drawing_text_field.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            return;
        }
        self.drawing_stroke = drawing_overlay::Stroke::begin(&tools, point, id);
        self.refresh_draft_redact_preview(cx);
        cx.notify();
    }

    pub(super) fn update_drawing_stroke(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        if self.drawing_stroke.is_none() {
            return;
        }
        let Some(point) = self.composition_point(position, false) else {
            return;
        };
        let tools = self.drawing_tools.clone();
        if let Some(stroke) = self.drawing_stroke.as_mut() {
            stroke.update(&tools, point, shift);
        }
        self.refresh_draft_redact_preview(cx);
        cx.notify();
    }

    pub(super) fn end_drawing_stroke(&mut self, cx: &mut Context<Self>) {
        let Some(stroke) = self.drawing_stroke.take() else {
            return;
        };
        self.refresh_draft_redact_preview(cx);
        let Some(annotation) = stroke.finish() else {
            cx.notify();
            return;
        };
        self.add_drawing_annotation(annotation, cx);
    }

    pub(super) fn refresh_draft_redact_preview(&mut self, cx: &mut Context<Self>) {
        let next = match (
            self.preview_image.as_deref(),
            self.composition_size,
            self.drawing_stroke
                .as_ref()
                .and_then(drawing_overlay::Stroke::draft),
        ) {
            (Some(preview), Some(composition), Some(draft)) => {
                let key = drawing_paint::redact_preview_key(preview, composition, draft);
                if key.is_some()
                    && self.draft_redact_preview.as_ref().map(|cached| &cached.key) == key.as_ref()
                {
                    return;
                }
                drawing_paint::build_redact_preview(preview, composition, draft)
            }
            _ => None,
        };
        if let Some(previous) = std::mem::replace(&mut self.draft_redact_preview, next) {
            cx.drop_image(previous.image, None);
        }
    }

    pub(super) fn add_drawing_annotation(
        &mut self,
        annotation: Annotation,
        cx: &mut Context<Self>,
    ) {
        let Some(composition) = self.composition_size else {
            return;
        };
        let total = self.total_duration();
        let position = self.playhead;
        let segment_id = self.next_timeline_id("drawing");
        let selected = self.selected_clip.as_ref().map(|id| id.to_string());
        let keeps_tool = matches!(annotation.kind(), "pen" | "highlight");
        let mut assigned = None;
        self.commit(cx, |state| {
            assigned = drawing_overlay::attach(
                state,
                selected.as_deref(),
                annotation,
                position,
                total,
                composition,
                &segment_id,
            );
        });
        if let Some(id) = assigned {
            self.selected_clip = Some(SharedString::from(id));
        }
        if !keeps_tool {
            self.drawing_tools.active_tool = "select".to_string();
        }
        self.sync_drawing_text_field(cx);
        cx.notify();
    }

    pub fn selected_drawing_segment(&self) -> Option<&model::DrawingSegment> {
        let id = self.selected_clip.as_ref()?;
        self.state
            .drawing_segments
            .iter()
            .find(|segment| segment.id.as_str() == id.as_ref())
    }

    pub fn update_selected_annotation(&mut self, option: EditorOption, cx: &mut Context<Self>) {
        let Some(id) = self.selected_clip.clone() else {
            return;
        };
        self.commit(cx, move |state| {
            let Some(segment) = state
                .drawing_segments
                .iter_mut()
                .find(|segment| segment.id.as_str() == id.as_ref())
            else {
                return;
            };
            for annotation in segment.annotations.iter_mut() {
                drawing_overlay::apply_option(annotation, &option);
            }
        });
    }

    pub fn set_selected_annotation_text(&mut self, value: String, cx: &mut Context<Self>) {
        let Some(id) = self.selected_clip.clone() else {
            return;
        };
        self.commit(cx, move |state| {
            let Some(segment) = state
                .drawing_segments
                .iter_mut()
                .find(|segment| segment.id.as_str() == id.as_ref())
            else {
                return;
            };
            for annotation in segment.annotations.iter_mut() {
                if let Annotation::Text { text, .. } = annotation {
                    *text = value.clone();
                }
            }
        });
    }

    pub(super) fn sync_drawing_text_field(&mut self, cx: &mut Context<Self>) {
        let text = self
            .selected_drawing_segment()
            .and_then(|segment| segment.annotations.first())
            .and_then(|annotation| match annotation {
                Annotation::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let field = self.drawing_text_field.clone();
        if field.read(cx).value() == text {
            return;
        }
        field.update(cx, |field, cx| {
            field.set_value(&text);
            cx.notify();
        });
    }

    pub fn update_drawing_tools(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut styles::DrawingToolSettings),
    ) {
        mutate(&mut self.drawing_tools);
        cx.notify();
    }

    pub fn delete_selected_drawing(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_clip.clone() else {
            return;
        };
        self.commit(cx, move |state| {
            state
                .drawing_segments
                .retain(|segment| segment.id.as_str() != id.as_ref());
        });
        self.selected_clip = None;
    }
}
