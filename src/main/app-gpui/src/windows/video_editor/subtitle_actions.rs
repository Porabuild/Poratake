use super::media::{first_frame_duration, subtitle_summary};
use super::*;

impl VideoEditorWindow {
    pub fn has_subtitles(&self) -> bool {
        self.subtitle_count > 0
    }

    pub fn subtitle_count(&self) -> usize {
        self.subtitle_count
    }

    pub fn is_transcribing(&self) -> bool {
        matches!(
            self.transcription,
            TranscriptionStatus::Downloading(_) | TranscriptionStatus::Generating(_)
        )
    }

    pub fn transcription_label(&self) -> String {
        match &self.transcription {
            TranscriptionStatus::Downloading(percent) => {
                format!("Downloading model ({percent}%)")
            }
            TranscriptionStatus::Generating(percent) => format!("Generating ({percent}%)"),
            TranscriptionStatus::Idle | TranscriptionStatus::Failed(_) => {
                "Generate Subtitles".to_string()
            }
        }
    }

    pub fn transcription_error(&self) -> Option<&str> {
        match &self.transcription {
            TranscriptionStatus::Failed(error) => Some(error),
            _ => None,
        }
    }

    pub fn transcription_model(&self) -> &str {
        &self.transcription_model
    }

    pub fn set_transcription_model(&mut self, model: String, cx: &mut Context<Self>) {
        if self.is_transcribing() {
            return;
        }
        self.transcription_model = model;
        self.transcription = TranscriptionStatus::Idle;
        cx.notify();
    }

    pub(super) fn sync_subtitle_summary(&mut self) {
        self.subtitle_count = self
            .subtitles
            .as_ref()
            .map(|data| data.segments.len())
            .unwrap_or(0);
        self.subtitle_summary = self
            .subtitles
            .as_ref()
            .map(|data| SharedString::from(subtitle_summary(data)));
    }

    pub(super) fn reload_subtitles_from_disk(&mut self, cx: &mut Context<Self>) {
        self.subtitles = self
            .path
            .as_deref()
            .and_then(crate::video::sidecars::load_subtitle);
        self.subtitle_saved_generation = self.subtitle_save_generation;
        self.sync_subtitle_summary();
        self.subtitle_editor.sync(self.subtitles.as_ref(), true, cx);
    }

