use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{App, Hsla};
use herogpui::gpui;
use parking_lot::Mutex;
use poratake_daemon_common::contract::{
    InstantReplayConfigureRequest, InstantReplaySaveRequest, InstantReplayStartRequest,
    InstantReplayStatus, INSTANT_REPLAY_ERROR_EVENT, INSTANT_REPLAY_STATE_EVENT, SYSTEM_EXIT_EVENT,
    SYSTEM_READY_EVENT,
};

use crate::config::schema::SettingsConfig;
use crate::daemon::DaemonHandle;
use crate::system::capabilities::{is_supported, Feature};
use crate::theme::color::Srgba;
use crate::theme::presets::ThemeMode;
use crate::theme::vars::{active_mode, active_theme};
use crate::windows::recording_control::video_settings::{effective_codec, supports_mkv_container};

const MAX_UNEXPECTED_EXITS: u32 = 3;

static STATE: Mutex<ReplayCoordinatorState> = Mutex::new(ReplayCoordinatorState::new());

#[derive(Clone, Debug, PartialEq, Eq)]
struct SyncedReplaySnapshot {
    pipeline_start: InstantReplayStartRequest,
    configure: InstantReplayConfigureRequest,
}

enum CoordinatorSignal {
    ResumeAfterRecording,
    RefreshUi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Starting,
    Active,
    Interrupted,
    Stopping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncAction {
    Keep,
    Start,
    Stop,
    Restart,
    Configure,
}

struct ReplayCoordinatorState {
    phase: Phase,
    saving: bool,
    held_for_recording: bool,
    unexpected_exits: u32,
    status: InstantReplayStatus,
    last_synced: Option<SyncedReplaySnapshot>,
    last_confirmed_synced: Option<SyncedReplaySnapshot>,
    configure_generation: u64,
    signal_tx: Option<smol::channel::Sender<CoordinatorSignal>>,
}

impl ReplayCoordinatorState {
    const fn new() -> Self {
        Self {
            phase: Phase::Idle,
            saving: false,
            held_for_recording: false,
            unexpected_exits: 0,
            status: InstantReplayStatus {
                active: false,
                buffered_seconds: 0.0,
                target_duration_seconds: 0,
                ram_bytes: 0,
                disk_bytes: 0,
                codec: None,
                hardware: false,
                saving: false,
            },
            last_synced: None,
            last_confirmed_synced: None,
            configure_generation: 0,
            signal_tx: None,
        }
    }

    fn enter_idle(&mut self) {
        self.phase = Phase::Idle;
        self.status = InstantReplayStatus::default();
        self.last_synced = None;
        self.last_confirmed_synced = None;
        self.configure_generation = self.configure_generation.wrapping_add(1);
    }

    fn apply_daemon_status(&mut self, status: InstantReplayStatus) {
        if !matches!(self.phase, Phase::Active | Phase::Interrupted) {
            return;
        }
        if status.active && status.buffered_seconds >= f64::from(status.target_duration_seconds) {
            self.unexpected_exits = 0;
        }
        self.phase = if status.active {
            Phase::Active
        } else {
            Phase::Interrupted
        };
        self.status = status;
    }

