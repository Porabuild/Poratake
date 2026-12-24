use super::layout::sidebar_animation_visibility;
use super::media::{format_export_duration, tween_progress};
use super::*;
use crate::ui::chrome;
use herogpui::test::TestWindowExt;

fn test_state(cx: &mut gpui::TestAppContext, dir: &std::path::Path) {
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.join("config.json")).expect("load config"),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));
}

#[herogpui::test]
fn reveal_project_uses_the_platform_file_manager(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Reveal Me.poratake");
    let editor = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(None, cx));

    editor
        .update(cx, |editor, _, cx| {
            editor.path = Some(project.clone());
            editor.reveal_project(cx);
        })
        .unwrap();
    cx.run_until_parked();

    assert_eq!(cx.revealed_paths(), vec![project]);
}

#[herogpui::test]
fn desktop_wallpaper_waits_for_the_open_wallpaper_panel(cx: &mut gpui::TestAppContext) {
    use crate::system::capabilities::{is_supported, Feature};

    if !is_supported(Feature::DesktopWallpaper) {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(None, cx));
    cx.refresh().unwrap();
    cx.run_until_parked();
    window
        .update(cx, |editor, _, cx| {
            assert!(editor.desktop_wallpaper_preview.is_none());
            editor.activate_tab(SidebarTab::Wallpaper, cx);
            editor.toggle_sidebar(cx);
        })
        .unwrap();
    cx.refresh().unwrap();
    cx.run_until_parked();
    window
        .update(cx, |editor, _, cx| {
            assert!(editor.desktop_wallpaper_preview.is_none());
            editor.toggle_sidebar(cx);
        })
        .unwrap();
    cx.refresh().unwrap();
    cx.run_until_parked();
    window
        .update(cx, |editor, _, _| {
            assert!(editor.desktop_wallpaper_preview.is_some())
        })
        .unwrap();
}

#[herogpui::test]
fn the_audio_panel_mutes_and_restores_every_clip_in_the_group(cx: &mut gpui::TestAppContext) {
    use crate::video::audio_tracks::{stems, Sources, MIC_SOURCE, SYSTEM_SOURCE};
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Split audio.poratake");
    std::fs::create_dir(&project).unwrap();
    let mut state = VideoEditorState {
        source_duration: Some(4.0),
        segments: vec![model::Segment::spanning(4.0)],
        music_tracks: vec![
            model::MusicTrack {
                id: "first".into(),
                group_id: "split".into(),
                name: "Split track".into(),
                source: SYSTEM_SOURCE.into(),
                enabled: false,
                end_time: 2.0,
                ..Default::default()
            },
            model::MusicTrack {
                id: "second".into(),
                group_id: "split".into(),
                name: "Split track".into(),
                source: SYSTEM_SOURCE.into(),
                start_time: 2.0,
                end_time: 4.0,
                ..Default::default()
            },
            model::MusicTrack {
                id: "independent".into(),
                name: "Independent track".into(),
                source: MIC_SOURCE.into(),
                end_time: 1.0,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    state.ui.sidebar_open = true;
    state.ui.sidebar_tab = SidebarTab::Audio.id().into();
    model::save_state(&project, &state);
    let (editor, cx) =
        cx.add_window_view(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));
    cx.simulate_resize(size(px(1200.0), px(900.0)));
    cx.settle();
    assert!(cx.debug_bounds("timeline-clip-first").is_none());
    cx.expect("timeline-clip-second");
    let switch = cx.expect("music-enabled-split").center();

    cx.simulate_click(switch, gpui::Modifiers::none());
    cx.settle();
    cx.update(|_, cx| {
        let tracks = &editor.read(cx).state.music_tracks;
        assert!(!tracks[0].enabled && !tracks[1].enabled);
        assert!(tracks[2].enabled);
    });
    assert!(cx.debug_bounds("timeline-lane-split").is_none());
    cx.expect("timeline-clip-independent");

    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.undo(cx)));
    cx.settle();
    assert!(cx.debug_bounds("timeline-clip-first").is_none());
    cx.expect("timeline-clip-second");

    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.redo(cx)));
    cx.settle();
    assert!(cx.debug_bounds("timeline-lane-split").is_none());
    cx.update(|_, cx| {
        editor.update(cx, |editor, _| assert!(editor.flush_pending_state()));
    });
    let saved = model::load_state(&project);
    assert!(!saved.music_tracks[0].enabled && !saved.music_tracks[1].enabled);
    assert!(saved.music_tracks[2].enabled);
    let sources = Sources {
        system: Some(project.join("system.m4a")),
        mic: Some(project.join("mic.m4a")),
        ..Default::default()
    };
    let muted = stems(&sources, &saved, 4.0);
    assert_eq!(muted.len(), 1);
    assert_eq!(muted[0].id, "independent");

    let switch = cx.expect("music-enabled-split").center();
    cx.simulate_click(switch, gpui::Modifiers::none());
    cx.settle();
    cx.expect("timeline-clip-first");
    cx.expect("timeline-clip-second");
    cx.update(|_, cx| {
        let state = &editor.read(cx).state;
        assert!(state.music_tracks.iter().all(|track| track.enabled));
        assert_eq!(stems(&sources, state, 4.0).len(), 3);
    });
}

#[herogpui::test]
fn loaded_empty_timeline_uses_saved_duration_without_rewriting_project_on_open(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Legacy.poratake");
    std::fs::create_dir(&project).unwrap();
    let saved_state = VideoEditorState {
        source_duration: Some(8.0),
        segments: Vec::new(),
        ..VideoEditorState::default()
    };
    model::save_state(&project, &saved_state);
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));

    window
        .update(cx, |editor, _, cx| {
            assert!(editor.state.segments.is_empty());
            editor.adopt_source_duration(12.0, cx);
            assert_eq!(editor.state.source_duration, Some(8.0));
            assert_eq!(editor.state.segments, [model::Segment::spanning(8.0)]);
            assert_eq!(editor.total_duration(), 8.0);
        })
        .unwrap();
    assert_eq!(model::load_state(&project), saved_state);
}

#[herogpui::test]
fn loaded_timeline_keeps_valid_edits_and_uses_decoded_duration_when_saved_duration_is_invalid(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Edited.poratake");
    std::fs::create_dir(&project).unwrap();
    let valid = model::Segment {
        id: "kept-edit".into(),
        original_start: 1.0,
        original_end: 3.0,
        trim_min_start: 0.5,
        trim_max_end: 3.5,
        speed: Some(1.5),
    };
    let zoom = model::ZoomSegment {
        id: "kept-zoom".into(),
        start_time: 1.0,
        end_time: 2.0,
        ..model::ZoomSegment::default()
    };
    let saved_state = VideoEditorState {
        source_duration: Some(8.0),
        segments: vec![
            valid.clone(),
            model::Segment {
                id: "negative-start".into(),
                original_start: -1.0,
                original_end: 2.0,
                ..model::Segment::default()
            },
            model::Segment {
                id: "past-end".into(),
                original_start: 7.0,
                original_end: 9.0,
                ..model::Segment::default()
            },
            model::Segment {
                id: "reversed".into(),
                original_start: 5.0,
                original_end: 4.0,
                ..model::Segment::default()
            },
        ],
        zoom_segments: vec![zoom.clone()],
        ..VideoEditorState::default()
    };
    model::save_state(&project, &saved_state);
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));

    window
        .update(cx, |editor, _, cx| {
            editor.adopt_source_duration(12.0, cx);
            assert_eq!(editor.state.source_duration, Some(8.0));
            assert_eq!(editor.state.segments, [valid]);
            assert_eq!(editor.state.zoom_segments, [zoom]);
            assert_eq!(editor.total_duration(), 2.0 / 1.5);
        })
        .unwrap();
    assert_eq!(model::load_state(&project), saved_state);

    let invalid_project = directory.path().join("InvalidDuration.poratake");
    std::fs::create_dir(&invalid_project).unwrap();
    let invalid_saved_state = VideoEditorState {
        source_duration: Some(-1.0),
        segments: Vec::new(),
        ..VideoEditorState::default()
    };
    model::save_state(&invalid_project, &invalid_saved_state);
    let invalid =
        cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(invalid_project.clone()), cx));
    invalid
        .update(cx, |editor, _, cx| {
            editor.adopt_source_duration(6.0, cx);
            assert_eq!(editor.state.source_duration, Some(6.0));
            assert_eq!(editor.state.segments, [model::Segment::spanning(6.0)]);
        })
        .unwrap();
    assert_eq!(model::load_state(&invalid_project), invalid_saved_state);
}

#[herogpui::test]
fn invalid_saved_duration_with_audio_sidecar_is_recovered_without_rewriting_state(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("InvalidDurationWithAudio.poratake");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        project.join(crate::video::project::SYSTEM_AUDIO),
        b"fixture audio",
    )
    .unwrap();
    let saved_state = VideoEditorState {
        source_duration: Some(-1.0),
        segments: vec![model::Segment::spanning(3.0)],
        ..VideoEditorState::default()
    };
    model::save_state(&project, &saved_state);
    let state_path = crate::video::project::editor_state_path(&project);
    let original_bytes = std::fs::read(&state_path).unwrap();
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));

    window
        .update(cx, |editor, _, cx| {
            editor.adopt_source_duration(6.0, cx);
            assert_eq!(editor.state.source_duration, Some(6.0));
            assert_eq!(editor.state.segments, [model::Segment::spanning(3.0)]);
            assert!(editor
                .state
                .music_tracks
                .iter()
                .any(|track| track.source == crate::video::audio_tracks::SYSTEM_SOURCE));
        })
        .unwrap();
    cx.executor().advance_clock(SAVE_DEBOUNCE * 3);
    cx.run_until_parked();

    assert_eq!(std::fs::read(state_path).unwrap(), original_bytes);
    assert_eq!(model::load_state(&project), saved_state);
}

#[herogpui::test]
fn camera_ranges_map_after_timeline_normalization_and_preserve_saved_camera_edits(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("CameraRanges.poratake");
    std::fs::create_dir(&project).unwrap();
    let valid = model::Segment {
        id: "valid-later".into(),
        original_start: 1.0,
        original_end: 3.0,
        trim_min_start: 1.0,
        trim_max_end: 3.0,
        speed: None,
    };
    let saved_state = VideoEditorState {
        source_duration: Some(4.0),
        segments: vec![
            model::Segment {
                id: "invalid-leading".into(),
                original_start: -1.0,
                original_end: 0.5,
                ..model::Segment::default()
            },
            valid.clone(),
        ],
        ..VideoEditorState::default()
    };
    model::save_state(&project, &saved_state);
    let state_path = crate::video::project::editor_state_path(&project);
    let mut legacy_state = serde_json::to_value(&saved_state).unwrap();
    legacy_state
        .as_object_mut()
        .unwrap()
        .remove("cameraSegments");
    let original_state_bytes = serde_json::to_vec_pretty(&legacy_state).unwrap();
    std::fs::write(&state_path, &original_state_bytes).unwrap();
    let camera_meta = crate::video::project::camera_meta_path(&project);
    let camera_meta_contents = r#"{"duration":4.0,"visibleRanges":[{"start":1.25,"end":1.75}]}"#;
    std::fs::write(&camera_meta, camera_meta_contents).unwrap();
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));

    window
        .update(cx, |editor, _, cx| {
            editor.adopt_source_duration(4.0, cx);
            assert_eq!(editor.state.segments, [valid]);
            assert_eq!(
                editor.state.camera_segments,
                [model::CameraSegment {
                    id: "camera-0-0".into(),
                    start_time: 0.25,
                    end_time: 0.75,
                }]
            );
        })
        .unwrap();
    assert_eq!(std::fs::read(&state_path).unwrap(), original_state_bytes);
    assert_eq!(
        std::fs::read(&camera_meta).unwrap(),
        camera_meta_contents.as_bytes()
    );

    let edited_project = directory.path().join("SavedCameraEdits.poratake");
    std::fs::create_dir(&edited_project).unwrap();
    let saved_camera_edit = model::CameraSegment {
        id: "user-camera-edit".into(),
        start_time: 0.4,
        end_time: 1.2,
    };
    let edited_state = VideoEditorState {
        source_duration: Some(4.0),
        segments: vec![model::Segment::spanning(4.0)],
        camera_segments: vec![saved_camera_edit.clone()],
        ..VideoEditorState::default()
    };
    model::save_state(&edited_project, &edited_state);
    let edited_state_path = crate::video::project::editor_state_path(&edited_project);
    let edited_state_bytes = std::fs::read(&edited_state_path).unwrap();
    std::fs::write(
        crate::video::project::camera_meta_path(&edited_project),
        camera_meta_contents,
    )
    .unwrap();
    let edited =
        cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(edited_project.clone()), cx));
    edited
        .update(cx, |editor, _, cx| {
            editor.adopt_source_duration(4.0, cx);
            assert_eq!(editor.state.camera_segments, [saved_camera_edit]);
        })
        .unwrap();
    assert_eq!(
        std::fs::read(&edited_state_path).unwrap(),
        edited_state_bytes
    );
    assert_eq!(model::load_state(&edited_project), edited_state);

    let empty_project = directory.path().join("SavedEmptyCameraTrack.poratake");
    std::fs::create_dir(&empty_project).unwrap();
    let empty_state = VideoEditorState {
        source_duration: Some(4.0),
        segments: vec![model::Segment::spanning(4.0)],
        camera_segments: Vec::new(),
        ..VideoEditorState::default()
    };
    model::save_state(&empty_project, &empty_state);
    let empty_state_path = crate::video::project::editor_state_path(&empty_project);
    let empty_state_bytes = std::fs::read(&empty_state_path).unwrap();
    std::fs::write(
        crate::video::project::camera_meta_path(&empty_project),
        camera_meta_contents,
    )
    .unwrap();
    let empty =
        cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(empty_project.clone()), cx));
    empty
        .update(cx, |editor, _, cx| {
            editor.adopt_source_duration(4.0, cx);
            assert!(editor.state.camera_segments.is_empty());
        })
        .unwrap();
    assert_eq!(std::fs::read(&empty_state_path).unwrap(), empty_state_bytes);

    let edit_project = directory.path().join("CameraEditedDuringLoad.poratake");
    std::fs::create_dir(&edit_project).unwrap();
    let mut missing_camera_state = serde_json::to_value(VideoEditorState {
        source_duration: Some(4.0),
        segments: vec![model::Segment::spanning(4.0)],
        ..VideoEditorState::default()
    })
    .unwrap();
    missing_camera_state
        .as_object_mut()
        .unwrap()
        .remove("cameraSegments");
    let state_path = crate::video::project::editor_state_path(&edit_project);
    let original_state_bytes = serde_json::to_vec_pretty(&missing_camera_state).unwrap();
    std::fs::write(&state_path, &original_state_bytes).unwrap();
    std::fs::write(
        crate::video::project::camera_meta_path(&edit_project),
        camera_meta_contents,
    )
    .unwrap();
    let editing =
        cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(edit_project.clone()), cx));
    editing
        .update(cx, |editor, _, cx| {
            editor.add_clip(TrackKind::Camera, 0.5, 1.0, cx);
            assert_eq!(editor.state.camera_segments.len(), 1);
            editor.undo(cx);
            assert!(editor.state.camera_segments.is_empty());
            editor.adopt_source_duration(4.0, cx);
            assert!(editor.state.camera_segments.is_empty());
        })
        .unwrap();
    assert_eq!(std::fs::read(&state_path).unwrap(), original_state_bytes);

    let persisted_project = directory.path().join("CameraNotLoadedYet.poratake");
    std::fs::create_dir(&persisted_project).unwrap();
    let mut legacy_state = serde_json::to_value(VideoEditorState {
        source_duration: Some(4.0),
        segments: vec![model::Segment::spanning(4.0)],
        ..VideoEditorState::default()
    })
    .unwrap();
    legacy_state
        .as_object_mut()
        .unwrap()
        .remove("cameraSegments");
    let persisted_state_path = crate::video::project::editor_state_path(&persisted_project);
    std::fs::write(
        &persisted_state_path,
        serde_json::to_vec_pretty(&legacy_state).unwrap(),
    )
    .unwrap();
    std::fs::write(
        crate::video::project::camera_meta_path(&persisted_project),
        camera_meta_contents,
    )
    .unwrap();
    let before_adoption =
        cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(persisted_project.clone()), cx));
    before_adoption
        .update(cx, |editor, _, cx| editor.toggle_sidebar(cx))
        .unwrap();
    cx.executor().advance_clock(SAVE_DEBOUNCE * 3);
    cx.run_until_parked();
    let persisted_value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&persisted_state_path).unwrap()).unwrap();
    assert!(persisted_value.get("cameraSegments").is_none());
    assert_eq!(persisted_value["ui"]["sidebarOpen"], false);
    let persisted_bytes = std::fs::read(&persisted_state_path).unwrap();
    let reopened =
        cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(persisted_project.clone()), cx));
    reopened
        .update(cx, |editor, _, cx| {
            editor.adopt_source_duration(4.0, cx);
            assert_eq!(
                editor.state.camera_segments,
                [model::CameraSegment {
                    id: "camera-0-0".into(),
                    start_time: 1.25,
                    end_time: 1.75,
                }]
            );
        })
        .unwrap();
    assert_eq!(
        std::fs::read(&persisted_state_path).unwrap(),
        persisted_bytes
    );
}

