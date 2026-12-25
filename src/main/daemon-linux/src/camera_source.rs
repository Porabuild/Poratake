use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use poratake_daemon_common::contract::MediaDevice;
use poratake_daemon_common::ffmpeg;
use serde::Serialize;

const DEFAULT_CAMERA_DEVICE: &str = "/dev/video0";
const CAMERA_METADATA_NAME: &str = "camera.json";
const MAX_CAMERA_FRAME_RATE: u32 = 30;
const RECORDER_QUEUE_CAPACITY: usize = 8;

pub struct CameraFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraStreamSpec {
    pub device: String,
    pub width: u32,
    pub height: u32,
    pub frame_rate: u32,
}

pub type PreviewSink = Arc<dyn Fn(Arc<CameraFrame>) + Send + Sync>;

pub fn clamp_camera_frame_rate(frame_rate: u32) -> u32 {
    frame_rate.clamp(1, MAX_CAMERA_FRAME_RATE)
}

pub fn parse_resolution(resolution: Option<&str>) -> (u32, u32) {
    match resolution.map(|value| value.trim().to_ascii_lowercase()) {
        Some(ref value) if value == "1080p" => (1920, 1080),
        Some(ref value) if value == "480p" => (640, 480),
        _ => (1280, 720),
    }
}

pub fn match_camera_device(
    devices: &[MediaDevice],
    device_id: Option<&str>,
    device_name: Option<&str>,
) -> Option<String> {
    if let Some(id) = device_id.map(str::trim).filter(|value| !value.is_empty())
        && let Some(found) = devices.iter().find(|device| device.id == id)
    {
        return Some(found.id.clone());
    }
    if let Some(name) = device_name.map(str::trim).filter(|value| !value.is_empty())
        && let Some(found) = devices
            .iter()
            .find(|device| device.label.eq_ignore_ascii_case(name))
    {
        return Some(found.id.clone());
    }
    devices
        .iter()
        .find(|device| device.id.starts_with("/dev/"))
        .map(|device| device.id.clone())
}

pub fn match_camera_name(devices: &[MediaDevice], device_id: &str) -> String {
    devices
        .iter()
        .find(|device| device.id == device_id && !device.label.trim().is_empty())
        .map(|device| device.label.clone())
        .unwrap_or_else(|| device_id.to_string())
}

pub fn resolve_camera_device(device_id: Option<&str>, device_name: Option<&str>) -> Option<String> {
    if let Some(id) = device_id.map(str::trim).filter(|value| !value.is_empty())
        && id.starts_with("/dev/")
        && Path::new(id).exists()
    {
        return Some(id.to_string());
    }
    let devices = crate::media_devices::available_cameras();
    if let Some(matched) = match_camera_device(&devices, device_id, device_name)
        && matched.starts_with("/dev/")
        && Path::new(&matched).exists()
    {
        return Some(matched);
    }
    Path::new(DEFAULT_CAMERA_DEVICE)
        .exists()
        .then(|| DEFAULT_CAMERA_DEVICE.to_string())
}

fn resolve_camera_name(device_id: &str) -> String {
    let devices = crate::media_devices::available_cameras();
    match_camera_name(&devices, device_id)
}

struct RecorderSink {
    sender: SyncSender<Arc<CameraFrame>>,
    paused: Arc<AtomicBool>,
}

#[derive(Default)]
struct Sinks {
    preview: Option<PreviewSink>,
    recorder: Option<RecorderSink>,
}

struct ReaderState {
    spec: CameraStreamSpec,
    stop: Arc<AtomicBool>,
    child_pid: Arc<Mutex<Option<u32>>>,
    join: JoinHandle<()>,
}

#[derive(Default)]
struct HubInner {
    sinks: Arc<Mutex<Sinks>>,
    reader: Option<ReaderState>,
}

#[derive(Clone, Default)]
pub struct CameraHub {
    inner: Arc<Mutex<HubInner>>,
}

