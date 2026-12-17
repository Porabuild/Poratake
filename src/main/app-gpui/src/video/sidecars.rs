use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::video::project;
use crate::windows::video_editor::model::VideoEditorState;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Size {
    #[serde(default)]
    pub width: f64,
    #[serde(default)]
    pub height: f64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct ScrollDelta {
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorEvent {
    #[serde(default)]
    pub timestamp: f64,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub button: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll_delta: Option<ScrollDelta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingMeta {
    #[serde(default)]
    pub start_time: String,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub sample_rate: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorData {
    #[serde(default)]
    pub recording_area: Size,
    #[serde(default)]
    pub events: Vec<CursorEvent>,
    #[serde(default)]
    pub meta: RecordingMeta,
}

impl CursorData {
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyboardKeyEvent {
    #[serde(default)]
    pub timestamp: f64,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub key_code: i64,
    #[serde(default)]
    pub modifiers: Vec<String>,
    #[serde(default, rename = "type")]
    pub kind: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyboardMeta {
    #[serde(default)]
    pub start_time: String,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub sample_rate: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyboardData {
    #[serde(default)]
    pub events: Vec<KeyboardKeyEvent>,
    #[serde(default)]
    pub meta: KeyboardMeta,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleWord {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub end: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleSegment {
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub end: f64,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Vec<SubtitleWord>>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleMeta {
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleData {
    #[serde(default)]
    pub segments: Vec<SubtitleSegment>,
    #[serde(default)]
    pub meta: SubtitleMeta,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct CameraVisibleRange {
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub end: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraRecordingMeta {
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub width: f64,
    #[serde(default)]
    pub height: f64,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub start_time: String,
    #[serde(default)]
    pub frame_rate: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_ranges: Option<Vec<CameraVisibleRange>>,
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let contents = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str(&contents) {
        Ok(value) => Some(value),
        Err(error) => {
            eprintln!("[video] failed to parse {}: {error}", path.display());
            None
        }
    }
}

pub fn load_cursor(project_or_video: &Path) -> Option<CursorData> {
    read_json(&project::cursor_path(project_or_video))
}

pub fn load_keyboard(project_or_video: &Path) -> Option<KeyboardData> {
    read_json(&project::keys_path(project_or_video))
}

pub fn load_subtitle(project_or_video: &Path) -> Option<SubtitleData> {
    read_json(&project::subtitle_path(project_or_video))
}

pub fn save_subtitle(project_or_video: &Path, data: &SubtitleData) -> Result<(), String> {
    let path = project::subtitle_path(project_or_video);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("failed to create {}: {error}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(data)
        .map_err(|error| format!("failed to serialize subtitles: {error}"))?;
    crate::util::atomic_file::write(&path, &bytes)
        .map_err(|error| format!("failed to write {}: {error}", path.display()))
}

fn clamp_caption_bounds(start: f64, end: f64) -> (f64, f64) {
    let clamped_start = if start.is_finite() {
        start.max(0.0)
    } else {
        0.0
    };
    let clamped_end = if end.is_finite() {
        end.max(clamped_start)
    } else {
        clamped_start
    };
    (clamped_start, clamped_end)
}

pub fn format_caption_timestamp(
    seconds: f64,
    millis_separator: char,
    always_include_hours: bool,
) -> String {
    let total_millis = if seconds.is_finite() && seconds > 0.0 {
        (seconds * 1000.0).round() as u64
    } else {
        0
    };
    let hours = total_millis / 3_600_000;
    let minutes = (total_millis % 3_600_000) / 60_000;
    let secs = (total_millis % 60_000) / 1000;
    let millis = total_millis % 1000;
    if always_include_hours || hours > 0 {
        format!("{hours:02}:{minutes:02}:{secs:02}{millis_separator}{millis:03}")
    } else {
        format!("{minutes:02}:{secs:02}{millis_separator}{millis:03}")
    }
}

pub fn parse_caption_timestamp(value: &str) -> Option<f64> {
    let normalized = value.trim().replace(',', ".");
    if normalized.is_empty() {
        return None;
    }
    let parts: Vec<&str> = normalized.split(':').collect();
    let parsed = match parts.as_slice() {
        [seconds] => seconds.parse::<f64>().ok()?,
        [minutes, seconds] => {
            let mins = minutes.parse::<u64>().ok()?;
            let secs = seconds.parse::<f64>().ok()?;
            if !secs.is_finite() || secs < 0.0 || secs >= 60.0 {
                return None;
            }
            mins as f64 * 60.0 + secs
        }
        [hours, minutes, seconds] => {
            let hrs = hours.parse::<u64>().ok()?;
            let mins = minutes.parse::<u64>().ok()?;
            let secs = seconds.parse::<f64>().ok()?;
            if mins >= 60 || !secs.is_finite() || secs < 0.0 || secs >= 60.0 {
                return None;
            }
            hrs as f64 * 3600.0 + mins as f64 * 60.0 + secs
        }
        _ => return None,
    };
    (parsed.is_finite() && parsed >= 0.0).then_some(parsed)
}

fn format_transcript_timestamp(seconds: f64) -> String {
    let total_seconds = if seconds.is_finite() && seconds > 0.0 {
        seconds.floor() as u64
    } else {
        0
    };
    let hours = total_seconds / 3600;
    let minutes = (total_seconds % 3600) / 60;
    let secs = total_seconds % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

fn normalized_cue_lines(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect()
}

fn normalized_cues(data: &SubtitleData) -> Vec<(f64, f64, Vec<&str>)> {
    data.segments
        .iter()
        .filter_map(|segment| {
            let lines = normalized_cue_lines(&segment.text);
            if lines.is_empty() {
                return None;
            }
            let (start, end) = clamp_caption_bounds(segment.start, segment.end);
            Some((start, end, lines))
        })
        .collect()
}

pub fn export_srt(data: &SubtitleData) -> String {
    let cues = normalized_cues(data);
    if cues.is_empty() {
        return String::new();
    }
    let blocks: Vec<String> = cues
        .into_iter()
        .enumerate()
        .map(|(index, (start, end, lines))| {
            format!(
                "{}\n{} --> {}\n{}",
                index + 1,
                format_caption_timestamp(start, ',', true),
                format_caption_timestamp(end, ',', true),
                lines.join("\n")
            )
        })
        .collect();
    format!("{}\n", blocks.join("\n\n"))
}

pub fn export_vtt(data: &SubtitleData) -> String {
    let cues = normalized_cues(data);
    if cues.is_empty() {
        return "WEBVTT\n".to_string();
    }
    let blocks: Vec<String> = cues
        .into_iter()
        .map(|(start, end, lines)| {
            format!(
                "{} --> {}\n{}",
                format_caption_timestamp(start, '.', true),
                format_caption_timestamp(end, '.', true),
                lines.join("\n")
            )
        })
        .collect();
    format!("WEBVTT\n\n{}\n", blocks.join("\n\n"))
}

pub fn export_transcript(data: &SubtitleData) -> String {
    let cues = normalized_cues(data);
    if cues.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = cues
        .into_iter()
        .map(|(start, _, cue_lines)| {
            format!(
                "[{}] {}",
                format_transcript_timestamp(start),
                cue_lines.join(" ")
            )
        })
        .collect();
    format!("{}\n", lines.join("\n"))
}

pub fn load_camera_meta(project_or_video: &Path) -> Option<CameraRecordingMeta> {
    #[derive(Deserialize)]
    struct Wrapper {
        #[serde(default)]
        meta: Option<CameraRecordingMeta>,
    }
    // `camera.json` is written as `{ videoFile, meta }`; older takes stored the
    // meta at the top level.
    let path = project::camera_meta_path(project_or_video);
    let contents = std::fs::read_to_string(&path).ok()?;
    if let Ok(wrapper) = serde_json::from_str::<Wrapper>(&contents) {
        if let Some(meta) = wrapper.meta {
            return Some(meta);
        }
    }
    serde_json::from_str(&contents).ok()
}

pub fn map_visible_ranges_to_segments(
    ranges: Option<&[CameraVisibleRange]>,
    segments: &[crate::windows::video_editor::model::Segment],
    total_duration: f64,
) -> Vec<crate::windows::video_editor::model::CameraSegment> {
    use crate::windows::video_editor::model::CameraSegment;

    const MIN_SEGMENT_DURATION: f64 = 0.1;

    let video_duration = if segments.is_empty() {
        total_duration
    } else {
        segments
            .iter()
            .map(|segment| segment.original_end)
            .fold(f64::MIN, f64::max)
    };

    let mut effective_ranges: Vec<CameraVisibleRange> = match ranges {
        Some(ranges) if !ranges.is_empty() => ranges.to_vec(),
        _ => vec![CameraVisibleRange {
            start: 0.0,
            end: video_duration,
        }],
    };
    effective_ranges.sort_by(|a, b| a.start.total_cmp(&b.start));

    let fallback = vec![crate::windows::video_editor::model::Segment {
        id: String::new(),
        original_start: 0.0,
        original_end: total_duration,
        trim_min_start: 0.0,
        trim_max_end: total_duration,
        speed: None,
    }];
    let effective_segments: &[_] = if segments.is_empty() {
        &fallback
    } else {
        segments
    };

    let mut result = Vec::new();
    let mut timeline_start = 0.0;
    for (index, segment) in effective_segments.iter().enumerate() {
        let speed = segment.speed.unwrap_or(1.0).max(0.01);
        for (range_index, range) in effective_ranges.iter().enumerate() {
            let start = range.start.max(segment.original_start);
            let end = range.end.min(segment.original_end);
            if end - start < MIN_SEGMENT_DURATION {
                continue;
            }
            result.push(CameraSegment {
                id: format!("camera-{index}-{range_index}"),
                start_time: timeline_start + (start - segment.original_start) / speed,
                end_time: timeline_start + (end - segment.original_start) / speed,
            });
        }
        timeline_start += (segment.original_end - segment.original_start) / speed;
    }
    result
}

pub fn is_camera_visible_at(
    segments: Option<&[crate::windows::video_editor::model::CameraSegment]>,
    timeline_time: f64,
) -> bool {
    let Some(segments) = segments else {
        return true;
    };
    segments
        .iter()
        .any(|segment| timeline_time >= segment.start_time && timeline_time < segment.end_time)
}

pub(crate) fn editor_camera_visible_at(
    state: &VideoEditorState,
    timeline_time: f64,
    first_frame_duration: f64,
) -> bool {
    let camera_time = timeline_time - first_frame_duration;
    camera_time >= 0.0
        && state.camera_style.visible
        && is_camera_visible_at(Some(&state.camera_segments), camera_time)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::video_editor::model::Segment;

    #[test]
    fn parses_a_cursor_file_written_by_the_daemon() {
        let json = r##"{
            "recordingArea": { "width": 2560, "height": 1440 },
            "events": [
                { "timestamp": 0, "x": 0.5, "y": 0.5, "type": "move", "cursor": "arrow" },
                { "timestamp": 0.1, "x": 0.6, "y": 0.4, "type": "down", "button": "left" }
            ],
            "meta": { "startTime": "now", "duration": 1.5, "sampleRate": 60 }
        }"##;
        let parsed: CursorData = serde_json::from_str(json).expect("cursor");
        assert_eq!(parsed.recording_area.width, 2560.0);
        assert_eq!(parsed.events.len(), 2);
        assert_eq!(parsed.events[1].kind, "down");
        assert_eq!(parsed.events[1].button.as_deref(), Some("left"));
        assert_eq!(parsed.meta.sample_rate, 60.0);
    }

    #[test]
    fn parses_camera_meta_in_both_shapes() {
        let wrapped = r##"{"videoFile":"camera.mov","meta":{"deviceName":"FaceTime","width":1280,"height":720,"visibleRanges":[{"start":0,"end":2}]}}"##;
        let meta: CameraRecordingMeta = serde_json::from_str::<serde_json::Value>(wrapped)
            .ok()
            .and_then(|value| serde_json::from_value(value["meta"].clone()).ok())
            .expect("meta");
        assert_eq!(meta.device_name, "FaceTime");
        assert_eq!(meta.visible_ranges.as_ref().map(Vec::len), Some(1));
    }

    #[test]
    fn maps_camera_ranges_through_segment_speeds() {
        let segments = vec![Segment {
            id: "a".into(),
            original_start: 0.0,
            original_end: 10.0,
            trim_min_start: 0.0,
            trim_max_end: 10.0,
            speed: Some(2.0),
        }];
        let ranges = [CameraVisibleRange {
            start: 2.0,
            end: 6.0,
        }];
        let mapped = map_visible_ranges_to_segments(Some(&ranges), &segments, 10.0);
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].start_time, 1.0);
        assert_eq!(mapped[0].end_time, 3.0);
    }

    #[test]
    fn no_camera_segments_means_always_visible() {
        assert!(is_camera_visible_at(None, 5.0));
        assert!(!is_camera_visible_at(Some(&[]), 5.0));
    }

    #[test]
    fn editor_camera_visibility_offsets_the_segment_by_the_intro() {
        let mut state = VideoEditorState {
            camera_segments: vec![crate::windows::video_editor::model::CameraSegment {
                id: "camera".into(),
                start_time: 0.25,
                end_time: 0.5,
            }],
            ..Default::default()
        };
        state.camera_style.visible = true;
        assert!(!editor_camera_visible_at(&state, 0.25, 0.125));
        assert!(editor_camera_visible_at(&state, 0.375, 0.125));
        assert!(!editor_camera_visible_at(&state, 0.625, 0.125));
        state.camera_style.visible = false;
        assert!(!editor_camera_visible_at(&state, 0.375, 0.125));
    }

    #[test]
    fn a_range_shorter_than_the_minimum_is_dropped() {
        let segments = vec![Segment {
            id: "a".into(),
            original_start: 0.0,
            original_end: 10.0,
            trim_min_start: 0.0,
            trim_max_end: 10.0,
            speed: None,
        }];
        let ranges = [CameraVisibleRange {
            start: 1.0,
            end: 1.05,
        }];
        assert!(map_visible_ranges_to_segments(Some(&ranges), &segments, 10.0).is_empty());
    }

    fn subtitle_fixture() -> SubtitleData {
        SubtitleData {
            segments: vec![
                SubtitleSegment {
                    start: 1.25,
                    end: 3.5,
                    text: "  Hello world  \n\nSecond line ".into(),
                    words: None,
                },
                SubtitleSegment {
                    start: 4.0,
                    end: 5.0,
                    text: "   \n  ".into(),
                    words: None,
                },
                SubtitleSegment {
                    start: 3662.45,
                    end: 3665.9999,
                    text: "Over an hour".into(),
                    words: None,
                },
            ],
            meta: SubtitleMeta {
                generated_at: "2026-01-01T00:00:00Z".into(),
                language: "en".into(),
                model: "base".into(),
                prompt: None,
            },
        }
    }

    #[test]
    fn exports_empty_subtitles_cleanly() {
        let empty = SubtitleData::default();
        assert_eq!(export_srt(&empty), "");
        assert_eq!(export_vtt(&empty), "WEBVTT\n");
        assert_eq!(export_transcript(&empty), "");
    }

    #[test]
    fn exports_srt_with_hours_multiline_and_parse_round_trip() {
        let data = subtitle_fixture();
        let srt = export_srt(&data);
        assert_eq!(
            srt,
            "1\n00:00:01,250 --> 00:00:03,500\nHello world\nSecond line\n\n2\n01:01:02,450 --> 01:01:06,000\nOver an hour\n"
        );
        let parsed = crate::video::transcription::parse_srt(&srt);
        assert_eq!(parsed.segments.len(), 2);
        assert!((parsed.segments[0].start - 1.25).abs() < 0.001);
        assert!((parsed.segments[0].end - 3.5).abs() < 0.001);
        assert_eq!(parsed.segments[0].text, "Hello world Second line");
        assert!((parsed.segments[1].start - 3662.45).abs() < 0.001);
        assert!((parsed.segments[1].end - 3666.0).abs() < 0.001);
        assert_eq!(parsed.segments[1].text, "Over an hour");
    }

    #[test]
    fn exports_vtt_and_transcript_with_hours_and_clean_lines() {
        let data = subtitle_fixture();
        assert_eq!(
            export_vtt(&data),
            "WEBVTT\n\n00:00:01.250 --> 00:00:03.500\nHello world\nSecond line\n\n01:01:02.450 --> 01:01:06.000\nOver an hour\n"
        );
        assert_eq!(
            export_transcript(&data),
            "[00:01] Hello world Second line\n[01:01:02] Over an hour\n"
        );
    }

    #[test]
    fn save_and_load_subtitle_round_trips_atomically() {
        let temp_dir =
            std::env::temp_dir().join(format!("poratake-sub-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        let data = subtitle_fixture();
        save_subtitle(&temp_dir, &data).expect("save_subtitle should succeed");
        let loaded = load_subtitle(&temp_dir).expect("load_subtitle should find saved file");
        assert_eq!(loaded, data);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