    fn record_unexpected_exit(&mut self) -> bool {
        self.enter_idle();
        self.unexpected_exits += 1;
        self.unexpected_exits > MAX_UNEXPECTED_EXITS
    }
}

fn next_action(
    phase: Phase,
    wanted: bool,
    synced: Option<&SyncedReplaySnapshot>,
    next: &SyncedReplaySnapshot,
) -> SyncAction {
    match (phase, wanted) {
        (Phase::Starting | Phase::Stopping, _) | (Phase::Idle, false) => SyncAction::Keep,
        (Phase::Idle, true) => SyncAction::Start,
        (Phase::Active | Phase::Interrupted, false) => SyncAction::Stop,
        (Phase::Interrupted, true) if synced == Some(next) => SyncAction::Keep,
        (Phase::Interrupted, true) => SyncAction::Restart,
        (Phase::Active, true) => match synced {
            Some(previous)
                if capture_pipeline_changed(&previous.pipeline_start, &next.pipeline_start)
                    || microphone_reset_to_default(&previous.configure, &next.configure) =>
            {
                SyncAction::Restart
            }
            Some(previous) if previous.configure == next.configure => SyncAction::Keep,
            _ => SyncAction::Configure,
        },
    }
}

struct InstantReplayWatcher {
    _daemon_subscription: crate::daemon::EventSubscription,
}

impl gpui::Global for InstantReplayWatcher {}

pub fn is_active() -> bool {
    STATE.lock().phase == Phase::Active
}

pub fn is_saving() -> bool {
    STATE.lock().saving
}

pub fn is_paused() -> bool {
    let state = STATE.lock();
    state.held_for_recording || state.phase == Phase::Interrupted
}

pub fn last_status() -> InstantReplayStatus {
    STATE.lock().status.clone()
}

pub(crate) fn color_hex(color: Hsla) -> String {
    let color = Srgba::from_hsla(color);
    format!(
        "#{:02x}{:02x}{:02x}",
        (color.r * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.g * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.b * 255.0).round().clamp(0.0, 255.0) as u8
    )
}

pub(crate) fn resolve_replay_codec(codec: &str) -> String {
    match codec {
        "h264" | "hevc" | "av1" => codec.to_string(),
        _ => "auto".to_string(),
    }
}

pub(crate) fn build_start_request(
    config: &SettingsConfig,
    supports_mkv: bool,
    dark: bool,
    accent_hex: String,
) -> InstantReplayStartRequest {
    build_start_request_with_active_window_support(
        config,
        supports_mkv,
        is_supported(Feature::InstantReplayActiveWindow),
        dark,
        accent_hex,
    )
}

fn build_start_request_with_active_window_support(
    config: &SettingsConfig,
    supports_mkv: bool,
    supports_active_window: bool,
    dark: bool,
    accent_hex: String,
) -> InstantReplayStartRequest {
    let mut recording = config.recording.clone();
    recording.normalize();
    let (output_width, output_height) =
        match poratake_daemon_common::contract::resolution_bounds(&recording.resolution) {
            Some((width, height)) => (Some(width), Some(height)),
            None => (None, None),
        };
    let bitrate_kbps = recording
        .effective_bitrate_mbps(crate::system::work_area::primary_pixel_size())
        .saturating_mul(1_000);
    let container =
        crate::video::recorder::resolved_direct_container(&recording.container, supports_mkv);
    let capture_mode = if supports_active_window {
        poratake_daemon_common::contract::normalize_replay_capture_mode(
            &recording.instant_replay.capture_mode,
        )
    } else {
        poratake_daemon_common::contract::INSTANT_REPLAY_DEFAULT_CAPTURE_MODE
    };
    let excluded_pids = (capture_mode == "active-window").then(|| vec![std::process::id()]);
    let quality_preset =
        (recording.quality_preset != "custom").then(|| recording.quality_preset.clone());
    InstantReplayStartRequest {
        display_id: None,
        capture_mode: Some(capture_mode.to_string()),
        excluded_pids,
        frame_rate: Some(recording.frame_rate.clamp(1, 240)),
        codec: Some(resolve_replay_codec(&recording.codec)),
        container: Some(container),
        quality_preset,
        bitrate_kbps: Some(bitrate_kbps),
        quality_level: None,
        output_width,
        output_height,
        include_audio: Some(recording.system_audio),
        mic_enabled: Some(recording.mic_enabled),
        mic_device_id: recording.selected_mic_id.clone(),
        mic_device_name: recording.selected_mic_name.clone(),
        capture_cursor: Some(recording.capture_cursor),
        buffer_duration_seconds: Some(recording.instant_replay.duration_seconds),
        max_ram_mb: Some(recording.instant_replay.max_ram_mb),
        disk_spill_enabled: Some(recording.instant_replay.disk_spill_enabled),
        hud_mode: Some(recording.instant_replay.hud_mode.clone()),
        hud_corner: Some(recording.instant_replay.hud_corner.clone()),
        dark: Some(dark),
        accent_color: Some(accent_hex),
    }
}

pub(crate) fn build_configure_request(
    config: &SettingsConfig,
    dark: bool,
    accent_hex: String,
) -> InstantReplayConfigureRequest {
    let mut recording = config.recording.clone();
    recording.normalize();
    InstantReplayConfigureRequest {
        buffer_duration_seconds: Some(recording.instant_replay.duration_seconds),
        max_ram_mb: Some(recording.instant_replay.max_ram_mb),
        disk_spill_enabled: Some(recording.instant_replay.disk_spill_enabled),
        hud_mode: Some(recording.instant_replay.hud_mode.clone()),
        hud_corner: Some(recording.instant_replay.hud_corner.clone()),
        dark: Some(dark),
        accent_color: Some(accent_hex),
        include_audio: Some(recording.system_audio),
        mic_enabled: Some(recording.mic_enabled),
        mic_device_id: recording.selected_mic_id.clone(),
        mic_device_name: recording.selected_mic_name.clone(),
    }
}

fn request_has_audio(request: &InstantReplayStartRequest) -> bool {
    request.include_audio.unwrap_or(true) || request.mic_enabled.unwrap_or(false)
}

fn capture_pipeline_changed(
    previous: &InstantReplayStartRequest,
    next: &InstantReplayStartRequest,
) -> bool {
    let added_audio_stream = !request_has_audio(previous) && request_has_audio(next);
    added_audio_stream
        || previous.capture_mode != next.capture_mode
        || previous.frame_rate != next.frame_rate
        || previous.codec != next.codec
        || previous.container != next.container
        || previous.quality_preset != next.quality_preset
        || previous.bitrate_kbps != next.bitrate_kbps
        || previous.output_width != next.output_width
        || previous.output_height != next.output_height
        || previous.capture_cursor != next.capture_cursor
}

fn microphone_reset_to_default(
    previous: &InstantReplayConfigureRequest,
    next: &InstantReplayConfigureRequest,
) -> bool {
    let selects_device = |request: &InstantReplayConfigureRequest| {
        request.mic_device_id.is_some() || request.mic_device_name.is_some()
    };
    selects_device(previous) && !selects_device(next)
}

fn current_theme_params(cx: &App) -> (bool, String) {
    let dark = matches!(active_mode(cx), ThemeMode::Dark);
    let accent = color_hex(active_theme(cx).accent);
    (dark, accent)
}

fn current_snapshot(cx: &App) -> (SettingsConfig, SyncedReplaySnapshot) {
    let mut config = crate::state::state(cx).config.get();
    let capabilities = crate::state::cached_recorder_capabilities(cx);
    let supports_mkv = supports_mkv_container(capabilities.as_ref());
    config.recording.codec = effective_codec(&config.recording.codec, capabilities.as_ref());
    let (dark, accent) = current_theme_params(cx);
    let pipeline_start = build_start_request(&config, supports_mkv, dark, accent.clone());
    let configure = build_configure_request(&config, dark, accent);
    (
        config,
        SyncedReplaySnapshot {
            pipeline_start,
            configure,
        },
    )
}

fn refresh_ui(cx: &mut App) {
    crate::intents::refresh_shell(cx);
    crate::windows::recording_control::video_settings::notify_recording_views_only(cx);
}

fn with_target_duration(mut status: InstantReplayStatus, fallback: u32) -> InstantReplayStatus {
    if status.target_duration_seconds == 0 {
        status.target_duration_seconds = fallback;
    }
    status
}

fn replay_enabled(cx: &App) -> bool {
    crate::state::state(cx)
        .config
        .get()
        .recording
        .instant_replay
        .enabled
}

fn set_replay_enabled(enabled: bool, cx: &App) {
    crate::state::state(cx)
        .config
        .update(|config| config.recording.instant_replay.enabled = enabled);
}

fn disable_after_error(title: &'static str, message: String, cx: &mut App) {
    if !replay_enabled(cx) {
        return;
    }
    set_replay_enabled(false, cx);
    crate::windows::toast::Toast::show(cx, title, message);
}

pub fn install_event_watcher(cx: &mut App) {
    if cx.try_global::<InstantReplayWatcher>().is_some() {
        return;
    }
    let daemon = crate::state::state(cx).daemon;
    let (event_tx, event_rx) = smol::channel::unbounded::<(String, serde_json::Value)>();
    let (signal_tx, signal_rx) = smol::channel::unbounded::<CoordinatorSignal>();
    STATE.lock().signal_tx = Some(signal_tx);

    let subscription = daemon.subscribe(Arc::new(move |event, data| {
        if matches!(
            event,
            INSTANT_REPLAY_STATE_EVENT
                | INSTANT_REPLAY_ERROR_EVENT
                | SYSTEM_EXIT_EVENT
                | SYSTEM_READY_EVENT
        ) {
            let _ = event_tx.try_send((event.to_string(), data.clone()));
        }
    }));

    cx.spawn(async move |cx| {
        while let Ok((event, data)) = event_rx.recv().await {
            cx.update(|cx| handle_daemon_event(&event, &data, cx));
        }
    })
    .detach();

    cx.spawn(async move |cx| {
        while let Ok(signal) = signal_rx.recv().await {
            cx.update(|cx| match signal {
                CoordinatorSignal::ResumeAfterRecording => sync_config(cx),
                CoordinatorSignal::RefreshUi => refresh_ui(cx),
            });
        }
    })
    .detach();

    cx.set_global(InstantReplayWatcher {
        _daemon_subscription: subscription,
    });
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReplayErrorDisposition {
    IgnoreSaveError,
    ToastNonFatal(String),
    Fatal(String),
}

fn classify_replay_error(data: &serde_json::Value) -> ReplayErrorDisposition {
    if data.get("code").and_then(serde_json::Value::as_str) == Some("SAVE_FAILED") {
        return ReplayErrorDisposition::IgnoreSaveError;
    }
    let message = data
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("Instant Replay encountered an error")
        .to_string();
    let fatal = data
        .get("fatal")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    if fatal {
        ReplayErrorDisposition::Fatal(message)
    } else {
        ReplayErrorDisposition::ToastNonFatal(message)
    }
}

fn handle_daemon_event(event: &str, data: &serde_json::Value, cx: &mut App) {
    match event {
        INSTANT_REPLAY_STATE_EVENT => {
            if let Ok(status) = serde_json::from_value::<InstantReplayStatus>(data.clone()) {
                STATE.lock().apply_daemon_status(status);
                refresh_ui(cx);
            }
        }
        INSTANT_REPLAY_ERROR_EVENT => match classify_replay_error(data) {
            ReplayErrorDisposition::IgnoreSaveError => {}
            ReplayErrorDisposition::ToastNonFatal(message) => {
                crate::windows::toast::Toast::show(cx, "Instant Replay error", message);
                refresh_ui(cx);
            }
            ReplayErrorDisposition::Fatal(message) => {
                disable_after_error("Instant Replay error", message, cx);
                sync_config(cx);
                refresh_ui(cx);
            }
        },
        SYSTEM_EXIT_EVENT => {
            let mut state = STATE.lock();
            if !matches!(state.phase, Phase::Active | Phase::Interrupted) {
                return;
            }
            let give_up = state.record_unexpected_exit();
            drop(state);
            if give_up {
                disable_after_error(
                    "Instant Replay turned off",
                    "The capture service stopped several times while Instant Replay was running."
                        .into(),
                    cx,
                );
            }
            refresh_ui(cx);
        }
        SYSTEM_READY_EVENT => sync_config(cx),
        _ => {}
    }
}

pub fn toggle(cx: &mut App) {
    if !is_supported(Feature::InstantReplay) {
        return;
    }
    let armed = {
        let mut state = STATE.lock();
        state.unexpected_exits = 0;
        state.phase != Phase::Idle || state.held_for_recording
    };
    set_replay_enabled(!(replay_enabled(cx) && armed), cx);
    sync_config(cx);
    refresh_ui(cx);
}

fn daemon_unavailable_in_tests(daemon: &DaemonHandle) -> bool {
    cfg!(test) && !daemon.is_running()
}

fn start(snapshot: SyncedReplaySnapshot, restart: bool, cx: &mut App) {
    let daemon = crate::state::state(cx).daemon;
    if daemon_unavailable_in_tests(&daemon) {
        return;
    }
    STATE.lock().phase = Phase::Starting;
    refresh_ui(cx);
    let request = snapshot.pipeline_start.clone();
    let target_duration = request.buffer_duration_seconds.unwrap_or_default();
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move {
                if restart {
                    daemon.instant_replay().stop()?;
                }
                daemon.instant_replay().start(&request)
            })
            .await;
        cx.update(|cx| {
            finish_start(result, snapshot, target_duration, cx);
            sync_config(cx);
            refresh_ui(cx);
        });
    })
    .detach();
}

