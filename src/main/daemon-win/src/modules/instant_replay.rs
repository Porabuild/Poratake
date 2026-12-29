use super::held_frame::HeldFrame;
use super::recorder_types::{RecorderError, RecordingConfig};
use super::recording_audio::{AudioCaptureSet, AudioDevice, write_pcm16_audio_sample};
use super::recording_codecs::{
    WindowsVideoCodec, probe_encoders_in_mf, quality_level_to_mf_quality, resolve_codec_candidates,
};
use super::replay_active_window::{ForegroundWatcher, resolve_initial_active_window};
use super::replay_hevc::{HevcMuxer, create_frame_sink};
use super::replay_hud::{self, HudCorner, HudUpdate, indicator_visible};
use super::screen_capture::{
    CaptureTarget, FIRST_FRAME_TIMEOUT, FRAME_WAIT, FrameMessage, LatestFrameReceiver,
    MonitorTarget, WindowsCapture, effective_frame_rate, enumerate_monitors, frame_time,
};
use super::video_pipeline::{
    VideoFrameSurfacePool, VideoTimeline, apply_bt709_colorimetry, apply_bt709_nv12_colorimetry,
    apply_h264_profile_and_level, codec_api_for_stream, create_d3d_device,
    create_dxgi_device_manager, effective_video_bitrate_for_codec, mf_attribute_error,
    nv12_surface_supported,
};
use crate::display_color::DisplayTransfer;
use crate::encoder_writer::EncoderWriter;
use crate::mf::{create_attributes, create_video_type, retain_media_foundation};
use crate::protocol::{
    Request, params as parse_params, respond_error, respond_success, send_event,
};
use crate::router::{Module, Reply, method_not_found};
use poratake_daemon_common::contract::{
    INSTANT_REPLAY_DEFAULT_DURATION_SECS, INSTANT_REPLAY_ERROR_EVENT, INSTANT_REPLAY_MODULE,
    INSTANT_REPLAY_SAVED_EVENT, INSTANT_REPLAY_STATE_EVENT, InstantReplayConfigureRequest,
    InstantReplayHudRequest, InstantReplayMethod, InstantReplaySaveRequest,
    InstantReplaySaveResult, InstantReplayStartRequest, InstantReplayStatus,
    normalize_replay_duration_seconds, normalize_replay_max_ram_mb, resolve_scaled_dimensions,
};
use poratake_daemon_common::replay_ring::{Fmp4ReplayRing, ReplayRingConfig};
use serde_json::json;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Graphics::Capture::Direct3D11CaptureFrame;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::{RectInt32, SizeInt32};
use windows::Win32::Foundation::{E_FAIL, E_NOTIMPL, E_POINTER, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::{D3D11_BOX, ID3D11Device, ID3D11DeviceContext};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonQuality, CODECAPI_AVEncCommonQualityVsSpeed,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
    CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
    ICodecAPI, IMFAsyncCallback, IMFAsyncResult, IMFAttributes, IMFByteStream, IMFByteStream_Impl,
    IMFDXGIDeviceManager, IMFMediaSink, IMFMediaType, IMFSample, IMFSinkWriter,
    MF_MPEG4SINK_MIN_FRAGMENT_DURATION, MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
    MF_MT_AAC_PAYLOAD_TYPE, MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_FIXED_SIZE_SAMPLES, MF_MT_MAJOR_TYPE,
    MF_MT_MAX_KEYFRAME_SPACING, MF_MT_SAMPLE_SIZE, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SINK_WRITER_D3D_MANAGER, MFAudioFormat_AAC,
    MFAudioFormat_PCM, MFBYTESTREAM_IS_WRITABLE, MFBYTESTREAM_SEEK_ORIGIN, MFCreateAsyncResult,
    MFCreateFMPEG4MediaSink, MFCreateMediaType, MFCreateSinkWriterFromMediaSink, MFGetSystemTime,
    MFInvokeCallback, MFMediaType_Audio, MFMediaType_Video, MFVideoFormat_ARGB32,
    MFVideoFormat_NV12, eAVEncCommonRateControlMode_Quality,
    eAVEncCommonRateControlMode_UnconstrainedVBR, msoBegin, msoCurrent,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::WindowsAndMessaging::IsWindow;
use windows::core::{BOOL, IUnknown, Interface, Ref, implement};

const CONFIGURE_TIMEOUT: Duration = Duration::from_secs(15);
const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);
const AAC_SAMPLE_RATE: u32 = 48_000;
const AAC_CHANNELS: u32 = 2;
const AAC_BIT_RATE: u32 = 192_000;
const AAC_BITS_PER_SAMPLE: u32 = 16;
const AAC_BLOCK_ALIGN: u32 = AAC_CHANNELS * AAC_BITS_PER_SAMPLE / 8;
const REPLAY_GOP_SECONDS: u32 = 2;
const REPLAY_HARDWARE_QUALITY_VS_SPEED: u32 = 0;
use super::video_pipeline::HNS_PER_SECOND_I64 as HNS_PER_SECOND;
const KEYFRAME_INTERVAL_HNS: i64 = REPLAY_GOP_SECONDS as i64 * HNS_PER_SECOND;
const IDLE_FRAME_INTERVAL_HNS: i64 = HNS_PER_SECOND / 2;
const LATE_FRAME_ALLOWANCE_HNS: i64 = HNS_PER_SECOND / 10;
const HUD_DIRTY_MARGIN_PX: i32 = 2;

#[derive(Clone, Copy, Eq, PartialEq)]
enum ControllerPhase {
    Idle,
    Starting,
    Running,
    Stopping,
}

#[derive(Clone, Debug)]
struct HudSettings {
    visible: bool,
    corner: HudCorner,
    buffer_duration_seconds: u32,
    monitor_point: POINT,
}

impl Default for HudSettings {
    fn default() -> Self {
        Self {
            visible: true,
            corner: HudCorner::TopRight,
            buffer_duration_seconds: INSTANT_REPLAY_DEFAULT_DURATION_SECS,
            monitor_point: POINT { x: 0, y: 0 },
        }
    }
}

impl HudSettings {
    fn update(&self) -> HudUpdate {
        HudUpdate {
            visible: self.visible,
            corner: self.corner,
            monitor_point: self.monitor_point,
        }
    }

    fn apply_configure(
        &mut self,
        request: &InstantReplayConfigureRequest,
        buffer_duration_seconds: u32,
    ) {
        self.buffer_duration_seconds = buffer_duration_seconds;
        if let Some(mode) = request.hud_mode.as_deref() {
            self.visible = indicator_visible(mode);
        }
        if let Some(corner) = request.hud_corner.as_deref() {
            self.corner = HudCorner::parse(corner);
        }
    }

    fn merge_hud_request(&self, request: &InstantReplayHudRequest) -> HudUpdate {
        HudUpdate {
            visible: request.visible
                && request
                    .hud_mode
                    .as_deref()
                    .map_or(self.visible, indicator_visible),
            corner: request
                .hud_corner
                .as_deref()
                .map_or(self.corner, HudCorner::parse),
            monitor_point: self.monitor_point,
        }
    }
}

struct ControllerState {
    phase: ControllerPhase,
    generation: u64,
    command_sender: Option<Sender<ReplayWorkerCommand>>,
    ring: Option<Arc<Mutex<Fmp4ReplayRing>>>,
    target_duration_seconds: u32,
    codec: Option<String>,
    hardware: bool,
    hud: HudSettings,
    saving_count: Arc<AtomicUsize>,
}

enum ReplayWorkerCommand {
    Configure(
        InstantReplayConfigureRequest,
        Sender<Result<InstantReplayStatus, RecorderError>>,
    ),
    Stop(Sender<Result<InstantReplayStatus, RecorderError>>),
}

struct ReplayStart {
    started: Receiver<Result<InstantReplayStatus, RecorderError>>,
    failure: ReplayFailure,
}

struct ReplayFailure {
    receiver: Receiver<RecorderError>,
    state: Arc<Mutex<ControllerState>>,
    generation: u64,
}

impl ReplayFailure {
    fn recv(self) -> Option<RecorderError> {
        let error = self.receiver.recv().ok()?;
        let state = self.state.lock().ok()?;
        if state.generation != self.generation {
            return None;
        }
        Some(error)
    }
}

struct SavingGuard {
    counter: Arc<AtomicUsize>,
}

impl SavingGuard {
    fn acquire(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self { counter }
    }
}

impl Drop for SavingGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

struct SaveContext {
    ring: Arc<Mutex<Fmp4ReplayRing>>,
    codec: Option<String>,
    saving_guard: SavingGuard,
}

#[derive(Clone, Debug)]
struct ReplayConfig {
    display_id: Option<i32>,
    capture_mode: String,
    excluded_pids: Vec<u32>,
    frame_rate: u32,
    codec: String,
    bitrate_kbps: Option<u32>,
    quality_level: Option<u32>,
    quality_preset: Option<String>,
    output_width: Option<u32>,
    output_height: Option<u32>,
    include_audio: bool,
    mic_enabled: bool,
    mic_device_id: Option<String>,
    mic_device_name: Option<String>,
    capture_cursor: bool,
    buffer_duration_seconds: u32,
    max_ram_mb: u32,
    disk_spill_enabled: bool,
    hud: HudSettings,
}

impl ReplayConfig {
    fn from_wire(wire: InstantReplayStartRequest) -> Result<Self, RecorderError> {
        wire.validate().map_err(RecorderError::invalid_params)?;
        let display_id = wire
            .display_id
            .map(i32::try_from)
            .transpose()
            .map_err(|_| {
                RecorderError::invalid_params("displayId is outside the supported range")
            })?;
        let buffer_duration_seconds = wire.resolved_buffer_duration_seconds();
        let max_ram_mb = wire.resolved_max_ram_mb();
        let frame_rate = wire.resolved_frame_rate();
        let hud = HudSettings {
            visible: indicator_visible(wire.resolved_hud_mode()),
            corner: HudCorner::parse(wire.resolved_hud_corner()),
            buffer_duration_seconds,
            monitor_point: POINT { x: 0, y: 0 },
        };
        let capture_mode = wire.resolved_capture_mode().to_string();
        let excluded_pids = wire.excluded_pids.unwrap_or_default();
        let quality_preset = wire.quality_preset;
        Ok(Self {
            display_id,
            capture_mode,
            excluded_pids,
            frame_rate,
            codec: wire.codec.unwrap_or_else(|| "auto".to_string()),
            bitrate_kbps: wire.bitrate_kbps,
            quality_level: wire.quality_level,
            quality_preset,
            output_width: wire.output_width,
            output_height: wire.output_height,
            include_audio: wire.include_audio.unwrap_or(true),
            mic_enabled: wire.mic_enabled.unwrap_or(false),
            mic_device_id: wire.mic_device_id,
            mic_device_name: wire.mic_device_name,
            capture_cursor: wire.capture_cursor.unwrap_or(true),
            buffer_duration_seconds,
            max_ram_mb,
            disk_spill_enabled: wire.disk_spill_enabled.unwrap_or(false),
            hud,
        })
    }
}

struct ReplayController {
    state: Arc<Mutex<ControllerState>>,
}

