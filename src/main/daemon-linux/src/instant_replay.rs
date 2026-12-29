use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use image::RgbaImage;
use poratake_daemon_common::contract::{
    INSTANT_REPLAY_DEFAULT_DURATION_SECS, INSTANT_REPLAY_DEFAULT_RAM_MB,
    INSTANT_REPLAY_ERROR_EVENT, INSTANT_REPLAY_MODULE, INSTANT_REPLAY_SAVED_EVENT,
    INSTANT_REPLAY_STATE_EVENT, InstantReplayConfigureRequest, InstantReplayHudRequest,
    InstantReplayMethod, InstantReplaySaveRequest, InstantReplaySaveResult,
    InstantReplayStartRequest, InstantReplayStatus, effective_video_bitrate_kbps,
    normalize_replay_duration_seconds, normalize_replay_hud_corner, normalize_replay_hud_mode,
    normalize_replay_max_ram_mb, resolve_scaled_dimensions,
};
use poratake_daemon_common::ffmpeg::{
    self, DEFAULT_REPLAY_GOP_SECONDS, LinuxVideoCodec, ReplayAudioPipe, ReplayEncoderArgs,
    build_fmp4_replay_args,
};
use poratake_daemon_common::geometry::{CaptureRect, DisplayInfo};
use poratake_daemon_common::protocol::{
    Request, params, respond_error, respond_success, send_event,
};
use poratake_daemon_common::replay_ring::{
    Fmp4ReplayRing, ReplayRingConfig, ReplaySaveSnapshot, SavedReplayFile,
};
use poratake_daemon_common::router::{Module, Reply, method_not_found};
use serde_json::json;

use crate::Backend;
use crate::capture::{
    capture_x11_drawable, even_video_dimensions, list_displays, pad_video_frame, x11_region_source,
};
use crate::gtk_runtime::GtkRuntime;
use crate::pipewire_audio::DirectAudioPipeline;
use crate::replay_hud::{HudConfig, ReplayHud, format_replay_label, normalize_hex_color};
use crate::video_pipeline::{
    MAX_CATCHUP_REPEATS, RepeatOutcome, emit_repeat_frames, missed_frame_slots, reply_error,
    resolve_recording_encoder, resolve_video_rate, should_fallback_video_to_software,
    spawn_ffmpeg_piped, x264_encoder,
};

const FINALIZE_TIMEOUT: Duration = Duration::from_secs(10);
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(55);
const PUMP_EXIT_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CONSECUTIVE_GRAB_FAILURES: u32 = 30;
const STDOUT_READ_BUFFER_BYTES: usize = 64 * 1024;

static NEXT_SAVE_TEMP_ID: AtomicU64 = AtomicU64::new(1);

struct ReplayPumpControl {
    stop: AtomicBool,
    frames: AtomicU64,
    failures: AtomicU32,
    first_frame: Mutex<Option<Sender<()>>>,
    done: Mutex<Option<Sender<()>>>,
    pace: Mutex<Instant>,
    pace_changed: Condvar,
}

struct ActiveReplay {
    control: Arc<ReplayPumpControl>,
    child: Arc<Mutex<Child>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    reader_join: Arc<Mutex<Option<JoinHandle<()>>>>,
    pump_done: Option<Receiver<()>>,
    ring: Arc<Mutex<Fmp4ReplayRing>>,
    direct_audio: Option<DirectAudioPipeline>,
    ffmpeg_binary: PathBuf,
    codec: Arc<Mutex<LinuxVideoCodec>>,
    hardware: Arc<AtomicBool>,
    configured_container: Option<&'static str>,
    buffer_duration_seconds: u32,
    max_ram_mb: u32,
    disk_spill_enabled: bool,
    mic_enabled: bool,
    mic_device_id: Option<String>,
    saving_count: Arc<AtomicUsize>,
    generation: u64,
}

impl ActiveReplay {
    fn status(&self) -> InstantReplayStatus {
        let stats = self
            .ring
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stats();
        let codec = self
            .codec
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_str()
            .to_string();
        InstantReplayStatus {
            active: true,
            buffered_seconds: stats.buffered_ms as f64 / 1_000.0,
            target_duration_seconds: self.buffer_duration_seconds,
            ram_bytes: stats.ram_bytes,
            disk_bytes: stats.disk_bytes,
            codec: Some(codec),
            hardware: self.hardware.load(Ordering::Acquire),
            saving: self.saving_count.load(Ordering::Acquire) > 0,
        }
    }
}

impl Drop for ActiveReplay {
    fn drop(&mut self) {
        signal_pump_stop(&self.control);
        {
            let mut child = self
                .child
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if let Some(direct) = self.direct_audio.as_mut() {
            direct.abort();
        }
        if let Ok(mut stdin) = self.stdin.try_lock() {
            stdin.take();
        }
        let reader = self
            .reader_join
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(join) = reader {
            let _ = join.join();
        }
    }
}

struct ReplaySettingsCache {
    buffer_duration_seconds: u32,
    max_ram_mb: u32,
    disk_spill_enabled: bool,
}

impl Default for ReplaySettingsCache {
    fn default() -> Self {
        Self {
            buffer_duration_seconds: INSTANT_REPLAY_DEFAULT_DURATION_SECS,
            max_ram_mb: INSTANT_REPLAY_DEFAULT_RAM_MB,
            disk_spill_enabled: false,
        }
    }
}

pub struct InstantReplayModule {
    backend: Backend,
    session: Arc<Mutex<Option<ActiveReplay>>>,
    setup_pending: Arc<Mutex<Option<u64>>>,
    generation: AtomicU64,
    cancel_generation: Arc<AtomicU64>,
    hud: Arc<Mutex<ReplayHud>>,
    settings: ReplaySettingsCache,
}

impl InstantReplayModule {
    pub fn new(backend: Backend, runtime: GtkRuntime) -> Self {
        Self {
            backend,
            session: Arc::new(Mutex::new(None)),
            setup_pending: Arc::new(Mutex::new(None)),
            generation: AtomicU64::new(0),
            cancel_generation: Arc::new(AtomicU64::new(0)),
            hud: Arc::new(Mutex::new(ReplayHud::new(backend, runtime))),
            settings: ReplaySettingsCache::default(),
        }
    }

    fn idle_status(&self) -> InstantReplayStatus {
        idle_status_for(self.settings.buffer_duration_seconds)
    }

    fn start(&mut self, request: &Request) -> Reply {
        let wire: InstantReplayStartRequest = match params(request) {
            Ok(wire) => wire,
            Err((code, message)) => return Reply::Now(Err((code, message))),
        };
        if let Err((code, message)) = validate_start_request(self.backend, &wire) {
            return reply_error(code, message);
        }
        let Some(ffmpeg_binary) = ffmpeg::resolve_h264().or_else(ffmpeg::resolve) else {
            return reply_error(
                "CONFIGURATION_ERROR",
                "instant replay on Linux needs FFmpeg with a working hardware video encoder or libx264 on PATH (or PORATAKE_FFMPEG_PATH)",
            );
        };
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        if !reserve_setup(&self.session, &self.setup_pending, generation) {
            return reply_error("INVALID_STATE", "instant replay is already active");
        }

        let buffer_duration_seconds = wire.resolved_buffer_duration_seconds();
        let max_ram_mb = wire.resolved_max_ram_mb();
        let disk_spill_enabled = wire.disk_spill_enabled.unwrap_or(false);
        self.settings = ReplaySettingsCache {
            buffer_duration_seconds,
            max_ram_mb,
            disk_spill_enabled,
        };

        let hud_config = HudConfig {
            armed_visible: true,
            mode: wire.resolved_hud_mode(),
            corner: wire.resolved_hud_corner(),
            label: format_replay_label(buffer_duration_seconds),
            dark: wire.dark.unwrap_or(true),
            accent_color: normalize_hex_color(wire.accent_color.as_deref()),
        };

        let backend = self.backend;
        let session_slot = self.session.clone();
        let setup_pending = self.setup_pending.clone();
        let cancel_generation = self.cancel_generation.clone();
        let hud = self.hud.clone();
        let request_id = request.id.clone();

        std::thread::Builder::new()
            .name("linux-replay-pump".into())
            .spawn(move || {
                run_replay_session(
                    backend,
                    wire,
                    ffmpeg_binary,
                    generation,
                    hud_config,
                    session_slot,
                    setup_pending,
                    cancel_generation,
                    hud,
                    request_id,
                );
            })
            .map_err(|error| {
                clear_setup_pending(&self.setup_pending, generation);
                format!("could not spawn instant replay worker: {error}")
            })
            .map_or_else(
                |message| reply_error("START_FAILED", &message),
                |_| Reply::Deferred,
            )
    }

    fn stop(&mut self, request: &Request) -> Reply {
        let current_gen = self.generation.load(Ordering::Acquire);
        self.cancel_generation.store(current_gen, Ordering::Release);
        self.hud
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hide();

        let Some(active) = take_session(&self.session, &self.setup_pending, None) else {
            let status = self.idle_status();
            emit_state_event(&status);
            return serialize_reply(&status);
        };

        let request_id = request.id.clone();
        let setup_pending = self.setup_pending.clone();
        let target_duration = self.settings.buffer_duration_seconds;
        let _ = std::thread::Builder::new()
            .name("linux-replay-stop".into())
            .spawn(move || {
                finalize_stop(active, request_id, setup_pending, target_duration);
            });
        Reply::Deferred
    }

    fn save(&mut self, request: &Request) -> Reply {
        let wire: InstantReplaySaveRequest = match params(request) {
            Ok(wire) => wire,
            Err((code, message)) => return Reply::Now(Err((code, message))),
        };
        if let Err(message) = wire.validate() {
            return reply_error("INVALID_PARAMS", message);
        }

        let (ring, saving_count, codec_slot, container, ffmpeg_binary) = {
            let guard = self
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(active) = guard
                .as_ref()
                .filter(|active| active.control.frames.load(Ordering::Acquire) > 0)
            else {
                return reply_error("INVALID_STATE", "instant replay is not active");
            };
            (
                active.ring.clone(),
                active.saving_count.clone(),
                active.codec.clone(),
                active.configured_container,
                active.ffmpeg_binary.clone(),
            )
        };

        let duration_override_ms = wire.duration_seconds.map(|s| u64::from(s) * 1_000);
        let snapshot = {
            let guard = ring
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.snapshot_for_save(duration_override_ms)
        };
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(message) => return reply_error("BUFFER_EMPTY", &message),
        };