#[herogpui::test]
fn saved_camera_ranges_do_not_rewrite_the_project_on_open(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("CameraBeyondEnd.poratake");
    std::fs::create_dir(&project).unwrap();
    let state = VideoEditorState {
        source_duration: Some(4.0),
        segments: vec![model::Segment::spanning(4.0)],
        camera_segments: vec![
            model::CameraSegment {
                id: "crossing".into(),
                start_time: 3.0,
                end_time: 6.0,
            },
            model::CameraSegment {
                id: "after".into(),
                start_time: 6.0,
                end_time: 7.0,
            },
        ],
        music_tracks: vec![model::MusicTrack {
            id: "long-music".into(),
            start_time: 0.0,
            end_time: 8.0,
            ..model::MusicTrack::default()
        }],
        ..VideoEditorState::default()
    };
    model::save_state(&project, &state);
    let path = crate::video::project::editor_state_path(&project);
    let original = std::fs::read(&path).unwrap();
    let editor = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project), cx));
    editor
        .update(cx, |editor, _, cx| {
            editor.adopt_source_duration(4.0, cx);
            let tracks = editor.tracks(true);
            let camera = tracks
                .iter()
                .find(|track| track.kind == TrackKind::Camera)
                .unwrap();
            assert_eq!(
                camera
                    .clips
                    .iter()
                    .map(|clip| (clip.id.to_string(), clip.start, clip.duration))
                    .collect::<Vec<_>>(),
                vec![("crossing".to_string(), 3.0, 1.0)]
            );
            assert_eq!(editor.total_duration(), 4.0);
            assert_eq!(editor.display_duration(), 8.0);
        })
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), original);
}

#[herogpui::test]
fn changing_video_speed_retimes_overlay_tracks_and_undoes_together(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let editor = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(None, cx));
    editor
        .update(cx, |editor, _, cx| {
            let mut first = model::Segment::spanning(4.0);
            first.id = "first".into();
            let mut second = model::Segment::spanning(8.0);
            second.id = "second".into();
            second.original_start = 4.0;
            second.trim_min_start = 4.0;
            editor.state = VideoEditorState {
                source_duration: Some(8.0),
                segments: vec![first, second],
                zoom_segments: vec![model::ZoomSegment {
                    id: "zoom".into(),
                    start_time: 1.0,
                    end_time: 3.0,
                    ..model::ZoomSegment::default()
                }],
                camera_segments: vec![model::CameraSegment {
                    id: "camera".into(),
                    start_time: 3.0,
                    end_time: 5.0,
                }],
                drawing_segments: vec![model::DrawingSegment {
                    id: "drawing".into(),
                    start_time: 4.5,
                    end_time: 6.0,
                    ..model::DrawingSegment::default()
                }],
                ..VideoEditorState::default()
            };
            let original = editor.state.clone();
            editor.selected_clip = Some("first".into());
            editor.set_selected_segment_speed(2.0, cx);
            assert_eq!(editor.total_duration(), 6.0);
            assert_eq!(
                (
                    editor.state.zoom_segments[0].start_time,
                    editor.state.zoom_segments[0].end_time
                ),
                (0.5, 1.5)
            );
            assert_eq!(
                (
                    editor.state.camera_segments[0].start_time,
                    editor.state.camera_segments[0].end_time
                ),
                (1.5, 3.0)
            );
            assert_eq!(
                (
                    editor.state.drawing_segments[0].start_time,
                    editor.state.drawing_segments[0].end_time
                ),
                (2.5, 4.0)
            );
            let edited = editor.state.clone();
            editor.undo(cx);
            assert_eq!(editor.state, original);
            editor.redo(cx);
            assert_eq!(editor.state, edited);
        })
        .unwrap();
}

#[herogpui::test]
fn deleting_video_clips_bounds_overlays_and_undo_restores_them(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let editor = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(None, cx));
    editor
        .update(cx, |editor, _, cx| {
            let mut first = model::Segment::spanning(4.0);
            first.id = "first".into();
            let mut second = model::Segment::spanning(8.0);
            second.id = "second".into();
            second.original_start = 4.0;
            second.trim_min_start = 4.0;
            editor.state = VideoEditorState {
                source_duration: Some(8.0),
                segments: vec![first, second],
                zoom_segments: vec![model::ZoomSegment {
                    id: "zoom".into(),
                    start_time: 3.0,
                    end_time: 6.0,
                    ..Default::default()
                }],
                camera_segments: vec![model::CameraSegment {
                    id: "camera".into(),
                    start_time: 6.0,
                    end_time: 7.0,
                }],
                drawing_segments: vec![model::DrawingSegment {
                    id: "drawing".into(),
                    start_time: 3.0,
                    end_time: 7.0,
                    ..Default::default()
                }],
                ..Default::default()
            };
            let before = editor.state.clone();
            editor.selected_clip = Some("second".into());
            editor.delete_selected_segment(cx);
            assert_eq!(editor.state.zoom_segments[0].end_time, 4.0);
            assert!(editor.state.camera_segments.is_empty());
            assert_eq!(editor.state.drawing_segments[0].end_time, 4.0);
            let after = editor.state.clone();
            editor.undo(cx);
            assert_eq!(editor.state, before);
            editor.redo(cx);
            assert_eq!(editor.state, after);
        })
        .unwrap();
}

#[herogpui::test]
fn trimming_video_back_and_forth_keeps_overlay_history(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let editor = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(None, cx));
    editor
        .update(cx, |editor, _, cx| {
            let mut segment = model::Segment::spanning(8.0);
            segment.id = "video".into();
            editor.state = VideoEditorState {
                source_duration: Some(8.0),
                segments: vec![segment],
                camera_segments: vec![model::CameraSegment {
                    id: "camera".into(),
                    start_time: 3.0,
                    end_time: 7.0,
                }],
                ..Default::default()
            };
            let before = editor.state.clone();
            editor.begin_clip_drag(
                ClipDrag {
                    id: "video".into(),
                    kind: TrackKind::Video,
                    mode: DragMode::ResizeEnd,
                    grab_offset: 0.0,
                },
                cx,
            );
            editor.update_clip_drag(4.0, cx);
            assert_eq!(editor.state.camera_segments[0].end_time, 4.0);
            editor.update_clip_drag(6.0, cx);
            assert_eq!(editor.state.camera_segments[0].end_time, 6.0);
            editor.end_clip_drag(cx);
            let after = editor.state.clone();
            editor.undo(cx);
            assert_eq!(editor.state, before);
            editor.redo(cx);
            assert_eq!(editor.state, after);
        })
        .unwrap();
}

#[herogpui::test]
fn repeated_start_trim_moves_follow_the_pointer_without_accumulating(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let editor = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(None, cx));
    editor
        .update(cx, |editor, _, cx| {
            let mut segment = model::Segment::spanning(8.0);
            segment.id = "video".into();
            editor.state = VideoEditorState {
                source_duration: Some(8.0),
                segments: vec![segment],
                ..Default::default()
            };
            let before = editor.state.clone();
            editor.begin_clip_drag(
                ClipDrag {
                    id: "video".into(),
                    kind: TrackKind::Video,
                    mode: DragMode::ResizeStart,
                    grab_offset: 0.25,
                },
                cx,
            );
            editor.update_clip_drag(1.25, cx);
            assert_eq!(editor.state.segments[0].original_start, 1.0);
            editor.update_clip_drag(2.25, cx);
            assert_eq!(editor.state.segments[0].original_start, 2.0);
            editor.update_clip_drag(0.25, cx);
            assert_eq!(editor.state, before);
            editor.end_clip_drag(cx);
            assert!(editor.history.is_empty());
        })
        .unwrap();
}

