//! Side tracks for X11 screen recording, mirroring the Windows daemon's
//! recorder output: AAC audio files (`system.m4a` / `mic.m4a`, 48 kHz stereo,
//! 192 kbps) and a camera picture-in-picture H.264 file (`camera.mov`), each
//! beside the main video.
//!
//! Audio sources come from the PulseAudio compatibility API (which PipeWire
//! exposes on modern desktops): the default sink's `.monitor` capture carries
//! the desktop mix, and the default (or requested) source carries the
//! microphone. The camera comes from a V4L2 device. Each track is its own
//! FFmpeg process, so a failing track never takes the video down; pausing
//! suspends the process with SIGSTOP so the track skips the same span the
//! frame-indexed video skips, and stopping sends SIGTERM so FFmpeg writes the
//! container trailer.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use poratake_daemon_common::ffmpeg;

use crate::camera_source::{CameraHub, CameraTrackHandle};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u32 = 2;
const BIT_RATE: u32 = 192_000;
const SYSTEM_AUDIO_FILE: &str = "system.m4a";
const MICROPHONE_AUDIO_FILE: &str = "mic.m4a";
const CAMERA_FILE: &str = "camera.mov";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TrackKind {
    System,
    Microphone,
    Camera,
}

impl TrackKind {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::System => "system audio",
            Self::Microphone => "microphone",
            Self::Camera => "camera",
        }
    }

    pub(super) fn file_name(self) -> &'static str {
        match self {
            Self::System => SYSTEM_AUDIO_FILE,
            Self::Microphone => MICROPHONE_AUDIO_FILE,
            Self::Camera => CAMERA_FILE,
        }
    }
}

enum TrackBackend {
    Process(Child),
    Camera(CameraTrackHandle),
}

pub(super) struct Track {
    pub kind: TrackKind,
    pub path: PathBuf,
    backend: TrackBackend,
}

impl Track {
    #[cfg(test)]
    pub(super) fn for_test(kind: TrackKind, path: PathBuf, child: Child) -> Self {
        Self {
            kind,
            path,
            backend: TrackBackend::Process(child),
        }
    }

    pub fn pause(&mut self) {
        match &mut self.backend {
            TrackBackend::Process(child) => signal_child(child, libc::SIGSTOP),
            TrackBackend::Camera(handle) => handle.pause(),
        }
    }

    pub fn resume(&mut self) {
        match &mut self.backend {
            TrackBackend::Process(child) => signal_child(child, libc::SIGCONT),
            TrackBackend::Camera(handle) => handle.resume(),
        }
    }

    pub fn request_finalize(&mut self) {
        match &mut self.backend {
            TrackBackend::Process(child) => {
                signal_child(child, libc::SIGCONT);
                signal_child(child, libc::SIGTERM);
            }
            TrackBackend::Camera(handle) => handle.request_finalize(),
        }
    }

    pub fn wait_finalized(&mut self) {
        match &mut self.backend {
            TrackBackend::Process(child) => {
                ffmpeg::wait_for_exit(child, Duration::from_secs(2));
            }
            TrackBackend::Camera(handle) => handle.wait_finalized(),
        }
    }

    pub fn kill(&mut self) {
        match &mut self.backend {
            TrackBackend::Process(child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
            TrackBackend::Camera(handle) => handle.kill(),
        }
    }
}

pub(super) fn signal_child(child: &mut Child, sig: i32) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    unsafe {
        libc::kill(child.id() as i32, sig);
    }
}

impl Drop for Track {
    fn drop(&mut self) {
        match &mut self.backend {
            TrackBackend::Process(child) => {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                let _ = child.kill();
                let _ = child.wait();
            }
            TrackBackend::Camera(handle) => handle.kill(),
        }
    }
}

/// Settings-surface toggles for the running session. They overlay a start
/// request while a session is live and are cleared when it ends, so a toggle
/// never leaks into a later start — the next start reads its configuration
/// purely from the wire, the way the Windows recorder does.
#[derive(Default)]
pub(super) struct TrackPrefs {
    system_override: Mutex<Option<bool>>,
    microphone_override: Mutex<Option<bool>>,
    microphone_device: Mutex<Option<String>>,
    camera_override: Mutex<Option<bool>>,
}

impl TrackPrefs {
    pub fn system_enabled(&self, wire: bool) -> bool {
        self.system_override.lock().unwrap().unwrap_or(wire)
    }

    pub fn microphone_enabled(&self, wire: bool) -> bool {
        self.microphone_override.lock().unwrap().unwrap_or(wire)
    }

    pub fn camera_enabled(&self, wire: bool) -> bool {
        self.camera_override.lock().unwrap().unwrap_or(wire)
    }

    pub fn microphone_device(&self, wire_device: Option<&str>) -> Option<String> {
        self.microphone_device
            .lock()
            .unwrap()
            .clone()
            .or_else(|| wire_device.map(str::to_string))
    }

    pub fn set_microphone(&self, enabled: bool, device: Option<String>) {
        *self.microphone_override.lock().unwrap() = Some(enabled);
        *self.microphone_device.lock().unwrap() = device;
    }