        let codec_name = codec_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_str()
            .to_string();
        saving_count.fetch_add(1, Ordering::SeqCst);
        let saving_guard = SavingGuard(saving_count);

        let request_id = request.id.clone();
        let output_path = wire.output_path;
        let hud = self.hud.clone();
        let spawned = std::thread::Builder::new()
            .name("linux-replay-save".into())
            .spawn(move || {
                let _saving_guard = saving_guard;
                match save_snapshot_to_path(
                    &snapshot,
                    Path::new(&output_path),
                    container,
                    &ffmpeg_binary,
                ) {
                    Ok(saved) => {
                        hud.lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .flash_saved(None);
                        let result = InstantReplaySaveResult {
                            output_path,
                            duration_ms: saved.duration_ms,
                            bytes_written: saved.bytes_written,
                            codec: Some(codec_name),
                        };
                        if let Ok(payload) = serde_json::to_value(&result) {
                            respond_success(&request_id, payload.clone());
                            send_event(INSTANT_REPLAY_SAVED_EVENT, Some(payload));
                        } else {
                            respond_error(
                                &request_id,
                                "INTERNAL_ERROR",
                                "failed to serialize replay save result",
                            );
                        }
                    }
                    Err(message) => {
                        respond_error(&request_id, "SAVE_FAILED", &message);
                        send_event(
                            INSTANT_REPLAY_ERROR_EVENT,
                            Some(json!({ "code": "SAVE_FAILED", "message": message })),
                        );
                    }
                }
            });

        match spawned {
            Ok(_) => Reply::Deferred,
            Err(error) => reply_error(
                "SAVE_FAILED",
                &format!("could not spawn replay save thread: {error}"),
            ),
        }
    }

    fn status(&self) -> Reply {
        let status = {
            let guard = self
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match guard
                .as_ref()
                .filter(|active| active.control.frames.load(Ordering::Acquire) > 0)
            {
                Some(active) => active.status(),
                None => self.idle_status(),
            }
        };
        serialize_reply(&status)
    }

    fn configure(&mut self, request: &Request) -> Reply {
        let wire: InstantReplayConfigureRequest = match params(request) {
            Ok(wire) => wire,
            Err((code, message)) => return Reply::Now(Err((code, message))),
        };
        if let Err(message) = wire.validate() {
            return reply_error("INVALID_PARAMS", message);
        }

        if let Some(seconds) = wire.buffer_duration_seconds {
            self.settings.buffer_duration_seconds = normalize_replay_duration_seconds(seconds);
        }
        if let Some(mb) = wire.max_ram_mb {
            self.settings.max_ram_mb = normalize_replay_max_ram_mb(mb);
        }
        if let Some(spill) = wire.disk_spill_enabled {
            self.settings.disk_spill_enabled = spill;
        }

        {
            let mut hud = self
                .hud
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut next = hud.config().clone();
            if wire.buffer_duration_seconds.is_some() {
                next.label = format_replay_label(self.settings.buffer_duration_seconds);
            }
            if let Some(mode) = wire.hud_mode.as_deref() {
                next.mode = normalize_replay_hud_mode(mode);
            }
            if let Some(corner) = wire.hud_corner.as_deref() {
                next.corner = normalize_replay_hud_corner(corner);
            }
            if let Some(dark) = wire.dark {
                next.dark = dark;
            }
            if let Some(accent) = wire.accent_color.as_deref() {
                next.accent_color = normalize_hex_color(Some(accent));
            }
            hud.update_config(next);
        }

        let status = {
            let mut guard = self
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match guard.as_mut() {
                Some(active) => {
                    if let Some(seconds) = wire.buffer_duration_seconds {
                        active.buffer_duration_seconds = normalize_replay_duration_seconds(seconds);
                    }
                    if let Some(mb) = wire.max_ram_mb {
                        active.max_ram_mb = normalize_replay_max_ram_mb(mb);
                    }
                    if let Some(spill) = wire.disk_spill_enabled {
                        active.disk_spill_enabled = spill;
                    }
                    if wire.buffer_duration_seconds.is_some()
                        || wire.max_ram_mb.is_some()
                        || wire.disk_spill_enabled.is_some()
                    {
                        let ring_config = build_ring_config(
                            active.buffer_duration_seconds,
                            active.max_ram_mb,
                            active.disk_spill_enabled,
                        );
                        active
                            .ring
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .reconfigure(ring_config);
                    }
                    if let Some(include_audio) = wire.include_audio
                        && let Some(direct) = active.direct_audio.as_mut()
                        && let Err(error) = direct.set_system_audio(include_audio)
                    {
                        eprintln!("[instant-replay] could not update system audio: {error}");
                    }
                    if wire.mic_enabled.is_some() || wire.mic_device_id.is_some() {
                        let next_enabled = wire.mic_enabled.unwrap_or(active.mic_enabled);
                        let next_device = wire
                            .mic_device_id
                            .clone()
                            .or_else(|| active.mic_device_id.clone());
                        let applied = match active.direct_audio.as_mut() {
                            Some(direct) => {
                                direct.set_microphone(next_enabled, next_device.as_deref())
                            }
                            None => Ok(()),
                        };
                        match applied {
                            Ok(()) => {
                                active.mic_enabled = next_enabled;
                                active.mic_device_id = next_device;
                            }
                            Err(error) => {
                                eprintln!(
                                    "[instant-replay] could not update microphone audio: {error}"
                                );
                            }
                        }
                    }
                    if active.control.frames.load(Ordering::Acquire) > 0 {
                        active.status()
                    } else {
                        idle_status_for(active.buffer_duration_seconds)
                    }
                }
                None => self.idle_status(),
            }
        };

        emit_state_event(&status);
        serialize_reply(&status)
    }

    fn set_hud(&mut self, request: &Request) -> Reply {
        let wire: InstantReplayHudRequest = match params(request) {
            Ok(wire) => wire,
            Err((code, message)) => return Reply::Now(Err((code, message))),
        };
        if let Err(message) = wire.validate() {
            return reply_error("INVALID_PARAMS", message);
        }
        let visible = self
            .hud
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .apply_request(&wire);
        Reply::Now(Ok(Some(json!({ "visible": visible }))))
    }
}

