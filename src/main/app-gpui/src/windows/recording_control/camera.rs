#[cfg(all(windows, not(test)))]
use super::platform::{ensure_toolbar_on_top, ensure_toolbar_on_top_async};
use super::*;

impl RecordingControl {
    pub(super) fn persist_pre_recording_preference(
        &self,
        preference: RecordingPreference,
        cx: &mut App,
    ) {
        if self.mode != Mode::PreRecording {
            return;
        }
        let config = crate::state::state(cx).config;
        if self.preference_scope == PreferenceScope::AllInOne
            && !config.get().all_in_one.remember_choices
        {
            return;
        }
        config.update(|config| match (self.preference_scope, preference) {
            (PreferenceScope::Global, RecordingPreference::SystemAudio(enabled)) => {
                config.recording.system_audio = enabled;
            }
            (PreferenceScope::Global, RecordingPreference::Microphone(enabled)) => {
                config.recording.mic_enabled = enabled;
            }
            (PreferenceScope::Global, RecordingPreference::Camera(enabled)) => {
                config.recording.camera.enabled = enabled;
            }
            (PreferenceScope::AllInOne, RecordingPreference::SystemAudio(enabled)) => {
                config.all_in_one.recording.system_audio = enabled;
            }
            (PreferenceScope::AllInOne, RecordingPreference::Microphone(enabled)) => {
                config.all_in_one.recording.mic_enabled = enabled;
            }
            (PreferenceScope::AllInOne, RecordingPreference::Camera(enabled)) => {
                config.all_in_one.recording.camera_enabled = enabled;
            }
        });
        cx.defer(crate::video::instant_replay::sync_config);
    }

    /// AGENTS documents that the microphone, system-sound and camera toggles
    /// stay live while a recording runs, so they are applied through the
    /// recorder's setters instead of being frozen at start.
    pub(crate) fn set_system_audio(&mut self, enabled: bool, cx: &mut Context<Self>) -> bool {
        #[cfg(target_os = "macos")]
        if self.camera_protection_pending {
            return false;
        }
        if self.mode == Mode::Recording {
            #[cfg(target_os = "macos")]
            return self.request_system_audio(enabled, cx);

            #[cfg(not(target_os = "macos"))]
            let result = recorder::set_system_audio(&crate::state::state(cx).daemon, enabled);
            #[cfg(not(target_os = "macos"))]
            if let Err(error) = result {
                report_toggle_failure(cx, &error);
                return false;
            }
        }
        self.system_audio = enabled;
        self.persist_pre_recording_preference(RecordingPreference::SystemAudio(enabled), cx);
        cx.notify();
        true
    }

    #[cfg(target_os = "macos")]
    fn request_system_audio(&mut self, enabled: bool, cx: &mut Context<Self>) -> bool {
        if self.system_audio_pending {
            return false;
        }
        let daemon = crate::state::state(cx).daemon;
        let wait = match daemon.screen_recorder().begin_system_audio(enabled) {
            Ok(wait) => wait,
            Err(error) => {
                report_toggle_failure(cx, &error);
                return false;
            }
        };
        self.system_audio_pending = true;
        self.await_recording_setting(
            wait,
            move |this, accepted, _| {
                this.system_audio_pending = false;
                if accepted {
                    this.system_audio = enabled;
                }
            },
            cx,
        );
        true
    }