impl CameraHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn attach_preview(
        &self,
        mut spec: CameraStreamSpec,
        on_frame: PreviewSink,
    ) -> Result<(), String> {
        let ffmpeg_binary =
            ffmpeg::resolve().ok_or_else(|| "FFmpeg is required for camera preview".to_string())?;
        if !Path::new(&spec.device).exists() {
            return Err(format!("camera device {} was not found", spec.device));
        }
        spec.frame_rate = clamp_camera_frame_rate(spec.frame_rate);

        let mut inner = self.inner.lock().unwrap();
        inner.sinks.lock().unwrap().preview = Some(on_frame);

        let needs_restart = match inner.reader.as_ref() {
            None => true,
            Some(reader) => reader.spec != spec && inner.sinks.lock().unwrap().recorder.is_none(),
        };
        if !needs_restart {
            return Ok(());
        }
        if let Some(previous) = inner.reader.take() {
            stop_reader(previous);
        }
        match spawn_reader(ffmpeg_binary, spec, inner.sinks.clone()) {
            Ok(reader) => {
                inner.reader = Some(reader);
                Ok(())
            }
            Err(error) => {
                inner.sinks.lock().unwrap().preview = None;
                Err(error)
            }
        }
    }

    pub fn detach_preview(&self) {
        let previous = {
            let mut inner = self.inner.lock().unwrap();
            let mut sinks = inner.sinks.lock().unwrap();
            sinks.preview = None;
            let should_stop = sinks.recorder.is_none();
            drop(sinks);
            if should_stop {
                inner.reader.take()
            } else {
                None
            }
        };
        if let Some(reader) = previous {
            stop_reader(reader);
        }
    }

    pub fn attach_recorder(
        &self,
        ffmpeg_binary: &Path,
        device: Option<&str>,
        frame_rate: u32,
        output_path: PathBuf,
    ) -> Option<CameraTrackHandle> {
        let mut inner = self.inner.lock().unwrap();
        let spec = if let Some(reader) = inner.reader.as_ref() {
            reader.spec.clone()
        } else {
            let resolved = resolve_camera_device(device, None)?;
            let (width, height) = parse_resolution(None);
            let spec = CameraStreamSpec {
                device: resolved,
                width,
                height,
                frame_rate: clamp_camera_frame_rate(frame_rate),
            };
            let reader = spawn_reader(
                ffmpeg_binary.to_path_buf(),
                spec.clone(),
                inner.sinks.clone(),
            )
            .map_err(|error| eprintln!("[recorder] {error}"))
            .ok()?;
            inner.reader = Some(reader);
            spec
        };

        let (frame_tx, frame_rx) = mpsc::sync_channel(RECORDER_QUEUE_CAPACITY);
        let paused = Arc::new(AtomicBool::new(false));
        let kill_flag = Arc::new(AtomicBool::new(false));
        let available = ffmpeg::query_linux_h264_encoders(ffmpeg_binary);
        let selected_kind = ffmpeg::resolve_linux_h264_encoder(ffmpeg_binary, available)
            .unwrap_or(ffmpeg::LinuxH264Encoder::X264);
        let (child, active_kind) =
            match spawn_encoder_child(ffmpeg_binary, &selected_kind, &spec, &output_path) {
                Some(child) => (child, selected_kind),
                None if ffmpeg::should_fallback_to_software(&selected_kind, 0, available.x264) => {
                    eprintln!(
                        "[recorder] camera encoder {} failed to spawn; falling back to libx264",
                        selected_kind.label()
                    );
                    let fallback_kind = ffmpeg::LinuxH264Encoder::X264;
                    (
                        spawn_encoder_child(ffmpeg_binary, &fallback_kind, &spec, &output_path)?,
                        fallback_kind,
                    )
                }
                None => return None,
            };
        let fallback =
            ffmpeg::should_fallback_to_software(&active_kind, 0, available.x264).then(|| {
                CameraEncoderFallback {
                    ffmpeg_binary: ffmpeg_binary.to_path_buf(),
                    spec: spec.clone(),
                    output_path: output_path.clone(),
                    failed_label: active_kind.label(),
                }
            });
        let metadata = CameraMetadataContext {
            output_path,
            device_id: spec.device.clone(),
            device_name: resolve_camera_name(&spec.device),
            width: spec.width,
            height: spec.height,
            frame_rate: clamp_camera_frame_rate(spec.frame_rate),
            started_at: SystemTime::now(),
        };

        inner.sinks.lock().unwrap().recorder = Some(RecorderSink {
            sender: frame_tx.clone(),
            paused: paused.clone(),
        });

        let encoder_kill = kill_flag.clone();
        let join = std::thread::Builder::new()
            .name("linux-camera-encoder".into())
            .spawn(move || run_encoder_loop(child, frame_rx, encoder_kill, fallback, metadata))
            .ok()?;

        Some(CameraTrackHandle {
            hub: self.clone(),
            frame_tx: Some(frame_tx),
            paused,
            kill_flag,
            join: Some(join),
            detached: false,
        })
    }

    fn detach_recorder(&self) {
        let previous = {
            let mut inner = self.inner.lock().unwrap();
            let mut sinks = inner.sinks.lock().unwrap();
            sinks.recorder = None;
            let should_stop = sinks.preview.is_none();
            drop(sinks);
            if should_stop {
                inner.reader.take()
            } else {
                None
            }
        };
        if let Some(reader) = previous {
            stop_reader(reader);
        }
    }
}

