use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use image::RgbaImage;
use poratake_daemon_common::ffmpeg;
use poratake_daemon_common::router::Reply;

pub const MAX_CATCHUP_REPEATS: u64 = 5;

pub enum RepeatOutcome {
    Continue,
    Interrupted,
    Closed,
    WriteFailed,
}

pub fn missed_frame_slots(behind: Duration, frame_interval: Duration) -> u64 {
    let interval_nanos = frame_interval.as_nanos();
    if interval_nanos == 0 {
        return 0;
    }
    (behind.as_nanos() / interval_nanos) as u64
}

pub fn emit_repeat_frames(
    repeats: u64,
    frame: &RgbaImage,
    stdin: &Mutex<Option<ChildStdin>>,
    should_interrupt: impl Fn() -> bool,
    on_frame_written: impl Fn(),
) -> RepeatOutcome {
    for _ in 0..repeats {
        if should_interrupt() {
            return RepeatOutcome::Interrupted;
        }
        let wrote = {
            let mut pipe_guard = stdin
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match pipe_guard.as_mut() {
                Some(pipe) => std::io::Write::write_all(pipe, frame.as_raw()).is_ok(),
                None => return RepeatOutcome::Closed,
            }
        };
        if !wrote {
            return RepeatOutcome::WriteFailed;
        }
        on_frame_written();
    }
    RepeatOutcome::Continue
}

pub fn resolve_container(requested: Option<&str>, output_path: &Path) -> &'static str {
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

pub fn resolve_video_rate(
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

pub fn x264_encoder() -> ffmpeg::LinuxVideoEncoder {
    ffmpeg::LinuxVideoEncoder {
        codec: ffmpeg::LinuxVideoCodec::H264,
        backend: ffmpeg::LinuxVideoBackend::X264,
    }
}

pub fn should_fallback_video_to_software(
    encoder: &ffmpeg::LinuxVideoEncoder,
    frames_written: u64,
    x264_available: bool,
) -> bool {
    x264_available && frames_written == 0 && encoder.is_hardware()
}

pub fn resolve_recording_encoder(
    binary: &Path,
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

pub fn spawn_ffmpeg_piped(
    binary: &Path,
    args: &[String],
    output_path: Option<&Path>,
    capture_stdout: bool,
    log_prefix: &'static str,
) -> Option<(Child, ChildStdin, Option<ChildStdout>)> {
    let mut command = Command::new(binary);
    command.args(args);
    if let Some(path) = output_path {
        command.arg(path);
    }
    command
        .stdin(Stdio::piped())
        .stdout(if capture_stdout {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped());

    let mut child = crate::child_lifetime::spawn_with_daemon_lifetime(command).ok()?;
    let stdin = child.stdin.take()?;
    let stdout = if capture_stdout {
        Some(child.stdout.take()?)
    } else {
        None
    };
    let stderr = child.stderr.take()?;
    ffmpeg::spawn_stderr_tail(stderr, move |line| {
        eprintln!("[{log_prefix}] ffmpeg: {line}")
    });
    Some((child, stdin, stdout))
}

pub fn spawn_ffmpeg_stdin_shared(
    binary: &Path,
    args: &[String],
    output_path: &Path,
    log_prefix: &'static str,
) -> Option<(Child, Arc<Mutex<Option<ChildStdin>>>)> {
    let (child, stdin, _) = spawn_ffmpeg_piped(binary, args, Some(output_path), false, log_prefix)?;
    Some((child, Arc::new(Mutex::new(Some(stdin)))))
}

pub fn reply_error(code: &str, message: &str) -> Reply {
    Reply::Now(Err((code.to_string(), message.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn resolve_container_prefers_request_then_extension() {
        assert_eq!(resolve_container(Some("mkv"), Path::new("out.mp4")), "mkv");
        assert_eq!(resolve_container(Some("mov"), Path::new("out.mp4")), "mov");
        assert_eq!(resolve_container(Some("webm"), Path::new("out.mkv")), "mp4");
        assert_eq!(resolve_container(None, Path::new("clip.MKV")), "mkv");
        assert_eq!(resolve_container(None, Path::new("clip.Mov")), "mov");
        assert_eq!(resolve_container(None, Path::new("clip.bin")), "mp4");
    }

    #[test]
    fn resolve_video_rate_prioritizes_cq_over_bitrate() {
        assert!(matches!(
            resolve_video_rate(Some("cq"), Some(5000), Some(18)),
            ffmpeg::VideoRate::Crf(18)
        ));
        assert!(matches!(
            resolve_video_rate(Some("cbr"), Some(4000), Some(18)),
            ffmpeg::VideoRate::Bitrate(4_000_000)
        ));
        assert!(matches!(
            resolve_video_rate(None, None, None),
            ffmpeg::VideoRate::Crf(23)
        ));
    }

    #[test]
    fn emit_repeat_frames_handles_interrupt_and_closed_pipe() {
        let frame = RgbaImage::new(2, 2);
        let stdin = Mutex::new(None);
        let count = AtomicU64::new(0);
        assert!(matches!(
            emit_repeat_frames(
                2,
                &frame,
                &stdin,
                || true,
                || {
                    count.fetch_add(1, Ordering::Relaxed);
                }
            ),
            RepeatOutcome::Interrupted
        ));
        assert!(matches!(
            emit_repeat_frames(
                2,
                &frame,
                &stdin,
                || false,
                || {
                    count.fetch_add(1, Ordering::Relaxed);
                }
            ),
            RepeatOutcome::Closed
        ));
        assert!(matches!(
            emit_repeat_frames(
                0,
                &frame,
                &stdin,
                || true,
                || {
                    count.fetch_add(1, Ordering::Relaxed);
                }
            ),
            RepeatOutcome::Continue
        ));
        assert_eq!(count.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn spawn_ffmpeg_piped_returns_none_for_missing_binary() {
        assert!(
            spawn_ffmpeg_piped(
                Path::new("/nonexistent/poratake-ffmpeg"),
                &[],
                None,
                false,
                "test"
            )
            .is_none()
        );
    }
}