    pub(super) fn persist_subtitles(&mut self, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        self.subtitle_save_generation = self.subtitle_save_generation.wrapping_add(1);
        let generation = self.subtitle_save_generation;
        cx.spawn(async move |entity, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            let _ = entity.update(cx, |this, _cx| {
                if this.subtitle_save_generation != generation {
                    return;
                }
                let Some(path) = this.path.as_deref() else {
                    return;
                };
                if let Some(subtitles) = this.subtitles.as_ref() {
                    if crate::video::sidecars::save_subtitle(path, subtitles).is_ok() {
                        this.subtitle_saved_generation = generation;
                    }
                } else {
                    crate::video::transcription::delete(path);
                    this.subtitle_saved_generation = generation;
                }
            });
        })
        .detach();
    }

    pub(super) fn commit_subtitles(
        &mut self,
        force_fields: bool,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut crate::video::sidecars::SubtitleData) -> bool,
    ) {
        let before_subtitles = self.subtitles.clone();
        let before_state = self.state.clone();
        let mut next = self
            .subtitles
            .clone()
            .unwrap_or_else(subtitle_editor::manual_subtitle_data);
        if !mutate(&mut next) {
            return;
        }
        if self.history.len() >= UNDO_HISTORY_LIMIT {
            self.history.remove(0);
        }
        self.history.push(UndoEntry {
            state: before_state,
            subtitles: before_subtitles,
        });
        self.future.clear();
        self.subtitles = Some(next);
        self.sync_subtitle_summary();
        self.subtitle_editor
            .sync(self.subtitles.as_ref(), force_fields, cx);
        self.persist_subtitles(cx);
        self.sync_preview_state(cx);
        cx.notify();
    }

    pub fn add_subtitle_cue(&mut self, cx: &mut Context<Self>) {
        let first_frame_duration = first_frame_duration(&self.state);
        let start =
            subtitle_editor::current_video_time(&self.state, self.playhead, first_frame_duration);
        self.commit_subtitles(true, cx, move |data| {
            subtitle_editor::add_cue(data, start, subtitle_editor::DEFAULT_NEW_CUE_DURATION);
            true
        });
    }

    pub fn set_subtitle_cue_start(&mut self, index: usize, value: &str, cx: &mut Context<Self>) {
        self.update_subtitle_cue_bound(index, value, true, cx);
    }

    pub fn set_subtitle_cue_end(&mut self, index: usize, value: &str, cx: &mut Context<Self>) {
        self.update_subtitle_cue_bound(index, value, false, cx);
    }

    fn update_subtitle_cue_bound(
        &mut self,
        index: usize,
        value: &str,
        is_start: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(parsed) = crate::video::sidecars::parse_caption_timestamp(value) else {
            return;
        };
        let mut sibling_changed = false;
        self.commit_subtitles(false, cx, |data| {
            let prev_sibling =
                data.segments
                    .get(index)
                    .map(|segment| if is_start { segment.end } else { segment.start });
            let changed = if is_start {
                subtitle_editor::update_cue_start(data, index, parsed)
            } else {
                subtitle_editor::update_cue_end(data, index, parsed)
            };
            sibling_changed = changed
                && prev_sibling.is_some_and(|prev| {
                    data.segments.get(index).is_some_and(|segment| {
                        let next = if is_start { segment.end } else { segment.start };
                        (next - prev).abs() >= 0.0005
                    })
                });
            changed
        });
        if sibling_changed {
            self.subtitle_editor.sync_cue_bounds(
                index,
                !is_start,
                is_start,
                self.subtitles.as_ref(),
                cx,
            );
        }
    }

    pub fn set_subtitle_cue_text(&mut self, index: usize, text: String, cx: &mut Context<Self>) {
        self.commit_subtitles(false, cx, move |data| {
            subtitle_editor::update_cue_text(data, index, text)
        });
    }

    pub fn split_subtitle_cue(&mut self, index: usize, cx: &mut Context<Self>) {
        self.commit_subtitles(true, cx, move |data| {
            subtitle_editor::split_cue(data, index)
        });
    }

    pub fn merge_subtitle_cue(&mut self, index: usize, cx: &mut Context<Self>) {
        self.commit_subtitles(true, cx, move |data| {
            subtitle_editor::merge_cue_with_next(data, index)
        });
    }

    pub fn delete_subtitle_cue(&mut self, index: usize, cx: &mut Context<Self>) {
        self.commit_subtitles(true, cx, move |data| {
            subtitle_editor::delete_cue(data, index)
        });
    }

    pub fn seek_to_subtitle_cue(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(cue) = self
            .subtitles
            .as_ref()
            .and_then(|data| data.segments.get(index))
        else {
            return;
        };
        let target = subtitle_editor::timeline_time_for_cue(
            &self.state,
            first_frame_duration(&self.state),
            cue.start,
        );
        self.set_playhead(target, cx);
    }

    pub fn export_subtitles_to_path(
        &self,
        format: subtitle_editor::SubtitleExportFormat,
        destination: &Path,
    ) -> Result<(), String> {
        let Some(data) = self
            .subtitles
            .as_ref()
            .map(|data| {
                subtitle_editor::timeline_cues(
                    data,
                    &self.state,
                    first_frame_duration(&self.state),
                    format,
                )
            })
            .filter(|data| !data.segments.is_empty())
        else {
            return Err("No subtitles to export".to_string());
        };
        if let Some(transcription_format) = format.transcription_format() {
            return crate::video::transcription::export_subtitles_file(
                &data.segments,
                destination,
                transcription_format,
            );
        }
        let content = format.serialize(&data);
        if let Some(parent) = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("Could not create directory: {error}"))?;
        }
        crate::util::atomic_file::write(destination, content.as_bytes())
            .map_err(|error| format!("Could not write {}: {error}", destination.display()))
    }

    pub fn export_subtitles(
        &mut self,
        format: subtitle_editor::SubtitleExportFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.has_subtitles() || self.is_file_dialog_open {
            return;
        }
        let stem = self
            .path
            .as_deref()
            .map(model::project_display_name)
            .unwrap_or_else(|| "subtitles".to_string());
        let file_name = format!("{stem}.{}", format.extension());
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_title(format!("Export {}", format.label()))
            .add_filter(format.filter_name(), &[format.extension()])
            .set_file_name(&file_name)
            .set_parent(window);
        if let Some(directory) = self
            .path
            .as_deref()
            .and_then(|path| path.parent())
            .filter(|dir| dir.is_dir())
        {
            dialog = dialog.set_directory(directory);
        }
        self.save_file_dialog(dialog, cx, move |this, destination, cx| {
            match this.export_subtitles_to_path(format, &destination) {
                Ok(()) => crate::windows::toast::Toast::show(
                    cx,
                    format!("Exported {}", format.label()),
                    destination.display().to_string(),
                ),
                Err(error) => crate::windows::toast::Toast::show(cx, "Export failed", error),
            }
        });
    }

    pub(super) fn refresh_subtitle_count(&mut self) {
        self.refresh_sidecar_presence();
        let subtitle = self
            .path
            .as_deref()
            .and_then(crate::video::sidecars::load_subtitle);
        if self.subtitle_save_generation == self.subtitle_saved_generation {
            self.subtitles = subtitle;
        }
        self.sync_subtitle_summary();
        self.cursor_summary = Some(SharedString::from(
            match self
                .path
                .as_deref()
                .and_then(crate::video::sidecars::load_cursor)
            {
                Some(data) => format!(
                    "{} events, {:.1}s duration",
                    data.events.len(),
                    data.meta.duration
                ),
                None => "Edit or replace cursor movement data".to_string(),
            },
        ));
    }

    pub fn cursor_summary(&self) -> Option<SharedString> {
        self.cursor_summary.clone()
    }

    pub fn subtitle_summary(&self) -> Option<SharedString> {
        self.subtitle_summary.clone()
    }

    pub fn generate_subtitles(&mut self, cx: &mut Context<Self>) {
        if self.is_transcribing() {
            return;
        }
        let Some(project) = self.path.clone() else {
            return;
        };
        if !crate::video::transcription::is_binary_available() {
            crate::windows::toast::Toast::show(
                cx,
                "Whisper not installed",
                "The transcription engine is not bundled with this build.",
            );
            return;
        }

        let model = self.transcription_model.clone();
        let prompt = self.prompt_field.read(cx).value().trim().to_string();
        let cancel = Arc::new(crate::video::transcription::CancelSignal::new());
        self.transcription_prompt = prompt.clone();
        self.transcription_cancel = Some(cancel.clone());
        self.transcription = TranscriptionStatus::Generating(0);
        cx.notify();

        let worker_cancel = cancel.clone();
        cx.spawn(async move |entity, cx| {
            let (tx, rx) = smol::channel::unbounded::<TranscriptionEvent>();
            let work = cx.background_executor().spawn(async move {
                let download_tx = tx.clone();
                if let Err(error) = crate::video::transcription::download_model_cancellable(
                    &model,
                    &worker_cancel,
                    |percent| {
                        let _ = download_tx.try_send(TranscriptionEvent::Download(percent));
                    },
                ) {
                    let _ = tx.try_send(TranscriptionEvent::Finished(Err(error)));
                    return;
                }
                let generate_tx = tx.clone();
                let result = crate::video::transcription::transcribe_cancellable(
                    &project,
                    &crate::video::transcription::Options {
                        model,
                        prompt: if prompt.is_empty() {
                            None
                        } else {
                            Some(prompt)
                        },
                        ..crate::video::transcription::Options::default()
                    },
                    &worker_cancel,
                    |percent| {
                        let _ = generate_tx.try_send(TranscriptionEvent::Generate(percent));
                    },
                );
                let _ = tx.try_send(TranscriptionEvent::Finished(
                    result.map(|data| data.segments.len()),
                ));
            });
            let mut saw_finished = false;
            while let Ok(event) = rx.recv().await {
                let finished = matches!(event, TranscriptionEvent::Finished(_));
                if finished {
                    saw_finished = true;
                }
                if let TranscriptionEvent::Finished(result) = &event {
                    if !cancel.is_cancelled() {
                        let (title, body) = match result {
                            Ok(count) => {
                                ("Subtitles ready", format!("{count} segments transcribed."))
                            }
                            Err(error) => ("Transcription failed", error.clone()),
                        };
                        cx.update(|cx| crate::windows::toast::Toast::show(cx, title, &body));
                    }
                }
                let applied = entity.update(cx, |this, cx| {
                    match event {
                        TranscriptionEvent::Download(percent) => {
                            this.transcription = TranscriptionStatus::Downloading(percent);
                        }
                        TranscriptionEvent::Generate(percent) => {
                            this.transcription = TranscriptionStatus::Generating(percent);
                        }
                        TranscriptionEvent::Finished(result) => {
                            this.transcription_cancel = None;
                            this.transcription = match result {
                                Ok(_) => TranscriptionStatus::Idle,
                                Err(_) if cancel.is_cancelled() => TranscriptionStatus::Idle,
                                Err(error) => TranscriptionStatus::Failed(error),
                            };
                            this.reload_subtitles_from_disk(cx);
                            this.reload_preview(cx);
                        }
                    }
                    cx.notify();
                });
                if finished || applied.is_err() {
                    break;
                }
            }
            if !saw_finished {
                cancel.cancel();
            }
            work.await;
        })
        .detach();
    }

    pub fn import_subtitles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.path.clone() else {
            return;
        };
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("Import Subtitle Data")
            .add_filter("Transcripts", &["json", "srt"])
            .set_parent(window);
        self.choose_file(dialog, cx, move |this, source, cx| {
            match crate::video::transcription::import_from(&project, &source) {
                Ok(data) => {
                    crate::windows::toast::Toast::show(
                        cx,
                        "Subtitles imported",
                        format!("{} segments loaded.", data.segments.len()),
                    );
                    this.reload_subtitles_from_disk(cx);
                    this.reload_preview(cx);
                }
                Err(error) => {
                    crate::windows::toast::Toast::show(cx, "Import failed", &error);
                }
            }
            cx.notify();
        });
    }

    pub fn delete_subtitles(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.path.clone() else {
            return;
        };
        crate::video::transcription::delete(&project);
        self.reload_subtitles_from_disk(cx);
        self.reload_preview(cx);
        cx.notify();
    }

    pub fn play_keyboard_demo(&mut self, cx: &mut Context<Self>) {
        if let Some(flag) = &self.keyboard_demo {
            flag.store(true, Ordering::Relaxed);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_check = stop.clone();
        self.keyboard_demo = Some(stop.clone());
        let kind = self.state.audio_style.keyboard_sound_type.clone();
        let (done_tx, done_rx) = smol::channel::bounded(1);
        let spawned = std::thread::Builder::new()
            .name("keyboard-demo".into())
            .spawn(move || {
                play_keyboard_demo_loop(&kind, stop);
                let _ = done_tx.try_send(());
            });
        if spawned.is_err() {
            self.keyboard_demo = None;
            cx.notify();
            return;
        }
        cx.spawn(async move |this, cx| {
            let _ = done_rx.recv().await;
            let _ = this.update(cx, |editor, cx| {
                if editor
                    .keyboard_demo
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &stop_for_check))
                {
                    editor.keyboard_demo = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub fn stop_keyboard_demo(&mut self, cx: &mut Context<Self>) {
        if let Some(flag) = self.keyboard_demo.take() {
            flag.store(true, Ordering::Relaxed);
        }
        cx.notify();
    }

    pub fn is_keyboard_demo_playing(&self) -> bool {
        self.keyboard_demo.is_some()
    }
}

fn play_keyboard_demo_loop(kind: &str, stop: Arc<AtomicBool>) {
    let started = std::time::Instant::now();
    let mut index = 1_u32;
    while started.elapsed() < Duration::from_secs(5) {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if let Some(path) = crate::video::keyboard_audio::sample_path(kind, index) {
            let _ = crate::system::sound::play_file(&path);
        }
        index = if index >= 4 { 1 } else { index + 1 };
        #[expect(clippy::disallowed_methods, reason = "paces the keyboard sound demo")]
        std::thread::sleep(Duration::from_millis(160));
    }
}