pub struct CameraTrackHandle {
    hub: CameraHub,
    frame_tx: Option<SyncSender<Arc<CameraFrame>>>,
    paused: Arc<AtomicBool>,
    kill_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    detached: bool,
}

impl CameraTrackHandle {
    pub fn pause(&mut self) {
        self.paused.store(true, Ordering::Release);
    }

    pub fn resume(&mut self) {
        self.paused.store(false, Ordering::Release);
    }

    pub fn request_finalize(&mut self) {
        if !self.detached {
            self.detached = true;
            self.hub.detach_recorder();
        }
        self.frame_tx = None;
    }

    pub fn wait_finalized(&mut self) {
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    pub fn kill(&mut self) {
        self.kill_flag.store(true, Ordering::Release);
        self.request_finalize();
        self.wait_finalized();
    }
}

impl Drop for CameraTrackHandle {
    fn drop(&mut self) {
        self.kill();
    }
}

fn stop_reader(reader: ReaderState) {
    reader.stop.store(true, Ordering::Release);
    if let Some(pid) = reader.child_pid.lock().unwrap().take() {
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
    }
    let _ = reader.join.join();
}

fn reader_args(spec: &CameraStreamSpec) -> Vec<String> {
    let fps = clamp_camera_frame_rate(spec.frame_rate);
    let scale_filter = format!(
        "scale={}:{}:force_original_aspect_ratio=decrease,pad={}:{}:(ow-iw)/2:(oh-ih)/2",
        spec.width, spec.height, spec.width, spec.height
    );
    let mut args = ffmpeg::quiet_args();
    args.extend([
        "-f".into(),
        "v4l2".into(),
        "-framerate".into(),
        fps.to_string(),
        "-video_size".into(),
        format!("{}x{}", spec.width, spec.height),
        "-i".into(),
        spec.device.clone(),
        "-vf".into(),
        scale_filter,
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "bgra".into(),
        "pipe:1".into(),
    ]);
    args
}

fn spawn_reader(
    ffmpeg_binary: PathBuf,
    spec: CameraStreamSpec,
    sinks: Arc<Mutex<Sinks>>,
) -> Result<ReaderState, String> {
    let fps = clamp_camera_frame_rate(spec.frame_rate);
    let mut command = Command::new(&ffmpeg_binary);
    command
        .args(reader_args(&spec))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = crate::child_lifetime::spawn_with_daemon_lifetime(command)
        .map_err(|error| format!("could not start camera reader: {error}"))?;

    let child_pid = Arc::new(Mutex::new(Some(child.id())));
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let thread_pid = child_pid.clone();

    let join = std::thread::Builder::new()
        .name("linux-camera-reader".into())
        .spawn(move || {
            let Some(mut stdout) = child.stdout.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return;
            };
            let frame_len = (spec.width as usize)
                .saturating_mul(spec.height as usize)
                .saturating_mul(4);
            while !thread_stop.load(Ordering::Acquire) {
                let mut buffer = vec![0u8; frame_len];
                if stdout.read_exact(&mut buffer).is_err() {
                    break;
                }
                let frame = Arc::new(CameraFrame {
                    width: spec.width,
                    height: spec.height,
                    bgra: buffer,
                });
                let (preview, recorder) = {
                    let guard = sinks.lock().unwrap();
                    (
                        guard.preview.clone(),
                        guard
                            .recorder
                            .as_ref()
                            .map(|sink| (sink.sender.clone(), sink.paused.load(Ordering::Acquire))),
                    )
                };
                if let Some(callback) = preview {
                    callback(frame.clone());
                }
                if let Some((sender, false)) = recorder
                    && matches!(sender.try_send(frame), Err(TrySendError::Disconnected(_)))
                {
                    sinks.lock().unwrap().recorder = None;
                }
            }
            thread_pid.lock().unwrap().take();
            let _ = child.kill();
            let _ = child.wait();
        })
        .map_err(|error| format!("could not spawn camera reader thread: {error}"))?;

    Ok(ReaderState {
        spec: CameraStreamSpec {
            frame_rate: fps,
            ..spec
        },
        stop,
        child_pid,
        join,
    })
}

