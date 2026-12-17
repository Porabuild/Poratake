use super::layout::{should_persist_video_editor_size, video_editor_window_geometry};
use super::media::materialize_builtin_audio_tracks;
use super::*;

fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<gpui::Pixels> {
    Bounds {
        origin: gpui::point(px(x), px(y)),
        size: size(px(width), px(height)),
    }
}

#[test]
fn embedded_audio_requires_metadata_and_a_sidecar_does_not() {
    let directory = tempfile::tempdir().unwrap();
    let recording = directory.path().join("clip.mov");
    std::fs::write(&recording, []).unwrap();
    let empty = || VideoEditorState {
        source_duration: Some(4.),
        ..Default::default()
    };
    let mut state = empty();
    assert!(!materialize_builtin_audio_tracks(
        &mut state, &recording, false
    ));
    assert!(state.music_tracks.is_empty());

    assert!(materialize_builtin_audio_tracks(
        &mut state, &recording, true
    ));
    assert_eq!(state.music_tracks[0].name, "Audio");

    std::fs::write(project::system_audio_path(&recording), []).unwrap();
    let mut state = empty();
    assert!(materialize_builtin_audio_tracks(
        &mut state, &recording, false
    ));
    assert_eq!(state.music_tracks[0].name, "System Audio");
}

#[test]
fn fits_the_editor_and_minimum_size_inside_a_small_work_area() {
    let work_area = bounds(0.0, 0.0, 1024.0, 728.0);
    let (editor, minimum) = video_editor_window_geometry(work_area, None);

    assert_eq!(editor.size, size(px(984.0), px(688.0)));
    assert_eq!(minimum, editor.size);
    assert!(editor.left() >= work_area.left());
    assert!(editor.top() >= work_area.top());
    assert!(editor.right() <= work_area.right());
    assert!(editor.bottom() <= work_area.bottom());
}

#[test]
fn preserves_a_saved_size_that_fits_a_normal_work_area() {
    let work_area = bounds(-1920.0, 24.0, 1920.0, 1056.0);
    let (editor, minimum) = video_editor_window_geometry(work_area, Some((1600.0, 900.0)));

    assert_eq!(editor.size, size(px(1600.0), px(900.0)));
    assert_eq!(
        minimum,
        size(px(VIDEO_EDITOR_MIN_WIDTH), px(VIDEO_EDITOR_MIN_HEIGHT))
    );
    assert!(editor.left() >= work_area.left());
    assert!(editor.top() >= work_area.top());
    assert!(editor.right() <= work_area.right());
    assert!(editor.bottom() <= work_area.bottom());
}

#[test]
fn persists_changed_bounds_but_ignores_initial_and_maximized_bounds() {
    let opening_size = size(px(984.0), px(688.0));
    let mut last_size = opening_size;
    assert!(!should_persist_video_editor_size(
        &mut last_size,
        opening_size,
        false
    ));
    assert!(should_persist_video_editor_size(
        &mut last_size,
        size(px(800.0), px(600.0)),
        false
    ));
    assert!(!should_persist_video_editor_size(
        &mut last_size,
        size(px(1800.0), px(1000.0)),
        true
    ));
    assert!(should_persist_video_editor_size(
        &mut last_size,
        opening_size,
        false
    ));
}