#[herogpui::test]
fn timeline_pointer_can_shorten_and_extend_video_in_one_drag(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut editor = VideoEditorWindow::new_for_test(None, cx);
        let mut segment = model::Segment::spanning(8.0);
        segment.id = "video".into();
        editor.state = VideoEditorState {
            source_duration: Some(8.0),
            segments: vec![segment],
            ..Default::default()
        };
        editor.pixels_per_second = 40.0;
        editor
    });
    cx.settle();
    let handle = cx.expect("clip-handle-video-end");
    let start = handle.center();
    let shortened = gpui::point(start.x - px(160.0), start.y);
    let extended = gpui::point(start.x - px(80.0), start.y);
    cx.simulate_mouse_move(start, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(
        shortened,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.settle();
    assert!((cx.update(|_, cx| editor.read(cx).state.segments[0].original_end) - 4.0).abs() < 0.02);
    cx.simulate_mouse_move(
        extended,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.settle();
    assert!((cx.update(|_, cx| editor.read(cx).state.segments[0].original_end) - 6.0).abs() < 0.02);
    cx.simulate_mouse_up(extended, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.settle();
    let start = cx.expect("clip-handle-video-start").center();
    let first = gpui::point(start.x + px(40.0), start.y);
    let second = gpui::point(start.x + px(80.0), start.y);
    cx.simulate_mouse_move(start, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(
        first,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.settle();
    assert!(
        (cx.update(|_, cx| editor.read(cx).state.segments[0].original_start) - 1.0).abs() < 0.02
    );
    cx.simulate_mouse_move(
        second,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.settle();
    assert!(
        (cx.update(|_, cx| editor.read(cx).state.segments[0].original_start) - 2.0).abs() < 0.02
    );
    cx.simulate_mouse_move(
        start,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.settle();
    let restored = cx.update(|_, cx| editor.read(cx).state.segments[0].original_start);
    assert!(restored.abs() < 0.02);
    cx.simulate_mouse_move(start, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(
        first,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(first, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.settle();
    assert!(
        (cx.update(|_, cx| editor.read(cx).state.segments[0].original_start) - 1.0).abs() < 0.02
    );
    let trimmed_start = cx.expect("clip-handle-video-start").center();
    let restored_start = gpui::point(trimmed_start.x - px(40.0), trimmed_start.y);
    cx.simulate_mouse_move(trimmed_start, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(
        trimmed_start,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        restored_start,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        restored_start,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.settle();
    let restored = cx.update(|_, cx| editor.read(cx).state.segments[0].original_start);
    assert!(
        restored.abs() < 0.02,
        "restored start: {restored}, handle: {trimmed_start:?}, pointer: {restored_start:?}"
    );
}

#[herogpui::test]
fn zoom_and_camera_ranges_reject_overlapping_adds_and_drags(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let editor = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(None, cx));
    editor
        .update(cx, |editor, _, cx| {
            editor.state = VideoEditorState {
                source_duration: Some(10.0),
                segments: vec![model::Segment::spanning(10.0)],
                zoom_segments: vec![
                    model::ZoomSegment {
                        id: "z1".into(),
                        start_time: 1.0,
                        end_time: 3.0,
                        ..Default::default()
                    },
                    model::ZoomSegment {
                        id: "z2".into(),
                        start_time: 4.0,
                        end_time: 6.0,
                        ..Default::default()
                    },
                ],
                camera_segments: vec![
                    model::CameraSegment {
                        id: "c1".into(),
                        start_time: 1.0,
                        end_time: 3.0,
                    },
                    model::CameraSegment {
                        id: "c2".into(),
                        start_time: 4.0,
                        end_time: 6.0,
                    },
                ],
                ..Default::default()
            };
            let before = editor.state.clone();
            editor.add_clip(TrackKind::Zoom, 2.0, 4.0, cx);
            editor.add_clip(TrackKind::Camera, 2.0, 4.0, cx);
            assert_eq!(editor.state, before);
            for (kind, id) in [(TrackKind::Zoom, "z1"), (TrackKind::Camera, "c1")] {
                editor.begin_clip_drag(
                    ClipDrag {
                        kind,
                        id: id.into(),
                        mode: DragMode::Move,
                        grab_offset: 0.0,
                    },
                    cx,
                );
                editor.update_clip_drag(3.0, cx);
                editor.end_clip_drag(cx);
                assert_eq!(editor.state, before);
                editor.begin_clip_drag(
                    ClipDrag {
                        kind,
                        id: id.into(),
                        mode: DragMode::ResizeEnd,
                        grab_offset: 0.0,
                    },
                    cx,
                );
                editor.update_clip_drag(5.0, cx);
                editor.end_clip_drag(cx);
                assert_eq!(editor.state, before);
            }
        })
        .unwrap();
}

#[herogpui::test]
fn reopening_a_project_does_not_reuse_drawing_or_annotation_ids(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("ExistingDrawings.poratake");
    std::fs::create_dir(&project).unwrap();
    let existing = Annotation::Rectangle {
        id: "annotation-1".into(),
        x: 1.0,
        y: 1.0,
        width: 10.0,
        height: 10.0,
        stroke: "#ff0000".into(),
        stroke_width: 2.0,
        fill: None,
    };
    model::save_state(
        &project,
        &VideoEditorState {
            source_duration: Some(8.0),
            segments: vec![model::Segment::spanning(8.0)],
            drawing_segments: vec![model::DrawingSegment {
                id: "drawing-2".into(),
                start_time: 0.0,
                end_time: 4.0,
                canvas_width: 320.0,
                canvas_height: 180.0,
                annotations: vec![existing.clone()],
            }],
            ..Default::default()
        },
    );
    let editor = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));
    editor
        .update(cx, |editor, _, cx| {
            editor.composition_size = Some((320.0, 180.0));
            let id = editor.next_timeline_id("annotation");
            let mut new = existing.clone();
            if let Annotation::Rectangle { id: new_id, .. } = &mut new {
                *new_id = id;
            }
            editor.add_drawing_annotation(new, cx);
            assert_eq!(editor.state.drawing_segments.len(), 2);
            assert_ne!(
                editor.state.drawing_segments[0].id,
                editor.state.drawing_segments[1].id
            );
            assert_ne!(
                editor.state.drawing_segments[0].annotations[0].id(),
                editor.state.drawing_segments[1].annotations[0].id()
            );
            editor.delete_selected_drawing(cx);
            assert_eq!(editor.state.drawing_segments.len(), 1);
            assert_eq!(editor.state.drawing_segments[0].annotations, vec![existing]);
            editor.undo(cx);
            assert_eq!(editor.state.drawing_segments.len(), 2);
        })
        .unwrap();
    cx.executor().advance_clock(SAVE_DEBOUNCE * 3);
    cx.run_until_parked();
    let reopened = model::load_state(&project);
    assert_eq!(reopened.drawing_segments.len(), 2);
    assert_ne!(
        reopened.drawing_segments[0].id,
        reopened.drawing_segments[1].id
    );
    assert_ne!(
        reopened.drawing_segments[0].annotations[0].id(),
        reopened.drawing_segments[1].annotations[0].id()
    );
}

#[herogpui::test]
fn drawing_clips_at_the_same_time_have_independent_ids(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let editor = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(None, cx));
    editor
        .update(cx, |editor, _, cx| {
            editor.state.source_duration = Some(8.0);
            editor.state.segments = vec![model::Segment::spanning(8.0)];
            editor.add_clip(TrackKind::Drawing, 1.0, 3.0, cx);
            editor.add_clip(TrackKind::Drawing, 1.0, 3.0, cx);
            assert_eq!(editor.state.drawing_segments.len(), 2);
            assert_ne!(
                editor.state.drawing_segments[0].id,
                editor.state.drawing_segments[1].id
            );
            let first = editor.state.drawing_segments[0].clone();
            editor.delete_selected_drawing(cx);
            assert_eq!(editor.state.drawing_segments, vec![first]);
            editor.undo(cx);
            assert_eq!(editor.state.drawing_segments.len(), 2);
        })
        .unwrap();
}

#[herogpui::test]
fn timeline_pointer_draws_moves_and_resizes_a_zoom_clip(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut editor = VideoEditorWindow::new_for_test(None, cx);
        editor.state = VideoEditorState {
            source_duration: Some(10.0),
            segments: vec![model::Segment::spanning(10.0)],
            ..Default::default()
        };
        editor.pixels_per_second = 40.0;
        editor
    });
    cx.settle();
    let lane = cx.expect("timeline-lane-zoom");
    let start = gpui::point(lane.left() + px(40.0), lane.center().y);
    let end = gpui::point(lane.left() + px(120.0), lane.center().y);
    cx.simulate_mouse_move(start, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(end, Some(gpui::MouseButton::Left), gpui::Modifiers::none());
    cx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.settle();
    let id = cx.update(|_, cx| {
        let ranges = &editor.read(cx).state.zoom_segments;
        assert_eq!(ranges.len(), 1);
        assert!((ranges[0].start_time - 1.0).abs() < 0.02);
        assert!((ranges[0].end_time - 3.0).abs() < 0.02);
        ranges[0].id.clone()
    });
    let body = cx.expect(&format!("timeline-clip-{id}")).center();
    let moved = gpui::point(body.x + px(40.0), body.y);
    cx.simulate_mouse_move(body, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(body, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(
        moved,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(moved, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.settle();
    cx.update(|_, cx| {
        let range = &editor.read(cx).state.zoom_segments[0];
        assert!((range.start_time - 2.0).abs() < 0.02);
        assert!((range.end_time - 4.0).abs() < 0.02);
    });
    let handle = cx.expect(&format!("clip-handle-{id}-end")).center();
    let resized = gpui::point(handle.x + px(40.0), handle.y);
    cx.simulate_mouse_move(handle, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(handle, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(
        resized,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(resized, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.settle();
    cx.update(|_, cx| {
        let range = &editor.read(cx).state.zoom_segments[0];
        assert!((range.start_time - 2.0).abs() < 0.02);
        assert!((range.end_time - 5.0).abs() < 0.02);
    });
    let overlapping_start = gpui::point(lane.left() + px(220.0), lane.center().y);
    let overlapping_end = gpui::point(lane.left() + px(180.0), lane.center().y);
    cx.simulate_mouse_move(overlapping_start, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(
        overlapping_start,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        overlapping_end,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        overlapping_end,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.settle();
    assert_eq!(
        cx.update(|_, cx| editor.read(cx).state.zoom_segments.len()),
        1
    );
}

#[herogpui::test]
fn empty_and_short_timeline_lanes_fill_the_viewport(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let (editor, cx) = cx.add_window_view(|_, cx| VideoEditorWindow::new_for_test(None, cx));
    cx.settle();
    for duration in [0.0, 2.0] {
        cx.update(|_, cx| {
            editor.update(cx, |editor, cx| {
                editor.state.source_duration = Some(duration);
                editor.state.segments = if duration > 0.0 {
                    vec![model::Segment::spanning(duration)]
                } else {
                    Vec::new()
                };
                cx.notify();
            })
        });
        cx.settle();
        let lane = cx.expect("timeline-lane-zoom");
        let viewport = cx.expect("timeline-tracks-scroll");
        assert!(
            lane.size.width >= viewport.size.width - px(0.5),
            "duration {duration}: lane {lane:?}, viewport {viewport:?}"
        );
        if duration == 0.0 {
            assert!(cx.find("timeline-empty-zoom").is_none());
        } else {
            let hint = cx.expect("timeline-empty-zoom");
            assert!(
                hint.size.width >= px(150.0),
                "duration {duration}: hint {hint:?}"
            );
        }
    }
}

#[herogpui::test]
fn modified_wheel_over_the_timeline_zooms_or_pans_exactly_once(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut editor = VideoEditorWindow::new_for_test(None, cx);
        editor.state.source_duration = Some(600.0);
        editor.state.segments = vec![model::Segment::spanning(600.0)];
        editor.pixels_per_second = 40.0;
        editor
    });
    cx.settle();
    let wheel = |cx: &mut gpui::VisualTestContext, selector: &'static str, modifiers| {
        let bounds = cx.expect(selector);
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(bounds.left(), bounds.center().y),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-60.0))),
            modifiers,
            ..Default::default()
        });
        cx.settle();
        cx.read(|cx| {
            let editor = editor.read(cx);
            (editor.tracks_scroll.offset().x, editor.pixels_per_second)
        })
    };

    for selector in ["timeline-tracks-scroll", "timeline-ruler-scroll"] {
        cx.update(|_, cx| {
            editor.update(cx, |editor, cx| {
                editor.pixels_per_second = 40.0;
                editor.set_timeline_scroll(0.0);
                cx.notify();
            })
        });
        cx.settle();

        let (offset, scale) = wheel(cx, selector, gpui::Modifiers::control());
        assert_eq!(offset, px(0.0), "{selector}");
        assert_ne!(scale, 40.0, "{selector}");

        let (offset, panned_scale) = wheel(cx, selector, gpui::Modifiers::shift());
        assert_eq!(offset, px(-60.0), "{selector}");
        assert_eq!(panned_scale, scale, "{selector}");
    }
}

#[herogpui::test]
fn clicking_after_the_video_does_not_add_an_out_of_range_clip(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut editor = VideoEditorWindow::new_for_test(None, cx);
        editor.state.source_duration = Some(2.0);
        editor.state.segments = vec![model::Segment::spanning(2.0)];
        editor.pixels_per_second = 40.0;
        editor
    });
    let lane = cx.expect("timeline-lane-zoom");
    cx.click_at(gpui::point(lane.left() + px(160.0), lane.center().y));
    assert!(cx.update(|_, cx| editor.read(cx).state.zoom_segments.is_empty()));
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.state.source_duration = None;
            editor.state.segments.clear();
            cx.notify();
        })
    });
    cx.settle();
    cx.click_at(gpui::point(lane.left() + px(40.0), lane.center().y));
    assert!(cx.update(|_, cx| editor.read(cx).state.zoom_segments.is_empty()));
}

#[herogpui::test]
fn new_project_persists_materialized_builtin_audio_with_default_timeline(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("NewWithAudio.poratake");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join(crate::video::project::SYSTEM_AUDIO), []).unwrap();
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));

    window
        .update(cx, |editor, _, cx| {
            assert!(editor.state.segments.is_empty());
            assert!(editor.state.music_tracks.is_empty());
            editor.adopt_source_duration(4.0, cx);
            assert_eq!(editor.state.source_duration, Some(4.0));
            assert_eq!(editor.state.segments, [model::Segment::spanning(4.0)]);
            assert_eq!(editor.state.music_tracks.len(), 1);
            assert_eq!(editor.state.music_tracks[0].source, "system");
        })
        .unwrap();
    cx.executor().advance_clock(SAVE_DEBOUNCE * 3);
    cx.run_until_parked();

    let saved = model::load_state(&project);
    assert_eq!(saved.source_duration, Some(4.0));
    assert_eq!(saved.segments, [model::Segment::spanning(4.0)]);
    assert_eq!(saved.music_tracks.len(), 1);
    assert_eq!(saved.music_tracks[0].source, "system");
}

#[herogpui::test]
fn removing_music_keeps_its_file_for_undo_and_redo(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Audio.poratake");
    let folder = project.join("music");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("sound.wav");
    std::fs::write(&file, b"original audio").unwrap();
    let track = model::MusicTrack {
        id: "music-sound".into(),
        group_id: "music-sound".into(),
        file_name: "sound.wav".into(),
        ..Default::default()
    };
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project), cx));
    window
        .update(cx, |editor, _, cx| {
            editor.state.music_tracks = vec![track.clone()];
            editor.remove_music_track(track.id.clone().into(), cx);
            assert!(editor.state.music_tracks.is_empty());
            assert_eq!(std::fs::read(&file).unwrap(), b"original audio");
            assert_eq!(
                std::fs::read_dir(folder.parent().unwrap().join(".poratake-music-retention"))
                    .unwrap()
                    .count(),
                1
            );
            editor.undo(cx);
            assert_eq!(editor.state.music_tracks, vec![track.clone()]);
            assert_eq!(std::fs::read(&file).unwrap(), b"original audio");
            editor.redo(cx);
            assert!(editor.state.music_tracks.is_empty());
            assert_eq!(std::fs::read(&file).unwrap(), b"original audio");
            editor.undo(cx);
            assert_eq!(editor.state.music_tracks, vec![track]);
        })
        .unwrap();
}

#[herogpui::test]
fn removing_a_split_music_group_is_one_undo_step(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Audio.poratake");
    let folder = project.join("music");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("sound.wav");
    std::fs::write(&file, b"original audio").unwrap();
    let first = model::MusicTrack {
        id: "first".into(),
        group_id: "group".into(),
        file_name: "sound.wav".into(),
        ..Default::default()
    };
    let second = model::MusicTrack {
        id: "second".into(),
        ..first.clone()
    };
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project), cx));
    window
        .update(cx, |editor, _, cx| {
            editor.state.music_tracks = vec![first.clone(), second.clone()];
            editor.remove_music_group("group".into(), cx);
            assert!(editor.state.music_tracks.is_empty());
            assert_eq!(std::fs::read(&file).unwrap(), b"original audio");
            editor.undo(cx);
            assert_eq!(editor.state.music_tracks, vec![first, second]);
            assert_eq!(std::fs::read(&file).unwrap(), b"original audio");
        })
        .unwrap();
}

#[herogpui::test]
fn failed_state_save_does_not_mark_the_edit_as_saved(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Audio.poratake");
    std::fs::create_dir_all(project.join("state.json")).unwrap();
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));
    window
        .update(cx, |editor, _, cx| {
            editor.state.saved_at = "previous".into();
            editor.toggle_sidebar(cx);
        })
        .unwrap();
    cx.executor().advance_clock(SAVE_DEBOUNCE * 3);
    cx.run_until_parked();
    window
        .update(cx, |editor, _, _| {
            assert_eq!(editor.state.saved_at, "previous");
        })
        .unwrap();
    assert!(project.join("state.json").is_dir());
}

#[herogpui::test]
fn closing_before_the_debounce_saves_the_restored_music(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Audio.poratake");
    let folder = project.join("music");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("sound.wav");
    std::fs::write(&file, b"original audio").unwrap();
    let track = model::MusicTrack {
        id: "music-sound".into(),
        group_id: "music-sound".into(),
        file_name: "sound.wav".into(),
        ..Default::default()
    };
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));
    window
        .update(cx, |editor, window, cx| {
            editor.state.music_tracks = vec![track.clone()];
            editor.remove_music_track(track.id.clone().into(), cx);
            editor.undo(cx);
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(model::load_state(&project).music_tracks, vec![track]);
    assert_eq!(std::fs::read(file).unwrap(), b"original audio");
}

#[herogpui::test]
fn close_save_fails_without_discarding_the_edit_and_can_be_retried(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Audio.poratake");
    std::fs::create_dir_all(project.join("state.json")).unwrap();
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));
    window
        .update(cx, |editor, window, cx| {
            VideoEditorWindow::guard_close(window, cx, cx.entity().downgrade(), |_| {});
            editor.commit(cx, |state| state.ui.sidebar_open = false);
        })
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    assert!(!visual.simulate_close());
    window
        .update(cx, |editor, _, _| {
            assert!(!editor.state.ui.sidebar_open);
            assert_ne!(editor.save_generation, editor.saved_generation);
        })
        .unwrap();
    std::fs::remove_dir(project.join("state.json")).unwrap();
    assert!(visual.simulate_close());
    window
        .update(cx, |editor, _, _| {
            assert_eq!(editor.save_generation, editor.saved_generation);
        })
        .unwrap();
    assert!(!model::load_state(&project).ui.sidebar_open);
}

#[herogpui::test]
fn file_dialog_blocks_close_without_reporting_a_save_failure(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Audio.poratake");
    std::fs::create_dir(&project).unwrap();
    let reported_failure = Arc::new(AtomicBool::new(false));
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));
    let failure = reported_failure.clone();
    window
        .update(cx, |editor, window, cx| {
            VideoEditorWindow::guard_close(window, cx, cx.entity().downgrade(), move |_| {
                failure.store(true, Ordering::SeqCst);
            });
            editor.commit(cx, |state| state.ui.sidebar_open = false);
            editor.is_file_dialog_open = true;
        })
        .unwrap();

    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    assert!(!visual.simulate_close());
    window
        .update(cx, |editor, _, _| {
            assert!(!editor.state.ui.sidebar_open);
            assert_ne!(editor.save_generation, editor.saved_generation);
            editor.is_file_dialog_open = false;
        })
        .unwrap();
    assert!(!reported_failure.load(Ordering::SeqCst));
    assert!(visual.simulate_close());
    assert!(!reported_failure.load(Ordering::SeqCst));
    assert!(!model::load_state(&project).ui.sidebar_open);
}

#[herogpui::test]
fn close_save_includes_a_gesture_that_has_not_ended(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Audio.poratake");
    std::fs::create_dir(&project).unwrap();
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));
    window
        .update(cx, |editor, _, cx| {
            editor.begin_gesture();
            editor.commit(cx, |state| state.ui.sidebar_open = false);
            assert_eq!(editor.save_generation, editor.saved_generation);
            assert!(editor.flush_pending_state());
        })
        .unwrap();
    assert!(!model::load_state(&project).ui.sidebar_open);
}

