//! Screen recording for X11: an X11 frame pump piped as raw video into a
//! distribution FFmpeg subprocess, mirroring the Windows daemon's
//! `screen-recorder` module contract — method ids, response payloads, event
//! names, and error codes.
//!
//! Pausing suspends the frame pump instead of the encoder clock, so rawvideo's
//! frame-index timestamps skip the paused span exactly like the Windows
//! pipeline does; side tracks suspend their encoders with SIGSTOP over the
//! same span, and the input listener (`recording_input`) records the cursor
//! and keystroke timelines over the same span (X11 sessions — XInput2 has no
//! native Wayland counterpart). System and microphone audio and the camera
//! picture-in-picture (`recording_tracks`) are recorded when a Pulse/PipeWire
//! server or a V4L2 device provides the source; every side file is reported
//! in the stop payload like Windows. Wayland sessions pump frames through the
//! ScreenCast portal (`build_frame_source`), so a start there waits for the
//! desktop's consent dialog — the setup runs off the router thread.

use image::RgbaImage;
use poratake_daemon_common::contract::{
    RECORDING_START_CANCELLED, RECORDING_TARGET_CLOSED, SCREEN_RECORDER_MODULE,
    ScreenRecorderCapabilities, ScreenRecorderMethod, ScreenRecorderMicrophoneRequest,
    ScreenRecorderStartRequest, ScreenRecorderToggleRequest, effective_video_bitrate_kbps,
    resolve_scaled_dimensions,
};
use poratake_daemon_common::ffmpeg;
use poratake_daemon_common::geometry::CaptureRect;
use poratake_daemon_common::protocol::{
    Request, params, respond_error, respond_success, send_event,
};
use poratake_daemon_common::router::{Module, Reply, method_not_found};
use serde_json::json;
use std::io::Write;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::Backend;
use crate::camera_source::CameraHub;
use crate::capture::{
    X11WindowClosed, X11WindowSource, capture_x11_drawable, even_video_dimensions, pad_video_frame,
    x11_region_source,
};
use crate::pipewire_audio::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, DirectAudioPipeline};
use crate::recording_input::{CursorTimeline, InputRecorder};
use crate::recording_tracks::{
    MuxAudioSources, Track, TrackKind, TrackPrefs, resolve_mux_audio_sources, signal_child,
    spawn_track, spawn_tracks,
};

enum RecorderInput {
    X11(InputRecorder),
    Wayland(Arc<CursorTimeline>),
}

impl RecorderInput {
    fn sync_origin(&self) {
        match self {
            Self::X11(input) => input.sync_origin(),
            Self::Wayland(timeline) => timeline.sync_origin(),
        }
    }

    fn pause(&self) {
        match self {
            Self::X11(input) => input.pause(),
            Self::Wayland(timeline) => timeline.pause(),
        }
    }

    fn resume(&self) {
        match self {
            Self::X11(input) => input.resume(),
            Self::Wayland(timeline) => timeline.resume(),
        }
    }

    fn shutdown(&mut self) {
        if let Self::X11(input) = self {
            input.shutdown();
        }
    }

    fn finish(
        &mut self,
        duration: f64,
        output_directory: &std::path::Path,
    ) -> anyhow::Result<(Option<std::path::PathBuf>, Option<std::path::PathBuf>)> {
        match self {
            Self::X11(input) => input.finish(duration, output_directory),
            Self::Wayland(timeline) => Ok((
                timeline.write_cursor_file(duration, output_directory)?,
                None,
            )),
        }
    }
}

const STATE_RECORDING: u8 = 1;
const STATE_PAUSED: u8 = 2;

/// How long `stop` waits for FFmpeg to flush and finalize the container.
const FINALIZE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long `start` waits for the first captured frame before failing. The
/// client's own request window is 60s, so this stays under it while
/// tolerating a cold encoder and a slow first grab (Windows has no cap at
/// all — only the client bounds it).
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(55);
/// How long `stop` waits for the pump thread to acknowledge its exit flag.
const PUMP_EXIT_TIMEOUT: Duration = Duration::from_secs(3);
/// Consecutive per-frame grab failures tolerated (a locked screen can blank
/// the root pixmap briefly) before the session is declared broken.
const MAX_CONSECUTIVE_GRAB_FAILURES: u32 = 30;

const START_CANCELLED_MESSAGE: &str = "the recording was stopped before it started";

pub struct ScreenRecorderModule {
    backend: Backend,
    recording: Arc<Mutex<Option<ActiveRecording>>>,
    /// Bumped per session so deferred workers can tell whether the slot
    /// still holds the session they were started for.
    generation: AtomicU64,
    /// The pump reports a fatally broken session here (dead encoder, no more
    /// frames); whichever method runs next reaps the dead slot and tells the
    /// client.
    fatal: Mutex<Option<Receiver<String>>>,
    /// Settings-surface track toggles, scoped to the running session.
    track_prefs: Arc<TrackPrefs>,
    setup_pending: Arc<Mutex<Option<u64>>>,
    cancellable_setup: Arc<Mutex<Option<u64>>>,
    camera_hub: Arc<CameraHub>,
}

impl Drop for ScreenRecorderModule {
    fn drop(&mut self) {
        self.recording
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

/// One live recording session. `stop` takes the whole value out of the module
/// slot, so every field is owned by whoever holds the slot.
struct ActiveRecording {
    control: Arc<PumpControl>,
    child: Arc<Mutex<Child>>,
    /// Shared with the pump thread: `stop` closes the pipe so the pump's next
    /// write fails, and a fatally broken pump closes it so FFmpeg finalizes.
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    output_path: std::path::PathBuf,
    ffmpeg_binary: std::path::PathBuf,
    frame_rate: u32,
    generation: u64,
    /// Signalled when the pump — which runs on the session-setup thread —
    /// exits, letting `stop` bound its wait.
    pump_done: Option<Receiver<()>>,
    tracks: Vec<Track>,
    input: Option<RecorderInput>,
    codec: Arc<Mutex<ffmpeg::LinuxVideoCodec>>,
    container: &'static str,
    is_direct: bool,
    mux_audio: bool,
    camera_device: Option<String>,
    direct_audio: Option<DirectAudioPipeline>,
    has_pulse_muxed_audio: bool,
}

impl ActiveRecording {
    fn is_paused(&self) -> bool {
        self.control.state.load(Ordering::SeqCst) == STATE_PAUSED
    }

    fn output_directory(&self) -> std::path::PathBuf {
        self.output_path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| std::path::PathBuf::from("."))
    }

    fn elapsed_audio_frames(&self) -> u64 {
        (elapsed_seconds(self) * f64::from(AUDIO_SAMPLE_RATE)).round() as u64
    }

    fn apply_system_audio(&mut self, enabled: bool) {
        if let Some(direct) = self.direct_audio.as_mut() {
            direct.set_system_audio(enabled);
            return;
        }
        if self.mux_audio {
            return;
        }
        if let Some(track) = self
            .tracks
            .iter_mut()
            .find(|track| track.kind == TrackKind::System)
        {
            track.set_muted(!enabled);
            return;
        }
        if !enabled {
            return;
        }
        let output_directory = self.output_directory();
        if let Some(track) = spawn_track(
            &self.ffmpeg_binary,
            &CameraHub::new(),
            TrackKind::System,
            None,
            None,
            self.frame_rate,
            &output_directory,
            self.is_paused(),
            self.elapsed_audio_frames(),
        ) {
            self.tracks.push(track);
        }
    }

    fn apply_microphone(&mut self, enabled: bool, device_id: Option<&str>) {
        if let Some(direct) = self.direct_audio.as_mut() {
            direct.set_microphone(enabled, device_id);
            return;
        }
        if self.mux_audio {
            return;
        }
        if let Some(track) = self
            .tracks
            .iter_mut()
            .find(|track| track.kind == TrackKind::Microphone)
        {
            if enabled && device_id.is_some() {
                let _ = track.replace_device(device_id);
            }
            track.set_muted(!enabled);
            return;
        }
        if !enabled {
            return;
        }
        let output_directory = self.output_directory();
        if let Some(track) = spawn_track(
            &self.ffmpeg_binary,
            &CameraHub::new(),
            TrackKind::Microphone,
            device_id,
            None,
            self.frame_rate,
            &output_directory,
            self.is_paused(),
            self.elapsed_audio_frames(),
        ) {
            self.tracks.push(track);
        }
    }

    fn apply_camera(&mut self, enabled: bool, camera_hub: &CameraHub) {
        if self.is_direct {
            return;
        }
        if let Some(track) = self
            .tracks
            .iter_mut()
            .find(|track| track.kind == TrackKind::Camera)
        {
            track.set_muted(!enabled);
            return;
        }
        if !enabled {
            return;
        }
        let output_directory = self.output_directory();
        if let Some(track) = spawn_track(
            &self.ffmpeg_binary,
            camera_hub,
            TrackKind::Camera,
            None,
            self.camera_device.as_deref(),
            self.frame_rate,
            &output_directory,
            self.is_paused(),
            0,
        ) {
            self.tracks.push(track);
        }
    }
}

impl Drop for ActiveRecording {
    fn drop(&mut self) {
        signal_pump_stop(&self.control);
        let mut child = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !matches!(child.try_wait(), Ok(Some(_))) {
            let _ = child.kill();
            let _ = child.wait();
        }
        drop(child);
        if let Some(direct) = self.direct_audio.as_mut() {
            direct.abort();
        }
        if let Ok(mut stdin) = self.stdin.try_lock() {
            stdin.take();
        }
        if let Some(input) = self.input.as_mut() {
            input.shutdown();
        }
    }
}

/// Shared between the module (control) and the pump thread (worker).
struct PumpControl {
    state: AtomicU8,
    stop: AtomicBool,
    frames: AtomicU64,
    failures: AtomicU32,
    /// Handed to the `start` completion thread when the first frame lands.
    first_frame: Mutex<Option<Sender<()>>>,
    /// Handed back when the pump thread exits, so `stop` can bound its join.
    done: Mutex<Option<Sender<()>>>,
    pace: Mutex<Instant>,
    pace_changed: Condvar,
}

impl ScreenRecorderModule {
    pub fn new(backend: Backend, camera_hub: Arc<CameraHub>) -> Self {
        Self {
            backend,
            recording: Arc::new(Mutex::new(None)),
            generation: AtomicU64::new(0),
            fatal: Mutex::new(None),
            track_prefs: Arc::new(TrackPrefs::default()),
            setup_pending: Arc::new(Mutex::new(None)),
            cancellable_setup: Arc::new(Mutex::new(None)),
            camera_hub,
        }
    }

    /// If the pump reported a fatally broken session, clear the slot, reap
    /// the encoder, and tell the client — otherwise a dead recording would
    /// report active forever and block every retry with "already active".
    fn reap_if_dead(&self) {
        let message = self
            .fatal
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|fatal| fatal.try_recv().ok());
        let Some(message) = message else {
            return;
        };
        if let Some(active) = take_session(&self.recording, &self.setup_pending, None) {
            self.track_prefs.clear();
            // Only a session that was actually reaped reports an error: a
            // fatal whose session is already gone is stale — stop finalized
            // it or the start deadline tore it down — and the client already
            // knows. Replaying it here would fail the next healthy start.
            send_event(
                "screen-recorder:error",
                Some(json!({ "code": "CAPTURE_ERROR", "message": message })),
            );
            spawn_failed_start_cleanup(active, self.setup_pending.clone(), PUMP_EXIT_TIMEOUT);
        }
    }

    fn start(&self, request: &Request) -> Reply {
        self.reap_if_dead();
        let wire: ScreenRecorderStartRequest = match params(request) {
            Ok(wire) => wire,
            Err((code, message)) => return Reply::Now(Err((code, message))),
        };
        if let Err((code, message)) = validate_start_request(self.backend, &wire) {
            return reply_error(code, message);
        }
        if wire.ios_device_id.is_some() {
            eprintln!("[recorder] iOS device overlays are not implemented on Linux; ignoring");
        }
        let Some(ffmpeg_binary) = ffmpeg::resolve_h264().or_else(ffmpeg::resolve) else {
            return reply_error(
                "CONFIGURATION_ERROR",
                "recording on Linux needs FFmpeg with a working hardware video encoder or libx264 on PATH \
                 (or PORATAKE_FFMPEG_PATH)",
            );
        };
        let options = ResolvedStartOptions::from_wire(&wire);
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        if !reserve_setup(&self.recording, &self.setup_pending, generation) {
            return reply_error("INVALID_STATE", "a recording is already active");
        }

        let capture_rect = CaptureRect {
            x: wire.x.unwrap_or_default(),
            y: wire.y.unwrap_or_default(),
            width: wire.width.unwrap_or_default(),
            height: wire.height.unwrap_or_default(),
        };
        let output_path = wire.output_path.clone();
        if let Some(parent) = output_path.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            clear_setup_pending(&self.setup_pending, generation);
            return reply_error("CONFIGURATION_ERROR", &format!("{error}"));
        }
        let output_directory = output_path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let system_enabled = self.track_prefs.system_enabled(wire.include_audio);
        let mic_enabled = self.track_prefs.microphone_enabled(wire.mic_enabled);
        let microphone_device = if mic_enabled {
            self.track_prefs
                .microphone_device(wire.mic_device_id.as_deref())
        } else {
            None
        };
        let camera_enabled =
            !options.is_direct && self.track_prefs.camera_enabled(wire.camera_enabled);
        let configured_camera_device = wire.camera_device_id.clone();
        let camera_device = if camera_enabled {
            configured_camera_device.clone()
        } else {
            None
        };
        let mut kinds = Vec::new();
        if !options.mux_audio {
            if system_enabled {
                kinds.push(TrackKind::System);
            }
            if mic_enabled {
                kinds.push(TrackKind::Microphone);
            }
        }
        if camera_enabled {
            kinds.push(TrackKind::Camera);
        }

