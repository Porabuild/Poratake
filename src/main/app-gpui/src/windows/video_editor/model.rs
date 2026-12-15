use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::editor::annotations::Annotation;
use crate::video::project;
use crate::windows::video_editor::styles::{
    AudioStyle, CameraStyle, CursorStyle, ExportSettings, FirstFrameSettings, KeyboardStyle,
    SubtitleStyle, VideoWallpaperSettings, ZoomSettings,
};

pub const EDITOR_STATE_VERSION: u32 = 2;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub id: String,
    pub original_start: f64,
    pub original_end: f64,
    #[serde(default)]
    pub trim_min_start: f64,
    #[serde(default)]
    pub trim_max_end: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
}

impl Segment {
    pub fn spanning(duration: f64) -> Self {
        Self {
            id: format!("segment-{}", duration.to_bits()),
            original_start: 0.0,
            original_end: duration,
            trim_min_start: 0.0,
            trim_max_end: duration,
            speed: None,
        }
    }

    pub fn source_duration(&self) -> f64 {
        (self.original_end - self.original_start).max(0.0)
    }

    pub fn playback_speed(&self) -> f64 {
        self.speed.unwrap_or(1.0).max(0.01)
    }

    pub fn timeline_duration(&self) -> f64 {
        self.source_duration() / self.playback_speed()
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct FocusPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoomSegment {
    pub id: String,
    pub start_time: f64,
    pub end_time: f64,
    #[serde(default = "default_zoom_level")]
    pub zoom_level: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition_in_duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition_out_duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_point: Option<FocusPoint>,
}

fn default_zoom_level() -> f64 {
    1.2
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraSegment {
    pub id: String,
    pub start_time: f64,
    pub end_time: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrawingSegment {
    pub id: String,
    pub start_time: f64,
    pub end_time: f64,
    #[serde(default)]
    pub canvas_width: f64,
    #[serde(default)]
    pub canvas_height: f64,
    #[serde(default)]
    pub annotations: Vec<Annotation>,
}

impl DrawingSegment {
    pub fn kind(&self) -> &'static str {
        self.annotations
            .first()
            .map(Annotation::kind)
            .unwrap_or("pen")
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicTrack {
    pub id: String,
    #[serde(default)]
    pub group_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "music_source")]
    pub source: String,
    #[serde(default)]
    pub file_name: String,
    #[serde(default = "default_volume")]
    pub volume: f64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub start_time: f64,
    #[serde(default)]
    pub end_time: f64,
    #[serde(default)]
    pub original_duration: f64,
    #[serde(default)]
    pub trim_start: f64,
    #[serde(default)]
    pub trim_end: f64,
    #[serde(default = "default_speed")]
    pub speed: f64,
}

fn music_source() -> String {
    "music".to_string()
}

/// `DEFAULT_MUSIC_TRACK_VOLUME`.
fn default_volume() -> f64 {
    0.8
}

fn default_speed() -> f64 {
    1.0
}

impl Default for MusicTrack {
    fn default() -> Self {
        Self {
            id: String::new(),
            group_id: String::new(),
            name: String::new(),
            source: music_source(),
            file_name: String::new(),
            volume: default_volume(),
            enabled: true,
            start_time: 0.0,
            end_time: 0.0,
            original_duration: 0.0,
            trim_start: 0.0,
            trim_end: 0.0,
            speed: 1.0,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorUiState {
    #[serde(default = "default_true")]
    pub sidebar_open: bool,
    #[serde(default = "default_sidebar_tab")]
    pub sidebar_tab: String,
    #[serde(default)]
    pub scrub_audio_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_height: Option<f64>,
}

fn default_true() -> bool {
    true
}

fn default_sidebar_tab() -> String {
    "cursor".to_string()
}

impl Default for EditorUiState {
    fn default() -> Self {
        Self {
            sidebar_open: true,
            sidebar_tab: default_sidebar_tab(),
            scrub_audio_enabled: false,
            timeline_height: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoEditorState {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub saved_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_duration: Option<f64>,
    #[serde(default)]
    pub segments: Vec<Segment>,
    #[serde(default)]
    pub cursor_style: CursorStyle,
    #[serde(default)]
    pub camera_style: CameraStyle,
    #[serde(default)]
    pub keyboard_style: KeyboardStyle,
    #[serde(default)]
    pub subtitle_style: SubtitleStyle,
    #[serde(default)]
    pub audio_style: AudioStyle,
    #[serde(default)]
    pub zoom_settings: ZoomSettings,
    #[serde(default)]
    pub wallpaper: VideoWallpaperSettings,
    #[serde(default)]
    pub first_frame: FirstFrameSettings,
    #[serde(default)]
    pub export_settings: ExportSettings,
    #[serde(default)]
    pub zoom_segments: Vec<ZoomSegment>,
    #[serde(default)]
    pub camera_segments: Vec<CameraSegment>,
    #[serde(default)]
    pub drawing_segments: Vec<DrawingSegment>,
    #[serde(default)]
    pub music_tracks: Vec<MusicTrack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_zoom: Option<f64>,
    #[serde(default)]
    pub ui: EditorUiState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StateNormalization {
    pub source_duration_changed: bool,
    pub segments_changed: bool,
    pub camera_segments_changed: bool,
}

fn default_version() -> u32 {
    EDITOR_STATE_VERSION
}

impl Default for VideoEditorState {
    fn default() -> Self {
        Self {
            version: EDITOR_STATE_VERSION,
            saved_at: String::new(),
            recording_type: None,
            source_duration: None,
            segments: Vec::new(),
            cursor_style: CursorStyle::default(),
            camera_style: CameraStyle::default(),
            keyboard_style: KeyboardStyle::default(),
            subtitle_style: SubtitleStyle::default(),
            audio_style: AudioStyle::default(),
            zoom_settings: ZoomSettings::default(),
            wallpaper: VideoWallpaperSettings::default(),
            first_frame: FirstFrameSettings::default(),
            export_settings: ExportSettings::default(),
            zoom_segments: Vec::new(),
            camera_segments: Vec::new(),
            drawing_segments: Vec::new(),
            music_tracks: Vec::new(),
            timeline_zoom: None,
            ui: EditorUiState::default(),
        }
    }
}

#[cfg(any(test, all(feature = "parity", any(windows, target_os = "macos"))))]
pub fn load_state(project_or_video: &Path) -> VideoEditorState {
    load_state_with_camera_segments_presence(project_or_video).0
}

pub fn load_state_with_camera_segments_presence(
    project_or_video: &Path,
) -> (VideoEditorState, bool) {
    let path = project::editor_state_path(project_or_video);
    let Ok(contents) = std::fs::read(&path) else {
        return (VideoEditorState::default(), false);
    };
    let parsed = serde_json::from_slice::<serde_json::Value>(&contents).and_then(|value| {
        let has_camera_segments = value
            .as_object()
            .is_some_and(|object| object.contains_key("cameraSegments"));
        serde_json::from_value(value).map(|state| (state, has_camera_segments))
    });
    parsed.unwrap_or_else(|error| {
        eprintln!("[video-editor] failed to parse {}: {error}", path.display());
        crate::util::atomic_file::set_aside_unreadable(&path);
        (VideoEditorState::default(), false)
    })
}

pub fn normalize_loaded_state(
    project: Option<&Path>,
    state: &mut VideoEditorState,
    decoded_duration: f64,
    initialize_camera_segments: bool,
) -> Option<StateNormalization> {
    if !decoded_duration.is_finite() || decoded_duration <= 0.0 {
        return None;
    }
    let source_duration = match state.source_duration {
        Some(saved) if saved.is_finite() && saved > 0.0 => saved,
        _ => decoded_duration,
    };
    let mut changes = StateNormalization {
        source_duration_changed: state.source_duration != Some(source_duration),
        ..StateNormalization::default()
    };
    state.source_duration = Some(source_duration);
    let valid_segments: Vec<_> = state
        .segments
        .iter()
        .filter(|segment| {
            segment.original_start.is_finite()
                && segment.original_end.is_finite()
                && segment.original_start >= 0.0
                && segment.original_start < segment.original_end
                && segment.original_end <= source_duration
        })
        .cloned()
        .collect();
    let segments = if valid_segments.is_empty() {
        vec![Segment::spanning(source_duration)]
    } else {
        valid_segments
    };
    changes.segments_changed = state.segments != segments;
    state.segments = segments;
    if initialize_camera_segments && state.camera_segments.is_empty() {
        if let Some(meta) = project.and_then(crate::video::sidecars::load_camera_meta) {
            let total = total_duration(&state.segments, source_duration);
            state.camera_segments = crate::video::sidecars::map_visible_ranges_to_segments(
                meta.visible_ranges.as_deref(),
                &state.segments,
                total,
            );
            changes.camera_segments_changed = !state.camera_segments.is_empty();
        }
    }
    let total =
        super::first_frame_duration(state) + total_duration(&state.segments, source_duration);
    changes.camera_segments_changed |=
        super::timeline::edit::bound_ranges(&mut state.camera_segments, total);
    Some(changes)
}

#[cfg(any(test, all(feature = "parity", any(windows, target_os = "macos"))))]
pub fn save_state(project_or_video: &Path, state: &VideoEditorState) {
    save_state_with_camera_segments_presence(project_or_video, state, true);
}

pub fn save_state_with_camera_segments_presence(
    project_or_video: &Path,
    state: &VideoEditorState,
    camera_segments_present: bool,
) -> bool {
    let path = project::editor_state_path(project_or_video);
    let Some(parent) = path.parent() else {
        return false;
    };
    if !parent.is_dir() {
        return false;
    }
    let mut value = match serde_json::to_value(state) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("[video-editor] failed to serialize state: {error}");
            return false;
        }
    };
    if !camera_segments_present {
        if let Some(object) = value.as_object_mut() {
            object.remove("cameraSegments");
        }
    }
    let contents = match serde_json::to_vec_pretty(&value) {
        Ok(contents) => contents,
        Err(error) => {
            eprintln!("[video-editor] failed to serialize state: {error}");
            return false;
        }
    };
    if let Err(error) = crate::util::atomic_file::write(&path, &contents) {
        eprintln!("[video-editor] failed to save {}: {error}", path.display());
        return false;
    }
    true
}

pub fn project_display_name(path: &Path) -> String {
    // `parts[parts.length - 2]` -- the containing directory.
    if let Some(parent) = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|value| value.to_str())
    {
        if let Some(stem) = parent.strip_suffix(project::PROJECT_EXTENSION) {
            return stem.to_string();
        }
    }

    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    if let Some(stem) = name.strip_suffix(project::PROJECT_EXTENSION) {
        return stem.to_string();
    }
    // `lastDot > 0`: a leading dot is part of the name, not an extension.
    match name.rfind('.') {
        Some(index) if index > 0 => name[..index].to_string(),
        _ => name.to_string(),
    }
}

pub fn poster_frame(project_or_video: &Path) -> Option<PathBuf> {
    crate::thumbnails::cached(project_or_video)
}

pub fn music_display_end(tracks: &[MusicTrack]) -> f64 {
    tracks
        .iter()
        .filter(|track| track.enabled)
        .map(|track| track.end_time)
        .fold(0.0, f64::max)
}

pub fn music_groups<'a>(
    tracks: impl IntoIterator<Item = &'a MusicTrack>,
) -> Vec<Vec<&'a MusicTrack>> {
    let mut groups: Vec<Vec<&MusicTrack>> = Vec::new();
    for track in tracks {
        let key = group_key(track);
        match groups
            .iter_mut()
            .find(|group| group.first().is_some_and(|first| group_key(first) == key))
        {
            Some(group) => group.push(track),
            None => groups.push(vec![track]),
        }
    }
    groups
}

pub fn group_key(track: &MusicTrack) -> &str {
    if track.group_id.is_empty() {
        return track.id.as_str();
    }
    track.group_id.as_str()
}

pub fn total_duration(segments: &[Segment], fallback: f64) -> f64 {
    if segments.is_empty() {
        return fallback.max(0.0);
    }
    segments.iter().map(Segment::timeline_duration).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unparseable_project_state_is_kept_once_before_defaults_replace_it() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("Recording.poratake");
        let state_path = project::editor_state_path(&project);
        std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();
        let written_by_a_newer_version = b"{\"version\": 2, \"segments\": \"\xff\"}";
        std::fs::write(&state_path, written_by_a_newer_version).unwrap();

        let (state, _) = load_state_with_camera_segments_presence(&project);
        let (reloaded, _) = load_state_with_camera_segments_presence(&project);

        assert_eq!(state, VideoEditorState::default());
        assert_eq!(reloaded, VideoEditorState::default());
        let copies: Vec<_> = std::fs::read_dir(state_path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(copies.len(), 1, "{copies:?}");
        assert_eq!(
            std::fs::read(&copies[0]).unwrap(),
            written_by_a_newer_version
        );
    }

    #[test]
    fn a_project_missing_any_key_loads_the_fresh_project_value() {
        let mismatches =
            crate::util::serde_defaults::missing_key_mismatches(&VideoEditorState::default());
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    #[test]
    fn loaded_camera_ranges_follow_video_duration_and_keep_valid_ranges() {
        let camera = |id: &str, start_time, end_time| CameraSegment {
            id: id.into(),
            start_time,
            end_time,
        };
        let mut state = VideoEditorState {
            source_duration: Some(8.0),
            segments: vec![Segment {
                speed: Some(2.0),
                ..Segment::spanning(8.0)
            }],
            camera_segments: vec![
                camera("valid", 1.0, 2.0),
                camera("crossing", 3.0, 6.0),
                camera("too-short", 3.95, 5.0),
                camera("after", 6.0, 7.0),
            ],
            ..VideoEditorState::default()
        };
        let original = state.clone();
        assert!(normalize_loaded_state(None, &mut state, 0.0, false).is_none());
        assert_eq!(state, original);
        let changes = normalize_loaded_state(None, &mut state, 8.0, false).unwrap();
        assert!(changes.camera_segments_changed);
        assert_eq!(
            state.camera_segments,
            vec![camera("valid", 1.0, 2.0), camera("crossing", 3.0, 4.0)]
        );
        assert!(
            !normalize_loaded_state(None, &mut state, 8.0, false)
                .unwrap()
                .camera_segments_changed
        );
    }

    #[test]
    fn camera_range_boundary_includes_enabled_first_frame() {
        let mut state = VideoEditorState {
            source_duration: Some(4.0),
            segments: vec![Segment::spanning(4.0)],
            camera_segments: vec![CameraSegment {
                id: "camera".into(),
                start_time: 3.0,
                end_time: 5.0,
            }],
            ..VideoEditorState::default()
        };
        state.first_frame.enabled = true;
        state.first_frame.image_data = Some("image".into());
        state.export_settings.frame_rate = "30".into();
        normalize_loaded_state(None, &mut state, 4.0, false).unwrap();
        assert_eq!(state.camera_segments[0].end_time, 4.0 + 1.0 / 30.0);
    }

    #[test]
    fn timeline_duration_accounts_for_speed() {
        let segment = Segment {
            id: "a".into(),
            original_start: 0.0,
            original_end: 10.0,
            trim_min_start: 0.0,
            trim_max_end: 10.0,
            speed: Some(2.0),
        };
        assert_eq!(segment.source_duration(), 10.0);
        assert_eq!(segment.timeline_duration(), 5.0);
        assert_eq!(total_duration(&[segment], 0.0), 5.0);
        assert_eq!(total_duration(&[], 12.0), 12.0);
    }

    #[test]
    fn strips_the_project_extension_from_display_names() {
        assert_eq!(
            project_display_name(Path::new("/tmp/Take 1.poratake")),
            "Take 1"
        );
        // This used to assert `clip.mp4`, which was the bug rather than the
        // contract: `getFileNameFromPath` strips whatever follows the last dot,
        // so a recording's extension never reaches the title bar.
        assert_eq!(project_display_name(Path::new("/tmp/clip.mp4")), "clip");
    }
}

#[cfg(test)]
mod music_tests {
    use super::*;

    fn track(id: &str, group: &str, enabled: bool, end: f64) -> MusicTrack {
        MusicTrack {
            id: id.into(),
            group_id: group.into(),
            enabled,
            end_time: end,
            ..MusicTrack::default()
        }
    }

    #[test]
    fn a_disabled_group_does_not_extend_timeline_reach() {
        let tracks = vec![
            track("a", "g1", true, 4.0),
            track("b", "g1", true, 8.0),
            track("c", "g2", false, 30.0),
        ];
        let groups = music_groups(&tracks);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].len(), 2);
        assert!(!groups[1][0].enabled);
        assert_eq!(music_display_end(&tracks), 8.0);
    }

    #[test]
    fn a_track_without_a_group_is_its_own_lane() {
        let tracks = vec![track("a", "", true, 1.0), track("b", "", true, 2.0)];
        assert_eq!(music_groups(&tracks).len(), 2);
    }

    #[test]
    fn the_timeline_height_survives_a_round_trip() {
        let mut state = VideoEditorState::default();
        assert_eq!(state.ui.timeline_height, None);
        state.ui.timeline_height = Some(180.0);
        let json = serde_json::to_string(&state).expect("serialize");
        let parsed: VideoEditorState = serde_json::from_str(&json).expect("parse");
        assert_eq!(parsed.ui.timeline_height, Some(180.0));
    }
}

#[cfg(test)]
mod duration_tests {
    use super::*;
    use crate::util::format::format_time;

    /// `handleBootstrapMetadata` fills the duration in from the decoded media,
    /// and a project with no saved duration has to end up with the decoded one
    /// or the timeline lays out against zero.
    #[test]
    fn a_project_without_a_saved_duration_has_nothing_to_lay_out() {
        let state = VideoEditorState::default();
        assert_eq!(state.source_duration, None);
        assert_eq!(
            total_duration(&state.segments, state.source_duration.unwrap_or(0.0)),
            0.0,
            "which is exactly why the decoded duration has to be adopted"
        );
    }

    /// And once it is adopted, the total follows it.
    #[test]
    fn adopting_the_decoded_duration_gives_the_timeline_its_length() {
        let state = VideoEditorState {
            source_duration: Some(3.0),
            ..VideoEditorState::default()
        };
        assert_eq!(
            total_duration(&state.segments, state.source_duration.unwrap_or(0.0)),
            3.0
        );
        assert_eq!(format_time(3.0), "0:03");
    }
}

#[cfg(test)]
mod display_name_tests {
    use super::*;

    #[test]
    fn a_recording_is_named_without_its_extension() {
        #[cfg(windows)]
        assert_eq!(
            project_display_name(Path::new(r"C:\clips\parity-clip.mp4")),
            "parity-clip"
        );
        assert_eq!(
            project_display_name(Path::new("/clips/Screen Recording 2026.mov")),
            "Screen Recording 2026"
        );
    }

    #[test]
    fn a_recording_inside_a_project_takes_the_project_name() {
        let path = format!("/clips/Demo{}/source.mp4", project::PROJECT_EXTENSION);
        assert_eq!(project_display_name(Path::new(&path)), "Demo");
    }

    #[test]
    fn a_project_path_itself_loses_only_the_project_extension() {
        let path = format!("/clips/Demo{}", project::PROJECT_EXTENSION);
        assert_eq!(project_display_name(Path::new(&path)), "Demo");
    }

    #[test]
    fn a_leading_dot_is_part_of_the_name_and_not_an_extension() {
        // `lastDot > 0` in the reference.
        assert_eq!(project_display_name(Path::new("/clips/.hidden")), ".hidden");
        assert_eq!(project_display_name(Path::new("/clips/noext")), "noext");
    }
}