#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", ignore = "requires development FFmpeg")]
#[herogpui::test]
fn loaded_invalid_leading_timeline_segment_updates_preview_and_export(
    cx: &mut gpui::TestAppContext,
) {
    use crate::video::encoder::{Encoder, Settings};
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("LegacyPreview.poratake");
    std::fs::create_dir(&project).unwrap();
    let recording = crate::video::project::recording_video_path(&project);
    let mut encoder = Encoder::create(
        &recording,
        Settings {
            width: 320,
            height: 180,
            frame_rate: 12,
            bitrate: 1_000_000,
            has_audio: false,
        },
    )
    .unwrap();
    for _ in 0..12 {
        encoder
            .write_frame([24, 220, 24, 255].repeat(320 * 180))
            .unwrap();
    }
    for _ in 0..12 {
        encoder
            .write_frame([24, 24, 220, 255].repeat(320 * 180))
            .unwrap();
    }
    encoder.finish_cancellable(&|| false).unwrap();

    let saved_state = VideoEditorState {
        source_duration: Some(2.0),
        segments: vec![
            model::Segment {
                id: "invalid-leading".into(),
                original_start: -1.0,
                original_end: 1.0,
                ..model::Segment::default()
            },
            model::Segment {
                id: "valid-later".into(),
                original_start: 1.0,
                original_end: 2.0,
                trim_min_start: 1.0,
                trim_max_end: 2.0,
                speed: None,
            },
        ],
        wallpaper: styles::VideoWallpaperSettings {
            enabled: false,
            ..styles::VideoWallpaperSettings::default()
        },
        export_settings: styles::ExportSettings {
            resolution: "original".into(),
            frame_rate: "12".into(),
            ..styles::ExportSettings::default()
        },
        ..VideoEditorState::default()
    };
    model::save_state(&project, &saved_state);

    let (editor, cx) = cx.add_window_view(|window, cx| {
        window.set_scale_factor(1.0);
        let mut editor = VideoEditorWindow::new_for_test(Some(project.clone()), cx);
        editor.load_preview(cx);
        editor
    });
    cx.run_until_parked();
    cx.settle();

    let (state, preview_pixels, dimensions) = cx.update(|_, app| {
        editor.update(app, |editor, _| {
            let image = editor.preview_image().expect("normalized video preview");
            (
                editor.state.clone(),
                image.as_bytes(0).expect("preview pixels").to_vec(),
                editor.composition_size.expect("composition dimensions"),
            )
        })
    });
    assert_eq!(state.source_duration, Some(2.0));
    assert_eq!(state.segments.len(), 1);
    assert_eq!(state.segments[0].id, "valid-later");
    assert_eq!(state.segments[0].original_start, 1.0);
    assert_eq!(state.segments[0].original_end, 2.0);
    assert_eq!(dimensions, (320.0, 180.0));
    let center_pixel = (90 * 320 + 160) * 4;
    assert!(preview_pixels[center_pixel + 2] > 160);
    assert!(preview_pixels[center_pixel + 1] < 90);
    assert_eq!(model::load_state(&project), saved_state);

    let output = directory.path().join("legacy-preview-export.mp4");
    crate::video::export::run(
        crate::video::export::Request {
            project,
            output: output.clone(),
            state,
        },
        &mut |_| {},
        &|| false,
    )
    .unwrap();
    let exported = crate::video::decoder::VideoDecoder::open(&output)
        .unwrap()
        .frame_at(0.0)
        .expect("exported timeline frame");
    assert_eq!((exported.width, exported.height), (320, 180));
    assert!(exported.bgra[center_pixel + 2] > 160);
    assert!(exported.bgra[center_pixel + 1] < 90);
    let channel_error: u64 = preview_pixels
        .iter()
        .zip(exported.bgra.iter())
        .map(|(preview, exported)| u64::from(preview.abs_diff(*exported)))
        .sum();
    let mean_error = channel_error as f64 / preview_pixels.len() as f64;
    assert!(
        mean_error < 5.0,
        "filtered timeline preview/export error {mean_error}"
    );
}

#[herogpui::test]
fn cancelling_export_destination_clears_dialog_without_starting_worker(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    test_state(cx, dir.path());
    let project = dir.path().join("recording.poratake");
    std::fs::create_dir(&project).unwrap();
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));
    window
        .update(cx, |editor, _, cx| {
            editor.is_file_dialog_open = true;
            let state = editor.state.clone();
            editor.finish_export_dialog(None, project, state, cx);
            assert!(!editor.is_file_dialog_open);
            assert!(!editor.is_exporting);
        })
        .unwrap();
}

#[herogpui::test]
fn undo_while_audio_is_building_keeps_the_restored_timeline(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    test_state(cx, dir.path());
    let project = dir.path().join("Audio.poratake");
    std::fs::create_dir(&project).unwrap();
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));
    window
        .update(cx, |editor, _, cx| {
            editor.state.source_duration = Some(3.0);
            editor.state.segments = vec![model::Segment::spanning(3.0)];
            let inputs = crate::video::preview_audio::RebuildInputs::capture(
                &project,
                &editor.state,
                editor.preview_audio.cache(),
                true,
            );
            let built = crate::video::preview_audio::build_stems(inputs);
            editor.preview_audio.install(built, &editor.state, 0.0);
            assert!(!editor.preview_audio.needs_rebuild(&editor.state));

            editor.commit(cx, |state| state.segments[0].original_end = 2.0);
            editor.undo(cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |editor, _, _| {
            assert_eq!(editor.state.segments[0].original_end, 3.0);
            assert!(!editor.preview_audio.needs_rebuild(&editor.state));
        })
        .unwrap();
}

#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", ignore = "requires development FFmpeg")]
#[herogpui::test]
fn readding_music_with_the_same_name_refreshes_preview_audio(cx: &mut gpui::TestAppContext) {
    use crate::video::{audio, music, preview_audio, transcription};

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Audio.poratake");
    std::fs::create_dir(&project).unwrap();
    let first_folder = directory.path().join("first");
    let second_folder = directory.path().join("second");
    std::fs::create_dir(&first_folder).unwrap();
    std::fs::create_dir(&second_folder).unwrap();
    let first_path = first_folder.join("sound.wav");
    let second_path = second_folder.join("sound.wav");
    std::fs::write(
        &first_path,
        transcription::wav_bytes(&vec![5000; 4800], 48000),
    )
    .unwrap();
    std::fs::write(
        &second_path,
        transcription::wav_bytes(&vec![-15000; 4800], 48000),
    )
    .unwrap();
    let first = music::add(&project, &first_path, 0.0).unwrap();
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));
    window
        .update(cx, |editor, _, cx| {
            editor.state.source_duration = Some(0.1);
            editor.state.segments = vec![model::Segment::spanning(0.1)];
            editor.state.music_tracks = vec![first.clone()];
            let mut built = preview_audio::build_stems(preview_audio::RebuildInputs::capture(
                &project,
                &editor.state,
                editor.preview_audio.cache(),
                true,
            ));
            let original = built.stems[0].samples.iter().nth(1000).unwrap();
            built.stems.clear();
            editor.preview_audio.install(built, &editor.state, 0.0);
            editor.remove_music_track(first.id.clone().into(), cx);
            let replacement = music::add(&project, &second_path, 0.0).unwrap();
            assert_ne!(replacement.file_name, first.file_name);
            assert!(project.join("music").join(&first.file_name).is_file());
            editor.accept_music_track(&project, replacement.clone(), cx);
            assert!(editor.preview_audio.needs_rebuild(&editor.state));
            let refreshed = preview_audio::build_stems(preview_audio::RebuildInputs::capture(
                &project,
                &editor.state,
                editor.preview_audio.cache(),
                true,
            ));
            let decoded =
                audio::decode(&project.join("music").join(&replacement.file_name)).unwrap();
            let expected = audio::place(&decoded, &audio::Placement::of(&replacement));
            assert_ne!(original, expected[1000]);
            assert!(refreshed.stems[0].samples.iter().eq(expected));
        })
        .unwrap();
}

#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", ignore = "requires development FFmpeg")]
#[herogpui::test]
fn imported_music_with_colliding_names_remains_independent(cx: &mut gpui::TestAppContext) {
    use crate::video::{music, transcription};

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Audio.poratake");
    std::fs::create_dir(&project).unwrap();
    let first_path = directory.path().join("mix-1.wav");
    let second_path = directory.path().join("mix 1.wav");
    let third_path = directory.path().join("mix_1.wav");
    let wav = transcription::wav_bytes(&vec![5000; 4800], 48000);
    std::fs::write(&first_path, &wav).unwrap();
    std::fs::write(&second_path, &wav).unwrap();
    std::fs::write(&third_path, &wav).unwrap();
    let first = music::add(&project, &first_path, 0.0).unwrap();
    let second = music::add(&project, &second_path, 0.0).unwrap();
    let third = music::add(&project, &third_path, 0.0).unwrap();
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project), cx));
    window
        .update(cx, |editor, _, cx| {
            let project = editor.path.clone().unwrap();
            editor.accept_music_track(&project, first, cx);
            editor.accept_music_track(&project, second, cx);
            editor.accept_music_track(&project, third, cx);
            let first = editor.state.music_tracks[0].clone();
            let second = editor.state.music_tracks[1].clone();
            let third = editor.state.music_tracks[2].clone();
            assert_ne!(first.id, second.id);
            assert_ne!(first.id, third.id);
            assert_ne!(second.id, third.id);
            assert_ne!(model::group_key(&first), model::group_key(&second));
            editor.set_music_volume(first.id.clone().into(), 0.25, cx);
            assert_eq!(editor.state.music_tracks[0].volume, 0.25);
            assert_ne!(editor.state.music_tracks[1].volume, 0.25);
            model::save_state(&project, &editor.state);
            let restored = model::load_state(&project);
            assert_eq!(restored.music_tracks, editor.state.music_tracks);
            editor.remove_music_track(first.id.into(), cx);
            assert_eq!(editor.state.music_tracks.len(), 2);
            assert_eq!(editor.state.music_tracks[0].id, second.id);
            assert_eq!(editor.state.music_tracks[1].id, third.id);
            assert!(project.join("music").join(second.file_name).is_file());
            assert!(project.join("music").join(third.file_name).is_file());
        })
        .unwrap();
}

#[herogpui::test]
fn window_shortcuts_ignore_focus_owned_by_a_child_control(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let editor = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(None, cx));
    editor
        .update(cx, |editor, window, cx| {
            let child = cx.focus_handle().tab_stop(true);
            window.focus(&child, cx);
            let event = gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("space").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            editor.on_key(&event, window, cx);
            assert!(!editor.is_playing);
            window.focus(&editor.focus_handle, cx);
            editor.on_key(&event, window, cx);
            assert!(editor.is_playing);
        })
        .unwrap();
}

#[herogpui::test]
fn editor_shortcuts_work_when_a_button_is_focused(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let editor = VideoEditorWindow::new_for_test(None, cx);
        window.focus(&editor.focus_handle, cx);
        editor
    });
    cx.settle();
    let mut reached_button = false;
    for _ in 0..40 {
        cx.press("tab");
        reached_button = cx.update(|window, _| {
            window
                .context_stack()
                .last()
                .is_some_and(|context| context.contains("Button"))
        });
        if reached_button {
            break;
        }
    }
    assert!(reached_button);
    cx.press("c");
    assert!(cx.update(|_, cx| editor.read(cx).is_cut_tool_active));
    cx.press("c");
    assert!(!cx.update(|_, cx| editor.read(cx).is_cut_tool_active));
}

fn run_wallpaper_padding_tab_flow(cx: &mut gpui::TestAppContext, assert_focus_reveal: bool) {
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut editor = VideoEditorWindow::new_for_test(None, cx);
        editor.state.wallpaper.enabled = true;
        editor.state.wallpaper.padding = 12.;
        editor.open_tab_for_test(SidebarTab::Wallpaper, cx);
        window.focus(&editor.focus_handle, cx);
        editor
    });
    cx.simulate_resize(size(px(950.), px(520.)));
    cx.settle();
    let scroll = cx.update(|_, cx| editor.read(cx).panel_scroll.clone());
    let aspect_bounds = scroll.bounds_for_item(3).unwrap();
    let reveal_aspect = (scroll.bounds().bottom() - aspect_bounds.bottom() - px(8.)).min(px(0.));
    scroll.set_offset(gpui::point(px(0.), reveal_aspect));
    cx.settle();
    let padding_bounds = || scroll.bounds_for_item(5).unwrap() + scroll.offset();
    assert!(padding_bounds().bottom() > scroll.bounds().bottom());
    let ratio = cx.expect("aspect-label-3:2").center();
    assert!(scroll.bounds().contains(&ratio));
    cx.simulate_mouse_move(ratio, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(ratio, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(ratio, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.settle();
    cx.press("tab");
    if assert_focus_reveal {
        assert!(
            padding_bounds().bottom() <= scroll.bounds().bottom(),
            "Tab left Padding clipped: {:?}, viewport {:?}",
            padding_bounds(),
            scroll.bounds()
        );
    }
    cx.press("right");
    assert!(cx.update(|_, cx| editor.read(cx).state.wallpaper.padding) > 12.);
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn tab_reveals_wallpaper_padding_below_the_aspect_ratio_grid(cx: &mut gpui::TestAppContext) {
    run_wallpaper_padding_tab_flow(cx, true);
}

#[cfg(not(target_os = "macos"))]
#[herogpui::test]
fn tab_moves_from_wallpaper_aspect_grid_to_padding_slider(cx: &mut gpui::TestAppContext) {
    run_wallpaper_padding_tab_flow(cx, false);
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn switching_video_settings_tabs_starts_the_new_panel_at_the_top(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut editor = VideoEditorWindow::new_for_test(None, cx);
        editor.state.wallpaper.enabled = true;
        editor.state.music_tracks = (0..12)
            .map(|index| model::MusicTrack {
                id: format!("track-{index}"),
                name: format!("Track {}", index + 1),
                ..Default::default()
            })
            .collect();
        editor.open_tab_for_test(SidebarTab::Wallpaper, cx);
        editor
    });
    cx.simulate_resize(size(px(950.), px(520.)));
    cx.settle();
    let scroll = cx.update(|_, cx| editor.read(cx).panel_scroll.clone());
    let scroll_down = |cx: &mut gpui::VisualTestContext, scroll: &ScrollHandle, amount: f32| {
        cx.simulate_event(gpui::ScrollEvent {
            position: scroll.bounds().center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-amount))),
            touch_phase: gpui::TouchPhase::Moved,
            ..Default::default()
        });
        cx.settle();
    };
    scroll_down(cx, &scroll, 200.);
    assert!(scroll.offset().y < px(0.), "Wallpaper should be scrolled");

    let switch_to = |cx: &mut gpui::VisualTestContext, tab| {
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.activate_tab(tab, cx)));
        cx.settle();
    };
    switch_to(cx, SidebarTab::Audio);
    assert!(
        scroll.max_offset().y > px(0.),
        "Audio must overflow the viewport"
    );
    assert_eq!(
        scroll.offset().y,
        px(0.),
        "Audio inherited the previous tab's position"
    );

    scroll_down(cx, &scroll, 120.);
    let audio_offset = scroll.offset().y;
    assert!(audio_offset < px(0.));
    switch_to(cx, SidebarTab::Audio);
    assert_eq!(
        scroll.offset().y,
        audio_offset,
        "Re-selecting Audio should preserve its position"
    );

    switch_to(cx, SidebarTab::Export);
    let export_scroll = cx.update(|_, cx| editor.read(cx).export_scroll.clone());
    scroll_down(cx, &export_scroll, 120.);
    assert!(
        export_scroll.offset().y < px(0.),
        "Export should be scrolled"
    );
    switch_to(cx, SidebarTab::Audio);
    assert_eq!(scroll.offset().y, px(0.));
    switch_to(cx, SidebarTab::Export);
    assert!(export_scroll.max_offset().y > px(0.));
    assert_eq!(export_scroll.offset().y, px(0.));
}

#[herogpui::test]
fn export_settings_stay_off_the_undo_stack(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    test_state(cx, dir.path());
    let window = cx.add_window(|_window, cx| VideoEditorWindow::new_for_test(None, cx));

    window
        .update(cx, |editor, _window, cx| {
            editor.update_cursor(cx, |style| style.size = 200.0);
            assert_eq!(editor.history.len(), 1, "an edit is undoable");

            editor.update_export(cx, |settings| settings.format = "gif".to_string());
            assert_eq!(editor.state.export_settings.format, "gif");
            assert_eq!(
                editor.history.len(),
                1,
                "an export setting must not push history"
            );
            assert!(editor.future.is_empty());

            editor.undo(cx);
            assert_eq!(
                editor.state.export_settings.format, "gif",
                "undoing the earlier edit must preserve the export settings"
            );
            assert_eq!(
                editor.state.cursor_style.size,
                styles::CursorStyle::default().size
            );
        })
        .expect("update editor");
}

#[herogpui::test]
fn the_timeline_pane_height_is_clamped_and_persisted(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    test_state(cx, dir.path());
    let window = cx.add_window(|_window, cx| VideoEditorWindow::new_for_test(None, cx));

    window
        .update(cx, |editor, _window, cx| {
            assert_eq!(editor.timeline_height, timeline::default_pane_height());
            assert_eq!(editor.state.ui.timeline_height, None);

            editor.begin_timeline_resize(400.0, cx);
            editor.update_timeline_resize(300.0, cx);
            assert_eq!(
                editor.timeline_height,
                timeline::default_pane_height() + 100.0
            );

            editor.update_timeline_resize(-10_000.0, cx);
            assert_eq!(
                editor.timeline_height,
                timeline::pane_height(timeline::MAX_PANE_TRACKS)
            );

            editor.end_timeline_resize(cx);
            assert_eq!(
                editor.state.ui.timeline_height,
                Some(timeline::pane_height(timeline::MAX_PANE_TRACKS) as f64)
            );
        })
        .expect("update editor");
}