struct CameraEncoderFallback {
    ffmpeg_binary: PathBuf,
    spec: CameraStreamSpec,
    output_path: PathBuf,
    failed_label: &'static str,
}

struct CameraMetadataContext {
    output_path: PathBuf,
    device_id: String,
    device_name: String,
    width: u32,
    height: u32,
    frame_rate: u32,
    started_at: SystemTime,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CameraDataFile<'a> {
    video_file: &'a str,
    meta: CameraMetadata<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CameraMetadata<'a> {
    device_id: &'a str,
    device_name: &'a str,
    width: u32,
    height: u32,
    duration: f64,
    start_time: String,
    frame_rate: u32,
    sync_offset_ms: f64,
    synced: bool,
}

fn camera_metadata_path(output_path: &Path) -> PathBuf {
    output_path.with_file_name(CAMERA_METADATA_NAME)
}

fn round(value: f64, decimals: u32) -> f64 {
    let factor = 10_f64.powi(decimals as i32);
    (value * factor).round() / factor
}

fn write_camera_metadata(
    context: &CameraMetadataContext,
    frames_written: u64,
) -> std::io::Result<()> {
    let fps = clamp_camera_frame_rate(context.frame_rate);
    let duration = round(frames_written as f64 / f64::from(fps), 3);
    let video_file = context
        .output_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("camera.mov");
    let data = CameraDataFile {
        video_file,
        meta: CameraMetadata {
            device_id: &context.device_id,
            device_name: &context.device_name,
            width: context.width,
            height: context.height,
            duration,
            start_time: crate::recording_input::format_system_time(context.started_at),
            frame_rate: fps,
            sync_offset_ms: 0.0,
            synced: true,
        },
    };
    let mut payload = serde_json::to_vec_pretty(&data).map_err(std::io::Error::other)?;
    payload.push(b'\n');
    let target = camera_metadata_path(&context.output_path);
    let staged = target.with_file_name(format!(".{CAMERA_METADATA_NAME}.poratake-staged"));
    std::fs::write(&staged, payload)?;
    std::fs::rename(&staged, &target)
}

