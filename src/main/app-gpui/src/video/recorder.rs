mod state;

use std::path::{Path, PathBuf};

#[cfg(not(target_os = "macos"))]
use poratake_daemon_common::contract::ScreenRecorderMicrophoneRequest;
use poratake_daemon_common::contract::ScreenRecorderStartRequest;

use crate::config::schema::RecordingSettings;
use crate::config::store::ConfigStore;
use crate::daemon::DaemonHandle;
use crate::video::project::PROJECT_EXTENSION;
use state::{apply, Transition};
pub use state::{is_recording, state, RecorderState};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RecordingTarget {
    Screen,
    Area,
    Window,
}

#[derive(Clone, Debug)]
pub struct RecordingConfig {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub display_id: Option<u32>,
    pub window_id: Option<i64>,
    pub excluded_window_ids: Vec<i64>,
    pub include_audio: bool,
    pub mic_enabled: bool,
    pub mic_device_id: Option<String>,
    pub camera_enabled: bool,
    pub camera_device_id: Option<String>,
    pub ios_device_id: Option<String>,
    pub ios_device_name: Option<String>,
    pub keyboard_enabled: bool,
    pub track_cursor: bool,
    pub frame_rate: u32,
    pub output_path: PathBuf,
    pub pixel_size: (u32, u32),
    pub settings: RecordingSettings,
}

pub fn recordings_dir(store: &ConfigStore) -> PathBuf {
    let config = store.get();
    let custom = config.storage.recordings_path.clone();
    if !custom.is_empty() && std::path::Path::new(&custom).is_dir() {
        return PathBuf::from(custom);
    }
    crate::config::store::default_media_dir(dirs::video_dir())
}

fn project_name_for_pattern(pattern: &str, at: chrono::DateTime<chrono::Local>) -> String {
    let pattern = if pattern.is_empty() {
        "%type %Y-%m-%d at %H.%M.%S"
    } else {
        pattern
    };
    let base = crate::editor::filename::generate_filename(pattern, "Recording", "", at);
    let base = base.trim_end_matches('.').to_string();
    format!("{base}{PROJECT_EXTENSION}")
}

pub fn project_name(store: &ConfigStore, at: chrono::DateTime<chrono::Local>) -> String {
    let config = store.get();
    project_name_for_pattern(&config.storage.naming_pattern, at)
}

fn create_project_in_directory(directory: &Path, generated: String) -> std::io::Result<PathBuf> {
    let with_directory = |error: std::io::Error| {
        std::io::Error::new(
            error.kind(),
            format!(
                "Could not create a recording project in {}. {error}",
                directory.display()
            ),
        )
    };
    std::fs::create_dir_all(directory).map_err(with_directory)?;

    let stem = generated
        .strip_suffix(PROJECT_EXTENSION)
        .unwrap_or(&generated)
        .to_string();

    let mut path = directory.join(&generated);
    let mut suffix = 2;
    loop {
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                path = directory.join(format!("{stem} {suffix}{PROJECT_EXTENSION}"));
                suffix += 1;
            }
            Err(error) => return Err(with_directory(error)),
        }
    }
}

pub fn create_project(store: &ConfigStore) -> std::io::Result<PathBuf> {
    let directory = recordings_dir(store);
    let generated = project_name(store, chrono::Local::now());
    create_project_in_directory(&directory, generated)
}

pub(crate) fn resolved_direct_container(container: &str, supports_mkv: bool) -> String {
    if container == "mkv" && !supports_mkv {
        return "mp4".into();
    }
    match container {
        "mkv" | "mov" => container.into(),
        _ => "mp4".into(),
    }
}

pub fn create_recording_output(
    store: &ConfigStore,
    supports_mkv: bool,
    needs_project: bool,
) -> std::io::Result<PathBuf> {
    let config = store.get();
    let mut settings = config.recording;
    settings.normalize();
    if needs_project || settings.mode == "studio" {
        return create_project(store);
    }
    crate::video::project::unique_media_path(
        &recordings_dir(store),
        &config.storage.naming_pattern,
        "Recording",
        &resolved_direct_container(&settings.container, supports_mkv),
        chrono::Local::now(),
    )
}