#[herogpui::test]
fn dragging_a_video_clip_past_a_neighbour_reorders_it(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    test_state(cx, dir.path());
    let window = cx.add_window(|_window, cx| VideoEditorWindow::new_for_test(None, cx));

    window
        .update(cx, |editor, _window, cx| {
            editor.state.source_duration = Some(12.0);
            editor.state.segments = vec![
                model::Segment {
                    id: "a".into(),
                    original_start: 0.0,
                    original_end: 4.0,
                    trim_min_start: 0.0,
                    trim_max_end: 4.0,
                    speed: None,
                },
                model::Segment {
                    id: "b".into(),
                    original_start: 4.0,
                    original_end: 8.0,
                    trim_min_start: 4.0,
                    trim_max_end: 8.0,
                    speed: None,
                },
            ];

            editor.begin_reorder("a".into(), 0.0, cx);
            assert!(editor.update_timeline_drag(7.0, 2.0, cx));
            editor.end_clip_drag(cx);
            assert_eq!(editor.state.segments[0].id, "a");

            editor.begin_reorder("a".into(), 0.0, cx);
            assert!(editor.update_timeline_drag(7.0, 40.0, cx));
            assert_eq!(
                editor
                    .reorder_drag
                    .as_ref()
                    .expect("a reorder is in flight")
                    .drop_index,
                1
            );
            editor.end_clip_drag(cx);
            assert_eq!(editor.state.segments[0].id, "b");
            assert_eq!(editor.state.segments[1].id, "a");
        })
        .expect("update editor");
}

#[herogpui::test]
fn drawing_on_an_empty_lane_adds_a_clip(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    test_state(cx, dir.path());
    let window = cx.add_window(|_window, cx| VideoEditorWindow::new_for_test(None, cx));

    window
        .update(cx, |editor, _window, cx| {
            editor.state.source_duration = Some(20.0);
            editor.state.segments = vec![model::Segment::spanning(20.0)];

            editor.begin_draw(TrackKind::Zoom, 1.0, cx);
            editor.end_clip_drag(cx);
            assert_eq!(editor.state.zoom_segments.len(), 1);
            assert_eq!(editor.state.zoom_segments[0].start_time, 1.0);
            assert_eq!(editor.state.zoom_segments[0].end_time, 4.0);

            editor.begin_draw(TrackKind::Zoom, 6.0, cx);
            editor.update_timeline_drag(10.0, 0.0, cx);
            editor.end_clip_drag(cx);
            assert_eq!(editor.state.zoom_segments.len(), 2);
            assert_eq!(editor.state.zoom_segments[1].start_time, 6.0);
            assert_eq!(editor.state.zoom_segments[1].end_time, 10.0);

            editor.begin_draw(TrackKind::Zoom, 15.0, cx);
            editor.update_timeline_drag(15.2, 0.0, cx);
            editor.end_clip_drag(cx);
            assert_eq!(
                editor.state.zoom_segments.len(),
                2,
                "a drag under the minimum duration draws nothing"
            );
        })
        .expect("update editor");
}

#[herogpui::test]
fn changing_the_format_renormalizes_the_dependent_fields(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    test_state(cx, dir.path());
    let window = cx.add_window(|_window, cx| VideoEditorWindow::new_for_test(None, cx));

    window
        .update(cx, |editor, _window, cx| {
            assert_eq!(editor.state.export_settings.resolution, "4k");
            assert_eq!(editor.state.export_settings.frame_rate, "30");

            editor.update_export(cx, |settings| settings.format = "gif".to_string());
            let settings = &editor.state.export_settings;
            assert_eq!(settings.resolution, "720p");
            assert_eq!(settings.quality_preset, "web");
            assert_eq!(settings.frame_rate, "20");
            assert!(styles::GIF_FRAME_RATES.contains(&settings.frame_rate.as_str()));

            editor.update_export(cx, |settings| settings.format = "webp".to_string());
            let settings = &editor.state.export_settings;
            assert_eq!(settings.resolution, "720p");
            assert_eq!(settings.quality_preset, "web");
            assert_eq!(settings.frame_rate, "20");
            assert!(styles::GIF_FRAME_RATES.contains(&settings.frame_rate.as_str()));

            editor.update_export(cx, |settings| settings.format = "webm".to_string());
            let settings = &editor.state.export_settings;
            assert_eq!(settings.resolution, "1080p");
            assert_eq!(settings.quality_preset, "social");
            assert_eq!(settings.frame_rate, "30");
            assert!(styles::MP4_FRAME_RATES.contains(&settings.frame_rate.as_str()));

            editor.update_export(cx, |settings| settings.format = "mp4".to_string());
            let settings = &editor.state.export_settings;
            assert_eq!(settings.resolution, "4k");
            assert_eq!(settings.frame_rate, "30");
        })
        .expect("update editor");
}

#[herogpui::test]
fn cancelling_an_export_leaves_no_error_behind(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    test_state(cx, dir.path());
    let window = cx.add_window(|_window, cx| VideoEditorWindow::new_for_test(None, cx));

    window
        .update(cx, |editor, _window, cx| {
            editor.is_exporting = true;
            editor.export_progress = 0.4;
            editor.displayed_progress = 0.4;
            editor.export_error = Some(SharedString::from("stale"));

            editor.cancel_export(cx);

            assert!(editor.export_cancelled.load(Ordering::Relaxed));
            assert!(
                editor.is_exporting,
                "the worker must finish before another export starts"
            );
            assert_eq!(editor.export_error(), None, "a cancel is not a failure");
            assert!(!editor.is_export_complete(cx));
            assert_eq!(editor.displayed_progress, 0.4);
        })
        .expect("update editor");
}

#[herogpui::test]
fn cancelling_export_replaces_the_action_with_an_in_bounds_status(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    test_state(cx, dir.path());
    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut editor = VideoEditorWindow::new_for_test(None, cx);
        editor.state.ui.sidebar_open = true;
        editor.state.ui.sidebar_tab = "export".into();
        editor.is_exporting = true;
        editor
    });
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("video-export-panel").is_some());
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.cancel_export(cx);
            assert!(editor.is_exporting);
        });
    });
    cx.refresh().unwrap();
    let status = cx.debug_bounds("video-export-canceling").unwrap();
    let panel = cx.debug_bounds("video-export-panel").unwrap();
    assert!(status.origin.x >= panel.origin.x && status.origin.y >= panel.origin.y);
    assert!(status.origin.x + status.size.width <= panel.origin.x + panel.size.width);
    assert!(status.origin.y + status.size.height <= panel.origin.y + panel.size.height);
}

#[herogpui::test]
fn a_tall_saved_timeline_fits_a_short_window_without_hiding_the_preview(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    test_state(cx, dir.path());
    let saved = timeline::pane_height(timeline::MAX_PANE_TRACKS);
    let mut handle = None;
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut editor = VideoEditorWindow::new_for_test(None, cx);
        editor.timeline_height = saved;
        editor.state.ui.timeline_height = Some(f64::from(saved));
        handle = Some(window.window_handle());
        editor
    });
    let handle = handle.unwrap();
    let compact = size(px(640.), px(440.));
    cx.simulate_window_resize(handle, compact);
    cx.refresh().unwrap();

    let preview = cx.debug_bounds("video-editor-preview").unwrap();
    let tracks = cx.update(|_, cx| editor.read(cx).pane_scroll.bounds());
    assert!(
        preview.size.height >= px(timeline::pane_height(timeline::MIN_PANE_TRACKS)),
        "{preview:?}"
    );
    assert!(tracks.size.height < px(saved), "{tracks:?}");
    assert!(tracks.bottom() <= compact.height, "{tracks:?}");

    cx.simulate_window_resize(handle, size(px(1280.), px(800.)));
    cx.refresh().unwrap();
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert_eq!(editor.pane_scroll.bounds().size.height, px(saved));
        assert_eq!(editor.state.ui.timeline_height, Some(f64::from(saved)));
    });
}

#[herogpui::test]
fn export_video_button_fits_the_small_work_area_window(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    test_state(cx, dir.path());
    let (bounds, _) = video_editor_window_geometry(
        Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: size(px(1024.0), px(728.0)),
        },
        None,
    );
    let mut window_handle = None;
    let (_editor, cx) = cx.add_window_view(|window, cx| {
        let mut editor = VideoEditorWindow::new_for_test(None, cx);
        editor.state.ui.sidebar_open = true;
        editor.state.ui.sidebar_tab = "export".into();
        window_handle = Some(window.window_handle());
        editor
    });

    let window_handle = window_handle.unwrap();
    cx.simulate_window_resize(window_handle, bounds.size);
    cx.refresh().unwrap();
    let button = cx.debug_bounds("video-export-start").unwrap();
    let viewport = cx
        .update_window(window_handle, |_, window, _| window.viewport_size())
        .unwrap();
    assert_eq!(viewport, bounds.size);
    assert!(button.size.width > px(0.0) && button.size.height > px(0.0));
    assert!(button.left() >= px(0.0));
    assert!(button.top() >= px(0.0));
    assert!(button.right() <= viewport.width);
    assert!(button.bottom() <= viewport.height);
}