impl ReplayController {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(ControllerState {
                phase: ControllerPhase::Idle,
                generation: 0,
                command_sender: None,
                ring: None,
                target_duration_seconds: 0,
                codec: None,
                hardware: false,
                hud: HudSettings::default(),
                saving_count: Arc::new(AtomicUsize::new(0)),
            })),
        }
    }

    fn start(&self, config: ReplayConfig) -> Result<ReplayStart, RecorderError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| RecorderError::start("Instant replay state is unavailable"))?;
        if state.phase != ControllerPhase::Idle {
            return Err(RecorderError::invalid_state(
                "Instant replay is already active",
            ));
        }

        let ring = Arc::new(Mutex::new(Fmp4ReplayRing::new(build_ring_config(
            config.buffer_duration_seconds,
            config.max_ram_mb,
            config.disk_spill_enabled,
        ))));
        let (command_sender, command_receiver) = std::sync::mpsc::channel();
        let (start_sender, start_receiver) = std::sync::mpsc::channel();
        let (failure_sender, failure_receiver) = std::sync::mpsc::channel();
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        state.phase = ControllerPhase::Starting;
        state.command_sender = Some(command_sender);
        state.ring = Some(ring.clone());
        state.target_duration_seconds = config.buffer_duration_seconds;
        state.codec = None;
        state.hardware = false;
        state.hud = config.hud.clone();
        drop(state);

        let shared = self.state.clone();
        let panic_shared = shared.clone();
        let panic_start_sender = start_sender.clone();
        let panic_failure_sender = failure_sender.clone();
        let started = Arc::new(AtomicBool::new(false));
        let panic_started = started.clone();

        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_replay_worker(
                    config,
                    ring,
                    shared,
                    command_receiver,
                    start_sender,
                    failure_sender,
                    generation,
                    started,
                );
            }));
            if result.is_err() {
                recover_worker_panic(
                    &panic_shared,
                    generation,
                    panic_started.load(Ordering::Acquire),
                    &panic_start_sender,
                    &panic_failure_sender,
                );
            }
        });

        Ok(ReplayStart {
            started: start_receiver,
            failure: ReplayFailure {
                receiver: failure_receiver,
                state: self.state.clone(),
                generation,
            },
        })
    }

    fn stop(&self) -> Result<Receiver<Result<InstantReplayStatus, RecorderError>>, RecorderError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| RecorderError::stop("Instant replay state is unavailable"))?;
        if state.phase != ControllerPhase::Running {
            return Err(RecorderError::invalid_state("Instant replay is not active"));
        }
        let sender = state
            .command_sender
            .clone()
            .ok_or_else(|| RecorderError::capture("Instant replay worker is unavailable"))?;
        let (result_sender, result_receiver) = std::sync::mpsc::channel();
        state.phase = ControllerPhase::Stopping;
        if sender
            .send(ReplayWorkerCommand::Stop(result_sender))
            .is_err()
        {
            state.phase = ControllerPhase::Idle;
            state.command_sender = None;
            state.ring = None;
            state.codec = None;
            state.hardware = false;
            state.target_duration_seconds = 0;
            return Err(RecorderError::capture(
                "Instant replay worker is unavailable",
            ));
        }
        Ok(result_receiver)
    }

    fn begin_configure(
        &self,
        request: InstantReplayConfigureRequest,
    ) -> Result<Receiver<Result<InstantReplayStatus, RecorderError>>, RecorderError> {
        let sender = {
            let state = self
                .state
                .lock()
                .map_err(|_| RecorderError::capture("Instant replay state is unavailable"))?;
            if state.phase != ControllerPhase::Running {
                return Err(RecorderError::invalid_state("Instant replay is not active"));
            }
            state
                .command_sender
                .clone()
                .ok_or_else(|| RecorderError::capture("Instant replay worker is unavailable"))?
        };
        let (result_sender, result_receiver) = std::sync::mpsc::channel();
        sender
            .send(ReplayWorkerCommand::Configure(request, result_sender))
            .map_err(|_| RecorderError::capture("Instant replay worker is unavailable"))?;
        Ok(result_receiver)
    }

    fn begin_save(&self) -> Result<SaveContext, RecorderError> {
        let state = self
            .state
            .lock()
            .map_err(|_| RecorderError::capture("Instant replay state is unavailable"))?;
        if state.phase != ControllerPhase::Running {
            return Err(RecorderError::invalid_state("Instant replay is not active"));
        }
        let ring = state
            .ring
            .clone()
            .ok_or_else(|| RecorderError::capture("Instant replay buffer is unavailable"))?;
        let codec = state.codec.clone();
        let saving_guard = SavingGuard::acquire(state.saving_count.clone());
        Ok(SaveContext {
            ring,
            codec,
            saving_guard,
        })
    }

    fn status(&self) -> InstantReplayStatus {
        snapshot_status(&self.state)
    }

    fn hud_update_for_request(&self, request: &InstantReplayHudRequest) -> HudUpdate {
        let settings = self
            .state
            .lock()
            .map(|state| state.hud.clone())
            .unwrap_or_default();
        settings.merge_hud_request(request)
    }
}

impl Drop for ReplayController {
    fn drop(&mut self) {
        let pending = self.state.lock().ok().and_then(|mut state| {
            let sender = state.command_sender.take()?;
            state.phase = ControllerPhase::Stopping;
            Some(sender)
        });
        if let Some(sender) = pending {
            let (result_sender, result_receiver) = std::sync::mpsc::channel();
            if sender
                .send(ReplayWorkerCommand::Stop(result_sender))
                .is_ok()
            {
                let _ = result_receiver.recv_timeout(SHUTDOWN_WAIT);
            }
        }
        replay_hud::hide();
    }
}

pub struct InstantReplayModule {
    controller: ReplayController,
}

impl InstantReplayModule {
    pub fn new() -> Self {
        Self {
            controller: ReplayController::new(),
        }
    }

    fn start(&self, request: &Request) -> Reply {
        let wire: InstantReplayStartRequest = match parse_params(request) {
            Ok(wire) => wire,
            Err(error) => return Reply::Now(Err(error)),
        };
        let config = match ReplayConfig::from_wire(wire) {
            Ok(config) => config,
            Err(error) => return Reply::Now(Err((error.code.to_string(), error.message))),
        };
        let session = match self.controller.start(config) {
            Ok(session) => session,
            Err(error) => return Reply::Now(Err((error.code.to_string(), error.message))),
        };
        let request_id = request.id.clone();

        std::thread::spawn(move || match session.started.recv() {
            Ok(Ok(status)) => {
                respond_success(&request_id, json!(&status));
                send_event(INSTANT_REPLAY_STATE_EVENT, Some(json!(&status)));
                if let Some(error) = session.failure.recv() {
                    send_event(
                        INSTANT_REPLAY_ERROR_EVENT,
                        Some(json!({
                            "code": error.code,
                            "message": error.message,
                        })),
                    );
                    send_event(
                        INSTANT_REPLAY_STATE_EVENT,
                        Some(json!(InstantReplayStatus::default())),
                    );
                }
            }
            Ok(Err(error)) => respond_error(&request_id, error.code, &error.message),
            Err(_) => respond_error(
                &request_id,
                "START_FAILED",
                "Instant replay worker stopped before the first frame",
            ),
        });
        Reply::Deferred
    }

    fn stop(&self, request: &Request) -> Reply {
        let receiver = match self.controller.stop() {
            Ok(receiver) => receiver,
            Err(error) => return Reply::Now(Err((error.code.to_string(), error.message))),
        };
        let request_id = request.id.clone();
        std::thread::spawn(move || {
            match receiver.recv() {
                Ok(Ok(status)) => {
                    respond_success(&request_id, json!(&status));
                    send_event(INSTANT_REPLAY_STATE_EVENT, Some(json!(&status)));
                }
                Ok(Err(error)) => respond_error(&request_id, error.code, &error.message),
                Err(_) => respond_error(
                    &request_id,
                    "STOP_FAILED",
                    "Instant replay worker stopped before finalizing",
                ),
            }
            crate::desktop_frame::reclaim_idle_memory();
        });
        Reply::Deferred
    }

    fn save(&self, request: &Request) -> Reply {
        let wire: InstantReplaySaveRequest = match parse_params(request) {
            Ok(wire) => wire,
            Err(error) => return Reply::Now(Err(error)),
        };
        if let Err(message) = wire.validate() {
            return Reply::Now(Err(("INVALID_PARAMS".to_string(), message.to_string())));
        }
        let context = match self.controller.begin_save() {
            Ok(context) => context,
            Err(error) => return Reply::Now(Err((error.code.to_string(), error.message))),
        };

        let duration_override_ms = wire
            .duration_seconds
            .map(|seconds| u64::from(seconds).saturating_mul(1_000));
        let snapshot = {
            let guard = match context.ring.lock() {
                Ok(guard) => guard,
                Err(_) => {
                    return Reply::Now(Err((
                        "SAVE_FAILED".to_string(),
                        "Instant replay buffer is unavailable".to_string(),
                    )));
                }
            };
            guard.snapshot_for_save(duration_override_ms)
        };
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(message) => return Reply::Now(Err(("SAVE_FAILED".to_string(), message))),
        };