fn finish_start(
    result: anyhow::Result<InstantReplayStatus>,
    snapshot: SyncedReplaySnapshot,
    target_duration: u32,
    cx: &mut App,
) {
    let mut state = STATE.lock();
    let error = match result {
        Ok(status) => {
            state.phase = Phase::Active;
            state.status = with_target_duration(status, target_duration);
            state.last_synced = Some(snapshot.clone());
            state.last_confirmed_synced = Some(snapshot);
            state.configure_generation = state.configure_generation.wrapping_add(1);
            return;
        }
        Err(error) => error,
    };
    state.enter_idle();
    let interrupted_by_recording = state.held_for_recording;
    drop(state);
    if !interrupted_by_recording {
        disable_after_error("Instant Replay failed", error.to_string(), cx);
    }
}

fn stop(cx: &mut App) {
    let daemon = crate::state::state(cx).daemon;
    if daemon_unavailable_in_tests(&daemon) {
        STATE.lock().enter_idle();
        return;
    }
    {
        let mut state = STATE.lock();
        state.enter_idle();
        state.phase = Phase::Stopping;
    }
    refresh_ui(cx);
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { daemon.instant_replay().stop() })
            .await;
        if let Err(error) = result {
            eprintln!("[instant-replay] stop failed: {error}");
        }
        cx.update(|cx| {
            STATE.lock().enter_idle();
            sync_config(cx);
            refresh_ui(cx);
        });
    })
    .detach();
}

