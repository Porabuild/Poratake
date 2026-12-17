use super::*;

impl VideoEditorWindow {
    pub(super) fn refresh_sidecar_presence(&mut self) {
        self.sidecars = SidecarPresence::probe(self.path.as_deref());
    }

    pub(super) fn active_tab(&self) -> SidebarTab {
        SidebarTab::parse(&self.state.ui.sidebar_tab)
    }

    pub(super) fn record_removed_music(&self, before: &VideoEditorState) {
        if let Some(path) = self.path.as_deref() {
            crate::video::music_retention::record_removed(
                path,
                &before.music_tracks,
                &self.state.music_tracks,
            );
        }
    }

    pub(super) fn commit<F>(&mut self, cx: &mut Context<Self>, mutate: F)
    where
        F: FnOnce(&mut VideoEditorState),
    {
        let before = self.state.clone();
        mutate(&mut self.state);
        let duration = Self::state_duration(&self.state);
        if duration != Self::state_duration(&before) {
            edit::bound_overlay_ranges(&mut self.state, duration);
        }
        self.camera_segments_initialized |= before.camera_segments != self.state.camera_segments;
        if self.state == before {
            return;
        }
        self.record_removed_music(&before);
        if self.gesture_snapshot.is_some() {
            self.sync_preview_state(cx);
            self.request_audio_sync(cx);
            cx.notify();
            return;
        }
        if self.history.len() >= UNDO_HISTORY_LIMIT {
            self.history.remove(0);
        }
        self.history.push(UndoEntry {
            state: before,
            subtitles: self.subtitles.clone(),
        });
        self.future.clear();
        self.persist(cx);
        self.sync_preview_state(cx);
        self.request_audio_sync(cx);
        cx.notify();
    }

    pub(super) fn begin_gesture(&mut self) {
        if self.gesture_snapshot.is_none() {
            self.gesture_snapshot = Some(self.state.clone());
        }
    }

    pub fn begin_slider_gesture(&mut self) {
        self.begin_gesture();
    }

    pub fn end_slider_gesture(&mut self, cx: &mut Context<Self>) {
        self.end_gesture(cx);
    }

    pub(super) fn end_gesture(&mut self, cx: &mut Context<Self>) {
        let Some(before) = self.gesture_snapshot.take() else {
            return;
        };
        if before == self.state {
            self.request_frame(cx);
            return;
        }
        self.camera_segments_initialized |= before.camera_segments != self.state.camera_segments;
        if self.history.len() >= UNDO_HISTORY_LIMIT {
            self.history.remove(0);
        }
        self.history.push(UndoEntry {
            state: before,
            subtitles: self.subtitles.clone(),
        });
        self.future.clear();
        self.persist(cx);
        self.sync_preview_state(cx);
        self.request_audio_sync(cx);
        cx.notify();
    }

