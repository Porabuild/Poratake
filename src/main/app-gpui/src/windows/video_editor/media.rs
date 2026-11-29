use super::{model, VideoEditorState, PROGRESS_TWEEN_MS};

pub(super) fn tween_progress(current: f32, target: f32, tick_ms: u64) -> f32 {
    let factor = 1.0 - (-(tick_ms as f32) / PROGRESS_TWEEN_MS as f32).exp();
    match (target - current).abs() < 0.001 {
        true => target,
        false => current + (target - current) * factor,
    }
}

pub(super) fn subtitle_summary(data: &crate::video::sidecars::SubtitleData) -> String {
    let mut summary = format!("{} segments", data.segments.len());
    if !data.meta.model.is_empty() {
        summary.push_str(&format!(" \u{b7} Generated with {} model", data.meta.model));
    }
    if data
        .meta
        .prompt
        .as_deref()
        .is_some_and(|prompt| !prompt.trim().is_empty())
    {
        summary.push_str(" \u{b7} Using custom prompt");
    }
    summary
}

pub(super) fn format_export_duration(seconds: f64) -> String {
    let total = seconds.round().max(0.0) as u64;
    let minutes = total / 60;
    let rest = total % 60;
    match minutes {
        0 => format!("{rest}s"),
        _ => format!("{minutes}m {rest}s"),
    }
}

pub(super) fn first_frame_duration(state: &VideoEditorState) -> f64 {
    if !state.first_frame.enabled || state.first_frame.image_data.is_none() {
        return 0.0;
    }
    1.0 / crate::video::export::frame_rate(state).max(1) as f64
}

pub(super) fn materialize_builtin_audio_tracks(
    state: &mut VideoEditorState,
    project: &std::path::Path,
    include_embedded: bool,
) -> bool {
    let duration = state.source_duration.unwrap_or_else(|| {
        state
            .segments
            .iter()
            .map(|segment| segment.original_end)
            .fold(0.0, f64::max)
    });
    if duration <= 0.0 {
        return false;
    }
    let sources = crate::video::audio_tracks::Sources::resolve(project);
    let mut built_in = Vec::new();
    if sources.system.is_some() && (!sources.system_is_embedded || include_embedded) {
        let name = match sources.system_is_embedded {
            true => "Audio",
            false => "System Audio",
        };
        built_in.push((
            crate::video::audio_tracks::SYSTEM_TRACK_ID,
            crate::video::audio_tracks::SYSTEM_SOURCE,
            name,
        ));
    }
    if sources.mic.is_some() {
        built_in.push((
            crate::video::audio_tracks::MIC_TRACK_ID,
            crate::video::audio_tracks::MIC_SOURCE,
            "Microphone",
        ));
    }

    let mut added = false;
    for (index, (id, source, name)) in built_in.into_iter().enumerate() {
        if state
            .music_tracks
            .iter()
            .any(|track| track.source == source)
        {
            continue;
        }
        state.music_tracks.insert(
            index.min(state.music_tracks.len()),
            model::MusicTrack {
                id: id.to_string(),
                group_id: id.to_string(),
                name: name.to_string(),
                source: source.to_string(),
                file_name: String::new(),
                volume: 1.0,
                enabled: true,
                start_time: 0.0,
                end_time: duration,
                original_duration: duration,
                trim_start: 0.0,
                trim_end: 0.0,
                speed: 1.0,
            },
        );
        added = true;
    }
    added
}