        let (first_frame_tx, first_frame_rx) = std::sync::mpsc::channel();
        let (fatal_tx, fatal_rx) = std::sync::mpsc::channel();
        *self.fatal.lock().unwrap() = Some(fatal_rx);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let control = Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(Some(first_frame_tx)),
            done: Mutex::new(Some(done_tx)),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });

        // Everything after this point runs off the router thread: building
        // the Wayland frame source can block on the portal consent dialog,
        // and this daemon serves every module from one thread.
        let recording_slot = self.recording.clone();
        let track_prefs = self.track_prefs.clone();
        let setup_pending = self.setup_pending.clone();
        let cancellable_setup = self.cancellable_setup.clone();
        *cancellable_setup.lock().unwrap() = Some(generation);
        let camera_hub = self.camera_hub.clone();
        let backend = self.backend;
        let frame_rate = wire.frame_rate;
        let keyboard_enabled = wire.keyboard_enabled;
        let window_id = wire.window_id;
        let request_id = request.id.clone();
        std::thread::spawn(move || {
            // The frame source is backend-specific: X11 grabs the resolved
            // output per frame; Wayland blocks per frame on the portal
            // stream, and opening it waits for the user's consent — exactly
            // why this whole setup runs off the router thread.
            let mut grab_frame: Box<dyn FnMut() -> anyhow::Result<Arc<RgbaImage>>>;
            let mut window_bounds = None;
            #[cfg(feature = "wayland")]
            let mut wayland_cursor = None;
            #[cfg(not(feature = "wayland"))]
            let wayland_cursor: Option<Arc<CursorTimeline>> = None;
            let grab = match backend {
                Backend::X11 => {
                    if let Some(window_id) = window_id {
                        let mut source = match X11WindowSource::new(window_id) {
                            Ok(source) => source,
                            Err(error) => {
                                clear_setup_pending(&setup_pending, generation);
                                respond_error(&request_id, "CAPTURE_ERROR", &format!("{error:#}"));
                                return;
                            }
                        };
                        let grab = source.bounds();
                        window_bounds = Some(source.bounds_tracker());
                        let target = even_video_dimensions((grab.width as u32, grab.height as u32));
                        grab_frame = Box::new(move || source.capture_frame(target).map(Arc::new));
                        grab
                    } else {
                        let region = match x11_region_source(capture_rect) {
                            Ok(region) => region,
                            Err(error) => {
                                clear_setup_pending(&setup_pending, generation);
                                respond_error(&request_id, "CAPTURE_ERROR", &format!("{error:#}"));
                                return;
                            }
                        };
                        let grab = if capture_rect.has_positive_size() {
                            capture_rect
                        } else {
                            CaptureRect {
                                x: i32::from(region.crtc_x),
                                y: i32::from(region.crtc_y),
                                width: i32::from(region.crtc_width),
                                height: i32::from(region.crtc_height),
                            }
                        };
                        grab_frame = Box::new(move || {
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
                        });
                        grab
                    }
                }
                Backend::Wayland => {
                    #[cfg(feature = "wayland")]
                    {
                        let source = match crate::screencast::RecordingSource::open(
                            capture_rect,
                            frame_rate,
                            options.capture_cursor,
                            options.track_cursor,
                            window_id.is_some(),
                        ) {
                            Ok(source) => source,
                            Err(error) => {
                                clear_setup_pending(&setup_pending, generation);
                                respond_error(
                                    &request_id,
                                    "CONFIGURATION_ERROR",
                                    &format!("{error:#}"),
                                );
                                return;
                            }
                        };
                        let (width, height) = source.size();
                        wayland_cursor = source.cursor_timeline();
                        grab_frame = Box::new(move || source.next_frame());
                        CaptureRect {
                            x: 0,
                            y: 0,
                            width: width as i32,
                            height: height as i32,
                        }
                    }
                    #[cfg(not(feature = "wayland"))]
                    {
                        let _ = options.capture_cursor;
                        clear_setup_pending(&setup_pending, generation);
                        respond_error(
                            &request_id,
                            "CONFIGURATION_ERROR",
                            "Wayland capture support was not included in this build",
                        );
                        return;
                    }
                }
                Backend::Headless => {
                    clear_setup_pending(&setup_pending, generation);
                    respond_error(
                        &request_id,
                        "CONFIGURATION_ERROR",
                        "recording needs an X11 or Wayland graphical session",
                    );
                    return;
                }
            };
            if *cancellable_setup.lock().unwrap() != Some(generation) {
                clear_setup_pending(&setup_pending, generation);
                respond_error(
                    &request_id,
                    RECORDING_START_CANCELLED,
                    START_CANCELLED_MESSAGE,
                );
                return;
            }
            let encoded_size = even_video_dimensions((grab.width as u32, grab.height as u32));
            let output_size = resolve_scaled_dimensions(
                encoded_size.0,
                encoded_size.1,
                options.output_width,
                options.output_height,
            );
            let video_grab = CaptureRect {
                width: encoded_size.0 as i32,
                height: encoded_size.1 as i32,
                ..grab
            };
            let mut frame_source = grab_frame;
            grab_frame = Box::new(move || pad_video_frame(frame_source()?, encoded_size));
            let Some(selected_encoder) = resolve_recording_encoder(&ffmpeg_binary, &options.codec)
            else {
                clear_setup_pending(&setup_pending, generation);
                respond_error(
                    &request_id,
                    "CONFIGURATION_ERROR",
                    "recording on Linux needs FFmpeg with a working hardware video encoder or libx264 on PATH \
                     (or PORATAKE_FFMPEG_PATH)",
                );
                return;
            };
            let x264_available = ffmpeg::probe_linux_video_capabilities(&ffmpeg_binary)
                .iter()
                .any(|cap| cap.backend == "libx264");
            let (direct_audio, audio_sources, pcm_audio_input, has_pulse_muxed_audio) = if options
                .mux_audio
                && (system_enabled || mic_enabled)
            {
                let fifo_path = direct_audio_fifo_path(generation);
                match DirectAudioPipeline::start(
                    system_enabled,
                    mic_enabled,
                    microphone_device.as_deref(),
                    fifo_path,
                ) {
                    Ok(pipeline) => {
                        let input_path = pipeline.fifo_path().to_path_buf();
                        (
                            Some(pipeline),
                            MuxAudioSources::default(),
                            Some(input_path),
                            false,
                        )
                    }
                    Err(error) => {
                        eprintln!(
                            "[recorder] PipeWire muxed audio unavailable ({error}); falling back to Pulse"
                        );
                        let sources = resolve_mux_audio_sources(
                            system_enabled,
                            mic_enabled,
                            microphone_device.as_deref(),
                        );
                        let has_pulse = !sources.is_empty();
                        (None, sources, None, has_pulse)
                    }
                }
            } else {
                (None, MuxAudioSources::default(), None, false)
            };
            let resolve_rate = |active_codec: &str| {
                if options.rate_control.as_deref() == Some("cq") {
                    return options.rate;
                }
                let explicit_kbps = match options.rate {
                    ffmpeg::VideoRate::Bitrate(bps) => Some(bps / 1000),
                    ffmpeg::VideoRate::Crf(_) => None,
                };
                if explicit_kbps.is_none() && options.quality_preset.is_none() {
                    return options.rate;
                }
                ffmpeg::VideoRate::Bitrate(
                    effective_video_bitrate_kbps(
                        output_size.0,
                        output_size.1,
                        frame_rate,
                        &options.codec,
                        active_codec,
                        options.quality_preset.as_deref(),
                        explicit_kbps,
                    )
                    .saturating_mul(1000),
                )
            };
            let mut encode_config = FfmpegRecordingConfig {
                src_width: encoded_size.0,
                src_height: encoded_size.1,
                out_width: output_size.0,
                out_height: output_size.1,
                frame_rate,
                rate: resolve_rate(selected_encoder.codec.as_str()),
                container: options.container,
                fragmented: options.fragmented,
                audio_sources,
                pcm_audio_input,
            };
            let (child, stdin, active_encoder) = match spawn_ffmpeg_with_encoder(
                &ffmpeg_binary,
                &selected_encoder,
                &encode_config,
                &output_path,
            ) {
                Some((child, stdin)) => (child, stdin, selected_encoder),
                None if should_fallback_video_to_software(&selected_encoder, 0, x264_available) => {
                    eprintln!(
                        "[recorder] encoder {} failed to spawn; falling back to libx264",
                        selected_encoder.label()
                    );
                    let fallback_encoder = x264_encoder();
                    encode_config.rate = resolve_rate(fallback_encoder.codec.as_str());
                    let Some((child, stdin)) = spawn_ffmpeg_with_encoder(
                        &ffmpeg_binary,
                        &fallback_encoder,
                        &encode_config,
                        &output_path,
                    ) else {
                        clear_setup_pending(&setup_pending, generation);
                        respond_error(
                            &request_id,
                            "START_FAILED",
                            "could not spawn the FFmpeg encoder",
                        );
                        return;
                    };
                    (child, stdin, fallback_encoder)
                }
                None => {
                    clear_setup_pending(&setup_pending, generation);
                    respond_error(
                        &request_id,
                        "START_FAILED",
                        "could not spawn the FFmpeg encoder",
                    );
                    return;
                }
            };
            eprintln!(
                "[recorder] using {} encoder: {}",
                active_encoder.codec.as_str(),
                active_encoder.label()
            );
            let child = Arc::new(Mutex::new(child));
            let active_codec = Arc::new(Mutex::new(active_encoder.codec));
            let pump_fallback =
                should_fallback_video_to_software(&active_encoder, 0, x264_available).then(|| {
                    SoftwareFallback {
                        binary: ffmpeg_binary.clone(),
                        config: encode_config,
                        output_path: output_path.clone(),
                        child: child.clone(),
                        active_codec: active_codec.clone(),
                        failed_label: active_encoder.label(),
                    }
                });

            // Side tracks spawn before the video pump so their first sample
            // does not lag the first frame — the editor muxes both at offset
            // 0. A machine without a Pulse/PipeWire server or camera (or the
            // requested device) gets a recording without that track instead
            // of a failed start.
            let tracks = if kinds.is_empty() {
                Vec::new()
            } else {
                spawn_tracks(
                    &ffmpeg_binary,
                    &camera_hub,
                    &kinds,
                    microphone_device.as_deref(),
                    camera_device.as_deref(),
                    frame_rate,
                    &output_directory,
                )
            };
            let input = match backend {
                Backend::X11 if options.track_cursor || keyboard_enabled => InputRecorder::start(
                    grab,
                    video_grab,
                    options.track_cursor,
                    keyboard_enabled,
                    window_bounds,
                )
                .map(RecorderInput::X11),
                Backend::Wayland if options.track_cursor => {
                    wayland_cursor.map(RecorderInput::Wayland)
                }
                Backend::X11 | Backend::Wayland | Backend::Headless => None,
            };

            if let Some(input) = input.as_ref() {
                input.sync_origin();
            }
            *control.pace.lock().unwrap() = Instant::now();

            let pump_stdin = stdin.clone();

            let mut active = ActiveRecording {
                control: control.clone(),
                child,
                stdin,
                output_path: output_path.clone(),
                ffmpeg_binary,
                frame_rate,
                generation,
                pump_done: Some(done_rx),
                tracks,
                input,
                codec: active_codec,
                container: options.container,
                is_direct: options.is_direct,
                mux_audio: options.mux_audio,
                camera_device: configured_camera_device,
                direct_audio,
                has_pulse_muxed_audio,
            };
            let mut recording = recording_slot.lock().unwrap();
            if !claim_setup(&cancellable_setup, generation) {
                drop(recording);
                respond_error(
                    &request_id,
                    RECORDING_START_CANCELLED,
                    START_CANCELLED_MESSAGE,
                );
                active.pump_done = None;
                cleanup_failed_start(active, setup_pending, PUMP_EXIT_TIMEOUT);
                return;
            }
            *recording = Some(active);
            clear_setup_pending(&setup_pending, generation);
            drop(recording);

            let completion_request_id = request_id.clone();
            let completion_slot = recording_slot.clone();
            drop(recording_slot);
            let completion_prefs = track_prefs.clone();
            let completion_output = output_path.clone();
            let completion_setup_pending = setup_pending.clone();
            std::thread::Builder::new()
                .name("linux-recorder-started".into())
                .spawn(move || {
                    let started = match first_frame_rx.recv_timeout(FIRST_FRAME_TIMEOUT) {
                        Ok(()) => true,
                        Err(_) => {
                            // A frame landing exactly at the deadline loses
                            // the channel race but not the session; only a
                            // stillborn session still occupying the slot
                            // counts as failure.
                            completion_slot
                                .lock()
                                .unwrap()
                                .as_ref()
                                .is_some_and(|active| {
                                    active.generation == generation
                                        && active.control.frames.load(Ordering::SeqCst) > 0
                                })
                        }
                    };
                    let response_output = completion_output.to_string_lossy().into_owned();
                    if started {
                        respond_success(
                            &completion_request_id,
                            json!({
                                "success": true,
                                "state": "recording",
                                "message": "Recording started",
                                "outputPath": response_output,
                            }),
                        );
                        send_event(
                            "screen-recorder:started",
                            Some(json!({ "outputPath": response_output })),
                        );
                        return;
                    }
                    let Some(active) = take_session(
                        &completion_slot,
                        &completion_setup_pending,
                        Some(generation),
                    ) else {
                        respond_error(
                            &completion_request_id,
                            RECORDING_START_CANCELLED,
                            START_CANCELLED_MESSAGE,
                        );
                        return;
                    };
                    completion_prefs.clear();
                    respond_error(
                        &completion_request_id,
                        "START_FAILED",
                        "Recorder worker stopped before the first frame",
                    );
                    cleanup_failed_start(active, completion_setup_pending, PUMP_EXIT_TIMEOUT);
                })
                .ok();

            // This thread IS the pump: it parks per frame (X11 grab or
            // portal stream) and exits when stop or a fatal error closes
            // the pipe.
            run_pump(
                grab_frame,
                pump_stdin,
                control,
                frame_rate,
                fatal_tx,
                pump_fallback,
            );
        });

        Reply::Deferred
    }

    fn pause(&self, request: &Request) -> Reply {
        self.reap_if_dead();
        let mut slot = self.recording.lock().unwrap();
        let Some(active) = slot.as_mut() else {
            return reply_error("INVALID_STATE", "no recording is active");
        };
        if active
            .control
            .state
            .compare_exchange(
                STATE_RECORDING,
                STATE_PAUSED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_err()
        {
            return reply_error("INVALID_STATE", "the recording is not running");
        }
        active.control.pace_changed.notify_all();
        // Suspending the track processes skips the paused span the same way
        // the frame-indexed video does.
        for track in &mut active.tracks {
            track.pause();
        }
        if let Some(direct) = active.direct_audio.as_mut() {
            direct.set_paused(true);
        } else if active.has_pulse_muxed_audio {
            signal_child(
                &mut active
                    .child
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                libc::SIGSTOP,
            );
        }
        if let Some(input) = active.input.as_ref() {
            input.pause();
        }
        let duration = elapsed_seconds(active);
        respond_success(
            &request.id,
            json!({
                "success": true,
                "state": "paused",
                "message": "Recording paused",
                "duration": duration,
            }),
        );
        send_event(
            "screen-recorder:paused",
            Some(json!({ "duration": duration })),
        );
        Reply::Deferred
    }

    fn resume(&self, request: &Request) -> Reply {
        self.reap_if_dead();
        let mut slot = self.recording.lock().unwrap();
        let Some(active) = slot.as_mut() else {
            return reply_error("INVALID_STATE", "no recording is active");
        };
        if active
            .control
            .state
            .compare_exchange(
                STATE_PAUSED,
                STATE_RECORDING,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_err()
        {
            return reply_error("INVALID_STATE", "the recording is not paused");
        }
        *active.control.pace.lock().unwrap() = Instant::now();
        active.control.pace_changed.notify_all();
        for track in &mut active.tracks {
            track.resume();
        }
        if let Some(direct) = active.direct_audio.as_mut() {
            direct.set_paused(false);
        } else if active.has_pulse_muxed_audio {
            signal_child(
                &mut active
                    .child
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                libc::SIGCONT,
            );
        }
        if let Some(input) = active.input.as_ref() {
            input.resume();
        }
        let duration = elapsed_seconds(active);
        respond_success(
            &request.id,
            json!({
                "success": true,
                "state": "recording",
                "message": "Recording resumed",
                "duration": duration,
            }),
        );
        send_event(
            "screen-recorder:resumed",
            Some(json!({ "duration": duration })),
        );
        Reply::Deferred
    }

    fn stop(&self, request: &Request) -> Reply {
        self.reap_if_dead();
        if cancel_setup(
            &self.recording,
            &self.setup_pending,
            &self.cancellable_setup,
        ) {
            self.track_prefs.clear();
            return reply_error(RECORDING_START_CANCELLED, START_CANCELLED_MESSAGE);
        }
        let Some(active) = take_session(&self.recording, &self.setup_pending, None) else {
            return reply_error("INVALID_STATE", "no recording is active");
        };
        // The session is over: the toggles it set must not shape the next one.
        self.track_prefs.clear();
        // Finalizing runs off the router thread: the pipe handoff and the
        // encoder wait can block, and this daemon serves every module from
        // one thread. Windows defers its stop the same way.
        let request_id = request.id.clone();
        let setup_pending = self.setup_pending.clone();
        std::thread::spawn(move || finalize_stop(active, request_id, setup_pending));
        Reply::Deferred
    }

    fn status(&self, _request: &Request) -> Reply {
        self.reap_if_dead();
        let recording = self.recording.lock().unwrap();
        // A session that has not delivered its first frame yet may still be
        // torn down by its own start deadline, so it does not count as live.
        let payload = match recording
            .as_ref()
            .filter(|active| active.control.frames.load(Ordering::SeqCst) > 0)
        {
            None => json!({ "state": "idle", "duration": 0 }),
            Some(active) => json!({
                "state": state_str(active.control.state.load(Ordering::SeqCst)),
                "duration": elapsed_seconds(active),
            }),
        };
        Reply::Now(Ok(Some(payload)))
    }

    fn capabilities(&self) -> Reply {
        let binary = ffmpeg::resolve_h264().or_else(ffmpeg::resolve);
        let capabilities = capabilities_for_binary(binary.as_deref());
        match serde_json::to_value(capabilities) {
            Ok(payload) => Reply::Now(Ok(Some(payload))),
            Err(error) => reply_error("INTERNAL_ERROR", &format!("{error}")),
        }
    }

    fn set_microphone(&self, request: &Request) -> Reply {
        self.reap_if_dead();
        let Ok(params) = params::<ScreenRecorderMicrophoneRequest>(request) else {
            return reply_error("INVALID_PARAMS", "invalid microphone params");
        };
        let device_id = params.device_id.clone();
        self.track_prefs
            .set_microphone(params.enabled, params.device_id);
        let mut slot = self.recording.lock().unwrap();
        if let Some(active) = slot.as_mut() {
            active.apply_microphone(params.enabled, device_id.as_deref());
        }
        toggle_reply(params.enabled)
    }

    fn set_system_audio(&self, request: &Request) -> Reply {
        self.reap_if_dead();
        let Ok(params) = params::<ScreenRecorderToggleRequest>(request) else {
            return reply_error("INVALID_PARAMS", "invalid toggle params");
        };
        self.track_prefs.set_system(params.enabled);
        let mut slot = self.recording.lock().unwrap();
        if let Some(active) = slot.as_mut() {
            active.apply_system_audio(params.enabled);
        }
        toggle_reply(params.enabled)
    }

    fn set_camera(&self, request: &Request) -> Reply {
        self.reap_if_dead();
        let Ok(params) = params::<ScreenRecorderToggleRequest>(request) else {
            return reply_error("INVALID_PARAMS", "invalid toggle params");
        };
        self.track_prefs.set_camera(params.enabled);
        let mut slot = self.recording.lock().unwrap();
        if let Some(active) = slot.as_mut() {
            active.apply_camera(params.enabled, &self.camera_hub);
        }
        toggle_reply(params.enabled)
    }
}

impl Module for ScreenRecorderModule {
    fn name(&self) -> &'static str {
        SCREEN_RECORDER_MODULE
    }

    fn handle(&mut self, request: &Request) -> Reply {
        match ScreenRecorderMethod::parse(&request.method) {
            Some(ScreenRecorderMethod::Start) => self.start(request),
            Some(ScreenRecorderMethod::Pause) => self.pause(request),
            Some(ScreenRecorderMethod::Resume) => self.resume(request),
            Some(ScreenRecorderMethod::Stop) => self.stop(request),
            Some(ScreenRecorderMethod::Status) => self.status(request),
            Some(ScreenRecorderMethod::Capabilities) => self.capabilities(),
            Some(ScreenRecorderMethod::SetMicrophone) => self.set_microphone(request),
            Some(ScreenRecorderMethod::SetSystemAudio) => self.set_system_audio(request),
            Some(ScreenRecorderMethod::SetCamera) => self.set_camera(request),
            None => method_not_found(&request.method),
        }
    }
}