    #[cfg(target_os = "macos")]
    pub(super) fn await_recording_setting(
        &mut self,
        wait: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
        complete: impl FnOnce(&mut Self, bool, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let generation = self.recording_error_generation;
        let mode = self.mode;
        cx.spawn(async move |entity, cx| {
            let result = smol::unblock(wait).await;
            let _ = entity.update(cx, |this, cx| {
                if this.recording_error_generation != generation || this.mode != mode {
                    return;
                }
                complete(this, result.is_ok(), cx);
                if let Err(error) = result {
                    report_toggle_failure(cx, &error);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn set_microphone(
        &mut self,
        enabled: bool,
        device_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        #[cfg(target_os = "macos")]
        if self.microphone_pending || self.camera_protection_pending {
            return false;
        }
        if enabled
            && !crate::system::permissions::ensure_access(
                crate::system::permissions::Device::Microphone,
                cx,
            )
        {
            return false;
        }
        if self.mode == Mode::Recording {
            let service = crate::state::state(cx);
            #[cfg(target_os = "macos")]
            {
                let request = poratake_daemon_common::contract::ScreenRecorderMicrophoneRequest {
                    enabled,
                    device_id: device_id.clone(),
                    device_name: None,
                };
                let wait = match service.daemon.screen_recorder().begin_microphone(request) {
                    Ok(wait) => wait,
                    Err(error) => {
                        report_toggle_failure(cx, &error);
                        return false;
                    }
                };
                self.microphone_pending = true;
                self.await_recording_setting(
                    wait,
                    move |this, accepted, _| {
                        this.microphone_pending = false;
                        if accepted {
                            this.microphone = enabled;
                            this.selected_mic_id = device_id;
                        }
                    },
                    cx,
                );
                return true;
            }
            #[cfg(not(target_os = "macos"))]
            if let Err(error) =
                recorder::set_microphone(&service.daemon, enabled, device_id.as_deref())
            {
                report_toggle_failure(cx, &error);
                return false;
            }
        }
        self.microphone = enabled;
        self.selected_mic_id = device_id;
        self.persist_pre_recording_preference(RecordingPreference::Microphone(enabled), cx);
        cx.notify();
        true
    }

    pub(super) fn is_direct_recording(&self) -> bool {
        self.mode == Mode::Recording
            && self
                .project
                .as_deref()
                .is_some_and(|output| !crate::video::project::is_project(output))
    }

    pub(crate) fn set_camera(&mut self, enabled: bool, cx: &mut Context<Self>) -> bool {
        #[cfg(target_os = "macos")]
        if self.camera_pending || self.camera_protection_pending {
            return false;
        }
        if enabled && self.is_direct_recording() {
            crate::windows::toast::Toast::show(
                cx,
                "Camera unavailable",
                "This recording is a single video file. Turn the camera on before you start to record it as a Studio project.",
            );
            return false;
        }
        if enabled
            && !crate::system::permissions::ensure_access(
                crate::system::permissions::Device::Camera,
                cx,
            )
        {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            if self.mode == Mode::Recording {
                return self.request_recording_camera(enabled, cx);
            }
            if enabled {
                return self.request_pre_recording_camera(None, cx);
            }
            if self.camera_preview_visible {
                self.request_pre_recording_camera_off(cx);
                return true;
            }
        }
        #[cfg(not(target_os = "macos"))]
        if enabled {
            if let Err(error) = self.show_camera_preview(cx) {
                report_toggle_failure(cx, &error);
                return false;
            }
        }
        #[cfg(not(target_os = "macos"))]
        if self.mode == Mode::Recording {
            let result = recorder::set_camera(&crate::state::state(cx).daemon, enabled);
            if let Err(error) = result {
                if enabled {
                    self.hide_camera_preview(cx);
                }
                report_toggle_failure(cx, &error);
                return false;
            }
        }
        if !enabled {
            self.hide_camera_preview(cx);
        }
        self.camera = enabled;
        self.persist_pre_recording_preference(RecordingPreference::Camera(enabled), cx);
        cx.notify();
        true
    }

    #[cfg(target_os = "macos")]
    fn request_pre_recording_camera_off(&mut self, cx: &mut Context<Self>) {
        let response = crate::intents::begin_recording_camera_hide(cx);
        self.camera_pending = true;
        let generation = self.recording_error_generation;
        cx.spawn(async move |entity, cx| {
            let Ok(result) = response.recv().await else {
                return;
            };
            let _ = entity.update(cx, |this, cx| {
                if this.recording_error_generation != generation || this.mode != Mode::PreRecording
                {
                    return;
                }
                crate::intents::forget_recording_camera_hide(cx);
                if let Err(error) = result {
                    report_toggle_failure(cx, &anyhow::anyhow!(error));
                } else {
                    this.detach_camera_preview();
                    this.camera = false;
                    this.persist_pre_recording_preference(RecordingPreference::Camera(false), cx);
                }
                this.camera_pending = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    pub(super) fn request_pre_recording_camera(
        &mut self,
        selection: Option<(Option<String>, Option<String>)>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.camera_pending || self.camera_protection_pending {
            return false;
        }
        let had_preview = self.camera_preview_visible;
        let rect = self.rect;
        let mut request = self.prepare_camera_preview(cx);
        if let Some((id, name)) = &selection {
            request.device_id = id.clone();
            request.device_name = name.clone();
        }
        self.request_camera_preview(
            request,
            move |this, shown, cx| {
                this.camera_pending = false;
                if !shown {
                    if !had_preview {
                        this.hide_camera_preview(cx);
                        this.camera = false;
                        this.persist_pre_recording_preference(
                            RecordingPreference::Camera(false),
                            cx,
                        );
                    }
                    return;
                }
                this.camera = true;
                this.persist_pre_recording_preference(RecordingPreference::Camera(true), cx);
                if let Some((id, name)) = selection {
                    this.selected_camera_id = id.clone();
                    crate::state::state(cx).config.update(move |config| {
                        config.recording.camera.selected_device_id = id;
                        config.recording.camera.selected_device_name = name;
                    });
                }
                if this.rect != rect {
                    this.reposition_camera_preview(cx);
                }
            },
            cx,
        )
    }

    #[cfg(target_os = "macos")]
    fn request_recording_camera(&mut self, enabled: bool, cx: &mut Context<Self>) -> bool {
        if enabled && self.camera && self.camera_preview_visible {
            let request = self.prepare_camera_preview(cx);
            return self.request_camera_preview(
                request,
                |this, _, _| this.camera_pending = false,
                cx,
            );
        }
        if !enabled || self.camera_preview_visible {
            return self.send_recording_camera(enabled, cx);
        }

        let request = self.prepare_camera_preview(cx);
        self.request_camera_preview(
            request,
            |this, shown, cx| {
                if !shown
                    || !matches!(
                        recorder::state(),
                        recorder::RecorderState::Recording | recorder::RecorderState::Paused
                    )
                {
                    this.hide_camera_preview(cx);
                    return;
                }
                if !this.send_recording_camera(true, cx) {
                    this.hide_camera_preview(cx);
                }
            },
            cx,
        )
    }

    #[cfg(target_os = "macos")]
    fn request_camera_preview(
        &mut self,
        request: CameraPreviewRequest,
        complete: impl FnOnce(&mut Self, bool, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> bool {
        let daemon = crate::state::state(cx).daemon;
        let had_preview = self.camera_preview_visible;
        let wait = match daemon.camera_preview().begin_show(&request) {
            Ok(wait) => wait,
            Err(error) => {
                if !had_preview {
                    self.camera_preview_subscription = None;
                }
                report_toggle_failure(cx, &error);
                return false;
            }
        };
        self.camera_pending = true;
        self.camera_preview_visible = true;
        self.await_recording_setting(wait, complete, cx);
        true
    }

    #[cfg(target_os = "macos")]
    fn send_recording_camera(&mut self, enabled: bool, cx: &mut Context<Self>) -> bool {
        let daemon = crate::state::state(cx).daemon;
        let wait = match daemon.screen_recorder().begin_camera(enabled) {
            Ok(wait) => wait,
            Err(error) => {
                report_toggle_failure(cx, &error);
                return false;
            }
        };
        self.camera_pending = true;
        self.await_recording_setting(
            wait,
            move |this, accepted, cx| {
                if accepted {
                    this.camera = enabled;
                }
                if this.camera {
                    this.camera_pending = false;
                } else {
                    this.hide_camera_preview(cx);
                }
            },
            cx,
        );
        true
    }

    pub(super) fn show_camera_preview(&mut self, cx: &mut App) -> anyhow::Result<()> {
        let daemon = crate::state::state(cx).daemon;
        let request = self.prepare_camera_preview(cx);
        if let Err(error) = daemon.camera_preview().show(&request) {
            self.camera_preview_subscription = None;
            return Err(error);
        }
        self.camera_preview_visible = true;
        #[cfg(all(windows, not(test)))]
        ensure_toolbar_on_top();
        Ok(())
    }

    fn prepare_camera_preview(&mut self, cx: &App) -> CameraPreviewRequest {
        let service = crate::state::state(cx);
        let camera = service.config.get().recording.camera;
        let saved_position = *self.camera_preview_position.lock();
        let (x, y) = saved_position
            .or_else(|| {
                camera
                    .position
                    .map(|position| (position.x as i32, position.y as i32))
            })
            .unwrap_or_else(|| camera_preview_position(self.rect));
        let device_name = self
            .selected_camera_id
            .as_ref()
            .and_then(|id| {
                self.devices
                    .cameras
                    .iter()
                    .find(|device| &device.id == id)
                    .map(|device| device.label.clone())
            })
            .or(camera.selected_device_name.clone());
        let request = CameraPreviewRequest {
            device_id: self
                .selected_camera_id
                .clone()
                .or(camera.selected_device_id),
            device_name,
            resolution: Some(camera.resolution),
            flipped: Some(camera.flipped),
            x: Some(x),
            y: Some(y),
        };
        let position = self.camera_preview_position.clone();
        self.camera_preview_subscription =
            Some(service.daemon.subscribe(Arc::new(move |event, data| {
                if event != "camera-preview:position-changed" {
                    return;
                }
                let Some((x, y)) = data
                    .get("x")
                    .and_then(serde_json::Value::as_i64)
                    .and_then(|x| i32::try_from(x).ok())
                    .zip(
                        data.get("y")
                            .and_then(serde_json::Value::as_i64)
                            .and_then(|y| i32::try_from(y).ok()),
                    )
                else {
                    return;
                };
                *position.lock() = Some((x, y));
                #[cfg(all(windows, not(test)))]
                ensure_toolbar_on_top_async();
            })));
        request
    }

    pub(super) fn detach_camera_preview(&mut self) -> bool {
        if !self.camera_preview_visible {
            #[cfg(target_os = "macos")]
            {
                self.camera_pending = false;
            }
            return false;
        }
        self.camera_preview_visible = false;
        self.camera_preview_subscription = None;
        let position = if self.mode == Mode::Recording {
            *self.camera_preview_position.lock()
        } else {
            None
        };
        self.camera_preview_position = Arc::new(parking_lot::Mutex::new(position));
        true
    }

    pub(super) fn hide_camera_preview(&mut self, _cx: &mut Context<Self>) {
        if self.detach_camera_preview() {
            #[cfg(target_os = "macos")]
            self.hide_macos_camera_preview(_cx);
            #[cfg(not(target_os = "macos"))]
            if let Err(error) = crate::state::state(_cx).daemon.camera_preview().hide() {
                eprintln!("[recorder] camera-preview hide failed: {error}");
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn hide_macos_camera_preview(&mut self, cx: &mut Context<Self>) {
        if self.mode != Mode::Recording {
            return;
        }
        let daemon = crate::state::state(cx).daemon;
        if !daemon.is_running() {
            self.camera_pending = false;
            return;
        }
        match daemon.camera_preview().begin_hide() {
            Ok(wait) => {
                self.await_recording_setting(wait, |this, _, _| this.camera_pending = false, cx)
            }
            Err(error) => {
                self.camera_pending = false;
                eprintln!("[recorder] camera-preview hide failed: {error}");
            }
        }
    }

    pub(super) fn reposition_camera_preview(&self, cx: &mut App) {
        #[cfg(target_os = "macos")]
        if self.camera_pending {
            return;
        }
        if !self.camera_preview_visible {
            return;
        }
        let (x, y) = camera_preview_position(self.rect);
        let request = CameraPreviewUpdateRequest {
            x: Some(x),
            y: Some(y),
            ..Default::default()
        };
        let daemon = crate::state::state(cx).daemon;
        #[cfg(target_os = "macos")]
        match daemon.camera_preview().begin_update(&request) {
            Ok(wait) => smol::spawn(async move {
                if let Err(error) = smol::unblock(wait).await {
                    eprintln!("[recorder] camera-preview update failed: {error}");
                }
            })
            .detach(),
            Err(error) => eprintln!("[recorder] camera-preview update failed: {error}"),
        }
        #[cfg(not(target_os = "macos"))]
        match daemon.camera_preview().update(&request) {
            Ok(()) => {
                *self.camera_preview_position.lock() = Some((x, y));
                #[cfg(all(windows, not(test)))]
                ensure_toolbar_on_top();
            }
            Err(error) => eprintln!("[recorder] camera-preview update failed: {error}"),
        }
    }
}
