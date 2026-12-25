//! Locating the FFmpeg binary and shaping its command lines for everything
//! that records or exports video.
//!
//! The GPUI shell resolves its own copy (`app-gpui/src/video/mod.rs`) with the
//! bundle-relative fallbacks a packaged app needs, and hands the result to the
//! daemon through `PORATAKE_FFMPEG_PATH`; this resolver covers the daemon when
//! it runs standalone (dev sessions) by honoring the same override and then
//! the distribution binary on `PATH`. Recording additionally requires the
//! `libx264` encoder, which distribution builds ship but minimal builds may
//! not — availability is probed, never assumed. The argument builders here
//! are the one definition of the raw-video input, libx264 encode, and quiet
//! logging settings shared by the daemon's recorder, its side tracks, and the
//! editor's export encoder.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const BINARY_NAME: &str = "ffmpeg";
const FASTSTART_MOVFLAGS: &str = "+faststart";
#[cfg(any(target_os = "linux", test))]
const FRAGMENTED_MOVFLAGS: &str = "+frag_keyframe+empty_moov+default_base_moof";

/// The leading arguments every invocation shares: no banner, and errors only
/// on stderr so callers can quote the one line that explains a failure.
pub fn quiet_args() -> Vec<String> {
    vec!["-hide_banner".into(), "-loglevel".into(), "error".into()]
}

/// Raw frame bytes fed to FFmpeg's stdin at a fixed frame rate. `pixel_format`
/// is the layout the caller streams — `rgba` from X11 grabs, `bgra` from
/// composed editor frames.
pub fn raw_video_input_args(pixel_format: &str, width: u32, height: u32, fps: u32) -> Vec<String> {
    vec![
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        pixel_format.into(),
        "-video_size".into(),
        format!("{width}x{height}"),
        "-framerate".into(),
        fps.to_string(),
        "-i".into(),
        "pipe:0".into(),
    ]
}

/// How the H.264 encode is rate-controlled: constant quality for recordings
/// (no bitrate guesswork) and a target bitrate for exports (the quality
/// presets pick one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoRate {
    Crf(u32),
    Bitrate(u32),
}

/// The libx264 encoding settings shared by every video writer: veryfast,
/// square-pixel output, and a fast-start container so playback starts before
/// the file finishes.
pub fn h264_encode_args(rate: VideoRate) -> Vec<String> {
    h264_encode_args_with_movflags(rate, FASTSTART_MOVFLAGS)
}

fn h264_encode_args_with_movflags(rate: VideoRate, movflags: &str) -> Vec<String> {
    let (key, value) = match rate {
        VideoRate::Crf(crf) => ("-crf", crf.to_string()),
        VideoRate::Bitrate(bps) => ("-b:v", bps.to_string()),
    };
    vec![
        "-c:v".into(),
        "libx264".into(),
        "-preset".into(),
        "veryfast".into(),
        key.into(),
        value,
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-bf".into(),
        "0".into(),
        "-movflags".into(),
        movflags.into(),
    ]
}

/// Drains a child's stderr on a background thread, keeping the last
/// non-empty line so failures can quote FFmpeg's own explanation. `on_line`
/// sees every line as it arrives, for callers that also log them live.
pub fn spawn_stderr_tail(
    stderr: ChildStderr,
    mut on_line: impl FnMut(&str) + Send + 'static,
) -> Arc<Mutex<String>> {
    let tail = Arc::new(Mutex::new(String::new()));
    let tail_for_thread = tail.clone();
    let _ = std::thread::Builder::new()
        .name("ffmpeg-stderr-tail".into())
        .spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(stderr)
                .lines()
                .map_while(Result::ok)
            {
                if line.is_empty() {
                    continue;
                }
                *tail_for_thread.lock().unwrap() = line.clone();
                on_line(&line);
            }
        });
    tail
}

pub fn wait_for_exit(child: &mut Child, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "std::process::Child has no wait with a timeout"
            )]
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => return false,
        }
    }
}

/// Returns the FFmpeg binary to record with, or `None` when none exists.
pub fn resolve() -> Option<PathBuf> {
    resolve_with_override(std::env::var_os("PORATAKE_FFMPEG_PATH").as_deref())
}

/// The override-aware core of [`resolve`], separate so tests can pin the
/// override branch without touching process environment.
pub fn resolve_with_override(override_path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    crate::executable::resolve(override_path, BINARY_NAME)
}