impl Drop for InstantReplayModule {
    fn drop(&mut self) {
        let current_gen = self.generation.load(Ordering::Acquire);
        self.cancel_generation.store(current_gen, Ordering::Release);
        self.hud
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hide();
        self.session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

impl Module for InstantReplayModule {
    fn name(&self) -> &'static str {
        INSTANT_REPLAY_MODULE
    }

    fn handle(&mut self, request: &Request) -> Reply {
        match InstantReplayMethod::parse(&request.method) {
            Some(InstantReplayMethod::Start) => self.start(request),
            Some(InstantReplayMethod::Stop) => self.stop(request),
            Some(InstantReplayMethod::Save) => self.save(request),
            Some(InstantReplayMethod::Status) => self.status(),
            Some(InstantReplayMethod::Configure) => self.configure(request),
            Some(InstantReplayMethod::SetHud) => self.set_hud(request),
            None => method_not_found(&request.method),
        }
    }
}

struct SavingGuard(Arc<AtomicUsize>);

impl Drop for SavingGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn idle_status_for(target_duration_seconds: u32) -> InstantReplayStatus {
    InstantReplayStatus {
        active: false,
        buffered_seconds: 0.0,
        target_duration_seconds,
        ram_bytes: 0,
        disk_bytes: 0,
        codec: None,
        hardware: false,
        saving: false,
    }
}

fn emit_state_event(status: &InstantReplayStatus) {
    if let Ok(payload) = serde_json::to_value(status) {
        send_event(INSTANT_REPLAY_STATE_EVENT, Some(payload));
    }
}

fn serialize_reply<T: serde::Serialize>(value: &T) -> Reply {
    match serde_json::to_value(value) {
        Ok(payload) => Reply::Now(Ok(Some(payload))),
        Err(error) => reply_error("INTERNAL_ERROR", &format!("{error}")),
    }
}

#[cfg(feature = "wayland")]
const WAYLAND_ACTIVE_WINDOW_UNSUPPORTED: &str =
    "active-window instant replay on Wayland requires Hyprland or Sway";

fn validate_start_request(
    backend: Backend,
    wire: &InstantReplayStartRequest,
) -> Result<(), (&'static str, &'static str)> {
    #[cfg(feature = "wayland")]
    let wayland_window_supported = crate::wayland_windows::is_supported();
    #[cfg(not(feature = "wayland"))]
    let wayland_window_supported = false;
    validate_start_request_with(backend, wire, wayland_window_supported)
}

fn validate_start_request_with(
    backend: Backend,
    wire: &InstantReplayStartRequest,
    wayland_window_supported: bool,
) -> Result<(), (&'static str, &'static str)> {
    if let Err(message) = wire.validate() {
        return Err(("INVALID_PARAMS", message));
    }
    match backend {
        Backend::Headless => Err((
            "CONFIGURATION_ERROR",
            "instant replay needs an X11 or Wayland graphical session",
        )),
        #[cfg(feature = "wayland")]
        Backend::Wayland if wire.resolved_capture_mode() == "active-window" => {
            if wayland_window_supported {
                Ok(())
            } else {
                Err(("UNSUPPORTED", WAYLAND_ACTIVE_WINDOW_UNSUPPORTED))
            }
        }
        #[cfg(not(feature = "wayland"))]
        Backend::Wayland => {
            let _ = wayland_window_supported;
            Err((
                "CONFIGURATION_ERROR",
                "Wayland capture support was not included in this build",
            ))
        }
        _ => Ok(()),
    }
}

fn is_excluded_replay_pid(pid: u32, excluded_pids: &[u32]) -> bool {
    pid == 0 || pid == std::process::id() || excluded_pids.contains(&pid)
}

#[cfg(any(feature = "wayland", test))]
fn intersect_window_crop(
    window: CaptureRect,
    monitor_origin: poratake_daemon_common::geometry::DisplayOrigin,
    scale: (f64, f64),
    frame_size: (u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    if !window.has_positive_size()
        || frame_size.0 == 0
        || frame_size.1 == 0
        || !scale.0.is_finite()
        || !scale.1.is_finite()
        || scale.0 <= 0.0
        || scale.1 <= 0.0
    {
        return None;
    }
    let fw = f64::from(frame_size.0);
    let fh = f64::from(frame_size.1);
    let left = (i64::from(window.x) - i64::from(monitor_origin.x)) as f64 * scale.0;
    let top = (i64::from(window.y) - i64::from(monitor_origin.y)) as f64 * scale.1;
    let right = (i64::from(window.x) + i64::from(window.width) - i64::from(monitor_origin.x))
        as f64
        * scale.0;
    let bottom = (i64::from(window.y) + i64::from(window.height) - i64::from(monitor_origin.y))
        as f64
        * scale.1;
    if right <= 0.0 || left >= fw || bottom <= 0.0 || top >= fh {
        return None;
    }
    let x0 = left.round().clamp(0.0, fw) as u32;
    let y0 = top.round().clamp(0.0, fh) as u32;
    let x1 = right.round().clamp(0.0, fw) as u32;
    let y1 = bottom.round().clamp(0.0, fh) as u32;
    let width = x1.saturating_sub(x0);
    let height = y1.saturating_sub(y0);
    if width < 2 || height < 2 {
        return None;
    }
    Some((x0, y0, width, height))
}

fn letterbox_rgba_slice(
    src_bytes: &[u8],
    src_img_w: u32,
    crop: (u32, u32, u32, u32),
    target_width: u32,
    target_height: u32,
) -> RgbaImage {
    let target_width = target_width.max(2);
    let target_height = target_height.max(2);
    let (crop_x, crop_y, crop_w, crop_h) = (crop.0, crop.1, crop.2.max(1), crop.3.max(1));
    let scale = (f64::from(target_width) / f64::from(crop_w))
        .min(f64::from(target_height) / f64::from(crop_h));
    let fit_w = (f64::from(crop_w) * scale)
        .round()
        .clamp(1.0, f64::from(target_width)) as u32;
    let fit_h = (f64::from(crop_h) * scale)
        .round()
        .clamp(1.0, f64::from(target_height)) as u32;
    let offset_x = (target_width - fit_w) / 2;
    let offset_y = (target_height - fit_h) / 2;
    let mut canvas =
        RgbaImage::from_pixel(target_width, target_height, image::Rgba([0, 0, 0, 255]));
    let dst_bytes = canvas.as_mut();
    let src_stride = (src_img_w.max(1) as usize) * 4;
    let dst_stride = (target_width as usize) * 4;
    let x_lut: Vec<usize> = (0..fit_w)
        .map(|dx| {
            let sx = ((u64::from(dx) * u64::from(crop_w)) / u64::from(fit_w.max(1)))
                .min(u64::from(crop_w - 1)) as u32;
            ((crop_x + sx) as usize) * 4
        })
        .collect();
    for dy in 0..fit_h {
        let sy = ((u64::from(dy) * u64::from(crop_h)) / u64::from(fit_h.max(1)))
            .min(u64::from(crop_h - 1)) as u32;
        let row_offset = ((crop_y + sy) as usize) * src_stride;
        let dst_row_start = ((offset_y + dy) as usize) * dst_stride + (offset_x as usize) * 4;
        for (dx, &sx_off) in x_lut.iter().enumerate() {
            let src_off = row_offset + sx_off;
            let dst_off = dst_row_start + dx * 4;
            dst_bytes[dst_off..dst_off + 4].copy_from_slice(&src_bytes[src_off..src_off + 4]);
        }
    }
    canvas
}

#[cfg(any(feature = "wayland", test))]
fn letterbox_rgba_region(
    source: Arc<RgbaImage>,
    crop: (u32, u32, u32, u32),
    target_width: u32,
    target_height: u32,
) -> Arc<RgbaImage> {
    let target_width = target_width.max(2);
    let target_height = target_height.max(2);
    if crop == (0, 0, source.width(), source.height())
        && source.width() == target_width
        && source.height() == target_height
    {
        return source;
    }
    let cx = crop.0.min(source.width().saturating_sub(1));
    let cy = crop.1.min(source.height().saturating_sub(1));
    let cw = crop.2.clamp(1, source.width().saturating_sub(cx));
    let ch = crop.3.clamp(1, source.height().saturating_sub(cy));
    Arc::new(letterbox_rgba_slice(
        source.as_raw(),
        source.width(),
        (cx, cy, cw, ch),
        target_width,
        target_height,
    ))
}

fn letterbox_rgba_into(source: &RgbaImage, target_width: u32, target_height: u32) -> RgbaImage {
    let target_width = target_width.max(2);
    let target_height = target_height.max(2);
    if source.width() == target_width && source.height() == target_height {
        return source.clone();
    }
    letterbox_rgba_slice(
        source.as_raw(),
        source.width(),
        (0, 0, source.width(), source.height()),
        target_width,
        target_height,
    )
}

#[cfg(feature = "wayland")]
struct WaylandActiveWindowPoller {
    bounds: Arc<Mutex<Option<CaptureRect>>>,
    stop: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

#[cfg(feature = "wayland")]
impl WaylandActiveWindowPoller {
    fn start(excluded_pids: Vec<u32>) -> Self {
        let initial = crate::wayland_windows::active_window_bounds(&excluded_pids);
        let bounds = Arc::new(Mutex::new(initial));
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_bounds = bounds.clone();
        let worker_stop = stop.clone();
        let thread = std::thread::Builder::new()
            .name("wayland-active-window-poll".into())
            .spawn(move || {
                let (lock, cvar) = &*worker_stop;
                let mut stopped = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                while !*stopped {
                    let (next, _) = cvar
                        .wait_timeout(stopped, Duration::from_millis(150))
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    stopped = next;
                    if *stopped {
                        break;
                    }
                    drop(stopped);
                    let polled = crate::wayland_windows::active_window_bounds(&excluded_pids);
                    *worker_bounds
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = polled;
                    stopped = lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            })
            .ok();
        Self {
            bounds,
            stop,
            thread,
        }
    }

    fn current(&self) -> Option<CaptureRect> {
        *self
            .bounds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(feature = "wayland")]
impl Drop for WaylandActiveWindowPoller {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.stop;
        *lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        cvar.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn active_x11_window(
    connection: &xcb::Connection,
    root: xcb::x::Window,
    active_atom: xcb::x::Atom,
    pid_atom: xcb::x::Atom,
    excluded_pids: &[u32],
) -> Option<(xcb::x::Window, u16, u16)> {
    let active_reply = crate::capture::x11_property(connection, root, active_atom).ok()?;
    if active_reply.format() != 32 {
        return None;
    }
    let window = active_reply.value::<xcb::x::Window>().first().copied()?;
    if xcb::Xid::resource_id(&window) == 0 || window == root {
        return None;
    }
    let pid = crate::capture::x11_property(connection, window, pid_atom)
        .ok()
        .filter(|reply| reply.format() == 32)
        .and_then(|reply| reply.value::<u32>().first().copied())
        .unwrap_or(0);
    if is_excluded_replay_pid(pid, excluded_pids) {
        return None;
    }
    let geometry = connection
        .wait_for_reply(connection.send_request(&xcb::x::GetGeometry {
            drawable: xcb::x::Drawable::Window(window),
        }))
        .ok()?;
    if geometry.width() < 2 || geometry.height() < 2 {
        return None;
    }
    Some((window, geometry.width(), geometry.height()))
}

pub(crate) fn select_display_rect(
    displays: &[DisplayInfo],
    display_id: Option<u32>,
) -> Option<(CaptureRect, usize)> {
    if let Some(id) = display_id
        && let Some(display) = displays.get(id as usize)
    {
        return Some((display.rect, id as usize));
    }
    if let Some((index, display)) = displays
        .iter()
        .enumerate()
        .find(|(_, display)| display.primary)
    {
        return Some((display.rect, index));
    }
    displays.first().map(|display| (display.rect, 0))
}

fn replay_spill_dir() -> PathBuf {
    std::env::temp_dir().join(format!("poratake-replay-linux-{}", std::process::id()))
}

fn build_ring_config(
    buffer_duration_seconds: u32,
    max_ram_mb: u32,
    disk_spill_enabled: bool,
) -> ReplayRingConfig {
    ReplayRingConfig {
        max_duration_ms: u64::from(normalize_replay_duration_seconds(buffer_duration_seconds))
            .saturating_mul(1_000),
        max_ram_bytes: (normalize_replay_max_ram_mb(max_ram_mb) as usize)
            .saturating_mul(1024 * 1024),
        spill_dir: disk_spill_enabled.then(replay_spill_dir),
    }
}

fn replay_audio_fifo_path(generation: u64) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "poratake-replay-audio-{}-{generation}-{nanos}.pcm",
        std::process::id()
    ))
}

fn normalize_configured_container(container: Option<&str>) -> Option<&'static str> {
    match container? {
        "mkv" => Some("mkv"),
        "mov" => Some("mov"),
        _ => Some("mp4"),
    }
}

fn has_mkv_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mkv"))
}

pub(crate) fn save_snapshot_to_path(
    snapshot: &ReplaySaveSnapshot,
    output_path: &Path,
    configured_container: Option<&'static str>,
    ffmpeg_binary: &Path,
) -> Result<SavedReplayFile, String> {
    let wants_mkv = configured_container == Some("mkv") || has_mkv_extension(output_path);
    if !wants_mkv {
        return snapshot.write_to_path(output_path);
    }

    let file_name = output_path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "output path must include a file name".to_string())?;
    let parent = output_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("failed to create replay output directory: {error}"))?;

    let temp_id = NEXT_SAVE_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let temp_mp4 = parent.join(format!(".{file_name}.poratake-replay-{pid}-{temp_id}.mp4"));
    let temp_mkv = parent.join(format!(".{file_name}.poratake-replay-{pid}-{temp_id}.mkv"));

    let written = snapshot.write_to_path(&temp_mp4)?;
    let remux_output = Command::new(ffmpeg_binary)
        .args(ffmpeg::quiet_args())
        .arg("-y")
        .arg("-i")
        .arg(&temp_mp4)
        .args(["-c", "copy", "-f", "matroska"])
        .arg(&temp_mkv)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();
    let _ = std::fs::remove_file(&temp_mp4);

    let output = match remux_output {
        Ok(output) => output,
        Err(error) => {
            let _ = std::fs::remove_file(&temp_mkv);
            return Err(format!("failed to invoke FFmpeg for MKV remux: {error}"));
        }
    };
    if !output.status.success() {
        let _ = std::fs::remove_file(&temp_mkv);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        let message = if detail.is_empty() {
            "FFmpeg MKV remux failed".to_string()
        } else {
            format!("FFmpeg MKV remux failed: {detail}")
        };
        return Err(message);
    }

    if let Err(error) = std::fs::rename(&temp_mkv, output_path) {
        let _ = std::fs::remove_file(&temp_mkv);
        return Err(format!("failed to finalize MKV replay file: {error}"));
    }
    let bytes_written = std::fs::metadata(output_path)
        .map(|metadata| metadata.len())
        .unwrap_or(written.bytes_written);
    Ok(SavedReplayFile {
        duration_ms: written.duration_ms,
        bytes_written,
        fragment_count: written.fragment_count,
    })
}