fn spawn_encoder_child(
    ffmpeg_binary: &Path,
    kind: &ffmpeg::LinuxH264Encoder,
    spec: &CameraStreamSpec,
    output_path: &Path,
) -> Option<Child> {
    let mut command = Command::new(ffmpeg_binary);
    command
        .args(ffmpeg::linux_h264_recording_args(
            kind,
            "bgra",
            spec.width,
            spec.height,
            clamp_camera_frame_rate(spec.frame_rate),
            ffmpeg::VideoRate::Crf(23),
        ))
        .arg(output_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::child_lifetime::spawn_with_daemon_lifetime(command)
        .map_err(|error| eprintln!("[recorder] could not spawn camera encoder: {error}"))
        .ok()
}

fn fallback_camera_encoder(
    child: &mut Child,
    fallback: &mut Option<CameraEncoderFallback>,
) -> Option<std::process::ChildStdin> {
    let fb = fallback.take()?;
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(&fb.output_path);
    eprintln!(
        "[recorder] camera encoder {} failed on first frame; falling back to libx264",
        fb.failed_label
    );
    let mut next_child = spawn_encoder_child(
        &fb.ffmpeg_binary,
        &ffmpeg::LinuxH264Encoder::X264,
        &fb.spec,
        &fb.output_path,
    )?;
    let Some(stdin) = next_child.stdin.take() else {
        let _ = next_child.kill();
        let _ = next_child.wait();
        return None;
    };
    *child = next_child;
    Some(stdin)
}

fn run_encoder_loop(
    mut child: Child,
    frame_rx: Receiver<Arc<CameraFrame>>,
    kill_flag: Arc<AtomicBool>,
    mut fallback: Option<CameraEncoderFallback>,
    metadata: CameraMetadataContext,
) {
    let mut stdin = match child.stdin.take() {
        Some(stdin) => stdin,
        None => match fallback_camera_encoder(&mut child, &mut fallback) {
            Some(stdin) => stdin,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        },
    };
    let mut frames_written = 0_u64;
    while let Ok(frame) = frame_rx.recv() {
        if kill_flag.load(Ordering::Acquire) {
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(camera_metadata_path(&metadata.output_path));
            return;
        }
        if stdin.write_all(&frame.bgra).is_err() {
            if frames_written != 0 {
                break;
            }
            drop(stdin);
            let Some(next_stdin) = fallback_camera_encoder(&mut child, &mut fallback) else {
                let _ = child.kill();
                let _ = child.wait();
                return;
            };
            stdin = next_stdin;
            if stdin.write_all(&frame.bgra).is_err() {
                break;
            }
        }
        frames_written += 1;
    }
    drop(stdin);
    if kill_flag.load(Ordering::Acquire) {
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(camera_metadata_path(&metadata.output_path));
        return;
    }
    let finalized = ffmpeg::wait_for_exit(&mut child, Duration::from_secs(2));
    if finalized
        && frames_written > 0
        && let Err(error) = write_camera_metadata(&metadata, frames_written)
    {
        eprintln!("[recorder] could not write camera metadata: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    #[test]
    fn clamps_camera_frame_rate_to_v4l2_range() {
        assert_eq!(clamp_camera_frame_rate(0), 1);
        assert_eq!(clamp_camera_frame_rate(15), 15);
        assert_eq!(clamp_camera_frame_rate(30), 30);
        assert_eq!(clamp_camera_frame_rate(60), 30);
        assert_eq!(clamp_camera_frame_rate(120), 30);
        assert_eq!(clamp_camera_frame_rate(240), 30);
    }

    #[test]
    fn reader_args_clamp_high_screen_frame_rates_to_30_fps() {
        let spec = CameraStreamSpec {
            device: "/dev/video0".into(),
            width: 1280,
            height: 720,
            frame_rate: 120,
        };
        let args = reader_args(&spec);
        assert!(args.windows(2).any(|pair| pair == ["-framerate", "30"]));
        assert!(args.windows(2).any(|pair| pair == ["-f", "v4l2"]));
        assert!(args.windows(2).any(|pair| pair == ["-i", "/dev/video0"]));
    }

    #[test]
    fn parses_supported_camera_resolutions_with_720p_default() {
        assert_eq!(parse_resolution(Some("1080p")), (1920, 1080));
        assert_eq!(parse_resolution(Some("480P")), (640, 480));
        assert_eq!(parse_resolution(Some("720p")), (1280, 720));
        assert_eq!(parse_resolution(Some("unknown")), (1280, 720));
        assert_eq!(parse_resolution(None), (1280, 720));
    }

    #[test]
    fn matches_camera_by_id_then_name_then_first_dev_node() {
        let devices = vec![
            MediaDevice {
                id: "pipewire-node-42".into(),
                label: "Virtual Cam".into(),
            },
            MediaDevice {
                id: "/dev/video0".into(),
                label: "Integrated Camera".into(),
            },
            MediaDevice {
                id: "/dev/video2".into(),
                label: "USB Webcam".into(),
            },
        ];
        assert_eq!(
            match_camera_device(&devices, Some("/dev/video2"), Some("Integrated Camera")),
            Some("/dev/video2".into())
        );
        assert_eq!(
            match_camera_device(&devices, Some("missing"), Some("usb webcam")),
            Some("/dev/video2".into())
        );
        assert_eq!(
            match_camera_device(&devices, None, None),
            Some("/dev/video0".into())
        );
        assert_eq!(match_camera_device(&[], None, None), None);
        assert_eq!(
            match_camera_name(&devices, "/dev/video2"),
            "USB Webcam".to_string()
        );
        assert_eq!(
            match_camera_name(&devices, "/dev/video9"),
            "/dev/video9".to_string()
        );
    }

    #[test]
    fn writes_camera_json_matching_cross_platform_schema() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "poratake-camera-meta-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let context = CameraMetadataContext {
            output_path: dir.join("camera.mov"),
            device_id: "/dev/video0".into(),
            device_name: "Integrated Camera".into(),
            width: 1280,
            height: 720,
            frame_rate: 60,
            started_at: UNIX_EPOCH + Duration::from_millis(1_709_209_845_123),
        };
        write_camera_metadata(&context, 90).expect("write camera.json");
        let raw = std::fs::read_to_string(dir.join("camera.json")).expect("read camera.json");
        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("parse camera.json");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(parsed["videoFile"], "camera.mov");
        assert_eq!(parsed["meta"]["deviceId"], "/dev/video0");
        assert_eq!(parsed["meta"]["deviceName"], "Integrated Camera");
        assert_eq!(parsed["meta"]["width"], 1280);
        assert_eq!(parsed["meta"]["height"], 720);
        assert_eq!(parsed["meta"]["duration"], 3.0);
        assert_eq!(parsed["meta"]["startTime"], "2024-02-29T12:30:45.123Z");
        assert_eq!(parsed["meta"]["frameRate"], 30);
        assert_eq!(parsed["meta"]["syncOffsetMs"], 0.0);
        assert_eq!(parsed["meta"]["synced"], true);
        assert!(parsed["meta"].get("visibleRanges").is_none());
    }

    #[test]
    fn detach_preview_and_recorder_pause_resume_safely() {
        let hub = CameraHub::new();
        hub.detach_preview();
        let (frame_tx, frame_rx) = mpsc::sync_channel(2);
        let paused = Arc::new(AtomicBool::new(false));
        let kill_flag = Arc::new(AtomicBool::new(false));
        hub.inner.lock().unwrap().sinks.lock().unwrap().recorder = Some(RecorderSink {
            sender: frame_tx.clone(),
            paused: paused.clone(),
        });
        let mut handle = CameraTrackHandle {
            hub: hub.clone(),
            frame_tx: Some(frame_tx),
            paused: paused.clone(),
            kill_flag,
            join: None,
            detached: false,
        };
        handle.pause();
        assert!(paused.load(Ordering::Acquire));
        handle.resume();
        assert!(!paused.load(Ordering::Acquire));
        handle.request_finalize();
        assert!(
            hub.inner
                .lock()
                .unwrap()
                .sinks
                .lock()
                .unwrap()
                .recorder
                .is_none()
        );
        assert!(frame_rx.try_recv().is_err());
        handle.wait_finalized();
    }

    #[test]
    fn camera_encoder_falls_back_to_libx264_on_first_frame_failure() {
        use std::os::unix::fs::PermissionsExt;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "poratake-camera-fallback-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("ffmpeg");
        std::fs::write(
            &fake,
            "#!/bin/sh\nfor arg in \"$@\"; do out=\"$arg\"; done\ncase \"$*\" in\n  *h264_nvenc*) printf partial > \"$out\"; exit 1 ;;\n  *libx264*) cat > \"$out\"; exit 0 ;;\n  *) exit 2 ;;\nesac\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();

        let output = dir.join("camera.mp4");
        let spec = CameraStreamSpec {
            device: "/dev/video0".into(),
            width: 256,
            height: 256,
            frame_rate: 60,
        };
        let child = spawn_encoder_child(&fake, &ffmpeg::LinuxH264Encoder::Nvenc, &spec, &output)
            .expect("spawn failing nvenc fake");
        let fallback = Some(CameraEncoderFallback {
            ffmpeg_binary: fake,
            spec,
            output_path: output.clone(),
            failed_label: "h264_nvenc",
        });
        let metadata = CameraMetadataContext {
            output_path: output.clone(),
            device_id: "/dev/video0".into(),
            device_name: "USB Camera".into(),
            width: 256,
            height: 256,
            frame_rate: 60,
            started_at: UNIX_EPOCH,
        };
        let (tx, rx) = mpsc::sync_channel(2);
        let payload = vec![7_u8; 256 * 256 * 4];
        tx.send(Arc::new(CameraFrame {
            width: 256,
            height: 256,
            bgra: payload.clone(),
        }))
        .unwrap();
        drop(tx);

        run_encoder_loop(
            child,
            rx,
            Arc::new(AtomicBool::new(false)),
            fallback,
            metadata,
        );

        let actual = std::fs::read(&output).unwrap();
        let meta_raw = std::fs::read_to_string(dir.join("camera.json")).expect("camera.json");
        let meta: serde_json::Value = serde_json::from_str(&meta_raw).expect("parse camera.json");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(actual, payload);
        assert_eq!(meta["videoFile"], "camera.mp4");
        assert_eq!(meta["meta"]["frameRate"], 30);
        assert_eq!(meta["meta"]["deviceName"], "USB Camera");
        assert_eq!(meta["meta"]["synced"], true);
    }

    #[test]
    fn camera_encoder_omits_metadata_when_killed_or_no_frames_written() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "poratake-camera-empty-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("camera.mov");
        let child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cat");
        let (tx, rx) = mpsc::sync_channel(1);
        drop(tx);
        run_encoder_loop(
            child,
            rx,
            Arc::new(AtomicBool::new(false)),
            None,
            CameraMetadataContext {
                output_path: output,
                device_id: "/dev/video0".into(),
                device_name: "USB Camera".into(),
                width: 640,
                height: 480,
                frame_rate: 30,
                started_at: UNIX_EPOCH,
            },
        );
        let exists = dir.join("camera.json").exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!exists);
    }
}