    pub(super) fn persist(&mut self, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        self.save_generation = self.save_generation.wrapping_add(1);
        let generation = self.save_generation;
        cx.spawn(async move |entity, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            let _ = entity.update(cx, |this, _cx| {
                if this.save_generation != generation {
                    return;
                }
                let Some(path) = this.path.clone() else {
                    return;
                };
                let mut written = this.state.clone();
                written.saved_at = chrono::Utc::now().to_rfc3339();
                if model::save_state_with_camera_segments_presence(
                    &path,
                    &written,
                    this.camera_segments_initialized,
                ) {
                    this.state.saved_at = written.saved_at;
                    this.saved_generation = generation;
                }
            });
        })
        .detach();
    }

    pub(super) fn guard_close(
        window: &Window,
        cx: &App,
        editor: gpui::WeakEntity<Self>,
        on_failure: impl Fn(&mut App) + 'static,
    ) {
        window.on_window_should_close(cx, move |window, cx| {
            let (saved, should_report_failure) = editor
                .update(cx, |editor, _| {
                    if editor.is_file_dialog_open {
                        return (false, false);
                    }
                    let saved = editor.flush_pending_state();
                    if saved {
                        if let Some(image) = editor.preview_image.take() {
                            let _ = window.drop_image(image);
                        }
                        if let Some(preview) = editor.draft_redact_preview.take() {
                            let _ = window.drop_image(preview.image);
                        }
                        editor.source = None;
                        editor.preview_audio = crate::video::preview_audio::PreviewAudio::new();
                    }
                    (saved, !saved)
                })
                .unwrap_or((true, false));
            if saved {
                crate::system::memory::reclaim_idle_memory();
            }
            if should_report_failure {
                on_failure(cx);
            }
            saved
        });
    }

    pub(super) fn flush_pending_state(&mut self) -> bool {
        let gesture_changed = self
            .gesture_snapshot
            .as_ref()
            .is_some_and(|before| before != &self.state);
        let state_dirty = self.save_generation != self.saved_generation || gesture_changed;
        let subtitles_dirty = self.subtitle_save_generation != self.subtitle_saved_generation;
        if !state_dirty && !subtitles_dirty {
            return true;
        }
        let Some(path) = self.path.as_deref() else {
            return true;
        };
        if state_dirty {
            let mut written = self.state.clone();
            written.saved_at = chrono::Utc::now().to_rfc3339();
            if !model::save_state_with_camera_segments_presence(
                path,
                &written,
                self.camera_segments_initialized,
            ) {
                return false;
            }
            self.state.saved_at = written.saved_at;
            self.saved_generation = self.save_generation;
        }
        if subtitles_dirty {
            if let Some(subtitles) = self.subtitles.as_ref() {
                if crate::video::sidecars::save_subtitle(path, subtitles).is_err() {
                    return false;
                }
            } else {
                crate::video::transcription::delete(path);
            }
            self.subtitle_saved_generation = self.subtitle_save_generation;
        }
        true
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.apply_history_step(true, cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.apply_history_step(false, cx);
    }

    fn apply_history_step(&mut self, undo: bool, cx: &mut Context<Self>) {
        let entry = if undo {
            self.history.pop()
        } else {
            self.future.pop()
        };
        let Some(mut entry) = entry else {
            return;
        };
        entry.state.export_settings = self.state.export_settings.clone();
        self.camera_segments_initialized |=
            entry.state.camera_segments != self.state.camera_segments;
        let before_state = std::mem::replace(&mut self.state, entry.state);
        let subtitles_changed = entry.subtitles != self.subtitles;
        let before_subtitles = std::mem::replace(&mut self.subtitles, entry.subtitles);
        self.record_removed_music(&before_state);
        let opposite = UndoEntry {
            state: before_state,
            subtitles: before_subtitles,
        };
        if undo {
            self.future.push(opposite);
        } else {
            self.history.push(opposite);
        }
        self.persist(cx);
        if subtitles_changed {
            self.sync_subtitle_summary();
            self.subtitle_editor.sync(self.subtitles.as_ref(), true, cx);
            self.persist_subtitles(cx);
        }
        self.sync_preview_state(cx);
        self.request_audio_sync(cx);
        cx.notify();
    }

    pub fn reset_state(&mut self, cx: &mut Context<Self>) {
        let source_duration = self.state.source_duration;
        let recording_type = self.state.recording_type.clone();
        let recording = crate::state::state(cx).config.get().recording;
        let mut state = VideoEditorState {
            source_duration,
            recording_type,
            ..VideoEditorState::default()
        };
        state.camera_style.mirrored = recording.camera.flipped;
        if let Some(duration) = source_duration.filter(|duration| *duration > 0.0) {
            state.segments = vec![model::Segment::spanning(duration)];
        }
        if recording.auto_zoom {
            if let Some(cursor_data) = self
                .path
                .as_deref()
                .and_then(crate::video::sidecars::load_cursor)
            {
                state.zoom_segments = crate::video::auto_zoom::generate(
                    &cursor_data,
                    chrono::Utc::now().timestamp_millis(),
                );
                if !state.zoom_segments.is_empty() {
                    state.ui.sidebar_open = true;
                    state.ui.sidebar_tab = "zoom".to_string();
                }
            }
        }
        let before = std::mem::replace(&mut self.state, state);
        self.record_removed_music(&before);
        self.camera_segments_initialized = true;
        self.history.clear();
        self.future.clear();
        self.selected_clip = None;
        self.persist(cx);
        self.sync_preview_state(cx);
        self.request_audio_sync(cx);
        cx.notify();
    }

    pub fn confirm_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirmation.is_some() {
            return;
        }
        let path = self.path.clone();
        let (confirmation, receiver) = Confirmation::new(
            "Reset Video Editor",
            "Reset all video editor settings to their defaults?",
            "Reset",
            ConfirmationTone::Danger,
        );
        self.confirmation = Some(confirmation);
        cx.notify();
        cx.spawn_in(window, async move |entity, cx| {
            let confirmed = receiver.recv().await.unwrap_or(false);
            let _ = entity.update_in(cx, |this, _window, cx| {
                this.confirmation = None;
                cx.notify();
                if !confirmed || this.path != path {
                    return;
                }
                this.reset_state(cx);
            });
        })
        .detach();
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.state.ui.sidebar_open = !self.state.ui.sidebar_open;
        self.animate_sidebar(cx);
        self.persist(cx);
        cx.notify();
    }

    pub fn activate_tab(&mut self, tab: SidebarTab, cx: &mut Context<Self>) {
        if !self.state.ui.sidebar_open {
            self.state.ui.sidebar_open = true;
            self.animate_sidebar(cx);
        }
        self.state.ui.sidebar_tab = tab.id().to_string();
        self.persist(cx);
        cx.notify();
    }

    pub(super) fn animate_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_animation_generation += 1;
        self.sidebar_closing = !self.state.ui.sidebar_open;
        if !self.sidebar_closing {
            return;
        }
        let generation = self.sidebar_animation_generation;
        cx.spawn(async move |entity, cx| {
            cx.background_executor()
                .timer(SIDEBAR_ANIMATION_DURATION)
                .await;
            let _ = entity.update(cx, |this, cx| {
                if this.sidebar_animation_generation != generation || this.state.ui.sidebar_open {
                    return;
                }
                this.sidebar_closing = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn pick_custom_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = crate::editor::background::image_picker(window);
        self.choose_file(dialog, cx, |this, path, cx| {
            this.update_cursor(cx, move |style| {
                style.custom_cursor_image = Some(path.to_string_lossy().to_string())
            });
        });
    }

    pub fn clear_custom_cursor(&mut self, cx: &mut Context<Self>) {
        self.update_cursor(cx, |style| style.custom_cursor_image = None);
    }

    pub fn pick_first_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = crate::editor::background::image_picker(window);
        self.choose_file(dialog, cx, |this, path, cx| {
            let path = path.to_string_lossy().to_string();
            this.update_first_frame(cx, move |settings| {
                settings.image_data = Some(path);
                settings.enabled = true;
            });
        });
    }

    pub fn clear_first_frame(&mut self, cx: &mut Context<Self>) {
        self.update_first_frame(cx, |settings| {
            settings.image_data = None;
            settings.enabled = false;
        });
    }

    pub fn import_cursor_data(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.path.clone() else {
            return;
        };
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("Import Cursor Data")
            .add_filter("Cursor data", &["json"])
            .set_parent(window);
        self.choose_file(dialog, cx, move |this, source, cx| {
            let dest = crate::video::project::cursor_path(&project);
            match std::fs::copy(&source, &dest) {
                Ok(_) => {
                    crate::windows::toast::Toast::show(
                        cx,
                        "Cursor data imported",
                        "The cursor track was replaced.",
                    );
                    this.refresh_sidecar_presence();
                    this.reload_preview(cx);
                }
                Err(error) => {
                    crate::windows::toast::Toast::show(cx, "Import failed", error.to_string());
                }
            }
            cx.notify();
        });
    }

    pub fn open_data_editor(&mut self, kind: data_editor::DataKind, cx: &mut Context<Self>) {
        self.flush_pending_state();
        let Some(project) = self.path.clone() else {
            return;
        };
        let (width, height) = self
            .source
            .as_ref()
            .map(|source| {
                let info = source.lock().info();
                (info.width as f64, info.height as f64)
            })
            .unwrap_or((1920.0, 1080.0));
        let duration = self.total_duration();
        self.data_editor = Some(data_editor::DataEditor::open(
            kind, &project, width, height, duration, cx,
        ));
        cx.notify();
    }

    pub fn close_data_editor(&mut self, cx: &mut Context<Self>) {
        self.data_editor = None;
        cx.notify();
    }

    pub fn load_data_editor_template(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.data_editor.as_ref() else {
            return;
        };
        let (width, height) = self
            .source
            .as_ref()
            .map(|source| {
                let info = source.lock().info();
                (info.width as f64, info.height as f64)
            })
            .unwrap_or((1920.0, 1080.0));
        let value = editor.kind.template(width, height, self.total_duration());
        let field = editor.field.clone();
        field.update(cx, |field, cx| {
            field.set_value(value);
            cx.notify();
        });
        if let Some(editor) = self.data_editor.as_mut() {
            editor.error = None;
        }
        cx.notify();
    }

    pub fn load_data_editor_example(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.data_editor.as_ref() else {
            return;
        };
        let value = editor.kind.example();
        let field = editor.field.clone();
        field.update(cx, |field, cx| {
            field.set_value(value);
            cx.notify();
        });
        if let Some(editor) = self.data_editor.as_mut() {
            editor.error = None;
        }
        cx.notify();
    }

    pub fn save_data_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.data_editor.as_ref() else {
            return;
        };
        let Some(project) = self.path.clone() else {
            return;
        };
        let kind = editor.kind;
        let value = editor.field.read(cx).value().to_string();

        match kind.validate(&value) {
            Ok(normalized) => {
                let path = kind.path(&project);
                if let Err(error) = std::fs::write(&path, normalized) {
                    if let Some(editor) = self.data_editor.as_mut() {
                        editor.error = Some(SharedString::from(format!("Could not save: {error}")));
                    }
                    cx.notify();
                    return;
                }
                self.data_editor = None;
                self.refresh_sidecar_presence();
                self.reload_subtitles_from_disk(cx);
                self.reload_preview(cx);
            }
            Err(error) => {
                if let Some(editor) = self.data_editor.as_mut() {
                    editor.error = Some(SharedString::from(error));
                }
            }
        }
        cx.notify();
    }

    pub fn reveal_project(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = &self.path {
            crate::system::desktop::show_capture_in_folder(cx, path);
        }
        cx.notify();
    }

    pub fn prepare_project_popover(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.path.as_deref() {
            let name = model::project_display_name(path);
            self.rename_field.update(cx, |field, cx| {
                field.set_value(&name);
                cx.notify();
            });
        }
        self.rename_error = None;
        self.path_copied_at = None;
        cx.notify();
    }

    pub fn copy_project_path(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.as_ref() else {
            return;
        };
        crate::system::clipboard::ClipboardService::write_text(
            cx,
            path.to_string_lossy().to_string(),
        );
        self.path_copied_at = Some(cx.background_executor().now());
        cx.notify();
    }

    pub fn path_recently_copied(&self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        self.path_copied_at.is_some_and(|at| {
            now.saturating_duration_since(at) < Duration::from_millis(COPY_FEEDBACK_MS)
        })
    }

    pub fn rename_project(&mut self, value: &str, _window: &mut Window, cx: &mut Context<Self>) {
        if self.is_exporting {
            crate::windows::toast::Toast::show(
                cx,
                "Cannot rename recording",
                "Wait for the video export to finish before renaming the recording.",
            );
            return;
        }
        let Some(old_path) = self.path.clone() else {
            return;
        };
        if value.trim().is_empty() || model::project_display_name(&old_path) == value.trim() {
            return;
        }
        self.source = None;
        let new_project = match project::rename_project(&old_path, value) {
            Ok(path) => path,
            Err(error) => {
                self.load_preview(cx);
                self.rename_error = Some(SharedString::from(error.to_string()));
                cx.notify();
                return;
            }
        };
        let old_project = project::project_folder(&old_path).unwrap_or_else(|| old_path.clone());
        let new_path = if old_path == old_project {
            new_project.clone()
        } else {
            new_project.join(old_path.file_name().unwrap_or_default())
        };
        if let Some(background) = self.state.wallpaper.background_image.as_mut() {
            *background = background.replace(
                old_project.to_string_lossy().as_ref(),
                new_project.to_string_lossy().as_ref(),
            );
        }
        crate::thumbnails::rekey(&old_path, &new_path);
        let history_update = crate::history_store::update_item_path(&old_path, &new_path);
        self.path = Some(new_path);
        self.refresh_sidecar_presence();
        if let Some(session) = &mut self.music_session {
            if let Some(path) = self.path.as_deref() {
                session.update_project(path);
            }
        }
        self.rename_error = None;
        self.persist(cx);
        self.load_preview(cx);
        cx.notify();
        match history_update {
            crate::history_store::UpdatePathOutcome::Updated
            | crate::history_store::UpdatePathOutcome::Untracked => {}
            crate::history_store::UpdatePathOutcome::UpdatedWithBackupWarning(path) => {
                crate::windows::toast::Toast::show(
                    cx,
                    "History recovery copy remains",
                    format!("The recording was renamed, but the recovery copy remains at {path}"),
                );
            }
            crate::history_store::UpdatePathOutcome::HistoryUnavailable(error)
            | crate::history_store::UpdatePathOutcome::PersistenceFailed(error) => {
                crate::windows::toast::Toast::show(
                    cx,
                    "History update failed",
                    format!(
                        "The recording was renamed, but history may still reference its previous path: {error}"
                    ),
                );
            }
        }
    }

    pub fn set_sidebar_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.sidebar_width = width.clamp(
            crate::ui::chrome::VIDEO_SIDEBAR_MIN,
            crate::ui::chrome::VIDEO_SIDEBAR_MAX,
        );
        cx.notify();
    }

    pub fn begin_sidebar_resize(&mut self, x: f32, cx: &mut Context<Self>) {
        self.sidebar_resize = Some((x, self.sidebar_width));
        cx.notify();
    }

    pub fn update_sidebar_resize(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some((origin, start)) = self.sidebar_resize else {
            return;
        };
        self.set_sidebar_width(start + (origin - x), cx);
    }

    pub fn end_sidebar_resize(&mut self, cx: &mut Context<Self>) {
        self.sidebar_resize = None;
        cx.notify();
    }

    pub fn delete_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_exporting {
            crate::windows::toast::Toast::show(
                cx,
                "Cannot delete recording",
                "Wait for the video export to finish before deleting the recording.",
            );
            return;
        }
        if self.confirmation.is_some() {
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        let detail = format!(
            "Delete {}? This removes the recording and all of its assets.",
            model::project_display_name(&path)
        );
        let (confirmation, receiver) =
            Confirmation::new("Delete Video", detail, "Delete", ConfirmationTone::Danger);
        self.confirmation = Some(confirmation);
        cx.notify();
        cx.spawn_in(window, async move |entity, cx| {
            let confirmed = receiver.recv().await.unwrap_or(false);
            let _ = entity.update_in(cx, |this, window, cx| {
                this.confirmation = None;
                cx.notify();
                if !confirmed {
                    return;
                }
                if this.path.as_ref() != Some(&path) || this.is_exporting {
                    return;
                }
                finish_delete_recording(&path, window, cx);
            });
        })
        .detach();
    }

    pub fn update_cursor(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut styles::CursorStyle),
    ) {
        self.commit(cx, |state| mutate(&mut state.cursor_style));
    }

    pub fn update_camera(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut styles::CameraStyle),
    ) {
        self.commit(cx, |state| mutate(&mut state.camera_style));
    }

    pub fn update_audio(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut styles::AudioStyle),
    ) {
        self.commit(cx, |state| mutate(&mut state.audio_style));
    }

    pub fn update_keyboard(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut styles::KeyboardStyle),
    ) {
        self.commit(cx, |state| mutate(&mut state.keyboard_style));
    }

    pub fn update_subtitle(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut styles::SubtitleStyle),
    ) {
        self.commit(cx, |state| mutate(&mut state.subtitle_style));
    }

    pub fn update_wallpaper(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut styles::VideoWallpaperSettings),
    ) {
        self.commit(cx, |state| mutate(&mut state.wallpaper));
    }

    pub fn update_first_frame(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut styles::FirstFrameSettings),
    ) {
        self.commit(cx, |state| mutate(&mut state.first_frame));
    }

    pub fn update_export(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut styles::ExportSettings),
    ) {
        let before = self.state.export_settings.clone();
        mutate(&mut self.state.export_settings);
        if before.format != self.state.export_settings.format {
            styles::apply_format_defaults(&mut self.state.export_settings);
        }
        styles::normalize_export_settings(&mut self.state.export_settings);
        if self.state.export_settings == before {
            return;
        }
        self.persist(cx);
        cx.notify();
    }

    pub fn update_zoom_settings(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut styles::ZoomSettings),
    ) {
        self.commit(cx, |state| mutate(&mut state.zoom_settings));
    }
}