        let request_id = request.id.clone();
        let output_path = wire.output_path;
        std::thread::spawn(move || {
            let SaveContext {
                codec,
                saving_guard,
                ..
            } = context;
            let write_result = snapshot.write_to_path(Path::new(&output_path));
            drop(saving_guard);
            match write_result {
                Ok(saved) => {
                    let result = InstantReplaySaveResult {
                        output_path,
                        duration_ms: saved.duration_ms,
                        bytes_written: saved.bytes_written,
                        codec,
                    };
                    respond_success(&request_id, json!(&result));
                    send_event(INSTANT_REPLAY_SAVED_EVENT, Some(json!(&result)));
                }
                Err(message) => {
                    respond_error(&request_id, "SAVE_FAILED", &message);
                    send_event(
                        INSTANT_REPLAY_ERROR_EVENT,
                        Some(json!({
                            "code": "SAVE_FAILED",
                            "message": message,
                        })),
                    );
                }
            }
        });
        Reply::Deferred
    }

    fn status(&self) -> Reply {
        Reply::Now(Ok(Some(json!(self.controller.status()))))
    }

    fn configure(&self, request: &Request) -> Reply {
        let wire: InstantReplayConfigureRequest = match parse_params(request) {
            Ok(wire) => wire,
            Err(error) => return Reply::Now(Err(error)),
        };
        if let Err(message) = wire.validate() {
            return Reply::Now(Err(("INVALID_PARAMS".to_string(), message.to_string())));
        }
        let receiver = match self.controller.begin_configure(wire) {
            Ok(receiver) => receiver,
            Err(error) => return Reply::Now(Err((error.code.to_string(), error.message))),
        };
        let request_id = request.id.clone();
        std::thread::spawn(move || {
            let result = receiver
                .recv_timeout(CONFIGURE_TIMEOUT)
                .map_err(|_| RecorderError::capture("Instant replay did not reconfigure in time"))
                .and_then(|inner| inner);
            match result {
                Ok(status) => respond_success(&request_id, json!(status)),
                Err(error) => respond_error(&request_id, error.code, &error.message),
            }
        });
        Reply::Deferred
    }

    fn set_hud(&self, request: &Request) -> Reply {
        let wire: InstantReplayHudRequest = match parse_params(request) {
            Ok(wire) => wire,
            Err(error) => return Reply::Now(Err(error)),
        };
        if let Err(message) = wire.validate() {
            return Reply::Now(Err(("INVALID_PARAMS".to_string(), message.to_string())));
        }
        let update = self.controller.hud_update_for_request(&wire);
        let request_id = request.id.clone();
        replay_hud::apply_with_callback(update, move |result| match result {
            Ok(visible) => respond_success(&request_id, json!({ "visible": visible })),
            Err(message) => respond_error(&request_id, "UI_ERROR", &message),
        });
        Reply::Deferred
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

fn build_ring_config(
    buffer_duration_seconds: u32,
    max_ram_mb: u32,
    disk_spill_enabled: bool,
) -> ReplayRingConfig {
    let max_duration_ms =
        u64::from(normalize_replay_duration_seconds(buffer_duration_seconds)).saturating_mul(1_000);
    let max_ram_bytes = (normalize_replay_max_ram_mb(max_ram_mb) as usize)
        .saturating_mul(1024)
        .saturating_mul(1024);
    let spill_dir = disk_spill_enabled
        .then(|| std::env::temp_dir().join(format!("poratake-replay-{}", std::process::id())));
    ReplayRingConfig {
        max_duration_ms,
        max_ram_bytes,
        spill_dir,
    }
}

fn snapshot_status(shared: &Arc<Mutex<ControllerState>>) -> InstantReplayStatus {
    let (active, target_duration_seconds, codec, hardware, saving, ring) = {
        let Ok(state) = shared.lock() else {
            return InstantReplayStatus::default();
        };
        let active = state.phase == ControllerPhase::Running;
        let saving = state.saving_count.load(Ordering::Acquire) > 0;
        (
            active,
            if active {
                state.target_duration_seconds
            } else {
                0
            },
            if active { state.codec.clone() } else { None },
            active && state.hardware,
            saving,
            if active { state.ring.clone() } else { None },
        )
    };
    let stats = ring
        .and_then(|ring| ring.lock().ok().map(|guard| guard.stats()))
        .unwrap_or_default();
    InstantReplayStatus {
        active,
        buffered_seconds: stats.buffered_ms as f64 / 1_000.0,
        target_duration_seconds,
        ram_bytes: stats.ram_bytes,
        disk_bytes: stats.disk_bytes,
        codec,
        hardware,
        saving,
    }
}

fn set_running(
    shared: &Arc<Mutex<ControllerState>>,
    generation: u64,
    codec: String,
    hardware: bool,
    hud: HudSettings,
) {
    if let Ok(mut state) = shared.lock() {
        if state.generation != generation
            || matches!(
                state.phase,
                ControllerPhase::Stopping | ControllerPhase::Idle
            )
        {
            return;
        }
        state.phase = ControllerPhase::Running;
        state.codec = Some(codec);
        state.hardware = hardware;
        state.target_duration_seconds = hud.buffer_duration_seconds;
        state.hud = hud;
    }
}

fn update_configured_state(
    shared: &Arc<Mutex<ControllerState>>,
    generation: u64,
    hud: HudSettings,
) {
    if let Ok(mut state) = shared.lock() {
        if state.generation != generation || state.phase != ControllerPhase::Running {
            return;
        }
        state.target_duration_seconds = hud.buffer_duration_seconds;
        state.hud = hud;
    }
}

fn set_idle(shared: &Arc<Mutex<ControllerState>>, generation: u64) {
    if let Ok(mut state) = shared.lock() {
        if state.generation != generation {
            return;
        }
        state.phase = ControllerPhase::Idle;
        state.command_sender = None;
        state.ring = None;
        state.target_duration_seconds = 0;
        state.codec = None;
        state.hardware = false;
    }
}

fn recover_worker_panic(
    shared: &Arc<Mutex<ControllerState>>,
    generation: u64,
    started: bool,
    start_sender: &Sender<Result<InstantReplayStatus, RecorderError>>,
    failure_sender: &Sender<RecorderError>,
) {
    replay_hud::hide();
    let (mut state, was_poisoned) = match shared.lock() {
        Ok(state) => (state, false),
        Err(poisoned) => (poisoned.into_inner(), true),
    };
    if state.generation != generation || state.phase == ControllerPhase::Idle {
        drop(state);
        if was_poisoned {
            shared.clear_poison();
        }
        return;
    }
    state.phase = ControllerPhase::Idle;
    state.command_sender = None;
    state.ring = None;
    state.target_duration_seconds = 0;
    state.codec = None;
    state.hardware = false;
    drop(state);
    if was_poisoned {
        shared.clear_poison();
    }
    if started {
        let _ = failure_sender.send(RecorderError::capture(
            "Instant replay worker terminated unexpectedly",
        ));
    } else {
        let _ = start_sender.send(Err(RecorderError::start(
            "Instant replay worker terminated unexpectedly",
        )));
    }
}

fn fail_worker(
    error: RecorderError,
    runtime: &mut ReplayRuntime,
    shared: &Arc<Mutex<ControllerState>>,
    start_sender: &mut Option<Sender<Result<InstantReplayStatus, RecorderError>>>,
    failure_sender: &mut Option<Sender<RecorderError>>,
    generation: u64,
) {
    replay_hud::hide();
    runtime.abort();
    set_idle(shared, generation);
    if let Some(sender) = start_sender.take() {
        let _ = sender.send(Err(error));
        return;
    }
    if let Some(sender) = failure_sender.take() {
        let _ = sender.send(error);
    }
}

fn run_replay_worker(
    config: ReplayConfig,
    ring: Arc<Mutex<Fmp4ReplayRing>>,
    shared: Arc<Mutex<ControllerState>>,
    commands: Receiver<ReplayWorkerCommand>,
    start_sender: Sender<Result<InstantReplayStatus, RecorderError>>,
    failure_sender: Sender<RecorderError>,
    generation: u64,
    started: Arc<AtomicBool>,
) {
    let apartment = match crate::com::WinRtMtaGuard::enter() {
        Ok(apartment) => apartment,
        Err(error) => {
            set_idle(&shared, generation);
            let _ = start_sender.send(Err(RecorderError::start(format!(
                "Failed to initialize the Windows instant replay apartment: {error}"
            ))));
            return;
        }
    };

    let mut runtime = match ReplayRuntime::prepare(&config, ring.clone()) {
        Ok(runtime) => runtime,
        Err(error) => {
            set_idle(&shared, generation);
            let _ = start_sender.send(Err(error));
            drop(apartment);
            return;
        }
    };

    if let Err(error) = runtime.start() {
        runtime.abort();
        set_idle(&shared, generation);
        let _ = start_sender.send(Err(error));
        drop(runtime);
        drop(apartment);
        return;
    }

    let start_deadline = Instant::now() + FIRST_FRAME_TIMEOUT;
    let mut start_sender = Some(start_sender);
    let mut failure_sender = Some(failure_sender);

    loop {
        match commands.try_recv() {
            Ok(ReplayWorkerCommand::Configure(request, response)) => {
                let result = runtime.configure(&request, &ring).map(|()| {
                    update_configured_state(&shared, generation, runtime.hud.clone());
                    let status = snapshot_status(&shared);
                    send_event(INSTANT_REPLAY_STATE_EVENT, Some(json!(&status)));
                    status
                });
                let _ = response.send(result);
                continue;
            }
            Ok(ReplayWorkerCommand::Stop(response)) => {
                replay_hud::hide();
                runtime.finish();
                set_idle(&shared, generation);
                let _ = response.send(Ok(InstantReplayStatus::default()));
                break;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                fail_worker(
                    RecorderError::capture("Instant replay controller disconnected"),
                    &mut runtime,
                    &shared,
                    &mut start_sender,
                    &mut failure_sender,
                    generation,
                );
                break;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }

        if let Some(error) = runtime.try_error() {
            fail_worker(
                error,
                &mut runtime,
                &shared,
                &mut start_sender,
                &mut failure_sender,
                generation,
            );
            break;
        }

        if start_sender.is_none() {
            runtime.poll_foreground_switch();
        }

        if start_sender.is_some() && Instant::now() >= start_deadline {
            fail_worker(
                RecorderError::capture("Timed out waiting for the first instant replay frame"),
                &mut runtime,
                &shared,
                &mut start_sender,
                &mut failure_sender,
                generation,
            );
            break;
        }

        if runtime.capture.is_none() {
            runtime.wait_for_window_event(FRAME_WAIT);
            if start_sender.is_none() {
                runtime.poll_foreground_switch();
                if let Err(error) = runtime.advance_idle_timeline(unsafe { MFGetSystemTime() }) {
                    fail_worker(
                        error,
                        &mut runtime,
                        &shared,
                        &mut start_sender,
                        &mut failure_sender,
                        generation,
                    );
                    break;
                }
            }
            continue;
        }

        let (frame_message, dropped_prior) = match runtime.capture_controls.try_recv() {
            Ok(message) => (Ok(message), false),
            Err(std::sync::mpsc::TryRecvError::Empty)
            | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                match runtime.frames.recv_timeout_with_dropped(FRAME_WAIT) {
                    Ok((frame, dropped)) => (Ok(FrameMessage::Frame(frame)), dropped),
                    Err(error) => (Err(error), false),
                }
            }
        };

        match frame_message {
            Ok(FrameMessage::Frame(frame)) => {
                let source_time = match frame_time(&frame) {
                    Ok(source_time) => source_time,
                    Err(error) => {
                        fail_worker(
                            error,
                            &mut runtime,
                            &shared,
                            &mut start_sender,
                            &mut failure_sender,
                            generation,
                        );
                        break;
                    }
                };
                match runtime.write_frame(frame, dropped_prior, source_time) {
                    Ok(true) => {
                        if let Some(sender) = start_sender.take() {
                            runtime.sync_with_first_frame(source_time);
                            let (codec, hardware) = runtime.encoder_info();
                            set_running(&shared, generation, codec, hardware, runtime.hud.clone());
                            replay_hud::apply(runtime.hud.update());
                            if sender.send(Ok(snapshot_status(&shared))).is_ok() {
                                started.store(true, Ordering::Release);
                            }
                        }
                        if let Err(error) = runtime.drain_live_muxed_audio() {
                            fail_worker(
                                error,
                                &mut runtime,
                                &shared,
                                &mut start_sender,
                                &mut failure_sender,
                                generation,
                            );
                            break;
                        }
                    }
                    Ok(false) => {
                        if start_sender.is_none()
                            && let Err(error) = runtime.advance_idle_timeline(source_time)
                        {
                            fail_worker(
                                error,
                                &mut runtime,
                                &shared,
                                &mut start_sender,
                                &mut failure_sender,
                                generation,
                            );
                            break;
                        }
                    }
                    Err(error) => {
                        fail_worker(
                            error,
                            &mut runtime,
                            &shared,
                            &mut start_sender,
                            &mut failure_sender,
                            generation,
                        );
                        break;
                    }
                }
            }
            Ok(FrameMessage::Closed(_)) => {
                if runtime.handle_capture_closed() {
                    continue;
                }
                fail_worker(
                    RecorderError::capture("The captured display was disconnected"),
                    &mut runtime,
                    &shared,
                    &mut start_sender,
                    &mut failure_sender,
                    generation,
                );
                break;
            }
            Ok(FrameMessage::Error(error)) => {
                fail_worker(
                    error,
                    &mut runtime,
                    &shared,
                    &mut start_sender,
                    &mut failure_sender,
                    generation,
                );
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                if start_sender.is_none()
                    && let Err(error) = runtime.advance_without_frame(unsafe { MFGetSystemTime() })
                {
                    fail_worker(
                        error,
                        &mut runtime,
                        &shared,
                        &mut start_sender,
                        &mut failure_sender,
                        generation,
                    );
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                fail_worker(
                    RecorderError::capture("Windows capture frame source stopped"),
                    &mut runtime,
                    &shared,
                    &mut start_sender,
                    &mut failure_sender,
                    generation,
                );
                break;
            }
        }
    }

    drop(runtime);
    drop(ring);
    drop(apartment);
}

fn resolve_display_target(display_id: Option<i32>) -> Result<CaptureTarget, RecorderError> {
    let monitors = enumerate_monitors()?;
    if monitors.is_empty() {
        return Err(RecorderError::configuration("No display was found"));
    }
    let monitor = match display_id {
        Some(id) => monitors
            .into_iter()
            .find(|candidate| candidate.device_number == id)
            .ok_or_else(|| RecorderError::configuration(format!("Display {id} was not found")))?,
        None => monitors
            .iter()
            .find(|candidate| candidate.primary)
            .cloned()
            .unwrap_or_else(|| monitors[0].clone()),
    };
    Ok(CaptureTarget {
        monitor,
        requested_area: None,
        window: None,
    })
}

fn monitor_anchor_point(monitor: &MonitorTarget) -> POINT {
    POINT {
        x: monitor.rect.left + (monitor.rect.right - monitor.rect.left) / 2,
        y: monitor.rect.top + (monitor.rect.bottom - monitor.rect.top) / 2,
    }
}

fn audio_recording_config(config: &ReplayConfig) -> RecordingConfig {
    RecordingConfig {
        capture_rect: None,
        display_id: config.display_id,
        window_id: None,
        frame_rate: config.frame_rate,
        output_path: std::env::temp_dir().join("poratake-instant-replay.mp4"),
        keyboard_enabled: false,
        include_audio: config.include_audio,
        mic_enabled: config.mic_enabled,
        mic_device_id: config.mic_device_id.clone(),
        mic_device_name: config.mic_device_name.clone(),
        camera_enabled: false,
        camera_device_id: None,
        camera_device_name: None,
        container: "mp4".to_string(),
        codec: config.codec.clone(),
        rate_control: None,
        bitrate_kbps: config.bitrate_kbps,
        quality_level: config.quality_level,
        quality_preset: config.quality_preset.clone(),
        output_width: config.output_width,
        output_height: config.output_height,
        mux_audio: config.include_audio || config.mic_enabled,
        capture_cursor: config.capture_cursor,
        track_cursor: false,
    }
}

fn idle_frame_source(last_source: i64, now: i64) -> Option<i64> {
    let next = last_source.saturating_add(IDLE_FRAME_INTERVAL_HNS);
    (now >= next.saturating_add(LATE_FRAME_ALLOWANCE_HNS)).then_some(next)
}

fn hud_excluded_rect(monitor_origin: POINT, hud_bounds: RECT, margin: i32) -> Option<RectInt32> {
    let width = hud_bounds.right.saturating_sub(hud_bounds.left);
    let height = hud_bounds.bottom.saturating_sub(hud_bounds.top);
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(RectInt32 {
        X: hud_bounds
            .left
            .saturating_sub(monitor_origin.x)
            .saturating_sub(margin),
        Y: hud_bounds
            .top
            .saturating_sub(monitor_origin.y)
            .saturating_sub(margin),
        Width: width.saturating_add(margin.saturating_mul(2)),
        Height: height.saturating_add(margin.saturating_mul(2)),
    })
}

fn dirty_rect_contained(region: RectInt32, excluded: RectInt32) -> bool {
    if region.Width <= 0 || region.Height <= 0 {
        return true;
    }
    let region_right = region.X.saturating_add(region.Width);
    let region_bottom = region.Y.saturating_add(region.Height);
    let excluded_right = excluded.X.saturating_add(excluded.Width);
    let excluded_bottom = excluded.Y.saturating_add(excluded.Height);
    region.X >= excluded.X
        && region.Y >= excluded.Y
        && region_right <= excluded_right
        && region_bottom <= excluded_bottom
}

fn all_dirty_regions_ignored(
    dirty_regions: impl IntoIterator<Item = RectInt32>,
    excluded: Option<RectInt32>,
) -> bool {
    for region in dirty_regions {
        if region.Width <= 0 || region.Height <= 0 {
            continue;
        }
        let Some(excluded_rect) = excluded else {
            return false;
        };
        if !dirty_rect_contained(region, excluded_rect) {
            return false;
        }
    }
    true
}

fn capture_frame_is_unchanged(frame: &Direct3D11CaptureFrame, excluded: Option<RectInt32>) -> bool {
    let Ok(regions) = frame.DirtyRegions() else {
        return false;
    };
    let Ok(count) = regions.Size() else {
        return false;
    };
    let mut index = 0_u32;
    while index < count {
        let Ok(region) = regions.GetAt(index) else {
            return false;
        };
        if !all_dirty_regions_ignored([region], excluded) {
            return false;
        }
        index += 1;
    }
    true
}

fn should_skip_unchanged_frame(
    has_encoded_frame: bool,
    pending_dirty_change: &mut bool,
    dropped_prior: bool,
    frame_unchanged: bool,
) -> bool {
    if !has_encoded_frame || dropped_prior || !frame_unchanged {
        *pending_dirty_change = true;
        return false;
    }
    !*pending_dirty_change
}

const MAX_WINDOW_POOL_REFRESH_FAILURES: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PoolRefreshFailureAction {
    SwitchClosedWindow,
    DropFrame,
    FailSession,
}

fn classify_pool_refresh_failure(
    active_window_mode: bool,
    window_alive: bool,
    consecutive_failures: u32,
) -> PoolRefreshFailureAction {
    if !active_window_mode {
        return PoolRefreshFailureAction::FailSession;
    }
    if !window_alive {
        return PoolRefreshFailureAction::SwitchClosedWindow;
    }
    if consecutive_failures >= MAX_WINDOW_POOL_REFRESH_FAILURES {
        return PoolRefreshFailureAction::FailSession;
    }
    PoolRefreshFailureAction::DropFrame
}

struct ReplayRuntime {
    capture: Option<WindowsCapture>,
    encoder: Option<ReplayEncoder>,
    audio: Option<AudioCaptureSet>,
    frames: LatestFrameReceiver<Direct3D11CaptureFrame>,
    capture_controls: Receiver<FrameMessage>,
    timeline: VideoTimeline,
    held_frame: HeldFrame<Direct3D11CaptureFrame>,
    last_frame_source: i64,
    has_encoded_frame: bool,
    pending_dirty_change: bool,
    include_audio: bool,
    mic_enabled: bool,
    mic_device_id: Option<String>,
    mic_device_name: Option<String>,
    buffer_duration_seconds: u32,
    max_ram_mb: u32,
    disk_spill_enabled: bool,
    hud: HudSettings,
    active_window_mode: bool,
    excluded_pids: Vec<u32>,
    current_window_hwnd: Option<isize>,
    foreground_watcher: Option<ForegroundWatcher>,
    foreground_rx: Option<Receiver<isize>>,
    winrt_device: IDirect3DDevice,
    canvas_width: u32,
    canvas_height: u32,
    capture_cursor: bool,
    frame_rate: u32,
    pool_refresh_failures: u32,
}

#[cfg(test)]
fn is_excluded_pid(pid: u32, excluded_pids: &[u32]) -> bool {
    pid == 0 || pid == std::process::id() || excluded_pids.contains(&pid)
}

impl ReplayRuntime {
    fn prepare(
        config: &ReplayConfig,
        ring: Arc<Mutex<Fmp4ReplayRing>>,
    ) -> Result<Self, RecorderError> {
        let active_window_mode = config.capture_mode == "active-window";
        let display_target = resolve_display_target(config.display_id)?;
        let monitors = enumerate_monitors()?;
        let initial_window_hwnd = if active_window_mode {
            resolve_initial_active_window(&config.excluded_pids).map(|hwnd| hwnd.0 as isize)
        } else {
            None
        };
        let target = match initial_window_hwnd {
            Some(hwnd) => CaptureTarget::for_window(hwnd, &monitors)
                .unwrap_or_else(|_| display_target.clone()),
            None => display_target.clone(),
        };
        let current_window_hwnd = target.window;
        let frame_rate = effective_frame_rate(config.frame_rate, target.monitor.refresh_rate);
        let target_monitor = HMONITOR(target.monitor.handle as *mut c_void);
        let anchor_point = monitor_anchor_point(&target.monitor);
        let (device, context, winrt_device) = create_d3d_device(Some(target_monitor))?;

        let (req_width, req_height) = if active_window_mode {
            let (cw, ch) = active_window_canvas_size(
                display_target.monitor.rect,
                config.output_width,
                config.output_height,
            );
            (Some(cw), Some(ch))
        } else {
            (config.output_width, config.output_height)
        };

        let (capture, frames, capture_controls, layout) = WindowsCapture::prepare(
            winrt_device.clone(),
            target,
            req_width,
            req_height,
            config.capture_cursor,
            frame_rate,
        )?;
        let (canvas_width, canvas_height) = if active_window_mode {
            (
                req_width.unwrap_or(layout.width),
                req_height.unwrap_or(layout.height),
            )
        } else {
            (layout.width, layout.height)
        };
        let mux_audio = config.include_audio || config.mic_enabled;
        let encoder_config = ReplayEncoderConfig {
            width: canvas_width,
            height: canvas_height,
            frame_rate,
            codec: config.codec.clone(),
            bitrate_kbps: config.bitrate_kbps,
            quality_level: config.quality_level,
            quality_preset: config.quality_preset.clone(),
            mux_audio,
        };
        let follows_window = active_window_mode || layout.follows_target;
        let encoder = match ReplayEncoder::new(
            ring,
            &encoder_config,
            device,
            context,
            layout.crop,
            layout.transfer,
            layout.scaled_crop,
            follows_window,
        ) {
            Ok(encoder) => encoder,
            Err(error) => {
                capture.close();
                return Err(error);
            }
        };
        let audio = match AudioCaptureSet::start_instant_replay(&audio_recording_config(config)) {
            Ok(audio) => audio,
            Err(error) => {
                capture.close();
                encoder.abort();
                return Err(error);
            }
        };

        let (foreground_watcher, foreground_rx) = if active_window_mode {
            match ForegroundWatcher::start(config.excluded_pids.clone()) {
                Ok((watcher, rx)) => (Some(watcher), Some(rx)),
                Err(_) => (None, None),
            }
        } else {
            (None, None)
        };

        let mut hud = config.hud.clone();
        hud.monitor_point = anchor_point;

        let timeline = VideoTimeline::new(frame_rate);
        Ok(Self {
            capture: Some(capture),
            encoder: Some(encoder),
            audio: Some(audio),
            frames,
            capture_controls,
            held_frame: HeldFrame::new(timeline.frame_duration()),
            timeline,
            last_frame_source: 0,
            has_encoded_frame: false,
            pending_dirty_change: false,
            include_audio: config.include_audio,
            mic_enabled: config.mic_enabled,
            mic_device_id: config.mic_device_id.clone(),
            mic_device_name: config.mic_device_name.clone(),
            buffer_duration_seconds: config.buffer_duration_seconds,
            max_ram_mb: config.max_ram_mb,
            disk_spill_enabled: config.disk_spill_enabled,
            hud,
            active_window_mode,
            excluded_pids: config.excluded_pids.clone(),
            current_window_hwnd,
            foreground_watcher,
            foreground_rx,
            winrt_device,
            canvas_width,
            canvas_height,
            capture_cursor: config.capture_cursor,
            frame_rate,
            pool_refresh_failures: 0,
        })
    }

    fn wait_for_window_event(&mut self, timeout: Duration) {
        let Some(rx) = self.foreground_rx.as_ref() else {
            #[expect(
                clippy::disallowed_methods,
                reason = "no active capture or foreground hook channel is available to wait on"
            )]
            std::thread::sleep(timeout);
            return;
        };
        if let Ok(hwnd) = rx.recv_timeout(timeout)
            && self.current_window_hwnd != Some(hwnd)
        {
            let _ = self.switch_to_window(hwnd);
        }
    }

    fn poll_foreground_switch(&mut self) {
        if !self.active_window_mode {
            return;
        }
        let Some(rx) = self.foreground_rx.as_ref() else {
            return;
        };
        let mut latest = None;
        while let Ok(hwnd) = rx.try_recv() {
            latest = Some(hwnd);
        }
        let Some(hwnd) = latest else {
            return;
        };
        if self.current_window_hwnd == Some(hwnd) {
            return;
        }
        let _ = self.switch_to_window(hwnd);
    }

    fn switch_to_window(&mut self, hwnd: isize) -> bool {
        let Ok(monitors) = enumerate_monitors() else {
            return false;
        };
        let Ok(target) = CaptureTarget::for_window(hwnd, &monitors) else {
            return false;
        };
        let Ok((next_capture, next_frames, next_controls, layout)) = WindowsCapture::prepare(
            self.winrt_device.clone(),
            target,
            Some(self.canvas_width),
            Some(self.canvas_height),
            self.capture_cursor,
            self.frame_rate,
        ) else {
            return false;
        };
        let encoder = &mut self.encoder;
        let Some((next_capture, next_frames, next_controls)) = apply_window_switch(
            (next_capture, next_frames, next_controls),
            |(capture, _, _)| capture.start().is_ok(),
            || {
                let Some(encoder) = encoder.as_mut() else {
                    return true;
                };
                match encoder.set_fit_transfer(layout.transfer) {
                    Ok(()) => true,
                    Err(error) => {
                        eprintln!(
                            "[instant-replay] failed to update transfer on window switch: {error:?}"
                        );
                        false
                    }
                }
            },
            |(capture, frames, controls)| {
                drop(frames);
                drop(controls);
                capture.close();
            },
        ) else {
            return false;
        };
        self.held_frame.clear();
        if let Some(previous) = self.capture.replace(next_capture) {
            previous.close();
        }
        self.frames = next_frames;
        self.capture_controls = next_controls;
        self.current_window_hwnd = Some(hwnd);
        self.has_encoded_frame = false;
        self.pending_dirty_change = false;
        self.pool_refresh_failures = 0;
        if let Some(encoder) = self.encoder.as_mut() {
            encoder.forget_source_views();
        }
        true
    }

    fn handle_capture_closed(&mut self) -> bool {
        if !self.active_window_mode {
            return false;
        }
        self.held_frame.clear();
        self.current_window_hwnd = None;
        self.pool_refresh_failures = 0;
        if let Some(previous) = self.capture.take() {
            previous.close();
        }
        if let Some(hwnd) = resolve_initial_active_window(&self.excluded_pids) {
            let _ = self.switch_to_window(hwnd.0 as isize);
        }
        true
    }

    fn start(&self) -> Result<(), RecorderError> {
        self.capture
            .as_ref()
            .ok_or_else(|| RecorderError::capture("Instant replay capture session is unavailable"))?
            .start()
    }

    fn encoder_info(&self) -> (String, bool) {
        self.encoder
            .as_ref()
            .map(|encoder| {
                (
                    encoder.active_codec().as_str().to_string(),
                    encoder.hardware(),
                )
            })
            .unwrap_or_else(|| ("h264".to_string(), false))
    }

    fn refresh_window_capture(&mut self, content: SizeInt32) -> Result<bool, RecorderError> {
        if self.current_window_hwnd.is_none() {
            return Ok(false);
        }
        let Some(capture) = self.capture.as_mut() else {
            return Ok(false);
        };
        let refresh = match capture.refresh_window_pool(content) {
            Ok(refresh) => {
                self.pool_refresh_failures = 0;
                refresh
            }
            Err(error) => {
                self.pool_refresh_failures = self.pool_refresh_failures.saturating_add(1);
                let window_alive = self.current_window_hwnd.is_some_and(|raw| {
                    unsafe { IsWindow(Some(HWND(raw as *mut c_void))) }.as_bool()
                });
                eprintln!("[instant-replay] failed to refresh window capture pool: {error:?}");
                match classify_pool_refresh_failure(
                    self.active_window_mode,
                    window_alive,
                    self.pool_refresh_failures,
                ) {
                    PoolRefreshFailureAction::SwitchClosedWindow => {
                        self.handle_capture_closed();
                        return Ok(true);
                    }
                    PoolRefreshFailureAction::DropFrame => return Ok(true),
                    PoolRefreshFailureAction::FailSession => return Err(error),
                }
            }
        };
        if refresh.recreated {
            self.has_encoded_frame = false;
            self.pending_dirty_change = false;
        } else if refresh.transfer_changed {
            self.pending_dirty_change = true;
        }
        if let Some(encoder) = self.encoder.as_mut() {
            return super::video_pipeline::apply_window_pool_refresh(
                encoder,
                refresh,
                |target, transfer| target.set_fit_transfer(transfer),
                |target| target.forget_source_views(),
            );
        }
        Ok(refresh.recreated)
    }

    fn write_held_frame(&mut self, now: i64) -> Result<(), RecorderError> {
        let Some(frame) = self.held_frame.take_settled(now) else {
            return Ok(());
        };
        self.write_frame(frame, false, now).map(|_| ())
    }

    fn write_frame(
        &mut self,
        frame: Direct3D11CaptureFrame,
        dropped_prior: bool,
        source_time: i64,
    ) -> Result<bool, RecorderError> {
        self.held_frame.clear();
        let content = frame.ContentSize().map_err(|error| {
            RecorderError::capture(format!("Failed to read captured frame size: {error}"))
        })?;
        if self.current_window_hwnd.is_some() && (content.Width < 1 || content.Height < 1) {
            self.timeline.observe(source_time);
            return Ok(false);
        }
        if self.refresh_window_capture(content)? {
            self.timeline.observe(source_time);
            return Ok(false);
        }
        let frame_unchanged = self
            .capture
            .as_ref()
            .is_some_and(WindowsCapture::dirty_regions_enabled)
            && !dropped_prior
            && !self.pending_dirty_change
            && self.has_encoded_frame
            && {
                let excluded = if self.current_window_hwnd.is_none() {
                    self.capture.as_ref().and_then(|capture| {
                        replay_hud::indicator_bounds().and_then(|bounds| {
                            hud_excluded_rect(capture.monitor_origin(), bounds, HUD_DIRTY_MARGIN_PX)
                        })
                    })
                } else {
                    None
                };
                capture_frame_is_unchanged(&frame, excluded)
            };
        if should_skip_unchanged_frame(
            self.has_encoded_frame,
            &mut self.pending_dirty_change,
            dropped_prior,
            frame_unchanged,
        ) {
            return Ok(false);
        }
        let Some(timestamp) = self.timeline.timestamp_for(source_time) else {
            self.held_frame.hold(frame, source_time);
            return Ok(false);
        };
        let encoder = self
            .encoder
            .as_mut()
            .ok_or_else(|| RecorderError::capture("Instant replay encoder is unavailable"))?;
        encoder.write(&frame, content, timestamp, self.timeline.frame_duration())?;
        self.timeline.commit(timestamp);
        self.last_frame_source = source_time;
        self.has_encoded_frame = true;
        self.pending_dirty_change = false;
        Ok(true)
    }

    fn advance_without_frame(&mut self, now: i64) -> Result<(), RecorderError> {
        self.write_held_frame(now)?;
        self.advance_idle_timeline(now)
    }

    fn advance_idle_timeline(&mut self, now: i64) -> Result<(), RecorderError> {
        if let Some(source_time) = idle_frame_source(self.last_frame_source, now) {
            self.repeat_last_frame(source_time)?;
        }
        self.timeline.observe(now);
        self.drain_live_muxed_audio()
    }

    fn repeat_last_frame(&mut self, source_time: i64) -> Result<(), RecorderError> {
        let Some(timestamp) = self.timeline.timestamp_for(source_time) else {
            return Ok(());
        };
        let encoder = self
            .encoder
            .as_mut()
            .ok_or_else(|| RecorderError::capture("Instant replay encoder is unavailable"))?;
        encoder.repeat_last(timestamp, self.timeline.frame_duration())?;
        self.timeline.commit(timestamp);
        self.last_frame_source = source_time;
        Ok(())
    }

    fn sync_with_first_frame(&self, source_time: i64) {
        if let Some(audio) = self.audio.as_ref() {
            audio.sync_with_first_frame(source_time);
        }
    }

    fn drain_live_muxed_audio(&self) -> Result<(), RecorderError> {
        let Some(audio) = self.audio.as_ref() else {
            return Ok(());
        };
        let Some(encoder) = self.encoder.as_ref() else {
            return Ok(());
        };
        if !encoder.has_audio_stream() {
            return Ok(());
        }
        let chunks = audio.drain_muxed_chunks(self.timeline.end_timestamp(), false);
        for chunk in chunks {
            encoder.write_audio(
                &chunk.pcm16,
                chunk.frames,
                chunk.timestamp_hns,
                chunk.duration_hns,
            )?;
        }
        Ok(())
    }

    fn try_error(&self) -> Option<RecorderError> {
        self.audio.as_ref().and_then(AudioCaptureSet::try_error)
    }

    fn audio_mut(&mut self) -> Result<&mut AudioCaptureSet, RecorderError> {
        self.audio
            .as_mut()
            .ok_or_else(|| RecorderError::capture("Audio capture is unavailable"))
    }

    fn configure(
        &mut self,
        request: &InstantReplayConfigureRequest,
        ring: &Arc<Mutex<Fmp4ReplayRing>>,
    ) -> Result<(), RecorderError> {
        if let Some(enabled) = request.include_audio
            && enabled != self.include_audio
        {
            self.audio_mut()?.set_system_audio(enabled)?;
            self.include_audio = enabled;
        }

        let next_mic_enabled = request.mic_enabled.unwrap_or(self.mic_enabled);
        let next_mic_id = request
            .mic_device_id
            .clone()
            .or_else(|| self.mic_device_id.clone());
        let next_mic_name = request
            .mic_device_name
            .clone()
            .or_else(|| self.mic_device_name.clone());
        let mic_changed = next_mic_enabled != self.mic_enabled
            || (next_mic_enabled
                && (request.mic_device_id.is_some() || request.mic_device_name.is_some()));
        if mic_changed {
            let device = next_mic_enabled.then(|| AudioDevice {
                id: next_mic_id.clone(),
                name: next_mic_name.clone(),
            });
            self.audio_mut()?.set_microphone(device)?;
            self.mic_enabled = next_mic_enabled;
            self.mic_device_id = next_mic_id;
            self.mic_device_name = next_mic_name;
        }

        let next_duration = request.buffer_duration_seconds.map_or(
            self.buffer_duration_seconds,
            normalize_replay_duration_seconds,
        );
        let next_ram = request
            .max_ram_mb
            .map_or(self.max_ram_mb, normalize_replay_max_ram_mb);
        let next_spill = request
            .disk_spill_enabled
            .unwrap_or(self.disk_spill_enabled);
        if next_duration != self.buffer_duration_seconds
            || next_ram != self.max_ram_mb
            || next_spill != self.disk_spill_enabled
        {
            let next_config = build_ring_config(next_duration, next_ram, next_spill);
            let mut guard = ring
                .lock()
                .map_err(|_| RecorderError::capture("Instant replay buffer is unavailable"))?;
            guard.reconfigure(next_config);
            drop(guard);
            self.buffer_duration_seconds = next_duration;
            self.max_ram_mb = next_ram;
            self.disk_spill_enabled = next_spill;
        }

        self.hud
            .apply_configure(request, self.buffer_duration_seconds);
        replay_hud::apply(self.hud.update());
        Ok(())
    }

    fn finish(&mut self) {
        self.foreground_watcher.take();
        self.held_frame.clear();
        self.timeline.observe(unsafe { MFGetSystemTime() });
        if let Some(capture) = self.capture.take() {
            capture.close();
        }
        if let Some(audio) = self.audio.take() {
            audio.abort();
        }
        if let Some(encoder) = self.encoder.take() {
            encoder.finish(self.timeline.end_timestamp());
        }
    }

    fn abort(&mut self) {
        self.foreground_watcher.take();
        if let Some(capture) = self.capture.take() {
            capture.close();
        }
        if let Some(audio) = self.audio.take() {
            audio.abort();
        }
        if let Some(encoder) = self.encoder.take() {
            encoder.abort();
        }
    }
}

