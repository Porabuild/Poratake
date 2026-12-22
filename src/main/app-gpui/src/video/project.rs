use std::path::{Path, PathBuf};

pub const PROJECT_EXTENSION: &str = ".poratake";

pub const RECORDING: &str = "recording.mov";
pub const SYSTEM_AUDIO: &str = "system.m4a";
pub const MIC_AUDIO: &str = "mic.m4a";
pub const CURSOR: &str = "cursor.json";
pub const CAMERA_VIDEO: &str = "camera.mov";
pub const CAMERA_META: &str = "camera.json";
pub const KEYS: &str = "keys.json";
pub const EDITOR_STATE: &str = "state.json";
pub const SUBTITLE: &str = "subtitle.json";
pub const MUSIC_FOLDER: &str = "music";

pub fn is_project(path: &Path) -> bool {
    path.to_string_lossy().ends_with(PROJECT_EXTENSION)
}

pub fn project_folder(path: &Path) -> Option<PathBuf> {
    if is_project(path) {
        return Some(path.to_path_buf());
    }
    let parent = path.parent()?;
    is_project(parent).then(|| parent.to_path_buf())
}

pub fn rename_project(path: &Path, new_name: &str) -> std::io::Result<PathBuf> {
    let project = project_folder(path).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a recording project")
    })?;
    let sanitized = new_name
        .chars()
        .map(|character| match character {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            _ => character,
        })
        .collect::<String>();
    let sanitized = sanitized.trim();
    if sanitized.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid project name",
        ));
    }
    let parent = project.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "project has no parent")
    })?;
    let renamed = parent.join(format!("{sanitized}{PROJECT_EXTENSION}"));
    if renamed == project {
        return Ok(project);
    }
    if renamed.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "a project with this name already exists",
        ));
    }
    std::fs::rename(&project, &renamed)?;
    Ok(renamed)
}

fn sidecar(path: &Path, project_file: &str, loose_suffix: &str) -> PathBuf {
    match project_folder(path) {
        Some(folder) => folder.join(project_file),
        None => path.with_extension(loose_suffix.trim_start_matches('.')),
    }
}

pub fn recording_video_path(path: &Path) -> PathBuf {
    match project_folder(path) {
        Some(folder) => folder.join(RECORDING),
        None => path.to_path_buf(),
    }
}

pub fn system_audio_path(path: &Path) -> PathBuf {
    sidecar(path, SYSTEM_AUDIO, "system.m4a")
}

pub fn mic_audio_path(path: &Path) -> PathBuf {
    sidecar(path, MIC_AUDIO, "mic.m4a")
}

pub fn embedded_audio_path(path: &Path) -> Option<PathBuf> {
    if system_audio_path(path).is_file() {
        return None;
    }
    let recording = recording_video_path(path);
    recording.is_file().then_some(recording)
}

pub fn cursor_path(path: &Path) -> PathBuf {
    sidecar(path, CURSOR, "cursor.json")
}

pub fn camera_video_path(path: &Path) -> PathBuf {
    sidecar(path, CAMERA_VIDEO, "camera.mov")
}

pub fn camera_meta_path(path: &Path) -> PathBuf {
    sidecar(path, CAMERA_META, "camera.json")
}

pub fn keys_path(path: &Path) -> PathBuf {
    sidecar(path, KEYS, "keys.json")
}

pub fn editor_state_path(path: &Path) -> PathBuf {
    sidecar(path, EDITOR_STATE, "state.json")
}

pub fn subtitle_path(path: &Path) -> PathBuf {
    sidecar(path, SUBTITLE, "subtitle.json")
}