fn spawn_stdout_reader(stdout: ChildStdout, ring: Arc<Mutex<Fmp4ReplayRing>>) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("linux-replay-reader".into())
        .spawn(move || {
            let mut reader = stdout;
            let mut buffer = vec![0u8; STDOUT_READ_BUFFER_BYTES];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        let mut guard = ring
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        guard.push_bytes(&buffer[..read]);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        })
        .expect("spawn replay stdout reader thread")
}

fn spawn_replay_ffmpeg(
    binary: &Path,
    spec: &ReplayEncoderArgs,
    ring: Arc<Mutex<Fmp4ReplayRing>>,
) -> Option<(Child, ChildStdin, JoinHandle<()>)> {
    let args = build_fmp4_replay_args(spec);
    let (child, stdin, stdout) = spawn_ffmpeg_piped(binary, &args, None, true, "instant-replay")?;
    let reader = spawn_stdout_reader(stdout?, ring);
    Some((child, stdin, reader))
}

struct ReplaySoftwareFallback {
    binary: PathBuf,
    spec: ReplayEncoderArgs,
    ring: Arc<Mutex<Fmp4ReplayRing>>,
    child: Arc<Mutex<Child>>,
    reader_join: Arc<Mutex<Option<JoinHandle<()>>>>,
    active_codec: Arc<Mutex<LinuxVideoCodec>>,
    active_hardware: Arc<AtomicBool>,
    failed_label: &'static str,
}

fn swap_replay_to_software(fallback: ReplaySoftwareFallback) -> Option<ChildStdin> {
    {
        let mut child = fallback
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = child.kill();
        let _ = child.wait();
    }
    let old_reader = fallback
        .reader_join
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(join) = old_reader {
        let _ = join.join();
    }
    fallback
        .ring
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
    eprintln!(
        "[instant-replay] encoder {} failed on first frame; falling back to libx264",
        fallback.failed_label
    );
    let mut sw_spec = fallback.spec;
    sw_spec.encoder = x264_encoder();
    let (new_child, new_stdin, new_reader) =
        spawn_replay_ffmpeg(&fallback.binary, &sw_spec, fallback.ring)?;
    *fallback
        .child
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = new_child;
    *fallback
        .reader_join
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(new_reader);
    *fallback
        .active_codec
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = sw_spec.encoder.codec;
    fallback.active_hardware.store(false, Ordering::Release);
    Some(new_stdin)
}

type FrameGrabber = Box<dyn FnMut() -> anyhow::Result<Arc<RgbaImage>>>;

struct OpenedCapture {
    grab_frame: FrameGrabber,
    grab_rect: CaptureRect,
    display_rect: Option<CaptureRect>,
    display_index: Option<usize>,
}

fn empty_rect() -> CaptureRect {
    CaptureRect {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    }
}