fn take_session(
    slot: &Mutex<Option<ActiveRecording>>,
    setup_pending: &Mutex<Option<u64>>,
    generation: Option<u64>,
) -> Option<ActiveRecording> {
    let mut guard = slot.lock().unwrap();
    let active = guard.as_ref()?;
    if generation.is_some_and(|generation| active.generation != generation) {
        return None;
    }
    *setup_pending.lock().unwrap() = Some(active.generation);
    guard.take()
}

fn reserve_setup(
    slot: &Mutex<Option<ActiveRecording>>,
    setup_pending: &Mutex<Option<u64>>,
    generation: u64,
) -> bool {
    let recording = slot.lock().unwrap();
    let mut pending = setup_pending.lock().unwrap();
    if recording.is_some() || pending.is_some() {
        return false;
    }
    *pending = Some(generation);
    true
}

fn cancel_setup(
    slot: &Mutex<Option<ActiveRecording>>,
    setup_pending: &Mutex<Option<u64>>,
    cancellable_setup: &Mutex<Option<u64>>,
) -> bool {
    let recording = slot.lock().unwrap();
    if recording.is_some() {
        return false;
    }
    let pending = *setup_pending.lock().unwrap();
    pending.is_some_and(|generation| claim_setup(cancellable_setup, generation))
}

fn claim_setup(cancellable_setup: &Mutex<Option<u64>>, generation: u64) -> bool {
    cancellable_setup
        .lock()
        .unwrap()
        .take_if(|current| *current == generation)
        .is_some()
}

fn clear_setup_pending(setup_pending: &Mutex<Option<u64>>, generation: u64) {
    let mut pending = setup_pending.lock().unwrap();
    if *pending == Some(generation) {
        *pending = None;
    }
}

fn validate_start_request(
    backend: Backend,
    wire: &ScreenRecorderStartRequest,
) -> Result<(), (&'static str, &'static str)> {
    if let Err(message) = wire.validate() {
        return Err(("INVALID_PARAMS", message));
    }
    if backend == Backend::Headless {
        return Err((
            "CONFIGURATION_ERROR",
            "recording needs an X11 or Wayland graphical session",
        ));
    }
    Ok(())
}

fn direct_audio_fifo_path(generation: u64) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "poratake-direct-audio-{}-{generation}-{nanos}.pcm",
        std::process::id()
    ))
}

fn finalize_stop(
    mut active: ActiveRecording,
    request_id: String,
    setup_pending: Arc<Mutex<Option<u64>>>,
) {
    signal_pump_stop(&active.control);
    if let Some(direct) = active.direct_audio.as_mut() {
        direct.request_finalize();
    } else if active.has_pulse_muxed_audio {
        signal_child(
            &mut active
                .child
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            libc::SIGCONT,
        );
    }
    for track in &mut active.tracks {
        track.request_finalize();
    }
    let (pump_finished, finalized) = match active.pump_done.as_ref() {
        Some(pump_done) => finish_pump_and_encoder(
            pump_done,
            &active.stdin,
            &active.child,
            PUMP_EXIT_TIMEOUT,
            FINALIZE_TIMEOUT,
        ),
        None => (
            true,
            ffmpeg::wait_for_exit(
                &mut active
                    .child
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                FINALIZE_TIMEOUT,
            ),
        ),
    };
    if let Some(direct) = active.direct_audio.as_mut() {
        direct.wait_finalized();
    }
    for track in &mut active.tracks {
        track.wait_finalized();
        if std::fs::metadata(&track.path).is_ok_and(|metadata| metadata.len() == 0) {
            let _ = std::fs::remove_file(&track.path);
        }
    }
    let track_path = |kind: TrackKind| {
        active
            .tracks
            .iter()
            .find(|track| track.kind == kind)
            .filter(|track| std::fs::metadata(&track.path).is_ok_and(|metadata| metadata.len() > 0))
            .map(|track| track.path.to_string_lossy().into_owned())
    };
    let system_audio_path = track_path(TrackKind::System);
    let mic_audio_path = track_path(TrackKind::Microphone);
    let camera_path = track_path(TrackKind::Camera);
    let duration = elapsed_seconds(&active);
    let output_directory = active.output_directory();
    let input_files = match active.input.as_mut() {
        Some(input) => input.finish(duration, &output_directory).ok(),
        None => Some((None, None)),
    };
    if !finalized || !pump_finished || input_files.is_none() {
        match (pump_finished, active.pump_done.take()) {
            (false, Some(pump_done)) => release_setup_when_pump_stops(
                pump_done,
                setup_pending,
                active.generation,
                Duration::ZERO,
            ),
            _ => clear_setup_pending(&setup_pending, active.generation),
        }
        respond_error(
            &request_id,
            "STOP_FAILED",
            "the recorder did not finalize the recording",
        );
        return;
    }
    let (cursor_path, keys_path) = input_files.unwrap_or((None, None));
    let output_path = active.output_path.to_string_lossy().into_owned();
    let codec = active
        .codec
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_str();
    let file_size_bytes = std::fs::metadata(&active.output_path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    let summary = StopSummary {
        output_path,
        cursor_path,
        camera_path,
        keys_path,
        system_audio_path,
        mic_audio_path,
        duration,
        codec,
        container: active.container,
        file_size_bytes,
    };
    clear_setup_pending(&setup_pending, active.generation);
    respond_success(&request_id, stop_reply_payload(&summary));
    send_event(
        "screen-recorder:stopped",
        Some(stop_event_payload(&summary)),
    );
}

fn signal_pump_stop(control: &PumpControl) {
    control.stop.store(true, Ordering::SeqCst);
    control.pace_changed.notify_all();
}

fn cleanup_failed_start(
    mut active: ActiveRecording,
    setup_pending: Arc<Mutex<Option<u64>>>,
    pump_timeout: Duration,
) {
    let generation = active.generation;
    signal_pump_stop(&active.control);
    let _ = active
        .child
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .kill();
    if let Some(direct) = active.direct_audio.as_mut() {
        direct.abort();
    }
    if let Some(input) = active.input.as_mut() {
        input.shutdown();
    }
    for track in &mut active.tracks {
        track.kill();
        let _ = std::fs::remove_file(&track.path);
    }
    let _ = ffmpeg::wait_for_exit(
        &mut active
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        pump_timeout,
    );
    if let Some(pump_done) = active.pump_done.take() {
        release_setup_when_pump_stops(pump_done, setup_pending, generation, pump_timeout);
    } else {
        clear_setup_pending(&setup_pending, generation);
    }
}

fn spawn_failed_start_cleanup(
    active: ActiveRecording,
    setup_pending: Arc<Mutex<Option<u64>>>,
    pump_timeout: Duration,
) {
    std::thread::spawn(move || cleanup_failed_start(active, setup_pending, pump_timeout));
}

fn release_setup_when_pump_stops(
    pump_done: Receiver<()>,
    setup_pending: Arc<Mutex<Option<u64>>>,
    generation: u64,
    timeout: Duration,
) {
    if matches!(
        pump_done.recv_timeout(timeout),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ) {
        let _ = std::thread::Builder::new()
            .name("linux-recorder-worker-cleanup".into())
            .spawn(move || {
                let _ = pump_done.recv();
                clear_setup_pending(&setup_pending, generation);
            });
        return;
    }
    clear_setup_pending(&setup_pending, generation);
}

fn finish_pump_and_encoder(
    pump_done: &Receiver<()>,
    stdin: &Arc<Mutex<Option<ChildStdin>>>,
    child: &Arc<Mutex<Child>>,
    pump_timeout: Duration,
    encoder_timeout: Duration,
) -> (bool, bool) {
    let pump_finished = match pump_done.recv_timeout(pump_timeout) {
        Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => true,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            let _ = child
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .kill();
            !matches!(
                pump_done.recv_timeout(pump_timeout),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            )
        }
    };
    let pipe = match stdin.try_lock() {
        Ok(mut guard) => guard.take(),
        Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner().take(),
        Err(std::sync::TryLockError::WouldBlock) => None,
    };
    drop(pipe);
    let encoder_finished = ffmpeg::wait_for_exit(
        &mut child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        encoder_timeout,
    );
    (pump_finished, encoder_finished)
}