    pub fn set_system(&self, enabled: bool) {
        *self.system_override.lock().unwrap() = Some(enabled);
    }

    pub fn set_camera(&self, enabled: bool) {
        *self.camera_override.lock().unwrap() = Some(enabled);
    }

    pub fn clear(&self) {
        *self.system_override.lock().unwrap() = None;
        *self.microphone_override.lock().unwrap() = None;
        *self.microphone_device.lock().unwrap() = None;
        *self.camera_override.lock().unwrap() = None;
    }
}

/// Spawns the requested side tracks beside the video output. A track whose
/// source cannot be resolved, or whose encoder dies immediately (no
/// Pulse/PipeWire server, missing camera), is dropped with a log line so the
/// recording continues without it.
/// source cannot be resolved, or whose encoder dies immediately (no
/// Pulse/PipeWire server, missing camera), is dropped with a log line so the
/// recording continues without it.
pub(super) fn spawn_tracks(
    ffmpeg_binary: &Path,
    camera_hub: &CameraHub,
    kinds: &[TrackKind],
    microphone_device: Option<&str>,
    camera_device: Option<&str>,
    frame_rate: u32,
    output_directory: &Path,
) -> Vec<Track> {
    let mut spawned = Vec::new();
    let mut camera_tracks = Vec::new();
    for kind in kinds {
        let path = output_directory.join(kind.file_name());
        if *kind == TrackKind::Camera {
            if let Some(handle) =
                camera_hub.attach_recorder(ffmpeg_binary, camera_device, frame_rate, path.clone())
            {
                camera_tracks.push(Track {
                    kind: TrackKind::Camera,
                    path,
                    backend: TrackBackend::Camera(handle),
                });
            }
            continue;
        }
        let mut command = Command::new(ffmpeg_binary);
        command.args(ffmpeg::quiet_args());
        match kind {
            TrackKind::System => {
                let Some(monitor) = default_sink_monitor() else {
                    eprintln!("[recorder] could not resolve a Pulse monitor for system audio");
                    continue;
                };
                command
                    .args(["-f", "pulse", "-i", &monitor])
                    .args(aac_args());
            }
            TrackKind::Microphone => {
                let source = resolve_microphone_source(microphone_device);
                command
                    .args(["-f", "pulse", "-i", &source])
                    .args(aac_args());
            }
            TrackKind::Camera => unreachable!(),
        }
        let child = command
            .arg("-y")
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match child {
            Ok(child) => spawned.push(Track {
                kind: *kind,
                path,
                backend: TrackBackend::Process(child),
            }),
            Err(error) => eprintln!(
                "[recorder] could not spawn the {} track encoder: {error}",
                kind.label()
            ),
        }
    }
    if spawned.is_empty() {
        return camera_tracks;
    }
    let mut ready: Vec<Track> = spawned
        .into_iter()
        .filter_map(|mut track| {
            let TrackBackend::Process(child) = &mut track.backend else {
                return Some(track);
            };
            if let Ok(Some(_)) = child.try_wait() {
                eprintln!(
                    "[recorder] the {} track encoder exited immediately; recording without it",
                    track.kind.label()
                );
                return None;
            }
            Some(track)
        })
        .collect();
    ready.extend(camera_tracks);
    ready
}