fn open_capture_source(
    backend: Backend,
    display_id: Option<u32>,
    capture_mode: &str,
    excluded_pids: &[u32],
    frame_rate: u32,
    capture_cursor: bool,
) -> Result<OpenedCapture, (&'static str, String)> {
    match backend {
        Backend::X11 => {
            let _ = (frame_rate, capture_cursor);
            let selected = list_displays(Backend::X11)
                .ok()
                .and_then(|displays| select_display_rect(&displays, display_id));
            let target_rect = selected.map(|(rect, _)| rect).unwrap_or_else(empty_rect);
            let display_index = selected.map(|(_, index)| index);
            let region = x11_region_source(target_rect)
                .map_err(|error| ("CAPTURE_ERROR", format!("{error:#}")))?;
            let grab = if target_rect.has_positive_size() {
                target_rect
            } else {
                CaptureRect {
                    x: i32::from(region.crtc_x),
                    y: i32::from(region.crtc_y),
                    width: i32::from(region.crtc_width),
                    height: i32::from(region.crtc_height),
                }
            };
            let grab_frame: FrameGrabber = if capture_mode == "active-window" {
                let target_w = grab.width.max(2) as u32;
                let target_h = grab.height.max(2) as u32;
                let active_atom =
                    crate::capture::x11_atom(&region.connection, "_NET_ACTIVE_WINDOW")
                        .map_err(|error| ("CAPTURE_ERROR", format!("{error:#}")))?;
                let pid_atom = crate::capture::x11_atom(&region.connection, "_NET_WM_PID")
                    .map_err(|error| ("CAPTURE_ERROR", format!("{error:#}")))?;
                let excluded = excluded_pids.to_vec();
                let mut last_frame: Option<Arc<RgbaImage>> = None;
                Box::new(move || {
                    let screen = region.screen()?;
                    if let Some((window, width, height)) = active_x11_window(
                        &region.connection,
                        screen.root(),
                        active_atom,
                        pid_atom,
                        &excluded,
                    ) && let Ok(captured) = capture_x11_drawable(
                        &region.connection,
                        screen,
                        xcb::x::Drawable::Window(window),
                        0,
                        0,
                        width,
                        height,
                    ) {
                        let fitted = Arc::new(letterbox_rgba_into(&captured, target_w, target_h));
                        last_frame = Some(fitted.clone());
                        return Ok(fitted);
                    }
                    if let Some(previous) = last_frame.clone() {
                        return Ok(previous);
                    }
                    let fallback = capture_x11_drawable(
                        &region.connection,
                        screen,
                        xcb::x::Drawable::Window(screen.root()),
                        grab.x as i16,
                        grab.y as i16,
                        grab.width as u16,
                        grab.height as u16,
                    )
                    .map(Arc::new)?;
                    last_frame = Some(fallback.clone());
                    Ok(fallback)
                })
            } else {
                Box::new(move || {
                    let screen = region.screen()?;
                    capture_x11_drawable(
                        &region.connection,
                        screen,
                        xcb::x::Drawable::Window(screen.root()),
                        grab.x as i16,
                        grab.y as i16,
                        grab.width as u16,
                        grab.height as u16,
                    )
                    .map(Arc::new)
                })
            };
            Ok(OpenedCapture {
                grab_frame,
                grab_rect: grab,
                display_rect: Some(grab),
                display_index,
            })
        }
        Backend::Wayland => {
            #[cfg(feature = "wayland")]
            {
                if capture_mode == "active-window" && !crate::wayland_windows::is_supported() {
                    return Err(("UNSUPPORTED", WAYLAND_ACTIVE_WINDOW_UNSUPPORTED.into()));
                }
                let selected = display_id.and_then(|_| {
                    list_displays(Backend::Wayland)
                        .ok()
                        .and_then(|displays| select_display_rect(&displays, display_id))
                });
                let target_rect = selected.map(|(rect, _)| rect).unwrap_or_else(empty_rect);
                let display_index = selected.map(|(_, index)| index);
                let source = crate::screencast::RecordingSource::open(
                    target_rect,
                    frame_rate,
                    capture_cursor,
                    false,
                    false,
                )
                .map_err(|error| ("CONFIGURATION_ERROR", format!("{error:#}")))?;
                let (width, height) = source.size();
                let grab = CaptureRect {
                    x: 0,
                    y: 0,
                    width: width as i32,
                    height: height as i32,
                };
                let grab_frame: FrameGrabber = if capture_mode == "active-window" {
                    let poller = WaylandActiveWindowPoller::start(excluded_pids.to_vec());
                    let mut last_frame: Option<Arc<RgbaImage>> = None;
                    Box::new(move || {
                        let frame = source.next_frame()?;
                        let origin = source.logical_origin();
                        let scale = source.scale();
                        if let Some(window) = poller.current()
                            && let Some(crop) =
                                intersect_window_crop(window, origin, scale, frame.dimensions())
                        {
                            let fitted = letterbox_rgba_region(frame, crop, width, height);
                            last_frame = Some(fitted.clone());
                            return Ok(fitted);
                        }
                        if let Some(previous) = last_frame.clone() {
                            return Ok(previous);
                        }
                        last_frame = Some(frame.clone());
                        Ok(frame)
                    })
                } else {
                    Box::new(move || source.next_frame())
                };
                Ok(OpenedCapture {
                    grab_frame,
                    grab_rect: grab,
                    display_rect: selected.map(|(rect, _)| rect),
                    display_index,
                })
            }
            #[cfg(not(feature = "wayland"))]
            {
                let _ = (display_id, frame_rate, capture_cursor);
                Err((
                    "CONFIGURATION_ERROR",
                    "Wayland capture support was not included in this build".into(),
                ))
            }
        }
        Backend::Headless => Err((
            "CONFIGURATION_ERROR",
            "instant replay needs an X11 or Wayland graphical session".into(),
        )),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Session setup moves owned state into the background replay worker"
)]
fn run_replay_session(
    backend: Backend,
    wire: InstantReplayStartRequest,
    ffmpeg_binary: PathBuf,
    generation: u64,
    hud_config: HudConfig,
    session_slot: Arc<Mutex<Option<ActiveReplay>>>,
    setup_pending: Arc<Mutex<Option<u64>>>,
    cancel_generation: Arc<AtomicU64>,
    hud: Arc<Mutex<ReplayHud>>,
    request_id: String,
) {
    let frame_rate = wire.resolved_frame_rate();
    let capture_cursor = wire.capture_cursor.unwrap_or(true);
    let capture_mode = wire.resolved_capture_mode();
    let excluded_pids = wire.excluded_pids.as_deref().unwrap_or(&[]);
    let opened = match open_capture_source(
        backend,
        wire.display_id,
        capture_mode,
        excluded_pids,
        frame_rate,
        capture_cursor,
    ) {
        Ok(opened) => opened,
        Err((code, message)) => {
            clear_setup_pending(&setup_pending, generation);
            respond_error(&request_id, code, &message);
            return;
        }
    };

    if cancel_generation.load(Ordering::Acquire) >= generation {
        clear_setup_pending(&setup_pending, generation);
        respond_error(
            &request_id,
            "START_CANCELLED",
            "instant replay stopped before starting",
        );
        return;
    }

    let encoded_size = even_video_dimensions((
        opened.grab_rect.width as u32,
        opened.grab_rect.height as u32,
    ));
    let output_size = resolve_scaled_dimensions(
        encoded_size.0,
        encoded_size.1,
        wire.output_width,
        wire.output_height,
    );
    let mut raw_grab = opened.grab_frame;
    let grab_frame: FrameGrabber = Box::new(move || pad_video_frame(raw_grab()?, encoded_size));

    let requested_codec = wire.codec.as_deref().unwrap_or("auto");
    let Some(selected_encoder) = resolve_recording_encoder(&ffmpeg_binary, requested_codec) else {
        clear_setup_pending(&setup_pending, generation);
        respond_error(
            &request_id,
            "CONFIGURATION_ERROR",
            "instant replay on Linux needs FFmpeg with a working hardware video encoder or libx264 on PATH (or PORATAKE_FFMPEG_PATH)",
        );
        return;
    };
    let x264_available = ffmpeg::probe_linux_video_capabilities(&ffmpeg_binary)
        .iter()
        .any(|cap| cap.backend == "libx264");
    let effective_bitrate_kbps = if wire.bitrate_kbps.is_some() || wire.quality_preset.is_some() {
        Some(effective_video_bitrate_kbps(
            output_size.0,
            output_size.1,
            frame_rate,
            requested_codec,
            selected_encoder.codec.as_str(),
            wire.quality_preset.as_deref(),
            wire.bitrate_kbps,
        ))
    } else {
        None
    };
    let rate = resolve_video_rate(None, effective_bitrate_kbps, wire.quality_level);

    let include_audio = wire.include_audio.unwrap_or(true);
    let mic_enabled = wire.mic_enabled.unwrap_or(false);
    let mic_device_id = wire.mic_device_id.clone();
    let (direct_audio, audio_pipe) = if include_audio || mic_enabled {
        let fifo_path = replay_audio_fifo_path(generation);
        match DirectAudioPipeline::start(
            include_audio,
            mic_enabled,
            mic_device_id.as_deref(),
            fifo_path,
        ) {
            Ok(pipeline) => {
                let pipe = ReplayAudioPipe::pcm_s16le(pipeline.fifo_path());
                (Some(pipeline), Some(pipe))
            }
            Err(error) => {
                eprintln!(
                    "[instant-replay] PipeWire audio unavailable ({error}); continuing video-only"
                );
                (None, None)
            }
        }
    } else {
        (None, None)
    };

    let buffer_duration_seconds = wire.resolved_buffer_duration_seconds();
    let max_ram_mb = wire.resolved_max_ram_mb();
    let disk_spill_enabled = wire.disk_spill_enabled.unwrap_or(false);
    let ring = Arc::new(Mutex::new(Fmp4ReplayRing::new(build_ring_config(
        buffer_duration_seconds,
        max_ram_mb,
        disk_spill_enabled,
    ))));

    let encoder_spec = ReplayEncoderArgs {
        encoder: selected_encoder.clone(),
        pixel_format: "rgba".into(),
        src_width: encoded_size.0,
        src_height: encoded_size.1,
        out_width: output_size.0,
        out_height: output_size.1,
        fps: frame_rate,
        rate,
        gop_seconds: DEFAULT_REPLAY_GOP_SECONDS,
        audio_pipe,
    };

    let (child, stdin, reader, active_encoder) =
        match spawn_replay_ffmpeg(&ffmpeg_binary, &encoder_spec, ring.clone()) {
            Some((child, stdin, reader)) => (child, stdin, reader, selected_encoder),
            None if should_fallback_video_to_software(&selected_encoder, 0, x264_available) => {
                eprintln!(
                    "[instant-replay] encoder {} failed to spawn; falling back to libx264",
                    selected_encoder.label()
                );
                let fallback_encoder = x264_encoder();
                let mut fallback_spec = encoder_spec.clone();
                fallback_spec.encoder = fallback_encoder.clone();
                let Some((child, stdin, reader)) =
                    spawn_replay_ffmpeg(&ffmpeg_binary, &fallback_spec, ring.clone())
                else {
                    clear_setup_pending(&setup_pending, generation);
                    respond_error(
                        &request_id,
                        "START_FAILED",
                        "could not spawn the FFmpeg replay encoder",
                    );
                    return;
                };
                (child, stdin, reader, fallback_encoder)
            }
            None => {
                clear_setup_pending(&setup_pending, generation);
                respond_error(
                    &request_id,
                    "START_FAILED",
                    "could not spawn the FFmpeg replay encoder",
                );
                return;
            }
        };

    eprintln!(
        "[instant-replay] using {} encoder: {}",
        active_encoder.codec.as_str(),
        active_encoder.label()
    );

    let (first_frame_tx, first_frame_rx) = std::sync::mpsc::channel();
    let (fatal_tx, fatal_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let control = Arc::new(ReplayPumpControl {
        stop: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        failures: AtomicU32::new(0),
        first_frame: Mutex::new(Some(first_frame_tx)),
        done: Mutex::new(Some(done_tx)),
        pace: Mutex::new(Instant::now()),
        pace_changed: Condvar::new(),
    });

    let child = Arc::new(Mutex::new(child));
    let stdin = Arc::new(Mutex::new(Some(stdin)));
    let reader_join = Arc::new(Mutex::new(Some(reader)));
    let active_codec = Arc::new(Mutex::new(active_encoder.codec));
    let active_hardware = Arc::new(AtomicBool::new(active_encoder.is_hardware()));

    let pump_fallback =
        should_fallback_video_to_software(&active_encoder, 0, x264_available).then(|| {
            ReplaySoftwareFallback {
                binary: ffmpeg_binary.clone(),
                spec: encoder_spec,
                ring: ring.clone(),
                child: child.clone(),
                reader_join: reader_join.clone(),
                active_codec: active_codec.clone(),
                active_hardware: active_hardware.clone(),
                failed_label: active_encoder.label(),
            }
        });

    let active = ActiveReplay {
        control: control.clone(),
        child,
        stdin: stdin.clone(),
        reader_join,
        pump_done: Some(done_rx),
        ring,
        direct_audio,
        ffmpeg_binary,
        codec: active_codec,
        hardware: active_hardware,
        configured_container: normalize_configured_container(wire.container.as_deref()),
        buffer_duration_seconds,
        max_ram_mb,
        disk_spill_enabled,
        mic_enabled,
        mic_device_id,
        saving_count: Arc::new(AtomicUsize::new(0)),
        generation,
    };

    if cancel_generation.load(Ordering::Acquire) >= generation {
        drop(active);
        clear_setup_pending(&setup_pending, generation);
        respond_error(
            &request_id,
            "START_CANCELLED",
            "instant replay stopped before starting",
        );
        return;
    }

    {
        let mut slot = session_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(active);
        clear_setup_pending(&setup_pending, generation);
    }

    let watcher_slot = session_slot.clone();
    let watcher_pending = setup_pending.clone();
    let watcher_hud = hud.clone();
    let watcher_display_rect = opened.display_rect;
    let watcher_display_index = opened.display_index;
    let _ = std::thread::Builder::new()
        .name("linux-replay-watcher".into())
        .spawn(move || {
            run_replay_watcher(
                generation,
                request_id,
                buffer_duration_seconds,
                hud_config,
                watcher_display_rect,
                watcher_display_index,
                first_frame_rx,
                fatal_rx,
                watcher_slot,
                watcher_pending,
                watcher_hud,
            );
        });

    *control.pace.lock().unwrap() = Instant::now();
    run_replay_pump(
        grab_frame,
        stdin,
        control,
        frame_rate,
        fatal_tx,
        pump_fallback,
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "Watcher thread coordinates startup completion and async fatal reaping"
)]
fn run_replay_watcher(
    generation: u64,
    request_id: String,
    target_duration_seconds: u32,
    hud_config: HudConfig,
    display_rect: Option<CaptureRect>,
    display_index: Option<usize>,
    first_frame_rx: Receiver<()>,
    fatal_rx: Receiver<String>,
    session_slot: Arc<Mutex<Option<ActiveReplay>>>,
    setup_pending: Arc<Mutex<Option<u64>>>,
    hud: Arc<Mutex<ReplayHud>>,
) {
    let started = match first_frame_rx.recv_timeout(FIRST_FRAME_TIMEOUT) {
        Ok(()) => true,
        Err(_) => session_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|active| {
                active.generation == generation && active.control.frames.load(Ordering::Acquire) > 0
            }),
    };

    if !started {
        if let Some(active) = take_session(&session_slot, &setup_pending, Some(generation)) {
            hud.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .hide();
            respond_error(
                &request_id,
                "START_FAILED",
                "Instant replay worker stopped before the first frame",
            );
            cleanup_active_replay(active, setup_pending);
        } else {
            respond_error(
                &request_id,
                "START_CANCELLED",
                "Instant replay stopped before the first frame",
            );
        }
        return;
    }

    let initial_status = {
        let guard = session_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .as_ref()
            .filter(|active| active.generation == generation)
            .map(ActiveReplay::status)
    };
    let Some(status) = initial_status else {
        respond_error(
            &request_id,
            "START_CANCELLED",
            "Instant replay stopped while starting",
        );
        return;
    };

    hud.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .apply_start(hud_config, display_rect, display_index);
    if let Ok(payload) = serde_json::to_value(&status) {
        respond_success(&request_id, payload.clone());
        send_event(INSTANT_REPLAY_STATE_EVENT, Some(payload));
    } else {
        respond_error(
            &request_id,
            "INTERNAL_ERROR",
            "failed to serialize replay status",
        );
    }

    if let Ok(message) = fatal_rx.recv()
        && let Some(active) = take_session(&session_slot, &setup_pending, Some(generation))
    {
        hud.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hide();
        send_event(
            INSTANT_REPLAY_ERROR_EVENT,
            Some(json!({ "code": "CAPTURE_ERROR", "message": message })),
        );
        emit_state_event(&idle_status_for(target_duration_seconds));
        cleanup_active_replay(active, setup_pending);
    }
}

