use super::playback::PlaybackClock;
use super::*;

impl VideoEditorWindow {
    fn sync_preview_stage_status(&self, cx: &mut Context<Self>) {
        let status = self.preview_status;
        let path = self.path.clone();
        self.preview_stage.update(cx, |stage, cx| {
            stage.set_status(status, path);
            cx.notify();
        });
    }

    pub(super) fn load_preview(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let state = self.state.clone();
        let initial_max_size = Some(preview::initial_preview_decode_ceiling(
            *self.preview_viewport_physical.borrow(),
        ));
        self.invalidate_preview_frames();
        self.preview_status = PreviewStatus::Loading;
        self.sync_preview_stage_status(cx);
        self.refresh_subtitle_count();
        cx.notify();

        cx.spawn(async move |entity, cx| {
            let opening_path = path.clone();
            let opened = cx
                .background_executor()
                .spawn(async move {
                    let source = preview::Source::open_with_max_size(
                        &opening_path,
                        state,
                        initial_max_size,
                    )?;
                    let has_system_audio = source.info().has_embedded_audio.map(|embedded| {
                        embedded || project::system_audio_path(&opening_path).is_file()
                    });
                    Some((source, has_system_audio))
                })
                .await;
            let _ = entity.update(cx, |this, cx| {
                if this.path.as_ref() != Some(&path) {
                    return;
                }
                let mut refresh_audio = this.waits_for_embedded_audio_metadata(&path);
                match opened {
                    Some((source, has_system_audio)) => {
                        let info = source.info();
                        let duration = info.duration;
                        this.source_frame_rate = info.frame_rate();
                        if this.has_system_audio.is_some()
                            && this.has_system_audio != has_system_audio
                        {
                            this.preview_audio
                                .invalidate(&project::recording_video_path(&path));
                            refresh_audio = true;
                        }
                        this.has_system_audio = has_system_audio;
                        this.composition_size = Some(source.composition_size());
                        this.preview_quality = INITIAL_PREVIEW_QUALITY;
                        this.preview_fast_frames = 0;
                        this.source = Some(Arc::new(parking_lot::Mutex::new(source)));
                        this.adopt_source_duration(duration, cx);
                        this.preview_status = PreviewStatus::Ready;
                        this.sync_preview_stage_status(cx);
                        this.request_frame(cx);
                    }
                    None => {
                        this.has_system_audio = None;
                        this.preview_status = PreviewStatus::Unavailable;
                        this.sync_preview_stage_status(cx);
                    }
                }
                if refresh_audio {
                    this.request_audio_sync(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn load_desktop_wallpaper(&mut self, select: bool, cx: &mut Context<Self>) {
        if !crate::system::capabilities::is_supported(
            crate::system::capabilities::Feature::DesktopWallpaper,
        ) {
            return;
        }
        self.desktop_wallpaper_preview = Some(PreviewState::Loading);
        let previous = select.then(|| self.state.wallpaper.clone());
        let size = crate::ui::chrome::wallpaper_tile_size(
            crate::ui::chrome::VIDEO_SIDEBAR_WIDTH,
            crate::ui::chrome::VIDEO_PANEL_PAD,
        );
        let daemon = crate::state::state(cx).daemon.clone();
        cx.spawn(async move |entity, cx| {
            let wallpaper = cx
                .background_executor()
                .spawn(async move {
                    let source = background::desktop_wallpaper(&daemon)?;
                    let image = background::preview_image(&source, size);
                    Some((source, image))
                })
                .await;
            let _ = entity.update(cx, |this, cx| {
                let (source, image) = wallpaper.unzip();
                this.desktop_wallpaper_source = source;
                this.desktop_wallpaper_preview = Some(
                    image
                        .flatten()
                        .map_or(PreviewState::Failed, PreviewState::Ready),
                );
                if previous.as_ref() == Some(&this.state.wallpaper) {
                    this.select_desktop_wallpaper(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn select_desktop_wallpaper(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.desktop_wallpaper_source.clone() else {
            return;
        };
        self.update_wallpaper(cx, |wallpaper| {
            wallpaper.enabled = true;
            wallpaper.background_image = Some(source);
            wallpaper.gradient = None;
            if wallpaper.padding == 0.0 {
                wallpaper.padding = 50.0;
            }
        });
    }

    pub(super) fn invalidate_preview_frames(&mut self) {
        self.preview_frame_generation = self.preview_frame_generation.wrapping_add(1);
        if let Some(cancellation) = self.preview_frame_cancellation.take() {
            cancellation.close();
        }
    }

    pub(super) fn supersede_camera_wait(&mut self) {
        if let Some(wait) = self.preview_camera_wait.take() {
            wait.close();
        }
    }

    pub(super) fn sync_decoder_playback_state(&self) {
        let active = self.is_playing && !self.preview_window_hidden && !self.is_scrubbing;
        self.desired_playback_active
            .store(active, std::sync::atomic::Ordering::Release);
        if let Some(mut source) = self.source.as_ref().and_then(|source| source.try_lock()) {
            source.set_playback_active(active);
        }
    }

    pub(super) fn set_preview_window_hidden(&mut self, hidden: bool, cx: &mut Context<Self>) {
        if self.preview_window_hidden == hidden {
            return;
        }
        self.preview_window_hidden = hidden;
        self.sync_decoder_playback_state();
        if hidden {
            let frame_queued = self.queued_frame.take().is_some();
            if self.compose_in_flight || frame_queued {
                self.invalidate_preview_frames();
                self.refresh_preview_on_show = true;
            }
            self.release_inactive_preview_buffers();
            if self.defer_covered_playback() {
                self.schedule_playback(cx);
            }
            return;
        }
        let refresh = std::mem::take(&mut self.refresh_preview_on_show);
        if self.is_playing {
            self.advance_playback(cx);
            self.schedule_playback(cx);
        } else if refresh {
            self.autoscroll_timeline();
            self.request_frame(cx);
            cx.notify();
        }
    }

    pub(super) fn release_inactive_preview_buffers(&mut self) {
        let paused_in_background = !self.preview_window_active
            && !self.is_playing
            && !self.is_scrubbing
            && self.gesture_snapshot.is_none();
        if self.compose_in_flight || (!self.preview_window_hidden && !paused_in_background) {
            return;
        }
        if let Some(mut source) = self.source.as_ref().and_then(|source| source.try_lock()) {
            if self.preview_window_hidden {
                source.release_buffered_frames();
            } else {
                source.park_decoders();
            }
        }
    }

    pub(super) fn on_preview_viewport_resized(
        &mut self,
        viewport: (u32, u32),
        cx: &mut Context<Self>,
    ) {
        let ceiling = preview::viewport_decode_ceiling(viewport);
        if let Some(mut source) = self.source.as_ref().and_then(|source| source.try_lock()) {
            source.set_preview_max_size(Some(ceiling));
        }
        if self.is_playing || self.is_scrubbing || self.gesture_snapshot.is_some() {
            return;
        }
        self.request_frame(cx);
    }

    pub(super) fn apply_preview_frame(
        &mut self,
        image: Arc<gpui::RenderImage>,
        cx: &mut Context<Self>,
    ) {
        let first_frame = self.preview_image.is_none();
        let next_id = image.id;
        self.preview_stage.update(cx, |stage, cx| {
            stage.set_frame(Some(image.clone()));
            cx.notify();
        });
        if let Some(previous) = self.preview_image.replace(image) {
            if previous.id != next_id {
                cx.drop_image(previous, None);
            }
        }
        self.refresh_draft_redact_preview(cx);
        if self.should_notify_window_on_frame(first_frame) {
            cx.notify();
        }
    }

    fn should_notify_window_on_frame(&self, first_frame: bool) -> bool {
        if first_frame || self.drawing_stroke.is_some() {
            return true;
        }
        self.state.ui.sidebar_open
            && self.active_tab() == SidebarTab::Zoom
            && self
                .selected_zoom_segment()
                .is_some_and(|segment| segment.target_mode.as_deref() == Some("manual"))
    }

    fn active_subtitle_cue_for_sidebar(&self) -> Option<usize> {
        if !self.state.ui.sidebar_open || self.active_tab() != SidebarTab::Subtitle {
            return None;
        }
        let video_time = subtitle_editor::current_video_time(
            &self.state,
            self.playhead,
            first_frame_duration(&self.state),
        );
        subtitle_editor::active_cue_index(self.subtitles.as_ref(), video_time)
    }

    pub(super) fn request_frame(&mut self, cx: &mut Context<Self>) {
        if self.preview_window_hidden {
            self.refresh_preview_on_show = true;
            self.release_inactive_preview_buffers();
            return;
        }
        let Some(source) = self.source.clone() else {
            return;
        };
        let time = self.preview_playhead.unwrap_or(self.playhead);
        let active_motion = self.is_playing || self.is_scrubbing || self.gesture_snapshot.is_some();
        let viewport_physical = *self.preview_viewport_physical.borrow();
        let preview_decode_ceiling = viewport_physical.map(preview::viewport_decode_ceiling);
        let max_dimensions =
            preview_max_dimensions(active_motion, self.preview_quality, viewport_physical);
        let camera_visible_in_playback = self.is_playing
            && crate::video::sidecars::editor_camera_visible_at(
                &self.state,
                time,
                first_frame_duration(&self.state),
            );
        if self.compose_in_flight || self.preview_commit_pending {
            self.queued_frame = Some(time);
            if self.is_playing && !camera_visible_in_playback {
                self.supersede_camera_wait();
            }
            return;
        }
        let (cancellation, cancelled) = smol::channel::bounded(1);
        self.preview_frame_cancellation = Some(cancellation);
        let interruptible_camera_wait = !self.is_playing
            || self.is_scrubbing
            || (camera_visible_in_playback
                && source
                    .try_lock()
                    .is_none_or(|source| source.has_camera_decoder()));
        let (camera_wait, camera_wait_superseded) = interruptible_camera_wait
            .then(|| smol::channel::bounded(1))
            .unzip();
        self.preview_camera_wait = camera_wait;
        self.compose_in_flight = true;
        self.queued_frame = None;
        let generation = self.preview_frame_generation;
        let park_after_first_preview = self.preview_image.is_none() && !active_motion;
        let release_at_end = !active_motion
            && self.preview_playhead.is_none()
            && time > 0.0
            && time >= self.total_duration();

        let surface_id = self.preview_surface_id;
        let surface_revision = self.preview_surface_revision.clone();
        let desired_playback_active = self.desired_playback_active.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |entity, cx| {
            let (composed, elapsed, decode_wait) = cx
                .background_executor()
                .spawn(async move {
                    let started = std::time::Instant::now();
                    let mut decode_wait = Duration::ZERO;
                    let mut guard = source.lock();
                    guard.set_playback_active(
                        desired_playback_active.load(std::sync::atomic::Ordering::Acquire),
                    );
                    if let Some(ceiling) = preview_decode_ceiling {
                        guard.set_preview_max_size(Some(ceiling));
                    }
                    let image = guard.compose_frame_image_measured(
                        surface_id,
                        &surface_revision,
                        time,
                        max_dimensions,
                        viewport_physical,
                        &mut decode_wait,
                        Some(&cancelled),
                        camera_wait_superseded
                            .as_ref()
                            .map(|wait| (wait, &executor)),
                    );
                    guard.set_playback_active(
                        desired_playback_active.load(std::sync::atomic::Ordering::Acquire),
                    );
                    if release_at_end && !cancelled.is_closed() {
                        guard.release_buffered_frames();
                    }
                    if park_after_first_preview
                        && !release_at_end
                        && image.is_some()
                        && !cancelled.is_closed()
                    {
                        guard.park_decoders();
                    }
                    (image, started.elapsed(), decode_wait)
                })
                .await;

            let _ = entity.update(cx, |this, cx| {
                this.compose_in_flight = false;
                this.preview_frame_cancellation = None;
                this.preview_camera_wait = None;
                if this.preview_frame_generation == generation {
                    if active_motion && composed.is_some() {
                        (this.preview_quality, this.preview_fast_frames) = adjust_preview_quality(
                            this.preview_quality,
                            this.preview_fast_frames,
                            elapsed,
                            decode_wait,
                            active_preview_budget(this.source_frame_rate),
                        );
                    } else if active_motion {
                        this.preview_fast_frames = 0;
                    }
                    #[cfg(all(feature = "parity", target_os = "macos"))]
                    if std::env::var_os("PORATAKE_NATIVE_SMOKE_VIDEO_PLAYBACK").is_some() {
                        let size = composed
                            .as_ref()
                            .map(|image| image.size(0))
                            .unwrap_or_default();
                        println!(
                            "VIDEO_SMOKE update {time:.6} {:.3} {} {}",
                            elapsed.as_secs_f64() * 1000.,
                            size.width.0,
                            size.height.0,
                        );
                    }
                    if let Some(image) = composed {
                        this.apply_preview_frame(image, cx);
                    } else if !this.is_playing {
                        cx.notify();
                    }
                }
                if this.queued_frame.take().is_some() {
                    this.request_frame(cx);
                }
                this.release_inactive_preview_buffers();
            });
        })
        .detach();
    }

    pub(super) fn sync_preview_state(&mut self, cx: &mut Context<Self>) {
        if self.defer_covered_playback() {
            self.schedule_playback(cx);
        }
        let Some(source) = self.source.clone() else {
            return;
        };
        if self.gesture_snapshot.is_none() {
            self.invalidate_preview_frames();
            self.preview_commit_pending = true;
        }
        if self.preview_state_in_flight {
            self.preview_state_queued = true;
            return;
        }
        self.preview_state_in_flight = true;
        let state = self.state.clone();
        let subtitles = self.subtitles.clone();
        cx.spawn(async move |entity, cx| {
            let composition = cx
                .background_executor()
                .spawn(async move {
                    let mut guard = source.lock();
                    guard.set_state(state);
                    guard.set_subtitle_data(subtitles);
                    guard.composition_size()
                })
                .await;
            let _ = entity.update(cx, |this, cx| {
                this.preview_state_in_flight = false;
                this.composition_size = Some(composition);
                if std::mem::take(&mut this.preview_state_queued) {
                    this.sync_preview_state(cx);
                    return;
                }
                this.preview_commit_pending = false;
                this.request_frame(cx);
            });
        })
        .detach();
    }

    pub(super) fn drive_playback(&mut self, cx: &mut Context<Self>) {
        self.playback_clock = Some(PlaybackClock {
            started: cx.background_executor().now(),
            playhead: self.playhead,
        });
        self.schedule_playback(cx);
    }

    pub(super) fn defer_covered_playback(&self) -> bool {
        self.is_playing && self.preview_window_hidden && !self.preview_audio.has_samples()
    }

    pub(super) fn schedule_playback(&mut self, cx: &mut Context<Self>) {
        self.playback_task = None;
        let Some(clock) = self.playback_clock else {
            return;
        };
        let tick = playback_tick(self.source_frame_rate);
        let covered_end = self.defer_covered_playback().then(|| self.total_duration());

        self.playback_task = Some(cx.spawn(async move |entity, cx| loop {
            let executor = cx.background_executor();
            let now = executor.now();
            let elapsed = now.saturating_duration_since(clock.started);
            let elapsed_in_tick = Duration::from_nanos_u128(elapsed.as_nanos() % tick.as_nanos());
            let delay = covered_end
                .and_then(|end| {
                    Duration::try_from_secs_f64((end - clock.position(now)).max(0.)).ok()
                })
                .unwrap_or(tick - elapsed_in_tick);
            executor.timer(delay).await;
            let advanced = entity.update(cx, |this, cx| this.advance_playback(cx));
            if !matches!(advanced, Ok(true)) {
                break;
            }
        }));
    }

    pub(super) fn advance_playback(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(clock) = self.playback_clock else {
            return false;
        };
        let prev_cue = self.active_subtitle_cue_for_sidebar();
        let total = self.total_duration();
        let next = clock.position(cx.background_executor().now());
        self.playhead = next.min(total);
        if next >= total {
            self.is_playing = false;
            self.playback_clock = None;
            self.preview_audio.pause_all();
            self.invalidate_preview_frames();
        } else {
            self.sync_audio_transport();
            if self.preview_window_hidden {
                return true;
            }
            self.autoscroll_timeline();
        }
        let next_cue = self.active_subtitle_cue_for_sidebar();
        if self.is_playing && prev_cue == next_cue {
            self.skip_next_sidebar_notify.set(true);
        }
        self.request_frame(cx);
        cx.notify();
        self.is_playing
    }

    pub fn toggle_playback(&mut self, cx: &mut Context<Self>) {
        self.invalidate_preview_frames();
        if let Some(clock) = self
            .playback_clock
            .filter(|_| self.defer_covered_playback())
        {
            self.playhead = clock
                .position(cx.background_executor().now())
                .min(self.total_duration());
        }
        self.is_playing = !self.is_playing;
        self.sync_decoder_playback_state();
        if self.is_playing {
            self.playhead = self.preview_playhead.take().unwrap_or(self.playhead);
            if self.playhead >= self.total_duration() {
                self.playhead = 0.0;
            }
            self.scrub_audio_generation += 1;
            self.sync_audio_transport();
            self.drive_playback(cx);
        } else {
            self.playback_clock = None;
            self.playback_task = None;
            self.preview_audio.pause_all();
            self.request_frame(cx);
        }
        cx.notify();
    }

    pub fn set_playhead(&mut self, time: f64, cx: &mut Context<Self>) {
        let total = self.total_duration();
        let time = time.clamp(0.0, total);
        if self.playhead != time || self.preview_playhead.is_some() {
            if self.is_scrubbing {
                self.supersede_camera_wait();
            } else {
                self.invalidate_preview_frames();
            }
        }
        self.playhead = time;
        self.preview_playhead = None;
        self.autoscroll_timeline();
        self.request_frame(cx);
        if self.is_playing {
            self.sync_audio_transport();
            self.drive_playback(cx);
        } else if self.state.ui.scrub_audio_enabled {
            self.scrub_audio_to(self.playhead - first_frame_duration(&self.state), cx);
        } else {
            self.preview_audio.stop_scrub();
        }
        cx.notify();
    }

    pub fn begin_scrub(&mut self) {
        if !std::mem::replace(&mut self.is_scrubbing, true) {
            self.sync_decoder_playback_state();
            self.invalidate_preview_frames();
        }
    }

    pub(super) fn end_scrub(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.is_scrubbing) {
            return;
        }
        self.sync_decoder_playback_state();
        self.invalidate_preview_frames();
        self.request_frame(cx);
    }

    pub(super) fn sync_audio_transport(&mut self) {
        let offset = self.playhead - first_frame_duration(&self.state);
        self.preview_audio.transport(self.is_playing, offset);
    }

    pub(super) fn scrub_audio_to(&mut self, offset: f64, cx: &mut Context<Self>) {
        if offset < 0.0 {
            self.preview_audio.stop_scrub();
            return;
        }
        self.preview_audio.scrub_to(offset);
        self.scrub_audio_generation += 1;
        let generation = self.scrub_audio_generation;
        cx.spawn(async move |entity, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let _ = entity.update(cx, |this, _| {
                if this.scrub_audio_generation == generation {
                    this.preview_audio.stop_scrub();
                }
            });
        })
        .detach();
    }

    pub(super) fn waits_for_embedded_audio_metadata(&self, project: &std::path::Path) -> bool {
        cfg!(any(target_os = "macos", target_os = "linux"))
            && self.preview_status == PreviewStatus::Loading
            && project::embedded_audio_path(project).is_some()
    }

    pub(super) fn request_audio_sync(&mut self, cx: &mut Context<Self>) {
        self.preview_audio.apply_volumes(&self.state);
        let Some(project) = self.path.clone() else {
            return;
        };
        self.audio_generation += 1;
        if self.waits_for_embedded_audio_metadata(&project) {
            return;
        }
        if !self.preview_audio.needs_rebuild(&self.state) {
            return;
        }
        let generation = self.audio_generation;
        let inputs = crate::video::preview_audio::RebuildInputs::capture(
            &project,
            &self.state,
            self.preview_audio.cache(),
            self.has_system_audio != Some(false),
        );
        let task = cx
            .background_executor()
            .spawn(async move { crate::video::preview_audio::build_stems(inputs) });
        cx.spawn(async move |entity, cx| {
            let built = task.await;
            let _ = entity.update(cx, |this, cx| {
                if this.audio_generation != generation {
                    return;
                }
                let deferred = this.defer_covered_playback();
                let offset = this.playhead - first_frame_duration(&this.state);
                this.preview_audio.install(built, &this.state, offset);
                if deferred != this.defer_covered_playback() {
                    this.advance_playback(cx);
                    this.schedule_playback(cx);
                }
            });
        })
        .detach();
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn playback_active_for_parity(&self) -> bool {
        self.is_playing
    }

    pub fn preview_image(&self) -> Option<Arc<gpui::RenderImage>> {
        self.preview_image.clone()
    }

    pub(super) fn reload_preview(&mut self, cx: &mut Context<Self>) {
        self.source = None;
        self.load_preview(cx);
    }
}