pub fn music_folder(path: &Path) -> Option<PathBuf> {
    project_folder(path).map(|folder| folder.join(MUSIC_FOLDER))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordingFeatures {
    pub has_mic: bool,
    pub has_system_audio: bool,
    pub has_camera: bool,
    pub has_cursor: bool,
}

pub fn recording_features(path: &Path) -> RecordingFeatures {
    if project_folder(path).is_none() {
        return RecordingFeatures::default();
    }
    RecordingFeatures {
        has_mic: mic_audio_path(path).is_file(),
        has_system_audio: system_audio_path(path).is_file(),
        has_camera: camera_video_path(path).is_file(),
        has_cursor: cursor_path(path).is_file(),
    }
}

pub fn unique_media_path(
    directory: &Path,
    naming_pattern: &str,
    kind: &str,
    container: &str,
    at: chrono::DateTime<chrono::Local>,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(directory).map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!(
                "Could not create recording directory {}. {error}",
                directory.display()
            ),
        )
    })?;
    let extension = match container {
        "mkv" => "mkv",
        "mov" => "mov",
        _ => "mp4",
    };
    let default_pattern = crate::config::schema::default_naming_pattern();
    let pattern = if naming_pattern.trim().is_empty() {
        default_pattern.as_str()
    } else {
        naming_pattern
    };
    let generated = crate::editor::filename::generate_filename(pattern, kind, extension, at);
    let ext_suffix = format!(".{extension}");
    let stem = generated
        .strip_suffix(&ext_suffix)
        .unwrap_or(&generated)
        .to_string();

    let mut path = directory.join(&generated);
    let mut suffix = 2_u32;
    while path.exists() {
        path = directory.join(format!("{stem} {suffix}.{extension}"));
        suffix += 1;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    #[test]
    fn resolves_project_sidecars_inside_the_project_folder() {
        let project = PathBuf::from("/tmp/Take 1.poratake");
        assert_eq!(project_folder(&project), Some(project.clone()));
        assert_eq!(mic_audio_path(&project), project.join(MIC_AUDIO));

        let inner = project.join(RECORDING);
        assert_eq!(project_folder(&inner), Some(project.clone()));
        assert_eq!(cursor_path(&inner), project.join(CURSOR));
    }

    #[test]
    fn falls_back_to_sibling_files_for_loose_videos() {
        let loose = PathBuf::from("/tmp/clip.mp4");
        assert_eq!(project_folder(&loose), None);
        assert_eq!(
            camera_meta_path(&loose),
            PathBuf::from("/tmp/clip.camera.json")
        );
        assert_eq!(recording_video_path(&loose), loose);
        assert_eq!(recording_features(&loose), RecordingFeatures::default());
    }

    #[test]
    fn the_recording_is_the_audio_source_when_there_is_no_system_stem() {
        let directory = tempfile::tempdir().expect("temp directory");
        let project = directory.path().join("Take 1.poratake");
        std::fs::create_dir(&project).expect("project folder");
        assert_eq!(embedded_audio_path(&project), None);

        std::fs::write(project.join(RECORDING), []).expect("recording");
        assert_eq!(embedded_audio_path(&project), Some(project.join(RECORDING)));

        std::fs::write(project.join(SYSTEM_AUDIO), []).expect("system audio");
        assert_eq!(embedded_audio_path(&project), None);
    }

    #[test]
    fn rename_project_sanitizes_the_name_and_moves_the_folder() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project = dir.path().join("Original.poratake");
        std::fs::create_dir(&project).expect("create project");
        let renamed = rename_project(&project, "New: Name").expect("rename project");
        assert_eq!(renamed, dir.path().join("New- Name.poratake"));
        assert!(renamed.is_dir());
    }

    #[test]
    fn unique_media_path_uses_pattern_and_extension_and_avoids_collisions() {
        let dir = tempfile::tempdir().expect("temp dir");
        let target_dir = dir.path().join("nested");
        let at = chrono::Local
            .with_ymd_and_hms(2026, 12, 19, 10, 30, 45)
            .single()
            .expect("timestamp");

        let path = |pattern: &str, kind: &str, container: &str| {
            unique_media_path(&target_dir, pattern, kind, container, at).expect("media path")
        };

        let first = path("", "Recording", "mp4");
        assert_eq!(
            first,
            target_dir.join("Recording 2026-12-19 at 10.30.45.mp4")
        );
        assert!(target_dir.is_dir());

        std::fs::write(&first, []).expect("occupy first path");
        let second = path("", "Recording", "unknown");
        assert_eq!(
            second,
            target_dir.join("Recording 2026-12-19 at 10.30.45 2.mp4")
        );

        let mkv = path("", "Recording", "mkv");
        assert_eq!(mkv, target_dir.join("Recording 2026-12-19 at 10.30.45.mkv"));

        let mov = path("", "Recording", "mov");
        assert_eq!(mov, target_dir.join("Recording 2026-12-19 at 10.30.45.mov"));

        let replay = path("", "Replay", "mp4");
        assert_eq!(replay, target_dir.join("Replay 2026-12-19 at 10.30.45.mp4"));

        let custom = path("%type-%Y", "Replay", "mkv");
        assert_eq!(custom, target_dir.join("Replay-2026.mkv"));
    }
}
