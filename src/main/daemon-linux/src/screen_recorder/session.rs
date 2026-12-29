use poratake_daemon_common::ffmpeg;
use poratake_daemon_common::protocol::{respond_error, respond_success, send_event};
use serde_json::json;
use std::process::{Child, ChildStdin};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::camera_source::CameraHub;
use crate::pipewire_audio::{AUDIO_SAMPLE_RATE, DirectAudioPipeline};
use crate::recording_tracks::{Track, TrackKind, signal_child, spawn_track};

use super::pump::{PumpControl, RecorderInput, signal_pump_stop};
use super::{
    FINALIZE_TIMEOUT, PUMP_EXIT_TIMEOUT, STATE_PAUSED, clear_setup_pending, elapsed_seconds,
};

pub(super) struct ActiveRecording {
    pub(super) control: Arc<PumpControl>,
    pub(super) child: Arc<Mutex<Child>>,
    /// Shared with the pump thread: `stop` closes the pipe so the pump's next
    /// write fails, and a fatally broken pump closes it so FFmpeg finalizes.
    pub(super) stdin: Arc<Mutex<Option<ChildStdin>>>,
    pub(super) output_path: std::path::PathBuf,
    pub(super) ffmpeg_binary: std::path::PathBuf,
    pub(super) frame_rate: u32,
    pub(super) generation: u64,
    /// Signalled when the pump — which runs on the session-setup thread —
    /// exits, letting `stop` bound its wait.
    pub(super) pump_done: Option<Receiver<()>>,
    pub(super) tracks: Vec<Track>,
    pub(super) input: Option<RecorderInput>,
    pub(super) codec: Arc<Mutex<ffmpeg::LinuxVideoCodec>>,
    pub(super) container: &'static str,
    pub(super) is_direct: bool,
    pub(super) mux_audio: bool,
    pub(super) camera_device: Option<String>,
    pub(super) direct_audio: Option<DirectAudioPipeline>,
    pub(super) has_pulse_muxed_audio: bool,
}

impl ActiveRecording {
    pub(super) fn is_paused(&self) -> bool {
        self.control.state.load(Ordering::SeqCst) == STATE_PAUSED
    }

    pub(super) fn output_directory(&self) -> std::path::PathBuf {
        self.output_path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| std::path::PathBuf::from("."))
    }

    fn elapsed_audio_frames(&self) -> u64 {
        (elapsed_seconds(self) * f64::from(AUDIO_SAMPLE_RATE)).round() as u64
    }

    pub(super) fn apply_system_audio(
        &mut self,
        enabled: bool,
    ) -> Result<(), (&'static str, String)> {
        if let Some(direct) = self.direct_audio.as_mut() {
            return direct
                .set_system_audio(enabled)
                .map_err(|error| ("CAPTURE_ERROR", error));
        }
        if self.mux_audio {
            return Err((
                "INVALID_STATE",
                "System audio cannot be changed for this recording".into(),
            ));
        }
        if let Some(track) = self
            .tracks
            .iter_mut()
            .find(|track| track.kind == TrackKind::System)
        {
            track.set_muted(!enabled);
            return Ok(());
        }
        if !enabled {
            return Ok(());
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
        Ok(())
    }

    pub(super) fn apply_microphone(
        &mut self,
        enabled: bool,
        device_id: Option<&str>,
    ) -> Result<(), (&'static str, String)> {
        if let Some(direct) = self.direct_audio.as_mut() {
            return direct
                .set_microphone(enabled, device_id)
                .map_err(|error| ("CAPTURE_ERROR", error));
        }
        if self.mux_audio {
            return Err((
                "INVALID_STATE",
                "Microphone cannot be changed for this recording".into(),
            ));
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
            return Ok(());
        }
        if !enabled {
            return Ok(());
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
        Ok(())
    }

    pub(super) fn apply_camera(&mut self, enabled: bool, camera_hub: &CameraHub) {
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

pub(super) fn finalize_stop(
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

pub(super) fn cleanup_failed_start(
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

pub(super) fn spawn_failed_start_cleanup(
    active: ActiveRecording,
    setup_pending: Arc<Mutex<Option<u64>>>,
    pump_timeout: Duration,
) {
    std::thread::spawn(move || cleanup_failed_start(active, setup_pending, pump_timeout));
}

pub(super) fn release_setup_when_pump_stops(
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

pub(super) fn finish_pump_and_encoder(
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

pub(super) struct StopSummary {
    pub(super) output_path: String,
    pub(super) cursor_path: Option<std::path::PathBuf>,
    pub(super) camera_path: Option<String>,
    pub(super) keys_path: Option<std::path::PathBuf>,
    pub(super) system_audio_path: Option<String>,
    pub(super) mic_audio_path: Option<String>,
    pub(super) duration: f64,
    pub(super) codec: &'static str,
    pub(super) container: &'static str,
    pub(super) file_size_bytes: u64,
}

pub(super) fn stop_reply_payload(summary: &StopSummary) -> serde_json::Value {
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

pub(super) fn stop_event_payload(summary: &StopSummary) -> serde_json::Value {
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