pub fn start(
    daemon: &DaemonHandle,
    config: &RecordingConfig,
) -> anyhow::Result<crate::daemon::ScreenRecordingStart> {
    if is_recording() {
        anyhow::bail!("a recording is already active");
    }
    crate::video::instant_replay::pause_for_recording(daemon);
    let request = start_request(config);
    #[cfg(windows)]
    if let Err(error) = set_camera_content_protection(daemon, true) {
        if let Err(rollback_error) = set_camera_content_protection(daemon, false) {
            eprintln!("[recorder] camera content protection rollback failed: {rollback_error}");
        }
        crate::video::instant_replay::resume_after_recording();
        return Err(error.context("camera preview protection failed"));
    }
    let result = match daemon.screen_recorder().start(&request) {
        Ok(result) => result,
        Err(error) => {
            #[cfg(target_os = "macos")]
            release_camera_protection(daemon);
            #[cfg(windows)]
            if let Err(error) = set_camera_content_protection(daemon, false) {
                eprintln!("[recorder] camera content protection rollback failed: {error}");
            }
            crate::video::instant_replay::resume_after_recording();
            let context = format!("screen-recorder start failed: {error}");
            return Err(error.context(context));
        }
    };
    match &result {
        crate::daemon::ScreenRecordingStart::Started => apply(Transition::Started),
        #[cfg(target_os = "macos")]
        crate::daemon::ScreenRecordingStart::Pending(_) => apply(Transition::StartPending),
    };
    Ok(result)
}

#[cfg(target_os = "macos")]
pub fn confirm_started() {
    apply(Transition::StartConfirmed);
}

fn start_request(config: &RecordingConfig) -> ScreenRecorderStartRequest {
    let mut settings = config.settings.clone();
    settings.normalize();
    let is_direct = settings.mode == "direct";
    let (output_width, output_height) =
        match poratake_daemon_common::contract::resolution_bounds(&settings.resolution) {
            Some((width, height)) => (Some(width), Some(height)),
            None => (None, None),
        };
    settings.frame_rate = config.frame_rate;
    let bitrate_mbps = settings.effective_bitrate_mbps(config.pixel_size);
    let container = if is_direct {
        settings.container
    } else {
        "mov".to_string()
    };
    ScreenRecorderStartRequest {
        x: Some(config.x),
        y: Some(config.y),
        width: Some(config.width),
        height: Some(config.height),
        display_id: config.display_id,
        window_id: config.window_id,
        excluded_window_ids: config.excluded_window_ids.clone(),
        include_audio: config.include_audio,
        mic_enabled: config.mic_enabled,
        mic_device_id: config.mic_device_id.clone(),
        mic_device_name: None,
        camera_enabled: config.camera_enabled,
        camera_device_id: config.camera_device_id.clone(),
        camera_device_name: None,
        keyboard_enabled: config.keyboard_enabled,
        frame_rate: config.frame_rate,
        output_path: crate::video::project::recording_video_path(&config.output_path),
        ios_device_id: config.ios_device_id.clone(),
        ios_device_name: config.ios_device_name.clone(),
        mode: Some(settings.mode),
        container: Some(container),
        codec: Some(settings.codec),
        rate_control: Some("vbr".to_string()),
        bitrate_kbps: Some(bitrate_mbps.saturating_mul(1_000)),
        quality_level: None,
        output_width,
        output_height,
        mux_audio: Some(is_direct),
        capture_cursor: Some(is_direct && settings.capture_cursor),
        track_cursor: Some(config.track_cursor),
        fragmented: Some(true),
    }
}

#[cfg(not(target_os = "macos"))]
pub fn pause(daemon: &DaemonHandle) {
    if state() != RecorderState::Recording {
        return;
    }
    match daemon.screen_recorder().pause() {
        Ok(()) => {
            apply(Transition::PauseConfirmed);
        }
        Err(error) => eprintln!("[recorder] pause failed: {error}"),
    }
}

#[cfg(not(target_os = "macos"))]
pub fn resume(daemon: &DaemonHandle) {
    if state() != RecorderState::Paused {
        return;
    }
    match daemon.screen_recorder().resume() {
        Ok(()) => {
            apply(Transition::ResumeConfirmed);
        }
        Err(error) => eprintln!("[recorder] resume failed: {error}"),
    }
}

