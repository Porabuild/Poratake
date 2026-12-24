use image::RgbaImage;
use poratake_daemon_common::contract::RECORDING_TARGET_CLOSED;
use poratake_daemon_common::ffmpeg;
use poratake_daemon_common::protocol::send_event;
use serde_json::json;
use std::io::Write;
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::capture::X11WindowClosed;
use crate::recording_input::{CursorTimeline, InputRecorder};
use crate::video_pipeline::{
    MAX_CATCHUP_REPEATS, RepeatOutcome, emit_repeat_frames, missed_frame_slots, x264_encoder,
};

use super::ffmpeg::{FfmpegRecordingConfig, spawn_ffmpeg_with_encoder};
use super::{MAX_CONSECUTIVE_GRAB_FAILURES, STATE_PAUSED};

pub(super) enum RecorderInput {
    X11(InputRecorder),
    Wayland(Arc<CursorTimeline>),
}

impl RecorderInput {
    pub(super) fn sync_origin(&self) {
        match self {
            Self::X11(input) => input.sync_origin(),
            Self::Wayland(timeline) => timeline.sync_origin(),
        }
    }

    pub(super) fn pause(&self) {
        match self {
            Self::X11(input) => input.pause(),
            Self::Wayland(timeline) => timeline.pause(),
        }
    }

    pub(super) fn resume(&self) {
        match self {
            Self::X11(input) => input.resume(),
            Self::Wayland(timeline) => timeline.resume(),
        }
    }

    pub(super) fn shutdown(&mut self) {
        if let Self::X11(input) = self {
            input.shutdown();
        }
    }

    pub(super) fn finish(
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

pub(super) struct PumpControl {
    pub(super) state: AtomicU8,
    pub(super) stop: AtomicBool,
    pub(super) frames: AtomicU64,
    pub(super) failures: AtomicU32,
    /// Handed to the `start` completion thread when the first frame lands.
    pub(super) first_frame: Mutex<Option<Sender<()>>>,
    /// Handed back when the pump thread exits, so `stop` can bound its join.
    pub(super) done: Mutex<Option<Sender<()>>>,
    pub(super) pace: Mutex<Instant>,
    pub(super) pace_changed: Condvar,
}

pub(super) fn signal_pump_stop(control: &PumpControl) {
    control.stop.store(true, Ordering::SeqCst);
    control.pace_changed.notify_all();
}

pub(super) struct SoftwareFallback {
    pub(super) binary: std::path::PathBuf,
    pub(super) config: FfmpegRecordingConfig,
    pub(super) output_path: std::path::PathBuf,
    pub(super) child: Arc<Mutex<Child>>,
    pub(super) active_codec: Arc<Mutex<ffmpeg::LinuxVideoCodec>>,
    pub(super) failed_label: &'static str,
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

/// Drives one recording session's frame pump: grabs a frame, feeds it to the
/// encoder pipe, and paces or pauses on the shared control state. Runs on the
/// session-setup thread until stop or a fatal error closes the pipe.
pub(super) fn run_pump(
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
            match emit_repeat_frames(
                missed_repeats,
                prev,
                &stdin,
                || {
                    control.stop.load(Ordering::SeqCst)
                        || control.state.load(Ordering::SeqCst) == STATE_PAUSED
                },
                || {
                    control.frames.fetch_add(1, Ordering::SeqCst);
                    *control.pace.lock().unwrap() += frame_interval;
                },
            ) {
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