fn run_replay_pump(
    mut grab_frame: FrameGrabber,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    control: Arc<ReplayPumpControl>,
    frame_rate: u32,
    fatal: Sender<String>,
    mut fallback: Option<ReplaySoftwareFallback>,
) {
    let frame_interval = Duration::from_secs_f64(1.0 / f64::from(frame_rate.max(1)));
    let mut last_frame: Option<Arc<RgbaImage>> = None;

    loop {
        if control.stop.load(Ordering::Acquire) {
            break;
        }

        let missed_repeats = {
            let mut next_at = control
                .pace
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if control.stop.load(Ordering::Acquire) {
                break;
            }
            let now = Instant::now();
            if *next_at < now {
                if last_frame.is_some() {
                    missed_frame_slots(now.saturating_duration_since(*next_at), frame_interval)
                        .min(MAX_CATCHUP_REPEATS)
                } else {
                    *next_at = now;
                    0
                }
            } else {
                let mut guard = next_at;
                loop {
                    if control.stop.load(Ordering::Acquire) {
                        break;
                    }
                    let remaining = guard.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    let (next_guard, _) = control
                        .pace_changed
                        .wait_timeout(guard, remaining)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard = next_guard;
                }
                if control.stop.load(Ordering::Acquire) {
                    break;
                }
                0
            }
        };

        if missed_repeats > 0
            && let Some(prev) = last_frame.as_ref()
        {
            match emit_repeat_frames(
                missed_repeats,
                prev,
                &stdin,
                || control.stop.load(Ordering::Acquire),
                || {
                    control.frames.fetch_add(1, Ordering::SeqCst);
                    *control.pace.lock().unwrap() += frame_interval;
                },
            ) {
                RepeatOutcome::Continue => {}
                RepeatOutcome::Interrupted | RepeatOutcome::Closed => break,
                RepeatOutcome::WriteFailed => {
                    if !control.stop.load(Ordering::Acquire) {
                        let _ = fatal.send("the replay encoder stopped unexpectedly".into());
                    }
                    control.first_frame.lock().unwrap().take();
                    break;
                }
            }
        }

        match grab_frame() {
            Ok(image) => {
                let mut pipe_guard = stdin.lock().unwrap();
                if pipe_guard.is_none() {
                    break;
                }
                let wrote = pipe_guard
                    .as_mut()
                    .is_some_and(|pipe| pipe.write_all(image.as_raw()).is_ok());
                if !wrote {
                    let recovered = if control.frames.load(Ordering::Acquire) == 0
                        && let Some(fb) = fallback.take()
                    {
                        drop(pipe_guard.take());
                        match swap_replay_to_software(fb) {
                            Some(mut new_pipe) => {
                                let ok = new_pipe.write_all(image.as_raw()).is_ok();
                                *pipe_guard = Some(new_pipe);
                                ok
                            }
                            None => false,
                        }
                    } else {
                        false
                    };
                    if !recovered {
                        if !control.stop.load(Ordering::Acquire) {
                            let _ = fatal.send("the replay encoder stopped unexpectedly".into());
                        }
                        control.first_frame.lock().unwrap().take();
                        break;
                    }
                }
                control.failures.store(0, Ordering::Release);
                if control.frames.fetch_add(1, Ordering::SeqCst) == 0
                    && let Some(sender) = control.first_frame.lock().unwrap().take()
                {
                    let _ = sender.send(());
                }
                last_frame = Some(image);
                *control.pace.lock().unwrap() += frame_interval;
            }
            Err(error) => {
                eprintln!("[instant-replay] frame grab failed: {error:#}");
                *control.pace.lock().unwrap() += frame_interval;
                let failures = control.failures.fetch_add(1, Ordering::SeqCst) + 1;
                if failures >= MAX_CONSECUTIVE_GRAB_FAILURES {
                    if !control.stop.load(Ordering::Acquire) {
                        let _ =
                            fatal.send("the replay frame source stopped delivering frames".into());
                    }
                    control.first_frame.lock().unwrap().take();
                    drop(stdin.lock().unwrap().take());
                    break;
                }
            }
        }
    }

    if let Some(done) = control.done.lock().unwrap().take() {
        let _ = done.send(());
    }
}

fn signal_pump_stop(control: &ReplayPumpControl) {
    let _pace = control
        .pace
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    control.stop.store(true, Ordering::SeqCst);
    control.pace_changed.notify_all();
}

fn take_session(
    slot: &Mutex<Option<ActiveReplay>>,
    setup_pending: &Mutex<Option<u64>>,
    generation: Option<u64>,
) -> Option<ActiveReplay> {
    let mut guard = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let active = guard.as_ref()?;
    if generation.is_some_and(|expected| active.generation != expected) {
        return None;
    }
    *setup_pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(active.generation);
    guard.take()
}

fn reserve_setup(
    slot: &Mutex<Option<ActiveReplay>>,
    setup_pending: &Mutex<Option<u64>>,
    generation: u64,
) -> bool {
    let session = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut pending = setup_pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if session.is_some() || pending.is_some() {
        return false;
    }
    *pending = Some(generation);
    true
}

fn clear_setup_pending(setup_pending: &Mutex<Option<u64>>, generation: u64) {
    let mut pending = setup_pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *pending == Some(generation) {
        *pending = None;
    }
}

fn teardown_active_replay(active: &mut ActiveReplay) -> bool {
    signal_pump_stop(&active.control);
    if let Some(direct) = active.direct_audio.as_mut() {
        direct.request_finalize();
    }
    let pump_finished = match active.pump_done.as_ref() {
        Some(done) => match done.recv_timeout(PUMP_EXIT_TIMEOUT) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => true,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let _ = active
                    .child
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .kill();
                !matches!(
                    done.recv_timeout(PUMP_EXIT_TIMEOUT),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                )
            }
        },
        None => true,
    };
    let pipe = match active.stdin.try_lock() {
        Ok(mut guard) => guard.take(),
        Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner().take(),
        Err(std::sync::TryLockError::WouldBlock) => None,
    };
    drop(pipe);
    let _ = ffmpeg::wait_for_exit(
        &mut active
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        FINALIZE_TIMEOUT,
    );
    let reader = active
        .reader_join
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(join) = reader {
        let _ = join.join();
    }
    if let Some(direct) = active.direct_audio.as_mut() {
        direct.wait_finalized();
    }
    pump_finished
}

fn release_setup_after_teardown(
    pump_finished: bool,
    pump_done: Option<Receiver<()>>,
    setup_pending: Arc<Mutex<Option<u64>>>,
    generation: u64,
) {
    if !pump_finished && let Some(done) = pump_done {
        let _ = std::thread::Builder::new()
            .name("linux-replay-cleanup".into())
            .spawn(move || {
                let _ = done.recv();
                clear_setup_pending(&setup_pending, generation);
            });
        return;
    }
    clear_setup_pending(&setup_pending, generation);
}

fn finalize_stop(
    mut active: ActiveReplay,
    request_id: String,
    setup_pending: Arc<Mutex<Option<u64>>>,
    target_duration_seconds: u32,
) {
    let generation = active.generation;
    let pump_finished = teardown_active_replay(&mut active);
    let pump_done = active.pump_done.take();
    drop(active);
    release_setup_after_teardown(pump_finished, pump_done, setup_pending, generation);

    let status = idle_status_for(target_duration_seconds);
    if let Ok(payload) = serde_json::to_value(&status) {
        respond_success(&request_id, payload.clone());
        send_event(INSTANT_REPLAY_STATE_EVENT, Some(payload));
    } else {
        respond_error(
            &request_id,
            "INTERNAL_ERROR",
            "failed to serialize replay stop status",
        );
    }
}