#[implement]
struct AsyncWriteCount(u32);

#[implement(IMFByteStream)]
struct ReplayRingByteStream {
    ring: Arc<Mutex<Fmp4ReplayRing>>,
    position: AtomicU64,
}

impl ReplayRingByteStream {
    fn new(ring: Arc<Mutex<Fmp4ReplayRing>>) -> Self {
        Self {
            ring,
            position: AtomicU64::new(0),
        }
    }

    unsafe fn write_bytes(&self, pb: *const u8, cb: u32) -> windows::core::Result<u32> {
        if cb == 0 {
            return Ok(0);
        }
        if pb.is_null() {
            return Err(windows::core::Error::from_hresult(E_POINTER));
        }
        let slice = unsafe { std::slice::from_raw_parts(pb, cb as usize) };
        let mut ring = self
            .ring
            .lock()
            .map_err(|_| windows::core::Error::from_hresult(E_FAIL))?;
        ring.push_bytes(slice);
        drop(ring);
        self.position.fetch_add(u64::from(cb), Ordering::AcqRel);
        Ok(cb)
    }
}

impl IMFByteStream_Impl for ReplayRingByteStream_Impl {
    fn GetCapabilities(&self) -> windows::core::Result<u32> {
        Ok(MFBYTESTREAM_IS_WRITABLE)
    }

