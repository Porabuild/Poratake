use super::media::{format_export_duration, tween_progress};
use super::*;

impl VideoEditorWindow {
    pub fn start_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_exporting || self.is_file_dialog_open {
            return;
        }
        let Some(project) = self.path.clone() else {
            return;
        };
        let state = self.state.clone();
        let suggested = crate::video::export::default_output_path(&project, &state);
        let extension = styles::format_extension(&state.export_settings.format);
        let (filter_name, extensions) = styles::format_file_filter(&state.export_settings.format);
        let fallback_name = format!("export.{extension}");
        let saved_directory = PathBuf::from(
            crate::state::state(cx)
                .config
                .get()
                .save_locations
                .video
                .clone(),
        );
        let directory = match saved_directory.is_dir() {
            true => saved_directory,
            false => suggested.parent().unwrap_or(&project).to_path_buf(),
        };
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter(filter_name, extensions)
            .set_file_name(
                suggested
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(&fallback_name),
            )
            .set_directory(&directory)
            .set_parent(window);
        let config = crate::state::state(cx).config.clone();
        self.is_file_dialog_open = true;

        cx.spawn(async move |entity, cx| {
            let Some(file) = dialog.save_file().await else {
                let _ = entity.update(cx, |this, cx| {
                    this.finish_export_dialog(None, project, state, cx);
                });
                return;
            };
            let output = file.path().to_path_buf();
            let _ = entity.update(cx, |this, cx| {
                if let Some(parent) = output.parent() {
                    let parent = parent.to_string_lossy().to_string();
                    config.update(move |config| config.save_locations.video = parent);
                }
                this.finish_export_dialog(Some(output), project, state, cx);
            });
        })
        .detach();
    }

    pub(super) fn finish_export_dialog(
        &mut self,
        output: Option<PathBuf>,
        project: PathBuf,
        state: VideoEditorState,
        cx: &mut Context<Self>,
    ) {
        self.is_file_dialog_open = false;
        let Some(output) = output else {
            cx.notify();
            return;
        };
        let extension = styles::format_extension(&state.export_settings.format);
        let output = match extension != "mp4"
            && !output
                .extension()
                .is_some_and(|value| value.eq_ignore_ascii_case(extension))
        {
            true => output.with_extension(extension),
            false => output,
        };
        self.start_export_to_path(project, output, state, cx);
    }

    pub(super) fn choose_file(
        &mut self,
        dialog: rfd::AsyncFileDialog,
        cx: &mut Context<Self>,
        on_selected: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + Send + 'static,
    ) {
        if self.is_file_dialog_open {
            return;
        }
        self.is_file_dialog_open = true;
        cx.spawn(async move |entity, cx| {
            let path = dialog
                .pick_file()
                .await
                .map(|file| file.path().to_path_buf());
            let _ = entity.update(cx, move |this, cx| {
                this.is_file_dialog_open = false;
                if let Some(path) = path {
                    on_selected(this, path, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn save_file_dialog(
        &mut self,
        dialog: rfd::AsyncFileDialog,
        cx: &mut Context<Self>,
        on_selected: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + Send + 'static,
    ) {
        if self.is_file_dialog_open {
            return;
        }
        self.is_file_dialog_open = true;
        cx.spawn(async move |entity, cx| {
            let path = dialog
                .save_file()
                .await
                .map(|file| file.path().to_path_buf());
            let _ = entity.update(cx, move |this, cx| {
                this.is_file_dialog_open = false;
                if let Some(path) = path {
                    on_selected(this, path, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn start_export_to_path(
        &mut self,
        project: PathBuf,
        output: PathBuf,
        state: VideoEditorState,
        cx: &mut Context<Self>,
    ) {
        if self.is_exporting {
            return;
        }
        self.flush_pending_state();
        let music_lease = match &self.music_session {
            Some(session) => match session.lease() {
                Ok(lease) => Some(lease),
                Err(error) => {
                    crate::windows::toast::Toast::show(
                        cx,
                        "Could not export video",
                        format!("The recording's music files are in use: {error}"),
                    );
                    return;
                }
            },
            None => None,
        };
        self.is_exporting = true;
        self.export_error = None;
        self.export_completed_at = None;
        self.export_progress = 0.0;
        self.displayed_progress = 0.0;
        self.export_progress_permille = Arc::new(AtomicU32::new(0));
        self.export_cancelled = Arc::new(AtomicBool::new(false));
        self.export_started_at = Some(cx.background_executor().now());
        self.export_remaining = None;
        cx.notify();

        let progress = self.export_progress_permille.clone();
        let cancelled = self.export_cancelled.clone();
        let was_cancelled = self.export_cancelled.clone();
        let reveal = state.export_settings.open_in_finder;
        let started = cx.background_executor().now();

        self.poll_export_progress(cx);
        cx.spawn(async move |entity, cx| {
            let _music_lease = music_lease;
            let result = cx
                .background_executor()
                .spawn(async move {
                    crate::video::export::run(
                        crate::video::export::Request {
                            project,
                            output,
                            state,
                        },
                        &mut |fraction| {
                            progress.store((fraction * 1000.0) as u32, Ordering::Relaxed);
                        },
                        &|| cancelled.load(Ordering::Relaxed),
                    )
                })
                .await;

            let user_cancelled = was_cancelled.load(Ordering::Relaxed);
            let result = if result.is_err() && user_cancelled {
                Err("the export was cancelled".to_string())
            } else {
                result
            };
            let failure = match (&result, user_cancelled) {
                (Err(error), false) => Some(error.clone()),
                _ => None,
            };
            if let Ok(path) = &result {
                crate::system::notification::show(
                    "Export Complete",
                    &format!(
                        "Video exported successfully in {}",
                        format_export_duration(
                            cx.background_executor()
                                .now()
                                .saturating_duration_since(started)
                                .as_secs_f64()
                        )
                    ),
                );
                if reveal {
                    cx.update(|cx| cx.reveal_path(path));
                }
            }
            let output = result.ok();
            let _ = entity.update(cx, |this, cx| {
                this.finish_export(failure, output, cx);
            });
        })
        .detach();
    }

    pub(super) fn finish_export(
        &mut self,
        failure: Option<String>,
        output: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.is_exporting = false;
        self.export_progress = 0.0;
        self.displayed_progress = 0.0;
        self.export_started_at = None;
        self.export_remaining = None;
        self.export_error = failure.map(SharedString::from);
        if output.is_some() {
            self.export_completed_at = Some(cx.background_executor().now());
            self.schedule_export_completion_clear(cx);
        }
        if self.upload_to_cloud {
            if let Some(path) = output {
                self.upload_export(path, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn upload_export(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let config = crate::state::state(cx).config.get().cloud;
        self.cloud_upload = crate::cloud::UploadState::Uploading;
        self.uploaded_url = None;
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let uploaded = cx
                .background_executor()
                .spawn(async move { crate::cloud::upload(&config, &path) })
                .await;
            let _ = entity.update(cx, |this, cx| {
                match uploaded {
                    Ok(url) => {
                        this.cloud_upload = crate::cloud::UploadState::Success;
                        this.uploaded_url = Some(url);
                    }
                    Err(_) => {
                        this.cloud_upload = crate::cloud::UploadState::Error;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn poll_export_progress(&mut self, cx: &mut Context<Self>) {
        let progress = self.export_progress_permille.clone();
        cx.spawn(async move |entity, cx| {
            let mut last_rendered: Option<(u32, u64, Option<u64>)> = None;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let running = entity.update(cx, |this, cx| {
                    if !this.is_exporting
                        || !Arc::ptr_eq(&progress, &this.export_progress_permille)
                        || this.export_cancelled.load(Ordering::Relaxed)
                    {
                        return false;
                    }
                    this.export_progress = progress.load(Ordering::Relaxed) as f32 / 1000.0;
                    this.displayed_progress =
                        tween_progress(this.displayed_progress, this.export_progress, 100);
                    this.update_export_eta(cx);
                    let rendered = (
                        (this.displayed_progress * 1000.0).round() as u32,
                        this.export_elapsed_secs(cx),
                        this.export_remaining_secs(),
                    );
                    if last_rendered != Some(rendered) {
                        last_rendered = Some(rendered);
                        cx.notify();
                    }
                    true
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn update_export_eta(&mut self, cx: &App) {
        let Some(started) = self.export_started_at else {
            self.export_remaining = None;
            return;
        };
        if self.export_progress <= 0.05 {
            self.export_remaining = None;
            return;
        }
        let elapsed = cx
            .background_executor()
            .now()
            .saturating_duration_since(started)
            .as_secs_f64();
        let raw = (elapsed / f64::from(self.export_progress) - elapsed).max(0.0);
        self.export_remaining = Some(match self.export_remaining {
            Some(previous) => previous + 0.1 * (raw - previous),
            None => raw,
        });
    }

    pub fn export_elapsed_secs(&self, cx: &App) -> u64 {
        let now = cx.background_executor().now();
        self.export_started_at
            .map(|started| now.saturating_duration_since(started).as_secs())
            .unwrap_or(0)
    }

    pub fn export_remaining_secs(&self) -> Option<u64> {
        self.export_remaining
            .map(|remaining| remaining.round() as u64)
    }

    pub fn cancel_export(&mut self, cx: &mut Context<Self>) {
        if !self.is_exporting {
            return;
        }
        self.export_cancelled.store(true, Ordering::Relaxed);
        self.export_error = None;
        self.export_completed_at = None;
        cx.notify();
    }

    #[cfg(all(feature = "parity", any(windows, target_os = "macos")))]
    pub(crate) fn parity_export_field_bounds(
        &self,
        index: usize,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        self.export_scroll
            .bounds_for_item(index)
            .map(|bounds| bounds + self.export_scroll.offset())
    }

    #[cfg(all(feature = "parity", any(windows, target_os = "macos")))]
    pub(crate) fn begin_export_for_parity(&mut self, cx: &mut Context<Self>) {
        self.is_exporting = true;
        self.export_progress = 0.4;
        self.displayed_progress = 0.4;
        cx.notify();
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn export_to_path_for_parity(
        &mut self,
        output: PathBuf,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(project) = self.path.as_ref().map(PathBuf::from) else {
            return false;
        };
        let mut state = self.state.clone();
        state.export_settings.format = "mp4".into();
        state.export_settings.resolution = "original".into();
        state.export_settings.open_in_finder = false;
        self.start_export_to_path(project, output, state, cx);
        self.is_exporting
    }

    pub(super) fn schedule_export_completion_clear(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |entity, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(EXPORT_COMPLETION_MS))
                .await;
            let _ = entity.update(cx, |this, cx| {
                this.export_completed_at = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn is_export_complete(&self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        self.export_completed_at.is_some_and(|at| {
            now.saturating_duration_since(at) < Duration::from_millis(EXPORT_COMPLETION_MS)
        })
    }

    pub fn export_error(&self) -> Option<SharedString> {
        self.export_error.clone()
    }

    pub fn url_recently_copied(&self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        self.url_copied_at.is_some_and(|at| {
            now.saturating_duration_since(at) < Duration::from_millis(COPY_FEEDBACK_MS)
        })
    }

    pub fn set_upload_to_cloud(&mut self, value: bool, cx: &mut Context<Self>) {
        if value && !crate::cloud::is_configured(&crate::state::state(cx).config.get().cloud) {
            return;
        }
        self.upload_to_cloud = value;
        cx.notify();
    }

    pub fn cancel_cloud_upload(&mut self, cx: &mut Context<Self>) {
        self.cloud_upload = crate::cloud::UploadState::Idle;
        cx.notify();
    }

    pub fn copy_uploaded_url(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.uploaded_url.clone() else {
            return;
        };
        crate::system::clipboard::ClipboardService::write_text(cx, url);
        self.url_copied_at = Some(cx.background_executor().now());
        cx.notify();
    }

    pub fn open_uploaded_url(&mut self, cx: &mut Context<Self>) {
        if let Some(url) = &self.uploaded_url {
            crate::system::desktop::open_url(url);
        }
        cx.notify();
    }
}