#[cfg(target_os = "macos")]
pub fn confirm_pause_change(confirmed: RecorderState) {
    match confirmed {
        RecorderState::Paused => apply(Transition::PauseConfirmed),
        RecorderState::Recording => apply(Transition::ResumeConfirmed),
        _ => false,
    };
}

pub enum RecordingStop {
    Stopped(crate::daemon::ScreenRecordingStopInfo),
    #[cfg(target_os = "macos")]
    Pending(
        std::sync::mpsc::Receiver<
            std::result::Result<serde_json::Value, crate::daemon::DaemonRpcError>,
        >,
        RecorderState,
    ),
}

pub fn stop(daemon: &DaemonHandle) -> anyhow::Result<RecordingStop> {
    if !is_recording() {
        anyhow::bail!("no recording is active");
    }
    let previous = state();
    #[cfg(not(target_os = "macos"))]
    let _ = previous;
    match daemon.screen_recorder().stop()? {
        crate::daemon::ScreenRecordingStop::Stopped(duration) => {
            complete_stop(daemon);
            Ok(RecordingStop::Stopped(duration))
        }
        #[cfg(target_os = "macos")]
        crate::daemon::ScreenRecordingStop::Pending(response) => {
            apply(Transition::StopPending);
            Ok(RecordingStop::Pending(response, previous))
        }
    }
}

pub fn complete_stop(daemon: &DaemonHandle) {
    #[cfg(target_os = "macos")]
    release_camera_protection(daemon);
    #[cfg(not(target_os = "macos"))]
    if let Err(error) = set_camera_content_protection(daemon, false) {
        eprintln!("[recorder] camera content protection failed: {error}");
    }
    apply(Transition::Stopped);
    crate::video::instant_replay::resume_after_recording();
}

#[cfg(target_os = "macos")]
pub fn release_camera_protection(daemon: &DaemonHandle) {
    match daemon.camera_preview().begin_content_protection(false) {
        Ok(wait) => smol::spawn(async move {
            if let Err(error) = smol::unblock(wait).await {
                eprintln!("[recorder] camera content protection failed: {error}");
            }
        })
        .detach(),
        Err(error) => eprintln!("[recorder] camera content protection failed: {error}"),
    }
}

#[cfg(target_os = "macos")]
pub fn restore_after_failed_stop(previous: RecorderState) {
    apply(Transition::StopFailed(previous));
}

pub fn force_idle() {
    apply(Transition::Stopped);
    crate::video::instant_replay::resume_after_recording();
}

#[cfg(not(target_os = "macos"))]
pub fn set_microphone(
    daemon: &DaemonHandle,
    enabled: bool,
    device_id: Option<&str>,
) -> anyhow::Result<()> {
    daemon
        .screen_recorder()
        .set_microphone(ScreenRecorderMicrophoneRequest {
            enabled,
            device_id: device_id.map(str::to_string),
            device_name: None,
        })
}

#[cfg(not(target_os = "macos"))]
pub fn set_system_audio(daemon: &DaemonHandle, enabled: bool) -> anyhow::Result<()> {
    daemon.screen_recorder().set_system_audio(enabled)
}

#[cfg(not(target_os = "macos"))]
pub fn set_camera(daemon: &DaemonHandle, enabled: bool) -> anyhow::Result<()> {
    daemon.screen_recorder().set_camera(enabled)
}

