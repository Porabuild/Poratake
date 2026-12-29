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

mod ffmpeg;
mod pump;
mod session;

#[cfg(test)]
mod tests;

use image::RgbaImage;
use poratake_daemon_common::contract::{
    RECORDING_START_CANCELLED, SCREEN_RECORDER_MODULE, ScreenRecorderMethod,
    ScreenRecorderMicrophoneRequest, ScreenRecorderStartRequest, ScreenRecorderToggleRequest,
    effective_video_bitrate_kbps, resolve_scaled_dimensions,
};
use poratake_daemon_common::ffmpeg as daemon_ffmpeg;
use poratake_daemon_common::geometry::CaptureRect;
use poratake_daemon_common::protocol::{
    Request, params, respond_error, respond_success, send_event,
};
use poratake_daemon_common::router::{Module, Reply, method_not_found};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::Backend;
use crate::camera_source::CameraHub;
use crate::capture::{
    X11WindowSource, capture_x11_drawable, even_video_dimensions, pad_video_frame,
    x11_region_source,
};
use crate::pipewire_audio::DirectAudioPipeline;
#[cfg(not(feature = "wayland"))]
use crate::recording_input::CursorTimeline;
use crate::recording_input::InputRecorder;
use crate::recording_tracks::{
    MuxAudioSources, TrackKind, TrackPrefs, resolve_mux_audio_sources, signal_child, spawn_tracks,
};
use crate::video_pipeline::{
    reply_error, resolve_recording_encoder, should_fallback_video_to_software, x264_encoder,
};

use self::ffmpeg::{
    FfmpegRecordingConfig, ResolvedStartOptions, capabilities_for_binary, spawn_ffmpeg_with_encoder,
};
use self::pump::{PumpControl, RecorderInput, SoftwareFallback, run_pump};
use self::session::{
    ActiveRecording, cleanup_failed_start, finalize_stop, spawn_failed_start_cleanup,
};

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
        let Some(ffmpeg_binary) = daemon_ffmpeg::resolve_h264().or_else(daemon_ffmpeg::resolve)
        else {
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
        let microphone_device = self
            .track_prefs
            .microphone_device(wire.mic_device_id.as_deref());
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
            let x264_available = daemon_ffmpeg::probe_linux_video_capabilities(&ffmpeg_binary)
                .iter()
                .any(|cap| cap.backend == "libx264");
            let (direct_audio, audio_sources, pcm_audio_input, has_pulse_muxed_audio) = if options
                .mux_audio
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
                    daemon_ffmpeg::VideoRate::Bitrate(bps) => Some(bps / 1000),
                    daemon_ffmpeg::VideoRate::Crf(_) => None,
                };
                if explicit_kbps.is_none() && options.quality_preset.is_none() {
                    return options.rate;
                }
                daemon_ffmpeg::VideoRate::Bitrate(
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
        let binary = daemon_ffmpeg::resolve_h264().or_else(daemon_ffmpeg::resolve);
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
        let mut slot = self.recording.lock().unwrap();
        if let Some(active) = slot.as_mut()
            && let Err((code, message)) =
                active.apply_microphone(params.enabled, device_id.as_deref())
        {
            return reply_error(code, &message);
        }
        self.track_prefs
            .set_microphone(params.enabled, params.device_id);
        toggle_reply(params.enabled)
    }

    fn set_system_audio(&self, request: &Request) -> Reply {
        self.reap_if_dead();
        let Ok(params) = params::<ScreenRecorderToggleRequest>(request) else {
            return reply_error("INVALID_PARAMS", "invalid toggle params");
        };
        let mut slot = self.recording.lock().unwrap();
        if let Some(active) = slot.as_mut()
            && let Err((code, message)) = active.apply_system_audio(params.enabled)
        {
            return reply_error(code, &message);
        }
        self.track_prefs.set_system(params.enabled);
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