#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", ignore = "requires development FFmpeg")]
#[herogpui::test]
fn drawing_tool_ui_edit_survives_reopen_and_matches_export(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let narrow = std::env::var_os("PORATAKE_TEST_NARROW_VIDEO").is_some();
    let dir = tempfile::tempdir().unwrap();
    test_state(cx, dir.path());
    let notifications = crate::system::notification::capture_for_test();
    let project = dir.path().join("Drawing workflow.poratake");
    std::fs::create_dir(&project).unwrap();
    let recording = project::recording_video_path(&project);
    let external_recording = std::env::var_os("PORATAKE_TEST_RECORDING").map(PathBuf::from);
    let recording_bytes = external_recording
        .as_ref()
        .map(|path| std::fs::read(path).expect("read test recording"))
        .unwrap_or_else(|| include_bytes!("../../ui/parity/fixtures/capture.mov").to_vec());
    std::fs::write(&recording, recording_bytes).unwrap();
    if let Some(system_audio) = external_recording
        .as_ref()
        .map(|path| crate::video::project::system_audio_path(path))
        .filter(|path| path.is_file())
    {
        std::fs::copy(
            system_audio,
            crate::video::project::system_audio_path(&project),
        )
        .expect("copy test system audio");
    }
    let source =
        crate::video::decoder::VideoDecoder::open(&recording).expect("open recording fixture");
    let source_info = source.info();
    let first_frame = source.frame_at(0.0).expect("decode recording fixture");
    assert!(first_frame
        .bgra
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[..3].iter().any(|channel| *channel > 32)));
    let mut initial_state = model::VideoEditorState {
        source_duration: Some(source_info.duration),
        segments: vec![model::Segment::spanning(source_info.duration)],
        ..model::VideoEditorState::default()
    };
    initial_state.export_settings.resolution = "original".into();
    initial_state.export_settings.frame_rate = "10".into();
    initial_state.export_settings.open_in_finder = true;
    model::save_state(&recording, &initial_state);

    let (editor, cx) = cx.add_window_view(|window, cx| {
        window.set_scale_factor(1.0);
        let mut editor = VideoEditorWindow::new_for_test(Some(project.clone()), cx);
        editor.load_preview(cx);
        window.focus(&editor.focus_handle, cx);
        editor
    });
    if narrow {
        cx.simulate_resize(size(px(720.0), px(520.0)));
    }
    cx.run_until_parked();
    cx.settle();
    if narrow {
        assert_eq!(
            cx.update(|window, _| window.viewport_size()),
            size(px(720.0), px(520.0))
        );
    }
    let original_preview = cx.update(|_, app| {
        editor.update(app, |editor, _| {
            editor
                .preview_image()
                .expect("loaded editor preview")
                .as_bytes(0)
                .expect("preview pixels")
                .to_vec()
        })
    });
    assert!(original_preview
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[..3].iter().any(|channel| *channel > 32)));

    let drawing_shortcut = cx.update(|_, app| {
        crate::state::state(app)
            .config
            .get()
            .shortcuts
            .video_editor_sidebar
            .drawing
            .clone()
    });
    cx.press(&drawing_shortcut);
    assert_eq!(
        cx.update(|_, app| editor.update(app, |editor, _| editor.active_tab())),
        SidebarTab::Drawing
    );
    let cell_bounds = cx.expect("drawing-tool-rectangle-cell");
    let viewport = cx.update(|window, _| window.viewport_size());
    let sidebar_state = cx.update(|_, app| {
        editor.update(app, |editor, _| {
            (
                editor.state.ui.sidebar_open,
                editor.sidebar_closing,
                editor.sidebar_animation_generation,
            )
        })
    });
    assert!(
        cell_bounds.left() >= px(0.0)
            && cell_bounds.top() >= px(0.0)
            && cell_bounds.right() <= viewport.width
            && cell_bounds.bottom() <= viewport.height,
        "Drawing tool cell {cell_bounds:?} is outside viewport {viewport:?}; sidebar={sidebar_state:?}"
    );
    let tool_center = cell_bounds.center();
    cx.simulate_mouse_move(tool_center, None, gpui::Modifiers::none());
    cx.settle();
    cx.simulate_mouse_down(
        tool_center,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.settle();
    cx.simulate_mouse_up(
        tool_center,
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.settle();
    let active_after_up = cx
        .update(|_, app| editor.update(app, |editor, _| editor.drawing_tools.active_tool.clone()));
    assert_eq!(
        active_after_up, "rectangle",
        "rectangle press was not activated: viewport={viewport:?}, cell={cell_bounds:?}, sidebar={sidebar_state:?}"
    );
    let (start, end, composition) = cx.update(|_, app| {
        editor.update(app, |editor, _| {
            let content = editor.preview_content_rect().expect("preview bounds");
            let composition = editor.composition_size.expect("composition size");
            (
                gpui::point(
                    px(content.x + content.width * 0.25),
                    px(content.y + content.height * 0.25),
                ),
                gpui::point(
                    px(content.x + content.width * 0.55),
                    px(content.y + content.height * 0.55),
                ),
                composition,
            )
        })
    });
    cx.simulate_mouse_move(start, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(end, Some(gpui::MouseButton::Left), gpui::Modifiers::none());
    cx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.settle();
    cx.run_until_parked();

    let edited_preview = cx.update(|_, app| {
        editor.update(app, |editor, _| {
            assert_eq!(editor.drawing_tools.active_tool, "select");
            assert_eq!(editor.state.drawing_segments.len(), 1);
            assert_eq!(editor.state.drawing_segments[0].annotations.len(), 1);
            editor
                .preview_image()
                .expect("composed edited preview")
                .as_bytes(0)
                .expect("edited preview pixels")
                .to_vec()
        })
    });
    assert_eq!(edited_preview.len(), original_preview.len());
    let decoded = crate::video::decoder::VideoDecoder::open(&recording)
        .unwrap()
        .info();
    assert_eq!(
        (decoded.width, decoded.height),
        (source_info.width, source_info.height)
    );

    let annotation_bounds = cx.update(|_, app| {
        editor.update(app, |editor, _| {
            let segment = &editor.state.drawing_segments[0];
            let crate::editor::annotations::Annotation::Rectangle {
                x,
                y,
                width,
                height,
                ..
            } = &segment.annotations[0]
            else {
                panic!("UI gesture did not create a rectangle")
            };
            (
                (*x * source_info.width as f64 / composition.0) as usize,
                (*y * source_info.height as f64 / composition.1) as usize,
                ((*x + *width) * source_info.width as f64 / composition.0) as usize,
                ((*y + *height) * source_info.height as f64 / composition.1) as usize,
            )
        })
    });
    let mut changed_roi_pixels = 0usize;
    for y in annotation_bounds.1.saturating_sub(8)
        ..(annotation_bounds.3 + 8).min(source_info.height as usize)
    {
        for x in annotation_bounds.0.saturating_sub(8)
            ..(annotation_bounds.2 + 8).min(source_info.width as usize)
        {
            let pixel = (y * source_info.width as usize + x) * 4;
            if (0..3).any(|channel| {
                original_preview[pixel + channel].abs_diff(edited_preview[pixel + channel]) > 24
            }) {
                changed_roi_pixels += 1;
            }
        }
    }
    assert!(
        changed_roi_pixels > 20,
        "UI annotation did not change its preview ROI"
    );

    cx.executor().advance_clock(SAVE_DEBOUNCE * 3);
    cx.run_until_parked();
    let saved_state = model::load_state(&recording);
    assert_eq!(saved_state.drawing_segments.len(), 1);
    assert_eq!(saved_state.drawing_segments[0].annotations.len(), 1);
    assert!(matches!(
        saved_state.drawing_segments[0].annotations[0],
        crate::editor::annotations::Annotation::Rectangle { .. }
    ));

    let (reopened, cx) = cx.cx.add_window_view(|window, cx| {
        window.set_scale_factor(1.0);
        let mut editor = VideoEditorWindow::new_for_test(Some(project.clone()), cx);
        editor.load_preview(cx);
        window.focus(&editor.focus_handle, cx);
        editor
    });
    if narrow {
        cx.simulate_resize(size(px(720.0), px(520.0)));
    }
    cx.run_until_parked();
    cx.settle();
    if narrow {
        assert_eq!(
            cx.update(|window, _| window.viewport_size()),
            size(px(720.0), px(520.0))
        );
    }
    let reopened_preview = cx.update(|_, app| {
        reopened.update(app, |editor, _| {
            assert_eq!(editor.state, saved_state);
            editor
                .preview_image()
                .expect("reopened editor preview")
                .as_bytes(0)
                .expect("reopened preview pixels")
                .to_vec()
        })
    });
    assert_eq!(reopened_preview, edited_preview);

    let output = dir.path().join("edited.mp4");
    cx.update(|_, app| {
        reopened.update(app, |editor, cx| {
            editor.start_export_to_path(project.clone(), output.clone(), editor.state.clone(), cx);
        })
    });
    cx.run_until_parked();
    reopened.update(&mut cx.cx, |editor, _| {
        assert!(!editor.is_exporting);
        assert!(editor.export_error.is_none());
        assert!(editor.export_completed_at.is_some());
    });
    assert_eq!(&*notifications.borrow(), &["Export Complete"]);
    assert_eq!(cx.cx.revealed_paths(), vec![output.clone()]);

    let exported =
        crate::video::decoder::VideoDecoder::open(&output).expect("decode UI-edited export");
    let frame = exported.frame_at(0.0).expect("exported first frame");
    assert_eq!(
        (frame.width, frame.height),
        (source_info.width, source_info.height)
    );
    assert_eq!(frame.bgra.len(), reopened_preview.len());
    let mut roi_error = 0u64;
    let mut roi_samples = 0u64;
    let mean_error = frame
        .bgra
        .iter()
        .zip(&reopened_preview)
        .map(|(actual, expected)| u64::from(actual.abs_diff(*expected)))
        .sum::<u64>() as f64
        / reopened_preview.len() as f64;
    assert!(
        mean_error < 8.0,
        "reopened preview/export mean error {mean_error}"
    );
    for y in
        annotation_bounds.1.saturating_sub(8)..(annotation_bounds.3 + 8).min(frame.height as usize)
    {
        for x in annotation_bounds.0.saturating_sub(8)
            ..(annotation_bounds.2 + 8).min(frame.width as usize)
        {
            let pixel = (y * frame.width as usize + x) * 4;
            for channel in 0..4 {
                roi_error += u64::from(
                    frame.bgra[pixel + channel].abs_diff(reopened_preview[pixel + channel]),
                );
                roi_samples += 1;
            }
        }
    }
    let roi_mean_error = roi_error as f64 / roi_samples as f64;
    assert!(
        roi_mean_error < 8.0,
        "reopened preview/export annotation ROI mean error {roi_mean_error}"
    );
    let mut changed_export_roi_pixels = 0usize;
    for y in
        annotation_bounds.1.saturating_sub(8)..(annotation_bounds.3 + 8).min(frame.height as usize)
    {
        for x in annotation_bounds.0.saturating_sub(8)
            ..(annotation_bounds.2 + 8).min(frame.width as usize)
        {
            let pixel = (y * frame.width as usize + x) * 4;
            if (0..3).any(|channel| {
                frame.bgra[pixel + channel].abs_diff(original_preview[pixel + channel]) > 24
            }) {
                changed_export_roi_pixels += 1;
            }
        }
    }
    assert!(
        changed_export_roi_pixels > 20,
        "exported video does not contain the UI drawing edit"
    );
    let mut changed_preview_pixels = 0usize;
    let mut edited_error = 0u64;
    let mut original_error = 0u64;
    for pixel in (0..frame.bgra.len()).step_by(4) {
        if !(0..3).any(|channel| {
            reopened_preview[pixel + channel].abs_diff(original_preview[pixel + channel]) > 24
        }) {
            continue;
        }
        changed_preview_pixels += 1;
        for channel in 0..3 {
            edited_error +=
                u64::from(frame.bgra[pixel + channel].abs_diff(reopened_preview[pixel + channel]));
            original_error +=
                u64::from(frame.bgra[pixel + channel].abs_diff(original_preview[pixel + channel]));
        }
    }
    assert!(
        changed_preview_pixels > 20,
        "edited preview has too few changed pixels to verify the export"
    );
    let changed_samples = (changed_preview_pixels * 3) as f64;
    let edited_mean_error = edited_error as f64 / changed_samples;
    let original_mean_error = original_error as f64 / changed_samples;
    eprintln!(
        "UI drawing mask preview/export RGB MAE: edited={edited_mean_error:.2}, original={original_mean_error:.2}, pixels={changed_preview_pixels}"
    );
    assert!(
        edited_mean_error < 32.0,
        "decoded export differs from edited preview on changed pixels: MAE={edited_mean_error:.2}"
    );
    assert!(
        edited_mean_error + 8.0 < original_mean_error,
        "decoded export changed pixels do not favor the edited preview: edited MAE={edited_mean_error:.2}, original MAE={original_mean_error:.2}"
    );

    let later_time = (source_info.duration * 7.0).floor() / 10.0;
    reopened.update(&mut cx.cx, |editor, cx| editor.set_playhead(later_time, cx));
    cx.run_until_parked();
    cx.settle();
    let later_preview = cx.update(|_, app| {
        reopened.update(app, |editor, _| {
            editor
                .preview_image()
                .expect("later editor preview")
                .as_bytes(0)
                .expect("later preview pixels")
                .to_vec()
        })
    });
    let later_source = source.frame_at(later_time).expect("later recording frame");
    let source_changed = first_frame
        .bgra
        .iter()
        .zip(later_source.bgra.iter())
        .filter(|(first, later)| first.abs_diff(**later) > 32)
        .count()
        > 20;
    if source_changed {
        assert!(
            reopened_preview
                .iter()
                .zip(&later_preview)
                .any(|(first, later)| first.abs_diff(*later) > 16),
            "the preview did not update when the recorded content changed"
        );
    }
    let later_frame = exported.frame_at(later_time).expect("later exported frame");
    assert_eq!(later_frame.bgra.len(), later_preview.len());
    let later_error = later_frame
        .bgra
        .iter()
        .zip(&later_preview)
        .map(|(actual, expected)| u64::from(actual.abs_diff(*expected)))
        .sum::<u64>() as f64
        / later_preview.len() as f64;
    assert!(
        later_error < 8.0,
        "later preview/export mean error at {later_time}s: {later_error}"
    );
    if let Some(directory) = std::env::var_os("PORATAKE_TEST_VIDEO_EVIDENCE") {
        let directory = PathBuf::from(directory);
        assert!(narrow && directory.is_absolute() && directory.is_dir());
        let save_frame = |name: &str, pixels: &[u8]| {
            let mut rgba = pixels.to_vec();
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            image::RgbaImage::from_raw(frame.width, frame.height, rgba)
                .unwrap()
                .save(directory.join(name))
                .unwrap();
        };
        save_frame("narrow-video-preview.png", &reopened_preview);
        save_frame("narrow-video-export-frame.png", &frame.bgra);
        save_frame("narrow-video-later-preview.png", &later_preview);
        save_frame("narrow-video-later-export-frame.png", &later_frame.bgra);
        std::fs::copy(&output, directory.join("narrow-video-export.mp4")).unwrap();
        let metrics = serde_json::json!({
            "viewport": [720, 520],
            "frameSize": [frame.width, frame.height],
            "firstMeanError": mean_error,
            "firstAnnotationRegionMeanError": roi_mean_error,
            "changedPixels": changed_preview_pixels,
            "editedChangedPixelMeanError": edited_mean_error,
            "originalChangedPixelMeanError": original_mean_error,
            "laterTime": later_time,
            "laterMeanError": later_error,
        });
        std::fs::write(
            directory.join("narrow-video-export-metrics.json"),
            serde_json::to_vec_pretty(&metrics).unwrap(),
        )
        .unwrap();
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[herogpui::test]
fn cancelled_export_finishes_before_a_retry_can_start(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    test_state(cx, dir.path());
    let notifications = crate::system::notification::capture_for_test();
    let project = dir.path().join("Cancel workflow.poratake");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        project::recording_video_path(&project),
        include_bytes!("../../ui/parity/fixtures/capture.mov"),
    )
    .unwrap();
    let output = dir.path().join("retry.mp4");
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));
    let first = window
        .update(cx, |editor, _, cx| {
            editor.state.source_duration = Some(2.);
            editor.state.segments = vec![model::Segment::spanning(2.)];
            editor.state.wallpaper.enabled = false;
            editor.state.export_settings.resolution = "original".into();
            editor.state.export_settings.frame_rate = "10".into();
            editor.state.export_settings.open_in_finder = false;
            let state = editor.state.clone();
            editor.start_export_to_path(project.clone(), output.clone(), state.clone(), cx);
            let first = editor.export_cancelled.clone();
            editor.cancel_export(cx);
            editor.start_export_to_path(project.clone(), output.clone(), state, cx);
            assert!(Arc::ptr_eq(&first, &editor.export_cancelled));
            assert!(editor.is_exporting);
            first
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |editor, _, _| {
            assert!(!editor.is_exporting);
            assert!(editor.export_error.is_none());
            assert!(editor.export_completed_at.is_none());
        })
        .unwrap();
    assert!(!output.exists());
    assert!(notifications.borrow().is_empty());

    window
        .update(cx, |editor, _, cx| {
            editor.start_export_to_path(project.clone(), output.clone(), editor.state.clone(), cx);
            assert!(!Arc::ptr_eq(&first, &editor.export_cancelled));
            assert!(editor.is_exporting);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |editor, _, _| {
            assert!(!editor.is_exporting);
            assert!(editor.export_error.is_none());
            assert!(editor.export_completed_at.is_some());
        })
        .unwrap();
    assert!(crate::video::decoder::VideoDecoder::open(&output)
        .unwrap()
        .frame_at(0.)
        .is_some());
    assert_eq!(&*notifications.borrow(), &["Export Complete"]);
}

#[herogpui::test]
fn a_failed_export_keeps_its_error_until_the_next_attempt(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    test_state(cx, dir.path());
    let window = cx.add_window(|_window, cx| VideoEditorWindow::new_for_test(None, cx));

    window
        .update(cx, |editor, _window, _cx| {
            editor.export_error = Some(SharedString::from("ffmpeg exited with 1"));
            assert_eq!(
                editor.export_error().as_deref(),
                Some("ffmpeg exited with 1")
            );
        })
        .expect("update editor");
}

#[test]
fn the_progress_fill_eases_rather_than_jumping() {
    let first = tween_progress(0.0, 1.0, 100);
    assert!(first > 0.0 && first < 1.0, "{first}");
    let second = tween_progress(first, 1.0, 100);
    assert!(second > first && second < 1.0, "{second}");
    assert_eq!(tween_progress(0.5, 0.5, 100), 0.5);
}

#[test]
fn the_subtitle_summary_names_the_model_and_the_prompt() {
    let mut data = crate::video::sidecars::SubtitleData::default();
    data.segments
        .push(crate::video::sidecars::SubtitleSegment::default());
    data.meta.model = "base".to_string();
    assert_eq!(
        subtitle_summary(&data),
        "1 segments \u{b7} Generated with base model"
    );
    data.meta.prompt = Some("names".to_string());
    assert_eq!(
        subtitle_summary(&data),
        "1 segments \u{b7} Generated with base model \u{b7} Using custom prompt"
    );
}

#[test]
fn the_export_duration_reads_the_way_electron_formats_it() {
    assert_eq!(format_export_duration(9.4), "9s");
    assert_eq!(format_export_duration(65.0), "1m 5s");
    assert_eq!(format_export_duration(0.0), "0s");
}

#[herogpui::test]
fn a_burst_of_edits_writes_once_with_a_fresh_saved_at(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    test_state(cx, dir.path());
    let project = dir.path().join("Take.poratake");
    std::fs::create_dir_all(&project).expect("project dir");
    let window =
        cx.add_window(|_window, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));

    for size in [120.0, 140.0, 160.0] {
        window
            .update(cx, |editor, _window, cx| {
                editor.update_cursor(cx, move |style| style.size = size);
            })
            .expect("update editor");
    }
    cx.executor().advance_clock(SAVE_DEBOUNCE * 3);
    cx.run_until_parked();

    let written = model::load_state(&project);
    assert_eq!(
        written.cursor_style.size, 160.0,
        "only the last value lands"
    );
    assert!(
        chrono::DateTime::parse_from_rfc3339(&written.saved_at).is_ok(),
        "savedAt must be a fresh RFC 3339 timestamp, got {:?}",
        written.saved_at
    );
}

#[herogpui::test]
fn editor_hotkeys_reach_the_focused_window(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json"))
            .expect("load config"),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let window = cx.add_window(|window, cx| {
        let editor = VideoEditorWindow::new_for_test(None, cx);
        window.focus(&editor.focus_handle, cx);
        editor
    });
    cx.refresh().expect("draw editor");
    cx.run_until_parked();

    cx.simulate_keystrokes(window.into(), "space");
    assert!(window.update(cx, |editor, _, _| editor.is_playing).unwrap());

    cx.simulate_keystrokes(window.into(), "ctrl-s");
    assert!(window
        .update(cx, |editor, _, _| {
            editor.state.ui.sidebar_open && editor.active_tab() == SidebarTab::Export
        })
        .unwrap());
}

#[herogpui::test]
fn space_starts_playback_from_the_hovered_frame(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut editor = VideoEditorWindow::new_for_test(None, cx);
        editor.state.source_duration = Some(4.);
        editor.state.segments = vec![model::Segment::spanning(4.)];
        editor.pixels_per_second = 80.;
        editor.playhead = 0.5;
        window.focus(&editor.focus_handle, cx);
        editor
    });
    cx.settle();
    let lane = cx.expect("timeline-lane-zoom");
    let pointer = gpui::point(lane.left() + px(160.), lane.center().y);
    cx.simulate_mouse_move(pointer, None, gpui::Modifiers::none());
    cx.settle();
    let hovered = cx.update(|_, cx| editor.read(cx).preview_playhead.unwrap());
    assert_eq!(hovered, 2.);

    cx.press("space");
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(editor.is_playing);
        assert_eq!(editor.playhead, hovered);
        assert!(editor.preview_playhead.is_none());
    });
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.settle();
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(editor.playhead > hovered);
        assert!(editor.preview_playhead.is_none());
    });

    cx.press("space");
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.preview_seek(Some(4.), cx)));
    cx.press("space");
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(editor.is_playing);
        assert_eq!(editor.playhead, 0.);
        assert!(editor.preview_playhead.is_none());
    });
}