pub fn save_clip(cx: &mut App) {
    if !is_supported(Feature::InstantReplay) {
        return;
    }
    if !is_active() {
        crate::windows::toast::Toast::show_transient(
            cx,
            "Instant Replay",
            "Instant Replay is not active",
        );
        return;
    }
    if std::mem::replace(&mut STATE.lock().saving, true) {
        return;
    }
    crate::windows::recording_control::video_settings::notify_recording_views_only(cx);

    let service = crate::state::state(cx);
    let config = service.config.get();
    let mut recording = config.recording.clone();
    recording.normalize();
    let replay = recording.instant_replay.clone();
    let supports_mkv =
        supports_mkv_container(crate::state::cached_recorder_capabilities(cx).as_ref());
    let container =
        crate::video::recorder::resolved_direct_container(&recording.container, supports_mkv);
    let directory = crate::video::recorder::recordings_dir(&service.config);
    let naming_pattern = config.storage.naming_pattern.clone();
    let history_enabled = config.history.enabled;
    let max_items = config.history.max_items as usize;
    let daemon = service.daemon.clone();

    if daemon_unavailable_in_tests(&daemon) {
        STATE.lock().saving = false;
        return;
    }

    cx.spawn(async move |cx| {
        let duration_seconds = replay.duration_seconds;
        let outcome = cx
            .background_executor()
            .spawn(async move {
                let output_path = crate::video::project::unique_media_path(
                    &directory,
                    &naming_pattern,
                    "Replay",
                    &container,
                    chrono::Local::now(),
                )
                .map_err(|error| anyhow::anyhow!("Could not create replay output path: {error}"))?;
                let request = InstantReplaySaveRequest {
                    output_path: output_path.to_string_lossy().into_owned(),
                    duration_seconds: Some(duration_seconds),
                };
                let saved = daemon.instant_replay().save(&request)?;
                let final_path = if saved.output_path.trim().is_empty() {
                    output_path
                } else {
                    PathBuf::from(&saved.output_path)
                };
                Ok::<(PathBuf, u64), anyhow::Error>((final_path, saved.duration_ms))
            })
            .await;

        let (saved_path, duration_ms) = match outcome {
            Ok(result) => result,
            Err(error) => {
                STATE.lock().saving = false;
                cx.update(|cx| {
                    crate::windows::toast::Toast::show(
                        cx,
                        "Instant Replay save failed",
                        error.to_string(),
                    );
                    refresh_ui(cx);
                });
                return;
            }
        };

        STATE.lock().saving = false;

        let duration_secs = if duration_ms > 0 {
            duration_ms as f64 / 1_000.0
        } else {
            f64::from(replay.duration_seconds)
        };

        let history = history_enabled.then(|| {
            let path_for_item = saved_path.to_string_lossy().into_owned();
            cx.update(|cx| {
                let write =
                    crate::capture::coordinator::CaptureHistoryWrite::reserve(max_items, cx);
                let item = crate::history_store::HistoryItem {
                    id: format!(
                        "{}",
                        chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
                    ),
                    timestamp: chrono::Local::now().timestamp_millis(),
                    original_path: path_for_item,
                    r#type: crate::history_store::HistoryItemType::Video,
                    editor_state: None,
                    duration: Some(duration_secs),
                    pinned: false,
                };
                (write, item)
            })
        });

        let thumb_path = saved_path.clone();
        cx.background_executor()
            .spawn(async move {
                let _ = crate::thumbnails::ensure(
                    &thumb_path,
                    crate::history_store::HistoryItemType::Video,
                );
            })
            .await;

        if let Some((write, item)) = history {
            if let Some((title, message)) = write.persist(item, cx).await.warning("replay") {
                cx.update(|cx| crate::windows::toast::Toast::show(cx, title, message));
            }
        }

        cx.update(|cx| {
            execute_post_save_action(&replay.post_save_action, &saved_path, cx);
            refresh_ui(cx);
        });
    })
    .detach();
}