struct SoftwareFallback {
    binary: std::path::PathBuf,
    config: FfmpegRecordingConfig,
    output_path: std::path::PathBuf,
    child: Arc<Mutex<Child>>,
    active_codec: Arc<Mutex<ffmpeg::LinuxVideoCodec>>,
    failed_label: &'static str,
}

fn swap_to_software_encoder(fallback: SoftwareFallback) -> Option<ChildStdin> {
    {
        let mut child = fallback
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = child.kill();
        let _ = child.wait();
    }
    let _ = std::fs::remove_file(&fallback.output_path);
    eprintln!(
        "[recorder] encoder {} failed on first frame; falling back to libx264",
        fallback.failed_label
    );
    let fallback_encoder = x264_encoder();
    let (new_child, new_stdin) = spawn_ffmpeg_with_encoder(
        &fallback.binary,
        &fallback_encoder,
        &fallback.config,
        &fallback.output_path,
    )?;
    *fallback
        .child
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = new_child;
    *fallback
        .active_codec
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = fallback_encoder.codec;
    new_stdin.lock().unwrap().take()
}

pub(crate) const MAX_CATCHUP_REPEATS: u64 = 5;

enum RepeatOutcome {
    Continue,
    Interrupted,
    Closed,
    WriteFailed,
}

pub(crate) fn missed_frame_slots(behind: Duration, frame_interval: Duration) -> u64 {
    let interval_nanos = frame_interval.as_nanos();
    if interval_nanos == 0 {
        return 0;
    }
    (behind.as_nanos() / interval_nanos) as u64
}

fn emit_repeat_frames(
    repeats: u64,
    frame: &RgbaImage,
    stdin: &Mutex<Option<ChildStdin>>,
    control: &PumpControl,
    frame_interval: Duration,
) -> RepeatOutcome {
    for _ in 0..repeats {
        if control.stop.load(Ordering::SeqCst)
            || control.state.load(Ordering::SeqCst) == STATE_PAUSED
        {
            return RepeatOutcome::Interrupted;
        }
        let wrote = {
            let mut pipe_guard = stdin.lock().unwrap();
            match pipe_guard.as_mut() {
                Some(pipe) => pipe.write_all(frame.as_raw()).is_ok(),
                None => return RepeatOutcome::Closed,
            }
        };
        if !wrote {
            return RepeatOutcome::WriteFailed;
        }
        control.frames.fetch_add(1, Ordering::SeqCst);
        *control.pace.lock().unwrap() += frame_interval;
    }
    RepeatOutcome::Continue
}

