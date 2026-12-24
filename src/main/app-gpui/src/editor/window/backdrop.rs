use std::sync::Arc;

use gpui::{App, Context, Window};
use herogpui::gpui;

use crate::editor::annotations::Annotation;
use crate::editor::base_image::BaseImage;
use crate::editor::canvas::LiveBackground;
use crate::theme::vars::active_theme;
use crate::ui::colors::Tool;

use super::state::{
    backdrop_layout_changed, backdrop_source_changed, render_redact_patch, BackdropKey,
    LiveBackgroundKey, LiveBackgroundSource,
};
use super::EditorWindow;

impl EditorWindow {
    pub(super) fn release_gpu_resources(&mut self, window: &mut Window) {
        if let Some(image) = self.image.take() {
            let _ = window.drop_image(image);
        }
        if let Some(image) = self.backdrop.take() {
            let _ = window.drop_image(image);
        }
        if let Some(image) = self.rounded_matte.take() {
            let _ = window.drop_image(image);
        }
        for edge in self.preview_edges.drain(..) {
            let _ = window.drop_image(edge.image);
        }
        for image in self.retired_preview_edges.drain(..) {
            let _ = window.drop_image(image);
        }
        for tile in self.backdrop_tiles.drain(..) {
            let _ = window.drop_image(tile.image);
        }
        for tile in self.image_tiles.drain(..) {
            let _ = window.drop_image(tile.image);
        }
        for (_, patch) in self.redact_patches.drain() {
            let _ = window.drop_image(patch.image);
        }
        if let Some((_, image)) = self.live_background_cache.take() {
            let _ = window.drop_image(image);
        }
        if let Some(zoom_backdrop) = self.zoom_backdrop.take() {
            let _ = window.drop_image(zoom_backdrop.image());
        }
        for image in self.background_previews.drain_images() {
            let _ = window.drop_image(image);
        }
        if let Some(preview) = self
            .background_editor
            .take()
            .and_then(|draft| draft.preview)
        {
            let _ = window.drop_image(preview);
        }
        crate::editor::preview_raster::clear(window);
        crate::editor::export::clear_caches();
        crate::editor::wallpaper_svg::clear_pixmap_cache();
        self.base_image = None;
        self.base_pixmap = None;
        self.backdrop_key = None;
        self.backdrop_pending = false;
        self.rendered_backdrop_key = None;
        self.zoom_backdrop_requested = None;
        self.pre_crop = None;
        let mut snapshot = self.snapshot.borrow_mut();
        snapshot.image = None;
        snapshot.backdrop = None;
        snapshot.rounded_matte = None;
        snapshot.preview_edges.clear();
        snapshot.backdrop_tiles.clear();
        snapshot.image_tiles.clear();
        snapshot.redact_patches.clear();
        snapshot.live_background = LiveBackground::None;
        snapshot.inset_color = None;
    }

    /// Rasterizes the redacted pixels for every committed redaction once, so
    /// the canvas can show the exported result instead of a placeholder.
    /// Rotated text is rasterized the same way: GPUI cannot rotate elements,
    /// so the export renderer draws those annotations offscreen.
    pub(super) fn refresh_raster_patches(&mut self) {
        if let Some(base) = self.base_image.clone() {
            let mut live = std::collections::HashMap::new();
            for annotation in self.history.current() {
                let Annotation::Redact {
                    id,
                    x,
                    y,
                    width,
                    height,
                    style,
                    intensity,
                } = annotation
                else {
                    continue;
                };
                if style == "pixelate" || style == "blur" {
                    continue;
                }
                let key = format!(
                    "{id}:{x}:{y}:{width}:{height}:{style}:{intensity}:{}",
                    self.native_scale
                );
                if let Some(existing) = self.redact_patches.get(&key) {
                    live.insert(key, existing.clone());
                    continue;
                }
                if let Some(patch) = render_redact_patch(
                    &base,
                    (*x, *y, *width, *height),
                    style,
                    *intensity,
                    self.native_scale,
                ) {
                    live.insert(key, patch);
                }
            }
            let previous = std::mem::replace(&mut self.redact_patches, live);
            for (key, patch) in previous {
                if !self.redact_patches.contains_key(&key) {
                    self.retired_preview_edges.push(patch.image);
                }
            }
        }
    }