fn saved_clip_label(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path.display().to_string())
}

fn execute_post_save_action(action: &str, output_path: &Path, cx: &mut App) {
    match action {
        "preview" => {
            crate::windows::capture_preview::CapturePreviewWindow::open_video(
                cx,
                output_path.to_path_buf(),
                None,
            );
        }
        "copy" => {
            let label = saved_clip_label(output_path);
            if crate::system::clipboard::ClipboardService::write_file(output_path) {
                crate::windows::toast::Toast::show_transient(
                    cx,
                    "Instant Replay copied",
                    format!("{label} copied to clipboard"),
                );
            } else {
                crate::windows::toast::Toast::show(
                    cx,
                    "Instant Replay saved",
                    format!("Saved {label}, but could not copy it to the clipboard."),
                );
            }
        }
        "editor" => {
            let path = output_path.to_string_lossy().into_owned();
            let focus = !crate::capture::overlay::is_active(cx);
            crate::windows::video_editor::VideoEditorWindow::open_with_focus(cx, Some(path), focus);
        }
        "reveal" => {
            crate::system::desktop::show_capture_in_folder(cx, output_path);
        }
        _ => {}
    }
}

pub fn sync_config(cx: &mut App) {
    if !is_supported(Feature::InstantReplay) {
        return;
    }
    let (config, snapshot) = current_snapshot(cx);
    let action = {
        let mut state = STATE.lock();
        state.held_for_recording |= crate::video::recorder::is_recording();
        let wanted = config.recording.instant_replay.enabled && !state.held_for_recording;
        next_action(state.phase, wanted, state.last_synced.as_ref(), &snapshot)
    };
    match action {
        SyncAction::Keep => {}
        SyncAction::Start => start(snapshot, false, cx),
        SyncAction::Restart => start(snapshot, true, cx),
        SyncAction::Stop => stop(cx),
        SyncAction::Configure => configure(snapshot, cx),
    }
}

