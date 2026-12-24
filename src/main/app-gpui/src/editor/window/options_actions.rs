use std::sync::Arc;

use gpui::{Context, Window};
use herogpui::components::InputState;
use herogpui::{gpui, AppContext};

use crate::editor::annotations::Annotation;
use crate::editor::effects::{ExtraAnnotation, ExtraTool};
use crate::editor::options::{EditorAction, EditorOption, MAX_ZOOM, MIN_ZOOM};
use crate::editor::tool_options::ToolOptionsState;
use crate::ui::colors::Tool;

use super::state::{
    render_image_from_base, BackgroundDraft, BackgroundDraftType, UndoScope,
    BACKGROUND_DEFAULT_COLORS, BACKGROUND_MAX_COLORS, BACKGROUND_MIN_COLORS, BACKGROUND_PALETTE,
};
use super::EditorWindow;

struct TempFileGuard(std::path::PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl EditorWindow {
    pub(super) fn tool_options_state(&self) -> ToolOptionsState {
        ToolOptionsState {
            tool: self.tool,
            color_hex: self.color_hex.clone().into(),
            stroke_width: self.stroke_width,
            arrow_style: self.arrow_style.clone().into(),
            highlight_opacity: self.highlight_opacity,
            number_style: self.number_style.clone().into(),
            number_size: self.number_size.clone().into(),
            number_start_value: self.number_start_value,
            text_background: self.text_background,
            text_font_size: self.text_font_size,
            text_font_family: self.text_font_family.clone().into(),
            redact_style: self.redact_style.clone().into(),
            redact_intensity: self.redact_intensity,
            shape_fill_mode: self.shape_fill_mode.clone().into(),
            extra_tool: self.extra_tool,
            spotlight_opacity: self.spotlight_opacity,
            spotlight_radius: self.spotlight_radius,
            magnifier_zoom: self.magnifier_zoom,
            magnifier_shape: self.magnifier_shape,
        }
    }

    pub(super) fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.sync_snapshot(cx);
    }

    pub(super) fn apply_option(&mut self, option: EditorOption, cx: &mut Context<Self>) {
        if self.text_editor.is_some()
            && matches!(
                option,
                EditorOption::Color(_)
                    | EditorOption::TextBackground(_)
                    | EditorOption::TextFontSize(_)
                    | EditorOption::TextFontFamily(_)
            )
        {
            if let Some(draft) = self.draft.as_mut() {
                draft.apply_option(&option);
            }
        }
        if self.callout_text_editor.is_some()
            && matches!(
                option,
                EditorOption::Color(_)
                    | EditorOption::TextFontSize(_)
                    | EditorOption::StrokeWidth(_)
            )
        {
            if let Some(ExtraAnnotation::Callout {
                fill,
                font_size,
                stroke_width,
                ..
            }) = self.draft_extra.as_mut()
            {
                match &option {
                    EditorOption::Color(value) => *fill = value.to_string(),
                    EditorOption::TextFontSize(value) => *font_size = *value,
                    EditorOption::StrokeWidth(value) => *stroke_width = (*value).clamp(1.0, 6.0),
                    _ => {}
                }
            }
        }
        self.apply_option_to_selection(&option, cx);
        let persist = matches!(
            option,
            EditorOption::Tool(_)
                | EditorOption::Color(_)
                | EditorOption::StrokeWidth(_)
                | EditorOption::ArrowStyle(_)
                | EditorOption::HighlightOpacity(_)
                | EditorOption::HighlightColor(_)
                | EditorOption::NumberStyle(_)
                | EditorOption::NumberSize(_)
                | EditorOption::NumberStartValue(_)
                | EditorOption::TextBackground(_)
                | EditorOption::TextFontSize(_)
                | EditorOption::TextFontFamily(_)
                | EditorOption::RedactStyle(_)
                | EditorOption::RedactIntensity(_)
                | EditorOption::ShapeFillMode(_)
        );
        match option {
            EditorOption::Tool(tool) => self.set_tool(tool, cx),
            EditorOption::Color(value) => self.color_hex = value.to_string(),
            EditorOption::StrokeWidth(value) => self.stroke_width = value,
            EditorOption::ArrowStyle(value) => self.arrow_style = value.to_string(),
            EditorOption::HighlightOpacity(value) => self.highlight_opacity = value,
            EditorOption::HighlightColor(value) => self.highlight_color = value.to_string(),
            EditorOption::NumberStyle(value) => {
                self.number_style = value.to_string();
                self.renumber_current_without_history(cx);
            }
            EditorOption::NumberSize(value) => self.number_size = value.to_string(),
            EditorOption::NumberStartValue(value) => {
                self.number_start_value = value;
                self.renumber_current_without_history(cx);
            }
            EditorOption::TextBackground(value) => self.text_background = value,
            EditorOption::TextFontSize(value) => self.text_font_size = value,
            EditorOption::TextFontFamily(value) => self.text_font_family = value.to_string(),
            EditorOption::RedactStyle(value) => self.redact_style = value.to_string(),
            EditorOption::RedactIntensity(value) => self.redact_intensity = value,
            EditorOption::ShapeFillMode(value) => self.shape_fill_mode = value.to_string(),
            EditorOption::WallpaperGradient(value) => {
                let gradient = crate::editor::wallpaper::preset(&value);
                self.wallpaper.set_gradient(gradient);
            }
            EditorOption::WallpaperPadding(value) => self.wallpaper.padding = value,
            EditorOption::WallpaperCorners(value) => self.wallpaper.corners = value,
            EditorOption::WallpaperShadow(value) => self.wallpaper.shadow = value,
            EditorOption::WallpaperAspectRatio(value) => {
                self.wallpaper.aspect_ratio = value.to_string()
            }
            EditorOption::WallpaperFrame(value) => {
                self.wallpaper.window_frame.style = value.to_string()
            }
            EditorOption::WallpaperBalance(value) => self.wallpaper.balance = value,
            EditorOption::WallpaperBlur(value) => self.wallpaper.background_blur = value,
            EditorOption::WallpaperNoise(value) => self.wallpaper.noise = value,
            EditorOption::WallpaperInset(value) => self.wallpaper.inset = value,
            EditorOption::WallpaperSpacing(value) => self.wallpaper.spacing = value,
            EditorOption::WallpaperUseDesktop => {
                if !crate::system::capabilities::is_supported(
                    crate::system::capabilities::Feature::DesktopWallpaper,
                ) {
                    return;
                }
                if let Some(source) = self.background_previews.desktop_source().map(str::to_owned) {
                    self.wallpaper.set_background_image(Some(source));
                } else {
                    let daemon = crate::state::state(cx).daemon;
                    let background = cx.background_executor().clone();
                    cx.spawn(async move |entity, cx| {
                        let source =
                            background
                                .spawn(async move {
                                    crate::editor::background::desktop_wallpaper(&daemon)
                                })
                                .await;
                        let _ = entity.update(cx, |editor, cx| match source {
                            Some(source) => {
                                editor
                                    .background_previews
                                    .set_desktop_source(source.clone());
                                editor.wallpaper.set_background_image(Some(source));
                                editor.refresh_backdrop(cx);
                                editor.sync_snapshot(cx);
                                cx.notify();
                            }
                            None => crate::windows::toast::Toast::show(
                                cx,
                                "Wallpaper unavailable",
                                "The desktop wallpaper could not be read.",
                            ),
                        });
                    })
                    .detach();
                }
            }
            EditorOption::WallpaperClear => {
                self.wallpaper.set_background_image(None);
                self.wallpaper.set_gradient(None);
            }
            EditorOption::WallpaperCustom(id) => {
                let config = crate::state::state(cx).config.get();
                if let Some(background) = config
                    .wallpaper
                    .custom_backgrounds
                    .iter()
                    .find(|background| background.id == id.as_ref())
                {
                    match &background.data {
                        crate::config::schema::CustomBackgroundData::Gradient { data } => {
                            self.wallpaper.set_gradient(Some(
                                crate::editor::wallpaper::GradientOption {
                                    id: data.gradient.id.clone(),
                                    colors: data.gradient.colors.clone(),
                                    angle: data.gradient.angle,
                                },
                            ));
                        }
                        crate::config::schema::CustomBackgroundData::Image { data } => {
                            self.wallpaper
                                .set_background_image(Some(data.image_url.clone()));
                        }
                    }
                }
            }
            EditorOption::WallpaperDeleteCustom(id) => {
                let using = crate::state::state(cx)
                    .config
                    .get()
                    .wallpaper
                    .custom_backgrounds
                    .iter()
                    .find(|background| background.id == id.as_ref())
                    .cloned();
                crate::state::state(cx).config.update(|settings| {
                    settings
                        .wallpaper
                        .custom_backgrounds
                        .retain(|background| background.id != id.as_ref());
                });
                if let Some(background) = using {
                    let matches = match &background.data {
                        crate::config::schema::CustomBackgroundData::Gradient { data } => {
                            self.wallpaper.gradient.as_ref().is_some_and(|gradient| {
                                gradient.id == background.id || gradient.id == data.gradient.id
                            })
                        }
                        crate::config::schema::CustomBackgroundData::Image { data } => {
                            self.wallpaper.background_image.as_deref()
                                == Some(data.image_url.as_str())
                        }
                    };
                    if matches {
                        self.wallpaper.set_background_image(None);
                        self.wallpaper.set_gradient(None);
                    }
                }
            }
            EditorOption::WallpaperApplyPreset(id) => {
                let config = crate::state::state(cx).config.get();
                if let Some(preset) = config
                    .wallpaper
                    .presets
                    .iter()
                    .find(|preset| preset.id == id.as_ref())
                    .cloned()
                {
                    crate::editor::wallpaper::apply_preset(&mut self.wallpaper, &preset);
                    self.wallpaper_preset_id = preset.id;
                }
            }
            EditorOption::WallpaperPresetDraftOpen => self.open_preset_draft(cx),
            EditorOption::WallpaperPresetDraftCancel => self.preset_draft = None,
            EditorOption::WallpaperSavePreset => {
                let Some(name) = self
                    .preset_draft
                    .as_ref()
                    .map(|draft| draft.field.read(cx).value().to_string())
                    .and_then(|value| crate::editor::wallpaper::preset_save_name(&value))
                else {
                    return;
                };
                let id = format!(
                    "preset-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|duration| duration.as_millis())
                        .unwrap_or(0)
                );
                let preset =
                    crate::editor::wallpaper::to_schema_preset(&self.wallpaper, id.clone(), name);
                crate::state::state(cx).config.update(|settings| {
                    settings.wallpaper.presets.push(preset);
                });
                self.wallpaper_preset_id = id;
                self.preset_draft = None;
            }
            EditorOption::WallpaperDeletePreset => {
                let selected = self.wallpaper_preset_id.clone();
                if !selected.is_empty() {
                    crate::state::state(cx).config.update(|settings| {
                        settings
                            .wallpaper
                            .presets
                            .retain(|preset| preset.id != selected);
                        if settings.wallpaper.default_preset_id.as_deref()
                            == Some(selected.as_str())
                        {
                            settings.wallpaper.default_preset_id = None;
                        }
                    });
                    self.wallpaper_preset_id.clear();
                }
            }
            EditorOption::WallpaperToggleDefaultPreset => {
                let selected = self.wallpaper_preset_id.clone();
                if !selected.is_empty() {
                    crate::state::state(cx).config.update(|settings| {
                        if settings.wallpaper.default_preset_id.as_deref()
                            == Some(selected.as_str())
                        {
                            settings.wallpaper.default_preset_id = None;
                        } else {
                            settings.wallpaper.default_preset_id = Some(selected.clone());
                        }
                    });
                }
            }
            EditorOption::WallpaperEditorOpen(id) => {
                self.open_background_editor(id.map(|id| id.to_string()), cx);
            }
            EditorOption::WallpaperEditorClose => {
                self.background_editor_generation =
                    self.background_editor_generation.wrapping_add(1);
                if let Some(preview) = self
                    .background_editor
                    .take()
                    .and_then(|draft| draft.preview)
                {
                    self.retired_preview_edges.push(preview);
                }
            }
            EditorOption::WallpaperEditorColor(index, value) => {
                if let Some(draft) = self.background_editor.as_mut() {
                    if let Some(color) = draft.colors.get_mut(index) {
                        *color = value.to_string();
                    }
                }
            }
            EditorOption::WallpaperEditorAddColor => {
                if let Some(draft) = self.background_editor.as_mut() {
                    if draft.colors.len() < BACKGROUND_MAX_COLORS {
                        let color = BACKGROUND_PALETTE
                            .iter()
                            .find(|candidate| !draft.colors.iter().any(|c| c == *candidate))
                            .unwrap_or(&"#3b82f6")
                            .to_string();
                        draft
                            .fields
                            .push(cx.new(|cx| InputState::with_value(cx, color.clone())));
                        draft.colors.push(color);
                    }
                }
            }
            EditorOption::WallpaperEditorRemoveColor(index) => {
                if let Some(draft) = self.background_editor.as_mut() {
                    if draft.colors.len() > BACKGROUND_MIN_COLORS && index < draft.colors.len() {
                        draft.colors.remove(index);
                        if index < draft.fields.len() {
                            draft.fields.remove(index);
                        }
                        draft.active_color = None;
                    }
                }
            }
            EditorOption::WallpaperEditorActiveColor(index) => {
                if let Some(draft) = self.background_editor.as_mut() {
                    draft.active_color = if draft.active_color == Some(index) {
                        None
                    } else {
                        Some(index)
                    };
                }
            }
            EditorOption::WallpaperEditorPickColor(value) => {
                if let Some(draft) = self.background_editor.as_mut() {
                    if let Some(index) = draft.active_color {
                        if let Some(color) = draft.colors.get_mut(index) {
                            *color = value.to_string();
                            if index < draft.fields.len() {
                                draft.fields[index] =
                                    cx.new(|cx| InputState::with_value(cx, value.to_string()));
                            }
                        }
                        draft.active_color = None;
                    }
                }
            }
            EditorOption::WallpaperEditorAngle(value) => {
                if let Some(draft) = self.background_editor.as_mut() {
                    draft.angle = value.round().clamp(0.0, 360.0);
                }
            }
            EditorOption::WallpaperEditorTab(value) => {
                if let Some(draft) = self.background_editor.as_mut() {
                    draft.draft_type = if value.as_ref() == "image" {
                        BackgroundDraftType::Image
                    } else {
                        BackgroundDraftType::Gradient
                    };
                }
            }
            EditorOption::WallpaperEditorPickImage => {}
            EditorOption::WallpaperEditorSave => {
                self.save_background_editor(cx);
            }
            EditorOption::ExtraTool(tool) => self.set_extra_tool(tool, cx),
            EditorOption::SpotlightOpacity(value) => self.spotlight_opacity = value,
            EditorOption::SpotlightRadius(value) => self.spotlight_radius = value,
            EditorOption::MagnifierZoom(value) => self.magnifier_zoom = value,
            EditorOption::MagnifierShape(value) => self.magnifier_shape = value,
            EditorOption::Zoom(value) => self.set_zoom(value, cx),
        }
        if persist {
            self.persist_preferences(cx);
        }
        self.sync_snapshot(cx);
    }

    #[cfg(test)]
    pub fn apply_option_for_test(&mut self, option: EditorOption, cx: &mut Context<Self>) {
        self.apply_option(option, cx);
    }

    pub(super) fn open_background_editor(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.background_editor_generation = self.background_editor_generation.wrapping_add(1);
        if let Some(id) = id {
            let config = crate::state::state(cx).config.get();
            let existing = config
                .wallpaper
                .custom_backgrounds
                .iter()
                .find(|background| background.id == id);
            match existing.map(|existing| &existing.data) {
                Some(crate::config::schema::CustomBackgroundData::Gradient { data }) => {
                    let gradient = &data.gradient;
                    self.background_editor = Some(BackgroundDraft::new(
                        Some(id),
                        gradient.colors.clone(),
                        gradient.angle,
                        cx,
                    ));
                    return;
                }
                Some(crate::config::schema::CustomBackgroundData::Image { data }) => {
                    let mut draft = BackgroundDraft::new(
                        Some(id),
                        BACKGROUND_DEFAULT_COLORS
                            .iter()
                            .map(|color| color.to_string())
                            .collect(),
                        135.0,
                        cx,
                    );
                    draft.draft_type = BackgroundDraftType::Image;
                    draft.image_url = Some(data.image_url.clone());
                    draft.preview = crate::render::images::load_source(&data.image_url)
                        .map(|image| render_image_from_base(&image));
                    self.background_editor = Some(draft);
                    return;
                }
                None => {}
            }
        }
        self.background_editor = Some(BackgroundDraft::new(
            None,
            BACKGROUND_DEFAULT_COLORS
                .iter()
                .map(|color| color.to_string())
                .collect(),
            135.0,
            cx,
        ));
    }

    pub(super) fn pick_background_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.background_picker_open || self.background_editor.is_none() {
            return;
        }
        self.background_picker_open = true;
        let generation = self.background_editor_generation;
        let dialog = crate::editor::background::image_picker(window);
        cx.spawn(async move |editor, cx| {
            let path = dialog
                .pick_file()
                .await
                .map(|file| file.path().to_string_lossy().to_string());
            let preview = if let Some(path) = path.as_ref() {
                let path = path.clone();
                cx.background_executor()
                    .spawn(async move {
                        crate::render::images::load_source(&path)
                            .map(|image| render_image_from_base(&image))
                    })
                    .await
            } else {
                None
            };
            let _ = editor.update(cx, |this, cx| {
                this.finish_background_image_picker(generation, path, preview, cx);
            });
        })
        .detach();
    }

    pub(super) fn finish_background_image_picker(
        &mut self,
        generation: u64,
        path: Option<String>,
        preview: Option<Arc<gpui::RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        self.background_picker_open = false;
        if generation != self.background_editor_generation {
            cx.notify();
            return;
        }
        let Some(path) = path else {
            cx.notify();
            return;
        };
        let previous_preview = {
            let Some(draft) = self.background_editor.as_mut() else {
                cx.notify();
                return;
            };
            let previous = draft.preview.take();
            draft.preview = preview;
            draft.image_url = Some(path);
            previous
        };
        if let Some(previous) = previous_preview {
            self.retired_preview_edges.push(previous);
        }
        self.refresh_balance_crop();
        self.refresh_backdrop(cx);
        self.sync_snapshot(cx);
        cx.notify();
    }

    pub(super) fn save_background_editor(&mut self, cx: &mut Context<Self>) {
        if self.background_picker_open {
            return;
        }
        let Some(draft) = self.background_editor.take() else {
            return;
        };
        self.background_editor_generation = self.background_editor_generation.wrapping_add(1);
        let id = draft.id.clone().unwrap_or_else(|| {
            format!(
                "custom-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_millis())
                    .unwrap_or(0)
            )
        });
        let (background, next_image, next_gradient) =
            if draft.draft_type == BackgroundDraftType::Image {
                let Some(image_url) = draft.image_url.clone() else {
                    self.background_editor = Some(draft);
                    return;
                };
                (
                    crate::config::schema::CustomBackground {
                        id: id.clone(),
                        data: crate::config::schema::CustomBackgroundData::Image {
                            data: crate::config::schema::ImageBackgroundData {
                                image_url: image_url.clone(),
                            },
                        },
                    },
                    Some(image_url),
                    None,
                )
            } else {
                (
                    crate::config::schema::CustomBackground {
                        id: id.clone(),
                        data: crate::config::schema::CustomBackgroundData::Gradient {
                            data: crate::config::schema::GradientBackgroundData {
                                gradient: crate::config::schema::GradientOption {
                                    id: id.clone(),
                                    colors: draft.colors.clone(),
                                    angle: draft.angle,
                                },
                            },
                        },
                    },
                    None,
                    Some(crate::editor::wallpaper::GradientOption {
                        id: id.clone(),
                        colors: draft.colors,
                        angle: draft.angle,
                    }),
                )
            };
        upsert_custom_background(cx, background);
        if let Some(image_url) = next_image {
            self.wallpaper.set_background_image(Some(image_url));
        } else {
            self.wallpaper.set_gradient(next_gradient);
        }
    }

    pub(super) fn persist_preferences(&self, cx: &mut Context<Self>) {
        let Some(service) = crate::state::try_state(cx) else {
            return;
        };
        let tool = self.tool;
        let color = self.color_hex.clone();
        let stroke_width = self.stroke_width;
        let arrow_style = self.arrow_style.clone();
        let highlight_color = self.highlight_color.clone();
        let highlight_opacity = self.highlight_opacity;
        let number_style = self.number_style.clone();
        let number_size = self.number_size.clone();
        let number_start_value = self.number_start_value;
        let text_background = self.text_background;
        let text_font_size = self.text_font_size;
        let text_font_family = self.text_font_family.clone();
        let redact_style = self.redact_style.clone();
        let redact_intensity = self.redact_intensity;
        let shape_fill_mode = self.shape_fill_mode.clone();
        service.config.update(|settings| {
            let editor = &mut settings.editor;
            editor.color = color;
            editor.stroke_width = stroke_width;
            editor.arrow_style = arrow_style;
            editor.highlight_color = highlight_color;
            editor.highlight_opacity = highlight_opacity;
            editor.number_style = number_style;
            editor.number_size = number_size;
            editor.number_start_value = number_start_value;
            editor.text_background = text_background;
            editor.text_font_size = text_font_size;
            editor.text_font_family = text_font_family;
            editor.redact_style = redact_style;
            editor.redact_intensity = redact_intensity;
            editor.shape_fill_mode = shape_fill_mode;
            if tool != Tool::Wallpaper {
                editor.last_tool = tool.id().to_string();
            }
        });
    }

    pub(super) fn apply_option_to_selection(
        &mut self,
        option: &EditorOption,
        cx: &mut Context<Self>,
    ) {
        self.finish_active_transform(cx);
        if self.selected_annotations.is_empty() {
            return;
        }
        let mut extras = self.extra_history.current().to_vec();
        let mut extra_changed = false;
        for extra in &mut extras {
            if !self.selected_annotations.iter().any(|id| extra.id() == id) {
                continue;
            }
            match (extra, option) {
                (
                    ExtraAnnotation::Spotlight { dim_opacity, .. },
                    EditorOption::SpotlightOpacity(value),
                ) => {
                    *dim_opacity = *value;
                    extra_changed = true;
                }
                (
                    ExtraAnnotation::Spotlight { radius, .. },
                    EditorOption::SpotlightRadius(value),
                ) => {
                    *radius = *value;
                    extra_changed = true;
                }
                (
                    ExtraAnnotation::Magnifier { zoom_factor, .. },
                    EditorOption::MagnifierZoom(value),
                ) => {
                    *zoom_factor = *value;
                    extra_changed = true;
                }
                (ExtraAnnotation::Magnifier { shape, .. }, EditorOption::MagnifierShape(value)) => {
                    *shape = *value;
                    extra_changed = true;
                }
                (ExtraAnnotation::Magnifier { stroke, .. }, EditorOption::Color(value)) => {
                    *stroke = value.to_string();
                    extra_changed = true;
                }
                (
                    ExtraAnnotation::Magnifier { stroke_width, .. },
                    EditorOption::StrokeWidth(value),
                ) => {
                    *stroke_width = (*value).clamp(2.0, 8.0);
                    extra_changed = true;
                }
                (ExtraAnnotation::Callout { fill, .. }, EditorOption::Color(value)) => {
                    *fill = value.to_string();
                    extra_changed = true;
                }
                (ExtraAnnotation::Callout { font_size, .. }, EditorOption::TextFontSize(value)) => {
                    *font_size = *value;
                    extra_changed = true;
                }
                (
                    ExtraAnnotation::Callout { stroke_width, .. },
                    EditorOption::StrokeWidth(value),
                ) => {
                    *stroke_width = (*value).clamp(1.0, 6.0);
                    extra_changed = true;
                }
                _ => {}
            }
        }
        if extra_changed && extras != self.extra_history.current() {
            self.push_extras(extras, cx);
            self.sync_snapshot(cx);
        }

        let mut annotations = self.history.current().to_vec();
        let mut changed = false;
        for annotation in &mut annotations {
            if self
                .selected_annotations
                .iter()
                .any(|id| annotation.id() == id)
            {
                changed |= annotation.apply_option(option);
            }
        }
        if !changed || annotations == self.history.current() {
            return;
        }
        self.push_annotations(annotations, cx);
        self.refresh_raster_patches();
        self.sync_snapshot(cx);
    }

    pub(super) fn apply_action(
        &mut self,
        action: EditorAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            EditorAction::Undo => self.undo(cx),
            EditorAction::Redo => self.redo(cx),
            EditorAction::Copy => self.copy_to_clipboard(window, cx),
            EditorAction::Save => self.save_as(window, cx),
            EditorAction::CloudUpload => self.upload_to_cloud(cx),
            EditorAction::CaptureToggle => self.toggle_capture_mode(cx),
            EditorAction::Pin => self.pin_screenshot(window, cx),
            EditorAction::AutoRedact => self.run_auto_redact(cx),
        }
    }

    pub(super) fn set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.extra_tool = None;
        let tool = crate::editor::options::toggled_tool(self.tool, tool);
        if self.tool == tool {
            self.sync_snapshot(cx);
            return;
        }
        self.commit_active_text(cx);
        if self.tool == Tool::Wallpaper {
            self.begin_sheet_close();
        }
        if self.tool == Tool::Crop {
            self.crop = None;
            self.crop_drag = None;
        }
        self.tool = tool;
        self.sync_snapshot(cx);
    }

    pub(super) fn set_extra_tool(&mut self, tool: ExtraTool, cx: &mut Context<Self>) {
        self.commit_active_text(cx);
        if self.tool == Tool::Wallpaper {
            self.begin_sheet_close();
        }
        if self.tool == Tool::Crop {
            self.crop = None;
            self.crop_drag = None;
        }
        self.tool = Tool::Select;
        self.extra_tool = if self.extra_tool == Some(tool) {
            None
        } else {
            Some(tool)
        };
        self.sync_snapshot(cx);
    }

    pub(super) fn run_auto_redact(&mut self, cx: &mut Context<Self>) {
        if self.auto_redact_pending {
            return;
        }
        self.commit_active_text(cx);
        self.finish_active_transform(cx);

        let base_image = self.base_image.clone();
        let fallback_path = self.file_path.clone();
        if base_image.is_none() && fallback_path.is_empty() {
            crate::windows::toast::Toast::show(
                cx,
                "Auto-redact unavailable",
                "No screenshot is loaded to scan",
            );
            return;
        }

        let expected_size = (self.image_width, self.image_height);
        let image_width = f64::from(self.image_width);
        let image_height = f64::from(self.image_height);
        let style = self.redact_style.clone();
        let intensity = self.redact_intensity;
        let daemon = crate::state::state(cx).daemon;

        self.auto_redact_pending = true;
        cx.notify();

        cx.spawn(async move |entity, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let mut _guard: Option<TempFileGuard> = None;
                    let image_path = if let Some(base) = base_image {
                        let png = base.encode_png().map_err(|err| err.to_string())?;
                        let path = std::env::temp_dir().join(format!(
                            "poratake-auto-redact-{}-{}.png",
                            std::process::id(),
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(0, |d| d.as_nanos())
                        ));
                        std::fs::write(&path, png).map_err(|err| err.to_string())?;
                        _guard = Some(TempFileGuard(path.clone()));
                        path
                    } else {
                        std::path::PathBuf::from(fallback_path)
                    };
                    let languages = smol::unblock(crate::capture::ocr::request_languages).await;
                    daemon.ocr().recognize_full(
                        &poratake_daemon_common::contract::OcrRecognizeRequest {
                            image_path,
                            languages,
                        },
                    )
                })
                .await;

            let _ = entity.update(cx, |editor, cx| {
                editor.auto_redact_pending = false;
                if (editor.image_width, editor.image_height) != expected_size {
                    cx.notify();
                    return;
                }
                let result = match outcome {
                    Ok(result) => result,
                    Err(error) => {
                        crate::windows::toast::Toast::show(cx, "Auto-redact failed", error);
                        cx.notify();
                        return;
                    }
                };
                let existing = editor.history.current().to_vec();
                let mut added = crate::editor::auto_redact::detect_redactions(
                    &result.boxes,
                    image_width,
                    image_height,
                    &style,
                    intensity,
                    &mut || editor.annotation_id(),
                );
                added.retain(|candidate| !has_matching_redact(&existing, candidate));
                if added.is_empty() {
                    crate::windows::toast::Toast::show_transient(
                        cx,
                        "Auto-redact",
                        "No sensitive PII or secrets found",
                    );
                    cx.notify();
                    return;
                }
                let count = added.len();
                let added_ids: Vec<String> = added
                    .iter()
                    .map(|annotation| annotation.id().to_string())
                    .collect();
                let mut combined = existing;
                combined.extend(added);
                editor.push_annotations(combined, cx);
                editor.selected_annotations = added_ids;
                editor.refresh_raster_patches();
                editor.sync_snapshot(cx);
                crate::windows::toast::Toast::show_transient(
                    cx,
                    "Auto-redact complete",
                    format!(
                        "Redacted {} sensitive {}",
                        count,
                        if count == 1 { "item" } else { "items" }
                    ),
                );
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn begin_sheet_close(&mut self) {
        self.preset_draft = None;
        self.sheet_closing = true;
    }

    pub(super) fn schedule_sheet_unmount(&mut self, cx: &mut Context<Self>) {
        if self.sheet_close_task.is_some() {
            return;
        }
        self.sheet_close_task = Some(cx.spawn(async move |entity, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(
                    crate::editor::wallpaper_sheet::SHEET_ANIMATION_MS,
                ))
                .await;
            let _ = entity.update(cx, |editor, cx| {
                editor.sheet_closing = false;
                editor.sheet_close_task = None;
                cx.notify();
            });
        }));
    }

    pub(super) fn focus_text_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, field)) = &self.text_editor else {
            return;
        };
        let focus = field.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.prevent_default();
    }

    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        self.commit_active_text(cx);
        self.finish_active_transform(cx);
        if let Some(pre) = self.pre_crop.take() {
            self.image_width = pre.width;
            self.image_height = pre.height;
            self.replace_image(pre.base_image.render_image());
            self.base_image = Some(pre.base_image);
            self.zoom_backdrop_requested = None;
            self.inset_color = None;
            self.balance_crop = None;
            self.refresh_balance_crop();
            self.history.push(pre.annotations);
            self.extra_history.push(pre.extra_annotations);
            self.record_undo_scope(UndoScope::Both);
            self.refresh_raster_patches();
            self.sync_snapshot(cx);
            return;
        }
        match self.undo_log.pop() {
            Some(UndoScope::Annotations) => {
                if self.history.undo() {
                    self.redo_log.push(UndoScope::Annotations);
                }
            }
            Some(UndoScope::Extras) => {
                if self.extra_history.undo() {
                    self.redo_log.push(UndoScope::Extras);
                }
            }
            Some(UndoScope::Both) => {
                let a = self.history.undo();
                let e = self.extra_history.undo();
                if a || e {
                    self.redo_log.push(UndoScope::Both);
                }
            }
            None => {
                self.history.undo();
            }
        }
        self.refresh_raster_patches();
        self.sync_snapshot(cx);
    }

    pub(super) fn redo(&mut self, cx: &mut Context<Self>) {
        self.commit_active_text(cx);
        self.finish_active_transform(cx);
        match self.redo_log.pop() {
            Some(UndoScope::Annotations) => {
                if self.history.redo() {
                    self.undo_log.push(UndoScope::Annotations);
                }
            }
            Some(UndoScope::Extras) => {
                if self.extra_history.redo() {
                    self.undo_log.push(UndoScope::Extras);
                }
            }
            Some(UndoScope::Both) => {
                let a = self.history.redo();
                let e = self.extra_history.redo();
                if a || e {
                    self.undo_log.push(UndoScope::Both);
                }
            }
            None => {
                self.history.redo();
            }
        }
        self.refresh_raster_patches();
        self.sync_snapshot(cx);
    }

    pub(super) fn renumber_annotations(&self, annotations: &mut [Annotation]) {
        let mut value = self.number_start_value;
        for annotation in annotations.iter_mut() {
            if let Annotation::Number {
                value: badge,
                display_value,
                ..
            } = annotation
            {
                *badge = value;
                *display_value =
                    crate::editor::options::number_display_value(value, &self.number_style);
                value += 1.0;
            }
        }
    }

    pub(super) fn renumber_current_without_history(&mut self, cx: &mut Context<Self>) {
        self.finish_active_transform(cx);
        let mut annotations = self.history.current().to_vec();
        let before = annotations.clone();
        self.renumber_annotations(&mut annotations);
        if annotations != before {
            self.history.replace_current(annotations);
            self.refresh_raster_patches();
        }
    }

    pub(super) fn record_undo_scope(&mut self, scope: UndoScope) {
        self.undo_log.push(scope);
        self.redo_log.clear();
    }

    pub(super) fn push_annotations(
        &mut self,
        annotations: Vec<Annotation>,
        cx: &mut Context<Self>,
    ) {
        self.finish_active_transform(cx);
        self.pre_crop = None;
        if annotations != self.history.current() {
            self.history.push(annotations);
            self.record_undo_scope(UndoScope::Annotations);
        }
    }

    pub(super) fn push_extras(&mut self, extras: Vec<ExtraAnnotation>, cx: &mut Context<Self>) {
        self.finish_active_transform(cx);
        self.pre_crop = None;
        if extras != self.extra_history.current() {
            self.extra_history.push(extras);
            self.record_undo_scope(UndoScope::Extras);
        }
    }
}

fn upsert_custom_background(
    cx: &mut gpui::App,
    background: crate::config::schema::CustomBackground,
) {
    crate::state::state(cx).config.update(|settings| {
        if let Some(existing) = settings
            .wallpaper
            .custom_backgrounds
            .iter_mut()
            .find(|existing| existing.id == background.id)
        {
            *existing = background;
        } else {
            settings.wallpaper.custom_backgrounds.push(background);
        }
    });
}

pub(super) fn has_matching_redact(existing: &[Annotation], candidate: &Annotation) -> bool {
    let (cl, ct, cr, cb) = candidate.bounds();
    existing.iter().any(|annotation| {
        if !matches!(annotation, Annotation::Redact { .. }) {
            return false;
        }
        let (el, et, er, eb) = annotation.bounds();
        (el - cl).abs() <= 2.0
            && (et - ct).abs() <= 2.0
            && (er - cr).abs() <= 2.0
            && (eb - cb).abs() <= 2.0
    })
}
