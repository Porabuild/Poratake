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

use std::ffi::OsString;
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
#[cfg(target_os = "linux")]
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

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
pub fn parse_linux_h264_encoders(stdout: &str) -> LinuxAvailableEncoders {
    let mut available = LinuxAvailableEncoders::default();
    for line in stdout.lines() {
        let mut tokens = line.split_whitespace();
        let (Some(flags), Some(name)) = (tokens.next(), tokens.next()) else {
            continue;
        };
        if flags.len() != 6 || !flags.starts_with('V') {
            continue;
        }
        match name {
            "h264_nvenc" => available.nvenc = true,
            "h264_vaapi" => available.vaapi = true,
            "h264_qsv" => available.qsv = true,
            "libx264" => available.x264 = true,
            _ => {}
        }
    }
    available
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
fn append_linux_video_pipeline_args(
    args: &mut Vec<String>,
    kind: &LinuxH264Encoder,
    pixel_format: &str,
    width: u32,
    height: u32,
    frame_rate: u32,
) {
    if let LinuxH264Encoder::Vaapi { device } = kind {
        args.push("-vaapi_device".into());
        args.push(device.to_string_lossy().into_owned());
    }
    args.extend(raw_video_input_args(
        pixel_format,
        width,
        height,
        frame_rate,
    ));
}

#[cfg(any(target_os = "linux", test))]
fn linux_h264_args_with_movflags(
    kind: &LinuxH264Encoder,
    pixel_format: &str,
    width: u32,
    height: u32,
    frame_rate: u32,
    rate: VideoRate,
    movflags: &str,
) -> Vec<String> {
    let mut args = quiet_args();
    append_linux_video_pipeline_args(&mut args, kind, pixel_format, width, height, frame_rate);
    match kind {
        LinuxH264Encoder::Nvenc => {
            args.extend([
                "-c:v".into(),
                "h264_nvenc".into(),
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
            args.extend([
                "-pix_fmt".into(),
                "yuv420p".into(),
                "-movflags".into(),
                movflags.into(),
            ]);
        }
        LinuxH264Encoder::Vaapi { .. } => {
            args.extend([
                "-vf".into(),
                "format=nv12,hwupload".into(),
                "-c:v".into(),
                "h264_vaapi".into(),
            ]);
            match rate {
                VideoRate::Crf(qp) => args.extend(["-qp".into(), qp.to_string()]),
                VideoRate::Bitrate(bps) => args.extend(["-b:v".into(), bps.to_string()]),
            }
            args.extend(["-movflags".into(), movflags.into()]);
        }
        LinuxH264Encoder::Qsv => {
            args.extend([
                "-c:v".into(),
                "h264_qsv".into(),
                "-preset".into(),
                "veryfast".into(),
            ]);
            match rate {
                VideoRate::Crf(q) => args.extend(["-global_quality".into(), q.to_string()]),
                VideoRate::Bitrate(bps) => args.extend(["-b:v".into(), bps.to_string()]),
            }
            args.extend([
                "-pix_fmt".into(),
                "nv12".into(),
                "-movflags".into(),
                movflags.into(),
            ]);
        }
        LinuxH264Encoder::X264 => args.extend(h264_encode_args_with_movflags(rate, movflags)),
    }
    args.push("-y".into());
    args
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
    linux_h264_args_with_movflags(
        kind,
        pixel_format,
        width,
        height,
        frame_rate,
        rate,
        FASTSTART_MOVFLAGS,
    )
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
    linux_h264_args_with_movflags(
        kind,
        pixel_format,
        width,
        height,
        frame_rate,
        rate,
        FRAGMENTED_MOVFLAGS,
    )
}

#[cfg(any(target_os = "linux", test))]
pub fn linux_h264_probe_args(kind: &LinuxH264Encoder) -> Vec<String> {
    let mut args = quiet_args();
    append_linux_video_pipeline_args(
        &mut args,
        kind,
        "bgra",
        PROBE_FRAME_SIZE,
        PROBE_FRAME_SIZE,
        25,
    );
    args.extend(["-frames:v".into(), "1".into()]);
    match kind {
        LinuxH264Encoder::Nvenc => args.extend([
            "-c:v".into(),
            "h264_nvenc".into(),
            "-preset".into(),
            "p4".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ]),
        LinuxH264Encoder::Vaapi { .. } => args.extend([
            "-vf".into(),
            "format=nv12,hwupload".into(),
            "-c:v".into(),
            "h264_vaapi".into(),
        ]),
        LinuxH264Encoder::Qsv => args.extend([
            "-c:v".into(),
            "h264_qsv".into(),
            "-preset".into(),
            "veryfast".into(),
            "-pix_fmt".into(),
            "nv12".into(),
        ]),
        LinuxH264Encoder::X264 => args.extend([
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

#[cfg(target_os = "linux")]
fn linux_encoder_cache() -> &'static Mutex<std::collections::HashMap<PathBuf, LinuxH264Encoder>> {
    static CACHE: std::sync::OnceLock<Mutex<std::collections::HashMap<PathBuf, LinuxH264Encoder>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

#[cfg(target_os = "linux")]
pub fn query_linux_h264_encoders(binary: &Path) -> LinuxAvailableEncoders {
    let Ok(output) = Command::new(binary)
        .args(["-hide_banner", "-encoders"])
        .output()
    else {
        return LinuxAvailableEncoders::default();
    };
    if !output.status.success() {
        return LinuxAvailableEncoders::default();
    }
    parse_linux_h264_encoders(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(target_os = "linux")]
fn probe_linux_hardware_encoder(binary: &Path, kind: &LinuxH264Encoder) -> bool {
    use std::io::Write;
    use std::process::Stdio;

    let Ok(mut child) = Command::new(binary)
        .args(linux_h264_probe_args(kind))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let frame = vec![0_u8; (PROBE_FRAME_SIZE * PROBE_FRAME_SIZE * 4) as usize];
        let _ = stdin.write_all(&frame);
    }
    wait_for_exit(&mut child, PROBE_TIMEOUT)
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
pub fn resolve_h264() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = std::env::var_os("PORATAKE_FFMPEG_PATH") {
        candidates.push(PathBuf::from(path));
    }
    let path_var = std::env::var_os("PATH")?;
    candidates
        .extend(std::env::split_paths(&path_var).map(|directory| directory.join(BINARY_NAME)));
    candidates
        .into_iter()
        .find(|candidate| candidate.is_file() && supports_h264(candidate))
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
        let override_path = std::env::temp_dir().join("poratake-ffmpeg-override-check");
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
}