fn configure(snapshot: SyncedReplaySnapshot, cx: &mut App) {
    let daemon = crate::state::state(cx).daemon;
    let request = snapshot.configure.clone();
    let target_duration = request.buffer_duration_seconds.unwrap_or_default();
    let generation = {
        let mut state = STATE.lock();
        state.configure_generation = state.configure_generation.wrapping_add(1);
        state.last_synced.replace(snapshot.clone());
        state.configure_generation
    };
    if daemon_unavailable_in_tests(&daemon) {
        return;
    }
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { daemon.instant_replay().configure(&request) })
            .await;
        cx.update(|cx| match result {
            Ok(status) => {
                let status = with_target_duration(status, target_duration);
                let mut state = STATE.lock();
                if state.configure_generation == generation {
                    state.last_synced = Some(snapshot.clone());
                    state.last_confirmed_synced = Some(snapshot);
                    state.apply_daemon_status(status);
                }
                drop(state);
                refresh_ui(cx);
            }
            Err(error) => {
                let mut state = STATE.lock();
                if state.configure_generation == generation {
                    state.last_synced = state.last_confirmed_synced.clone();
                }
                drop(state);
                eprintln!("[instant-replay] configure failed: {error}");
                crate::windows::toast::Toast::show(
                    cx,
                    "Instant Replay settings not applied",
                    error.to_string(),
                );
            }
        });
    })
    .detach();
}

pub fn refresh_status(cx: &mut App) {
    if !is_active() {
        return;
    }
    let daemon = crate::state::state(cx).daemon;
    if daemon_unavailable_in_tests(&daemon) {
        return;
    }
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { daemon.instant_replay().status() })
            .await;
        if let Ok(status) = result {
            cx.update(|cx| {
                STATE.lock().apply_daemon_status(status);
                crate::windows::recording_control::video_settings::notify_recording_views_only(cx);
            });
        }
    })
    .detach();
}

pub fn pause_for_recording(daemon: &DaemonHandle) {
    let (was_running, signal) = {
        let mut state = STATE.lock();
        state.held_for_recording = true;
        let was_running = state.phase != Phase::Idle;
        if matches!(state.phase, Phase::Active | Phase::Interrupted) {
            state.enter_idle();
        }
        (was_running, state.signal_tx.clone())
    };
    if !was_running {
        return;
    }
    if daemon.is_running() {
        if let Err(error) = daemon.instant_replay().stop() {
            eprintln!("[instant-replay] pause for recording stop failed: {error}");
        }
    }
    if let Some(signal) = signal {
        let _ = signal.try_send(CoordinatorSignal::RefreshUi);
    }
}

pub fn resume_after_recording() {
    let signal = {
        let mut state = STATE.lock();
        if !std::mem::take(&mut state.held_for_recording) {
            return;
        }
        state.signal_tx.clone()
    };
    if let Some(signal) = signal {
        let _ = signal.try_send(CoordinatorSignal::ResumeAfterRecording);
    }
}