    pub(super) fn redact_patches_by_id(
        &self,
    ) -> std::collections::HashMap<String, crate::editor::canvas::RedactPatch> {
        self.history
            .current()
            .iter()
            .filter_map(|annotation| {
                let Annotation::Redact {
                    id,
                    x,
                    y,
                    width,
                    height,
                    style,
                    intensity,
                } = annotation
                else {
                    return None;
                };
                let key = format!(
                    "{id}:{x}:{y}:{width}:{height}:{style}:{intensity}:{}",
                    self.native_scale
                );
                self.redact_patches
                    .get(&key)
                    .map(|patch| (id.clone(), patch.clone()))
            })
            .collect()
    }

    /// Recomputes the balance crop, which only changes when the option is
    /// toggled or a different image is loaded.
    pub(super) fn refresh_balance_crop(&mut self) {
        if !self.wallpaper.balance {
            if self.balance_crop.take().is_some() {
                self.inset_color = None;
            }
            return;
        }
        if self.balance_crop.is_some() {
            return;
        }
        let Some(base) = self.base_image.as_ref() else {
            return;
        };
        let bounds = base.balance_bounds();
        let crop = bounds.map(|bounds| {
            (
                bounds.left as f32,
                bounds.top as f32,
                bounds.right as f32,
                bounds.bottom as f32,
            )
        });
        if self.balance_crop != crop {
            self.inset_color = None;
        }
        self.balance_crop = crop;
    }

    pub(super) fn retire_preview_edges(&mut self) {
        self.retired_preview_edges
            .extend(self.preview_edges.drain(..).map(|edge| edge.image));
    }