fn finish_delete_recording(path: &Path, window: &mut Window, cx: &mut App) {
    let (history_update_error, backup_warning) =
        match crate::history_store::delete_path(path, crate::history_store::HistoryItemType::Video)
        {
            crate::history_store::DeleteOutcome::Deleted => (None, None),
            crate::history_store::DeleteOutcome::DeletedWithBackupWarning(path) => {
                (None, Some(path))
            }
            crate::history_store::DeleteOutcome::HistoryPersistenceFailed(error) => {
                (Some(error), None)
            }
            crate::history_store::DeleteOutcome::SourceDeletionFailed
            | crate::history_store::DeleteOutcome::HistoryUnavailable
            | crate::history_store::DeleteOutcome::NotFound => {
                crate::windows::toast::Toast::show(
                    cx,
                    "Delete failed",
                    "The recording could not be deleted",
                );
                return;
            }
        };
    let notify = crate::state::state(cx)
        .config
        .get()
        .general
        .show_deletion_notifications;
    window.remove_window();
    registry::forget(RegistryKind::VideoEditor, cx);
    if let Some(path) = backup_warning {
        crate::windows::toast::Toast::show(
            cx,
            "History recovery copy remains",
            format!("Could not remove the saved recovery copy at {path}"),
        );
    } else if let Some(error) = history_update_error {
        crate::windows::toast::Toast::show(
            cx,
            "History update failed",
            format!(
                "The recording was deleted, but its history entry may return after restart: {error}"
            ),
        );
    } else if notify {
        cx.defer(|cx| {
            crate::windows::toast::Toast::show(
                cx,
                "Video deleted",
                "The video has been permanently deleted",
            );
        });
    }
}