pub fn shutdown(daemon: &DaemonHandle) {
    let was_running = {
        let mut state = STATE.lock();
        let was_running = state.phase != Phase::Idle;
        state.enter_idle();
        state.held_for_recording = false;
        state.signal_tx = None;
        was_running
    };
    if was_running && daemon.is_running() {
        let _ = daemon.instant_replay().stop();
    }
    #[cfg(windows)]
    crate::system::raw_input_hotkeys::stop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_start_request_maps_settings_and_coerces_prores_codec() {
        let mut config = SettingsConfig::default();
        config.recording.frame_rate = 120;
        config.recording.codec = "prores".into();
        config.recording.container = "mkv".into();
        config.recording.resolution = "1440p".into();
        config.recording.quality_preset = "custom".into();
        config.recording.bitrate_mbps = 35;
        config.recording.system_audio = true;
        config.recording.mic_enabled = true;
        config.recording.selected_mic_id = Some("mic-1".into());
        config.recording.selected_mic_name = Some("Studio Mic".into());
        config.recording.capture_cursor = false;
        config.recording.instant_replay.duration_seconds = 90;
        config.recording.instant_replay.max_ram_mb = 2048;
        config.recording.instant_replay.disk_spill_enabled = false;
        config.recording.instant_replay.set_shows_indicator(true);
        config.recording.instant_replay.hud_corner = "bottom-right".into();

        let request = build_start_request(&config, false, true, "#3b82f6".into());
        assert!(request.validate().is_ok());
        assert_eq!(request.frame_rate, Some(120));
        assert_eq!(request.codec.as_deref(), Some("auto"));
        assert_eq!(request.container.as_deref(), Some("mp4"));
        assert_eq!(request.bitrate_kbps, Some(35_000));
        assert_eq!(request.output_width, Some(2560));
        assert_eq!(request.output_height, Some(1440));
        assert_eq!(request.include_audio, Some(true));
        assert_eq!(request.mic_enabled, Some(true));
        assert_eq!(request.mic_device_id.as_deref(), Some("mic-1"));
        assert_eq!(request.mic_device_name.as_deref(), Some("Studio Mic"));
        assert_eq!(request.capture_cursor, Some(false));
        assert_eq!(request.buffer_duration_seconds, Some(90));
        assert_eq!(request.max_ram_mb, Some(2048));
        assert_eq!(request.disk_spill_enabled, Some(false));
        assert_eq!(request.hud_mode.as_deref(), Some("pill-and-toast"));
        assert_eq!(request.hud_corner.as_deref(), Some("bottom-right"));
        assert_eq!(request.dark, Some(true));
        assert_eq!(request.accent_color.as_deref(), Some("#3b82f6"));

        let mkv_request = build_start_request(&config, true, false, "#112233".into());
        assert_eq!(mkv_request.container.as_deref(), Some("mkv"));

        config.recording.instant_replay.capture_mode = "active-window".into();
        let active_req = build_start_request_with_active_window_support(
            &config,
            false,
            true,
            true,
            "#3b82f6".into(),
        );
        assert!(active_req.validate().is_ok());
        assert_eq!(active_req.capture_mode.as_deref(), Some("active-window"));
        assert!(active_req
            .excluded_pids
            .as_deref()
            .is_some_and(|pids| pids.contains(&std::process::id())));
        assert_eq!(active_req.quality_preset, None);

        let fallback_req = build_start_request_with_active_window_support(
            &config,
            false,
            false,
            true,
            "#3b82f6".into(),
        );
        assert_eq!(fallback_req.capture_mode.as_deref(), Some("display"));
        assert!(fallback_req.excluded_pids.is_none());
    }

    #[test]
    fn build_configure_request_passes_validation() {
        let mut config = SettingsConfig::default();
        config.recording.instant_replay.duration_seconds = 300;
        config.recording.instant_replay.max_ram_mb = 512;
        config.recording.instant_replay.set_shows_indicator(false);
        config.recording.instant_replay.hud_corner = "top-left".into();

        let request = build_configure_request(&config, true, "#abcdef".into());
        assert!(request.validate().is_ok());
        assert_eq!(request.buffer_duration_seconds, Some(300));
        assert_eq!(request.max_ram_mb, Some(512));
        assert_eq!(request.hud_mode.as_deref(), Some("off"));
        assert_eq!(request.hud_corner.as_deref(), Some("top-left"));
    }

    #[test]
    fn color_hex_formats_six_digit_hex_strings() {
        assert_eq!(color_hex(Srgba::parse("#3b82f6").to_hsla()), "#3b82f6");
        assert_eq!(color_hex(Srgba::parse("#0a0a12").to_hsla()), "#0a0a12");
    }

    #[test]
    fn capture_pipeline_change_distinguishes_live_configure_from_restart() {
        let config = SettingsConfig::default();
        let base = build_start_request(&config, true, true, "#3b82f6".into());

        let mut live_config = config.clone();
        live_config.recording.instant_replay.duration_seconds = 120;
        live_config.recording.instant_replay.hud_corner = "bottom-left".into();
        live_config.recording.mic_enabled = true;
        let live = build_start_request(&live_config, true, false, "#22c55e".into());
        assert!(!capture_pipeline_changed(&base, &live));

        let mut muted_config = config.clone();
        muted_config.recording.system_audio = false;
        muted_config.recording.mic_enabled = false;
        let muted = build_start_request(&muted_config, true, true, "#3b82f6".into());
        assert!(!capture_pipeline_changed(&base, &muted));
        assert!(capture_pipeline_changed(&muted, &base));

        let mut mic_only_config = muted_config.clone();
        mic_only_config.recording.mic_enabled = true;
        let mic_only = build_start_request(&mic_only_config, true, true, "#3b82f6".into());
        assert!(capture_pipeline_changed(&muted, &mic_only));
        assert!(!capture_pipeline_changed(&mic_only, &base));

        let mut capture_mode_config = config.clone();
        capture_mode_config.recording.instant_replay.capture_mode = "active-window".into();
        let active_mode = build_start_request_with_active_window_support(
            &capture_mode_config,
            true,
            true,
            true,
            "#3b82f6".into(),
        );
        assert!(capture_pipeline_changed(&base, &active_mode));

        let mut preset_config = config.clone();
        preset_config.recording.quality_preset = "high".into();
        let high_preset = build_start_request(&preset_config, true, true, "#3b82f6".into());
        assert!(capture_pipeline_changed(&base, &high_preset));

        let mut restart_config = config;
        restart_config.recording.frame_rate = 120;
        let restart = build_start_request(&restart_config, true, true, "#3b82f6".into());
        assert!(capture_pipeline_changed(&base, &restart));
    }

    #[test]
    fn classify_replay_error_treats_save_failed_as_non_fatal_without_duplicate_toast() {
        assert_eq!(
            classify_replay_error(&serde_json::json!({
                "code": "SAVE_FAILED",
                "message": "Disk full"
            })),
            ReplayErrorDisposition::IgnoreSaveError
        );
        assert_eq!(
            classify_replay_error(&serde_json::json!({
                "code": "AUDIO_DROPPED",
                "message": "Microphone disconnected",
                "fatal": false
            })),
            ReplayErrorDisposition::ToastNonFatal("Microphone disconnected".into())
        );
        assert_eq!(
            classify_replay_error(&serde_json::json!({
                "code": "CAPTURE_ERROR",
                "message": "Display lost"
            })),
            ReplayErrorDisposition::Fatal("Display lost".into())
        );
        assert_eq!(
            classify_replay_error(&serde_json::json!({})),
            ReplayErrorDisposition::Fatal("Instant Replay encountered an error".into())
        );
    }

    fn snapshot(config: &SettingsConfig) -> SyncedReplaySnapshot {
        SyncedReplaySnapshot {
            pipeline_start: build_start_request(config, false, true, "#3b82f6".into()),
            configure: build_configure_request(config, true, "#3b82f6".into()),
        }
    }

    #[test]
    fn sync_waits_for_the_transition_in_flight_and_follows_the_wanted_state() {
        let config = SettingsConfig::default();
        let current = snapshot(&config);
        for phase in [Phase::Starting, Phase::Stopping] {
            for wanted in [true, false] {
                assert_eq!(next_action(phase, wanted, None, &current), SyncAction::Keep);
            }
        }
        let action = |phase, wanted| next_action(phase, wanted, Some(&current), &current);
        assert_eq!(action(Phase::Idle, true), SyncAction::Start);
        assert_eq!(action(Phase::Idle, false), SyncAction::Keep);
        assert_eq!(action(Phase::Active, false), SyncAction::Stop);
        assert_eq!(action(Phase::Active, true), SyncAction::Keep);
    }

    #[test]
    fn sync_configures_device_changes_and_restarts_for_pipeline_changes() {
        let config = SettingsConfig::default();
        let current = snapshot(&config);

        let mut device_change = config.clone();
        device_change.recording.selected_mic_id = Some("mic-2".into());
        assert_eq!(
            next_action(
                Phase::Active,
                true,
                Some(&current),
                &snapshot(&device_change)
            ),
            SyncAction::Configure
        );

        assert_eq!(
            next_action(
                Phase::Active,
                true,
                Some(&snapshot(&device_change)),
                &current
            ),
            SyncAction::Restart
        );

        let mut pipeline_change = config;
        pipeline_change.recording.frame_rate = 120;
        assert_eq!(
            next_action(
                Phase::Active,
                true,
                Some(&current),
                &snapshot(&pipeline_change)
            ),
            SyncAction::Restart
        );
    }

    #[test]
    fn repeated_daemon_exits_stop_rearming_until_a_full_buffer_is_reached() {
        let mut state = ReplayCoordinatorState::new();
        for _ in 0..MAX_UNEXPECTED_EXITS {
            assert!(!state.record_unexpected_exit());
        }
        assert!(state.record_unexpected_exit());

        state.phase = Phase::Active;
        state.apply_daemon_status(InstantReplayStatus {
            active: true,
            buffered_seconds: 30.0,
            target_duration_seconds: 30,
            ..InstantReplayStatus::default()
        });
        assert!(!state.record_unexpected_exit());
    }

    #[test]
    fn late_daemon_status_cannot_rearm_a_stopped_replay() {
        let phase_after = |phase, active| {
            let mut state = ReplayCoordinatorState::new();
            state.phase = phase;
            state.apply_daemon_status(InstantReplayStatus {
                active,
                ..InstantReplayStatus::default()
            });
            state.phase
        };
        for phase in [Phase::Idle, Phase::Starting, Phase::Stopping] {
            assert_eq!(phase_after(phase, true), phase);
            assert_eq!(phase_after(phase, false), phase);
        }
        assert_eq!(phase_after(Phase::Active, false), Phase::Interrupted);
        assert_eq!(phase_after(Phase::Interrupted, true), Phase::Active);
    }

    #[test]
    fn an_interrupted_replay_waits_for_the_daemon_but_can_still_be_stopped() {
        let config = SettingsConfig::default();
        let current = snapshot(&config);
        let action = |wanted, next: &SyncedReplaySnapshot| {
            next_action(Phase::Interrupted, wanted, Some(&current), next)
        };
        assert_eq!(action(true, &current), SyncAction::Keep);
        assert_eq!(action(false, &current), SyncAction::Stop);

        let mut changed = config;
        changed.recording.selected_mic_id = Some("mic-2".into());
        assert_eq!(action(true, &snapshot(&changed)), SyncAction::Restart);
    }

    #[test]
    fn capture_pipeline_changed_detects_quality_preset_and_bitrate() {
        let base = InstantReplayStartRequest::default();
        let mut preset = base.clone();
        preset.quality_preset = Some("high".into());
        assert!(capture_pipeline_changed(&base, &preset));
        assert!(!capture_pipeline_changed(&preset, &preset));
        let mut bitrate = base.clone();
        bitrate.bitrate_kbps = Some(12_000);
        assert!(capture_pipeline_changed(&base, &bitrate));
    }
}