#[cfg(any(target_os = "linux", test))]
const PROBE_FRAME_SIZE: u32 = 256;
#[cfg(any(target_os = "linux", test))]
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinuxVideoCodec {
    Av1,
    Hevc,
    H264,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxVideoCodec {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Av1 => "av1",
            Self::Hevc => "hevc",
            Self::H264 => "h264",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "av1" => Some(Self::Av1),
            "hevc" => Some(Self::Hevc),
            "h264" => Some(Self::H264),
            _ => None,
        }
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LinuxVideoBackend {
    Nvenc,
    Vaapi { device: PathBuf },
    Vulkan,
    Qsv,
    X264,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxVideoBackend {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Nvenc => "nvenc",
            Self::Vaapi { .. } => "vaapi",
            Self::Vulkan => "vulkan",
            Self::Qsv => "qsv",
            Self::X264 => "libx264",
        }
    }

    fn priority(&self) -> u8 {
        match self {
            Self::Nvenc => 0,
            Self::Vaapi { .. } => 1,
            Self::Vulkan => 2,
            Self::Qsv => 3,
            Self::X264 => 4,
        }
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LinuxVideoEncoder {
    pub codec: LinuxVideoCodec,
    pub backend: LinuxVideoBackend,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxVideoEncoder {
    pub const fn label(&self) -> &'static str {
        match (self.codec, &self.backend) {
            (LinuxVideoCodec::Av1, LinuxVideoBackend::Nvenc) => "av1_nvenc",
            (LinuxVideoCodec::Av1, LinuxVideoBackend::Vaapi { .. }) => "av1_vaapi",
            (LinuxVideoCodec::Av1, LinuxVideoBackend::Vulkan) => "av1_vulkan",
            (LinuxVideoCodec::Av1, LinuxVideoBackend::Qsv) => "av1_qsv",
            (LinuxVideoCodec::Hevc, LinuxVideoBackend::Nvenc) => "hevc_nvenc",
            (LinuxVideoCodec::Hevc, LinuxVideoBackend::Vaapi { .. }) => "hevc_vaapi",
            (LinuxVideoCodec::Hevc, LinuxVideoBackend::Vulkan) => "hevc_vulkan",
            (LinuxVideoCodec::Hevc, LinuxVideoBackend::Qsv) => "hevc_qsv",
            (LinuxVideoCodec::H264, LinuxVideoBackend::Nvenc) => "h264_nvenc",
            (LinuxVideoCodec::H264, LinuxVideoBackend::Vaapi { .. }) => "h264_vaapi",
            (LinuxVideoCodec::H264, LinuxVideoBackend::Vulkan) => "h264_vulkan",
            (LinuxVideoCodec::H264, LinuxVideoBackend::Qsv) => "h264_qsv",
            (_, LinuxVideoBackend::X264) => "libx264",
        }
    }

    pub const fn is_hardware(&self) -> bool {
        !matches!(self.backend, LinuxVideoBackend::X264)
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinuxCodecBackends {
    pub nvenc: bool,
    pub vaapi: bool,
    pub vulkan: bool,
    pub qsv: bool,
    pub x264: bool,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxCodecBackends {
    pub fn any(self) -> bool {
        self.nvenc || self.vaapi || self.vulkan || self.qsv || self.x264
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinuxAvailableVideoEncoders {
    pub av1: LinuxCodecBackends,
    pub hevc: LinuxCodecBackends,
    pub h264: LinuxCodecBackends,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxAvailableVideoEncoders {
    pub fn for_codec(self, codec: LinuxVideoCodec) -> LinuxCodecBackends {
        match codec {
            LinuxVideoCodec::Av1 => self.av1,
            LinuxVideoCodec::Hevc => self.hevc,
            LinuxVideoCodec::H264 => self.h264,
        }
    }

    pub fn any(self) -> bool {
        self.av1.any() || self.hevc.any() || self.h264.any()
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinuxAvailableVideoDecoders {
    pub av1: bool,
    pub hevc: bool,
    pub h264: bool,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxAvailableVideoDecoders {
    pub fn supports(self, codec: LinuxVideoCodec) -> bool {
        match codec {
            LinuxVideoCodec::Av1 => self.av1,
            LinuxVideoCodec::Hevc => self.hevc,
            LinuxVideoCodec::H264 => self.h264,
        }
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinuxH264Encoder {
    Nvenc,
    Vaapi { device: PathBuf },
    Qsv,
    X264,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxH264Encoder {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Nvenc => "h264_nvenc",
            Self::Vaapi { .. } => "h264_vaapi",
            Self::Qsv => "h264_qsv",
            Self::X264 => "libx264",
        }
    }
}

#[cfg(any(target_os = "linux", test))]
impl From<LinuxH264Encoder> for LinuxVideoEncoder {
    fn from(value: LinuxH264Encoder) -> Self {
        let backend = match value {
            LinuxH264Encoder::Nvenc => LinuxVideoBackend::Nvenc,
            LinuxH264Encoder::Vaapi { device } => LinuxVideoBackend::Vaapi { device },
            LinuxH264Encoder::Qsv => LinuxVideoBackend::Qsv,
            LinuxH264Encoder::X264 => LinuxVideoBackend::X264,
        };
        Self {
            codec: LinuxVideoCodec::H264,
            backend,
        }
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinuxAvailableEncoders {
    pub nvenc: bool,
    pub vaapi: bool,
    pub qsv: bool,
    pub x264: bool,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxAvailableEncoders {
    pub fn any(self) -> bool {
        self.nvenc || self.vaapi || self.qsv || self.x264
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_ffmpeg_video_codec_name(line: &str) -> Option<&str> {
    let mut tokens = line.split_whitespace();
    let (flags, name) = (tokens.next()?, tokens.next()?);
    if flags.len() != 6 || !flags.starts_with('V') {
        return None;
    }
    Some(name)
}

#[cfg(any(target_os = "linux", test))]
pub fn parse_linux_video_encoders(stdout: &str) -> LinuxAvailableVideoEncoders {
    let mut available = LinuxAvailableVideoEncoders::default();
    for line in stdout.lines() {
        let Some(name) = parse_ffmpeg_video_codec_name(line) else {
            continue;
        };
        match name {
            "av1_nvenc" => available.av1.nvenc = true,
            "av1_vaapi" => available.av1.vaapi = true,
            "av1_vulkan" => available.av1.vulkan = true,
            "av1_qsv" => available.av1.qsv = true,
            "hevc_nvenc" => available.hevc.nvenc = true,
            "hevc_vaapi" => available.hevc.vaapi = true,
            "hevc_vulkan" => available.hevc.vulkan = true,
            "hevc_qsv" => available.hevc.qsv = true,
            "h264_nvenc" => available.h264.nvenc = true,
            "h264_vaapi" => available.h264.vaapi = true,
            "h264_vulkan" => available.h264.vulkan = true,
            "h264_qsv" => available.h264.qsv = true,
            "libx264" => available.h264.x264 = true,
            _ => {}
        }
    }
    available
}

#[cfg(any(target_os = "linux", test))]
pub fn parse_linux_video_decoders(stdout: &str) -> LinuxAvailableVideoDecoders {
    let mut available = LinuxAvailableVideoDecoders::default();
    for line in stdout.lines() {
        let Some(name) = parse_ffmpeg_video_codec_name(line) else {
            continue;
        };
        match name {
            "av1" | "libdav1d" | "libaom-av1" | "av1_cuvid" | "av1_qsv" => available.av1 = true,
            "hevc" | "hevc_cuvid" | "hevc_qsv" | "hevc_v4l2m2m" => available.hevc = true,
            "h264" | "h264_cuvid" | "h264_qsv" | "h264_v4l2m2m" | "libopenh264" => {
                available.h264 = true;
            }
            _ => {}
        }
    }
    available
}

#[cfg(any(target_os = "linux", test))]
pub fn parse_linux_h264_encoders(stdout: &str) -> LinuxAvailableEncoders {
    let h264 = parse_linux_video_encoders(stdout).h264;
    LinuxAvailableEncoders {
        nvenc: h264.nvenc,
        vaapi: h264.vaapi,
        qsv: h264.qsv,
        x264: h264.x264,
    }
}

#[cfg(any(target_os = "linux", test))]
pub fn discover_vaapi_devices_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut devices: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("renderD"))
        })
        .collect();
    devices.sort();
    devices
}

#[cfg(any(target_os = "linux", test))]
pub fn candidate_linux_h264_encoders(
    available: LinuxAvailableEncoders,
    render_devices: &[PathBuf],
) -> Vec<LinuxH264Encoder> {
    let mut candidates = Vec::new();
    if available.nvenc {
        candidates.push(LinuxH264Encoder::Nvenc);
    }
    if available.vaapi {
        for device in render_devices {
            candidates.push(LinuxH264Encoder::Vaapi {
                device: device.clone(),
            });
        }
    }
    if available.qsv {
        candidates.push(LinuxH264Encoder::Qsv);
    }
    candidates
}

#[cfg(any(target_os = "linux", test))]
pub fn select_linux_h264_encoder(
    available: LinuxAvailableEncoders,
    render_devices: &[PathBuf],
    mut probe: impl FnMut(&LinuxH264Encoder) -> bool,
) -> Option<LinuxH264Encoder> {
    for candidate in candidate_linux_h264_encoders(available, render_devices) {
        if probe(&candidate) {
            return Some(candidate);
        }
    }
    available.x264.then_some(LinuxH264Encoder::X264)
}

#[cfg(any(target_os = "linux", test))]
pub fn probe_linux_video_encoders_with(
    available: LinuxAvailableVideoEncoders,
    render_devices: &[PathBuf],
    mut probe: impl FnMut(&LinuxVideoEncoder) -> bool,
) -> Vec<LinuxVideoEncoder> {
    let mut working = Vec::new();
    for codec in [
        LinuxVideoCodec::Av1,
        LinuxVideoCodec::Hevc,
        LinuxVideoCodec::H264,
    ] {
        let backends = available.for_codec(codec);
        if backends.nvenc {
            let encoder = LinuxVideoEncoder {
                codec,
                backend: LinuxVideoBackend::Nvenc,
            };
            if probe(&encoder) {
                working.push(encoder);
            }
        }
        if backends.vaapi {
            for device in render_devices {
                let encoder = LinuxVideoEncoder {
                    codec,
                    backend: LinuxVideoBackend::Vaapi {
                        device: device.clone(),
                    },
                };
                if probe(&encoder) {
                    working.push(encoder);
                    break;
                }
            }
        }
        if backends.vulkan {
            let encoder = LinuxVideoEncoder {
                codec,
                backend: LinuxVideoBackend::Vulkan,
            };
            if probe(&encoder) {
                working.push(encoder);
            }
        }
        if backends.qsv {
            let encoder = LinuxVideoEncoder {
                codec,
                backend: LinuxVideoBackend::Qsv,
            };
            if probe(&encoder) {
                working.push(encoder);
            }
        }
        if codec == LinuxVideoCodec::H264 && backends.x264 {
            working.push(LinuxVideoEncoder {
                codec,
                backend: LinuxVideoBackend::X264,
            });
        }
    }
    working
}

#[cfg(any(target_os = "linux", test))]
pub fn capabilities_from_linux_probe(
    encoders: &[LinuxVideoEncoder],
    decoders: LinuxAvailableVideoDecoders,
) -> Vec<crate::contract::EncoderCapability> {
    encoders
        .iter()
        .map(|encoder| crate::contract::EncoderCapability {
            codec: encoder.codec.as_str().to_string(),
            backend: encoder.backend.as_str().to_string(),
            hardware: encoder.is_hardware(),
            can_decode_locally: decoders.supports(encoder.codec),
            max_width: None,
            max_height: None,
            max_fps: None,
        })
        .collect()
}

#[cfg(any(target_os = "linux", test))]
fn best_linux_encoder_for_codec(
    encoders: &[LinuxVideoEncoder],
    codec: LinuxVideoCodec,
    hardware_only: bool,
) -> Option<LinuxVideoEncoder> {
    encoders
        .iter()
        .filter(|encoder| encoder.codec == codec && (!hardware_only || encoder.is_hardware()))
        .min_by_key(|encoder| encoder.backend.priority())
        .cloned()
}

#[cfg(any(target_os = "linux", test))]
pub fn select_linux_video_encoder(
    encoders: &[LinuxVideoEncoder],
    decoders: LinuxAvailableVideoDecoders,
    requested_codec: &str,
) -> Option<LinuxVideoEncoder> {
    match requested_codec {
        "auto" => {
            if decoders.av1
                && let Some(encoder) =
                    best_linux_encoder_for_codec(encoders, LinuxVideoCodec::Av1, true)
            {
                return Some(encoder);
            }
            if decoders.hevc
                && let Some(encoder) =
                    best_linux_encoder_for_codec(encoders, LinuxVideoCodec::Hevc, true)
            {
                return Some(encoder);
            }
            best_linux_encoder_for_codec(encoders, LinuxVideoCodec::H264, false)
        }
        _ => {
            let codec = LinuxVideoCodec::parse(requested_codec)?;
            best_linux_encoder_for_codec(encoders, codec, false)
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn append_linux_video_input_args(
    args: &mut Vec<String>,
    backend: &LinuxVideoBackend,
    pixel_format: &str,
    width: u32,
    height: u32,
    frame_rate: u32,
) {
    match backend {
        LinuxVideoBackend::Vaapi { device } => {
            args.push("-vaapi_device".into());
            args.push(device.to_string_lossy().into_owned());
        }
        LinuxVideoBackend::Vulkan => {
            args.extend([
                "-init_hw_device".into(),
                "vulkan=vk".into(),
                "-filter_hw_device".into(),
                "vk".into(),
            ]);
        }
        LinuxVideoBackend::Nvenc | LinuxVideoBackend::Qsv | LinuxVideoBackend::X264 => {}
    }
    args.extend(raw_video_input_args(
        pixel_format,
        width,
        height,
        frame_rate,
    ));
}

#[cfg(any(target_os = "linux", test))]
pub const DEFAULT_REPLAY_GOP_SECONDS: u32 = 2;

#[cfg(any(target_os = "linux", test))]
const REPLAY_FRAGMENTED_MOVFLAGS: &str = "frag_keyframe+empty_moov+default_base_moof";

#[cfg(any(target_os = "linux", test))]
fn append_linux_video_encode_args(
    args: &mut Vec<String>,
    encoder: &LinuxVideoEncoder,
    src_w: u32,
    src_h: u32,
    out_w: u32,
    out_h: u32,
    rate: VideoRate,
) {
    let needs_scale = out_w > 0 && out_h > 0 && (out_w != src_w || out_h != src_h);
    match &encoder.backend {
        LinuxVideoBackend::Nvenc => {
            if needs_scale {
                args.extend(["-vf".into(), format!("scale={out_w}:{out_h}")]);
            }
            args.extend([
                "-c:v".into(),
                encoder.label().into(),
                "-preset".into(),
                "p4".into(),
            ]);
            match rate {
                VideoRate::Crf(cq) => {
                    args.extend([
                        "-rc".into(),
                        "vbr".into(),
                        "-cq".into(),
                        cq.to_string(),
                        "-b:v".into(),
                        "0".into(),
                    ]);
                }
                VideoRate::Bitrate(bps) => args.extend(["-b:v".into(), bps.to_string()]),
            }
            args.extend(["-pix_fmt".into(), "yuv420p".into()]);
        }
        LinuxVideoBackend::Vaapi { .. } => {
            let filter = if needs_scale {
                format!("format=nv12,hwupload,scale_vaapi=w={out_w}:h={out_h}")
            } else {
                "format=nv12,hwupload".into()
            };
            args.extend(["-vf".into(), filter, "-c:v".into(), encoder.label().into()]);
            match rate {
                VideoRate::Crf(qp) => args.extend(["-qp".into(), qp.to_string()]),
                VideoRate::Bitrate(bps) => args.extend(["-b:v".into(), bps.to_string()]),
            }
        }
        LinuxVideoBackend::Vulkan => {
            let filter = if needs_scale {
                format!("scale={out_w}:{out_h},format=nv12,hwupload")
            } else {
                "format=nv12,hwupload".into()
            };
            args.extend(["-vf".into(), filter, "-c:v".into(), encoder.label().into()]);
            match rate {
                VideoRate::Crf(qp) => args.extend(["-qp".into(), qp.to_string()]),
                VideoRate::Bitrate(bps) => args.extend(["-b:v".into(), bps.to_string()]),
            }
        }
        LinuxVideoBackend::Qsv => {
            if needs_scale {
                args.extend(["-vf".into(), format!("scale={out_w}:{out_h}")]);
            }
            args.extend([
                "-c:v".into(),
                encoder.label().into(),
                "-preset".into(),
                "veryfast".into(),
            ]);
            match rate {
                VideoRate::Crf(q) => args.extend(["-global_quality".into(), q.to_string()]),
                VideoRate::Bitrate(bps) => args.extend(["-b:v".into(), bps.to_string()]),
            }
            args.extend(["-pix_fmt".into(), "nv12".into()]);
        }
        LinuxVideoBackend::X264 => {
            if needs_scale {
                args.extend(["-vf".into(), format!("scale={out_w}:{out_h}")]);
            }
            let (key, value) = match rate {
                VideoRate::Crf(crf) => ("-crf", crf.to_string()),
                VideoRate::Bitrate(bps) => ("-b:v", bps.to_string()),
            };
            args.extend([
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "veryfast".into(),
                key.into(),
                value,
                "-pix_fmt".into(),
                "yuv420p".into(),
            ]);
        }
    }
    args.extend(["-bf".into(), "0".into()]);
}

#[cfg(any(target_os = "linux", test))]
pub fn linux_recording_video_args(
    encoder: &LinuxVideoEncoder,
    pixel_format: &str,
    src_w: u32,
    src_h: u32,
    out_w: u32,
    out_h: u32,
    fps: u32,
    rate: VideoRate,
    container: &str,
    fragmented: bool,
) -> Vec<String> {
    let mut args = quiet_args();
    append_linux_video_input_args(&mut args, &encoder.backend, pixel_format, src_w, src_h, fps);
    append_linux_video_encode_args(&mut args, encoder, src_w, src_h, out_w, out_h, rate);
    if encoder.codec == LinuxVideoCodec::Hevc && container != "mkv" {
        args.extend(["-tag:v".into(), "hvc1".into()]);
    }
    match container {
        "mkv" => args.extend(["-f".into(), "matroska".into()]),
        _ => {
            let movflags = if fragmented {
                FRAGMENTED_MOVFLAGS
            } else {
                FASTSTART_MOVFLAGS
            };
            args.extend(["-movflags".into(), movflags.into()]);
        }
    }
    args.push("-y".into());
    args
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayAudioPipe {
    pub path: PathBuf,
    pub sample_rate: u32,
    pub channels: u32,
    pub bitrate_kbps: u32,
}

#[cfg(any(target_os = "linux", test))]
impl ReplayAudioPipe {
    pub fn pcm_s16le(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 192,
        }
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayEncoderArgs {
    pub encoder: LinuxVideoEncoder,
    pub pixel_format: String,
    pub src_width: u32,
    pub src_height: u32,
    pub out_width: u32,
    pub out_height: u32,
    pub fps: u32,
    pub rate: VideoRate,
    pub gop_seconds: u32,
    pub audio_pipe: Option<ReplayAudioPipe>,
}

#[cfg(any(target_os = "linux", test))]
pub fn build_fmp4_replay_args(spec: &ReplayEncoderArgs) -> Vec<String> {
    let fps = spec.fps.max(1);
    let gop_seconds = spec.gop_seconds.max(1);
    let gop_frames = fps.saturating_mul(gop_seconds);
    let mut args = quiet_args();
    append_linux_video_input_args(
        &mut args,
        &spec.encoder.backend,
        &spec.pixel_format,
        spec.src_width,
        spec.src_height,
        fps,
    );
    if let Some(audio) = spec.audio_pipe.as_ref() {
        args.extend([
            "-f".into(),
            "s16le".into(),
            "-ar".into(),
            audio.sample_rate.max(8_000).to_string(),
            "-ac".into(),
            audio.channels.clamp(1, 8).to_string(),
            "-i".into(),
            audio.path.to_string_lossy().into_owned(),
            "-map".into(),
            "0:v".into(),
            "-map".into(),
            "1:a".into(),
        ]);
    }
    append_linux_video_encode_args(
        &mut args,
        &spec.encoder,
        spec.src_width,
        spec.src_height,
        spec.out_width,
        spec.out_height,
        spec.rate,
    );
    if spec.encoder.codec == LinuxVideoCodec::Hevc {
        args.extend(["-tag:v".into(), "hvc1".into()]);
    }
    args.extend([
        "-g".into(),
        gop_frames.to_string(),
        "-keyint_min".into(),
        gop_frames.to_string(),
        "-force_key_frames".into(),
        format!("expr:gte(t,n_forced*{gop_seconds})"),
    ]);
    if let Some(audio) = spec.audio_pipe.as_ref() {
        args.extend([
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            format!("{}k", audio.bitrate_kbps.max(64)),
            "-ar".into(),
            audio.sample_rate.max(8_000).to_string(),
            "-ac".into(),
            audio.channels.clamp(1, 8).to_string(),
        ]);
    }
    args.extend([
        "-movflags".into(),
        REPLAY_FRAGMENTED_MOVFLAGS.into(),
        "-f".into(),
        "mp4".into(),
        "pipe:1".into(),
    ]);
    args
}

#[cfg(any(target_os = "linux", test))]
fn linux_h264_args_with_fragmented(
    kind: &LinuxH264Encoder,
    pixel_format: &str,
    width: u32,
    height: u32,
    frame_rate: u32,
    rate: VideoRate,
    fragmented: bool,
) -> Vec<String> {
    let encoder = LinuxVideoEncoder::from(kind.clone());
    linux_recording_video_args(
        &encoder,
        pixel_format,
        width,
        height,
        width,
        height,
        frame_rate,
        rate,
        "mp4",
        fragmented,
    )
}

#[cfg(any(target_os = "linux", test))]
pub fn linux_h264_encode_args(
    kind: &LinuxH264Encoder,
    pixel_format: &str,
    width: u32,
    height: u32,
    frame_rate: u32,
    rate: VideoRate,
) -> Vec<String> {
    linux_h264_args_with_fragmented(kind, pixel_format, width, height, frame_rate, rate, false)
}

#[cfg(any(target_os = "linux", test))]
pub fn linux_h264_recording_args(
    kind: &LinuxH264Encoder,
    pixel_format: &str,
    width: u32,
    height: u32,
    frame_rate: u32,
    rate: VideoRate,
) -> Vec<String> {
    linux_h264_args_with_fragmented(kind, pixel_format, width, height, frame_rate, rate, true)
}

#[cfg(any(target_os = "linux", test))]
pub fn linux_video_probe_args(encoder: &LinuxVideoEncoder) -> Vec<String> {
    let mut args = quiet_args();
    append_linux_video_input_args(
        &mut args,
        &encoder.backend,
        "bgra",
        PROBE_FRAME_SIZE,
        PROBE_FRAME_SIZE,
        25,
    );
    args.extend(["-frames:v".into(), "1".into()]);
    match &encoder.backend {
        LinuxVideoBackend::Nvenc => args.extend([
            "-c:v".into(),
            encoder.label().into(),
            "-preset".into(),
            "p4".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ]),
        LinuxVideoBackend::Vaapi { .. } | LinuxVideoBackend::Vulkan => args.extend([
            "-vf".into(),
            "format=nv12,hwupload".into(),
            "-c:v".into(),
            encoder.label().into(),
        ]),
        LinuxVideoBackend::Qsv => args.extend([
            "-c:v".into(),
            encoder.label().into(),
            "-preset".into(),
            "veryfast".into(),
            "-pix_fmt".into(),
            "nv12".into(),
        ]),
        LinuxVideoBackend::X264 => args.extend([
            "-c:v".into(),
            "libx264".into(),
            "-preset".into(),
            "veryfast".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ]),
    }
    args.extend(["-f".into(), "null".into(), "-".into()]);
    args
}

#[cfg(any(target_os = "linux", test))]
pub fn linux_h264_probe_args(kind: &LinuxH264Encoder) -> Vec<String> {
    linux_video_probe_args(&LinuxVideoEncoder::from(kind.clone()))
}

#[cfg(any(target_os = "linux", test))]
pub fn should_fallback_to_software(
    kind: &LinuxH264Encoder,
    frames_written: u64,
    x264_available: bool,
) -> bool {
    x264_available && frames_written == 0 && !matches!(kind, LinuxH264Encoder::X264)
}

#[cfg(any(target_os = "linux", test))]
pub fn resolve_cached_linux_encoder_with(
    cache: &Mutex<std::collections::HashMap<PathBuf, LinuxH264Encoder>>,
    ffmpeg: &Path,
    probe: impl FnOnce(&Path) -> Option<LinuxH264Encoder>,
) -> Option<LinuxH264Encoder> {
    if let Some(cached) = cache.lock().unwrap().get(ffmpeg).cloned() {
        return Some(cached);
    }
    let selected = probe(ffmpeg)?;
    cache
        .lock()
        .unwrap()
        .insert(ffmpeg.to_path_buf(), selected.clone());
    Some(selected)
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct LinuxVideoProbeEntry {
    encoders: Vec<LinuxVideoEncoder>,
    decoders: LinuxAvailableVideoDecoders,
}

#[cfg(any(target_os = "linux", test))]
fn linux_video_probe_cache()
-> &'static Mutex<std::collections::HashMap<PathBuf, LinuxVideoProbeEntry>> {
    static CACHE: std::sync::LazyLock<
        Mutex<std::collections::HashMap<PathBuf, LinuxVideoProbeEntry>>,
    > = std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
    &CACHE
}

#[cfg(any(target_os = "linux", test))]
fn resolve_cached_linux_video_probe_with(
    cache: &Mutex<std::collections::HashMap<PathBuf, LinuxVideoProbeEntry>>,
    binary: &Path,
    probe: impl FnOnce(&Path) -> LinuxVideoProbeEntry,
) -> LinuxVideoProbeEntry {
    if let Some(cached) = cache.lock().unwrap().get(binary).cloned() {
        return cached;
    }
    let probed = probe(binary);
    if !probed.encoders.is_empty() {
        cache
            .lock()
            .unwrap()
            .insert(binary.to_path_buf(), probed.clone());
    }
    probed
}

#[cfg(any(target_os = "linux", test))]
fn query_linux_video_encoders(binary: &Path) -> LinuxAvailableVideoEncoders {
    let Ok(output) = Command::new(binary)
        .args(["-hide_banner", "-encoders"])
        .output()
    else {
        return LinuxAvailableVideoEncoders::default();
    };
    if !output.status.success() {
        return LinuxAvailableVideoEncoders::default();
    }
    parse_linux_video_encoders(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(any(target_os = "linux", test))]
fn query_linux_video_decoders(binary: &Path) -> LinuxAvailableVideoDecoders {
    let Ok(output) = Command::new(binary)
        .args(["-hide_banner", "-decoders"])
        .output()
    else {
        return LinuxAvailableVideoDecoders::default();
    };
    if !output.status.success() {
        return LinuxAvailableVideoDecoders::default();
    }
    parse_linux_video_decoders(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(any(target_os = "linux", test))]
fn probe_linux_video_encoder_hardware(binary: &Path, encoder: &LinuxVideoEncoder) -> bool {
    use std::io::Write;
    use std::process::Stdio;

    let Ok(mut child) = Command::new(binary)
        .args(linux_video_probe_args(encoder))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        static PROBE_FRAME: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
            vec![0_u8; (PROBE_FRAME_SIZE * PROBE_FRAME_SIZE * 4) as usize]
        });
        let _ = stdin.write_all(&PROBE_FRAME);
    }
    wait_for_exit(&mut child, PROBE_TIMEOUT)
}

#[cfg(any(target_os = "linux", test))]
fn probe_linux_video_entry(binary: &Path) -> LinuxVideoProbeEntry {
    resolve_cached_linux_video_probe_with(linux_video_probe_cache(), binary, |candidate| {
        let available = query_linux_video_encoders(candidate);
        if !available.any() {
            return LinuxVideoProbeEntry::default();
        }
        let decoders = query_linux_video_decoders(candidate);
        let render_devices = discover_vaapi_devices_in(Path::new("/dev/dri"));
        let encoders = probe_linux_video_encoders_with(available, &render_devices, |encoder| {
            probe_linux_video_encoder_hardware(candidate, encoder)
        });
        LinuxVideoProbeEntry { encoders, decoders }
    })
}

#[cfg(any(target_os = "linux", test))]
pub fn probe_linux_video_capabilities(binary: &Path) -> Vec<crate::contract::EncoderCapability> {
    let entry = probe_linux_video_entry(binary);
    capabilities_from_linux_probe(&entry.encoders, entry.decoders)
}

#[cfg(any(target_os = "linux", test))]
pub fn resolve_linux_video_encoder(
    binary: &Path,
    requested_codec: &str,
) -> Option<LinuxVideoEncoder> {
    let entry = probe_linux_video_entry(binary);
    select_linux_video_encoder(&entry.encoders, entry.decoders, requested_codec)
}

#[cfg(target_os = "linux")]
fn linux_encoder_cache() -> &'static Mutex<std::collections::HashMap<PathBuf, LinuxH264Encoder>> {
    static CACHE: std::sync::LazyLock<Mutex<std::collections::HashMap<PathBuf, LinuxH264Encoder>>> =
        std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
    &CACHE
}

#[cfg(target_os = "linux")]
pub fn query_linux_h264_encoders(binary: &Path) -> LinuxAvailableEncoders {
    let h264 = query_linux_video_encoders(binary).h264;
    LinuxAvailableEncoders {
        nvenc: h264.nvenc,
        vaapi: h264.vaapi,
        qsv: h264.qsv,
        x264: h264.x264,
    }
}

#[cfg(target_os = "linux")]
fn probe_linux_hardware_encoder(binary: &Path, kind: &LinuxH264Encoder) -> bool {
    probe_linux_video_encoder_hardware(binary, &LinuxVideoEncoder::from(kind.clone()))
}

#[cfg(target_os = "linux")]
pub fn resolve_linux_h264_encoder(
    binary: &Path,
    available: LinuxAvailableEncoders,
) -> Option<LinuxH264Encoder> {
    resolve_cached_linux_encoder_with(linux_encoder_cache(), binary, |candidate| {
        let render_devices = discover_vaapi_devices_in(Path::new("/dev/dri"));
        select_linux_h264_encoder(available, &render_devices, |kind| {
            probe_linux_hardware_encoder(candidate, kind)
        })
    })
}

/// Whether the binary carries the `libx264` encoder recording needs.
pub fn supports_h264(binary: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        let available = query_linux_h264_encoders(binary);
        if available.x264 {
            return true;
        }
        if !available.any() {
            return false;
        }
        resolve_linux_h264_encoder(binary, available).is_some()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let Ok(output) = Command::new(binary)
            .arg("-hide_banner")
            .arg("-encoders")
            .output()
        else {
            return false;
        };
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("libx264")
    }
}

/// The binary to record with, provided it can encode H.264. The override is
/// preferred but never disqualifies the distribution binary: a stale
/// `PORATAKE_FFMPEG_PATH` pointing at a build without libx264 must not
/// disable recording when the distro ships a working encoder.
fn resolve_h264_candidates(
    override_path: Option<&OsStr>,
    path_var: Option<&OsStr>,
    check: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = override_path {
        candidates.push(PathBuf::from(path));
    }
    if let Some(pv) = path_var {
        candidates.extend(std::env::split_paths(pv).map(|directory| directory.join(BINARY_NAME)));
    }
    candidates.into_iter().find(|candidate| check(candidate))
}

pub fn resolve_h264() -> Option<PathBuf> {
    type CacheKey = (Option<OsString>, Option<OsString>);
    static CACHE: std::sync::LazyLock<Mutex<Option<(CacheKey, Option<PathBuf>)>>> =
        std::sync::LazyLock::new(|| Mutex::new(None));

    let override_path = std::env::var_os("PORATAKE_FFMPEG_PATH");
    let path_var = std::env::var_os("PATH");
    let key = (override_path.clone(), path_var.clone());
    if let Some((cached_key, cached_value)) = CACHE.lock().unwrap().as_ref()
        && *cached_key == key
    {
        return cached_value.clone();
    }

    let resolved =
        resolve_h264_candidates(override_path.as_deref(), path_var.as_deref(), |candidate| {
            candidate.is_file() && supports_h264(candidate)
        });
    *CACHE.lock().unwrap() = Some((key, resolved.clone()));
    resolved
}

/// Whether recording can encode H.264 right now.
pub fn h264_available() -> bool {
    resolve_h264().is_some()
}

pub fn extract_frame_png_args(source: &Path, max_dimension: u32) -> Vec<OsString> {
    let mut args: Vec<OsString> = quiet_args().into_iter().map(OsString::from).collect();
    args.push("-i".into());
    args.push(source.as_os_str().to_os_string());
    args.push("-frames:v".into());
    args.push("1".into());
    if max_dimension > 0 {
        args.push("-vf".into());
        args.push(
            format!(
                "scale='min({max_dimension}\\,iw)':'min({max_dimension}\\,ih)':force_original_aspect_ratio=decrease"
            )
            .into(),
        );
    }
    args.extend([
        "-f".into(),
        "image2pipe".into(),
        "-c:v".into(),
        "png".into(),
        "pipe:1".into(),
    ]);
    args
}

pub fn extract_frame_png(binary: &Path, source: &Path, max_dimension: u32) -> Option<Vec<u8>> {
    if !source.is_file() {
        return None;
    }
    let output = Command::new(binary)
        .args(extract_frame_png_args(source, max_dimension))
        .output()
        .ok()?;
    if !output.status.success() || output.stdout.is_empty() {
        return None;
    }
    Some(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_prefers_the_explicit_override() {
        // Anything that exists beats the PATH search, so a file that surely
        // exists on every test host pins the override branch.
        let override_path = std::env::temp_dir().join(format!(
            "poratake-ffmpeg-override-check-{}",
            std::process::id()
        ));
        std::fs::write(&override_path, b"").expect("write override marker");
        assert_eq!(
            resolve_with_override(Some(override_path.as_os_str())).as_deref(),
            Some(override_path.as_path())
        );
        let _ = std::fs::remove_file(&override_path);
    }

    #[test]
    fn supports_h264_rejects_a_missing_binary() {
        assert!(!supports_h264(Path::new("/nonexistent/poratake-ffmpeg")));
    }

    #[test]
    fn raw_video_input_args_carry_the_stream_shape() {
        assert_eq!(
            raw_video_input_args("rgba", 640, 360, 30),
            vec![
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-video_size",
                "640x360",
                "-framerate",
                "30",
                "-i",
                "pipe:0"
            ]
        );
    }

    #[test]
    fn h264_encode_args_switch_rate_control_by_mode() {
        let crf = h264_encode_args(VideoRate::Crf(23));
        assert!(crf.contains(&"-crf".to_string()) && crf.contains(&"23".to_string()));
        assert!(!crf.contains(&"-b:v".to_string()));
        let bitrate = h264_encode_args(VideoRate::Bitrate(8_000_000));
        assert!(bitrate.contains(&"-b:v".to_string()) && bitrate.contains(&"8000000".to_string()));
        for args in [crf, bitrate] {
            assert!(args.contains(&"libx264".to_string()));
            assert!(args.contains(&"yuv420p".to_string()));
            assert!(args.contains(&"+faststart".to_string()));
        }
    }

    #[test]
    fn extract_frame_png_args_scale_and_pipe_single_frame() {
        let source = Path::new("/tmp/sample.mp4");
        let args = extract_frame_png_args(source, 300);
        assert!(args.contains(&OsString::from("-frames:v")));
        assert!(args.contains(&OsString::from("1")));
        assert!(args.contains(&OsString::from("pipe:1")));
        assert!(args.contains(&OsString::from(
            "scale='min(300\\,iw)':'min(300\\,ih)':force_original_aspect_ratio=decrease"
        )));
    }

    #[test]
    fn extract_frame_png_returns_none_for_missing_source() {
        assert_eq!(
            extract_frame_png(
                Path::new("ffmpeg"),
                Path::new("/nonexistent/poratake-sample.mp4"),
                300,
            ),
            None
        );
    }

    #[test]
    fn parses_linux_h264_encoders_from_ffmpeg_output() {
        let output = "\
Encoders:
 V..... = Video
 ------
 V..... libx264              libx264 H.264 / AVC / MPEG-4 AVC / MPEG-2 (codec h264)
 V....D h264_vaapi           H.264/AVC (VAAPI) (codec h264)
 V..... h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V..... h264_qsv             H.264 / AVC / MPEG-4 AVC / MPEG-2 (Intel Quick Sync Video) (codec h264)
 A..... aac                  AAC (Advanced Audio Coding)
";
        let parsed = parse_linux_h264_encoders(output);
        assert!(parsed.nvenc);
        assert!(parsed.vaapi);
        assert!(parsed.qsv);
        assert!(parsed.x264);
        assert!(parsed.any());

        let legend_only = " V..... = Video\n libx264\n";
        assert_eq!(
            parse_linux_h264_encoders(legend_only),
            LinuxAvailableEncoders::default()
        );
        assert!(!LinuxAvailableEncoders::default().any());
    }

    #[test]
    fn selects_linux_encoder_by_priority_and_probe_result() {
        let available = LinuxAvailableEncoders {
            nvenc: true,
            vaapi: true,
            qsv: true,
            x264: true,
        };
        let render_nodes = vec![
            PathBuf::from("/dev/dri/renderD128"),
            PathBuf::from("/dev/dri/renderD129"),
        ];

        let mut probed = Vec::new();
        let chosen = select_linux_h264_encoder(available, &render_nodes, |kind| {
            probed.push(kind.clone());
            matches!(
                kind,
                LinuxH264Encoder::Vaapi { device } if device == Path::new("/dev/dri/renderD129")
            )
        });
        assert_eq!(
            chosen,
            Some(LinuxH264Encoder::Vaapi {
                device: PathBuf::from("/dev/dri/renderD129")
            })
        );
        assert_eq!(
            probed,
            vec![
                LinuxH264Encoder::Nvenc,
                LinuxH264Encoder::Vaapi {
                    device: PathBuf::from("/dev/dri/renderD128")
                },
                LinuxH264Encoder::Vaapi {
                    device: PathBuf::from("/dev/dri/renderD129")
                },
            ]
        );

        assert_eq!(
            select_linux_h264_encoder(available, &render_nodes, |_| false),
            Some(LinuxH264Encoder::X264)
        );
        let no_x264 = LinuxAvailableEncoders {
            x264: false,
            ..available
        };
        assert_eq!(
            select_linux_h264_encoder(no_x264, &render_nodes, |_| false),
            None
        );
    }

    #[test]
    fn discovers_sorted_vaapi_render_nodes_only() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "poratake-vaapi-nodes-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("card0"), b"").unwrap();
        std::fs::write(dir.join("renderD129"), b"").unwrap();
        std::fs::write(dir.join("renderD128"), b"").unwrap();

        let devices = discover_vaapi_devices_in(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            devices,
            vec![dir.join("renderD128"), dir.join("renderD129")]
        );
    }

    #[test]
    fn builds_linux_encode_and_probe_args_for_crf_and_bitrate() {
        let vaapi_kind = LinuxH264Encoder::Vaapi {
            device: PathBuf::from("/dev/dri/renderD128"),
        };

        let nvenc_crf = linux_h264_encode_args(
            &LinuxH264Encoder::Nvenc,
            "rgba",
            1280,
            720,
            30,
            VideoRate::Crf(23),
        );
        assert!(nvenc_crf.windows(2).any(|p| p == ["-c:v", "h264_nvenc"]));
        assert!(nvenc_crf.windows(2).any(|p| p == ["-cq", "23"]));
        assert!(nvenc_crf.windows(2).any(|p| p == ["-pix_fmt", "rgba"]));

        let nvenc_bps = linux_h264_encode_args(
            &LinuxH264Encoder::Nvenc,
            "bgra",
            1920,
            1080,
            60,
            VideoRate::Bitrate(12_000_000),
        );
        assert!(nvenc_bps.windows(2).any(|p| p == ["-b:v", "12000000"]));

        let vaapi_crf =
            linux_h264_encode_args(&vaapi_kind, "rgba", 1280, 720, 30, VideoRate::Crf(23));
        assert!(
            vaapi_crf
                .windows(2)
                .any(|p| p == ["-vaapi_device", "/dev/dri/renderD128"])
        );
        assert!(
            vaapi_crf
                .windows(2)
                .any(|p| p == ["-vf", "format=nv12,hwupload"])
        );
        assert!(vaapi_crf.windows(2).any(|p| p == ["-qp", "23"]));

        let vaapi_bps = linux_h264_encode_args(
            &vaapi_kind,
            "bgra",
            1920,
            1080,
            60,
            VideoRate::Bitrate(12_000_000),
        );
        assert!(vaapi_bps.windows(2).any(|p| p == ["-b:v", "12000000"]));

        let qsv_crf = linux_h264_encode_args(
            &LinuxH264Encoder::Qsv,
            "rgba",
            1280,
            720,
            30,
            VideoRate::Crf(23),
        );
        assert!(qsv_crf.windows(2).any(|p| p == ["-global_quality", "23"]));
        assert!(qsv_crf.windows(2).any(|p| p == ["-pix_fmt", "nv12"]));

        let qsv_bps = linux_h264_encode_args(
            &LinuxH264Encoder::Qsv,
            "bgra",
            1920,
            1080,
            60,
            VideoRate::Bitrate(12_000_000),
        );
        assert!(qsv_bps.windows(2).any(|p| p == ["-b:v", "12000000"]));

        let x264_bps = linux_h264_encode_args(
            &LinuxH264Encoder::X264,
            "bgra",
            1920,
            1080,
            60,
            VideoRate::Bitrate(12_000_000),
        );
        assert!(x264_bps.windows(2).any(|p| p == ["-c:v", "libx264"]));
        assert!(x264_bps.windows(2).any(|p| p == ["-pix_fmt", "yuv420p"]));

        for kind in [
            LinuxH264Encoder::Nvenc,
            vaapi_kind,
            LinuxH264Encoder::Qsv,
            LinuxH264Encoder::X264,
        ] {
            let probe = linux_h264_probe_args(&kind);
            assert!(probe.windows(2).any(|p| p == ["-frames:v", "1"]));
            assert!(probe.ends_with(&["-f".to_string(), "null".to_string(), "-".to_string()]));
        }
    }

    #[test]
    fn linux_probe_caches_and_guards_runtime_fallback() {
        let cache = Mutex::new(std::collections::HashMap::new());
        let ffmpeg = Path::new("/usr/bin/ffmpeg");
        let mut calls = 0_usize;

        let first = resolve_cached_linux_encoder_with(&cache, ffmpeg, |_| {
            calls += 1;
            Some(LinuxH264Encoder::Nvenc)
        });
        let second = resolve_cached_linux_encoder_with(&cache, ffmpeg, |_| {
            calls += 1;
            Some(LinuxH264Encoder::X264)
        });
        assert_eq!(first, Some(LinuxH264Encoder::Nvenc));
        assert_eq!(second, Some(LinuxH264Encoder::Nvenc));
        assert_eq!(calls, 1);

        assert!(should_fallback_to_software(
            &LinuxH264Encoder::Nvenc,
            0,
            true
        ));
        assert!(!should_fallback_to_software(
            &LinuxH264Encoder::Nvenc,
            1,
            true
        ));
        assert!(!should_fallback_to_software(
            &LinuxH264Encoder::X264,
            0,
            true
        ));
        assert!(!should_fallback_to_software(
            &LinuxH264Encoder::Nvenc,
            0,
            false
        ));
    }

    #[test]
    fn builds_fragmented_linux_recording_args_for_all_encoders() {
        let vaapi_kind = LinuxH264Encoder::Vaapi {
            device: PathBuf::from("/dev/dri/renderD128"),
        };
        for kind in [
            LinuxH264Encoder::Nvenc,
            vaapi_kind,
            LinuxH264Encoder::Qsv,
            LinuxH264Encoder::X264,
        ] {
            for rate in [VideoRate::Crf(23), VideoRate::Bitrate(8_000_000)] {
                let recording = linux_h264_recording_args(&kind, "rgba", 1280, 720, 30, rate);
                assert!(
                    recording
                        .windows(2)
                        .any(|pair| pair == ["-movflags", FRAGMENTED_MOVFLAGS]),
                    "{kind:?} {rate:?}"
                );
                assert!(
                    !recording.contains(&FASTSTART_MOVFLAGS.to_string()),
                    "{kind:?} {rate:?}"
                );
                assert_eq!(recording.last().map(String::as_str), Some("-y"));

                let export = linux_h264_encode_args(&kind, "bgra", 1280, 720, 30, rate);
                assert!(
                    export
                        .windows(2)
                        .any(|pair| pair == ["-movflags", FASTSTART_MOVFLAGS]),
                    "{kind:?} {rate:?}"
                );
            }
        }
    }

    #[test]
    fn parses_linux_multi_codec_encoders_and_decoders() {
        let encoders_output = "\
Encoders:
 V..... = Video
 ------
 V..... av1_nvenc            NVIDIA NVENC av1 encoder (codec av1)
 V....D av1_vaapi            AV1 (VAAPI) (codec av1)
 V..... av1_vulkan           AV1 (Vulkan) (codec av1)
 V..... av1_qsv              AV1 (Intel Quick Sync Video) (codec av1)
 V..... hevc_nvenc           NVIDIA NVENC hevc encoder (codec hevc)
 V....D hevc_vaapi           H.265/HEVC (VAAPI) (codec hevc)
 V..... hevc_vulkan          H.265/HEVC (Vulkan) (codec hevc)
 V..... hevc_qsv             HEVC (Intel Quick Sync Video) (codec hevc)
 V..... h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V....D h264_vaapi           H.264/AVC (VAAPI) (codec h264)
 V..... h264_vulkan          H.264/AVC (Vulkan) (codec h264)
 V..... h264_qsv             H.264/AVC (Intel Quick Sync Video) (codec h264)
 V..... libx264              libx264 H.264 / AVC (codec h264)
 A..... aac                  AAC
";
        let encoders = parse_linux_video_encoders(encoders_output);
        assert!(
            encoders.av1.nvenc && encoders.av1.vaapi && encoders.av1.vulkan && encoders.av1.qsv
        );
        assert!(!encoders.av1.x264);
        assert!(
            encoders.hevc.nvenc && encoders.hevc.vaapi && encoders.hevc.vulkan && encoders.hevc.qsv
        );
        assert!(
            encoders.h264.nvenc
                && encoders.h264.vaapi
                && encoders.h264.vulkan
                && encoders.h264.qsv
                && encoders.h264.x264
        );
        assert!(encoders.any());

        let decoders_output = "\
Decoders:
 V..... = Video
 ------
 VFS..D h264                 H.264 / AVC / MPEG-4 AVC / MPEG-2
 VFS..D hevc                 HEVC (High Efficiency Video Coding)
 V....D libdav1d             dav1d AV1 decoder by VideoLAN (codec av1)
 A..... aac                  AAC
";
        let decoders = parse_linux_video_decoders(decoders_output);
        assert!(decoders.av1);
        assert!(decoders.hevc);
        assert!(decoders.h264);

        let no_av1 = parse_linux_video_decoders(" VFS..D h264 H.264\n VFS..D hevc HEVC\n");
        assert!(!no_av1.av1);
        assert!(no_av1.hevc);
        assert!(no_av1.h264);
    }

    #[test]
    fn probes_capabilities_and_selects_auto_and_explicit_codecs() {
        let available = LinuxAvailableVideoEncoders {
            av1: LinuxCodecBackends {
                nvenc: true,
                vaapi: true,
                vulkan: false,
                qsv: false,
                x264: false,
            },
            hevc: LinuxCodecBackends {
                nvenc: false,
                vaapi: true,
                vulkan: true,
                qsv: true,
                x264: false,
            },
            h264: LinuxCodecBackends {
                nvenc: false,
                vaapi: false,
                vulkan: true,
                qsv: true,
                x264: true,
            },
        };
        let render_nodes = vec![
            PathBuf::from("/dev/dri/renderD128"),
            PathBuf::from("/dev/dri/renderD129"),
        ];
        let probed = probe_linux_video_encoders_with(available, &render_nodes, |encoder| {
            match (encoder.codec, &encoder.backend) {
                (LinuxVideoCodec::Av1, LinuxVideoBackend::Nvenc) => true,
                (LinuxVideoCodec::Hevc, LinuxVideoBackend::Vaapi { device }) => {
                    device == Path::new("/dev/dri/renderD129")
                }
                (LinuxVideoCodec::Hevc, LinuxVideoBackend::Vulkan) => true,
                (LinuxVideoCodec::H264, LinuxVideoBackend::Vulkan) => true,
                (LinuxVideoCodec::H264, LinuxVideoBackend::Qsv) => true,
                _ => false,
            }
        });

        let decoders_without_av1 = LinuxAvailableVideoDecoders {
            av1: false,
            hevc: true,
            h264: true,
        };
        let caps = capabilities_from_linux_probe(&probed, decoders_without_av1);
        assert_eq!(caps.len(), 6);
        assert_eq!(caps[0].codec, "av1");
        assert_eq!(caps[0].backend, "nvenc");
        assert!(caps[0].hardware);
        assert!(!caps[0].can_decode_locally);
        assert_eq!(caps[1].codec, "hevc");
        assert_eq!(caps[1].backend, "vaapi");
        assert!(caps[1].can_decode_locally);
        assert_eq!(caps[5].codec, "h264");
        assert_eq!(caps[5].backend, "libx264");
        assert!(!caps[5].hardware);

        let auto_without_av1_decode =
            select_linux_video_encoder(&probed, decoders_without_av1, "auto").expect("auto hevc");
        assert_eq!(auto_without_av1_decode.label(), "hevc_vaapi");

        let decoders_all = LinuxAvailableVideoDecoders {
            av1: true,
            hevc: true,
            h264: true,
        };
        let auto_with_av1 =
            select_linux_video_encoder(&probed, decoders_all, "auto").expect("auto av1");
        assert_eq!(auto_with_av1.label(), "av1_nvenc");

        let decoders_h264_only = LinuxAvailableVideoDecoders {
            av1: false,
            hevc: false,
            h264: true,
        };
        let auto_h264 =
            select_linux_video_encoder(&probed, decoders_h264_only, "auto").expect("auto h264");
        assert_eq!(auto_h264.label(), "h264_vulkan");

        let explicit_av1 =
            select_linux_video_encoder(&probed, decoders_without_av1, "av1").expect("explicit av1");
        assert_eq!(explicit_av1.label(), "av1_nvenc");

        let explicit_h264 =
            select_linux_video_encoder(&probed, decoders_all, "h264").expect("explicit h264");
        assert_eq!(explicit_h264.label(), "h264_vulkan");

        assert_eq!(
            select_linux_video_encoder(&probed, decoders_all, "prores"),
            None
        );

        let sw_only = vec![LinuxVideoEncoder {
            codec: LinuxVideoCodec::H264,
            backend: LinuxVideoBackend::X264,
        }];
        let fallback = select_linux_video_encoder(&sw_only, decoders_all, "auto").expect("x264");
        assert_eq!(fallback.label(), "libx264");
        assert!(!fallback.is_hardware());
        assert_eq!(
            select_linux_video_encoder(&sw_only, decoders_all, "hevc"),
            None
        );
    }

    #[test]
    fn builds_multi_codec_scaling_tag_and_container_recording_args() {
        let hevc_vaapi = LinuxVideoEncoder {
            codec: LinuxVideoCodec::Hevc,
            backend: LinuxVideoBackend::Vaapi {
                device: PathBuf::from("/dev/dri/renderD128"),
            },
        };
        let scaled_hevc_mp4 = linux_recording_video_args(
            &hevc_vaapi,
            "rgba",
            2560,
            1440,
            1920,
            1080,
            60,
            VideoRate::Bitrate(18_000_000),
            "mp4",
            true,
        );
        assert!(
            scaled_hevc_mp4
                .windows(2)
                .any(|p| p == ["-vf", "format=nv12,hwupload,scale_vaapi=w=1920:h=1080"])
        );
        assert!(
            scaled_hevc_mp4
                .windows(2)
                .any(|p| p == ["-c:v", "hevc_vaapi"])
        );
        assert!(scaled_hevc_mp4.windows(2).any(|p| p == ["-tag:v", "hvc1"]));
        assert!(
            scaled_hevc_mp4
                .windows(2)
                .any(|p| p == ["-movflags", FRAGMENTED_MOVFLAGS])
        );
        assert!(!scaled_hevc_mp4.contains(&"matroska".to_string()));

        let hevc_mkv = linux_recording_video_args(
            &hevc_vaapi,
            "rgba",
            1920,
            1080,
            1920,
            1080,
            60,
            VideoRate::Crf(23),
            "mkv",
            true,
        );
        assert!(
            hevc_mkv
                .windows(2)
                .any(|p| p == ["-vf", "format=nv12,hwupload"])
        );
        assert!(hevc_mkv.windows(2).any(|p| p == ["-f", "matroska"]));
        assert!(!hevc_mkv.contains(&"-tag:v".to_string()));
        assert!(!hevc_mkv.contains(&"-movflags".to_string()));

        let av1_nvenc = LinuxVideoEncoder {
            codec: LinuxVideoCodec::Av1,
            backend: LinuxVideoBackend::Nvenc,
        };
        let scaled_av1 = linux_recording_video_args(
            &av1_nvenc,
            "rgba",
            3840,
            2160,
            1920,
            1080,
            60,
            VideoRate::Crf(28),
            "mp4",
            false,
        );
        assert!(
            scaled_av1
                .windows(2)
                .any(|p| p == ["-vf", "scale=1920:1080"])
        );
        assert!(scaled_av1.windows(2).any(|p| p == ["-c:v", "av1_nvenc"]));
        assert!(
            scaled_av1
                .windows(2)
                .any(|p| p == ["-movflags", FASTSTART_MOVFLAGS])
        );
        assert!(!scaled_av1.contains(&"-tag:v".to_string()));

        let h264_vulkan = LinuxVideoEncoder {
            codec: LinuxVideoCodec::H264,
            backend: LinuxVideoBackend::Vulkan,
        };
        let scaled_vulkan = linux_recording_video_args(
            &h264_vulkan,
            "rgba",
            2560,
            1440,
            1280,
            720,
            30,
            VideoRate::Crf(24),
            "mkv",
            false,
        );
        assert!(
            scaled_vulkan
                .windows(2)
                .any(|p| p == ["-init_hw_device", "vulkan=vk"])
        );
        assert!(
            scaled_vulkan
                .windows(2)
                .any(|p| p == ["-filter_hw_device", "vk"])
        );
        assert!(
            scaled_vulkan
                .windows(2)
                .any(|p| p == ["-vf", "scale=1280:720,format=nv12,hwupload"])
        );
        assert!(
            scaled_vulkan
                .windows(2)
                .any(|p| p == ["-c:v", "h264_vulkan"])
        );
        assert!(scaled_vulkan.windows(2).any(|p| p == ["-qp", "24"]));
        assert!(scaled_vulkan.windows(2).any(|p| p == ["-f", "matroska"]));

        let vulkan_probe = linux_video_probe_args(&h264_vulkan);
        assert!(
            vulkan_probe
                .windows(2)
                .any(|p| p == ["-init_hw_device", "vulkan=vk"])
        );
        assert!(
            vulkan_probe
                .windows(2)
                .any(|p| p == ["-c:v", "h264_vulkan"])
        );
    }

    #[test]
    fn linux_video_probe_caches_per_binary() {
        let cache = Mutex::new(std::collections::HashMap::new());
        let binary = Path::new("/usr/bin/ffmpeg-multi");
        let mut calls = 0_usize;
        let expected = LinuxVideoProbeEntry {
            encoders: vec![LinuxVideoEncoder {
                codec: LinuxVideoCodec::Hevc,
                backend: LinuxVideoBackend::Nvenc,
            }],
            decoders: LinuxAvailableVideoDecoders {
                av1: false,
                hevc: true,
                h264: true,
            },
        };

        let first = resolve_cached_linux_video_probe_with(&cache, binary, |_| {
            calls += 1;
            expected.clone()
        });
        let second = resolve_cached_linux_video_probe_with(&cache, binary, |_| {
            calls += 1;
            LinuxVideoProbeEntry::default()
        });
        assert_eq!(first, expected);
        assert_eq!(second, expected);
        assert_eq!(calls, 1);
    }

    #[cfg(unix)]
    #[test]
    fn probes_and_resolves_fake_linux_ffmpeg_binary_with_cache() {
        use std::os::unix::fs::PermissionsExt;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "poratake-ffmpeg-multi-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let count_file = dir.join("invocations");
        let script = dir.join("fake-ffmpeg");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho x >> \"{}\"\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"-encoders\" ]; then\n    echo \" V..... hevc_nvenc NVIDIA\"\n    echo \" V..... libx264 x264\"\n    exit 0\n  fi\n  if [ \"$arg\" = \"-decoders\" ]; then\n    echo \" VFS..D hevc HEVC\"\n    echo \" VFS..D h264 H264\"\n    exit 0\n  fi\ndone\ncat >/dev/null\nexit 0\n",
                count_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let caps = probe_linux_video_capabilities(&script);
        assert_eq!(caps.len(), 2);
        assert_eq!(caps[0].codec, "hevc");
        assert_eq!(caps[0].backend, "nvenc");
        assert!(caps[0].hardware);
        assert!(caps[0].can_decode_locally);
        assert_eq!(caps[1].codec, "h264");
        assert_eq!(caps[1].backend, "libx264");

        let count_after_first = std::fs::read_to_string(&count_file)
            .unwrap()
            .lines()
            .count();
        let resolved = resolve_linux_video_encoder(&script, "auto").expect("resolved hevc");
        assert_eq!(resolved.label(), "hevc_nvenc");
        let count_after_second = std::fs::read_to_string(&count_file)
            .unwrap()
            .lines()
            .count();
        assert_eq!(count_after_first, count_after_second);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_fmp4_replay_args_for_vaapi_nvenc_software_audio_and_scaling() {
        let vaapi_args = build_fmp4_replay_args(&ReplayEncoderArgs {
            encoder: LinuxVideoEncoder {
                codec: LinuxVideoCodec::Hevc,
                backend: LinuxVideoBackend::Vaapi {
                    device: PathBuf::from("/dev/dri/renderD128"),
                },
            },
            pixel_format: "rgba".into(),
            src_width: 2560,
            src_height: 1440,
            out_width: 1920,
            out_height: 1080,
            fps: 60,
            rate: VideoRate::Bitrate(16_000_000),
            gop_seconds: DEFAULT_REPLAY_GOP_SECONDS,
            audio_pipe: None,
        });
        assert!(
            vaapi_args
                .windows(2)
                .any(|p| p == ["-vaapi_device", "/dev/dri/renderD128"])
        );
        assert!(
            vaapi_args
                .windows(2)
                .any(|p| p == ["-vf", "format=nv12,hwupload,scale_vaapi=w=1920:h=1080"])
        );
        assert!(vaapi_args.windows(2).any(|p| p == ["-c:v", "hevc_vaapi"]));
        assert!(vaapi_args.windows(2).any(|p| p == ["-tag:v", "hvc1"]));
        assert!(vaapi_args.windows(2).any(|p| p == ["-g", "120"]));
        assert!(vaapi_args.windows(2).any(|p| p == ["-keyint_min", "120"]));
        assert!(vaapi_args.windows(2).any(|p| p == ["-bf", "0"]));
        assert!(
            vaapi_args
                .windows(2)
                .any(|p| p == ["-force_key_frames", "expr:gte(t,n_forced*2)"])
        );
        assert!(!vaapi_args.contains(&"-c:a".to_string()));
        assert!(vaapi_args.ends_with(&[
            "-movflags".to_string(),
            REPLAY_FRAGMENTED_MOVFLAGS.to_string(),
            "-f".to_string(),
            "mp4".to_string(),
            "pipe:1".to_string(),
        ]));

        let nvenc_args = build_fmp4_replay_args(&ReplayEncoderArgs {
            encoder: LinuxVideoEncoder {
                codec: LinuxVideoCodec::H264,
                backend: LinuxVideoBackend::Nvenc,
            },
            pixel_format: "bgra".into(),
            src_width: 3840,
            src_height: 2160,
            out_width: 1920,
            out_height: 1080,
            fps: 30,
            rate: VideoRate::Crf(22),
            gop_seconds: DEFAULT_REPLAY_GOP_SECONDS,
            audio_pipe: Some(ReplayAudioPipe::pcm_s16le("/tmp/replay-audio.pcm")),
        });
        assert!(
            nvenc_args
                .windows(2)
                .any(|p| p == ["-i", "/tmp/replay-audio.pcm"])
        );
        assert!(nvenc_args.windows(2).any(|p| p == ["-map", "0:v"]));
        assert!(nvenc_args.windows(2).any(|p| p == ["-map", "1:a"]));
        assert!(
            nvenc_args
                .windows(2)
                .any(|p| p == ["-vf", "scale=1920:1080"])
        );
        assert!(nvenc_args.windows(2).any(|p| p == ["-c:v", "h264_nvenc"]));
        assert!(nvenc_args.windows(2).any(|p| p == ["-g", "60"]));
        assert!(nvenc_args.windows(2).any(|p| p == ["-keyint_min", "60"]));
        assert!(nvenc_args.windows(2).any(|p| p == ["-c:a", "aac"]));
        assert!(nvenc_args.windows(2).any(|p| p == ["-b:a", "192k"]));
        assert!(nvenc_args.ends_with(&[
            "-movflags".to_string(),
            REPLAY_FRAGMENTED_MOVFLAGS.to_string(),
            "-f".to_string(),
            "mp4".to_string(),
            "pipe:1".to_string(),
        ]));

        let sw_args = build_fmp4_replay_args(&ReplayEncoderArgs {
            encoder: LinuxVideoEncoder {
                codec: LinuxVideoCodec::H264,
                backend: LinuxVideoBackend::X264,
            },
            pixel_format: "rgba".into(),
            src_width: 1920,
            src_height: 1080,
            out_width: 1920,
            out_height: 1080,
            fps: 60,
            rate: VideoRate::Crf(23),
            gop_seconds: DEFAULT_REPLAY_GOP_SECONDS,
            audio_pipe: None,
        });
        assert!(!sw_args.contains(&"-vf".to_string()));
        assert!(sw_args.windows(2).any(|p| p == ["-c:v", "libx264"]));
        assert!(sw_args.windows(2).any(|p| p == ["-crf", "23"]));
        assert!(sw_args.windows(2).any(|p| p == ["-g", "120"]));
        assert!(sw_args.windows(2).any(|p| p == ["-bf", "0"]));
        assert!(
            sw_args
                .windows(2)
                .any(|p| p == ["-force_key_frames", "expr:gte(t,n_forced*2)"])
        );
        assert!(sw_args.ends_with(&[
            "-movflags".to_string(),
            REPLAY_FRAGMENTED_MOVFLAGS.to_string(),
            "-f".to_string(),
            "mp4".to_string(),
            "pipe:1".to_string(),
        ]));
    }

    #[test]
    fn encode_args_disable_b_frames_once() {
        let count_bf = |args: &[String]| args.windows(2).filter(|p| *p == ["-bf", "0"]).count();
        assert_eq!(count_bf(&h264_encode_args(VideoRate::Crf(23))), 1);
        for backend in [
            LinuxVideoBackend::Nvenc,
            LinuxVideoBackend::Vaapi {
                device: PathBuf::from("/dev/dri/renderD128"),
            },
            LinuxVideoBackend::Vulkan,
            LinuxVideoBackend::Qsv,
            LinuxVideoBackend::X264,
        ] {
            let encoder = LinuxVideoEncoder {
                codec: LinuxVideoCodec::H264,
                backend,
            };
            let recording = linux_recording_video_args(
                &encoder,
                "rgba",
                1280,
                720,
                1280,
                720,
                30,
                VideoRate::Crf(23),
                "mp4",
                true,
            );
            assert_eq!(count_bf(&recording), 1, "{encoder:?}");
            let replay = build_fmp4_replay_args(&ReplayEncoderArgs {
                encoder,
                pixel_format: "rgba".into(),
                src_width: 1280,
                src_height: 720,
                out_width: 1280,
                out_height: 720,
                fps: 30,
                rate: VideoRate::Crf(23),
                gop_seconds: DEFAULT_REPLAY_GOP_SECONDS,
                audio_pipe: None,
            });
            assert_eq!(count_bf(&replay), 1);
        }
    }

    #[test]
    fn resolve_h264_candidates_checks_override_without_path() {
        let expected = Path::new("/custom/ffmpeg");
        let resolved = resolve_h264_candidates(Some(expected.as_os_str()), None, |candidate| {
            candidate == expected
        });
        assert_eq!(resolved.as_deref(), Some(expected));
    }
}