#[herogpui::test]
fn typing_in_a_text_field_does_not_fire_editor_shortcuts(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json"))
            .expect("load config"),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let window = cx.add_window(|window, cx| {
        let editor = VideoEditorWindow::new_for_test(None, cx);
        window.focus(&editor.focus_handle, cx);
        editor
    });
    cx.refresh().expect("draw editor");
    cx.run_until_parked();

    window
        .update(cx, |editor, window, cx| {
            let focus = editor.rename_field.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        })
        .expect("focus rename field");

    cx.simulate_keystrokes(window.into(), "space");
    assert!(!window.update(cx, |editor, _, _| editor.is_playing).unwrap());
    cx.simulate_keystrokes(window.into(), "c ctrl-s cmd-s");
    window
        .update(cx, |editor, _, _| {
            assert!(!editor.is_cut_tool_active);
            assert_ne!(editor.active_tab(), SidebarTab::Export);
        })
        .unwrap();
}

#[herogpui::test]
fn title_reserves_native_window_controls(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json"))
            .expect("load config"),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let (_, cx) = cx.add_window_view(|_, cx| VideoEditorWindow::new_for_test(None, cx));
    cx.refresh().expect("draw editor");
    cx.run_until_parked();
    let title = cx.debug_bounds("video-title").unwrap();
    let expected = if cfg!(target_os = "macos") {
        chrome::MACOS_TITLE_LEADING_INSET + chrome::PANEL_INSET
    } else {
        chrome::PANEL_INSET + 2.0 + crate::ui::window_controls::drag_area_leading_inset()
    };
    assert_eq!(title.left(), px(expected));
    assert!(title.bottom() <= px(chrome::EDITOR_TITLE_BAR_HEIGHT));
    assert_eq!(
        title.center().y,
        chrome::EDITOR_TRAFFIC_LIGHTS.y + px(chrome::TRAFFIC_LIGHT_SIZE / 2.0)
    );
}

#[herogpui::test]
fn mouse_release_outside_the_window_ends_scrubbing(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json"))
            .expect("load config"),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let editor = VideoEditorWindow::new_for_test(None, cx);
        window.focus(&editor.focus_handle, cx);
        editor
    });
    cx.update(|_window, cx| {
        editor.update(cx, |editor, _cx| {
            editor.begin_scrub();
        });
    });
    cx.refresh().expect("draw editor");
    cx.run_until_parked();

    cx.simulate_mouse_up(
        gpui::point(px(-10.0), px(-10.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );

    cx.read(|cx| {
        let editor = editor.read(cx);
        assert!(!editor.is_scrubbing);
    });
}

#[herogpui::test]
fn sidebar_content_is_retained_until_collapse_finishes(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json"))
            .expect("load config"),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let window = cx.add_window(|_window, cx| VideoEditorWindow::new_for_test(None, cx));
    window
        .update(cx, |editor, _window, cx| {
            editor.state.ui.sidebar_open = true;
            editor.toggle_sidebar(cx);
            assert!(editor.sidebar_closing);
        })
        .unwrap();

    cx.executor().advance_clock(SIDEBAR_ANIMATION_DURATION);
    cx.run_until_parked();

    assert!(!window
        .update(cx, |editor, _, _| editor.sidebar_closing)
        .unwrap());
}

#[test]
fn playback_uses_the_source_frame_rate() {
    assert_eq!(playback_tick(30.0), Duration::from_secs_f64(1.0 / 30.0));
    assert_eq!(playback_tick(60.0), Duration::from_secs_f64(1.0 / 60.0));
    assert_eq!(playback_tick(120.0), Duration::from_secs_f64(1.0 / 120.0));
    assert_eq!(playback_tick(f64::NAN), playback_tick(60.0));
}

#[cfg(target_os = "macos")]
fn editor_with_preview_source(
    cx: &mut gpui::TestAppContext,
    directory: &std::path::Path,
) -> gpui::Entity<VideoEditorWindow> {
    test_state(cx, directory);
    let project = directory.join("Preview.poratake");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        project::recording_video_path(&project),
        include_bytes!("../../ui/parity/fixtures/capture.mov"),
    )
    .unwrap();
    cx.update(|cx| {
        cx.new(|cx| {
            let mut editor = VideoEditorWindow::new_for_test(None, cx);
            editor.state.source_duration = Some(2.);
            editor.state.segments = vec![model::Segment::spanning(2.)];
            editor.state.wallpaper.enabled = false;
            let source = preview::Source::open(&project, editor.state.clone()).unwrap();
            editor.source = Some(Arc::new(parking_lot::Mutex::new(source)));
            editor
        })
    })
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn an_in_flight_preview_frame_is_discarded_after_a_seek(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let editor = editor_with_preview_source(cx, directory.path());
    cx.update(|cx| {
        editor.update(cx, |editor, cx| {
            editor.request_frame(cx);
            editor.set_playhead(1., cx);
        });
    });
    while cx.update(|cx| editor.read(cx).queued_frame.is_some()) {
        assert!(cx.executor().tick());
    }
    assert!(
        cx.update(|cx| editor.read(cx).preview_image().is_none()),
        "the old frame was published ahead of the requested seek"
    );
    cx.run_until_parked();
    let after_seek = cx.update(|cx| editor.read(cx).preview_image().unwrap());

    cx.update(|cx| {
        editor.update(cx, |editor, cx| {
            editor.begin_scrub();
            editor.set_playhead(0.5, cx);
            editor.set_playhead(0.75, cx);
        });
    });
    while cx.update(|cx| editor.read(cx).queued_frame.is_some()) {
        assert!(cx.executor().tick());
    }
    let while_scrubbing = cx.update(|cx| editor.read(cx).preview_image().unwrap());
    assert!(!Arc::ptr_eq(&after_seek, &while_scrubbing));
    cx.run_until_parked();
}

#[cfg(target_os = "macos")]
#[test]
fn the_first_preview_after_a_committed_edit_uses_the_applied_state() {
    let dispatcher = gpui::TestDispatcher::new(0);
    let scheduler = dispatcher.scheduler().clone();
    let mut cx = gpui::TestAppContext::build(dispatcher, None);
    let directory = tempfile::tempdir().unwrap();
    let editor = editor_with_preview_source(&mut cx, directory.path());
    cx.update(|cx| editor.update(cx, |editor, cx| editor.request_frame(cx)));
    while !scheduler.tick_background_only() {
        assert!(scheduler.tick());
    }
    while scheduler.tick_background_only() {}

    cx.update(|cx| {
        editor.update(cx, |editor, cx| {
            editor.update_wallpaper(cx, |wallpaper| {
                wallpaper.enabled = true;
                wallpaper.aspect_ratio = Some(serde_json::json!({ "width": 1, "height": 1 }));
            });
        });
    });
    while cx.update(|cx| editor.read(cx).preview_image().is_none()) {
        assert!(scheduler.tick());
    }
    let size = cx.update(|cx| editor.read(cx).preview_image().unwrap().size(0));
    assert_eq!(
        size.width, size.height,
        "first preview must reflect the square wallpaper"
    );
    cx.run_until_parked();
    scheduler.drain_tasks();
}

#[cfg(target_os = "macos")]
#[test]
fn hidden_playback_advances_without_replacing_the_preview() {
    let dispatcher = gpui::TestDispatcher::new(0);
    let scheduler = dispatcher.scheduler().clone();
    let clock = scheduler.clock();
    let mut cx = gpui::TestAppContext::build(dispatcher, None);
    let directory = tempfile::tempdir().unwrap();
    test_state(&mut cx, directory.path());
    let recording = directory.path().join("Preview.mov");
    std::fs::write(
        &recording,
        include_bytes!("../../ui/parity/fixtures/capture.mov"),
    )
    .unwrap();
    let window = cx.update(|cx| {
        VideoEditorWindow::open(cx, Some(recording.to_string_lossy().into_owned()));
        registry::handle(RegistryKind::VideoEditor, cx).unwrap()
    });
    let editor = window
        .downcast::<VideoEditorWindow>()
        .unwrap()
        .update(&mut cx, |_, _, cx| cx.entity())
        .unwrap();
    cx.run_until_parked();
    let initial_image = cx.update(|cx| editor.read(cx).preview_image().unwrap());
    let initial_playhead = cx.update(|cx| editor.read(cx).playhead);
    cx.update(|cx| {
        editor.update(cx, |editor, cx| {
            editor.toggle_playback(cx);
            editor.request_frame(cx);
        });
    });
    cx.simulate_window_visibility_change(window, gpui::WindowVisibility::Hidden);
    cx.run_until_parked();

    clock.advance(Duration::from_millis(500));
    cx.run_until_parked();
    cx.update(|cx| {
        let editor = editor.read(cx);
        assert!(editor.is_playing);
        assert_eq!(editor.playhead, initial_playhead);
        assert!(!editor.compose_in_flight);
        assert!(Arc::ptr_eq(
            &editor.preview_image().unwrap(),
            &initial_image
        ));
    });
    cx.simulate_window_visibility_change(window, gpui::WindowVisibility::Visible);
    cx.run_until_parked();
    let revealed_image = cx.update(|cx| {
        let editor = editor.read(cx);
        assert!((editor.playhead - initial_playhead - 0.5).abs() < 1e-9);
        editor.preview_image().unwrap()
    });
    assert!(!Arc::ptr_eq(&revealed_image, &initial_image));

    cx.simulate_window_visibility_change(window, gpui::WindowVisibility::Hidden);
    clock.advance(Duration::from_secs(2));
    cx.run_until_parked();
    cx.update(|cx| {
        let editor = editor.read(cx);
        assert!(!editor.is_playing);
        assert_eq!(editor.playhead, editor.total_duration());
        assert!(Arc::ptr_eq(
            &editor.preview_image().unwrap(),
            &revealed_image
        ));
    });
    cx.simulate_window_visibility_change(window, gpui::WindowVisibility::Visible);
    cx.run_until_parked();
    let final_image = cx.update(|cx| editor.read(cx).preview_image().unwrap());
    assert!(!Arc::ptr_eq(&final_image, &revealed_image));
    scheduler.drain_tasks();
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn covered_playback_replans_after_a_seek_or_duration_edit(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let editor = cx.update(|cx| {
        cx.new(|cx| {
            let mut editor = VideoEditorWindow::new_for_test(None, cx);
            editor.state.source_duration = Some(10.);
            editor.state.segments = vec![model::Segment::spanning(10.)];
            editor.set_preview_window_hidden(true, cx);
            editor.toggle_playback(cx);
            editor
        })
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|cx| {
        editor.update(cx, |editor, cx| {
            editor.toggle_playback(cx);
            assert_eq!(editor.playhead, 1.);
            editor.toggle_playback(cx);
            editor.set_playhead(4., cx);
            editor.commit(cx, |state| state.segments[0].original_end = 5.);
        });
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|cx| {
        let editor = editor.read(cx);
        assert_eq!(editor.playhead, 5.);
        assert!(!editor.is_playing);
    });
}

#[test]
fn a_late_playback_tick_recovers_at_the_next_source_frame_boundary() {
    let dispatcher = gpui::TestDispatcher::new(0);
    let scheduler = dispatcher.scheduler().clone();
    let clock = scheduler.clock();
    let mut cx = gpui::TestAppContext::build(dispatcher, None);
    let directory = tempfile::tempdir().unwrap();
    test_state(&mut cx, directory.path());
    let editor = cx.update(|cx| {
        cx.new(|cx| {
            let mut editor = VideoEditorWindow::new_for_test(None, cx);
            editor.state.source_duration = Some(4.);
            editor.state.segments = vec![model::Segment::spanning(4.)];
            editor.source_frame_rate = 30.;
            editor.is_playing = true;
            editor.drive_playback(cx);
            editor
        })
    });
    cx.run_until_parked();

    let period = playback_tick(30.);
    let late_by = Duration::from_millis(9);
    let assert_playhead = |cx: &mut gpui::TestAppContext, expected: Duration| {
        cx.update(|cx| {
            let actual = editor.read(cx).playhead;
            assert!(
                (actual - expected.as_secs_f64()).abs() < 1e-9,
                "playhead was {actual}, expected {expected:?}"
            );
        });
    };
    clock.advance(period + late_by);
    cx.run_until_parked();
    assert_playhead(&mut cx, period + late_by);

    clock.advance(period - late_by);
    cx.run_until_parked();
    assert_playhead(&mut cx, period * 2);

    clock.advance(period * 3 + late_by);
    cx.run_until_parked();
    assert_playhead(&mut cx, period * 5 + late_by);
    clock.advance(period - late_by);
    cx.run_until_parked();
    assert_playhead(&mut cx, period * 6);
    scheduler.drain_tasks();
}

#[test]
fn frame_stepping_is_a_fixed_thirty_per_second() {
    assert_eq!(FRAME_STEP, 1.0 / 30.0);
}

#[test]
fn first_frame_uses_the_export_frame_rate() {
    let mut state = VideoEditorState::default();
    state.first_frame.enabled = true;
    state.first_frame.image_data = Some("data:,".into());
    state.export_settings.frame_rate = "24".into();
    assert_eq!(first_frame_duration(&state), 1.0 / 24.0);
    state.first_frame.enabled = false;
    assert_eq!(first_frame_duration(&state), 0.0);
}

#[test]
fn active_preview_quality_tracks_the_frame_budget() {
    let budget = active_preview_budget(60.0);
    assert_eq!(
        adjust_preview_quality(
            INITIAL_PREVIEW_QUALITY,
            0,
            budget + Duration::from_millis(1),
            Duration::ZERO,
            budget
        ),
        (INITIAL_PREVIEW_QUALITY - 1, 0)
    );
    assert_eq!(
        adjust_preview_quality(
            INITIAL_PREVIEW_QUALITY - 1,
            PREVIEW_QUALITY_RAISE_FRAMES - 1,
            Duration::from_millis(1),
            Duration::ZERO,
            budget
        ),
        (INITIAL_PREVIEW_QUALITY, 0)
    );
    assert_eq!(
        adjust_preview_quality(
            0,
            0,
            budget + Duration::from_millis(1),
            Duration::ZERO,
            budget
        ),
        (0, 0)
    );
    assert!(
        active_preview_budget(30.0).abs_diff(Duration::from_secs_f64(0.75 / 30.0))
            <= Duration::from_nanos(1)
    );
}

#[test]
fn a_severe_decode_stall_lowers_quality_while_mild_decode_preserves_it() {
    let budget = active_preview_budget(60.0);
    let slow_decode = Duration::from_millis(1500);
    let sub_budget_decode = budget.mul_f32(0.7);
    let render = Duration::from_millis(4);
    assert_eq!(
        adjust_preview_quality(
            INITIAL_PREVIEW_QUALITY - 1,
            PREVIEW_QUALITY_RAISE_FRAMES - 1,
            slow_decode + render,
            slow_decode,
            budget
        ),
        (INITIAL_PREVIEW_QUALITY - 2, 0)
    );
    assert_eq!(
        adjust_preview_quality(
            INITIAL_PREVIEW_QUALITY,
            0,
            sub_budget_decode + render,
            sub_budget_decode,
            budget
        ),
        (INITIAL_PREVIEW_QUALITY, 1)
    );
    assert_eq!(
        adjust_preview_quality(
            INITIAL_PREVIEW_QUALITY - 1,
            PREVIEW_QUALITY_RAISE_FRAMES - 1,
            sub_budget_decode + render,
            sub_budget_decode,
            budget
        ),
        (INITIAL_PREVIEW_QUALITY, 0)
    );
    assert_eq!(
        adjust_preview_quality(
            INITIAL_PREVIEW_QUALITY,
            0,
            slow_decode + budget + render,
            slow_decode,
            budget
        ),
        (INITIAL_PREVIEW_QUALITY - 1, 0)
    );
}

#[test]
fn sidebar_animation_runs_in_both_directions() {
    assert_eq!(sidebar_animation_visibility(true, 0.25), 0.25);
    assert_eq!(sidebar_animation_visibility(false, 0.25), 0.75);
}

#[test]
fn keyboard_demo_resolves_bundled_samples() {
    let path = crate::video::keyboard_audio::sample_path("cherry-blue", 1)
        .expect("bundled keyboard sample");
    assert!(path.ends_with("press-1.wav"));
    assert!(path.is_file());
}

#[herogpui::test]
fn delete_recording_waits_for_an_explicit_confirmation(cx: &mut gpui::TestAppContext) {
    const CHILD: &str = "PORATAKE_TEST_VIDEO_EDITOR_DELETE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let directory = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "windows::video_editor::keyboard_demo_tests::delete_recording_waits_for_an_explicit_confirmation",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("RUST_BACKTRACE", "1")
            .env(crate::config::store::CONFIG_DIR_ENV, directory.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let profile = crate::config::store::config_dir();
    test_state(cx, &profile);

    let project = profile.join("Delete Me.poratake");
    std::fs::create_dir(&project).unwrap();
    let recording = crate::video::project::recording_video_path(&project);
    std::fs::write(&recording, b"fixture video").unwrap();
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));

    window
        .update(cx, |editor, window, cx| {
            editor.delete_recording(window, cx);
            editor.delete_recording(window, cx);
            assert!(editor.confirmation.is_some());
        })
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.click("confirmation-cancel");
    assert!(recording.is_file());
    window
        .update(cx, |editor, _, _| assert!(editor.confirmation.is_none()))
        .unwrap();

    window
        .update(cx, |editor, window, cx| editor.delete_recording(window, cx))
        .unwrap();
    let confirm = visual.expect("confirmation-confirm").center();
    visual.simulate_mouse_move(confirm, None, gpui::Modifiers::none());
    visual.simulate_mouse_down(confirm, gpui::MouseButton::Left, gpui::Modifiers::none());
    visual.simulate_mouse_up(confirm, gpui::MouseButton::Left, gpui::Modifiers::none());
    assert!(!project.exists());
    assert!(window.update(cx, |_, _, _| ()).is_err());
    cx.run_until_parked();
    cx.add_window(|_, cx| VideoEditorWindow::new_for_test(None, cx))
        .update(cx, |_, _, _| ())
        .expect("app remains usable after the editor closes");
}

#[herogpui::test]
fn reset_waits_for_an_explicit_confirmation(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Reset Me.poratake");
    std::fs::create_dir(&project).unwrap();
    let window = cx.add_window(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));

    window
        .update(cx, |editor, window, cx| {
            editor.state.source_duration = Some(4.0);
            editor.state.segments = vec![model::Segment::spanning(4.0)];
            editor.state.zoom_segments = vec![model::ZoomSegment {
                id: "keep".into(),
                ..Default::default()
            }];
            editor.state.ui.sidebar_tab = "export".to_string();
            editor.confirm_reset(window, cx);
            editor.confirm_reset(window, cx);
            editor.delete_recording(window, cx);
            assert!(editor.confirmation.is_some());
        })
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.click("confirmation-cancel");
    window
        .update(cx, |editor, _, _| {
            assert!(editor.confirmation.is_none());
            assert_eq!(editor.state.zoom_segments.len(), 1);
            assert_eq!(editor.state.ui.sidebar_tab, "export");
        })
        .unwrap();

    window
        .update(cx, |editor, window, cx| editor.confirm_reset(window, cx))
        .unwrap();
    assert!(visual.find("confirmation-confirm").is_some());
    visual.click("confirmation-confirm");
    window
        .update(cx, |editor, _, _| {
            assert!(editor.confirmation.is_none());
            assert!(editor.state.zoom_segments.is_empty());
            assert_eq!(editor.state.ui.sidebar_tab, "cursor");
        })
        .expect("reset keeps the editor window open");
}

#[herogpui::test]
fn export_eta_matches_the_electron_estimator(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json"))
            .expect("load config"),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let (editor, cx) = cx.add_window_view(|_, cx| VideoEditorWindow::new_for_test(None, cx));
    cx.update(|_window, cx| {
        editor.update(cx, |editor, cx| {
            editor.export_started_at =
                Some(cx.background_executor().now() - Duration::from_secs(10));
            editor.export_progress = 0.01;
            editor.update_export_eta(cx);
            assert_eq!(editor.export_remaining_secs(), None);
            editor.export_progress = 0.5;
            editor.update_export_eta(cx);
            assert_eq!(editor.export_remaining_secs(), Some(10));
            editor.export_progress = 0.75;
            editor.update_export_eta(cx);
            let smoothed = editor.export_remaining.expect("smoothed eta");
            assert!((smoothed - 9.33).abs() < 0.5, "smoothed eta {smoothed}");
        });
    });
}

#[herogpui::test]
fn video_track_right_click_opens_context_menu_and_dispatches_actions(
    cx: &mut gpui::TestAppContext,
) {
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("VideoMenu.poratake");
    std::fs::create_dir(&project).unwrap();
    let state = VideoEditorState {
        source_duration: Some(6.0),
        segments: vec![model::Segment::spanning(6.0)],
        music_tracks: vec![model::MusicTrack {
            id: "sys".into(),
            group_id: "sys".into(),
            name: "Audio".into(),
            source: crate::video::audio_tracks::SYSTEM_SOURCE.into(),
            enabled: true,
            start_time: 0.0,
            end_time: 6.0,
            original_duration: 6.0,
            ..Default::default()
        }],
        ..Default::default()
    };
    model::save_state(&project, &state);
    let (editor, cx) =
        cx.add_window_view(|_, cx| VideoEditorWindow::new_for_test(Some(project), cx));
    cx.settle();

    let segment_id = cx.read(|cx| editor.read(cx).state.segments[0].id.clone());
    let selector = format!("timeline-clip-{segment_id}");

    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| editor.set_playhead(3.0, cx));
    });
    cx.settle();

    let clip_center = cx.expect(&selector).center();
    cx.simulate_mouse_down(
        clip_center,
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        clip_center,
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.settle();

    cx.read(|cx| {
        let view = editor.read(cx);
        assert!(view.menu.is_open(cx));
        assert_eq!(view.selected_clip.as_deref(), Some(segment_id.as_str()));
    });

    cx.simulate_keystrokes("home enter");
    cx.settle();
    cx.read(|cx| {
        let view = editor.read(cx);
        assert!(!view.menu.is_open(cx));
        assert_eq!(view.state.segments.len(), 2);
    });

    let first_id = cx.read(|cx| editor.read(cx).state.segments[0].id.clone());
    let first_center = cx.expect(&format!("timeline-clip-{first_id}")).center();
    cx.simulate_mouse_down(
        first_center,
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        first_center,
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.settle();

    cx.read(|cx| {
        let view = editor.read(cx);
        assert!(view.menu.is_open(cx), "second right click should open menu");
    });

    cx.press("end enter");
    cx.settle();
    cx.read(|cx| {
        let view = editor.read(cx);
        assert_eq!(view.state.segments.len(), 1);
        assert_eq!(view.state.segments[0].id, first_id);
    });

    let mute_center = cx.expect(&format!("timeline-clip-{first_id}")).center();
    cx.simulate_mouse_down(
        mute_center,
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        mute_center,
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.settle();

    cx.press("end enter");
    cx.settle();
    cx.read(|cx| {
        let view = editor.read(cx);
        assert!(!view.state.audio_style.system_audio_enabled);
        assert!(!view.state.music_tracks[0].enabled);
    });

    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            let id = SharedString::from(editor.state.segments[0].id.clone());
            editor.set_video_segment_speed(id, 2.0, cx);
        });
    });
    cx.settle();
    cx.read(|cx| {
        assert_eq!(editor.read(cx).state.segments[0].speed, Some(2.0));
    });

    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.reset_video_cuts(cx);
        });
    });
    cx.settle();
    cx.read(|cx| {
        let view = editor.read(cx);
        assert_eq!(view.state.segments.len(), 1);
        assert_eq!(view.state.segments[0].speed, None);
    });
}