#[cfg(not(target_os = "macos"))]
fn set_camera_content_protection(daemon: &DaemonHandle, enabled: bool) -> anyhow::Result<()> {
    daemon.camera_preview().set_content_protection(enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_names_end_with_the_project_extension() {
        let store = ConfigStore::load_at(std::env::temp_dir().join(format!(
            "poratake-recorder-test-{}.json",
            std::process::id()
        )))
        .expect("store");
        let at = chrono::Local::now();
        let name = project_name(&store, at);
        assert!(name.ends_with(PROJECT_EXTENSION), "{name}");
        assert!(name.starts_with("Recording "), "{name}");
        assert!(!name.contains(".poratake."), "{name}");
    }

    #[test]
    fn concurrent_recordings_reserve_distinct_project_directories() {
        let directory = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
        );
        store.update(|config| {
            config.storage.recordings_path = directory.path().to_string_lossy().into_owned();
            config.storage.naming_pattern = "Concurrent recording".into();
        });
        let occupied = directory.path().join("Concurrent recording.poratake");
        std::fs::write(&occupied, b"existing data").unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(24));
        let workers: Vec<_> = (0..24)
            .map(|_| {
                let store = store.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    create_project(&store).unwrap()
                })
            })
            .collect();
        let projects: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect();
        assert!(projects.iter().all(|project| project.is_dir()));
        assert_eq!(
            projects
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            24
        );
        assert_eq!(std::fs::read(occupied).unwrap(), b"existing data");
    }

    #[test]
    fn start_request_keeps_the_selected_display_id() {
        let config = RecordingConfig {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            display_id: Some(73),
            window_id: None,
            excluded_window_ids: Vec::new(),
            include_audio: true,
            mic_enabled: false,
            mic_device_id: None,
            camera_enabled: false,
            camera_device_id: None,
            ios_device_id: None,
            ios_device_name: None,
            keyboard_enabled: false,
            track_cursor: false,
            frame_rate: 60,
            output_path: PathBuf::from("capture.mp4"),
            pixel_size: (1920, 1080),
            settings: RecordingSettings::default(),
        };

        let request = start_request(&config);
        assert_eq!(request.display_id, Some(73));
        assert_eq!(request.mode.as_deref(), Some("direct"));
        assert_eq!(request.container.as_deref(), Some("mp4"));
        assert_eq!(request.codec.as_deref(), Some("auto"));
        assert_eq!(request.rate_control.as_deref(), Some("vbr"));
        assert_eq!(request.bitrate_kbps, Some(15_000));
        assert_eq!(request.output_width, None);
        assert_eq!(request.output_height, None);
        assert_eq!(request.mux_audio, Some(true));
        assert_eq!(request.capture_cursor, Some(true));
        assert_eq!(request.track_cursor, Some(false));
        assert_eq!(request.fragmented, Some(true));
        assert_eq!(request.output_path, PathBuf::from("capture.mp4"));
        assert!(request.validate().is_ok());
    }

    #[test]
    fn start_request_forwards_custom_bitrate_scaled_resolution_and_studio_mode() {
        let custom_direct = RecordingConfig {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
            display_id: None,
            window_id: None,
            excluded_window_ids: Vec::new(),
            include_audio: true,
            mic_enabled: true,
            mic_device_id: None,
            camera_enabled: false,
            camera_device_id: None,
            ios_device_id: None,
            ios_device_name: None,
            keyboard_enabled: false,
            track_cursor: false,
            frame_rate: 120,
            output_path: PathBuf::from("clip.mkv"),
            pixel_size: (1920, 1080),
            settings: RecordingSettings {
                mode: "direct".into(),
                quality_preset: "custom".into(),
                resolution: "1080p".into(),
                codec: "av1".into(),
                container: "mkv".into(),
                bitrate_mbps: 42,
                capture_cursor: false,
                ..RecordingSettings::default()
            },
        };
        let request = start_request(&custom_direct);
        assert_eq!(request.bitrate_kbps, Some(42_000));
        assert_eq!(request.output_width, Some(1920));
        assert_eq!(request.output_height, Some(1080));
        assert_eq!(request.container.as_deref(), Some("mkv"));
        assert_eq!(request.codec.as_deref(), Some("av1"));
        assert_eq!(request.capture_cursor, Some(false));
        assert_eq!(request.mux_audio, Some(true));
        assert!(request.validate().is_ok());

        let studio = RecordingConfig {
            keyboard_enabled: true,
            track_cursor: true,
            output_path: PathBuf::from("take.poratake"),
            pixel_size: (1920, 1080),
            settings: RecordingSettings {
                mode: "studio".into(),
                quality_preset: "high".into(),
                resolution: "1440p".into(),
                codec: "hevc".into(),
                capture_cursor: true,
                ..RecordingSettings::default()
            },
            ..custom_direct
        };
        let studio_request = start_request(&studio);
        assert_eq!(studio_request.mode.as_deref(), Some("studio"));
        assert_eq!(studio_request.container.as_deref(), Some("mov"));
        assert_eq!(studio_request.mux_audio, Some(false));
        assert_eq!(studio_request.capture_cursor, Some(false));
        assert_eq!(studio_request.track_cursor, Some(true));
        assert!(studio_request.keyboard_enabled);
        assert_eq!(studio_request.output_width, Some(2560));
        assert_eq!(studio_request.output_height, Some(1440));
        assert_eq!(
            studio_request.output_path,
            PathBuf::from("take.poratake").join(crate::video::project::RECORDING)
        );
        assert!(studio_request.validate().is_ok());
    }

    fn store_with(
        directory: &Path,
        apply: impl FnOnce(&mut crate::config::schema::SettingsConfig),
    ) -> ConfigStore {
        let store = ConfigStore::load_at(directory.join("config.json")).unwrap();
        store.update(|config| {
            config.storage.recordings_path = directory.to_string_lossy().into_owned();
            apply(config);
        });
        store
    }

    #[test]
    fn recording_output_follows_the_mode_and_naming_pattern() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_with(dir.path(), |config| {
            config.storage.naming_pattern = "Demo".into();
        });
        let direct = create_recording_output(&store, false, false).unwrap();
        assert_eq!(direct, dir.path().join("Demo.mp4"));
        assert!(!direct.exists());

        store.update(|config| config.recording.mode = "studio".into());
        let studio = create_recording_output(&store, false, false).unwrap();
        assert!(crate::video::project::is_project(&studio));
        assert!(studio.is_dir());
    }

    #[test]
    fn camera_and_device_recordings_use_a_project_even_in_direct_mode() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_with(dir.path(), |config| {
            config.recording.mode = "direct".into();
        });
        let output = create_recording_output(&store, false, true).unwrap();
        assert!(crate::video::project::is_project(&output));
        assert!(output.is_dir());
    }

    #[test]
    fn preset_bitrate_follows_the_captured_pixels() {
        let bitrate = |pixel_size| {
            start_request(&RecordingConfig {
                x: 0,
                y: 0,
                width: 1728,
                height: 1117,
                display_id: None,
                window_id: None,
                excluded_window_ids: Vec::new(),
                include_audio: false,
                mic_enabled: false,
                mic_device_id: None,
                camera_enabled: false,
                camera_device_id: None,
                ios_device_id: None,
                ios_device_name: None,
                keyboard_enabled: false,
                track_cursor: false,
                frame_rate: 60,
                output_path: PathBuf::from("capture.mp4"),
                pixel_size,
                settings: RecordingSettings::default(),
            })
            .bitrate_kbps
        };
        assert_eq!(bitrate((1920, 1080)), Some(15_000));
        assert_eq!(bitrate((3456, 2234)), Some(56_000));
    }

    #[test]
    fn direct_container_coercion_gates_mkv_on_platform_support() {
        assert_eq!(resolved_direct_container("mkv", false), "mp4");
        assert_eq!(resolved_direct_container("mkv", true), "mkv");
        assert_eq!(resolved_direct_container("mp4", false), "mp4");

        let dir = tempfile::tempdir().unwrap();
        let store = store_with(dir.path(), |config| {
            config.recording.mode = "direct".into();
            config.recording.container = "mkv".into();
        });
        let coerced = create_recording_output(&store, false, false).unwrap();
        assert_eq!(
            coerced.extension().and_then(|ext| ext.to_str()),
            Some("mp4")
        );
        let kept = create_recording_output(&store, true, false).unwrap();
        assert_eq!(kept.extension().and_then(|ext| ext.to_str()), Some("mkv"));
    }

    /// The calls need a live daemon, so this is a source-level regression
    /// test: the call site above the test module must survive refactors. The
    /// module is split off before searching, so this test's own literals can
    /// never satisfy the assertion.
    #[test]
    fn recorder_still_calls_set_content_protection() {
        let source = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/video/recorder.rs"),
        )
        .expect("read recorder.rs");
        let production = source.split("#[cfg(test)]").next().expect("test module");
        assert!(production.contains("camera_preview().set_content_protection(enabled)"));
    }

    /// A rename of the command in the Windows daemon would silently break the
    /// feature, so pin its dispatch arm to the name this file calls.
    #[test]
    fn daemon_still_serves_set_content_protection() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .expect("repository root");
        let source =
            std::fs::read_to_string(root.join("src/main/daemon-win/src/modules/camera_preview.rs"))
                .expect("read camera_preview.rs");
        assert!(
            source.contains("Some(CameraPreviewMethod::SetContentProtection)"),
            "camera_preview.rs no longer serves the setContentProtection command"
        );
    }
}
