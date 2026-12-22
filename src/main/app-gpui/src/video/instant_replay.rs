use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gpui::{App, Hsla};
use herogpui::gpui;
use parking_lot::Mutex;
use poratake_daemon_common::contract::{
    InstantReplayConfigureRequest, InstantReplayHudRequest, InstantReplaySaveRequest,
    InstantReplayStartRequest, InstantReplayStatus, INSTANT_REPLAY_ERROR_EVENT,
    INSTANT_REPLAY_STATE_EVENT, SYSTEM_EXIT_EVENT,
};

use crate::config::schema::SettingsConfig;
use crate::daemon::DaemonHandle;
use crate::system::capabilities::{is_supported, Feature};
use crate::theme::color::Srgba;
use crate::theme::presets::ThemeMode;
use crate::theme::vars::{active_mode, active_theme};

use super::replay_transitions::ReplayTransitions;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static STARTING: AtomicBool = AtomicBool::new(false);
static SAVING: AtomicBool = AtomicBool::new(false);
static PAUSED_FOR_RECORDING: AtomicBool = AtomicBool::new(false);
static TRANSITIONS: ReplayTransitions = ReplayTransitions::new();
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

struct ReplayCoordinatorState {
    status: InstantReplayStatus,
    last_synced: Option<SyncedReplaySnapshot>,
    last_start_request: Option<InstantReplayStartRequest>,
    last_daemon: Option<DaemonHandle>,
    signal_tx: Option<smol::channel::Sender<CoordinatorSignal>>,
}

impl ReplayCoordinatorState {
    const fn new() -> Self {
        Self {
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
            last_start_request: None,
            last_daemon: None,
            signal_tx: None,
        }
    }
}

struct InstantReplayWatcher {
    _daemon_subscription: crate::daemon::EventSubscription,
}

impl gpui::Global for InstantReplayWatcher {}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}

pub fn is_saving() -> bool {
    SAVING.load(Ordering::SeqCst)
}