    fn GetLength(&self) -> windows::core::Result<u64> {
        Ok(self.position.load(Ordering::Acquire))
    }

    fn SetLength(&self, _qwlength: u64) -> windows::core::Result<()> {
        Ok(())
    }

    fn GetCurrentPosition(&self) -> windows::core::Result<u64> {
        Ok(self.position.load(Ordering::Acquire))
    }

    fn SetCurrentPosition(&self, qwposition: u64) -> windows::core::Result<()> {
        if qwposition == self.position.load(Ordering::Acquire) {
            return Ok(());
        }
        Err(windows::core::Error::from_hresult(E_NOTIMPL))
    }

    fn IsEndOfStream(&self) -> windows::core::Result<BOOL> {
        Ok(BOOL(0))
    }

    fn Read(&self, _pb: *mut u8, _cb: u32, pcbread: *mut u32) -> windows::core::Result<()> {
        if !pcbread.is_null() {
            unsafe {
                *pcbread = 0;
            }
        }
        Err(windows::core::Error::from_hresult(E_NOTIMPL))
    }

    fn BeginRead(
        &self,
        _pb: *mut u8,
        _cb: u32,
        _pcallback: Ref<'_, IMFAsyncCallback>,
        _punkstate: Ref<'_, IUnknown>,
    ) -> windows::core::Result<()> {
        Err(windows::core::Error::from_hresult(E_NOTIMPL))
    }

    fn EndRead(&self, _presult: Ref<'_, IMFAsyncResult>) -> windows::core::Result<u32> {
        Err(windows::core::Error::from_hresult(E_NOTIMPL))
    }

    fn Write(&self, pb: *const u8, cb: u32) -> windows::core::Result<u32> {
        unsafe { self.write_bytes(pb, cb) }
    }

    fn BeginWrite(
        &self,
        pb: *const u8,
        cb: u32,
        pcallback: Ref<'_, IMFAsyncCallback>,
        punkstate: Ref<'_, IUnknown>,
    ) -> windows::core::Result<()> {
        let callback = pcallback.ok()?;
        let written = unsafe { self.write_bytes(pb, cb) }?;
        let token: IUnknown = AsyncWriteCount(written).into();
        let result =
            unsafe { MFCreateAsyncResult(Some(&token), Some(callback), punkstate.as_ref()) }?;
        unsafe { MFInvokeCallback(&result) }
    }

    fn EndWrite(&self, presult: Ref<'_, IMFAsyncResult>) -> windows::core::Result<u32> {
        let result = presult.ok()?;
        unsafe { result.GetStatus()? };
        let object = unsafe { result.GetObject()? };
        let count = object.cast_object_ref::<AsyncWriteCount>()?;
        Ok(count.0)
    }

    fn Seek(
        &self,
        seekorigin: MFBYTESTREAM_SEEK_ORIGIN,
        llseekoffset: i64,
        _dwseekflags: u32,
    ) -> windows::core::Result<u64> {
        let current = self.position.load(Ordering::Acquire);
        if seekorigin == msoCurrent && llseekoffset == 0 {
            return Ok(current);
        }
        if seekorigin == msoBegin && llseekoffset >= 0 && llseekoffset as u64 == current {
            return Ok(current);
        }
        Err(windows::core::Error::from_hresult(E_NOTIMPL))
    }