    pub(super) fn replace_image(&mut self, image: Arc<gpui::RenderImage>) {
        self.retired_preview_edges
            .extend(self.image_tiles.drain(..).map(|tile| tile.image));
        self.image_opaque = image
            .as_bytes(0)
            .is_some_and(|bytes| bytes.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255));
        if let Some(previous) = self.image.replace(image.clone()) {
            self.retired_preview_edges.push(previous);
        }
        self.image_tiles = crate::editor::image_tiles::create(&image);
    }

    pub(super) fn retire_backdrop(&mut self) {
        if let Some(backdrop) = self.backdrop.take() {
            self.retired_preview_edges.push(backdrop);
        }
        if let Some(matte) = self.rounded_matte.take() {
            self.retired_preview_edges.push(matte);
        }
        self.backdrop_composite = false;
        self.rendered_backdrop_key = None;
        self.retired_preview_edges
            .extend(self.backdrop_tiles.drain(..).map(|tile| tile.image));
        self.retire_preview_edges();
    }

    pub(super) fn retire_live_background(&mut self) {
        if let Some((_, image)) = self.live_background_cache.take() {
            self.retired_preview_edges.push(image);
        }
    }

    pub(super) fn replace_live_background(
        &mut self,
        key: LiveBackgroundKey,
        image: Arc<gpui::RenderImage>,
    ) {
        if let Some((_, previous)) = self.live_background_cache.replace((key, image)) {
            self.retired_preview_edges.push(previous);
        }
    }

    pub(super) fn ensure_inset_color(&mut self) {
        if self.wallpaper.inset <= 0.0 || self.inset_color.is_some() {
            return;
        }
        let balance_crop = self.balance_crop_bounds().unwrap_or_default();
        self.inset_color = self
            .base_image
            .as_ref()
            .and_then(|base| base.inset_color(balance_crop));
    }

    pub(super) fn balance_crop_bounds(
        &self,
    ) -> Option<crate::render::color_detection::ContentBounds> {
        self.balance_crop.map(|(left, top, right, bottom)| {
            crate::render::color_detection::ContentBounds {
                left: left as u32,
                top: top as u32,
                right: right as u32,
                bottom: bottom as u32,
            }
        })
    }

    pub(super) fn find_background_preview(
        &self,
        source: Option<&str>,
        cx: &App,
    ) -> Option<Arc<gpui::RenderImage>> {
        let source = source?;
        let customs = crate::state::try_state(cx)
            .map(|service| service.config.get().wallpaper.custom_backgrounds)
            .unwrap_or_default();
        for custom in &customs {
            if let crate::config::schema::CustomBackgroundData::Image { data } = &custom.data {
                if data.image_url == source {
                    if let crate::editor::background::PreviewState::Ready(image) =
                        self.background_previews.custom(&custom.id)
                    {
                        return Some(image);
                    }
                    return None;
                }
            }
        }
        if self.background_previews.desktop_source() == Some(source) {
            if let crate::editor::background::PreviewState::Ready(image) =
                self.background_previews.desktop()
            {
                return Some(image);
            }
        }
        None
    }

    pub(super) fn resolve_live_background(
        &self,
        wallpaper: &crate::editor::wallpaper::WallpaperSettings,
        cx: &App,
    ) -> LiveBackground {
        if !wallpaper.has_background() {
            return LiveBackground::None;
        }
        let source = LiveBackgroundSource::from_wallpaper(wallpaper);
        if let Some((cached, image)) = &self.live_background_cache {
            if cached.source == source {
                let cover = wallpaper.background_image.is_some()
                    || wallpaper
                        .gradient
                        .as_ref()
                        .is_some_and(|g| crate::editor::wallpaper_svg::is_preset(&g.id));
                return LiveBackground::Image {
                    image: image.clone(),
                    cover,
                };
            }
        }
        if let Some(background_image) = wallpaper.background_image.as_deref() {
            if let Some(image) = self.find_background_preview(Some(background_image), cx) {
                return LiveBackground::Image { image, cover: true };
            }
            return LiveBackground::Solid(
                crate::theme::color::Srgba::from_hex("#18181b").to_hsla(),
            );
        }
        let Some(preset) = wallpaper.gradient.as_ref() else {
            return LiveBackground::None;
        };
        if crate::editor::wallpaper_svg::is_preset(&preset.id) {
            if let Some(image) = crate::editor::wallpaper_svg::preview_render_image(&preset.id) {
                return LiveBackground::Image { image, cover: true };
            }
        }
        if preset.colors.len() >= 2 {
            let from = crate::theme::color::Srgba::parse(
                preset
                    .colors
                    .first()
                    .map(String::as_str)
                    .unwrap_or("#000000"),
            )
            .to_hsla();
            let to = crate::theme::color::Srgba::parse(
                preset
                    .colors
                    .last()
                    .map(String::as_str)
                    .unwrap_or("#ffffff"),
            )
            .to_hsla();
            return LiveBackground::LinearGradient {
                angle: preset.angle as f32,
                from,
                to,
            };
        }
        if let Some(single) = preset.colors.first() {
            return LiveBackground::Solid(crate::theme::color::Srgba::parse(single).to_hsla());
        }
        LiveBackground::None
    }

    pub(super) fn compute_backdrop_plan(
        &self,
        cx: &App,
    ) -> Option<(BackdropKey, f64, f64, [u8; 3], bool)> {
        let wallpaper = self.wallpaper.for_scale(self.native_scale);
        if !wallpaper.is_active_with_layers(!self.layers.is_empty()) {
            return None;
        }
        // The frame surrounds the whole group, so the layout is computed from
        // the attached layers' bounds rather than the capture alone.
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
        let ((width, height), _) = crate::editor::wallpaper::layout(
            &wallpaper,
            group.width,
            group.height,
            self.native_scale,
            !self.layers.is_empty(),
        );
        let size = (
            width.round().max(1.0) as u32,
            height.round().max(1.0) as u32,
        );
        #[cfg(target_os = "macos")]
        let rounded_preview = (size.0 > 16384 || size.1 > 16384)
            && self.layers.is_empty()
            && !wallpaper.balance
            && wallpaper.corners > 0.0
            && wallpaper.shadow <= 0.0
            && wallpaper.inset <= 0.0
            && crate::render::window_frame::theme(&wallpaper.window_frame.style).is_none();
        #[cfg(not(target_os = "macos"))]
        let rounded_preview = false;
        let background = gpui::Rgba::from(active_theme(cx).background);
        let stage_background = [background.r, background.g, background.b]
            .map(|channel| (channel * 255.0).round() as u8);
        let raster_scale = if self.tool == Tool::Wallpaper && self.history.current().is_empty() {
            crate::editor::export::preview_backdrop_scale(
                &wallpaper,
                size,
                &self.layers,
                f64::from(self.zoom) * self.window_scale,
            )
        } else {
            1.0
        };
        let key = (
            wallpaper.clone(),
            size.0,
            size.1,
            self.layers.clone(),
            self.native_scale,
            (!wallpaper.has_background()
                || wallpaper.supports_edge_preview(!self.layers.is_empty())
                || crate::editor::export::composites_wallpaper_effects(&wallpaper, &self.layers)
                || ((size.0 > 16384 || size.1 > 16384)
                    && crate::editor::export::composites_primary_backdrop(
                        &wallpaper,
                        &self.layers,
                    )))
            .then_some(stage_background),
            (rounded_preview
                || wallpaper.inset > 0.0
                || crate::editor::export::composites_primary_backdrop(&wallpaper, &self.layers)
                || (!self.layers.is_empty() && wallpaper.supports_edge_preview(true))
                || (!self.layers.is_empty()
                    && crate::render::window_frame::theme(&wallpaper.window_frame.style)
                        .is_some()))
            .then(|| self.image.as_ref().map(|image| image.id))
            .flatten(),
            self.window_scale,
            raster_scale,
        );
        Some((
            key,
            image_width,
            image_height,
            stage_background,
            rounded_preview,
        ))
    }

    /// Renders the wallpaper backdrop when the settings or the image size have
    /// changed since the last one.
    pub(super) fn refresh_backdrop(&mut self, cx: &mut Context<Self>) {
        let Some((key, image_width, image_height, stage_background, rounded_preview)) =
            self.compute_backdrop_plan(cx)
        else {
            self.backdrop_pending = self.backdrop_in_flight;
            self.retire_backdrop();
            self.retire_live_background();
            self.backdrop_key = None;
            return;
        };
        let wallpaper = key.0.clone();
        let size = (key.1, key.2);
        let raster_scale = key.8;
        self.ensure_inset_color();
        if !wallpaper.has_background() {
            self.retire_live_background();
        } else {
            let source = LiveBackgroundSource::from_wallpaper(&wallpaper);
            if self
                .live_background_cache
                .as_ref()
                .is_some_and(|(cached, _)| cached.source != source)
            {
                self.retire_live_background();
            }
        }
        let can_live_switch_source = !wallpaper.has_background()
            || wallpaper.gradient.is_some()
            || self
                .find_background_preview(wallpaper.background_image.as_deref(), cx)
                .is_some();
        let should_retire = |previous: &BackdropKey| {
            backdrop_layout_changed(previous, &key)
                || (backdrop_source_changed(previous, &key) && can_live_switch_source)
        };
        if self.backdrop_in_flight {
            if self
                .rendered_backdrop_key
                .as_ref()
                .is_some_and(should_retire)
            {
                self.retire_backdrop();
            }
            if self.backdrop_key.as_ref() != Some(&key) {
                self.backdrop_pending = true;
            }
            return;
        }
        if self.backdrop_key.as_ref() == Some(&key) {
            return;
        }
        if self
            .rendered_backdrop_key
            .as_ref()
            .or(self.backdrop_key.as_ref())
            .is_some_and(should_retire)
        {
            self.retire_backdrop();
        }
        let task_key = key.clone();
        self.backdrop_key = Some(key);
        let frame_scale = self.native_scale;
        let layers = self.layers.clone();
        let inset_color = self.inset_color.clone();
        let balance_bounds = self.balance_crop_bounds();
        let base_image = self.base_image.clone();
        let live_key = LiveBackgroundKey::from_wallpaper(&wallpaper);
        let include_live_background = self
            .live_background_cache
            .as_ref()
            .is_none_or(|(cached, _)| *cached != live_key);
        let cached_base_pixmap = base_image.as_ref().and_then(|base| {
            let (weak, pixmap, opaque) = self.base_pixmap.as_ref()?;
            weak.upgrade()
                .filter(|cached| Arc::ptr_eq(cached, base))
                .map(|_| (pixmap.clone(), *opaque))
        });
        let needs_primary_pixmap =
            crate::editor::export::backdrop_needs_primary_pixmap(&wallpaper, &layers)
                || rounded_preview;
        let task = cx.background_executor().spawn(async move {
            let computed_base_pixmap = if cached_base_pixmap.is_none() && needs_primary_pixmap {
                base_image
                    .as_deref()
                    .and_then(BaseImage::premultiplied)
                    .map(|(pixmap, opaque)| (Arc::new(pixmap), opaque))
            } else {
                None
            };
            let primary_pixmap = cached_base_pixmap
                .as_ref()
                .or(computed_base_pixmap.as_ref());
            let rendered = crate::editor::export::render_backdrop_cached(
                &wallpaper,
                size.0,
                size.1,
                image_width,
                image_height,
                inset_color.clone(),
                &layers,
                None,
                primary_pixmap.map(|(pixmap, opaque)| (pixmap.as_ref(), *opaque)),
                balance_bounds.map(Some),
                frame_scale,
                stage_background,
                include_live_background,
                raster_scale,
            );
            #[cfg(target_os = "macos")]
            let (rendered, rounded_matte) = {
                let mut rendered = rendered;
                let matte = if rounded_preview {
                    match (rendered.as_mut(), primary_pixmap, base_image.as_ref()) {
                        (Some(result), Some((primary, opaque)), _)
                            if !result.composite && !result.preview_edges.is_empty() =>
                        {
                            crate::editor::export::render_rounded_preview_with_pixmap(
                                primary,
                                *opaque,
                                &wallpaper,
                                frame_scale,
                            )
                            .map(|composed| std::mem::replace(&mut result.backdrop, composed))
                        }
                        (Some(result), None, Some(base))
                            if !result.composite && !result.preview_edges.is_empty() =>
                        {
                            base.premultiplied()
                                .and_then(|(primary, opaque)| {
                                    crate::editor::export::render_rounded_preview_with_pixmap(
                                        &primary,
                                        opaque,
                                        &wallpaper,
                                        frame_scale,
                                    )
                                })
                                .map(|composed| std::mem::replace(&mut result.backdrop, composed))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                (rendered, matte)
            };
            #[cfg(not(target_os = "macos"))]
            let rounded_matte = {
                let _ = rounded_preview;
                None
            };
            #[cfg(target_os = "macos")]
            let backdrop_tiles = rendered
                .as_ref()
                .filter(|result| !result.composite)
                .map(|result| crate::editor::image_tiles::create(&result.backdrop))
                .unwrap_or_default();
            #[cfg(not(target_os = "macos"))]
            let backdrop_tiles = Vec::new();
            let new_base_pixmap = computed_base_pixmap
                .zip(base_image.as_ref().map(Arc::downgrade))
                .map(|((pixmap, opaque), weak)| (weak, pixmap, opaque));
            (
                rendered,
                inset_color,
                backdrop_tiles,
                rounded_matte,
                new_base_pixmap,
            )
        });
        self.backdrop_in_flight = true;
        cx.spawn(async move |entity, cx| {
            let (rendered, inset_color, backdrop_tiles, rounded_matte, new_base_pixmap) =
                task.await;
            let _ = entity.update(cx, |editor, cx| {
                editor.backdrop_in_flight = false;
                if editor.base_image.is_none() && editor.image.is_none() {
                    editor.backdrop_pending = false;
                    return;
                }
                if let Some(entry) = new_base_pixmap {
                    if editor.base_image.as_ref().is_some_and(|current| {
                        entry
                            .0
                            .upgrade()
                            .is_some_and(|cached| Arc::ptr_eq(&cached, current))
                    }) {
                        editor.base_pixmap = Some(entry);
                    }
                }
                let pending = std::mem::take(&mut editor.backdrop_pending);
                let current_key = editor.compute_backdrop_plan(cx).map(|(key, ..)| key);
                let compatible = current_key.as_ref().is_some_and(|current| {
                    !backdrop_layout_changed(&task_key, current)
                        && !backdrop_source_changed(&task_key, current)
                });
                if compatible {
                    let (backdrop, preview_edges, composite, live_bg) = rendered
                        .map(|result| {
                            (
                                Some(result.backdrop),
                                result.preview_edges,
                                result.composite,
                                result.live_background,
                            )
                        })
                        .unwrap_or_default();
                    editor.retire_backdrop();
                    editor.backdrop = backdrop;
                    editor.backdrop_composite = composite;
                    editor.rounded_matte = rounded_matte;
                    editor.backdrop_tiles = backdrop_tiles;
                    editor.preview_edges = preview_edges;
                    editor.rendered_backdrop_key = Some(task_key.clone());
                    if let Some(live_bg) = live_bg {
                        editor.replace_live_background(
                            LiveBackgroundKey::from_wallpaper(&task_key.0),
                            live_bg,
                        );
                    }
                    editor.inset_color = inset_color;
                    cx.notify();
                } else if let Some(result) = rendered {
                    if let Some(live_bg) = result.live_background {
                        let live_key = LiveBackgroundKey::from_wallpaper(&task_key.0);
                        if current_key.as_ref().is_some_and(|current| {
                            LiveBackgroundSource::from_wallpaper(&current.0) == live_key.source
                        }) {
                            editor.replace_live_background(live_key, live_bg);
                            cx.notify();
                        }
                    }
                }
                if pending || current_key.as_ref() != Some(&task_key) {
                    editor.backdrop_key = None;
                    editor.refresh_backdrop(cx);
                }
            });
        })
        .detach();
    }
}