fn cleanup_active_replay(mut active: ActiveReplay, setup_pending: Arc<Mutex<Option<u64>>>) {
    let generation = active.generation;
    let pump_finished = teardown_active_replay(&mut active);
    let pump_done = active.pump_done.take();
    drop(active);
    release_setup_after_teardown(pump_finished, pump_done, setup_pending, generation);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn request(method: &str, params: serde_json::Value) -> Request {
        let map = serde_json::from_value(params).unwrap();
        Request {
            id: "replay-test".into(),
            module: INSTANT_REPLAY_MODULE.into(),
            method: method.into(),
            params: Some(map),
        }
    }

    fn headless_module() -> InstantReplayModule {
        InstantReplayModule::new(Backend::Headless, GtkRuntime::new(Backend::Headless))
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "poratake-linux-replay-test-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn box_u32(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    fn sample_fmp4_stream() -> Vec<u8> {
        let mut mdhd = vec![0u8; 24];
        mdhd[12..16].copy_from_slice(&90_000_u32.to_be_bytes());
        let mut tkhd = vec![0u8; 84];
        tkhd[12..16].copy_from_slice(&1_u32.to_be_bytes());
        let trak = box_u32(
            b"trak",
            &[
                box_u32(b"tkhd", &tkhd),
                box_u32(b"mdia", &box_u32(b"mdhd", &mdhd)),
            ]
            .concat(),
        );
        let mut trex = vec![0u8; 24];
        trex[4..8].copy_from_slice(&1_u32.to_be_bytes());
        trex[12..16].copy_from_slice(&90_000_u32.to_be_bytes());
        let mvex = box_u32(b"mvex", &box_u32(b"trex", &trex));
        let moov = box_u32(b"moov", &[trak, mvex].concat());
        let ftyp = box_u32(b"ftyp", b"isom\0\0\x02\0isommp41");

        let mut stream = Vec::new();
        stream.extend_from_slice(&ftyp);
        stream.extend_from_slice(&moov);

        for seq in 1..=3_u32 {
            let mut mfhd = vec![0u8; 8];
            mfhd[4..8].copy_from_slice(&seq.to_be_bytes());
            let mut tfhd = vec![0u8; 8];
            tfhd[4..8].copy_from_slice(&1_u32.to_be_bytes());
            let mut tfdt = vec![0u8; 8];
            let decode_time = (seq - 1) * 180_000;
            tfdt[4..8].copy_from_slice(&decode_time.to_be_bytes());
            let mut trun = vec![0u8; 8];
            trun[4..8].copy_from_slice(&2_u32.to_be_bytes());
            let traf = box_u32(
                b"traf",
                &[
                    box_u32(b"tfhd", &tfhd),
                    box_u32(b"tfdt", &tfdt),
                    box_u32(b"trun", &trun),
                ]
                .concat(),
            );
            let moof = box_u32(b"moof", &[box_u32(b"mfhd", &mfhd), traf].concat());
            let mdat = box_u32(b"mdat", &[seq as u8; 32]);
            stream.extend_from_slice(&moof);
            stream.extend_from_slice(&mdat);
        }
        stream
    }

    fn write_executable_script(path: &Path, body: &str) {
        std::fs::write(path, body).expect("write script");
        let mut perms = std::fs::metadata(path)
            .expect("script metadata")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).expect("chmod script");
    }

    #[test]
    fn handles_unknown_method_idle_status_and_validation_errors() {
        let mut module = headless_module();

        let unknown = module.handle(&request("bogus", json!({})));
        assert!(matches!(unknown, Reply::Now(Err((code, _))) if code == "METHOD_NOT_FOUND"));

        let Reply::Now(Ok(Some(status_val))) = module.handle(&request("status", json!({}))) else {
            panic!("status should return immediately");
        };
        let status: InstantReplayStatus =
            serde_json::from_value(status_val).expect("deserialize status");
        assert!(!status.active);
        assert_eq!(status.target_duration_seconds, 30);
        assert_eq!(status.ram_bytes, 0);
        assert_eq!(status.disk_bytes, 0);
        assert!(!status.saving);

        let invalid_start = module.handle(&request("start", json!({ "bufferDurationSeconds": 5 })));
        assert!(matches!(invalid_start, Reply::Now(Err((code, _))) if code == "INVALID_PARAMS"));

        let headless_start = module.handle(&request("start", json!({})));
        assert!(
            matches!(headless_start, Reply::Now(Err((code, _))) if code == "CONFIGURATION_ERROR")
        );

        let invalid_save = module.handle(&request("save", json!({ "outputPath": "   " })));
        assert!(matches!(invalid_save, Reply::Now(Err((code, _))) if code == "INVALID_PARAMS"));

        let idle_save = module.handle(&request("save", json!({ "outputPath": "/tmp/out.mp4" })));
        assert!(matches!(idle_save, Reply::Now(Err((code, _))) if code == "INVALID_STATE"));

        let Reply::Now(Ok(Some(stop_val))) = module.handle(&request("stop", json!({}))) else {
            panic!("idle stop should succeed cleanly");
        };
        let stopped: InstantReplayStatus =
            serde_json::from_value(stop_val).expect("deserialize stop");
        assert!(!stopped.active);
    }

    #[test]
    fn handles_configure_and_set_hud_validation_and_live_ring_reconfigure() {
        let mut module = headless_module();

        let bad_cfg = module.handle(&request("configure", json!({ "maxRamMb": 32 })));
        assert!(matches!(bad_cfg, Reply::Now(Err((code, _))) if code == "INVALID_PARAMS"));

        let bad_hud = module.handle(&request(
            "setHud",
            json!({ "visible": true, "accentColor": "not-hex" }),
        ));
        assert!(matches!(bad_hud, Reply::Now(Err((code, _))) if code == "INVALID_PARAMS"));

        let Reply::Now(Ok(Some(hud_val))) = module.handle(&request(
            "setHud",
            json!({
                "visible": true,
                "hudMode": "toast-only",
                "hudCorner": "bottom-left",
                "dark": false,
                "accentColor": "#336699"
            }),
        )) else {
            panic!("setHud should succeed");
        };
        assert_eq!(hud_val, json!({ "visible": false }));

        let Reply::Now(Ok(Some(cfg_val))) = module.handle(&request(
            "configure",
            json!({
                "bufferDurationSeconds": 120,
                "maxRamMb": 512,
                "diskSpillEnabled": true,
                "hudMode": "pill-and-toast",
                "hudCorner": "top-left"
            }),
        )) else {
            panic!("configure should succeed");
        };
        let cfg_status: InstantReplayStatus =
            serde_json::from_value(cfg_val).expect("deserialize configured status");
        assert!(!cfg_status.active);
        assert_eq!(cfg_status.target_duration_seconds, 120);

        let ring = Arc::new(Mutex::new(Fmp4ReplayRing::new(build_ring_config(
            30, 256, false,
        ))));
        ring.lock().unwrap().push_bytes(&sample_fmp4_stream());
        let child = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("placeholder child");
        let control = Arc::new(ReplayPumpControl {
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(60),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });
        *module.session.lock().unwrap() = Some(ActiveReplay {
            control,
            child: Arc::new(Mutex::new(child)),
            stdin: Arc::new(Mutex::new(None)),
            reader_join: Arc::new(Mutex::new(None)),
            pump_done: None,
            ring: ring.clone(),
            direct_audio: None,
            ffmpeg_binary: PathBuf::from("ffmpeg"),
            codec: Arc::new(Mutex::new(LinuxVideoCodec::Hevc)),
            hardware: Arc::new(AtomicBool::new(true)),
            configured_container: Some("mp4"),
            buffer_duration_seconds: 30,
            max_ram_mb: 256,
            disk_spill_enabled: false,
            mic_enabled: false,
            mic_device_id: None,
            saving_count: Arc::new(AtomicUsize::new(0)),
            generation: 1,
        });

        let Reply::Now(Ok(Some(live_cfg))) = module.handle(&request(
            "configure",
            json!({
                "bufferDurationSeconds": 90,
                "maxRamMb": 512,
                "diskSpillEnabled": true
            }),
        )) else {
            panic!("live configure should succeed");
        };
        let live_status: InstantReplayStatus =
            serde_json::from_value(live_cfg).expect("deserialize live status");
        assert!(live_status.active);
        assert_eq!(live_status.target_duration_seconds, 90);
        assert_eq!(live_status.codec.as_deref(), Some("hevc"));
        assert!(live_status.hardware);
        assert!((live_status.buffered_seconds - 6.0).abs() < 0.01);

        let updated_cfg = ring.lock().unwrap().config().clone();
        assert_eq!(updated_cfg.max_duration_ms, 90_000);
        assert_eq!(updated_cfg.max_ram_bytes, 512 * 1024 * 1024);
        assert!(updated_cfg.spill_dir.is_some());
    }

    #[test]
    fn saves_mp4_directly_and_remuxes_mkv_with_temp_cleanup() {
        let dir = unique_temp_dir("save");
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let mut ring = Fmp4ReplayRing::new(build_ring_config(30, 128, false));
        ring.push_bytes(&sample_fmp4_stream());
        let snapshot = ring.snapshot_for_save(Some(4_000)).expect("snapshot");

        let mp4_path = dir.join("clip.mp4");
        let mp4_saved = save_snapshot_to_path(
            &snapshot,
            &mp4_path,
            Some("mp4"),
            Path::new("missing-ffmpeg"),
        )
        .expect("direct mp4 save without ffmpeg");
        assert_eq!(mp4_saved.duration_ms, 4_000);
        assert_eq!(mp4_saved.fragment_count, 2);
        assert!(mp4_path.is_file());
        assert_eq!(
            std::fs::metadata(&mp4_path).expect("mp4 meta").len(),
            mp4_saved.bytes_written
        );

        let args_log = dir.join("ffmpeg-args.txt");
        let fake_ffmpeg = dir.join("fake-ffmpeg.sh");
        write_executable_script(
            &fake_ffmpeg,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\nprev=\"\"\ninput=\"\"\noutput=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"-i\" ]; then input=\"$arg\"; fi\n  prev=\"$arg\"\n  output=\"$arg\"\ndone\ncp \"$input\" \"$output\"\nexit 0\n",
                args_log.display()
            ),
        );

        let mkv_path = dir.join("clip.mkv");
        let mkv_saved = save_snapshot_to_path(&snapshot, &mkv_path, None, &fake_ffmpeg)
            .expect("mkv remux save");
        assert!(mkv_path.is_file());
        assert!(mkv_saved.bytes_written > 0);
        let logged = std::fs::read_to_string(&args_log).expect("read args log");
        assert!(logged.contains("-c\ncopy\n"));
        assert!(logged.contains("-f\nmatroska\n"));

        let leftover_temps: Vec<_> = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .contains(".poratake-replay-")
            })
            .collect();
        assert!(leftover_temps.is_empty());

        let failing_ffmpeg = dir.join("failing-ffmpeg.sh");
        write_executable_script(
            &failing_ffmpeg,
            "#!/bin/sh\necho 'remux boom' >&2\nexit 1\n",
        );
        let failed_mkv = dir.join("failed.mkv");
        let err = save_snapshot_to_path(&snapshot, &failed_mkv, Some("mkv"), &failing_ffmpeg)
            .expect_err("failing remux");
        assert!(err.contains("remux boom"));
        assert!(!failed_mkv.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_display_selection_and_replay_codecs() {
        let displays = vec![
            DisplayInfo {
                rect: CaptureRect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                primary: false,
            },
            DisplayInfo {
                rect: CaptureRect {
                    x: 1920,
                    y: 0,
                    width: 2560,
                    height: 1440,
                },
                primary: true,
            },
        ];
        assert_eq!(
            select_display_rect(&displays, None),
            Some((displays[1].rect, 1))
        );
        assert_eq!(
            select_display_rect(&displays, Some(0)),
            Some((displays[0].rect, 0))
        );
        assert_eq!(
            select_display_rect(&displays, Some(9)),
            Some((displays[1].rect, 1))
        );
        assert_eq!(select_display_rect(&[], None), None);

        let dir = unique_temp_dir("codec");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let fake_ffmpeg = dir.join("fake-codec-ffmpeg.sh");
        write_executable_script(
            &fake_ffmpeg,
            "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"-encoders\" ]; then\n    echo \" V..... hevc_nvenc NVIDIA\"\n    echo \" V..... libx264 x264\"\n    exit 0\n  fi\n  if [ \"$arg\" = \"-decoders\" ]; then\n    echo \" VFS..D hevc HEVC\"\n    echo \" VFS..D h264 H264\"\n    exit 0\n  fi\ndone\ncat >/dev/null\nexit 0\n",
        );

        let auto_encoder = resolve_recording_encoder(&fake_ffmpeg, "auto").expect("auto encoder");
        assert_eq!(auto_encoder.codec, LinuxVideoCodec::Hevc);
        assert!(auto_encoder.is_hardware());

        let h264_encoder = resolve_recording_encoder(&fake_ffmpeg, "h264").expect("h264 encoder");
        assert_eq!(h264_encoder.codec, LinuxVideoCodec::H264);
        assert!(!h264_encoder.is_hardware());

        let fallback_encoder =
            resolve_recording_encoder(&fake_ffmpeg, "av1").expect("av1 fallback to auto");
        assert_eq!(fallback_encoder.codec, LinuxVideoCodec::Hevc);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stdout_reader_streams_fmp4_pipe_into_replay_ring() {
        let dir = unique_temp_dir("pipe");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let stream_file = dir.join("sample.fmp4");
        std::fs::write(&stream_file, sample_fmp4_stream()).expect("write sample fmp4");

        let mut child = Command::new("/bin/cat")
            .arg(&stream_file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cat");
        let stdout = child.stdout.take().expect("stdout");
        let ring = Arc::new(Mutex::new(Fmp4ReplayRing::new(build_ring_config(
            30, 128, false,
        ))));
        let reader = spawn_stdout_reader(stdout, ring.clone());
        reader.join().expect("reader join");
        let status = child.wait().expect("cat wait");
        assert!(status.success());

        let stats = ring.lock().unwrap().stats();
        assert!(stats.has_init);
        assert_eq!(stats.fragment_count, 3);
        assert_eq!(stats.buffered_ms, 6_000);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_configure_toggles_direct_audio_and_empty_ring_save_returns_buffer_empty() {
        let dir = unique_temp_dir("audio-live");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let fifo_path = dir.join("replay-audio.pcm");
        let mixer = Arc::new(crate::pipewire_audio::PcmStreamMixer::new());
        let direct =
            DirectAudioPipeline::for_test_fifo(fifo_path.clone(), mixer).expect("test audio fifo");
        assert!(fifo_path.exists());

        let ring = Arc::new(Mutex::new(Fmp4ReplayRing::new(build_ring_config(
            30, 256, false,
        ))));
        let child = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("placeholder child");
        let control = Arc::new(ReplayPumpControl {
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(30),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });

        let mut module = headless_module();
        *module.session.lock().unwrap() = Some(ActiveReplay {
            control,
            child: Arc::new(Mutex::new(child)),
            stdin: Arc::new(Mutex::new(None)),
            reader_join: Arc::new(Mutex::new(None)),
            pump_done: None,
            ring,
            direct_audio: Some(direct),
            ffmpeg_binary: PathBuf::from("ffmpeg"),
            codec: Arc::new(Mutex::new(LinuxVideoCodec::H264)),
            hardware: Arc::new(AtomicBool::new(false)),
            configured_container: Some("mp4"),
            buffer_duration_seconds: 30,
            max_ram_mb: 256,
            disk_spill_enabled: false,
            mic_enabled: false,
            mic_device_id: None,
            saving_count: Arc::new(AtomicUsize::new(0)),
            generation: 1,
        });

        let empty_save = module.handle(&request(
            "save",
            json!({ "outputPath": dir.join("empty.mp4").to_string_lossy() }),
        ));
        assert!(matches!(empty_save, Reply::Now(Err((code, _))) if code == "BUFFER_EMPTY"));

        let Reply::Now(Ok(Some(_))) = module.handle(&request(
            "configure",
            json!({
                "includeAudio": false,
                "micEnabled": true,
                "micDeviceId": "usb-mic-1"
            }),
        )) else {
            panic!("configure should succeed");
        };

        {
            let guard = module.session.lock().unwrap();
            let active = guard.as_ref().expect("active replay");
            let audio = active.direct_audio.as_ref().expect("direct audio");
            assert!(audio.is_system_muted());
            assert!(!audio.is_microphone_muted());
            assert_eq!(audio.microphone_device(), Some("usb-mic-1"));
        }

        drop(module);
        assert!(!fifo_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signal_pump_stop_wakes_parked_pump_immediately() {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let (fatal_tx, _fatal_rx) = std::sync::mpsc::channel();
        let control = Arc::new(ReplayPumpControl {
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(Some(done_tx)),
            pace: Mutex::new(Instant::now() + Duration::from_secs(10)),
            pace_changed: Condvar::new(),
        });
        let pump_control = control.clone();
        let stdin = Arc::new(Mutex::new(None));
        let join = std::thread::spawn(move || {
            let grab_frame: FrameGrabber = Box::new(|| Ok(Arc::new(RgbaImage::new(2, 2))));
            run_replay_pump(grab_frame, stdin, pump_control, 1, fatal_tx, None);
        });

        signal_pump_stop(&control);
        done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("pump should wake and exit immediately");
        join.join().expect("pump thread join");
    }

    #[test]
    fn active_window_validates_wayland_and_excludes_configured_pids() {
        let request = InstantReplayStartRequest {
            capture_mode: Some("active-window".into()),
            excluded_pids: Some(vec![777]),
            ..Default::default()
        };
        #[cfg(not(feature = "wayland"))]
        {
            assert_eq!(
                validate_start_request_with(Backend::Wayland, &request, false)
                    .unwrap_err()
                    .0,
                "CONFIGURATION_ERROR"
            );
            assert_eq!(
                validate_start_request_with(Backend::Wayland, &request, true)
                    .unwrap_err()
                    .0,
                "CONFIGURATION_ERROR"
            );
        }
        #[cfg(feature = "wayland")]
        {
            assert_eq!(
                validate_start_request_with(Backend::Wayland, &request, false)
                    .unwrap_err()
                    .0,
                "UNSUPPORTED"
            );
            assert!(validate_start_request_with(Backend::Wayland, &request, true).is_ok());
        }
        assert!(is_excluded_replay_pid(0, &[777]));
        assert!(is_excluded_replay_pid(std::process::id(), &[777]));
        assert!(is_excluded_replay_pid(777, &[777]));
        assert!(!is_excluded_replay_pid(1234, &[777]));
    }

    #[test]
    fn intersect_window_crop_handles_hidpi_origins_overhang_and_disjoint_rects() {
        use poratake_daemon_common::geometry::DisplayOrigin;

        let origin = DisplayOrigin { x: 1920, y: 0 };
        assert_eq!(
            intersect_window_crop(
                CaptureRect {
                    x: 2020,
                    y: 100,
                    width: 400,
                    height: 300,
                },
                origin,
                (1.0, 1.0),
                (1920, 1080),
            ),
            Some((100, 100, 400, 300))
        );
        assert_eq!(
            intersect_window_crop(
                CaptureRect {
                    x: 1920,
                    y: 0,
                    width: 400,
                    height: 200,
                },
                origin,
                (1.25, 1.25),
                (2400, 1350),
            ),
            Some((0, 0, 500, 250))
        );
        assert_eq!(
            intersect_window_crop(
                CaptureRect {
                    x: -200,
                    y: -100,
                    width: 500,
                    height: 400,
                },
                DisplayOrigin { x: 0, y: 0 },
                (2.0, 2.0),
                (2560, 1440),
            ),
            Some((0, 0, 600, 600))
        );
        assert_eq!(
            intersect_window_crop(
                CaptureRect {
                    x: 1500,
                    y: 100,
                    width: 300,
                    height: 300,
                },
                origin,
                (1.0, 1.0),
                (1920, 1080),
            ),
            None
        );
        assert_eq!(
            intersect_window_crop(
                CaptureRect {
                    x: 1920,
                    y: 0,
                    width: 1,
                    height: 100,
                },
                origin,
                (1.0, 1.0),
                (1920, 1080),
            ),
            None
        );
        assert_eq!(
            intersect_window_crop(
                CaptureRect {
                    x: 1920,
                    y: 0,
                    width: 100,
                    height: 100,
                },
                origin,
                (0.0, 1.0),
                (1920, 1080),
            ),
            None
        );
    }

    #[test]
    fn letterbox_rgba_region_zero_copies_full_frame_and_crops_with_letterbox() {
        let full = Arc::new(RgbaImage::from_pixel(
            100,
            100,
            image::Rgba([20, 120, 220, 255]),
        ));
        let reused = letterbox_rgba_region(full.clone(), (0, 0, 100, 100), 100, 100);
        assert!(Arc::ptr_eq(&full, &reused));

        let mut source = RgbaImage::from_pixel(100, 100, image::Rgba([10, 10, 10, 255]));
        for y in 25..75 {
            for x in 25..75 {
                source.put_pixel(x, y, image::Rgba([200, 60, 40, 255]));
            }
        }
        let fitted = letterbox_rgba_region(Arc::new(source), (25, 25, 50, 50), 200, 100);
        assert_eq!(fitted.dimensions(), (200, 100));
        assert_eq!(*fitted.get_pixel(10, 50), image::Rgba([0, 0, 0, 255]));
        assert_eq!(*fitted.get_pixel(100, 50), image::Rgba([200, 60, 40, 255]));
        assert_eq!(*fitted.get_pixel(190, 50), image::Rgba([0, 0, 0, 255]));
    }

    #[test]
    fn letterbox_rgba_into_preserves_aspect_ratio_and_centers_content() {
        let source = RgbaImage::from_pixel(100, 100, image::Rgba([20, 120, 220, 255]));
        let fitted = letterbox_rgba_into(&source, 200, 100);
        assert_eq!(fitted.dimensions(), (200, 100));
        assert_eq!(*fitted.get_pixel(10, 50), image::Rgba([0, 0, 0, 255]));
        assert_eq!(*fitted.get_pixel(100, 50), image::Rgba([20, 120, 220, 255]));
        assert_eq!(*fitted.get_pixel(190, 50), image::Rgba([0, 0, 0, 255]));
    }
}