    fn Flush(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn Close(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

pub(super) struct MediaSinkGuard {
    sink: Option<IMFMediaSink>,
}

impl MediaSinkGuard {
    pub(super) fn new(sink: IMFMediaSink) -> Self {
        Self { sink: Some(sink) }
    }

    pub(super) fn as_ref(&self) -> &IMFMediaSink {
        self.sink.as_ref().expect("media sink guard is populated")
    }

    fn disarm(mut self) -> IMFMediaSink {
        self.sink.take().expect("media sink guard is populated")
    }
}

impl Drop for MediaSinkGuard {
    fn drop(&mut self) {
        if let Some(sink) = self.sink.take() {
            unsafe {
                let _ = sink.Shutdown();
            }
        }
    }
}

struct ReplayEncoderConfig {
    width: u32,
    height: u32,
    frame_rate: u32,
    codec: String,
    bitrate_kbps: Option<u32>,
    quality_level: Option<u32>,
    quality_preset: Option<String>,
    mux_audio: bool,
}

struct OpenedWriter {
    writer: EncoderWriter,
    sink: MediaSinkGuard,
    muxer: Option<HevcMuxer>,
    video_stream_index: u32,
    audio_stream_index: Option<u32>,
    input_is_nv12: bool,
}

struct ReplayEncoder {
    writer: Option<EncoderWriter>,
    muxer: Option<HevcMuxer>,
    media_sink: Option<IMFMediaSink>,
    byte_stream: Option<IMFByteStream>,
    codec_api: Option<ICodecAPI>,
    pending_sample: Option<IMFSample>,
    last_slot: Option<usize>,
    next_keyframe: i64,
    video_stream_index: u32,
    audio_stream_index: Option<u32>,
    active_codec: WindowsVideoCodec,
    hardware: bool,
    surfaces: VideoFrameSurfacePool,
}

impl ReplayEncoder {
    fn new(
        ring: Arc<Mutex<Fmp4ReplayRing>>,
        config: &ReplayEncoderConfig,
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        crop: D3D11_BOX,
        transfer: Option<Arc<DisplayTransfer>>,
        scaled_crop: bool,
        follows_window: bool,
    ) -> Result<Self, RecorderError> {
        retain_media_foundation().map_err(|error| {
            RecorderError::capture(format!("Failed to start Media Foundation: {error}"))
        })?;
        Self::create(
            ring,
            config,
            device,
            context,
            crop,
            transfer,
            scaled_crop,
            follows_window,
        )
    }

    fn create(
        ring: Arc<Mutex<Fmp4ReplayRing>>,
        config: &ReplayEncoderConfig,
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        crop: D3D11_BOX,
        transfer: Option<Arc<DisplayTransfer>>,
        scaled_crop: bool,
        follows_window: bool,
    ) -> Result<Self, RecorderError> {
        let capabilities = probe_encoders_in_mf();
        let candidates =
            resolve_codec_candidates(&config.codec, &capabilities, (config.width, config.height));
        let manager = create_dxgi_device_manager(&device)?;
        let prefer_nv12 = nv12_surface_supported(&device, config.width, config.height);

        let mut opened = None;
        let mut last_error = None;
        for candidate in candidates {
            if let Ok(mut guard) = ring.lock() {
                guard.clear();
            }
            let bitrate = effective_video_bitrate_for_codec(
                config.width,
                config.height,
                config.frame_rate,
                &config.codec,
                candidate.as_str(),
                config.quality_preset.as_deref(),
                config.bitrate_kbps,
            );
            let candidate_hardware = capabilities
                .iter()
                .any(|cap| cap.codec == candidate.as_str() && cap.hardware);
            let byte_stream: IMFByteStream = ReplayRingByteStream::new(ring.clone()).into();
            match open_fmp4_sink_writer(
                &byte_stream,
                &manager,
                candidate,
                candidate_hardware,
                prefer_nv12,
                config,
                bitrate,
            ) {
                Ok(writer) => {
                    opened = Some((byte_stream, writer, candidate, candidate_hardware));
                    break;
                }
                Err(error) => {
                    last_error = Some(error);
                }
            }
        }
        let (byte_stream, opened, active_codec, hardware) = opened.ok_or_else(|| {
            last_error.unwrap_or_else(|| {
                RecorderError::capture("No fMP4 video encoder could be initialized")
            })
        })?;

        let surfaces = if opened.input_is_nv12 {
            VideoFrameSurfacePool::new_nv12(
                device,
                context,
                config.width,
                config.height,
                crop,
                transfer,
                follows_window,
                scaled_crop,
            )?
        } else {
            VideoFrameSurfacePool::new(
                device,
                context,
                config.width,
                config.height,
                crop,
                transfer,
                follows_window,
                scaled_crop,
            )?
        };

        let codec_api = codec_api_for_stream(&opened.writer, opened.video_stream_index);
        Ok(Self {
            writer: Some(opened.writer),
            muxer: opened.muxer,
            media_sink: Some(opened.sink.disarm()),
            byte_stream: Some(byte_stream),
            codec_api,
            pending_sample: None,
            last_slot: None,
            next_keyframe: KEYFRAME_INTERVAL_HNS,
            video_stream_index: opened.video_stream_index,
            audio_stream_index: opened.audio_stream_index,
            active_codec,
            hardware,
            surfaces,
        })
    }

    fn has_audio_stream(&self) -> bool {
        self.audio_stream_index.is_some()
    }

    fn active_codec(&self) -> WindowsVideoCodec {
        self.active_codec
    }

    fn hardware(&self) -> bool {
        self.hardware
    }

    fn write_audio(
        &self,
        data: &[u8],
        frames: u32,
        timestamp: i64,
        duration_hns: i64,
    ) -> Result<(), RecorderError> {
        let Some(stream_index) = self.audio_stream_index else {
            return Ok(());
        };
        if let Some(muxer) = self.muxer.as_ref() {
            muxer.write_encoded_frames()?;
        }
        let writer = self
            .muxer
            .as_ref()
            .map(HevcMuxer::writer)
            .or(self.writer.as_deref())
            .ok_or_else(|| RecorderError::capture("Replay sink writer is unavailable"))?;
        write_pcm16_audio_sample(
            writer,
            stream_index,
            data,
            frames,
            timestamp,
            Some(duration_hns),
        )
    }

    fn forget_source_views(&mut self) {
        self.surfaces.forget_source_views();
    }

    fn set_fit_transfer(
        &mut self,
        transfer: Option<Arc<DisplayTransfer>>,
    ) -> Result<(), RecorderError> {
        self.surfaces.set_fit_transfer(transfer)
    }

    fn write(
        &mut self,
        frame: &Direct3D11CaptureFrame,
        content: SizeInt32,
        timestamp: i64,
        duration: i64,
    ) -> Result<(), RecorderError> {
        let (slot, sample) = self.surfaces.sample_capture_frame(
            frame,
            content,
            timestamp,
            duration,
            "Captured display size changed during instant replay",
        )?;
        self.write_pending_sample(timestamp)?;
        self.pending_sample = Some(sample);
        self.last_slot = Some(slot);
        Ok(())
    }

    fn repeat_last(&mut self, timestamp: i64, duration: i64) -> Result<(), RecorderError> {
        let Some(last_slot) = self.last_slot else {
            return Ok(());
        };
        let (slot, sample) = self.surfaces.repeat_slot(last_slot, timestamp, duration)?;
        self.write_pending_sample(timestamp)?;
        self.pending_sample = Some(sample);
        self.last_slot = Some(slot);
        Ok(())
    }

    fn request_due_keyframe(&mut self, timestamp: i64) {
        if timestamp < self.next_keyframe {
            return;
        }
        self.next_keyframe = timestamp.saturating_add(KEYFRAME_INTERVAL_HNS);
        if let Some(codec_api) = self.codec_api.as_ref() {
            unsafe {
                let _ =
                    codec_api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1_u32));
            }
        }
    }

    fn write_pending_sample(&mut self, end_timestamp: i64) -> Result<(), RecorderError> {
        let Some(sample) = self.pending_sample.take() else {
            return Ok(());
        };
        let timestamp = unsafe { sample.GetSampleTime() }.map_err(mf_attribute_error)?;
        self.request_due_keyframe(timestamp);
        unsafe {
            sample
                .SetSampleDuration(end_timestamp.saturating_sub(timestamp).max(1))
                .map_err(mf_attribute_error)?;
            self.writer
                .as_ref()
                .ok_or_else(|| RecorderError::capture("Replay sink writer is unavailable"))?
                .WriteSample(self.video_stream_index, &sample)
                .map_err(|error| {
                    RecorderError::capture(format!("Failed to encode replay video frame: {error}"))
                })?;
        }
        self.muxer
            .as_ref()
            .map_or(Ok(()), HevcMuxer::write_encoded_frames)
    }

    fn finish(mut self, end_timestamp: i64) {
        let _ = self.write_pending_sample(end_timestamp);
        if let Some(writer) = self.writer.take() {
            unsafe {
                let _ = writer.Finalize();
            }
            drop(writer);
        }
        if let Some(muxer) = self.muxer.take() {
            muxer.finish();
        }
        self.release_media_resources();
    }

    fn abort(mut self) {
        self.release_media_resources();
    }

    fn release_media_resources(&mut self) {
        self.pending_sample.take();
        self.codec_api.take();
        self.writer.take();
        self.muxer.take();
        if let Some(sink) = self.media_sink.take() {
            unsafe {
                let _ = sink.Shutdown();
            }
        }
        self.byte_stream.take();
        self.surfaces.release_media_resources();
    }
}

impl Drop for ReplayEncoder {
    fn drop(&mut self) {
        self.release_media_resources();
    }
}

fn open_fmp4_sink_writer(
    byte_stream: &IMFByteStream,
    manager: &IMFDXGIDeviceManager,
    codec: WindowsVideoCodec,
    hardware: bool,
    prefer_nv12: bool,
    config: &ReplayEncoderConfig,
    bitrate: u32,
) -> Result<OpenedWriter, RecorderError> {
    let gop_frames = config.frame_rate.saturating_mul(REPLAY_GOP_SECONDS).max(1);
    let video_output_type = create_video_type(
        codec.subtype(),
        config.width,
        config.height,
        config.frame_rate,
        1,
        Some(bitrate),
    )?;
    unsafe {
        video_output_type
            .SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, gop_frames)
            .map_err(mf_attribute_error)?;
        apply_bt709_colorimetry(&video_output_type);
    }
    if codec == WindowsVideoCodec::H264 {
        apply_h264_profile_and_level(
            &video_output_type,
            config.width,
            config.height,
            config.frame_rate,
            bitrate,
        )?;
    }

    let audio_output_type = if config.mux_audio {
        Some(create_aac_output_type()?)
    } else {
        None
    };

    let (sink, video_stream_index, muxed_audio_index, hevc_frames) = match codec {
        WindowsVideoCodec::Hevc => {
            let (sink, frames) = create_frame_sink(&video_output_type)?;
            (sink, 0, None, Some(frames))
        }
        _ => {
            let (sink, video, audio) =
                create_fmp4_sink(byte_stream, &video_output_type, audio_output_type.as_ref())?;
            (sink, video, audio, None)
        }
    };

    let attributes = create_attributes(2)?;
    unsafe {
        attributes
            .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
            .map_err(mf_attribute_error)?;
        attributes
            .SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, manager)
            .map_err(mf_attribute_error)?;
    }

    let writer = unsafe { MFCreateSinkWriterFromMediaSink(sink.as_ref(), Some(&attributes)) }
        .map_err(|error| {
            RecorderError::capture(format!(
                "Failed to create {} fMP4 sink writer: {error}",
                codec.display_name()
            ))
        })?;

    let tuned_params = hardware
        .then(|| {
            build_replay_encoding_parameters(
                gop_frames,
                config.bitrate_kbps,
                config.quality_level,
                true,
                true,
            )
        })
        .transpose()?;
    let full_params = build_replay_encoding_parameters(
        gop_frames,
        config.bitrate_kbps,
        config.quality_level,
        true,
        false,
    )?;
    let gop_params = build_replay_encoding_parameters(gop_frames, None, None, false, false)?;
    let input_is_nv12 = if prefer_nv12
        && configure_replay_video_input(
            &writer,
            video_stream_index,
            config,
            true,
            tuned_params.as_ref(),
            &full_params,
            &gop_params,
        )
        .is_ok()
    {
        true
    } else {
        configure_replay_video_input(
            &writer,
            video_stream_index,
            config,
            false,
            tuned_params.as_ref(),
            &full_params,
            &gop_params,
        )
        .map_err(|error| {
            RecorderError::capture(format!(
                "Failed to configure {} replay video input: {error}",
                codec.display_name()
            ))
        })?;
        false
    };

    if hardware {
        apply_replay_low_load_codec_api(&writer, video_stream_index);
    }

    if let Some(audio_index) = muxed_audio_index {
        set_pcm_input(&writer, audio_index)?;
    }

    unsafe {
        writer.BeginWriting().map_err(|error| {
            RecorderError::capture(format!(
                "Failed to begin {} replay encoding: {error}",
                codec.display_name()
            ))
        })?;
    }

    let writer = EncoderWriter::new(writer, video_stream_index);
    let muxer = hevc_frames
        .map(|frames| {
            HevcMuxer::open(
                byte_stream,
                &writer,
                frames,
                (config.width, config.height),
                config.frame_rate,
                audio_output_type.as_ref(),
            )
        })
        .transpose()?;
    let audio_stream_index = muxer
        .as_ref()
        .map_or(muxed_audio_index, HevcMuxer::audio_stream_index);

    Ok(OpenedWriter {
        writer,
        sink,
        muxer,
        video_stream_index,
        audio_stream_index,
        input_is_nv12,
    })
}

fn configure_replay_video_input(
    writer: &IMFSinkWriter,
    video_stream_index: u32,
    config: &ReplayEncoderConfig,
    use_nv12: bool,
    tuned_params: Option<&IMFAttributes>,
    full_params: &IMFAttributes,
    gop_params: &IMFAttributes,
) -> Result<(), windows::core::Error> {
    let subtype = if use_nv12 {
        MFVideoFormat_NV12
    } else {
        MFVideoFormat_ARGB32
    };
    let sample_size = if use_nv12 {
        config.width.saturating_mul(config.height).saturating_mul(3) / 2
    } else {
        config.width.saturating_mul(config.height).saturating_mul(4)
    };
    let video_input_type = create_video_type(
        subtype,
        config.width,
        config.height,
        config.frame_rate,
        1,
        None,
    )
    .map_err(|_| windows::core::Error::from_hresult(E_FAIL))?;
    unsafe {
        video_input_type.SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1)?;
        video_input_type.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        video_input_type.SetUINT32(&MF_MT_SAMPLE_SIZE, sample_size)?;
    }
    if use_nv12 {
        apply_bt709_nv12_colorimetry(&video_input_type);
    }
    unsafe {
        match tuned_params {
            Some(tuned) => writer
                .SetInputMediaType(video_stream_index, &video_input_type, Some(tuned))
                .or_else(|_| {
                    writer.SetInputMediaType(
                        video_stream_index,
                        &video_input_type,
                        Some(full_params),
                    )
                }),
            None => {
                writer.SetInputMediaType(video_stream_index, &video_input_type, Some(full_params))
            }
        }
        .or_else(|_| {
            writer.SetInputMediaType(video_stream_index, &video_input_type, Some(gop_params))
        })
        .or_else(|_| {
            writer.SetInputMediaType(
                video_stream_index,
                &video_input_type,
                None::<&IMFAttributes>,
            )
        })
    }
}