pub fn is_paused_for_recording() -> bool {
    PAUSED_FOR_RECORDING.load(Ordering::SeqCst)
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
    let mut recording = config.recording.clone();
    recording.normalize();
    let (output_width, output_height) =
        match poratake_daemon_common::contract::resolution_bounds(&recording.resolution) {
            Some((width, height)) => (Some(width), Some(height)),
            None => (None, None),
        };
    let bitrate_kbps = recording.effective_bitrate_mbps().saturating_mul(1_000);
    let container =
        crate::video::recorder::resolved_direct_container(&recording.container, supports_mkv);
    InstantReplayStartRequest {
        display_id: None,
        frame_rate: Some(recording.frame_rate.clamp(1, 240)),
        codec: Some(resolve_replay_codec(&recording.codec)),
        container: Some(container),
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
        || previous.frame_rate != next.frame_rate
        || previous.codec != next.codec
        || previous.container != next.container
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

fn start_daemon_replay(
    daemon: &DaemonHandle,
    request: &InstantReplayStartRequest,
    transition: u64,
) -> Option<anyhow::Result<InstantReplayStatus>> {
    TRANSITIONS.run_if_latest(transition, || {
        let _ = daemon.instant_replay().stop();
        daemon.instant_replay().start(request)
    })
}

fn stop_daemon_replay(daemon: &DaemonHandle, transition: u64) {
    let outcome = TRANSITIONS.run_if_latest(transition, || daemon.instant_replay().stop());
    if let Some(Err(error)) = outcome {
        eprintln!("[instant-replay] stop failed: {error}");
    }
}

pub(crate) fn replay_output_path(
    directory: &Path,
    naming_pattern: &str,
    container: &str,
    at: chrono::DateTime<chrono::Local>,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(directory)?;
    let extension = match container {
        "mkv" => "mkv",
        "mov" => "mov",
        _ => "mp4",
    };
    let pattern = if naming_pattern.trim().is_empty() {
        "%type %Y-%m-%d at %H.%M.%S"
    } else {
        naming_pattern
    };
    let generated = crate::editor::filename::generate_filename(pattern, "Replay", extension, at);
    let ext_suffix = format!(".{extension}");
    let stem = generated
        .strip_suffix(&ext_suffix)
        .unwrap_or(&generated)
        .to_string();

    let mut path = directory.join(&generated);
    let mut suffix = 2_u32;
    while path.exists() {
        path = directory.join(format!("{stem} {suffix}.{extension}"));
        suffix += 1;
    }
    Ok(path)
}

fn current_theme_params(cx: &App) -> (bool, String) {
    let dark = matches!(active_mode(cx), ThemeMode::Dark);
    let accent = color_hex(active_theme(cx).accent);
    (dark, accent)
}

fn current_snapshot(cx: &App) -> (SettingsConfig, SyncedReplaySnapshot) {
    let config = crate::state::state(cx).config.get();
    let supports_mkv = crate::windows::recording_control::video_settings::supports_mkv_container(
        crate::state::cached_recorder_capabilities(cx).as_ref(),
    );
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

fn apply_status(mut status: InstantReplayStatus, target_duration_fallback: Option<u32>) {
    if status.target_duration_seconds == 0 {
        if let Some(duration) = target_duration_fallback {
            status.target_duration_seconds = duration;
        }
    }
    ACTIVE.store(status.active, Ordering::SeqCst);
    SAVING.store(status.saving, Ordering::SeqCst);
    STATE.lock().status = status;
}

pub fn install_event_watcher(cx: &mut App) {
    if cx.try_global::<InstantReplayWatcher>().is_some() {
        return;
    }
    let daemon = crate::state::state(cx).daemon;
    let (event_tx, event_rx) = smol::channel::unbounded::<(String, serde_json::Value)>();
    let (signal_tx, signal_rx) = smol::channel::unbounded::<CoordinatorSignal>();
    {
        let mut state = STATE.lock();
        state.last_daemon = Some(daemon.clone());
        state.signal_tx = Some(signal_tx);
    }

    let subscription = daemon.subscribe(Arc::new(move |event, data| {
        if matches!(
            event,
            INSTANT_REPLAY_STATE_EVENT | INSTANT_REPLAY_ERROR_EVENT | SYSTEM_EXIT_EVENT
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
                CoordinatorSignal::ResumeAfterRecording => resume_after_recording(cx),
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
                apply_status(status, None);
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
                crate::state::state(cx)
                    .config
                    .update(|config| config.recording.instant_replay.enabled = false);
                stop(cx);
                crate::windows::toast::Toast::show(cx, "Instant Replay error", message);
            }
        },
        SYSTEM_EXIT_EVENT => {
            let was_active = ACTIVE.swap(false, Ordering::SeqCst);
            STARTING.store(false, Ordering::SeqCst);
            SAVING.store(false, Ordering::SeqCst);
            if was_active {
                let mut state = STATE.lock();
                state.status = InstantReplayStatus::default();
                state.last_synced = None;
                refresh_ui(cx);
            }
        }
        _ => {}
    }
}

pub fn toggle(cx: &mut App) {
    if !is_supported(Feature::InstantReplay) {
        return;
    }
    let store = crate::state::state(cx).config;
    if is_active() || STARTING.load(Ordering::SeqCst) || is_paused_for_recording() {
        store.update(|config| config.recording.instant_replay.enabled = false);
        stop(cx);
        return;
    }
    store.update(|config| config.recording.instant_replay.enabled = true);
    start(cx);
}

pub fn start(cx: &mut App) {
    if !is_supported(Feature::InstantReplay) {
        return;
    }
    if crate::video::recorder::is_recording() {
        PAUSED_FOR_RECORDING.store(true, Ordering::SeqCst);
        refresh_ui(cx);
        return;
    }
    if is_active() || STARTING.load(Ordering::SeqCst) {
        return;
    }
    let (config, snapshot) = current_snapshot(cx);
    launch(
        snapshot,
        config.recording.instant_replay.duration_seconds,
        cx,
    );
}

fn launch(snapshot: SyncedReplaySnapshot, target_duration: u32, cx: &mut App) {
    STARTING.store(true, Ordering::SeqCst);
    let transition = TRANSITIONS.begin();
    let service = crate::state::state(cx);
    let request = snapshot.pipeline_start.clone();
    {
        let mut state = STATE.lock();
        state.last_daemon = Some(service.daemon.clone());
        state.last_start_request = Some(request.clone());
    }
    if cfg!(test) && !service.daemon.is_running() {
        STARTING.store(false, Ordering::SeqCst);
        return;
    }
    let daemon = service.daemon.clone();
    cx.spawn(async move |cx| {
        let outcome = cx
            .background_executor()
            .spawn(async move { start_daemon_replay(&daemon, &request, transition) })
            .await;
        cx.update(|cx| {
            let Some(result) = outcome.filter(|_| TRANSITIONS.is_latest(transition)) else {
                return;
            };
            STARTING.store(false, Ordering::SeqCst);
            match result {
                Ok(status) => {
                    PAUSED_FOR_RECORDING.store(false, Ordering::SeqCst);
                    apply_status(status, Some(target_duration));
                    STATE.lock().last_synced = Some(snapshot);
                    refresh_ui(cx);
                    sync_config(cx);
                }
                Err(error) => {
                    ACTIVE.store(false, Ordering::SeqCst);
                    STATE.lock().last_synced = None;
                    service
                        .config
                        .update(|config| config.recording.instant_replay.enabled = false);
                    crate::windows::toast::Toast::show(
                        cx,
                        "Instant Replay failed",
                        error.to_string(),
                    );
                    refresh_ui(cx);
                }
            }
        });
    })
    .detach();
}

pub fn stop(cx: &mut App) {
    let transition = TRANSITIONS.begin();
    PAUSED_FOR_RECORDING.store(false, Ordering::SeqCst);
    STARTING.store(false, Ordering::SeqCst);
    let was_active = ACTIVE.swap(false, Ordering::SeqCst);
    SAVING.store(false, Ordering::SeqCst);
    {
        let mut state = STATE.lock();
        state.status = InstantReplayStatus::default();
        state.last_synced = None;
    }
    refresh_ui(cx);

    let daemon = crate::state::state(cx).daemon;
    if !was_active && !daemon.is_running() {
        return;
    }
    if cfg!(test) && !daemon.is_running() {
        return;
    }
    cx.background_executor()
        .spawn(async move { stop_daemon_replay(&daemon, transition) })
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
    if SAVING.swap(true, Ordering::SeqCst) {
        return;
    }
    STATE.lock().status.saving = true;
    crate::windows::recording_control::video_settings::notify_recording_views_only(cx);

    let service = crate::state::state(cx);
    let config = service.config.get();
    let mut recording = config.recording.clone();
    recording.normalize();
    let replay = recording.instant_replay.clone();
    let supports_mkv = crate::windows::recording_control::video_settings::supports_mkv_container(
        crate::state::cached_recorder_capabilities(cx).as_ref(),
    );
    let container =
        crate::video::recorder::resolved_direct_container(&recording.container, supports_mkv);
    let directory = crate::video::recorder::recordings_dir(&service.config);
    let naming_pattern = config.storage.naming_pattern.clone();
    let history_enabled = config.history.enabled;
    let max_items = config.history.max_items as usize;
    let (dark, accent_hex) = current_theme_params(cx);
    let daemon = service.daemon.clone();

    if cfg!(test) && !daemon.is_running() {
        SAVING.store(false, Ordering::SeqCst);
        STATE.lock().status.saving = false;
        return;
    }

    cx.spawn(async move |cx| {
        let duration_seconds = replay.duration_seconds;
        let hud_mode = replay.hud_mode.clone();
        let hud_corner = replay.hud_corner.clone();
        let save_daemon = daemon.clone();
        let outcome = cx
            .background_executor()
            .spawn(async move {
                let output_path = replay_output_path(
                    &directory,
                    &naming_pattern,
                    &container,
                    chrono::Local::now(),
                )
                .map_err(|error| anyhow::anyhow!("Could not create replay output path: {error}"))?;
                let request = InstantReplaySaveRequest {
                    output_path: output_path.to_string_lossy().into_owned(),
                    duration_seconds: Some(duration_seconds),
                };
                let saved = save_daemon.instant_replay().save(&request)?;
                let final_path = if saved.output_path.trim().is_empty() {
                    output_path
                } else {
                    PathBuf::from(&saved.output_path)
                };
                if matches!(hud_mode.as_str(), "pill-and-toast" | "toast-only") {
                    let _ = save_daemon
                        .instant_replay()
                        .set_hud(&InstantReplayHudRequest {
                            visible: true,
                            hud_mode: Some(hud_mode),
                            hud_corner: Some(hud_corner),
                            label: Some("Saved clip".into()),
                            saved_flash: Some(true),
                            dark: Some(dark),
                            accent_color: Some(accent_hex),
                        });
                }
                Ok::<(PathBuf, u64), anyhow::Error>((final_path, saved.duration_ms))
            })
            .await;

        let (saved_path, duration_ms) = match outcome {
            Ok(result) => result,
            Err(error) => {
                SAVING.store(false, Ordering::SeqCst);
                STATE.lock().status.saving = false;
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

        SAVING.store(false, Ordering::SeqCst);
        STATE.lock().status.saving = false;

        if replay.play_save_sound && replay.hud_mode != "off" && is_supported(Feature::CaptureSound)
        {
            cx.background_executor()
                .spawn(async move {
                    if let Err(error) =
                        crate::system::sound::play_asset(crate::system::sound::CAPTURE_SOUND)
                    {
                        eprintln!("[instant-replay] save sound failed: {error}");
                    }
                })
                .detach();
        }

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
            execute_post_save_action(&replay.post_save_action, &replay.hud_mode, &saved_path, cx);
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

fn execute_post_save_action(action: &str, hud_mode: &str, output_path: &Path, cx: &mut App) {
    let label = saved_clip_label(output_path);
    match action {
        "toast" => {
            if !matches!(hud_mode, "sound-only" | "off") {
                crate::windows::toast::Toast::show(cx, "Instant Replay saved", label);
            }
        }
        "preview" => {
            crate::windows::capture_preview::CapturePreviewWindow::open_video(
                cx,
                output_path.to_path_buf(),
                None,
            );
        }
        "copy" => {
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
            if !matches!(hud_mode, "sound-only" | "off") {
                crate::windows::toast::Toast::show_transient(cx, "Instant Replay saved", label);
            }
        }
        "none" => {}
        _ => {}
    }
}

pub fn sync_config(cx: &mut App) {
    if !is_supported(Feature::InstantReplay) {
        return;
    }
    let (config, snapshot) = current_snapshot(cx);
    let enabled = config.recording.instant_replay.enabled;
    let active = is_active();
    let starting = STARTING.load(Ordering::SeqCst);
    let paused = is_paused_for_recording();

    if enabled && !active && !starting && !paused {
        start(cx);
        return;
    }
    if !enabled && (active || starting || paused) {
        stop(cx);
        return;
    }
    if starting {
        return;
    }
    if !active {
        STATE.lock().last_start_request = Some(snapshot.pipeline_start);
        return;
    }

    let needs_restart = {
        let mut state = STATE.lock();
        state.last_start_request = Some(snapshot.pipeline_start.clone());
        let needs_restart = state.last_synced.as_ref().is_some_and(|prev| {
            capture_pipeline_changed(&prev.pipeline_start, &snapshot.pipeline_start)
                || microphone_reset_to_default(&prev.configure, &snapshot.configure)
        });
        let configure_changed = state
            .last_synced
            .as_ref()
            .is_none_or(|prev| prev.configure != snapshot.configure);
        if !needs_restart && !configure_changed {
            return;
        }
        match state.last_synced.as_mut() {
            Some(existing) => existing.configure = snapshot.configure.clone(),
            None => state.last_synced = Some(snapshot.clone()),
        }
        needs_restart
    };

    let daemon = crate::state::state(cx).daemon;
    if cfg!(test) && !daemon.is_running() {
        return;
    }

    let target_duration = config.recording.instant_replay.duration_seconds;
    if needs_restart {
        launch(snapshot, target_duration, cx);
        return;
    }

    let configure_request = snapshot.configure;
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { daemon.instant_replay().configure(&configure_request) })
            .await;
        cx.update(|cx| match result {
            Ok(status) => {
                apply_status(status, Some(target_duration));
                crate::windows::recording_control::video_settings::notify_recording_views_only(cx);
            }
            Err(error) => {
                eprintln!("[instant-replay] configure failed: {error}");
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
    if cfg!(test) && !daemon.is_running() {
        return;
    }
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { daemon.instant_replay().status() })
            .await;
        if let Ok(status) = result {
            cx.update(|cx| {
                apply_status(status, None);
                crate::windows::recording_control::video_settings::notify_recording_views_only(cx);
            });
        }
    })
    .detach();
}

pub fn pause_for_recording(daemon: &DaemonHandle) -> bool {
    let was_active = ACTIVE.swap(false, Ordering::SeqCst);
    let was_starting = STARTING.swap(false, Ordering::SeqCst);
    if !was_active && !was_starting {
        return false;
    }
    let transition = TRANSITIONS.begin();
    SAVING.store(false, Ordering::SeqCst);
    PAUSED_FOR_RECORDING.store(true, Ordering::SeqCst);
    let signal = {
        let mut state = STATE.lock();
        state.status.active = false;
        state.status.saving = false;
        state.last_synced = None;
        state.signal_tx.clone()
    };
    if daemon.is_running() {
        stop_daemon_replay(daemon, transition);
    }
    if let Some(signal) = signal {
        let _ = signal.try_send(CoordinatorSignal::RefreshUi);
    }
    true
}

pub fn resume_after_recording(cx: &mut App) {
    if !PAUSED_FOR_RECORDING.swap(false, Ordering::SeqCst) {
        return;
    }
    if crate::state::state(cx)
        .config
        .get()
        .recording
        .instant_replay
        .enabled
    {
        start(cx);
        return;
    }
    refresh_ui(cx);
}

pub(crate) fn resume_after_recording_with_daemon(daemon: &DaemonHandle) {
    if !PAUSED_FOR_RECORDING.load(Ordering::SeqCst) {
        return;
    }
    let (signal, start_request) = {
        let state = STATE.lock();
        (state.signal_tx.clone(), state.last_start_request.clone())
    };
    if let Some(signal) = signal {
        if signal
            .try_send(CoordinatorSignal::ResumeAfterRecording)
            .is_ok()
        {
            return;
        }
    }
    if !PAUSED_FOR_RECORDING.swap(false, Ordering::SeqCst) {
        return;
    }
    let Some(request) = start_request else {
        return;
    };
    if cfg!(test) && !daemon.is_running() {
        return;
    }
    let daemon = daemon.clone();
    let transition = TRANSITIONS.begin();
    let _ = std::thread::Builder::new()
        .name("instant-replay-resume".into())
        .spawn(
            move || match start_daemon_replay(&daemon, &request, transition) {
                Some(Ok(status)) => apply_status(status, request.buffer_duration_seconds),
                Some(Err(error)) => {
                    eprintln!("[instant-replay] resume after recording failed: {error}");
                }
                None => {}
            },
        );
}

pub(crate) fn resume_after_recording_idle() {
    let daemon = STATE.lock().last_daemon.clone();
    if let Some(daemon) = daemon {
        resume_after_recording_with_daemon(&daemon);
        return;
    }
    let signal = STATE.lock().signal_tx.clone();
    if let Some(signal) = signal {
        let _ = signal.try_send(CoordinatorSignal::ResumeAfterRecording);
    }
}

pub fn auto_start_if_enabled(cx: &mut App) {
    if !is_supported(Feature::InstantReplay) {
        return;
    }
    if crate::state::state(cx)
        .config
        .get()
        .recording
        .instant_replay
        .enabled
    {
        start(cx);
    }
}

pub fn shutdown(daemon: &DaemonHandle) {
    let transition = TRANSITIONS.begin();
    PAUSED_FOR_RECORDING.store(false, Ordering::SeqCst);
    SAVING.store(false, Ordering::SeqCst);
    let was_starting = STARTING.swap(false, Ordering::SeqCst);
    let was_active = ACTIVE.swap(false, Ordering::SeqCst);
    {
        let mut state = STATE.lock();
        state.status = InstantReplayStatus::default();
        state.last_synced = None;
        state.signal_tx = None;
    }
    if (was_active || was_starting) && daemon.is_running() {
        stop_daemon_replay(daemon, transition);
    }
    #[cfg(windows)]
    crate::system::raw_input_hotkeys::stop();
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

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
        config.recording.instant_replay.hud_mode = "toast-only".into();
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
        assert_eq!(request.hud_mode.as_deref(), Some("toast-only"));
        assert_eq!(request.hud_corner.as_deref(), Some("bottom-right"));
        assert_eq!(request.dark, Some(true));
        assert_eq!(request.accent_color.as_deref(), Some("#3b82f6"));

        let mkv_request = build_start_request(&config, true, false, "#112233".into());
        assert_eq!(mkv_request.container.as_deref(), Some("mkv"));
    }

    #[test]
    fn build_configure_request_passes_validation() {
        let mut config = SettingsConfig::default();
        config.recording.instant_replay.duration_seconds = 300;
        config.recording.instant_replay.max_ram_mb = 512;
        config.recording.instant_replay.hud_mode = "off".into();
        config.recording.instant_replay.hud_corner = "top-left".into();

        let request = build_configure_request(&config, true, "#abcdef".into());
        assert!(request.validate().is_ok());
        assert_eq!(request.buffer_duration_seconds, Some(300));
        assert_eq!(request.max_ram_mb, Some(512));
        assert_eq!(request.hud_mode.as_deref(), Some("off"));
        assert_eq!(request.hud_corner.as_deref(), Some("top-left"));
    }

    #[test]
    fn replay_output_path_uses_replay_type_and_avoids_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let at = chrono::Local
            .with_ymd_and_hms(2026, 12, 19, 14, 30, 5)
            .unwrap();
        let first = replay_output_path(dir.path(), "", "mp4", at).unwrap();
        assert_eq!(
            first.file_name().and_then(|name| name.to_str()),
            Some("Replay 2026-12-19 at 14.30.05.mp4")
        );
        std::fs::write(&first, b"clip").unwrap();

        let second = replay_output_path(dir.path(), "", "mp4", at).unwrap();
        assert_eq!(
            second.file_name().and_then(|name| name.to_str()),
            Some("Replay 2026-12-19 at 14.30.05 2.mp4")
        );

        let custom = replay_output_path(dir.path(), "%type-%Y", "mkv", at).unwrap();
        assert_eq!(
            custom.file_name().and_then(|name| name.to_str()),
            Some("Replay-2026.mkv")
        );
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

        let mut restart_config = config;
        restart_config.recording.frame_rate = 120;
        let restart = build_start_request(&restart_config, true, true, "#3b82f6".into());
        assert!(capture_pipeline_changed(&base, &restart));
    }

    #[test]
    fn returning_to_the_default_microphone_is_not_a_live_change() {
        let mut config = SettingsConfig::default();
        let default_mic = build_configure_request(&config, true, "#3b82f6".into());
        config.recording.selected_mic_id = Some("mic-1".into());
        config.recording.selected_mic_name = Some("Studio Mic".into());
        let studio_mic = build_configure_request(&config, true, "#3b82f6".into());

        assert!(microphone_reset_to_default(&studio_mic, &default_mic));
        assert!(!microphone_reset_to_default(&default_mic, &studio_mic));
        assert!(!microphone_reset_to_default(&studio_mic, &studio_mic));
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
}