/// Drives one recording session's frame pump: grabs a frame, feeds it to the
/// encoder pipe, and paces or pauses on the shared control state. Runs on the
/// session-setup thread until stop or a fatal error closes the pipe.
fn run_pump(
    mut grab_frame: Box<dyn FnMut() -> anyhow::Result<Arc<RgbaImage>>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    control: Arc<PumpControl>,
    frame_rate: u32,
    fatal: Sender<String>,
    mut fallback: Option<SoftwareFallback>,
) {
    let frame_interval = Duration::from_secs_f64(1.0 / f64::from(frame_rate.max(1)));
    let mut last_frame: Option<Arc<RgbaImage>> = None;

    loop {
        if control.stop.load(Ordering::SeqCst) {
            break;
        }
        // A paused session parks here until it resumes or stops; the pacing
        // deadline restarts afterwards so no stale burst is emitted.
        let missed_repeats = {
            let mut next_at = control.pace.lock().unwrap();
            while control.state.load(Ordering::SeqCst) == STATE_PAUSED
                && !control.stop.load(Ordering::SeqCst)
            {
                next_at = control.pace_changed.wait(next_at).unwrap();
            }
            if control.stop.load(Ordering::SeqCst) {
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
                let wait = next_at.saturating_duration_since(now);
                if !wait.is_zero() {
                    let _ = control.pace_changed.wait_timeout(next_at, wait).unwrap();
                    if control.state.load(Ordering::SeqCst) == STATE_PAUSED
                        || control.stop.load(Ordering::SeqCst)
                    {
                        continue;
                    }
                }
                0
            }
        };

        if missed_repeats > 0
            && let Some(prev) = last_frame.as_ref()
        {
            match emit_repeat_frames(missed_repeats, prev, &stdin, &control, frame_interval) {
                RepeatOutcome::Continue => {}
                RepeatOutcome::Interrupted => continue,
                RepeatOutcome::Closed => break,
                RepeatOutcome::WriteFailed => {
                    let _ = fatal.send("the encoder stopped before the recording finished".into());
                    control.first_frame.lock().unwrap().take();
                    break;
                }
            }
        }

        let frame = grab_frame();
        match frame {
            Ok(image) => {
                let mut pipe_guard = stdin.lock().unwrap();
                if pipe_guard.is_none() {
                    break;
                }
                let wrote = pipe_guard
                    .as_mut()
                    .is_some_and(|pipe| pipe.write_all(image.as_raw()).is_ok());
                if !wrote {
                    let recovered = if control.frames.load(Ordering::SeqCst) == 0
                        && let Some(fb) = fallback.take()
                    {
                        drop(pipe_guard.take());
                        match swap_to_software_encoder(fb) {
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
                        // The encoder exited (crash, OOM, a failed
                        // output write); report so the session does not
                        // linger as active forever.
                        let _ =
                            fatal.send("the encoder stopped before the recording finished".into());
                        // Fail a still-pending start immediately instead
                        // of at the first-frame deadline.
                        control.first_frame.lock().unwrap().take();
                        break;
                    }
                }
                control.failures.store(0, Ordering::SeqCst);
                if control.frames.fetch_add(1, Ordering::SeqCst) == 0
                    && let Some(sender) = control.first_frame.lock().unwrap().take()
                {
                    let _ = sender.send(());
                }
                last_frame = Some(image);
                *control.pace.lock().unwrap() += frame_interval;
            }
            Err(error) => {
                if error.downcast_ref::<X11WindowClosed>().is_some() {
                    control.first_frame.lock().unwrap().take();
                    if control.frames.load(Ordering::SeqCst) > 0 {
                        send_event(
                            "screen-recorder:error",
                            Some(json!({
                                "code": RECORDING_TARGET_CLOSED,
                                "message": "The recorded window was closed",
                            })),
                        );
                    }
                    break;
                }
                eprintln!("[recorder] frame grab failed: {error:#}");
                *control.pace.lock().unwrap() += frame_interval;
                let failures = control.failures.fetch_add(1, Ordering::SeqCst) + 1;
                if failures >= MAX_CONSECUTIVE_GRAB_FAILURES {
                    let _ = fatal.send("the frame pump stopped delivering frames".into());
                    // Fail a still-pending start immediately instead of at
                    // the first-frame deadline.
                    control.first_frame.lock().unwrap().take();
                    // Close the pipe so FFmpeg finalizes what it has.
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct ResolvedStartOptions {
    is_direct: bool,
    mux_audio: bool,
    capture_cursor: bool,
    track_cursor: bool,
    container: &'static str,
    codec: String,
    rate: ffmpeg::VideoRate,
    output_width: Option<u32>,
    output_height: Option<u32>,
    quality_preset: Option<String>,
    rate_control: Option<String>,
    fragmented: bool,
}

impl ResolvedStartOptions {
    fn from_wire(wire: &ScreenRecorderStartRequest) -> Self {
        let is_direct = matches!(wire.mode.as_deref(), Some("direct"));
        let mux_audio = wire.mux_audio.unwrap_or(is_direct);
        let capture_cursor = wire.capture_cursor.unwrap_or(is_direct);
        let track_cursor = wire.track_cursor.unwrap_or(!is_direct);
        let container = resolve_container(wire.container.as_deref(), &wire.output_path);
        let codec = wire.codec.as_deref().unwrap_or("auto").to_string();
        let rate = resolve_video_rate(
            wire.rate_control.as_deref(),
            wire.bitrate_kbps,
            wire.quality_level,
        );
        let fragmented = wire.fragmented.unwrap_or(true);
        Self {
            is_direct,
            mux_audio,
            capture_cursor,
            track_cursor,
            container,
            codec,
            rate,
            output_width: wire.output_width,
            output_height: wire.output_height,
            quality_preset: wire.quality_preset.clone(),
            rate_control: wire.rate_control.clone(),
            fragmented,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FfmpegRecordingConfig {
    src_width: u32,
    src_height: u32,
    out_width: u32,
    out_height: u32,
    frame_rate: u32,
    rate: ffmpeg::VideoRate,
    container: &'static str,
    fragmented: bool,
    audio_sources: MuxAudioSources,
    pcm_audio_input: Option<std::path::PathBuf>,
}

struct StopSummary {
    output_path: String,
    cursor_path: Option<std::path::PathBuf>,
    camera_path: Option<String>,
    keys_path: Option<std::path::PathBuf>,
    system_audio_path: Option<String>,
    mic_audio_path: Option<String>,
    duration: f64,
    codec: &'static str,
    container: &'static str,
    file_size_bytes: u64,
}

fn stop_reply_payload(summary: &StopSummary) -> serde_json::Value {
    json!({
        "success": true,
        "state": "idle",
        "message": "Recording stopped",
        "outputPath": summary.output_path,
        "cursorPath": summary.cursor_path,
        "cameraPath": summary.camera_path,
        "keysPath": summary.keys_path,
        "systemAudioPath": summary.system_audio_path,
        "micAudioPath": summary.mic_audio_path,
        "duration": summary.duration,
        "codec": summary.codec,
        "container": summary.container,
        "fileSizeBytes": summary.file_size_bytes,
    })
}

fn stop_event_payload(summary: &StopSummary) -> serde_json::Value {
    json!({
        "outputPath": summary.output_path,
        "cursorPath": summary.cursor_path,
        "cameraPath": summary.camera_path,
        "keysPath": summary.keys_path,
        "systemAudioPath": summary.system_audio_path,
        "micAudioPath": summary.mic_audio_path,
        "duration": summary.duration,
        "codec": summary.codec,
        "container": summary.container,
        "fileSizeBytes": summary.file_size_bytes,
    })
}

fn capabilities_for_binary(binary: Option<&std::path::Path>) -> ScreenRecorderCapabilities {
    let encoders = binary
        .map(ffmpeg::probe_linux_video_capabilities)
        .unwrap_or_default();
    ScreenRecorderCapabilities {
        encoders,
        supports_muxed_audio: true,
        supports_output_scaling: true,
        supports_cursor_capture: true,
        supports_fragmented_mp4: true,
        supports_mkv: true,
    }
}

fn resolve_container(requested: Option<&str>, output_path: &std::path::Path) -> &'static str {
    if let Some(container) = requested {
        return match container {
            "mkv" => "mkv",
            "mov" => "mov",
            _ => "mp4",
        };
    }
    match output_path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mkv") => "mkv",
        Some("mov") => "mov",
        _ => "mp4",
    }
}

pub(crate) fn resolve_video_rate(
    rate_control: Option<&str>,
    bitrate_kbps: Option<u32>,
    quality_level: Option<u32>,
) -> ffmpeg::VideoRate {
    match (rate_control, bitrate_kbps) {
        (Some("cq"), _) => ffmpeg::VideoRate::Crf(quality_level.unwrap_or(23)),
        (_, Some(kbps)) => ffmpeg::VideoRate::Bitrate(kbps.saturating_mul(1000)),
        (_, None) => ffmpeg::VideoRate::Crf(quality_level.unwrap_or(23)),
    }
}

pub(crate) fn x264_encoder() -> ffmpeg::LinuxVideoEncoder {
    ffmpeg::LinuxVideoEncoder {
        codec: ffmpeg::LinuxVideoCodec::H264,
        backend: ffmpeg::LinuxVideoBackend::X264,
    }
}

pub(crate) fn should_fallback_video_to_software(
    encoder: &ffmpeg::LinuxVideoEncoder,
    frames_written: u64,
    x264_available: bool,
) -> bool {
    x264_available && frames_written == 0 && encoder.is_hardware()
}

pub(crate) fn resolve_recording_encoder(
    binary: &std::path::Path,
    requested_codec: &str,
) -> Option<ffmpeg::LinuxVideoEncoder> {
    ffmpeg::resolve_linux_video_encoder(binary, requested_codec).or_else(|| {
        if requested_codec == "auto" {
            return None;
        }
        eprintln!(
            "[recorder] requested codec {requested_codec} is unavailable; falling back to auto"
        );
        ffmpeg::resolve_linux_video_encoder(binary, "auto")
    })
}

fn split_video_input_and_output(video_args: &[String]) -> (&[String], &[String]) {
    let pipe_end = video_args
        .windows(2)
        .position(|pair| pair[0] == "-i" && pair[1] == "pipe:0")
        .map(|index| index + 2)
        .unwrap_or(video_args.len());
    let tail = &video_args[pipe_end..];
    let output_end = match tail.last().map(String::as_str) {
        Some("-y") => tail.len() - 1,
        _ => tail.len(),
    };
    (&video_args[..pipe_end], &tail[..output_end])
}

fn muxed_audio_codec_args(container: &str) -> [&'static str; 8] {
    match container {
        "mkv" => [
            "-c:a", "libopus", "-b:a", "128k", "-ar", "48000", "-ac", "2",
        ],
        _ => ["-c:a", "aac", "-b:a", "192k", "-ar", "48000", "-ac", "2"],
    }
}

fn build_recording_ffmpeg_args(
    encoder: &ffmpeg::LinuxVideoEncoder,
    config: &FfmpegRecordingConfig,
) -> Vec<String> {
    let video_args = ffmpeg::linux_recording_video_args(
        encoder,
        "rgba",
        config.src_width,
        config.src_height,
        config.out_width,
        config.out_height,
        config.frame_rate,
        config.rate,
        config.container,
        config.fragmented,
    );
    if let Some(pcm_path) = config.pcm_audio_input.as_deref() {
        let (input_prefix, output_video) = split_video_input_and_output(&video_args);
        let mut args = Vec::with_capacity(video_args.len() + 24);
        args.extend_from_slice(input_prefix);
        args.extend([
            "-f".into(),
            "s16le".into(),
            "-ar".into(),
            AUDIO_SAMPLE_RATE.to_string(),
            "-ac".into(),
            AUDIO_CHANNELS.to_string(),
            "-i".into(),
            pcm_path.to_string_lossy().into_owned(),
            "-map".into(),
            "0:v".into(),
            "-map".into(),
            "1:a".into(),
        ]);
        args.extend_from_slice(output_video);
        args.extend(muxed_audio_codec_args(config.container).map(String::from));
        args.push("-shortest".into());
        args.push("-y".into());
        return args;
    }
    let audio_inputs = config.audio_sources.inputs();
    if audio_inputs.is_empty() {
        return video_args;
    }
    let (input_prefix, output_video) = split_video_input_and_output(&video_args);
    let mut args = Vec::with_capacity(video_args.len() + audio_inputs.len() * 4 + 16);
    args.extend_from_slice(input_prefix);
    for source in &audio_inputs {
        args.extend(["-f".into(), "pulse".into(), "-i".into(), (*source).into()]);
    }
    match audio_inputs.len() {
        1 => args.extend(["-map".into(), "0:v".into(), "-map".into(), "1:a".into()]),
        _ => args.extend([
            "-filter_complex".into(),
            "[1:a][2:a]amix=inputs=2:duration=longest:normalize=0[aout]".into(),
            "-map".into(),
            "0:v".into(),
            "-map".into(),
            "[aout]".into(),
        ]),
    }
    args.extend_from_slice(output_video);
    args.extend(muxed_audio_codec_args(config.container).map(String::from));
    args.push("-shortest".into());
    args.push("-y".into());
    args
}

fn spawn_ffmpeg_with_encoder(
    binary: &std::path::Path,
    encoder: &ffmpeg::LinuxVideoEncoder,
    config: &FfmpegRecordingConfig,
    output_path: &std::path::Path,
) -> Option<(Child, Arc<Mutex<Option<ChildStdin>>>)> {
    let args = build_recording_ffmpeg_args(encoder, config);
    let mut command = Command::new(binary);
    command
        .args(&args)
        .arg(output_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = command.spawn().ok()?;
    let stdin = child.stdin.take()?;
    let stderr = child.stderr.take()?;
    let stdin = Arc::new(Mutex::new(Some(stdin)));
    ffmpeg::spawn_stderr_tail(stderr, |line| eprintln!("[recorder] ffmpeg: {line}"));
    Some((child, stdin))
}

fn state_str(state: u8) -> &'static str {
    match state {
        STATE_RECORDING => "recording",
        STATE_PAUSED => "paused",
        _ => "idle",
    }
}

fn elapsed_seconds(active: &ActiveRecording) -> f64 {
    let frames = active.control.frames.load(Ordering::SeqCst);
    frames as f64 / f64::from(active.frame_rate.max(1))
}

fn toggle_reply(enabled: bool) -> Reply {
    Reply::Now(Ok(Some(json!({ "success": true, "enabled": enabled }))))
}

pub(crate) fn reply_error(code: &str, message: &str) -> Reply {
    Reply::Now(Err((code.to_string(), message.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn states_render_like_the_windows_contract() {
        assert_eq!(state_str(0), "idle");
        assert_eq!(state_str(STATE_RECORDING), "recording");
        assert_eq!(state_str(STATE_PAUSED), "paused");
    }

    #[test]
    fn duration_is_the_encoded_frame_count_at_the_session_rate() {
        let control = PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(150),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        };
        let active = ActiveRecording {
            control: Arc::new(control),
            child: Arc::new(Mutex::new(ffmpeg_placeholder_child())),
            stdin: Arc::new(Mutex::new(None)),
            output_path: std::path::PathBuf::from("/tmp/recording.mov"),
            ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
            frame_rate: 30,
            generation: 0,
            pump_done: Some(std::sync::mpsc::channel().1),
            tracks: Vec::new(),
            input: None,
            codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
            container: "mov",
            is_direct: false,
            mux_audio: false,
            camera_device: None,
            direct_audio: None,
            has_pulse_muxed_audio: false,
        };
        assert_eq!(elapsed_seconds(&active), 5.0);
    }

    #[test]
    fn paces_a_transient_capture_failure_and_recovers_on_the_next_frame() {
        let control = Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });
        let (done_sender, done_receiver) = std::sync::mpsc::channel();
        *control.done.lock().unwrap() = Some(done_sender);
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn raw-frame sink");
        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let attempts = Arc::new(AtomicU32::new(0));
        let frame_control = control.clone();
        let frame_attempts = attempts.clone();
        let (fatal_sender, _fatal_receiver) = std::sync::mpsc::channel();
        let started_at = Instant::now();

        run_pump(
            Box::new(move || {
                if frame_attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(anyhow::anyhow!("transient capture failure"));
                }
                frame_control.stop.store(true, Ordering::SeqCst);
                Ok(Arc::new(RgbaImage::from_pixel(2, 2, Rgba([1, 2, 3, 255]))))
            }),
            stdin.clone(),
            control.clone(),
            30,
            fatal_sender,
            None,
        );

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert!(started_at.elapsed() >= Duration::from_millis(20));
        done_receiver.recv().expect("pump completion");
        drop(stdin.lock().unwrap().take());
        assert!(child.wait().expect("wait for raw-frame sink").success());
    }

    #[test]
    fn stop_waits_for_an_in_flight_frame_before_closing_encoder_input() {
        let control = Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });
        let (done_sender, done_receiver) = std::sync::mpsc::channel();
        *control.done.lock().unwrap() = Some(done_sender);
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn raw-frame sink");
        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let (frame_started_sender, frame_started_receiver) = std::sync::mpsc::channel();
        let (continue_frame_sender, continue_frame_receiver) = std::sync::mpsc::channel();
        let pump_control = control.clone();
        let pump_stdin = stdin.clone();
        let (fatal_sender, _fatal_receiver) = std::sync::mpsc::channel();
        let pump = std::thread::spawn(move || {
            run_pump(
                Box::new(move || {
                    frame_started_sender.send(()).expect("signal frame start");
                    continue_frame_receiver
                        .recv()
                        .expect("allow in-flight frame to finish");
                    Ok(Arc::new(RgbaImage::from_pixel(2, 2, Rgba([1, 2, 3, 255]))))
                }),
                pump_stdin,
                pump_control,
                30,
                fatal_sender,
                None,
            )
        });
        frame_started_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("frame pump entered capture");

        let stop_control = control.clone();
        let stop_stdin = stdin.clone();
        let stop = std::thread::spawn(move || {
            signal_pump_stop(&stop_control);
            finish_pump_and_encoder(
                &done_receiver,
                &stop_stdin,
                &Arc::new(Mutex::new(child)),
                Duration::from_secs(1),
                Duration::from_secs(1),
            )
        });
        let stop_deadline = Instant::now() + Duration::from_secs(1);
        while !control.stop.load(Ordering::SeqCst) {
            assert!(Instant::now() < stop_deadline, "stop was not signalled");
            std::thread::yield_now();
        }
        continue_frame_sender
            .send(())
            .expect("release in-flight frame");

        let (pump_finished, encoder_finished) = stop.join().expect("stop completion");
        pump.join().expect("frame pump completion");

        assert!(pump_finished);
        assert!(encoder_finished);
        assert_eq!(control.frames.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn stop_kills_a_blocked_encoder_and_rejects_its_failed_exit() {
        let control = Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });
        let (done_sender, done_receiver) = std::sync::mpsc::channel();
        *control.done.lock().unwrap() = Some(done_sender);
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn blocked encoder");
        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let (frame_started_sender, frame_started_receiver) = std::sync::mpsc::channel();
        let pump_control = control.clone();
        let pump_stdin = stdin.clone();
        let (fatal_sender, _fatal_receiver) = std::sync::mpsc::channel();
        let pump = std::thread::spawn(move || {
            run_pump(
                Box::new(move || {
                    frame_started_sender.send(()).expect("signal frame start");
                    Ok(Arc::new(RgbaImage::from_pixel(
                        2048,
                        512,
                        Rgba([1, 2, 3, 255]),
                    )))
                }),
                pump_stdin,
                pump_control,
                30,
                fatal_sender,
                None,
            )
        });
        frame_started_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("frame pump entered capture");
        let write_deadline = Instant::now() + Duration::from_secs(1);
        let writer_blocked = loop {
            match stdin.try_lock() {
                Ok(guard) => drop(guard),
                Err(std::sync::TryLockError::WouldBlock) => break true,
                Err(std::sync::TryLockError::Poisoned(error)) => drop(error.into_inner()),
            }
            if Instant::now() >= write_deadline {
                break false;
            }
            std::thread::yield_now();
        };

        signal_pump_stop(&control);
        let (pump_finished, encoder_finished) = finish_pump_and_encoder(
            &done_receiver,
            &stdin,
            &Arc::new(Mutex::new(child)),
            Duration::from_millis(50),
            Duration::from_millis(50),
        );
        pump.join().expect("frame pump completion");

        assert!(writer_blocked, "frame writer never blocked on the encoder");
        assert!(pump_finished);
        assert!(!encoder_finished);
        assert_eq!(control.frames.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn stop_rejects_an_encoder_that_exits_with_a_nonzero_status() {
        let control = PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(1),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        };
        let (_, done_receiver) = std::sync::mpsc::channel();
        let mut child = Command::new("sh")
            .args(["-c", "exit 23"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn failed encoder");
        let stdin = Arc::new(Mutex::new(child.stdin.take()));

        signal_pump_stop(&control);
        let (pump_finished, encoder_finished) = finish_pump_and_encoder(
            &done_receiver,
            &stdin,
            &Arc::new(Mutex::new(child)),
            Duration::from_millis(50),
            Duration::from_secs(1),
        );

        assert!(pump_finished);
        assert!(!encoder_finished);
    }

    #[test]
    fn failed_start_kills_a_blocked_encoder_before_waiting_for_its_pipe_lock() {
        let control = Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });
        let (done_sender, done_receiver) = std::sync::mpsc::channel();
        *control.done.lock().unwrap() = Some(done_sender);
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn blocked encoder");
        let child_id = child.id();
        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let (frame_started_sender, frame_started_receiver) = std::sync::mpsc::channel();
        let pump_control = control.clone();
        let pump_stdin = stdin.clone();
        let (fatal_sender, _fatal_receiver) = std::sync::mpsc::channel();
        let pump = std::thread::spawn(move || {
            run_pump(
                Box::new(move || {
                    frame_started_sender.send(()).expect("signal frame start");
                    Ok(Arc::new(RgbaImage::from_pixel(
                        2048,
                        512,
                        Rgba([1, 2, 3, 255]),
                    )))
                }),
                pump_stdin,
                pump_control,
                30,
                fatal_sender,
                None,
            )
        });
        frame_started_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("frame pump entered capture");
        let write_deadline = Instant::now() + Duration::from_secs(1);
        let writer_blocked = loop {
            match stdin.try_lock() {
                Ok(guard) => drop(guard),
                Err(std::sync::TryLockError::WouldBlock) => break true,
                Err(std::sync::TryLockError::Poisoned(error)) => drop(error.into_inner()),
            }
            if Instant::now() >= write_deadline {
                break false;
            }
            std::thread::yield_now();
        };
        let setup_pending = Arc::new(Mutex::new(Some(0)));
        let active = ActiveRecording {
            control,
            child: Arc::new(Mutex::new(child)),
            stdin,
            output_path: std::path::PathBuf::from("/tmp/failed-start.mp4"),
            ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
            frame_rate: 30,
            generation: 0,
            pump_done: Some(done_receiver),
            tracks: Vec::new(),
            input: None,
            codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
            container: "mp4",
            is_direct: false,
            mux_audio: false,
            camera_device: None,
            direct_audio: None,
            has_pulse_muxed_audio: false,
        };
        let pending_for_cleanup = setup_pending.clone();
        let (cleanup_done_sender, cleanup_done_receiver) = std::sync::mpsc::channel();
        let cleanup = std::thread::spawn(move || {
            cleanup_failed_start(active, pending_for_cleanup, Duration::from_millis(100));
            cleanup_done_sender
                .send(())
                .expect("signal cleanup completion");
        });
        let cleanup_finished = cleanup_done_receiver
            .recv_timeout(Duration::from_secs(1))
            .is_ok();
        if !cleanup_finished {
            unsafe {
                libc::kill(child_id as libc::pid_t, libc::SIGKILL);
            }
        }
        cleanup.join().expect("failed-start cleanup");
        pump.join().expect("frame pump completion");

        assert!(writer_blocked, "frame writer never blocked on the encoder");
        assert!(
            cleanup_finished,
            "failed-start cleanup blocked on pipe lock"
        );
        assert_eq!(*setup_pending.lock().unwrap(), None);
    }

    #[test]
    fn failed_start_cleanup_runs_off_thread_and_keeps_retry_blocked_until_worker_exits() {
        let control = Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });
        let (done_sender, done_receiver) = std::sync::mpsc::channel();
        *control.done.lock().unwrap() = Some(done_sender);
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn encoder");
        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let (frame_started_sender, frame_started_receiver) = std::sync::mpsc::channel();
        let (continue_frame_sender, continue_frame_receiver) = std::sync::mpsc::channel();
        let pump_control = control.clone();
        let pump_stdin = stdin.clone();
        let (fatal_sender, _fatal_receiver) = std::sync::mpsc::channel();
        let pump = std::thread::spawn(move || {
            run_pump(
                Box::new(move || {
                    frame_started_sender.send(()).expect("signal frame start");
                    continue_frame_receiver
                        .recv()
                        .expect("release blocked frame capture");
                    Ok(Arc::new(RgbaImage::from_pixel(2, 2, Rgba([1, 2, 3, 255]))))
                }),
                pump_stdin,
                pump_control,
                30,
                fatal_sender,
                None,
            )
        });
        frame_started_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("frame pump entered capture");
        let setup_pending = Arc::new(Mutex::new(Some(0)));
        spawn_failed_start_cleanup(
            ActiveRecording {
                control,
                child: Arc::new(Mutex::new(child)),
                stdin,
                output_path: std::path::PathBuf::from("/tmp/stuck-start.mp4"),
                ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
                frame_rate: 30,
                generation: 0,
                pump_done: Some(done_receiver),
                tracks: Vec::new(),
                input: None,
                codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
                container: "mp4",
                is_direct: false,
                mux_audio: false,
                camera_device: None,
                direct_audio: None,
                has_pulse_muxed_audio: false,
            },
            setup_pending.clone(),
            Duration::from_millis(50),
        );
        assert_eq!(*setup_pending.lock().unwrap(), Some(0));
        continue_frame_sender
            .send(())
            .expect("release blocked frame");
        let deadline = Instant::now() + Duration::from_secs(1);
        while *setup_pending.lock().unwrap() == Some(0) {
            assert!(
                Instant::now() < deadline,
                "worker cleanup did not release retry gate"
            );
            std::thread::yield_now();
        }
        pump.join().expect("frame pump completion");
    }

    #[test]
    fn stop_keeps_retries_blocked_until_a_timed_out_pump_exits() {
        let control = Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });
        let (done_sender, done_receiver) = std::sync::mpsc::channel();
        *control.done.lock().unwrap() = Some(done_sender);
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn encoder");
        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let (frame_started_sender, frame_started_receiver) = std::sync::mpsc::channel();
        let (continue_frame_sender, continue_frame_receiver) = std::sync::mpsc::channel();
        let pump_control = control.clone();
        let pump_stdin = stdin.clone();
        let (fatal_sender, _fatal_receiver) = std::sync::mpsc::channel();
        let pump = std::thread::spawn(move || {
            run_pump(
                Box::new(move || {
                    frame_started_sender.send(()).expect("signal frame start");
                    continue_frame_receiver
                        .recv()
                        .expect("release blocked frame capture");
                    Ok(Arc::new(RgbaImage::from_pixel(2, 2, Rgba([1, 2, 3, 255]))))
                }),
                pump_stdin,
                pump_control,
                30,
                fatal_sender,
                None,
            )
        });
        frame_started_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("frame pump entered capture");
        let setup_pending = Arc::new(Mutex::new(Some(1)));
        signal_pump_stop(&control);
        let (pump_finished, encoder_finished) = finish_pump_and_encoder(
            &done_receiver,
            &stdin,
            &Arc::new(Mutex::new(child)),
            Duration::from_millis(50),
            Duration::from_millis(50),
        );
        assert!(!pump_finished);
        assert!(!encoder_finished);
        release_setup_when_pump_stops(done_receiver, setup_pending.clone(), 1, Duration::ZERO);
        assert_eq!(*setup_pending.lock().unwrap(), Some(1));
        continue_frame_sender
            .send(())
            .expect("release blocked frame");
        let deadline = Instant::now() + Duration::from_secs(1);
        while *setup_pending.lock().unwrap() == Some(1) {
            assert!(
                Instant::now() < deadline,
                "timed-out stop did not release retry gate after worker exit"
            );
            std::thread::yield_now();
        }
        pump.join().expect("frame pump completion");
    }

    #[test]
    fn session_transfer_blocks_retries_until_finalization_and_scopes_gate_release() {
        let control = Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(1),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });
        let recording = Arc::new(Mutex::new(Some(ActiveRecording {
            control,
            child: Arc::new(Mutex::new(ffmpeg_placeholder_child())),
            stdin: Arc::new(Mutex::new(None)),
            output_path: std::path::PathBuf::from("/tmp/same-output.mp4"),
            ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
            frame_rate: 30,
            generation: 1,
            pump_done: Some(std::sync::mpsc::channel().1),
            tracks: Vec::new(),
            input: None,
            codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
            container: "mp4",
            is_direct: false,
            mux_audio: false,
            camera_device: None,
            direct_audio: None,
            has_pulse_muxed_audio: false,
        })));
        let setup_pending = Arc::new(Mutex::new(None));
        let (taken_sender, taken_receiver) = std::sync::mpsc::channel();
        let (finalize_sender, finalize_receiver) = std::sync::mpsc::channel();
        let cleanup_recording = recording.clone();
        let cleanup_gate = setup_pending.clone();
        let cleanup = std::thread::spawn(move || {
            let active = take_session(&cleanup_recording, &cleanup_gate, Some(1))
                .expect("take session for stop finalization");
            taken_sender.send(()).expect("signal session transfer");
            finalize_receiver
                .recv()
                .expect("finish old output before releasing reservation");
            clear_setup_pending(&cleanup_gate, active.generation);
            active
                .child
                .lock()
                .unwrap()
                .wait()
                .expect("wait for completed encoder");
        });
        taken_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("session transfer");

        assert!(!reserve_setup(&recording, &setup_pending, 2));
        assert_eq!(*setup_pending.lock().unwrap(), Some(1));
        finalize_sender.send(()).expect("release old reservation");
        cleanup.join().expect("old session finalization");

        assert!(reserve_setup(&recording, &setup_pending, 2));
        clear_setup_pending(&setup_pending, 1);
        assert_eq!(*setup_pending.lock().unwrap(), Some(2));
    }

    #[test]
    fn dropping_module_terminates_live_recording_and_tracks_with_arc_clones_held() {
        let module = ScreenRecorderModule::new(Backend::X11, Arc::new(CameraHub::new()));
        let held_arc = module.recording.clone();
        let video_child = Command::new("sleep")
            .arg("60")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn video sleep");
        let video_pid = video_child.id() as libc::pid_t;
        let track_child = Command::new("sleep")
            .arg("60")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn track sleep");
        let track_pid = track_child.id() as libc::pid_t;
        let control = Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });
        *module.recording.lock().unwrap() = Some(ActiveRecording {
            control,
            child: Arc::new(Mutex::new(video_child)),
            stdin: Arc::new(Mutex::new(None)),
            output_path: std::path::PathBuf::from("/tmp/drop-module.mp4"),
            ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
            frame_rate: 30,
            generation: 1,
            pump_done: Some(std::sync::mpsc::channel().1),
            tracks: vec![Track::for_test(
                TrackKind::Microphone,
                std::path::PathBuf::from("/tmp/mic.m4a"),
                track_child,
            )],
            input: None,
            codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
            container: "mp4",
            is_direct: false,
            mux_audio: false,
            camera_device: None,
            direct_audio: None,
            has_pulse_muxed_audio: false,
        });
        drop(module);
        assert!(held_arc.lock().unwrap().is_none());
        assert_eq!(unsafe { libc::kill(video_pid, 0) }, -1);
        assert_eq!(unsafe { libc::kill(track_pid, 0) }, -1);
        drop(held_arc);
    }

    #[test]
    fn dropping_active_recording_does_not_deadlock_while_stdin_lock_is_held() {
        let child = Command::new("sleep")
            .arg("60")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn blocked sleep");
        let pid = child.id() as libc::pid_t;
        let stdin = Arc::new(Mutex::new(None));
        let control = Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });
        let active = ActiveRecording {
            control,
            child: Arc::new(Mutex::new(child)),
            stdin: stdin.clone(),
            output_path: std::path::PathBuf::from("/tmp/drop-deadlock.mp4"),
            ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
            frame_rate: 30,
            generation: 1,
            pump_done: Some(std::sync::mpsc::channel().1),
            tracks: Vec::new(),
            input: None,
            codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
            container: "mp4",
            is_direct: false,
            mux_audio: false,
            camera_device: None,
            direct_audio: None,
            has_pulse_muxed_audio: false,
        };
        let guard = stdin.lock().unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            drop(active);
            let _ = done_tx.send(());
        });
        assert!(done_rx.recv_timeout(Duration::from_secs(2)).is_ok());
        drop(guard);
        handle.join().unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    }

    fn ffmpeg_placeholder_child() -> Child {
        // The duration math never touches the child, so a shell no-op is a
        // cheap stand-in for a real encoder process in tests.
        Command::new("true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn true")
    }

    fn assert_first_frame_fallback_to_libx264(
        encoder: ffmpeg::LinuxVideoEncoder,
        config: FfmpegRecordingConfig,
        output_name: &str,
    ) {
        use std::os::unix::fs::PermissionsExt;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "poratake-pump-fallback-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("ffmpeg");
        let label = encoder.label();
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nfor arg in \"$@\"; do out=\"$arg\"; done\ncase \"$*\" in\n  *\"-c:v {label}\"*) printf partial > \"$out\"; exit 1 ;;\n  *\"-c:v libx264\"*) cat > \"$out\"; exit 0 ;;\n  *) exit 2 ;;\nesac\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();

        let output = dir.join(output_name);
        let (child, stdin) =
            spawn_ffmpeg_with_encoder(&fake, &encoder, &config, &output).expect("spawn fake");
        let child = Arc::new(Mutex::new(child));
        let active_codec = Arc::new(Mutex::new(encoder.codec));
        let control = Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });
        let (first_tx, first_rx) = std::sync::mpsc::channel();
        *control.first_frame.lock().unwrap() = Some(first_tx);
        let (fatal_tx, fatal_rx) = std::sync::mpsc::channel();
        let fallback = Some(SoftwareFallback {
            binary: fake,
            config: config.clone(),
            output_path: output.clone(),
            child: child.clone(),
            active_codec: active_codec.clone(),
            failed_label: label,
        });
        let frame_control = control.clone();
        let image = Arc::new(RgbaImage::from_pixel(
            config.src_width,
            config.src_height,
            Rgba([9, 8, 7, 255]),
        ));
        let expected = image.as_raw().clone();

        run_pump(
            Box::new(move || {
                frame_control.stop.store(true, Ordering::SeqCst);
                Ok(image.clone())
            }),
            stdin.clone(),
            control.clone(),
            config.frame_rate,
            fatal_tx,
            fallback,
        );

        assert!(first_rx.try_recv().is_ok());
        assert!(fatal_rx.try_recv().is_err());
        assert_eq!(control.frames.load(Ordering::SeqCst), 1);
        assert_eq!(*active_codec.lock().unwrap(), ffmpeg::LinuxVideoCodec::H264);
        drop(stdin.lock().unwrap().take());
        assert!(child.lock().unwrap().wait().unwrap().success());
        let actual = std::fs::read(&output).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(actual, expected);
    }

    #[test]
    fn pump_falls_back_to_libx264_on_first_frame_failure() {
        let base_config = FfmpegRecordingConfig {
            src_width: 256,
            src_height: 256,
            out_width: 256,
            out_height: 256,
            frame_rate: 30,
            rate: ffmpeg::VideoRate::Crf(23),
            container: "mp4",
            fragmented: true,
            audio_sources: MuxAudioSources::default(),
            pcm_audio_input: None,
        };
        assert_first_frame_fallback_to_libx264(
            ffmpeg::LinuxVideoEncoder {
                codec: ffmpeg::LinuxVideoCodec::H264,
                backend: ffmpeg::LinuxVideoBackend::Nvenc,
            },
            base_config.clone(),
            "screen-h264.mp4",
        );
        assert_first_frame_fallback_to_libx264(
            ffmpeg::LinuxVideoEncoder {
                codec: ffmpeg::LinuxVideoCodec::Av1,
                backend: ffmpeg::LinuxVideoBackend::Nvenc,
            },
            FfmpegRecordingConfig {
                out_width: 128,
                out_height: 128,
                rate: ffmpeg::VideoRate::Bitrate(12_000_000),
                audio_sources: MuxAudioSources {
                    system: Some("sink.monitor".into()),
                    microphone: Some("default".into()),
                },
                ..base_config.clone()
            },
            "screen-av1.mp4",
        );
        assert_first_frame_fallback_to_libx264(
            ffmpeg::LinuxVideoEncoder {
                codec: ffmpeg::LinuxVideoCodec::Hevc,
                backend: ffmpeg::LinuxVideoBackend::Vaapi {
                    device: std::path::PathBuf::from("/dev/dri/renderD128"),
                },
            },
            FfmpegRecordingConfig {
                container: "mkv",
                audio_sources: MuxAudioSources {
                    system: Some("sink.monitor".into()),
                    microphone: None,
                },
                ..base_config
            },
            "screen-hevc.mkv",
        );
    }

    #[test]
    fn missed_frame_slots_computes_exact_overrun_count() {
        let interval = Duration::from_millis(33);
        assert_eq!(missed_frame_slots(Duration::ZERO, interval), 0);
        assert_eq!(missed_frame_slots(Duration::from_millis(32), interval), 0);
        assert_eq!(missed_frame_slots(Duration::from_millis(33), interval), 1);
        assert_eq!(missed_frame_slots(Duration::from_millis(100), interval), 3);
        assert_eq!(
            missed_frame_slots(Duration::from_millis(100), Duration::ZERO),
            0
        );
    }

    #[test]
    fn pump_repeats_latest_frame_on_overrun_to_keep_frame_count_aligned_with_elapsed_time() {
        let frame_rate = 30_u32;
        let frame_interval = Duration::from_secs_f64(1.0 / f64::from(frame_rate));
        let control = Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        });
        let (done_sender, done_receiver) = std::sync::mpsc::channel();
        *control.done.lock().unwrap() = Some(done_sender);
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn raw-frame sink");
        let stdin = Arc::new(Mutex::new(child.stdin.take()));

        let frame_a = Arc::new(RgbaImage::from_pixel(2, 2, Rgba([10, 20, 30, 255])));
        let frame_b = Arc::new(RgbaImage::from_pixel(2, 2, Rgba([40, 50, 60, 255])));
        let frame_c = Arc::new(RgbaImage::from_pixel(2, 2, Rgba([70, 80, 90, 255])));
        let grab_a = frame_a.clone();
        let grab_b = frame_b.clone();
        let grab_c = frame_c.clone();
        let grab_control = control.clone();
        let mut grab_index = 0_usize;
        let (fatal_sender, fatal_receiver) = std::sync::mpsc::channel();

        run_pump(
            Box::new(move || {
                let current = grab_index;
                grab_index += 1;
                match current {
                    0 => {
                        *grab_control.pace.lock().unwrap() =
                            Instant::now() - (frame_interval * 4 + Duration::from_millis(5));
                        Ok(grab_a.clone())
                    }
                    1 => {
                        assert_eq!(grab_control.frames.load(Ordering::SeqCst), 4);
                        *grab_control.pace.lock().unwrap() = Instant::now() - (frame_interval * 12);
                        Ok(grab_b.clone())
                    }
                    2 => {
                        assert_eq!(grab_control.frames.load(Ordering::SeqCst), 10);
                        grab_control.stop.store(true, Ordering::SeqCst);
                        Ok(grab_c.clone())
                    }
                    _ => unreachable!("pump should have stopped after grab 2"),
                }
            }),
            stdin.clone(),
            control.clone(),
            frame_rate,
            fatal_sender,
            None,
        );

        assert!(fatal_receiver.try_recv().is_err());
        done_receiver.recv().expect("pump completion");
        drop(stdin.lock().unwrap().take());
        let output = child.wait_with_output().expect("collect piped frames");
        assert!(output.status.success());
        assert_eq!(control.frames.load(Ordering::SeqCst), 11);

        let mut expected = Vec::new();
        for _ in 0..4 {
            expected.extend_from_slice(frame_a.as_raw());
        }
        for _ in 0..6 {
            expected.extend_from_slice(frame_b.as_raw());
        }
        expected.extend_from_slice(frame_c.as_raw());
        assert_eq!(output.stdout, expected);
    }

    #[test]
    fn capabilities_response_matches_linux_contract_schema() {
        use std::os::unix::fs::PermissionsExt;

        let empty = capabilities_for_binary(None);
        assert!(empty.encoders.is_empty());
        assert!(empty.supports_muxed_audio);
        assert!(empty.supports_output_scaling);
        assert!(empty.supports_cursor_capture);
        assert!(empty.supports_fragmented_mp4);
        assert!(empty.supports_mkv);

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "poratake-linux-caps-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("ffmpeg");
        std::fs::write(
            &fake,
            "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"-encoders\" ]; then\n    echo \" V..... av1_nvenc AV1\"\n    echo \" V..... hevc_nvenc HEVC\"\n    echo \" V..... h264_nvenc H264\"\n    echo \" V..... libx264 x264\"\n    exit 0\n  fi\n  if [ \"$arg\" = \"-decoders\" ]; then\n    echo \" VFS..D hevc HEVC\"\n    echo \" VFS..D h264 H264\"\n    exit 0\n  fi\ndone\ncat >/dev/null\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        let probed = capabilities_for_binary(Some(&fake));
        assert_eq!(probed.encoders.len(), 4);
        assert_eq!(probed.encoders[0].codec, "av1");
        assert_eq!(probed.encoders[0].backend, "nvenc");
        assert!(probed.encoders[0].hardware);
        assert!(!probed.encoders[0].can_decode_locally);
        assert_eq!(probed.encoders[1].codec, "hevc");
        assert!(probed.encoders[1].can_decode_locally);
        assert_eq!(probed.encoders[2].codec, "h264");
        assert!(probed.encoders[2].hardware);
        assert_eq!(probed.encoders[3].backend, "libx264");
        assert!(!probed.encoders[3].hardware);

        let auto_encoder = resolve_recording_encoder(&fake, "auto").expect("auto hevc");
        assert_eq!(auto_encoder.label(), "hevc_nvenc");
        let explicit_av1 = resolve_recording_encoder(&fake, "av1").expect("explicit av1");
        assert_eq!(explicit_av1.label(), "av1_nvenc");
        let prores_fallback = resolve_recording_encoder(&fake, "prores").expect("fallback auto");
        assert_eq!(prores_fallback.label(), "hevc_nvenc");

        let mut module = ScreenRecorderModule::new(Backend::Headless, Arc::new(CameraHub::new()));
        let request = Request {
            id: "caps-1".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::Capabilities.id().into(),
            params: None,
        };
        let Reply::Now(Ok(Some(payload))) = module.handle(&request) else {
            panic!("capabilities must return immediate success payload");
        };
        let decoded: ScreenRecorderCapabilities =
            serde_json::from_value(payload).expect("deserialize ScreenRecorderCapabilities");
        assert!(decoded.supports_muxed_audio);
        assert!(decoded.supports_output_scaling);
        assert!(decoded.supports_cursor_capture);
        assert!(decoded.supports_fragmented_mp4);
        assert!(decoded.supports_mkv);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolved_start_options_honors_defaults_and_overrides() {
        let studio_wire = ScreenRecorderStartRequest {
            output_path: std::path::PathBuf::from("/tmp/project/recording.mov"),
            ..ScreenRecorderStartRequest::default()
        };
        let studio = ResolvedStartOptions::from_wire(&studio_wire);
        assert!(!studio.is_direct);
        assert!(!studio.mux_audio);
        assert!(!studio.capture_cursor);
        assert!(studio.track_cursor);
        assert_eq!(studio.container, "mov");
        assert_eq!(studio.codec, "auto");
        assert_eq!(studio.rate, ffmpeg::VideoRate::Crf(23));
        assert!(studio.fragmented);

        let direct_wire = ScreenRecorderStartRequest {
            output_path: std::path::PathBuf::from("/tmp/Recording.MKV"),
            mode: Some("direct".into()),
            codec: Some("av1".into()),
            bitrate_kbps: Some(15_000),
            output_width: Some(1920),
            output_height: Some(1080),
            ..ScreenRecorderStartRequest::default()
        };
        let direct = ResolvedStartOptions::from_wire(&direct_wire);
        assert!(direct.is_direct);
        assert!(direct.mux_audio);
        assert!(direct.capture_cursor);
        assert!(!direct.track_cursor);
        assert_eq!(direct.container, "mkv");
        assert_eq!(direct.codec, "av1");
        assert_eq!(direct.rate, ffmpeg::VideoRate::Bitrate(15_000_000));
        assert_eq!(direct.output_width, Some(1920));
        assert_eq!(direct.output_height, Some(1080));
        assert!(direct.fragmented);

        let overridden_wire = ScreenRecorderStartRequest {
            output_path: std::path::PathBuf::from("/tmp/out.mkv"),
            mode: Some("direct".into()),
            container: Some("mp4".into()),
            rate_control: Some("cq".into()),
            bitrate_kbps: Some(20_000),
            quality_level: Some(19),
            mux_audio: Some(false),
            capture_cursor: Some(false),
            track_cursor: Some(true),
            fragmented: Some(false),
            ..ScreenRecorderStartRequest::default()
        };
        let overridden = ResolvedStartOptions::from_wire(&overridden_wire);
        assert_eq!(overridden.container, "mp4");
        assert_eq!(overridden.rate, ffmpeg::VideoRate::Crf(19));
        assert!(!overridden.mux_audio);
        assert!(!overridden.capture_cursor);
        assert!(overridden.track_cursor);
        assert!(!overridden.fragmented);
    }

    #[test]
    fn build_recording_ffmpeg_args_handles_muxed_audio_containers_scaling_and_codecs() {
        let av1_nvenc = ffmpeg::LinuxVideoEncoder {
            codec: ffmpeg::LinuxVideoCodec::Av1,
            backend: ffmpeg::LinuxVideoBackend::Nvenc,
        };
        let hevc_vaapi = ffmpeg::LinuxVideoEncoder {
            codec: ffmpeg::LinuxVideoCodec::Hevc,
            backend: ffmpeg::LinuxVideoBackend::Vaapi {
                device: std::path::PathBuf::from("/dev/dri/renderD128"),
            },
        };
        let h264_x264 = x264_encoder();

        let no_audio = build_recording_ffmpeg_args(
            &h264_x264,
            &FfmpegRecordingConfig {
                src_width: 1920,
                src_height: 1080,
                out_width: 1920,
                out_height: 1080,
                frame_rate: 60,
                rate: ffmpeg::VideoRate::Crf(23),
                container: "mp4",
                fragmented: true,
                audio_sources: MuxAudioSources::default(),
                pcm_audio_input: None,
            },
        );
        assert!(!no_audio.contains(&"pulse".to_string()));
        assert!(!no_audio.contains(&"-map".to_string()));
        assert!(!no_audio.contains(&"-filter_complex".to_string()));
        assert!(!no_audio.contains(&"-c:a".to_string()));
        assert!(!no_audio.contains(&"-shortest".to_string()));
        assert_eq!(no_audio.last().map(String::as_str), Some("-y"));

        let system_only_mp4 = build_recording_ffmpeg_args(
            &hevc_vaapi,
            &FfmpegRecordingConfig {
                src_width: 2560,
                src_height: 1440,
                out_width: 1920,
                out_height: 1080,
                frame_rate: 60,
                rate: ffmpeg::VideoRate::Bitrate(12_000_000),
                container: "mp4",
                fragmented: true,
                audio_sources: MuxAudioSources {
                    system: Some("alsa_output.pci.monitor".into()),
                    microphone: None,
                },
                pcm_audio_input: None,
            },
        );
        let pipe_idx = system_only_mp4
            .iter()
            .position(|arg| arg == "pipe:0")
            .expect("pipe:0");
        let pulse_idx = system_only_mp4
            .iter()
            .position(|arg| arg == "pulse")
            .expect("pulse input");
        let cv_idx = system_only_mp4
            .iter()
            .position(|arg| arg == "-c:v")
            .expect("-c:v");
        assert!(pipe_idx < pulse_idx && pulse_idx < cv_idx);
        assert!(
            system_only_mp4
                .windows(4)
                .any(|w| w == ["-f", "pulse", "-i", "alsa_output.pci.monitor"])
        );
        assert!(system_only_mp4.windows(2).any(|w| w == ["-map", "0:v"]));
        assert!(system_only_mp4.windows(2).any(|w| w == ["-map", "1:a"]));
        assert!(!system_only_mp4.contains(&"-filter_complex".to_string()));
        assert!(system_only_mp4.windows(2).any(|w| w == ["-c:a", "aac"]));
        assert!(system_only_mp4.windows(2).any(|w| w == ["-b:a", "192k"]));
        assert!(
            system_only_mp4
                .windows(2)
                .any(|w| w == ["-vf", "format=nv12,hwupload,scale_vaapi=w=1920:h=1080"])
        );
        assert!(
            system_only_mp4
                .windows(2)
                .any(|w| w == ["-c:v", "hevc_vaapi"])
        );
        assert!(system_only_mp4.windows(2).any(|w| w == ["-tag:v", "hvc1"]));
        assert!(system_only_mp4.contains(&"-shortest".to_string()));
        assert_eq!(system_only_mp4.last().map(String::as_str), Some("-y"));

        let mic_only_mkv = build_recording_ffmpeg_args(
            &av1_nvenc,
            &FfmpegRecordingConfig {
                src_width: 3840,
                src_height: 2160,
                out_width: 1920,
                out_height: 1080,
                frame_rate: 60,
                rate: ffmpeg::VideoRate::Bitrate(10_000_000),
                container: "mkv",
                fragmented: true,
                audio_sources: MuxAudioSources {
                    system: None,
                    microphone: Some("alsa_input.usb-mic".into()),
                },
                pcm_audio_input: None,
            },
        );
        assert!(
            mic_only_mkv
                .windows(4)
                .any(|w| w == ["-f", "pulse", "-i", "alsa_input.usb-mic"])
        );
        assert!(mic_only_mkv.windows(2).any(|w| w == ["-map", "0:v"]));
        assert!(mic_only_mkv.windows(2).any(|w| w == ["-map", "1:a"]));
        assert!(!mic_only_mkv.contains(&"-filter_complex".to_string()));
        assert!(mic_only_mkv.windows(2).any(|w| w == ["-c:a", "libopus"]));
        assert!(mic_only_mkv.windows(2).any(|w| w == ["-b:a", "128k"]));
        assert!(
            mic_only_mkv
                .windows(2)
                .any(|w| w == ["-vf", "scale=1920:1080"])
        );
        assert!(mic_only_mkv.windows(2).any(|w| w == ["-c:v", "av1_nvenc"]));
        assert!(mic_only_mkv.windows(2).any(|w| w == ["-f", "matroska"]));
        assert!(!mic_only_mkv.contains(&"-movflags".to_string()));
        assert!(mic_only_mkv.contains(&"-shortest".to_string()));

        let both_audio_mp4 = build_recording_ffmpeg_args(
            &h264_x264,
            &FfmpegRecordingConfig {
                src_width: 2560,
                src_height: 1440,
                out_width: 1280,
                out_height: 720,
                frame_rate: 30,
                rate: ffmpeg::VideoRate::Crf(22),
                container: "mp4",
                fragmented: false,
                audio_sources: MuxAudioSources {
                    system: Some("sink.monitor".into()),
                    microphone: Some("default".into()),
                },
                pcm_audio_input: None,
            },
        );
        assert!(
            both_audio_mp4
                .windows(4)
                .any(|w| w == ["-f", "pulse", "-i", "sink.monitor"])
        );
        assert!(
            both_audio_mp4
                .windows(4)
                .any(|w| w == ["-f", "pulse", "-i", "default"])
        );
        assert!(both_audio_mp4.windows(2).any(|w| {
            w == [
                "-filter_complex",
                "[1:a][2:a]amix=inputs=2:duration=longest:normalize=0[aout]",
            ]
        }));
        assert!(both_audio_mp4.windows(2).any(|w| w == ["-map", "0:v"]));
        assert!(both_audio_mp4.windows(2).any(|w| w == ["-map", "[aout]"]));
        assert!(both_audio_mp4.windows(2).any(|w| w == ["-c:a", "aac"]));
        assert!(both_audio_mp4.windows(2).any(|w| w == ["-b:a", "192k"]));
        assert!(
            both_audio_mp4
                .windows(2)
                .any(|w| w == ["-vf", "scale=1280:720"])
        );
        assert!(
            both_audio_mp4
                .windows(2)
                .any(|w| w == ["-movflags", "+faststart"])
        );
        assert!(both_audio_mp4.contains(&"-shortest".to_string()));
    }

    #[test]
    fn build_recording_ffmpeg_args_supports_pipewire_pcm_fifo_muxed_input() {
        let h264_x264 = x264_encoder();
        let mp4_args = build_recording_ffmpeg_args(
            &h264_x264,
            &FfmpegRecordingConfig {
                src_width: 1920,
                src_height: 1080,
                out_width: 1920,
                out_height: 1080,
                frame_rate: 60,
                rate: ffmpeg::VideoRate::Crf(23),
                container: "mp4",
                fragmented: true,
                audio_sources: MuxAudioSources::default(),
                pcm_audio_input: Some(std::path::PathBuf::from("/tmp/poratake-direct.pcm")),
            },
        );
        assert!(!mp4_args.contains(&"pulse".to_string()));
        assert!(!mp4_args.contains(&"-filter_complex".to_string()));
        assert!(mp4_args.windows(8).any(|w| {
            w == [
                "-f",
                "s16le",
                "-ar",
                "48000",
                "-ac",
                "2",
                "-i",
                "/tmp/poratake-direct.pcm",
            ]
        }));
        assert!(mp4_args.windows(2).any(|w| w == ["-map", "0:v"]));
        assert!(mp4_args.windows(2).any(|w| w == ["-map", "1:a"]));
        assert!(mp4_args.windows(2).any(|w| w == ["-c:a", "aac"]));
        assert!(mp4_args.windows(2).any(|w| w == ["-b:a", "192k"]));
        assert!(mp4_args.contains(&"-shortest".to_string()));

        let mkv_args = build_recording_ffmpeg_args(
            &h264_x264,
            &FfmpegRecordingConfig {
                src_width: 1920,
                src_height: 1080,
                out_width: 1920,
                out_height: 1080,
                frame_rate: 60,
                rate: ffmpeg::VideoRate::Crf(23),
                container: "mkv",
                fragmented: true,
                audio_sources: MuxAudioSources::default(),
                pcm_audio_input: Some(std::path::PathBuf::from("/tmp/poratake-direct.pcm")),
            },
        );
        assert!(mkv_args.windows(2).any(|w| w == ["-c:a", "libopus"]));
        assert!(mkv_args.windows(2).any(|w| w == ["-b:a", "128k"]));
    }

    #[test]
    fn stop_payloads_include_codec_container_and_file_size() {
        let summary = StopSummary {
            output_path: "/tmp/Recording.mp4".into(),
            cursor_path: None,
            camera_path: None,
            keys_path: None,
            system_audio_path: None,
            mic_audio_path: None,
            duration: 12.5,
            codec: "hevc",
            container: "mp4",
            file_size_bytes: 4_194_304,
        };
        let reply = stop_reply_payload(&summary);
        assert_eq!(reply["success"], true);
        assert_eq!(reply["state"], "idle");
        assert_eq!(reply["outputPath"], "/tmp/Recording.mp4");
        assert_eq!(reply["duration"], 12.5);
        assert_eq!(reply["codec"], "hevc");
        assert_eq!(reply["container"], "mp4");
        assert_eq!(reply["fileSizeBytes"], 4_194_304);

        let event = stop_event_payload(&summary);
        assert_eq!(event["outputPath"], "/tmp/Recording.mp4");
        assert_eq!(event["codec"], "hevc");
        assert_eq!(event["container"], "mp4");
        assert_eq!(event["fileSizeBytes"], 4_194_304);
    }

    #[test]
    fn input_recorder_skips_startup_when_cursor_and_keyboard_are_disabled() {
        let rect = CaptureRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        assert!(InputRecorder::start(rect, rect, false, false, None).is_none());
    }

    fn json_params(
        value: serde_json::Value,
    ) -> Option<std::collections::HashMap<String, serde_json::Value>> {
        serde_json::from_value(value).ok()
    }

    #[test]
    fn wayland_start_accepts_window_id_validation() {
        let wire = ScreenRecorderStartRequest {
            window_id: Some(42),
            output_path: std::path::PathBuf::from("/tmp/wayland-window.mov"),
            ..ScreenRecorderStartRequest::default()
        };
        assert_eq!(validate_start_request(Backend::Wayland, &wire), Ok(()));
        assert_eq!(validate_start_request(Backend::X11, &wire), Ok(()));
        assert!(matches!(
            validate_start_request(Backend::Headless, &wire),
            Err(("CONFIGURATION_ERROR", _))
        ));

        let mut module = ScreenRecorderModule::new(Backend::Wayland, Arc::new(CameraHub::new()));
        *module.setup_pending.lock().unwrap() = Some(1);
        let request = Request {
            id: "wayland-window-1".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::Start.id().into(),
            params: json_params(serde_json::to_value(&wire).unwrap()),
        };
        let reply = module.handle(&request);
        match reply {
            Reply::Now(Err((_, message))) => {
                assert_ne!(
                    message,
                    "window recording is only available in X11 sessions"
                );
            }
            _ => panic!("expected synchronous error while setup_pending is reserved"),
        }
    }

    fn stop_code(module: &mut ScreenRecorderModule) -> String {
        let request = Request {
            id: "stop-1".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::Stop.id().into(),
            params: None,
        };
        match module.handle(&request) {
            Reply::Now(Err((code, _))) => code,
            _ => panic!("expected a synchronous stop error"),
        }
    }

    #[test]
    fn stopping_during_setup_cancels_that_start_once() {
        let mut module = ScreenRecorderModule::new(Backend::X11, Arc::new(CameraHub::new()));
        *module.setup_pending.lock().unwrap() = Some(3);
        *module.cancellable_setup.lock().unwrap() = Some(3);

        assert_eq!(stop_code(&mut module), RECORDING_START_CANCELLED);
        assert!(!claim_setup(&module.cancellable_setup, 3));
        assert_eq!(*module.setup_pending.lock().unwrap(), Some(3));
        assert_eq!(stop_code(&mut module), "INVALID_STATE");
    }

    #[test]
    fn stopping_after_setup_ended_does_not_report_a_cancelled_start() {
        let mut module = ScreenRecorderModule::new(Backend::X11, Arc::new(CameraHub::new()));
        *module.cancellable_setup.lock().unwrap() = Some(3);
        assert_eq!(stop_code(&mut module), "INVALID_STATE");

        *module.setup_pending.lock().unwrap() = Some(4);
        assert_eq!(stop_code(&mut module), "INVALID_STATE");
        assert!(claim_setup(&module.cancellable_setup, 3));
    }

    fn make_test_control() -> Arc<PumpControl> {
        Arc::new(PumpControl {
            state: AtomicU8::new(STATE_RECORDING),
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(30),
            failures: AtomicU32::new(0),
            first_frame: Mutex::new(None),
            done: Mutex::new(None),
            pace: Mutex::new(Instant::now()),
            pace_changed: Condvar::new(),
        })
    }

    fn spawn_fake_side_track_ffmpeg(dir: &std::path::Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let fake = dir.join("ffmpeg");
        std::fs::write(
            &fake,
            "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"-encoders\" ]; then\n    echo \" V..... libx264 x264\"\n    exit 0\n  fi\ndone\ncase \"$*\" in\n  *\"-f v4l2\"*|*\"-f pulse\"*) exec sleep 30 ;;\n  *) exec cat >/dev/null ;;\nesac\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        fake
    }

    #[test]
    fn live_mid_recording_toggles_update_studio_audio_and_camera_tracks_immediately() {
        use crate::pipewire_audio::{AudioCaptureTarget, PipeWireAudioTrack};

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "poratake-live-studio-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fake_ffmpeg = spawn_fake_side_track_ffmpeg(&dir);
        let camera_hub = Arc::new(CameraHub::new());
        let mut module = ScreenRecorderModule::new(Backend::Wayland, camera_hub.clone());

        let sys_child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn system cat");
        let (sys_pw, _) = PipeWireAudioTrack::for_test_writer(
            AudioCaptureTarget::SystemLoopback,
            sys_child,
            false,
            false,
            0,
        );
        let mic_child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn mic cat");
        let (mic_pw, _) = PipeWireAudioTrack::for_test_writer(
            AudioCaptureTarget::Microphone {
                device: Some("usb-mic".into()),
            },
            mic_child,
            false,
            false,
            0,
        );
        let cam_track = spawn_track(
            &fake_ffmpeg,
            &camera_hub,
            TrackKind::Camera,
            None,
            Some("/dev/null"),
            30,
            &dir,
            false,
            0,
        )
        .expect("attach test camera track");

        *module.recording.lock().unwrap() = Some(ActiveRecording {
            control: make_test_control(),
            child: Arc::new(Mutex::new(ffmpeg_placeholder_child())),
            stdin: Arc::new(Mutex::new(None)),
            output_path: dir.join("recording.mov"),
            ffmpeg_binary: fake_ffmpeg.clone(),
            frame_rate: 30,
            generation: 1,
            pump_done: Some(std::sync::mpsc::channel().1),
            tracks: vec![
                Track::for_test_pipewire(TrackKind::System, dir.join("system.m4a"), sys_pw, None),
                Track::for_test_pipewire(
                    TrackKind::Microphone,
                    dir.join("mic.m4a"),
                    mic_pw,
                    Some("usb-mic".into()),
                ),
                cam_track,
            ],
            input: None,
            codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
            container: "mov",
            is_direct: false,
            mux_audio: false,
            camera_device: Some("/dev/null".into()),
            direct_audio: None,
            has_pulse_muxed_audio: false,
        });

        let toggle_system = |enabled: bool| Request {
            id: "sys".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::SetSystemAudio.id().into(),
            params: json_params(json!({ "enabled": enabled })),
        };
        let toggle_mic = |enabled: bool, device_id: Option<&str>| Request {
            id: "mic".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::SetMicrophone.id().into(),
            params: json_params(json!({ "enabled": enabled, "deviceId": device_id })),
        };
        let toggle_cam = |enabled: bool| Request {
            id: "cam".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::SetCamera.id().into(),
            params: json_params(json!({ "enabled": enabled })),
        };

        let _ = module.handle(&toggle_system(false));
        assert!(!module.track_prefs.system_enabled(true));
        assert!(
            module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::System)
                .unwrap()
                .is_muted()
        );
        let _ = module.handle(&toggle_system(true));
        assert!(
            !module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::System)
                .unwrap()
                .is_muted()
        );

        let _ = module.handle(&toggle_mic(false, None));
        assert!(!module.track_prefs.microphone_enabled(true));
        assert!(
            module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Microphone)
                .unwrap()
                .is_muted()
        );
        let _ = module.handle(&toggle_mic(true, Some("usb-mic")));
        assert!(
            !module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Microphone)
                .unwrap()
                .is_muted()
        );

        let _ = module.handle(&toggle_cam(false));
        assert!(!module.track_prefs.camera_enabled(true));
        assert!(
            module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Camera)
                .unwrap()
                .is_muted()
        );
        let _ = module.handle(&toggle_cam(true));
        assert!(
            !module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Camera)
                .unwrap()
                .is_muted()
        );

        module.recording.lock().unwrap().take();

        *module.recording.lock().unwrap() = Some(ActiveRecording {
            control: make_test_control(),
            child: Arc::new(Mutex::new(ffmpeg_placeholder_child())),
            stdin: Arc::new(Mutex::new(None)),
            output_path: dir.join("lazy.mov"),
            ffmpeg_binary: fake_ffmpeg,
            frame_rate: 30,
            generation: 2,
            pump_done: Some(std::sync::mpsc::channel().1),
            tracks: Vec::new(),
            input: None,
            codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
            container: "mov",
            is_direct: false,
            mux_audio: false,
            camera_device: Some("/dev/null".into()),
            direct_audio: None,
            has_pulse_muxed_audio: false,
        });

        let _ = module.handle(&toggle_cam(true));
        assert!(
            module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .tracks
                .iter()
                .any(|t| t.kind == TrackKind::Camera && !t.is_muted())
        );
        let _ = module.handle(&toggle_cam(false));
        assert!(
            module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .tracks
                .iter()
                .any(|t| t.kind == TrackKind::Camera && t.is_muted())
        );

        let _ = module.handle(&toggle_mic(true, Some("default")));
        assert!(
            module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .tracks
                .iter()
                .any(|t| t.kind == TrackKind::Microphone && !t.is_muted())
        );
        let _ = module.handle(&toggle_mic(false, None));
        assert!(
            module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .tracks
                .iter()
                .any(|t| t.kind == TrackKind::Microphone && t.is_muted())
        );

        drop(module);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_mid_recording_toggles_update_direct_mode_audio_mixer_immediately() {
        use crate::pipewire_audio::PcmStreamMixer;

        let fifo_path = direct_audio_fifo_path(99);
        let mixer = Arc::new(PcmStreamMixer::new());
        let direct =
            DirectAudioPipeline::for_test_fifo(fifo_path.clone(), mixer).expect("test fifo");
        let mut module = ScreenRecorderModule::new(Backend::Wayland, Arc::new(CameraHub::new()));
        *module.recording.lock().unwrap() = Some(ActiveRecording {
            control: make_test_control(),
            child: Arc::new(Mutex::new(ffmpeg_placeholder_child())),
            stdin: Arc::new(Mutex::new(None)),
            output_path: std::path::PathBuf::from("/tmp/direct-live.mp4"),
            ffmpeg_binary: std::path::PathBuf::from("ffmpeg"),
            frame_rate: 60,
            generation: 99,
            pump_done: Some(std::sync::mpsc::channel().1),
            tracks: Vec::new(),
            input: None,
            codec: Arc::new(Mutex::new(ffmpeg::LinuxVideoCodec::H264)),
            container: "mp4",
            is_direct: true,
            mux_audio: true,
            camera_device: Some("/dev/null".into()),
            direct_audio: Some(direct),
            has_pulse_muxed_audio: false,
        });

        let _ = module.handle(&Request {
            id: "sys-off".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::SetSystemAudio.id().into(),
            params: json_params(json!({ "enabled": false })),
        });
        assert!(
            module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .direct_audio
                .as_ref()
                .unwrap()
                .is_system_muted()
        );

        let _ = module.handle(&Request {
            id: "sys-on".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::SetSystemAudio.id().into(),
            params: json_params(json!({ "enabled": true })),
        });
        assert!(
            !module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .direct_audio
                .as_ref()
                .unwrap()
                .is_system_muted()
        );

        let _ = module.handle(&Request {
            id: "mic-off".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::SetMicrophone.id().into(),
            params: json_params(json!({ "enabled": false })),
        });
        assert!(
            module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .direct_audio
                .as_ref()
                .unwrap()
                .is_microphone_muted()
        );

        let _ = module.handle(&Request {
            id: "mic-on".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::SetMicrophone.id().into(),
            params: json_params(json!({ "enabled": true, "deviceId": "alsa_input.usb-mic" })),
        });
        {
            let guard = module.recording.lock().unwrap();
            let direct = guard.as_ref().unwrap().direct_audio.as_ref().unwrap();
            assert!(!direct.is_microphone_muted());
            assert_eq!(direct.microphone_device(), Some("alsa_input.usb-mic"));
        }

        let _ = module.handle(&Request {
            id: "pause".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::Pause.id().into(),
            params: None,
        });
        assert!(
            module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .direct_audio
                .as_ref()
                .unwrap()
                .is_paused()
        );

        let _ = module.handle(&Request {
            id: "resume".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::Resume.id().into(),
            params: None,
        });
        assert!(
            !module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .direct_audio
                .as_ref()
                .unwrap()
                .is_paused()
        );

        let _ = module.handle(&Request {
            id: "cam-on-direct".into(),
            module: SCREEN_RECORDER_MODULE.into(),
            method: ScreenRecorderMethod::SetCamera.id().into(),
            params: json_params(json!({ "enabled": true })),
        });
        assert!(
            module
                .recording
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .tracks
                .is_empty()
        );

        drop(module);
        assert!(!fifo_path.exists());
    }
}