pub(super) fn create_fmp4_sink(
    byte_stream: &IMFByteStream,
    video_type: &IMFMediaType,
    audio_type: Option<&IMFMediaType>,
) -> Result<(MediaSinkGuard, u32, Option<u32>), RecorderError> {
    let sink = unsafe { MFCreateFMPEG4MediaSink(byte_stream, Some(video_type), audio_type) }
        .map_err(|error| {
            RecorderError::capture(format!("Failed to create fMP4 media sink: {error}"))
        })?;
    let sink = MediaSinkGuard::new(sink);
    if let Ok(attributes) = sink.as_ref().cast::<IMFAttributes>() {
        unsafe {
            let _ = attributes.SetUINT64(&MF_MPEG4SINK_MIN_FRAGMENT_DURATION, 0);
        }
    }
    let (video_index, audio_index) = resolve_sink_stream_indices(sink.as_ref())?;
    Ok((sink, video_index, audio_index))
}

pub(super) fn set_pcm_input(
    writer: &IMFSinkWriter,
    stream_index: u32,
) -> Result<(), RecorderError> {
    let input_type = create_pcm_input_type()?;
    unsafe { writer.SetInputMediaType(stream_index, &input_type, None::<&IMFAttributes>) }.map_err(
        |error| {
            RecorderError::capture(format!(
                "Failed to configure replay AAC input conversion: {error}"
            ))
        },
    )
}

fn resolve_sink_stream_indices(
    media_sink: &IMFMediaSink,
) -> Result<(u32, Option<u32>), RecorderError> {
    let count = unsafe { media_sink.GetStreamSinkCount() }.map_err(|error| {
        RecorderError::capture(format!("Failed to query fMP4 sink streams: {error}"))
    })?;
    let mut video_index = None;
    let mut audio_index = None;
    for index in 0..count {
        let stream = unsafe { media_sink.GetStreamSinkByIndex(index) }.map_err(|error| {
            RecorderError::capture(format!("Failed to inspect fMP4 stream sink: {error}"))
        })?;
        let handler = unsafe { stream.GetMediaTypeHandler() }.map_err(|error| {
            RecorderError::capture(format!("Failed to read fMP4 stream type handler: {error}"))
        })?;
        let major_type = unsafe { handler.GetMajorType() }.map_err(|error| {
            RecorderError::capture(format!("Failed to read fMP4 stream major type: {error}"))
        })?;
        if major_type == MFMediaType_Video && video_index.is_none() {
            video_index = Some(index);
        } else if major_type == MFMediaType_Audio && audio_index.is_none() {
            audio_index = Some(index);
        }
    }
    let video_index = video_index
        .ok_or_else(|| RecorderError::capture("fMP4 media sink did not expose a video stream"))?;
    Ok((video_index, audio_index))
}

fn apply_replay_low_load_codec_api(writer: &IMFSinkWriter, video_stream_index: u32) {
    let Some(codec_api) = codec_api_for_stream(writer, video_stream_index) else {
        return;
    };
    unsafe {
        let _ = codec_api.SetValue(
            &CODECAPI_AVEncCommonQualityVsSpeed,
            &VARIANT::from(REPLAY_HARDWARE_QUALITY_VS_SPEED),
        );
        let _ = codec_api.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(1_u32));
    }
}

fn build_replay_encoding_parameters(
    gop_frames: u32,
    bitrate_kbps: Option<u32>,
    quality_level: Option<u32>,
    include_b_frames_and_quality: bool,
    low_load_hardware: bool,
) -> Result<IMFAttributes, RecorderError> {
    let attributes = create_attributes(6)?;
    unsafe {
        attributes
            .SetUINT32(&CODECAPI_AVEncMPVGOPSize, gop_frames)
            .map_err(mf_attribute_error)?;
        if include_b_frames_and_quality {
            attributes
                .SetUINT32(&CODECAPI_AVEncMPVDefaultBPictureCount, 0)
                .map_err(mf_attribute_error)?;
            if bitrate_kbps.is_some() {
                attributes
                    .SetUINT32(
                        &CODECAPI_AVEncCommonRateControlMode,
                        eAVEncCommonRateControlMode_UnconstrainedVBR.0 as u32,
                    )
                    .map_err(mf_attribute_error)?;
            } else if let Some(level) = quality_level {
                attributes
                    .SetUINT32(
                        &CODECAPI_AVEncCommonRateControlMode,
                        eAVEncCommonRateControlMode_Quality.0 as u32,
                    )
                    .map_err(mf_attribute_error)?;
                attributes
                    .SetUINT32(
                        &CODECAPI_AVEncCommonQuality,
                        quality_level_to_mf_quality(level),
                    )
                    .map_err(mf_attribute_error)?;
            }
        }
        if low_load_hardware {
            attributes
                .SetUINT32(
                    &CODECAPI_AVEncCommonQualityVsSpeed,
                    REPLAY_HARDWARE_QUALITY_VS_SPEED,
                )
                .map_err(mf_attribute_error)?;
            attributes
                .SetUINT32(&CODECAPI_AVLowLatencyMode, 1)
                .map_err(mf_attribute_error)?;
        }
    }
    Ok(attributes)
}

fn create_aac_output_type() -> Result<IMFMediaType, RecorderError> {
    let output_type = unsafe { MFCreateMediaType() }.map_err(|error| {
        RecorderError::capture(format!("Failed to create AAC media type: {error}"))
    })?;
    unsafe {
        output_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(mf_attribute_error)?;
        output_type
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
            .map_err(mf_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AAC_CHANNELS)
            .map_err(mf_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AAC_SAMPLE_RATE)
            .map_err(mf_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_BIT_RATE / 8)
            .map_err(mf_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 1)
            .map_err(mf_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, AAC_BITS_PER_SAMPLE)
            .map_err(mf_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)
            .map_err(mf_attribute_error)?;
        output_type
            .SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)
            .map_err(mf_attribute_error)?;
    }
    Ok(output_type)
}

fn create_pcm_input_type() -> Result<IMFMediaType, RecorderError> {
    let input_type = unsafe { MFCreateMediaType() }.map_err(|error| {
        RecorderError::capture(format!("Failed to create PCM media type: {error}"))
    })?;
    unsafe {
        input_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(mf_attribute_error)?;
        input_type
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
            .map_err(mf_attribute_error)?;
        input_type
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AAC_CHANNELS)
            .map_err(mf_attribute_error)?;
        input_type
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AAC_SAMPLE_RATE)
            .map_err(mf_attribute_error)?;
        input_type
            .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, AAC_BITS_PER_SAMPLE)
            .map_err(mf_attribute_error)?;
        input_type
            .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, AAC_BLOCK_ALIGN)
            .map_err(mf_attribute_error)?;
        input_type
            .SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                AAC_SAMPLE_RATE * AAC_BLOCK_ALIGN,
            )
            .map_err(mf_attribute_error)?;
    }
    Ok(input_type)
}

fn active_window_canvas_size(
    display_rect: windows::Win32::Foundation::RECT,
    output_width: Option<u32>,
    output_height: Option<u32>,
) -> (u32, u32) {
    let monitor_w = ((display_rect.right - display_rect.left).max(2) as u32) & !1;
    let monitor_h = ((display_rect.bottom - display_rect.top).max(2) as u32) & !1;
    let (w, h) = resolve_scaled_dimensions(monitor_w, monitor_h, output_width, output_height);
    ((w & !1).max(2), (h & !1).max(2))
}