#[herogpui::test]
fn subtitle_cue_editor_edits_seeks_splits_merges_persists_and_exports(
    cx: &mut gpui::TestAppContext,
) {
    use crate::video::sidecars::{
        load_subtitle, save_subtitle, SubtitleData, SubtitleMeta, SubtitleSegment, SubtitleWord,
    };
    use crate::windows::video_editor::subtitle_editor::SubtitleExportFormat;
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Subtitles.poratake");
    std::fs::create_dir(&project).unwrap();
    let mut state = VideoEditorState {
        source_duration: Some(10.0),
        segments: vec![model::Segment {
            id: "seg-0".into(),
            original_start: 0.0,
            original_end: 10.0,
            trim_min_start: 0.0,
            trim_max_end: 10.0,
            speed: Some(2.0),
        }],
        ..Default::default()
    };
    state.ui.sidebar_open = true;
    state.ui.sidebar_tab = SidebarTab::Subtitle.id().into();
    model::save_state(&project, &state);
    save_subtitle(
        &project,
        &SubtitleData {
            segments: vec![
                SubtitleSegment {
                    start: 1.0,
                    end: 4.0,
                    text: "Hello brave world".into(),
                    words: Some(vec![SubtitleWord {
                        text: "Hello".into(),
                        start: 1.0,
                        end: 1.5,
                    }]),
                },
                SubtitleSegment {
                    start: 5.0,
                    end: 8.0,
                    text: "Second cue".into(),
                    words: None,
                },
            ],
            meta: SubtitleMeta {
                generated_at: "2026-01-01T00:00:00Z".into(),
                language: "en".into(),
                model: "base".into(),
                prompt: None,
            },
        },
    )
    .unwrap();

    let (editor, cx) =
        cx.add_window_view(|_, cx| VideoEditorWindow::new_for_test(Some(project.clone()), cx));
    cx.simulate_resize(size(px(1200.0), px(900.0)));
    cx.settle();

    cx.expect("subtitle-add-cue");
    cx.expect("subtitle-export-srt");
    cx.expect("subtitle-export-vtt");
    cx.expect("subtitle-export-txt");
    cx.expect("subtitle-cue-start-0");
    cx.expect("subtitle-cue-end-0");
    cx.expect("subtitle-cue-text-0");
    cx.expect("subtitle-cue-split-0");
    cx.expect("subtitle-cue-merge-0");
    cx.expect("subtitle-cue-delete-0");

    let seek_btn = cx.expect("subtitle-cue-seek-1").center();
    cx.simulate_click(seek_btn, gpui::Modifiers::none());
    cx.settle();
    cx.read(|cx| {
        assert!((editor.read(cx).playhead - 2.5).abs() < 0.01);
    });

    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.set_subtitle_cue_start(0, "00:01.500", cx);
            editor.set_subtitle_cue_end(0, "00:04.500", cx);
            editor.set_subtitle_cue_text(0, "Edited line one\nLine two".into(), cx);
        });
    });
    cx.settle();
    cx.read(|cx| {
        let sub = editor.read(cx).subtitles.as_ref().unwrap();
        assert!((sub.segments[0].start - 1.5).abs() < 0.001);
        assert!((sub.segments[0].end - 4.5).abs() < 0.001);
        assert_eq!(sub.segments[0].text, "Edited line one\nLine two");
        assert!(sub.segments[0].words.is_none());
    });

    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.undo(cx)));
    cx.settle();
    cx.read(|cx| {
        let sub = editor.read(cx).subtitles.as_ref().unwrap();
        assert_eq!(sub.segments[0].text, "Hello brave world");
    });

    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.redo(cx)));
    cx.settle();
    cx.read(|cx| {
        let sub = editor.read(cx).subtitles.as_ref().unwrap();
        assert_eq!(sub.segments[0].text, "Edited line one\nLine two");
    });

    let split_btn = cx.expect("subtitle-cue-split-0").center();
    cx.simulate_click(split_btn, gpui::Modifiers::none());
    cx.settle();
    cx.read(|cx| {
        let sub = editor.read(cx).subtitles.as_ref().unwrap();
        assert_eq!(sub.segments.len(), 3);
    });

    let merge_btn = cx.expect("subtitle-cue-merge-0").center();
    cx.simulate_click(merge_btn, gpui::Modifiers::none());
    cx.settle();
    cx.read(|cx| {
        let sub = editor.read(cx).subtitles.as_ref().unwrap();
        assert_eq!(sub.segments.len(), 2);
        assert_eq!(sub.segments[0].text, "Edited line one Line two");
    });

    let add_btn = cx.expect("subtitle-add-cue").center();
    cx.simulate_click(add_btn, gpui::Modifiers::none());
    cx.settle();
    cx.read(|cx| {
        let sub = editor.read(cx).subtitles.as_ref().unwrap();
        assert_eq!(sub.segments.len(), 3);
    });

    let delete_btn = cx.expect("subtitle-cue-delete-2").center();
    cx.simulate_click(delete_btn, gpui::Modifiers::none());
    cx.settle();
    cx.read(|cx| {
        let sub = editor.read(cx).subtitles.as_ref().unwrap();
        assert_eq!(sub.segments.len(), 2);
    });

    cx.update(|_, cx| {
        editor.update(cx, |editor, _| {
            assert!(editor.flush_pending_state());
            let srt_path = directory.path().join("out.srt");
            let vtt_path = directory.path().join("out.vtt");
            let txt_path = directory.path().join("out.txt");
            editor
                .export_subtitles_to_path(SubtitleExportFormat::Srt, &srt_path)
                .unwrap();
            editor
                .export_subtitles_to_path(SubtitleExportFormat::Vtt, &vtt_path)
                .unwrap();
            editor
                .export_subtitles_to_path(SubtitleExportFormat::Txt, &txt_path)
                .unwrap();
            assert!(std::fs::read_to_string(&srt_path)
                .unwrap()
                .contains("00:00:00,750 --> 00:00:02,250"));
            assert!(std::fs::read_to_string(&vtt_path)
                .unwrap()
                .starts_with("WEBVTT\n\n00:00:00.750 --> 00:00:02.250"));
            assert!(std::fs::read_to_string(&txt_path)
                .unwrap()
                .contains("[00:00] Edited line one Line two"));
        });
    });

    let reloaded = load_subtitle(&project).unwrap();
    assert_eq!(reloaded.segments.len(), 2);
    assert_eq!(reloaded.segments[0].text, "Edited line one Line two");
}

#[herogpui::test]
fn dropping_video_editor_cancels_transcription_and_keyboard_demo(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let transcription_cancel = Arc::new(crate::video::transcription::CancelSignal::new());
    let export_cancel = Arc::new(AtomicBool::new(false));
    let keyboard_stop = Arc::new(AtomicBool::new(false));
    let window = cx.add_window(|_, cx| {
        let mut editor = VideoEditorWindow::new_for_test(None, cx);
        editor.transcription_cancel = Some(transcription_cancel.clone());
        editor.export_cancelled = export_cancel.clone();
        editor.keyboard_demo = Some(keyboard_stop.clone());
        editor
    });
    assert!(!transcription_cancel.is_cancelled());
    assert!(!export_cancel.load(Ordering::Relaxed));
    assert!(!keyboard_stop.load(Ordering::Relaxed));
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(transcription_cancel.is_cancelled());
    assert!(export_cancel.load(Ordering::Relaxed));
    assert!(keyboard_stop.load(Ordering::Relaxed));
}

#[herogpui::test]
fn escape_clears_selection_and_refocuses_editor_and_tabs_keep_arrows(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    test_state(cx, directory.path());
    let project = directory.path().join("Shortcuts.poratake");
    std::fs::create_dir(&project).unwrap();
    let state = VideoEditorState {
        source_duration: Some(10.0),
        segments: vec![model::Segment::spanning(10.0)],
        ..Default::default()
    };
    model::save_state(&project, &state);
    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut editor = VideoEditorWindow::new_for_test(Some(project), cx);
        editor.selected_clip = Some("seg-0".into());
        editor.playhead = 4.0;
        editor
    });
    cx.settle();

    let focus_handle = cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            let escape = gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("escape").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            editor.on_key(&escape, window, cx);
            assert!(editor.selected_clip.is_none());
            editor.focus_handle.clone()
        })
    });
    assert!(cx.update(|window, _| focus_handle.is_focused(window)));

    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            assert!(!editor.is_playing);
            let play = gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("space").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            editor.on_key(&play, window, cx);
            assert!(editor.is_playing);
            editor.on_key(&play, window, cx);
            assert!(!editor.is_playing);
        });
    });
}