/// The AAC encoding parameters, matching the Windows module's audio track.
fn aac_args() -> [String; 8] {
    [
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        format!("{BIT_RATE}"),
        "-ar".into(),
        format!("{SAMPLE_RATE}"),
        "-ac".into(),
        format!("{CHANNELS}"),
    ]
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct MuxAudioSources {
    pub system: Option<String>,
    pub microphone: Option<String>,
}

impl MuxAudioSources {
    pub(super) fn is_empty(&self) -> bool {
        self.system.is_none() && self.microphone.is_none()
    }

    pub(super) fn inputs(&self) -> Vec<&str> {
        let mut inputs = Vec::new();
        if let Some(system) = self.system.as_deref() {
            inputs.push(system);
        }
        if let Some(microphone) = self.microphone.as_deref() {
            inputs.push(microphone);
        }
        inputs
    }
}

pub(super) fn resolve_mux_audio_sources(
    system_enabled: bool,
    microphone_enabled: bool,
    microphone_device: Option<&str>,
) -> MuxAudioSources {
    if !system_enabled && !microphone_enabled {
        return MuxAudioSources::default();
    }
    let pactl = pactl_info();
    let sources = match pactl.as_ref() {
        Some(output) if output.status.success() => {
            let info = String::from_utf8_lossy(&output.stdout);
            resolve_mux_audio_sources_from_info(
                Some(&info),
                system_enabled,
                microphone_enabled,
                microphone_device,
            )
        }
        Some(_) => {
            eprintln!("[recorder] PulseAudio/PipeWire is unavailable; recording without audio");
            MuxAudioSources::default()
        }
        None => resolve_mux_audio_sources_from_info(
            None,
            system_enabled,
            microphone_enabled,
            microphone_device,
        ),
    };
    if system_enabled && sources.system.is_none() {
        eprintln!("[recorder] could not resolve a Pulse monitor for system audio");
    }
    sources
}

fn resolve_mux_audio_sources_from_info(
    info: Option<&str>,
    system_enabled: bool,
    microphone_enabled: bool,
    microphone_device: Option<&str>,
) -> MuxAudioSources {
    let system = system_enabled
        .then(|| info.and_then(default_sink_from_info))
        .flatten()
        .map(|sink| format!("{sink}.monitor"));
    let microphone = microphone_enabled.then(|| resolve_microphone_source(microphone_device));
    MuxAudioSources { system, microphone }
}

fn resolve_microphone_source(microphone_device: Option<&str>) -> String {
    microphone_device
        .map(str::trim)
        .filter(|device| !device.is_empty())
        .unwrap_or("default")
        .to_string()
}

fn pactl_info() -> Option<std::process::Output> {
    Command::new("pactl").arg("info").output().ok()
}

/// The default sink's monitor source, read from `pactl` (the PulseAudio
/// compatibility entry point that PipeWire also provides).
fn default_sink_monitor() -> Option<String> {
    let output = pactl_info()?;
    if !output.status.success() {
        return None;
    }
    let info = String::from_utf8_lossy(&output.stdout);
    let sink = default_sink_from_info(&info)?;
    Some(format!("{sink}.monitor"))
}

/// Parses the `Default Sink:` line of `pactl info` output.
fn default_sink_from_info(info: &str) -> Option<&str> {
    info.lines()
        .find_map(|line| line.strip_prefix("Default Sink: "))
        .map(str::trim)
        .filter(|sink| !sink.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_sink_is_parsed_from_pactl_info() {
        let info = "Server String: /run/user/1000/pulse/native\n\
                    Default Sink: alsa_output.pci-0000_00_1f.3.analog-stereo\n\
                    Default Source: alsa_input.usb-mic\n";
        assert_eq!(
            default_sink_from_info(info),
            Some("alsa_output.pci-0000_00_1f.3.analog-stereo")
        );
        assert_eq!(default_sink_from_info("no match here"), None);
        assert_eq!(default_sink_from_info("Default Sink: \n"), None);
    }

    #[test]
    fn track_files_beside_the_video() {
        assert_eq!(TrackKind::System.file_name(), "system.m4a");
        assert_eq!(TrackKind::Microphone.file_name(), "mic.m4a");
        assert_eq!(TrackKind::Camera.file_name(), "camera.mov");
    }

    #[test]
    fn dropping_a_live_or_paused_track_terminates_its_child() {
        for pause in [false, true] {
            let child = Command::new("sleep")
                .arg("60")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn sleep child");
            let pid = child.id() as libc::pid_t;
            let mut track = Track {
                kind: TrackKind::Microphone,
                path: PathBuf::from("/tmp/mic.m4a"),
                backend: TrackBackend::Process(child),
            };
            if pause {
                track.pause();
            }
            drop(track);
            let alive = unsafe { libc::kill(pid, 0) } == 0;
            assert!(
                !alive,
                "child process {pid} survived Track::drop (pause={pause})"
            );
        }
    }

    #[test]
    fn spawn_tracks_starts_without_artificial_delay() {
        let dir =
            std::env::temp_dir().join(format!("poratake-tracks-nodelay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let started_at = std::time::Instant::now();
        let tracks = spawn_tracks(
            Path::new("sleep"),
            &CameraHub::new(),
            &[TrackKind::Microphone],
            Some("default"),
            None,
            30,
            &dir,
        );
        let elapsed = started_at.elapsed();
        drop(tracks);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            elapsed < Duration::from_millis(200),
            "spawn_tracks took {elapsed:?}, expected immediate startup without 250ms sleep"
        );
    }

    #[test]
    fn resolves_mux_audio_sources_from_pactl_info() {
        let info = "Server String: /run/user/1000/pulse/native\n\
                    Default Sink: alsa_output.pci-0000_00_1f.3.analog-stereo\n";
        let none = resolve_mux_audio_sources_from_info(Some(info), false, false, None);
        assert!(none.is_empty());
        assert!(none.inputs().is_empty());

        let system_only = resolve_mux_audio_sources_from_info(Some(info), true, false, None);
        assert_eq!(
            system_only.inputs(),
            vec!["alsa_output.pci-0000_00_1f.3.analog-stereo.monitor"]
        );

        let mic_only = resolve_mux_audio_sources_from_info(Some(info), false, true, Some("  "));
        assert_eq!(mic_only.inputs(), vec!["default"]);

        let both =
            resolve_mux_audio_sources_from_info(Some(info), true, true, Some("alsa_input.usb-mic"));
        assert_eq!(
            both.inputs(),
            vec![
                "alsa_output.pci-0000_00_1f.3.analog-stereo.monitor",
                "alsa_input.usb-mic",
            ]
        );

        let without_pactl = resolve_mux_audio_sources_from_info(None, true, true, None);
        assert_eq!(without_pactl.system, None);
        assert_eq!(without_pactl.microphone.as_deref(), Some("default"));
    }
}