fn apply_window_switch<T>(
    capture: T,
    start_capture: impl FnOnce(&T) -> bool,
    update_transfer: impl FnOnce() -> bool,
    close_capture: impl FnOnce(T),
) -> Option<T> {
    if !start_capture(&capture) || !update_transfer() {
        close_capture(capture);
        return None;
    }
    Some(capture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::MtaInterface;
    use std::collections::HashMap;
    use windows::Win32::Media::MediaFoundation::{IMFAsyncCallback_Impl, MFBYTESTREAM_IS_SEEKABLE};

    #[test]
    fn dirty_region_filter_skips_empty_and_hud_only_updates() {
        let excluded = hud_excluded_rect(
            POINT { x: 100, y: 50 },
            RECT {
                left: 3500,
                top: 64,
                right: 3510,
                bottom: 74,
            },
            HUD_DIRTY_MARGIN_PX,
        )
        .expect("hud rect");
        assert_eq!(
            excluded,
            RectInt32 {
                X: 3398,
                Y: 12,
                Width: 14,
                Height: 14,
            }
        );
        assert!(all_dirty_regions_ignored([], Some(excluded)));
        assert!(all_dirty_regions_ignored([], None));
        assert!(all_dirty_regions_ignored(
            [RectInt32 {
                X: 3400,
                Y: 14,
                Width: 10,
                Height: 10,
            }],
            Some(excluded)
        ));
        assert!(!all_dirty_regions_ignored(
            [RectInt32 {
                X: 3400,
                Y: 14,
                Width: 10,
                Height: 10,
            }],
            None
        ));
        assert!(!all_dirty_regions_ignored(
            [
                RectInt32 {
                    X: 3400,
                    Y: 14,
                    Width: 10,
                    Height: 10,
                },
                RectInt32 {
                    X: 10,
                    Y: 10,
                    Width: 100,
                    Height: 100,
                },
            ],
            Some(excluded)
        ));
    }

    #[test]
    fn unchanged_skip_preserves_dropped_and_uncommitted_dirty_frames() {
        let mut pending = false;
        assert!(!should_skip_unchanged_frame(
            false,
            &mut pending,
            false,
            true
        ));
        assert!(pending);

        pending = false;
        assert!(should_skip_unchanged_frame(true, &mut pending, false, true));
        assert!(!pending);

        assert!(!should_skip_unchanged_frame(
            true,
            &mut pending,
            false,
            false
        ));
        assert!(pending);
        assert!(!should_skip_unchanged_frame(
            true,
            &mut pending,
            false,
            true
        ));
        assert!(pending);

        pending = false;
        assert!(!should_skip_unchanged_frame(true, &mut pending, true, true));
        assert!(pending);
    }

    #[test]
    fn idle_frames_repeat_behind_now_so_late_captures_still_land() {
        let last = 100 * HNS_PER_SECOND;
        let due = last + IDLE_FRAME_INTERVAL_HNS + LATE_FRAME_ALLOWANCE_HNS;
        assert_eq!(idle_frame_source(last, due - 1), None);
        assert_eq!(
            idle_frame_source(last, due),
            Some(due - LATE_FRAME_ALLOWANCE_HNS)
        );
    }

    #[test]
    fn replay_encoding_uses_the_same_variable_bitrate_mode_as_recordings() {
        retain_media_foundation().expect("Media Foundation");
        let rate_control = |bitrate_kbps, quality_level| {
            let parameters =
                build_replay_encoding_parameters(240, bitrate_kbps, quality_level, true, false)
                    .expect("encoding parameters");
            unsafe { parameters.GetUINT32(&CODECAPI_AVEncCommonRateControlMode) }.ok()
        };
        assert_eq!(
            rate_control(Some(40_000), Some(20)),
            Some(eAVEncCommonRateControlMode_UnconstrainedVBR.0 as u32)
        );
        assert_eq!(
            rate_control(None, Some(20)),
            Some(eAVEncCommonRateControlMode_Quality.0 as u32)
        );
        assert_eq!(rate_control(None, None), None);
    }

    #[test]
    fn replay_hardware_encoding_sets_low_load_speed_and_latency_without_changing_rate_control() {
        retain_media_foundation().expect("Media Foundation");
        let hw = build_replay_encoding_parameters(120, Some(15_000), None, true, true)
            .expect("hardware encoding parameters");
        let sw = build_replay_encoding_parameters(120, Some(15_000), None, true, false)
            .expect("software encoding parameters");
        unsafe {
            assert_eq!(
                hw.GetUINT32(&CODECAPI_AVEncCommonQualityVsSpeed).ok(),
                Some(REPLAY_HARDWARE_QUALITY_VS_SPEED)
            );
            assert_eq!(hw.GetUINT32(&CODECAPI_AVLowLatencyMode).ok(), Some(1));
            assert_eq!(
                hw.GetUINT32(&CODECAPI_AVEncCommonRateControlMode).ok(),
                Some(eAVEncCommonRateControlMode_UnconstrainedVBR.0 as u32)
            );
            assert_eq!(
                hw.GetUINT32(&CODECAPI_AVEncMPVDefaultBPictureCount).ok(),
                Some(0)
            );
            assert_eq!(sw.GetUINT32(&CODECAPI_AVEncCommonQualityVsSpeed).ok(), None);
            assert_eq!(sw.GetUINT32(&CODECAPI_AVLowLatencyMode).ok(), None);
        }
    }

    fn make_request(method: &str, params: Option<HashMap<String, serde_json::Value>>) -> Request {
        Request {
            id: "replay-test".to_string(),
            module: INSTANT_REPLAY_MODULE.to_string(),
            method: method.to_string(),
            params,
        }
    }

    fn mp4_box(box_type: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let total = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(total as usize);
        out.extend_from_slice(&total.to_be_bytes());
        out.extend_from_slice(box_type);
        out.extend_from_slice(payload);
        out
    }

    fn minimal_init_segment() -> Vec<u8> {
        let ftyp = mp4_box(b"ftyp", b"iso5\x00\x00\x02\x00iso5mp41");
        let mut tkhd = vec![0_u8; 84];
        tkhd[12..16].copy_from_slice(&1_u32.to_be_bytes());
        let mut mdhd = vec![0_u8; 24];
        mdhd[12..16].copy_from_slice(&1_000_u32.to_be_bytes());
        let mdia = mp4_box(b"mdia", &mp4_box(b"mdhd", &mdhd));
        let mut trak_payload = mp4_box(b"tkhd", &tkhd);
        trak_payload.extend_from_slice(&mdia);
        let moov = mp4_box(b"moov", &mp4_box(b"trak", &trak_payload));
        let mut init = ftyp;
        init.extend_from_slice(&moov);
        init
    }

    fn minimal_fragment(seq: u32, tfdt_ms: u32) -> Vec<u8> {
        let mut mfhd = vec![0_u8; 8];
        mfhd[4..8].copy_from_slice(&seq.to_be_bytes());
        let mut tfhd = vec![0_u8; 8];
        tfhd[4..8].copy_from_slice(&1_u32.to_be_bytes());
        let mut tfdt = vec![0_u8; 8];
        tfdt[4..8].copy_from_slice(&tfdt_ms.to_be_bytes());
        let mut traf_payload = mp4_box(b"tfhd", &tfhd);
        traf_payload.extend_from_slice(&mp4_box(b"tfdt", &tfdt));
        let mut moof_payload = mp4_box(b"mfhd", &mfhd);
        moof_payload.extend_from_slice(&mp4_box(b"traf", &traf_payload));
        let mut fragment = mp4_box(b"moof", &moof_payload);
        fragment.extend_from_slice(&mp4_box(b"mdat", &[1, 2, 3, 4]));
        fragment
    }

    #[implement(IMFAsyncCallback)]
    struct TestWriteCallback {
        stream: MtaInterface<IMFByteStream>,
        sender: Sender<windows::core::Result<u32>>,
    }

    impl IMFAsyncCallback_Impl for TestWriteCallback_Impl {
        fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> windows::core::Result<()> {
            Err(windows::core::Error::from_hresult(E_NOTIMPL))
        }

        fn Invoke(&self, result: Ref<'_, IMFAsyncResult>) -> windows::core::Result<()> {
            let outcome = match result.ok() {
                Ok(async_result) => unsafe {
                    self.stream.with(|stream| stream.EndWrite(async_result))
                },
                Err(error) => Err(error),
            };
            let _ = self.sender.send(outcome);
            Ok(())
        }
    }

    #[test]
    fn idle_module_reports_status_and_validates_requests() {
        let mut module = InstantReplayModule::new();
        assert_eq!(module.name(), INSTANT_REPLAY_MODULE);

        let Reply::Now(Ok(Some(status_json))) = module.handle(&make_request("status", None)) else {
            panic!("status should reply immediately");
        };
        let status: InstantReplayStatus =
            serde_json::from_value(status_json).expect("deserialize idle status");
        assert!(!status.active);
        assert_eq!(status.ram_bytes, 0);
        assert!(is_excluded_pid(0, &[4242]));
        assert!(is_excluded_pid(std::process::id(), &[4242]));
        assert!(is_excluded_pid(4242, &[4242]));
        assert!(!is_excluded_pid(1234, &[4242]));

        let Reply::Now(Err((code, _))) = module.handle(&make_request("stop", None)) else {
            panic!("stop while idle should fail immediately");
        };
        assert_eq!(code, "INVALID_STATE");

        let Reply::Now(Err((code, _))) = module.handle(&make_request(
            "save",
            Some(HashMap::from([(
                "outputPath".to_string(),
                json!("C:\\temp\\clip.mp4"),
            )])),
        )) else {
            panic!("save while idle should fail immediately");
        };
        assert_eq!(code, "INVALID_STATE");

        let Reply::Now(Err((code, _))) = module.handle(&make_request(
            "save",
            Some(HashMap::from([("outputPath".to_string(), json!(""))])),
        )) else {
            panic!("empty outputPath should fail validation");
        };
        assert_eq!(code, "INVALID_PARAMS");

        let Reply::Now(Err((code, _))) = module.handle(&make_request(
            "start",
            Some(HashMap::from([(
                "bufferDurationSeconds".to_string(),
                json!(5),
            )])),
        )) else {
            panic!("invalid bufferDurationSeconds should fail validation");
        };
        assert_eq!(code, "INVALID_PARAMS");

        let Reply::Now(Err((code, _))) = module.handle(&make_request(
            "configure",
            Some(HashMap::from([("maxRamMb".to_string(), json!(32))])),
        )) else {
            panic!("invalid maxRamMb should fail validation");
        };
        assert_eq!(code, "INVALID_PARAMS");

        let Reply::Now(Err((code, _))) = module.handle(&make_request(
            "setHud",
            Some(HashMap::from([
                ("visible".to_string(), json!(true)),
                ("hudCorner".to_string(), json!("center")),
            ])),
        )) else {
            panic!("invalid hudCorner should fail validation");
        };
        assert_eq!(code, "INVALID_PARAMS");

        let Reply::Now(Err((code, _))) = module.handle(&make_request("unknown", None)) else {
            panic!("unknown method should fail");
        };
        assert_eq!(code, "METHOD_NOT_FOUND");
    }

    #[test]
    fn builds_ring_config_with_optional_pid_spill_directory() {
        let ram_only = build_ring_config(30, 512, false);
        assert_eq!(ram_only.max_duration_ms, 30_000);
        assert_eq!(ram_only.max_ram_bytes, 512 * 1024 * 1024);
        assert!(ram_only.spill_dir.is_none());

        let spilled = build_ring_config(120, 256, true);
        assert_eq!(spilled.max_duration_ms, 120_000);
        assert_eq!(spilled.max_ram_bytes, 256 * 1024 * 1024);
        let dir = spilled.spill_dir.expect("spill directory");
        assert!(
            dir.to_string_lossy()
                .contains(&format!("poratake-replay-{}", std::process::id()))
        );
    }

    #[test]
    fn replay_ring_byte_stream_supports_sync_and_async_writes() {
        let apartment = crate::com::WinRtMtaGuard::enter().expect("MTA apartment");
        retain_media_foundation().expect("Media Foundation");

        let ring = Arc::new(Mutex::new(Fmp4ReplayRing::new(ReplayRingConfig::default())));
        let stream: IMFByteStream = ReplayRingByteStream::new(ring.clone()).into();

        let capabilities = unsafe { stream.GetCapabilities() }.expect("capabilities");
        assert_eq!(
            capabilities & MFBYTESTREAM_IS_WRITABLE,
            MFBYTESTREAM_IS_WRITABLE
        );
        assert_eq!(capabilities & MFBYTESTREAM_IS_SEEKABLE, 0);

        let init = minimal_init_segment();
        let written = unsafe { stream.Write(&init) }.expect("sync write");
        assert_eq!(written as usize, init.len());
        assert_eq!(
            unsafe { stream.GetCurrentPosition() }.expect("position"),
            init.len() as u64
        );
        assert_eq!(
            unsafe { stream.GetLength() }.expect("length"),
            init.len() as u64
        );
        assert!(unsafe { stream.SetCurrentPosition(init.len() as u64) }.is_ok());
        assert!(unsafe { stream.SetCurrentPosition(0) }.is_err());
        assert_eq!(
            unsafe { stream.Seek(msoCurrent, 0, 0) }.expect("no-op seek"),
            init.len() as u64
        );
        assert!(unsafe { stream.Seek(msoBegin, 0, 0) }.is_err());

        let fragment = minimal_fragment(1, 2_000);
        let (sender, receiver) = std::sync::mpsc::channel();
        let callback: IMFAsyncCallback = TestWriteCallback {
            stream: MtaInterface::new(stream.clone()),
            sender,
        }
        .into();
        unsafe { stream.BeginWrite(&fragment, &callback, None::<&IUnknown>) }.expect("begin write");
        let async_written = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("async write callback")
            .expect("end write");
        assert_eq!(async_written as usize, fragment.len());
        assert_eq!(
            unsafe { stream.GetCurrentPosition() }.expect("position after async write"),
            (init.len() + fragment.len()) as u64
        );

        let stats = ring.lock().expect("ring lock").stats();
        assert!(stats.has_init);
        assert_eq!(stats.fragment_count, 1);

        drop(callback);
        drop(stream);
        drop(apartment);
    }

    #[test]
    fn hud_settings_apply_configure_and_merge_hud_requests() {
        let mut settings = HudSettings::default();
        assert!(settings.update().visible);
        settings.apply_configure(
            &InstantReplayConfigureRequest {
                hud_mode: Some("off".to_string()),
                hud_corner: Some("bottom-left".to_string()),
                ..Default::default()
            },
            90,
        );
        assert!(!settings.update().visible);
        assert_eq!(settings.update().corner, HudCorner::BottomLeft);
        assert_eq!(settings.buffer_duration_seconds, 90);

        let merged = settings.merge_hud_request(&InstantReplayHudRequest {
            visible: true,
            hud_mode: Some("pill-and-toast".to_string()),
            ..Default::default()
        });
        assert!(merged.visible);
        assert_eq!(merged.corner, HudCorner::BottomLeft);
        assert!(
            !settings
                .merge_hud_request(&InstantReplayHudRequest::default())
                .visible
        );
    }

    #[test]
    fn replay_config_from_wire_defaults_to_display_and_preserves_active_window_fields() {
        let default_cfg = ReplayConfig::from_wire(InstantReplayStartRequest::default())
            .expect("default replay config");
        assert_eq!(default_cfg.capture_mode, "display");
        assert!(default_cfg.excluded_pids.is_empty());
        assert_eq!(default_cfg.quality_preset, None);

        let window_cfg = ReplayConfig::from_wire(InstantReplayStartRequest {
            capture_mode: Some("active-window".to_string()),
            excluded_pids: Some(vec![42, 108]),
            quality_preset: Some("high".to_string()),
            ..Default::default()
        })
        .expect("active-window replay config");
        assert_eq!(window_cfg.capture_mode, "active-window");
        assert_eq!(window_cfg.excluded_pids, vec![42, 108]);
        assert_eq!(window_cfg.quality_preset.as_deref(), Some("high"));
    }

    #[test]
    fn active_window_canvas_uses_display_dimensions_not_initial_small_window() {
        let display = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert_eq!(active_window_canvas_size(display, None, None), (1920, 1080));
        assert_eq!(
            active_window_canvas_size(display, Some(1280), Some(720)),
            (1280, 720)
        );
    }

    #[test]
    fn window_switch_closes_capture_and_preserves_transfer_on_failure() {
        let mut closed = false;
        let mut transfer_updated = false;
        let result = apply_window_switch(
            7,
            |_| false,
            || {
                transfer_updated = true;
                true
            },
            |_| closed = true,
        );
        assert_eq!(result, None);
        assert!(closed);
        assert!(!transfer_updated);

        let mut closed = false;
        let result = apply_window_switch(7, |_| true, || false, |_| closed = true);
        assert_eq!(result, None);
        assert!(closed);

        let events = std::cell::RefCell::new(Vec::new());
        let result = apply_window_switch(
            7,
            |_| {
                events.borrow_mut().push("start");
                true
            },
            || {
                events.borrow_mut().push("transfer");
                true
            },
            |_| events.borrow_mut().push("close"),
        );
        assert_eq!(result, Some(7));
        assert_eq!(events.into_inner(), vec!["start", "transfer"]);
    }

    #[test]
    fn pool_refresh_failure_policy_distinguishes_closed_transient_and_persistent_errors() {
        assert_eq!(
            classify_pool_refresh_failure(false, true, 1),
            PoolRefreshFailureAction::FailSession
        );
        assert_eq!(
            classify_pool_refresh_failure(true, false, 1),
            PoolRefreshFailureAction::SwitchClosedWindow
        );
        assert_eq!(
            classify_pool_refresh_failure(true, true, MAX_WINDOW_POOL_REFRESH_FAILURES - 1),
            PoolRefreshFailureAction::DropFrame
        );
        assert_eq!(
            classify_pool_refresh_failure(true, true, MAX_WINDOW_POOL_REFRESH_FAILURES),
            PoolRefreshFailureAction::FailSession
        );
    }
}
