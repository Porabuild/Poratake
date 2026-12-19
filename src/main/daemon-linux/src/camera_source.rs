use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use poratake_daemon_common::contract::MediaDevice;
use poratake_daemon_common::ffmpeg;

const DEFAULT_CAMERA_DEVICE: &str = "/dev/video0";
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
        spec: CameraStreamSpec,
        on_frame: PreviewSink,
    ) -> Result<(), String> {
        let ffmpeg_binary =
            ffmpeg::resolve().ok_or_else(|| "FFmpeg is required for camera preview".to_string())?;
        if !Path::new(&spec.device).exists() {
            return Err(format!("camera device {} was not found", spec.device));
        }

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
                frame_rate: frame_rate.max(1),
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

        inner.sinks.lock().unwrap().recorder = Some(RecorderSink {
            sender: frame_tx.clone(),
            paused: paused.clone(),
        });

        let encoder_kill = kill_flag.clone();
        let join = std::thread::Builder::new()
            .name("linux-camera-encoder".into())
            .spawn(move || run_encoder_loop(child, frame_rx, encoder_kill, fallback))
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

fn spawn_reader(
    ffmpeg_binary: PathBuf,
    spec: CameraStreamSpec,
    sinks: Arc<Mutex<Sinks>>,
) -> Result<ReaderState, String> {
    let fps = spec.frame_rate.max(1);
    let scale_filter = format!(
        "scale={}:{}:force_original_aspect_ratio=decrease,pad={}:{}:(ow-iw)/2:(oh-ih)/2",
        spec.width, spec.height, spec.width, spec.height
    );
    let mut child = Command::new(&ffmpeg_binary)
        .args(ffmpeg::quiet_args())
        .args([
            "-f",
            "v4l2",
            "-framerate",
            &fps.to_string(),
            "-video_size",
            &format!("{}x{}", spec.width, spec.height),
            "-i",
            &spec.device,
            "-vf",
            &scale_filter,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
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

fn spawn_encoder_child(
    ffmpeg_binary: &Path,
    kind: &ffmpeg::LinuxH264Encoder,
    spec: &CameraStreamSpec,
    output_path: &Path,
) -> Option<Child> {
    let mut command = Command::new(ffmpeg_binary);
    command
        .args(ffmpeg::linux_h264_encode_args(
            kind,
            "bgra",
            spec.width,
            spec.height,
            spec.frame_rate.max(1),
            ffmpeg::VideoRate::Crf(23),
        ))
        .arg(output_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
        .spawn()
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
        return;
    }
    ffmpeg::wait_for_exit(&mut child, Duration::from_secs(2));
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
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
            frame_rate: 30,
        };
        let child = spawn_encoder_child(&fake, &ffmpeg::LinuxH264Encoder::Nvenc, &spec, &output)
            .expect("spawn failing nvenc fake");
        let fallback = Some(CameraEncoderFallback {
            ffmpeg_binary: fake,
            spec,
            output_path: output.clone(),
            failed_label: "h264_nvenc",
        });
        let (tx, rx) = mpsc::sync_channel(2);
        let payload = vec![7_u8; 256 * 256 * 4];
        tx.send(Arc::new(CameraFrame {
            width: 256,
            height: 256,
            bgra: payload.clone(),
        }))
        .unwrap();
        drop(tx);

        run_encoder_loop(child, rx, Arc::new(AtomicBool::new(false)), fallback);

        let actual = std::fs::read(&output).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(actual, payload);
    }
}
