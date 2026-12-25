use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
#[cfg(target_os = "macos")]
use herogpui::gpui;
use poratake_daemon_common::geometry::CaptureRect;

#[cfg(any(windows, target_os = "macos"))]
use crate::history_store::HistoryItemType;

#[cfg(target_os = "macos")]
use super::super::{capture, take_notifications};
use super::super::{click_measured, event, point, px, settle, HeadlessAppContext, Modifiers, Path};
#[cfg(target_os = "macos")]
use super::annotation::drag_rectangle;
#[cfg(target_os = "macos")]
use super::verify_saved_capture;
#[cfg(windows)]
use super::DuplicateDisplayTarget;
use super::{area_picker, select_area, SELECTED_RECT};

#[cfg(windows)]
pub(super) fn wait_for_icon_restoration(cx: &mut HeadlessAppContext) {
    let started = std::time::Instant::now();
    loop {
        cx.run_until_parked();
        if crate::capture::desktop_icons::pending_transitions().is_empty() {
            return;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "desktop icon restoration did not settle"
        );
        std::thread::yield_now();
    }
}

#[cfg(target_os = "macos")]
fn configure_recording_fixture(fixture: &mut serde_json::Value, target: &str) -> f64 {
    let source = std::env::var_os(format!(
        "PORATAKE_PARITY_{}_RECORDING",
        target.to_uppercase()
    ));
    let duration = source.as_ref().map_or(2.0, |source| {
        let path = Path::new(source);
        let info = crate::video::decoder::VideoDecoder::open(path)
            .expect("open supplied recording")
            .info();
        assert!(info.is_valid() && info.duration > 1.5);
        info.duration
    });
    let prefix = match target {
        "area" => "recordingArea",
        "window" => "recordingWindow",
        "screen" => "recordingScreen",
        _ => panic!("invalid recording fixture target"),
    };
    fixture[format!("{prefix}FixtureVideo")] = true.into();
    fixture[format!("{prefix}Duration")] = duration.into();
    if let Some(source) = source {
        fixture[format!("{prefix}Source")] = source.to_str().expect("UTF-8 fixture path").into();
    }
    duration
}

#[cfg(target_os = "macos")]
fn set_recording_fixture_scale(cx: &mut HeadlessAppContext, window: gpui::AnyWindowHandle) {
    let Some(scale) = std::env::var("PORATAKE_PARITY_VIDEO_DPI")
        .ok()
        .and_then(|value| value.parse::<f32>().ok())
    else {
        return;
    };
    assert!(scale.is_finite() && scale > 0.);
    cx.update_window(window, |_, window, _| window.set_scale_factor(scale))
        .unwrap();
}

#[cfg(target_os = "macos")]
fn recorded_editor_and_export(
    cx: &mut HeadlessAppContext,
    project: &Path,
    output: &Path,
    target: &str,
) {
    use crate::windows::registry::{self, WindowKind};
    use crate::windows::video_editor::{model, preview, sidebar::SidebarTab, VideoEditorWindow};

    if let Some(source) = std::env::var_os(format!(
        "PORATAKE_PARITY_{}_RECORDING",
        target.to_uppercase()
    )) {
        let expected = crate::video::decoder::VideoDecoder::open(Path::new(&source))
            .unwrap()
            .frame_at(1.)
            .unwrap();
        let actual = crate::video::decoder::VideoDecoder::open(
            &project.join(crate::video::project::RECORDING),
        )
        .unwrap()
        .frame_at(1.)
        .unwrap();
        assert!(
            actual.bgra == expected.bgra,
            "{target} project did not retain its supplied source frame"
        );
    }

    let video = cx.update(|cx| {
        registry::handle(WindowKind::VideoEditor, cx)
            .unwrap()
            .downcast::<VideoEditorWindow>()
            .unwrap()
    });
    set_recording_fixture_scale(cx, video.into());
    let started = std::time::Instant::now();
    loop {
        cx.run_until_parked();
        if cx.update(|cx| video.read(cx).unwrap().preview_image().is_some()) {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{target} recording preview did not load"
        );
        std::thread::yield_now();
    }
    cx.update(|cx| {
        video
            .update(cx, |editor, _, cx| editor.set_timeline_zoom(100.0, cx))
            .unwrap()
    });
    let window = video.into();
    settle(cx, window);
    let lane = super::super::measured("video-timeline-lanes", 1);
    let lane_y = f32::from(lane.size.height) / 2.0;
    drag_rectangle(cx, window, lane.origin, (25.0, lane_y), (150.0, lane_y));
    settle(cx, window);
    cx.update(|cx| {
        video
            .update(cx, |editor, _, cx| {
                editor.set_zoom_target_mode("manual".into(), cx);
                editor.set_zoom_focus_point(0.7, 0.4, cx);
                editor.update_zoom_settings(cx, |settings| {
                    settings.transition_in_duration = 0.0;
                    settings.transition_out_duration = 0.0;
                });
                editor.update_export(cx, |settings| settings.resolution = "original".into());
                editor.set_playhead(1.0, cx);
            })
            .unwrap()
    });
    cx.advance_clock(std::time::Duration::from_secs(1));
    settle(cx, window);
    cx.update(|cx| {
        video
            .update(cx, |editor, _, cx| {
                editor.activate_tab(SidebarTab::Drawing, cx);
                editor.update_drawing_tools(cx, |tools| {
                    tools.active_tool = "rectangle".into();
                    tools.selected_color = "#ff0000".into();
                    tools.shape_fill_mode = "filled".into();
                });
            })
            .unwrap();
    });
    settle(cx, window);
    let content = cx.update(|cx| {
        video
            .read(cx)
            .unwrap()
            .preview_content_rect()
            .expect("recording preview bounds")
    });
    drag_rectangle(
        cx,
        window,
        point(px(content.x), px(content.y)),
        (content.width * 0.2, content.height * 0.2),
        (content.width * 0.4, content.height * 0.4),
    );
    settle(cx, window);
    let redaction = std::env::var_os("PORATAKE_PARITY_VIDEO_REDACTION").is_some();
    if redaction {
        cx.update(|cx| {
            video
                .update(cx, |editor, _, cx| {
                    editor.update_drawing_tools(cx, |tools| {
                        tools.active_tool = "redact".into();
                        tools.redact_style = "pixelate".into();
                        tools.redact_intensity = 8.0;
                    });
                })
                .unwrap();
        });
        settle(cx, window);
        drag_rectangle(
            cx,
            window,
            point(px(content.x), px(content.y)),
            (content.width * 0.35, content.height * 0.35),
            (content.width * 0.50, content.height * 0.50),
        );
        settle(cx, window);
    }
    cx.advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    if std::env::var_os("PORATAKE_PARITY_DISTINCT_RECORDINGS").is_some() {
        use crate::windows::video_editor::timeline::tracks::TrackKind;

        cx.update(|cx| {
            video
                .update(cx, |editor, _, cx| {
                    editor.cut_at(0.75, Some(TrackKind::Video), cx);
                    editor.cut_at(1.0, Some(TrackKind::Video), cx);
                })
                .unwrap();
        });
        cx.advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        let cut = model::load_state(project);
        assert_eq!(cut.segments.len(), 3);
        let removed = cut.segments[1].id.clone();
        cx.update(|cx| {
            video
                .update(cx, |editor, _, cx| {
                    editor.delete_clip(TrackKind::Video, removed.into(), cx);
                    editor.set_playhead(1.0, cx);
                })
                .unwrap();
        });
        cx.advance_clock(std::time::Duration::from_secs(1));
        settle(cx, window);
    }
    let state = model::load_state(project);
    assert_eq!(state.zoom_segments.len(), 1);
    if redaction {
        assert!(matches!(
            state.drawing_segments.as_slice(),
            [model::DrawingSegment { annotations: first, .. }, model::DrawingSegment { annotations: second, .. }]
                if matches!(first.as_slice(), [crate::editor::annotations::Annotation::Rectangle { .. }])
                && matches!(second.as_slice(), [crate::editor::annotations::Annotation::Redact { style, .. }] if style == "pixelate")
        ));
    } else {
        assert!(matches!(
            state.drawing_segments.as_slice(),
            [model::DrawingSegment { annotations, .. }]
                if matches!(annotations.as_slice(), [crate::editor::annotations::Annotation::Rectangle { .. }])
        ));
    }
    assert!((state.zoom_segments[0].start_time - 0.25).abs() < 0.02);
    assert!((state.zoom_segments[0].end_time - 1.5).abs() < 0.02);
    if std::env::var_os("PORATAKE_PARITY_DISTINCT_RECORDINGS").is_some() {
        assert_eq!(state.segments.len(), 2);
        assert!((state.segments[0].original_end - 0.75).abs() < 0.001);
        assert!((state.segments[1].original_start - 1.0).abs() < 0.001);
    }
    let mut preview = preview::Source::open(project, state.clone()).unwrap();
    let expected = preview::to_render_image_opaque(&preview.compose(1.0, None).unwrap()).unwrap();
    cx.update(|cx| {
        registry::close(WindowKind::VideoEditor, cx);
        VideoEditorWindow::open(cx, Some(project.to_string_lossy().into_owned()));
    });
    let video = cx.update(|cx| {
        registry::handle(WindowKind::VideoEditor, cx)
            .unwrap_or_else(|| {
                panic!(
                    "reopen of {target} recording failed: {:?}",
                    take_notifications()
                )
            })
            .downcast::<VideoEditorWindow>()
            .unwrap()
    });
    set_recording_fixture_scale(cx, video.into());
    let started = std::time::Instant::now();
    loop {
        cx.run_until_parked();
        if cx.update(|cx| video.read(cx).unwrap().preview_image().is_some()) {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "reopened {target} recording preview did not load"
        );
        std::thread::yield_now();
    }
    cx.update(|cx| {
        video
            .update(cx, |editor, _, cx| editor.set_playhead(1.0, cx))
            .unwrap()
    });
    cx.advance_clock(std::time::Duration::from_secs(1));
    let started = std::time::Instant::now();
    loop {
        cx.run_until_parked();
        let matches = cx.update(|cx| {
            video
                .read(cx)
                .unwrap()
                .preview_image()
                .is_some_and(|actual| actual.as_bytes(0) == expected.as_bytes(0))
        });
        if matches {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "edited {target} preview did not converge"
        );
        std::thread::yield_now();
    }
    let mut without_zoom = state.clone();
    without_zoom.zoom_segments.clear();
    let mut baseline = preview::Source::open(project, without_zoom).unwrap();
    let baseline = preview::to_render_image_opaque(&baseline.compose(1.0, None).unwrap()).unwrap();
    let mut without_drawing = state.clone();
    without_drawing.drawing_segments.clear();
    let mut undrawn = preview::Source::open(project, without_drawing).unwrap();
    let undrawn = preview::to_render_image_opaque(&undrawn.compose(1.0, None).unwrap()).unwrap();
    let drawing_changes = expected
        .as_bytes(0)
        .unwrap()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(undrawn.as_bytes(0).unwrap().as_chunks::<4>().0.iter())
        .filter(|(edited, original)| {
            edited[..3]
                .iter()
                .zip(&original[..3])
                .any(|(edited, original)| edited.abs_diff(*original) >= 16)
        })
        .count();
    assert!(
        drawing_changes > 20,
        "{target} drawing did not change the preview"
    );
    assert_ne!(
        expected.as_bytes(0),
        baseline.as_bytes(0),
        "zoom must affect the preview"
    );
    let changed = expected
        .as_bytes(0)
        .unwrap()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(baseline.as_bytes(0).unwrap().as_chunks::<4>().0.iter())
        .filter(|(edited, original)| {
            edited[..3]
                .iter()
                .zip(&original[..3])
                .any(|(edited, original)| edited.abs_diff(*original) >= 16)
        })
        .count();
    eprintln!("fixture {target} zoom changes {changed} preview pixels by at least 16 levels");
    let window = video.into();
    settle(cx, window);
    capture(
        cx,
        window,
        output,
        &format!("recording-{target}-edited-preview"),
    );
    let screenshot = cx.capture_screenshot(window).unwrap();
    let content = cx.update(|cx| video.read(cx).unwrap().preview_content_rect().unwrap());
    let display_scale = cx
        .update_window(window, |_, window, _| window.scale_factor())
        .unwrap();
    let scaled_preview = redaction.then(|| {
        super::super::recording_redaction::capture_scaled(
            cx, video, project, &state, output, target,
        )
    });
    let exported = output.join(format!("recording-{target}-edited.mp4"));
    crate::video::export::run(
        crate::video::export::Request {
            project: project.to_path_buf(),
            output: exported.clone(),
            state,
        },
        &mut |_| {},
        &|| false,
    )
    .unwrap();
    let decoder = crate::video::decoder::VideoDecoder::open(&exported).unwrap();
    for time in [0.5, 1.0, 1.5] {
        let expected =
            preview::to_render_image_opaque(&preview.compose(time, None).unwrap()).unwrap();
        let expected = expected.as_bytes(0).unwrap();
        let decoded = decoder.frame_at(time).unwrap();
        assert_eq!(decoded.bgra.len(), expected.len());
        let error: u64 = decoded
            .bgra
            .iter()
            .zip(expected)
            .map(|(actual, expected)| u64::from(actual.abs_diff(*expected)))
            .sum();
        let mean = error as f64 / expected.len() as f64;
        assert!(
            mean < 3.0,
            "{target} preview and decoded export differ at {time}s: {mean}"
        );
        if time == 1.0 {
            if let Some(scaled) = &scaled_preview {
                scaled.compare_export(&decoded, target);
                if target == "area" {
                    let unencoded = crate::video::decoder::DecodedFrame {
                        width: decoded.width,
                        height: decoded.height,
                        bgra: expected.to_vec().into(),
                    };
                    super::super::recording_preview_comparison::save_frame(
                        &unencoded,
                        &output.join("recording-area-redaction-composed.png"),
                    );
                    super::super::recording_preview_comparison::save_frame(
                        &decoded,
                        &output.join("recording-area-redaction-decoded.png"),
                    );
                    std::fs::write(
                        output.join("recording-area-redaction-region.json"),
                        serde_json::to_vec(&scaled.region()).unwrap(),
                    )
                    .unwrap();
                }
            }
            let rendered = super::super::recording_preview_comparison::compare(
                &screenshot,
                content,
                display_scale,
                &decoded,
            );
            assert!(
                rendered.mean < 5.,
                "{target} rendered preview differs from decoded export: {}",
                rendered.mean
            );
            let unencoded = crate::video::decoder::DecodedFrame {
                width: decoded.width,
                height: decoded.height,
                bgra: expected.to_vec().into(),
            };
            let displayed = super::super::recording_preview_comparison::compare(
                &screenshot,
                content,
                display_scale,
                &unencoded,
            );
            let at_display_size =
                super::super::recording_preview_comparison::compare_at_display_size(
                    &screenshot,
                    content,
                    display_scale,
                    &unencoded,
                );
            if (content.width * display_scale - decoded.width as f32).abs() < 0.01
                && (content.height * display_scale - decoded.height as f32).abs() < 0.01
            {
                assert!(
                    at_display_size.maximum <= 2,
                    "{target} one-to-one preview differs from its composition by {} levels",
                    at_display_size.maximum
                );
            }
            eprintln!(
                "fixture {target} rendered preview/export mean RGB error: {:.3}, channels above 12: {}, above 32: {}, maximum: {}",
                rendered.mean, rendered.above_twelve, rendered.above_thirty_two, rendered.maximum
            );
            eprintln!(
                "fixture {target} rendered preview/composition mean RGB error: {:.3}, channels above 12: {}, above 32: {}, maximum: {}",
                displayed.mean, displayed.above_twelve, displayed.above_thirty_two, displayed.maximum
            );
            eprintln!(
                "fixture {target} display-size preview/composition mean RGB error: {:.3}, channels above 12: {}, above 32: {}, maximum: {}",
                at_display_size.mean, at_display_size.above_twelve, at_display_size.above_thirty_two, at_display_size.maximum
            );
            let undrawn = undrawn.as_bytes(0).unwrap();
            let mut drawing_pixels = 0_u64;
            let mut drawing_error = 0_u64;
            let mut undrawn_error = 0_u64;
            for ((edited, original), actual) in expected
                .as_chunks::<4>()
                .0
                .iter()
                .zip(undrawn.as_chunks::<4>().0.iter())
                .zip(decoded.bgra.as_chunks::<4>().0.iter())
            {
                if !(0..3).any(|channel| edited[channel].abs_diff(original[channel]) >= 16) {
                    continue;
                }
                drawing_pixels += 1;
                for channel in 0..3 {
                    drawing_error += u64::from(edited[channel].abs_diff(actual[channel]));
                    undrawn_error += u64::from(original[channel].abs_diff(actual[channel]));
                }
            }
            assert!(drawing_pixels > 20);
            assert!(
                drawing_error < undrawn_error,
                "{target} export does not contain the drawing: {drawing_error} vs {undrawn_error}"
            );
            eprintln!(
                "fixture {target} drawing export error: edited {drawing_error}, undrawn {undrawn_error} across {drawing_pixels} pixels"
            );
            let original = baseline.as_bytes(0).unwrap();
            let mut changed_pixels = 0;
            let mut edited_error = 0_u64;
            let mut original_error = 0_u64;
            for ((edited, original), actual) in expected
                .as_chunks::<4>()
                .0
                .iter()
                .zip(original.as_chunks::<4>().0.iter())
                .zip(decoded.bgra.as_chunks::<4>().0.iter())
            {
                if !(0..3).any(|channel| edited[channel].abs_diff(original[channel]) >= 16) {
                    continue;
                }
                changed_pixels += 1;
                for channel in 0..3 {
                    edited_error += u64::from(edited[channel].abs_diff(actual[channel]));
                    original_error += u64::from(original[channel].abs_diff(actual[channel]));
                }
            }
            assert!(
                changed_pixels > 0,
                "{target} zoom has no clear visual effect"
            );
            assert!(
                edited_error < original_error,
                "{target} export does not favor the edited preview: {edited_error} vs {original_error}"
            );
            eprintln!(
                "fixture {target} changed-pixel export error: edited {edited_error}, unzoomed {original_error} across {changed_pixels} pixels"
            );
        }
        eprintln!(
            "fixture {target} recording preview/export mean channel error at {time}s: {mean:.3}"
        );
    }
    cx.update(|cx| registry::close(WindowKind::VideoEditor, cx));
}

pub(in crate::ui::parity) fn wait_for_recording_start(cx: &mut HeadlessAppContext) {
    let started = std::time::Instant::now();
    while crate::video::recorder::state() == crate::video::recorder::RecorderState::Starting
        || recording_preparation_pending(cx)
    {
        cx.run_until_parked();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        std::thread::yield_now();
    }
}

#[cfg(target_os = "macos")]
fn recording_preparation_pending(cx: &mut HeadlessAppContext) -> bool {
    use crate::windows::recording_control::RecordingControl;
    use crate::windows::registry::{self, WindowKind};

    cx.update(|cx| {
        crate::capture::overlay::pending_recording_preparation(cx).is_some()
            || registry::handle(WindowKind::RecordingControl, cx)
                .and_then(|handle| handle.downcast::<RecordingControl>())
                .and_then(|handle| handle.read(cx).ok())
                .is_some_and(RecordingControl::parity_protection_pending)
    })
}

#[cfg(not(target_os = "macos"))]
fn recording_preparation_pending(_cx: &mut HeadlessAppContext) -> bool {
    false
}

#[cfg(target_os = "macos")]
fn wait_for_recording_stop(cx: &mut HeadlessAppContext) {
    let started = std::time::Instant::now();
    while crate::video::recorder::state() == crate::video::recorder::RecorderState::Stopping {
        cx.run_until_parked();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        std::thread::yield_now();
    }
}

#[cfg(target_os = "macos")]
pub(in crate::ui::parity) fn accept_fixture_barrier(
    listener: &std::net::TcpListener,
) -> std::sync::mpsc::Receiver<std::net::TcpStream> {
    use std::io::Read;

    let listener = listener.try_clone().unwrap();
    let (ready, stream) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        stream.read_exact(&mut [1]).unwrap();
        ready.send(stream).unwrap();
    });
    stream
}

#[cfg(target_os = "macos")]
fn recorded_screen_handoff(
    cx: &mut HeadlessAppContext,
    control: gpui::AnyWindowHandle,
    output: &Path,
) {
    use crate::windows::registry::{self, WindowKind};
    use std::io::Write;

    let recordings = output.join("recording-screen-handoff");
    std::fs::create_dir_all(&recordings).unwrap();
    let previous = cx.update(|cx| {
        let config = crate::state::state(cx).config.get();
        (
            config.storage.recordings_path,
            config.recording.start_delay,
            config.recording.show_preview,
            config.history.enabled,
            config.recording.mode,
        )
    });
    let mut fixture = serde_json::json!({"freeze": "live"});
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let protection = accept_fixture_barrier(&listener);
    fixture["recordingProtectionStartBarrier"] = true.into();
    fixture["recordingProtectionBarrier"] = true.into();
    fixture["barrier"] = listener.local_addr().unwrap().to_string().into();
    let duration = configure_recording_fixture(&mut fixture, "screen");
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&fixture).unwrap(),
    )
    .unwrap();
    cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.storage.recordings_path = recordings.to_string_lossy().into_owned();
            config.recording.start_delay = 0.0;
            config.recording.show_preview = false;
            config.recording.mode = "studio".into();
            config.history.enabled = true;
        })
    });
    let before = super::super::daemon_fixture::calls(output).len();
    click_measured(cx, control, "recording-controls", 0);
    settle(cx, control);
    let mut enabling = protection
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    assert_eq!(
        crate::video::recorder::state(),
        crate::video::recorder::RecorderState::Idle
    );
    assert!(super::super::daemon_fixture::calls(output)[before..]
        .iter()
        .all(|call| { call["module"] != "screen-recorder" || call["method"] != "start" }));
    enabling.write_all(&[1]).unwrap();
    let protection = accept_fixture_barrier(&listener);
    wait_for_recording_start(cx);
    assert_eq!(
        crate::video::recorder::state(),
        crate::video::recorder::RecorderState::Recording
    );
    cx.advance_clock(std::time::Duration::from_secs(2));
    settle(cx, control);
    click_measured(cx, control, "recording-controls", 1);
    cx.run_until_parked();
    wait_for_recording_stop(cx);
    let mut protection = protection
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    cx.run_until_parked();
    assert!(
        cx.update(|cx| registry::is_open(WindowKind::VideoEditor, cx)),
        "The recording editor must open while the camera protection reply is held"
    );
    protection.write_all(&[1]).unwrap();
    assert!(!cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)));
    let calls = super::super::daemon_fixture::calls(output);
    let recording = Path::new(
        calls[before..]
            .iter()
            .find(|call| call["module"] == "screen-recorder" && call["method"] == "start")
            .unwrap()["params"]["outputPath"]
            .as_str()
            .unwrap(),
    );
    let project = recording.parent().unwrap();
    assert!(recording.is_file());
    assert_eq!(
        crate::windows::video_editor::model::load_state(project).source_duration,
        Some(duration)
    );
    assert_eq!(
        crate::history_store::load_history()
            .iter()
            .find(|item| Path::new(&item.original_path) == project)
            .unwrap()
            .duration,
        Some(duration)
    );
    recorded_editor_and_export(cx, project, output, "screen");
    cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.storage.recordings_path = previous.0;
            config.recording.start_delay = previous.1;
            config.recording.show_preview = previous.2;
            config.history.enabled = previous.3;
            config.recording.mode = previous.4;
        })
    });
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&serde_json::json!({"freeze": "frozen"})).unwrap(),
    )
    .unwrap();
}

#[cfg(target_os = "macos")]
fn recording_failure_preserves_project(
    cx: &mut HeadlessAppContext,
    output: &Path,
    on_stop: bool,
    queued: bool,
    during_stop: bool,
) {
    use crate::video::recorder::RecordingTarget;
    use crate::windows::recording_control::{PreferenceScope, RecordingControl};
    use crate::windows::registry::{self, WindowKind};

    let recordings = output.join(if during_stop {
        "recording-terminal-error-during-stop"
    } else if queued {
        "recording-queued-terminal-failure"
    } else if on_stop {
        "recording-stop-audio-failure"
    } else {
        "recording-audio-failure"
    });
    std::fs::create_dir_all(&recordings).unwrap();
    let mut fixture = serde_json::json!({
        "freeze": "live",
        "recordingAudioFailure": !on_stop && !queued && !during_stop,
        "recordingStopAudioFailure": on_stop,
        "recordingErrorBeforeStopSuccess": during_stop,
    });
    configure_recording_fixture(&mut fixture, if queued { "window" } else { "area" });
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&fixture).unwrap(),
    )
    .unwrap();
    let previous = cx.update(|cx| crate::state::state(cx).config.get());
    let control = cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.storage.recordings_path = recordings.to_string_lossy().into_owned();
            config.recording.mode = "studio".into();
            config.recording.start_delay = 0.0;
            config.recording.camera.enabled = false;
            config.recording.mic_enabled = false;
            config.recording.system_audio = false;
        });
        RecordingControl::open(
            cx,
            if queued {
                RecordingTarget::Window
            } else {
                RecordingTarget::Area
            },
            crate::capture::overlay::ScreenRect {
                x: 40,
                y: 80,
                width: 640,
                height: 360,
            },
            None,
            if queued { Some(43) } else { None },
            None,
            PreferenceScope::Global,
        );
        registry::handle(WindowKind::RecordingControl, cx).unwrap()
    });
    settle(cx, control);
    let before = super::super::daemon_fixture::calls(output).len();
    click_measured(cx, control, "recording-controls", 0);
    settle(cx, control);
    wait_for_recording_start(cx);
    let calls = super::super::daemon_fixture::calls(output);
    let start = calls[before..]
        .iter()
        .find(|call| call["module"] == "screen-recorder" && call["method"] == "start")
        .unwrap();
    let recording = Path::new(start["params"]["outputPath"].as_str().unwrap()).to_owned();
    let contents = std::fs::read(&recording).unwrap();
    if queued || during_stop {
        take_notifications();
    }
    if queued {
        cx.update(|cx| {
            let daemon = &crate::state::state(cx).daemon;
            for code in ["TARGET_CLOSED", "TARGET_CLOSED", "CAPTURE_ERROR"] {
                daemon.emit_parity_event(
                    poratake_daemon_common::contract::SCREEN_RECORDER_ERROR_EVENT,
                    &serde_json::json!({"code": code, "message": "Fixture terminal failure"}),
                );
            }
        });
    } else {
        click_measured(
            cx,
            control,
            "recording-controls",
            if on_stop || during_stop { 1 } else { 5 },
        );
    }
    cx.run_until_parked();
    if !on_stop && !queued && !during_stop {
        let started = std::time::Instant::now();
        while cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)) {
            cx.run_until_parked();
            assert!(started.elapsed() < std::time::Duration::from_secs(10));
            std::thread::yield_now();
        }
    }
    wait_for_recording_stop(cx);
    assert!(!cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)));
    assert_eq!(std::fs::read(&recording).unwrap(), contents);
    assert_eq!(
        crate::video::recorder::state(),
        crate::video::recorder::RecorderState::Idle
    );
    if queued || during_stop {
        let notifications = take_notifications();
        assert!(notifications.iter().any(|(title, body, _)| {
            title == "Recording failed"
                && body.contains("Fixture terminal failure")
                && body.contains(recording.parent().unwrap().to_str().unwrap())
        }));
        assert_eq!(
            super::super::daemon_fixture::calls(output)[before..]
                .iter()
                .filter(|call| call["module"] == "screen-recorder" && call["method"] == "stop")
                .count(),
            usize::from(during_stop)
        );
    }
    cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.storage.recordings_path = previous.storage.recordings_path;
            config.recording = previous.recording;
        })
    });
    std::fs::write(
        output.join("capture-fixture.json"),
        b"{\"freeze\":\"frozen\"}",
    )
    .unwrap();
}

#[cfg(target_os = "macos")]
fn recording_start_timeout_handoff(
    cx: &mut HeadlessAppContext,
    output: &Path,
    succeeds: bool,
    release_before_stop: bool,
    target_closed: bool,
    stop_first: bool,
) {
    use crate::video::recorder::{RecorderState, RecordingTarget};
    use crate::windows::recording_control::{PreferenceScope, RecordingControl};
    use crate::windows::registry::{self, WindowKind};
    use std::io::Write;

    let recordings = output.join(format!(
        "recording-held-start-{succeeds}-{release_before_stop}-{target_closed}-{stop_first}"
    ));
    std::fs::create_dir_all(&recordings).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let protection = accept_fixture_barrier(&listener);
    let start_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut fixture = serde_json::json!({
        "freeze": "live",
        "barrier": listener.local_addr().unwrap().to_string(),
        "recordingProtectionStartBarrier": true,
        "recordingHoldStartUntilStop": true,
        "recordingHeldStartBarrier": start_listener.local_addr().unwrap().to_string(),
        "recordingHeldStartFails": !succeeds,
        "recordingReleaseHeldStartOnProtection": release_before_stop || stop_first,
        "recordingHeldStartStopFirst": stop_first,
    });
    configure_recording_fixture(&mut fixture, "area");
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&fixture).unwrap(),
    )
    .unwrap();
    let previous = cx.update(|cx| crate::state::state(cx).config.get());
    let control = cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.storage.recordings_path = recordings.to_string_lossy().into_owned();
            config.recording.mode = "studio".into();
            config.recording.start_delay = 0.;
            config.recording.camera.enabled = false;
            config.recording.mic_enabled = false;
            config.recording.system_audio = false;
            config.recording.show_preview = false;
            config.history.enabled = false;
        });
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            crate::capture::overlay::ScreenRect {
                x: 40,
                y: 80,
                width: 640,
                height: 360,
            },
            None,
            None,
            None,
            PreferenceScope::Global,
        );
        registry::handle(WindowKind::RecordingControl, cx).unwrap()
    });
    settle(cx, control);
    let before = super::super::daemon_fixture::calls(output).len();
    take_notifications();
    let start_requested_at = std::time::Instant::now();
    click_measured(cx, control, "recording-controls", 0);
    assert!(start_requested_at.elapsed() < std::time::Duration::from_secs(5));
    settle(cx, control);
    let mut protection = protection
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    assert_eq!(crate::video::recorder::state(), RecorderState::Idle);
    let await_barrier = |cx: &mut HeadlessAppContext,
                         ready: std::sync::mpsc::Receiver<std::net::TcpStream>,
                         phase: &str| {
        let waiting = std::time::Instant::now();
        loop {
            cx.run_until_parked();
            match ready.try_recv() {
                Ok(stream) => break stream,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    panic!("{phase} barrier closed")
                }
            }
            assert!(
                waiting.elapsed() < std::time::Duration::from_secs(5),
                "{phase} barrier timed out"
            );
            std::thread::yield_now();
        }
    };
    let start_barrier = accept_fixture_barrier(&start_listener);
    protection.write_all(&[1]).unwrap();
    let mut held_start = await_barrier(cx, start_barrier, "held start");
    settle(cx, control);
    assert_eq!(crate::video::recorder::state(), RecorderState::Starting);
    assert!(cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)));
    let cleanup_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let cleanup_barrier = accept_fixture_barrier(&cleanup_listener);
    fixture["recordingProtectionBarrier"] =
        cleanup_listener.local_addr().unwrap().to_string().into();
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&fixture).unwrap(),
    )
    .unwrap();
    held_start.write_all(&[1]).unwrap();
    capture(
        cx,
        control,
        output,
        &format!("recording-held-start-{succeeds}"),
    );
    let starting_timer = super::super::measured("recording-controls", 2);
    let calls = super::super::daemon_fixture::calls(output);
    let start = calls[before..]
        .iter()
        .find(|call| call["module"] == "screen-recorder" && call["method"] == "start")
        .unwrap();
    let recording = Path::new(start["params"]["outputPath"].as_str().unwrap()).to_owned();
    let bytes = std::fs::read(&recording).unwrap();
    assert!(!calls[before..].iter().any(|call| {
        call["module"] == "camera-preview"
            && call["method"] == "setContentProtection"
            && call["params"]["enabled"] == false
    }));
    if target_closed {
        cx.update(|cx| {
            crate::state::state(cx).daemon.emit_parity_event(
                poratake_daemon_common::contract::SCREEN_RECORDER_ERROR_EVENT,
                &serde_json::json!({"code": "TARGET_CLOSED"}),
            );
        });
        cx.run_until_parked();
        assert!(!super::super::daemon_fixture::calls(output)[before..]
            .iter()
            .any(|call| call["module"] == "screen-recorder" && call["method"] == "stop"));
    }
    if release_before_stop {
        cx.update(|cx| {
            crate::state::state(cx)
                .daemon
                .camera_preview()
                .set_content_protection(true)
                .unwrap();
        });
        let started = std::time::Instant::now();
        while crate::video::recorder::state() == RecorderState::Starting {
            cx.run_until_parked();
            assert!(started.elapsed() < std::time::Duration::from_secs(10));
            std::thread::yield_now();
        }
        if !target_closed {
            assert_eq!(
                crate::video::recorder::state(),
                if succeeds {
                    RecorderState::Recording
                } else {
                    RecorderState::Idle
                }
            );
        }
        if succeeds && !target_closed {
            super::super::frame(cx, control);
            assert_eq!(
                super::super::measured("recording-controls", 2),
                starting_timer,
                "Starting and the running timer must occupy the same space"
            );
        }
    }
    if (!target_closed || stop_first) && (succeeds || !release_before_stop) {
        click_measured(
            cx,
            control,
            "recording-controls",
            if target_closed { 7 } else { 1 },
        );
        if stop_first {
            wait_for_recording_stop(cx);
            assert_eq!(crate::video::recorder::state(), RecorderState::Starting);
            cx.update(|cx| {
                crate::state::state(cx)
                    .daemon
                    .camera_preview()
                    .set_content_protection(true)
                    .unwrap();
            });
        }
    } else if !target_closed {
        assert!(cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)));
        settle(cx, control);
        capture(cx, control, output, "recording-start-rejected-controls");
        assert!(cx.update(RecordingControl::cancel_pre_recording));
    }
    let mut cleanup = await_barrier(cx, cleanup_barrier, "protection cleanup");
    cleanup.write_all(&[1]).unwrap();
    let started = std::time::Instant::now();
    loop {
        cx.run_until_parked();
        if !cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx))
            && !cx.update(|cx| crate::intents::recording_cleanup_is_pending(cx))
        {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "start case: {succeeds} {release_before_stop} {target_closed} {stop_first}"
        );
        std::thread::yield_now();
    }
    assert_eq!(crate::video::recorder::state(), RecorderState::Idle);
    if target_closed && stop_first {
        assert!(!recording.parent().unwrap().exists());
    } else {
        assert_eq!(std::fs::read(&recording).unwrap(), bytes);
    }
    let notifications = take_notifications();
    if !succeeds {
        assert!(notifications.iter().any(|(title, body, _)| {
            title == "Recording failed"
                && body.contains("Fixture late start failure")
                && body.contains(recording.parent().unwrap().to_str().unwrap())
        }));
    }
    assert!(super::super::daemon_fixture::calls(output)[before..]
        .iter()
        .any(|call| call["module"] == "camera-preview"
            && call["method"] == "setContentProtection"
            && call["params"]["enabled"] == false));
    assert_eq!(
        super::super::daemon_fixture::calls(output)[before..]
            .iter()
            .filter(|call| call["module"] == "screen-recorder" && call["method"] == "stop")
            .count(),
        if target_closed && stop_first {
            2
        } else {
            usize::from(succeeds || !release_before_stop || target_closed)
        }
    );
    cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.storage.recordings_path = previous.storage.recordings_path;
            config.recording = previous.recording;
            config.history = previous.history;
        })
    });
    std::fs::write(
        output.join("capture-fixture.json"),
        b"{\"freeze\":\"frozen\"}",
    )
    .unwrap();
}

#[cfg(target_os = "macos")]
fn recording_stop_timeout_handoff(
    cx: &mut HeadlessAppContext,
    output: &Path,
    case: (bool, bool, bool, bool, bool, bool),
    deny_discard: bool,
) {
    use std::os::unix::fs::PermissionsExt;

    use crate::video::recorder::{RecorderState, RecordingTarget};
    use crate::windows::recording_control::{PreferenceScope, RecordingControl};
    use crate::windows::registry::{self, WindowKind};

    let (fails, discard, terminal, start_pending, paused, target_closed) = case;
    let suffix = if deny_discard { "-read-only" } else { "" };
    let recordings = output.join(format!(
        "held-stop-{fails}-{discard}-{terminal}-{start_pending}-{paused}-{target_closed}{suffix}"
    ));
    std::fs::create_dir_all(&recordings).unwrap();
    let mut fixture = serde_json::json!({
        "freeze": "live",
        "recordingHoldStop": true,
        "recordingHeldStopFails": fails,
        "recordingHeldStopTerminalError": terminal,
        "recordingReleaseHeldStopOnProtection": true,
        "recordingHoldStartUntilStop": start_pending,
    });
    configure_recording_fixture(&mut fixture, "area");
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&fixture).unwrap(),
    )
    .unwrap();
    let previous = cx.update(|cx| crate::state::state(cx).config.get());
    let control = cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.storage.recordings_path = recordings.to_string_lossy().into_owned();
            config.recording.mode = "studio".into();
            config.recording.start_delay = 0.;
            config.recording.camera.enabled = false;
            config.recording.mic_enabled = false;
            config.recording.system_audio = false;
            config.recording.show_preview = false;
            config.history.enabled = false;
        });
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            crate::capture::overlay::ScreenRect {
                x: 40,
                y: 80,
                width: 640,
                height: 360,
            },
            None,
            None,
            None,
            PreferenceScope::Global,
        );
        registry::handle(WindowKind::RecordingControl, cx).unwrap()
    });
    settle(cx, control);
    let before = super::super::daemon_fixture::calls(output).len();
    click_measured(cx, control, "recording-controls", 0);
    settle(cx, control);
    if !start_pending {
        wait_for_recording_start(cx);
    }
    assert_eq!(
        crate::video::recorder::state(),
        if start_pending {
            RecorderState::Starting
        } else {
            RecorderState::Recording
        }
    );
    if paused {
        click_measured(cx, control, "recording-controls", 0);
        assert_eq!(crate::video::recorder::state(), RecorderState::Paused);
    }
    super::super::frame(cx, control);
    let active_timer = super::super::measured("recording-controls", 2);
    let calls = super::super::daemon_fixture::calls(output);
    let start = calls[before..]
        .iter()
        .find(|call| call["module"] == "screen-recorder" && call["method"] == "start")
        .unwrap();
    let recording = Path::new(start["params"]["outputPath"].as_str().unwrap()).to_owned();
    let bytes = std::fs::read(&recording).unwrap();
    let project = recording.parent().unwrap();
    let original_permissions = deny_discard.then(|| {
        let permissions = std::fs::metadata(project).unwrap().permissions();
        std::fs::set_permissions(project, std::fs::Permissions::from_mode(0o555)).unwrap();
        permissions
    });
    take_notifications();
    let stop_requested_at = std::time::Instant::now();
    click_measured(
        cx,
        control,
        "recording-controls",
        if discard { 7 } else { 1 },
    );
    assert!(stop_requested_at.elapsed() < std::time::Duration::from_secs(5));
    settle(cx, control);
    assert_eq!(crate::video::recorder::state(), RecorderState::Stopping);
    assert_eq!(
        super::super::measured("recording-controls", 2),
        active_timer,
        "Stopping must keep the timer space reserved during recording"
    );
    assert!(cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)));
    assert_eq!(std::fs::read(&recording).unwrap(), bytes);
    if !deny_discard {
        capture(
            cx,
            control,
            output,
            &format!("recording-held-stop-{fails}-{discard}-{terminal}-{start_pending}"),
        );
    }
    click_measured(cx, control, "recording-controls", 1);
    assert_eq!(
        super::super::daemon_fixture::calls(output)[before..]
            .iter()
            .filter(|call| call["module"] == "screen-recorder" && call["method"] == "stop")
            .count(),
        1
    );
    if target_closed {
        cx.update(|cx| {
            crate::state::state(cx).daemon.emit_parity_event(
                poratake_daemon_common::contract::SCREEN_RECORDER_ERROR_EVENT,
                &serde_json::json!({"code": "TARGET_CLOSED"}),
            );
        });
        cx.run_until_parked();
    }
    cx.update(|cx| {
        crate::state::state(cx)
            .daemon
            .camera_preview()
            .set_content_protection(true)
            .unwrap()
    });
    let started = std::time::Instant::now();
    while crate::video::recorder::state() == RecorderState::Stopping {
        cx.run_until_parked();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        std::thread::yield_now();
    }
    if fails && !terminal && !target_closed {
        let started = std::time::Instant::now();
        while start_pending && crate::video::recorder::state() == RecorderState::Starting {
            cx.run_until_parked();
            assert!(started.elapsed() < std::time::Duration::from_secs(10));
            std::thread::yield_now();
        }
        assert_eq!(
            crate::video::recorder::state(),
            if paused {
                RecorderState::Paused
            } else {
                RecorderState::Recording
            }
        );
        assert_eq!(std::fs::read(&recording).unwrap(), bytes);
        settle(cx, control);
        click_measured(
            cx,
            control,
            "recording-controls",
            if discard { 7 } else { 1 },
        );
        cx.run_until_parked();
    }
    let started = std::time::Instant::now();
    while cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)) {
        cx.run_until_parked();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        std::thread::yield_now();
    }
    assert_eq!(crate::video::recorder::state(), RecorderState::Idle);
    assert!(!cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)));
    if let Some(original_permissions) = original_permissions {
        let started = std::time::Instant::now();
        let warning = loop {
            cx.run_until_parked();
            if let Some(warning) = take_notifications()
                .into_iter()
                .find(|(title, _, _)| title == "Recording could not be discarded")
            {
                break Some(warning);
            }
            if started.elapsed() >= std::time::Duration::from_secs(8) {
                break None;
            }
            std::thread::yield_now();
        };
        std::fs::set_permissions(project, original_permissions).unwrap();
        let (_, message, _) = warning.expect("a failed discard must report the recording path");
        assert!(message.contains(project.to_str().unwrap()));
        assert_eq!(std::fs::read(&recording).unwrap(), bytes);
    } else if discard && !terminal {
        let started = std::time::Instant::now();
        while project.exists() {
            cx.run_until_parked();
            assert!(started.elapsed() < std::time::Duration::from_secs(10));
            std::thread::yield_now();
        }
    } else {
        assert_eq!(std::fs::read(&recording).unwrap(), bytes);
    }
    if terminal {
        assert!(take_notifications()
            .iter()
            .any(|(title, body, _)| title == "Recording failed"
                && body.contains("Fixture held stop terminal failure")
                && body.contains(recording.parent().unwrap().to_str().unwrap())));
    }
    if target_closed {
        assert_eq!(
            super::super::daemon_fixture::calls(output)[before..]
                .iter()
                .filter(|call| call["module"] == "screen-recorder" && call["method"] == "stop")
                .count(),
            2
        );
    }
    cx.update(|cx| {
        registry::close(WindowKind::VideoEditor, cx);
        crate::state::state(cx).config.update(|config| {
            config.storage.recordings_path = previous.storage.recordings_path;
            config.recording = previous.recording;
            config.history = previous.history;
        });
    });
    std::fs::write(
        output.join("capture-fixture.json"),
        b"{\"freeze\":\"frozen\"}",
    )
    .unwrap();
}

#[cfg(target_os = "macos")]
fn recording_project_failure_and_retry(cx: &mut HeadlessAppContext, output: &Path) {
    use std::os::unix::fs::PermissionsExt;

    use crate::video::recorder::{self, RecorderState, RecordingTarget};
    use crate::windows::recording_control::{PreferenceScope, RecordingControl};
    use crate::windows::registry::{self, WindowKind};

    let recordings = output.join("recording-project-failure");
    std::fs::create_dir_all(&recordings).unwrap();
    let permissions = std::fs::metadata(&recordings).unwrap().permissions();
    std::fs::set_permissions(&recordings, std::fs::Permissions::from_mode(0o555)).unwrap();
    let mut fixture = serde_json::json!({"freeze": "live"});
    configure_recording_fixture(&mut fixture, "area");
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&fixture).unwrap(),
    )
    .unwrap();

    let previous = cx.update(|cx| crate::state::state(cx).config.get());
    let control = cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.storage.recordings_path = recordings.to_string_lossy().into_owned();
            config.recording.mode = "studio".into();
            config.recording.start_delay = 0.;
            config.recording.camera.enabled = false;
            config.recording.mic_enabled = false;
            config.recording.system_audio = false;
        });
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            crate::capture::overlay::ScreenRect {
                x: 40,
                y: 80,
                width: 640,
                height: 360,
            },
            None,
            None,
            None,
            PreferenceScope::Global,
        );
        registry::handle(WindowKind::RecordingControl, cx).unwrap()
    });
    settle(cx, control);
    let before = super::super::daemon_fixture::calls(output).len();
    take_notifications();
    click_measured(cx, control, "recording-controls", 0);
    wait_for_recording_start(cx);
    let notifications = take_notifications();
    std::fs::set_permissions(&recordings, permissions).unwrap();

    assert_eq!(recorder::state(), RecorderState::Idle);
    assert!(recordings.read_dir().unwrap().next().is_none());
    assert!(!super::super::daemon_fixture::calls(output)[before..]
        .iter()
        .any(|call| call["module"] == "screen-recorder" && call["method"] == "start"));
    assert!(
        notifications.iter().any(|(title, body, _)| {
            title == "Recording failed" && body.contains(recordings.to_str().unwrap())
        }),
        "project creation failure must name the recording folder"
    );

    let started = std::time::Instant::now();
    let control_handle = control.downcast::<RecordingControl>().unwrap();
    while !cx.update(|cx| control_handle.read(cx).unwrap().start_enabled(cx)) {
        cx.run_until_parked();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        std::thread::yield_now();
    }
    settle(cx, control);
    click_measured(cx, control, "recording-controls", 0);
    wait_for_recording_start(cx);
    assert_eq!(recorder::state(), RecorderState::Recording);
    click_measured(cx, control, "recording-controls", 7);
    wait_for_recording_stop(cx);
    let started = std::time::Instant::now();
    while recordings.read_dir().unwrap().next().is_some() {
        cx.run_until_parked();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        std::thread::yield_now();
    }
    cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.storage.recordings_path = previous.storage.recordings_path;
            config.recording = previous.recording;
        });
    });
}

pub(in crate::ui::parity) fn recording_preference_handoffs(
    cx: &mut HeadlessAppContext,
    output: &Path,
) {
    #[cfg(windows)]
    use std::io::Read;
    #[cfg(any(windows, target_os = "macos"))]
    use std::io::Write;

    use crate::windows::registry::{self, WindowKind};

    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&serde_json::json!({"freeze": "frozen"})).unwrap(),
    )
    .unwrap();
    for target in ["area", "window", "screen"] {
        #[cfg(any(windows, target_os = "macos"))]
        let before = super::super::daemon_fixture::calls(output).len();
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.recording.system_audio = false;
                config.recording.mic_enabled = false;
                config.recording.camera.enabled = false;
                #[cfg(windows)]
                {
                    config.screenshot.freeze_screen = true;
                    config.screenshot.hide_desktop_icons = true;
                }
                config.all_in_one.remember_choices = true;
                config.all_in_one.last_mode = "record".into();
                config.all_in_one.last_targets.record = target.into();
                config.all_in_one.recording.system_audio = true;
                config.all_in_one.recording.mic_enabled = false;
                config.all_in_one.recording.camera_enabled = target == "window";
            });
            crate::capture::start_all_in_one(cx);
        });
        cx.run_until_parked();
        let picker = area_picker(cx);
        #[cfg(target_os = "macos")]
        let release = (target == "window").then(|| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            std::fs::write(
                output.join("capture-fixture.json"),
                serde_json::to_vec(&serde_json::json!({
                    "freeze": "frozen",
                    "holdFreezeRelease": true,
                    "recordingHoldOutlineShow": true,
                    "barrier": listener.local_addr().unwrap().to_string(),
                }))
                .unwrap(),
            )
            .unwrap();
            let release = accept_fixture_barrier(&listener);
            (listener, release)
        });
        if target == "area" {
            select_area(cx, picker);
        } else {
            event(
                cx,
                picker,
                PlatformInput::MouseDown(MouseDownEvent {
                    position: point(px(240.), px(180.)),
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: Modifiers::none(),
                    first_mouse: false,
                }),
            );
        }
        cx.run_until_parked();
        #[cfg(target_os = "macos")]
        if let Some((listener, release)) = release {
            let mut release = release
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            assert!(!cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)));
            assert!(!super::super::daemon_fixture::calls(output)[before..]
                .iter()
                .any(|call| {
                    call["module"] == "recording-overlay" && call["method"] == "showWindow"
                }));
            release.set_nonblocking(true).unwrap();
            assert!(
                matches!(release.peek(&mut [0]), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
                "window selection must keep processing events while Release is held"
            );
            let show = accept_fixture_barrier(&listener);
            release.write_all(&[0]).unwrap();
            let started = std::time::Instant::now();
            let mut show = loop {
                cx.run_until_parked();
                if let Ok(stream) = show.try_recv() {
                    break stream;
                }
                assert!(started.elapsed() < std::time::Duration::from_secs(10));
                std::thread::yield_now();
            };
            cx.update(|cx| {
                let control = registry::handle(WindowKind::RecordingControl, cx)
                    .unwrap()
                    .downcast::<crate::windows::recording_control::RecordingControl>()
                    .unwrap();
                assert!(!control
                    .update(cx, |control, _, cx| control.start_enabled(cx))
                    .unwrap());
            });
            assert!(!super::super::daemon_fixture::calls(output)[before..]
                .iter()
                .any(|call| call["module"] == "screen-recorder" && call["method"] == "start"));
            show.set_nonblocking(true).unwrap();
            assert!(
                matches!(show.peek(&mut [0]), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
                "the window toolbar must respond before ShowWindow is acknowledged"
            );
            show.write_all(&[0]).unwrap();
            wait_for_recording_start(cx);
            std::fs::write(
                output.join("capture-fixture.json"),
                serde_json::to_vec(&serde_json::json!({"freeze": "frozen"})).unwrap(),
            )
            .unwrap();
        }
        #[cfg(windows)]
        wait_for_icon_restoration(cx);
        #[cfg(windows)]
        {
            let calls = super::super::daemon_fixture::calls(output);
            let calls = &calls[before..];
            let position = |module: &str, method: &str| {
                calls
                    .iter()
                    .position(|call| call["module"] == module && call["method"] == method)
                    .unwrap()
            };
            assert!(position("desktop-helper", "hide") < position("freeze-screen", "freeze"));
            assert!(position("freeze-screen", "freeze") < position("desktop-helper", "show"));
            assert!(!crate::capture::desktop_icons::are_hidden());
        }
        let control = cx
            .update(|cx| registry::handle(WindowKind::RecordingControl, cx))
            .unwrap_or_else(|| panic!("{target} selection did not open recording controls"));
        settle(cx, control);
        let audio = if target == "window" { 6 } else { 4 };
        click_measured(cx, control, "recording-controls", audio);
        cx.update(|cx| {
            let config = crate::state::state(cx).config.get();
            assert!(
                !config.recording.system_audio,
                "{target} changed global preferences"
            );
            assert!(
                !config.all_in_one.recording.system_audio,
                "{target} did not update all-in-one preferences"
            );
        });
        if target == "area" {
            for input in [
                PlatformInput::MouseDown(MouseDownEvent {
                    position: point(px(200.), px(150.)),
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: Modifiers::none(),
                    first_mouse: false,
                }),
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(210.), px(160.)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::none(),
                }),
                PlatformInput::MouseUp(MouseUpEvent {
                    position: point(px(210.), px(160.)),
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: Modifiers::none(),
                }),
            ] {
                event(cx, picker, input);
            }
            settle(cx, control);
            let rect = cx.update(|cx| {
                registry::handle(WindowKind::RecordingControl, cx)
                    .unwrap()
                    .downcast::<crate::windows::recording_control::RecordingControl>()
                    .unwrap()
                    .update(cx, |control, _, _| control.parity_rect())
                    .unwrap()
            });
            let scale = cx
                .update_window(picker, |_, window, _| window.scale_factor())
                .unwrap();
            let offset = (10. * crate::capture::overlay::capture_coordinate_scale(scale)) as i32;
            assert_eq!(
                rect,
                CaptureRect {
                    x: SELECTED_RECT.x + offset,
                    y: SELECTED_RECT.y + offset,
                    ..SELECTED_RECT
                },
                "the selected area remains adjustable after the recording controls open"
            );
            click_measured(cx, control, "recording-controls", audio);
            cx.update(|cx| {
                let config = crate::state::state(cx).config.get();
                assert!(!config.recording.system_audio);
                assert!(config.all_in_one.recording.system_audio);
            });
        }
        #[cfg(target_os = "macos")]
        if target == "area" {
            use crate::windows::recording_control::RecordingControl;

            let recordings = output.join("recording-area-failed-start");
            std::fs::create_dir_all(&recordings).unwrap();
            let previous = cx.update(|cx| {
                let config = crate::state::state(cx).config.get();
                (
                    config.storage.recordings_path,
                    config.recording.start_delay,
                    config.recording.show_preview,
                    config.history.enabled,
                    config.recording.mode,
                )
            });
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let mut fixture = serde_json::json!({
                "freeze": "frozen", "recordingAreaStartFails": true,
                "recordingAreaStartWritesPartial": true,
                "holdFreezeRelease": true,
                "barrier": listener.local_addr().unwrap().to_string(),
            });
            let expected_duration = configure_recording_fixture(&mut fixture, "area");
            std::fs::write(
                output.join("capture-fixture.json"),
                serde_json::to_vec(&fixture).unwrap(),
            )
            .unwrap();
            cx.update(|cx| {
                crate::state::state(cx).config.update(|config| {
                    config.storage.recordings_path = recordings.to_string_lossy().into_owned();
                    config.recording.start_delay = 0.0;
                    config.recording.show_preview = false;
                    config.recording.mode = "studio".into();
                    config.history.enabled = true;
                })
            });
            let before = super::super::daemon_fixture::calls(output).len();
            take_notifications();
            let release = accept_fixture_barrier(&listener);
            click_measured(cx, control, "recording-controls", 0);
            let mut release = release
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            cx.run_until_parked();
            assert_eq!(
                crate::video::recorder::state(),
                crate::video::recorder::RecorderState::Idle
            );
            assert!(
                !control
                    .downcast::<RecordingControl>()
                    .unwrap()
                    .update(cx, |control, _, cx| { control.start_enabled(cx) })
                    .unwrap(),
                "Start must remain disabled while releasing the frozen selection"
            );
            assert!(
                !super::super::daemon_fixture::calls(output)[before..]
                    .iter()
                    .any(|call| matches!(
                        call["module"].as_str(),
                        Some("recording-overlay" | "screen-recorder")
                    )),
                "recording must wait for the freeze release"
            );
            release.set_nonblocking(true).unwrap();
            assert!(
                matches!(release.peek(&mut [0]), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
            );
            release.write_all(&[0]).unwrap();
            wait_for_recording_start(cx);
            let cleanup_started = std::time::Instant::now();
            while cx.update(|cx| crate::intents::recording_cleanup_is_pending(cx)) {
                cx.run_until_parked();
                assert!(cleanup_started.elapsed() < std::time::Duration::from_secs(10));
                std::thread::yield_now();
            }
            let calls = super::super::daemon_fixture::calls(output);
            let calls = &calls[before..];
            let show = calls
                .iter()
                .position(|call| call["module"] == "recording-overlay" && call["method"] == "show")
                .expect("area overlay shown");
            let start = calls
                .iter()
                .position(|call| call["module"] == "screen-recorder" && call["method"] == "start")
                .expect("area start attempted");
            let hide = calls
                .iter()
                .position(|call| call["module"] == "recording-overlay" && call["method"] == "hide")
                .expect("failed area overlay hidden");
            assert!(show < start && start < hide);
            assert_eq!(
                calls[start]["params"]["excludedWindowIds"],
                serde_json::json!([
                    crate::windows::recording_control::PARITY_RECORDING_CONTROL_WINDOW_ID
                ])
            );
            assert!(!calls
                .iter()
                .any(|call| call["module"] == "screen-recorder" && call["method"] == "stop"));
            assert!(cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)));
            assert_eq!(
                crate::video::recorder::state(),
                crate::video::recorder::RecorderState::Idle
            );
            let failed_recording =
                Path::new(calls[start]["params"]["outputPath"].as_str().unwrap());
            assert_eq!(
                std::fs::read(failed_recording).unwrap(),
                include_bytes!("../fixtures/capture.mov")
            );
            let notifications = take_notifications();
            assert!(notifications.iter().any(|(title, body, _)| {
                title == "Recording failed"
                    && body.contains(failed_recording.parent().unwrap().to_str().unwrap())
            }));
            fixture["holdFreezeRelease"] = false.into();
            fixture["recordingHoldOutlineShow"] = true.into();
            std::fs::write(
                output.join("capture-fixture.json"),
                serde_json::to_vec(&fixture).unwrap(),
            )
            .unwrap();
            let show = accept_fixture_barrier(&listener);
            click_measured(cx, control, "recording-controls", 0);
            let mut show = show
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            cx.run_until_parked();
            assert_eq!(
                crate::video::recorder::state(),
                crate::video::recorder::RecorderState::Idle
            );
            assert!(cx
                .update(|cx| crate::capture::overlay::pending_recording_preparation(cx).is_some()));
            assert!(!control
                .downcast::<RecordingControl>()
                .unwrap()
                .update(cx, |control, _, cx| { control.start_enabled(cx) })
                .unwrap());
            assert_eq!(
                super::super::daemon_fixture::calls(output)[before..]
                    .iter()
                    .filter(|call| {
                        call["module"] == "screen-recorder" && call["method"] == "start"
                    })
                    .count(),
                1,
                "only the first failed Start may have been sent"
            );
            show.set_nonblocking(true).unwrap();
            assert!(
                matches!(show.peek(&mut [0]), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
                "the fixture must still be waiting for outline Show release"
            );
            show.write_all(&[0]).unwrap();
            wait_for_recording_start(cx);
            assert_eq!(
                crate::video::recorder::state(),
                crate::video::recorder::RecorderState::Recording
            );
            cx.advance_clock(std::time::Duration::from_secs(2));
            settle(cx, control);
            fixture["recordingHoldOutlineShow"] = false.into();
            fixture["recordingHoldOutlineHide"] = true.into();
            std::fs::write(
                output.join("capture-fixture.json"),
                serde_json::to_vec(&fixture).unwrap(),
            )
            .unwrap();
            let hide = accept_fixture_barrier(&listener);
            click_measured(cx, control, "recording-controls", 1);
            cx.run_until_parked();
            wait_for_recording_stop(cx);
            let mut hide = hide
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            cx.run_until_parked();
            assert!(
                cx.update(|cx| registry::is_open(WindowKind::VideoEditor, cx)),
                "the recording editor must open while outline cleanup is pending"
            );
            hide.set_nonblocking(true).unwrap();
            assert!(
                matches!(hide.peek(&mut [0]), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
                "the fixture must still be waiting for outline cleanup release"
            );
            hide.write_all(&[0]).unwrap();
            assert_eq!(
                crate::video::recorder::state(),
                crate::video::recorder::RecorderState::Idle
            );
            assert!(!cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)));
            let calls = super::super::daemon_fixture::calls(output);
            let starts: Vec<_> = calls[before..]
                .iter()
                .filter(|call| call["module"] == "screen-recorder" && call["method"] == "start")
                .collect();
            assert_eq!(starts.len(), 2);
            assert_eq!(
                starts[1]["params"]["excludedWindowIds"],
                serde_json::json!([
                    crate::windows::recording_control::PARITY_RECORDING_CONTROL_WINDOW_ID
                ])
            );
            let recording = Path::new(starts[1]["params"]["outputPath"].as_str().unwrap());
            let project = recording.parent().unwrap();
            assert!(recording.is_file());
            let history = crate::history_store::load_history();
            let item = history
                .iter()
                .find(|item| Path::new(&item.original_path) == project)
                .unwrap();
            assert_eq!(
                item.duration,
                Some(expected_duration),
                "history must use the finalized media duration"
            );
            assert_eq!(
                crate::windows::video_editor::model::load_state(project).source_duration,
                Some(expected_duration),
                "the editor must use the finalized media duration"
            );
            recorded_editor_and_export(cx, project, output, "area");
            cx.update(|cx| {
                crate::state::state(cx).config.update(|config| {
                    config.storage.recordings_path = previous.0;
                    config.recording.start_delay = previous.1;
                    config.recording.show_preview = previous.2;
                    config.history.enabled = previous.3;
                    config.recording.mode = previous.4;
                })
            });
            std::fs::write(
                output.join("capture-fixture.json"),
                serde_json::to_vec(&serde_json::json!({"freeze": "frozen"})).unwrap(),
            )
            .unwrap();
        }
        #[cfg(any(windows, target_os = "macos"))]
        if target == "window" {
            let recordings = output.join("recording-target-close-handoff");
            std::fs::create_dir_all(&recordings).unwrap();
            let previous_settings = cx.update(|cx| {
                let config = crate::state::state(cx).config.get();
                (
                    config.storage.recordings_path,
                    config.recording.start_delay,
                    config.recording.show_preview,
                    config.history.enabled,
                    config.recording.mode,
                )
            });
            let fixture = serde_json::json!({
                "freeze": "live",
                "recordingStartFailsAfterQueuedError": true,
                "recordingTargetClosedDuringStart": true,
                "recordingStopFailsAfterQueuedTargetClosed": true,
            });
            #[cfg(target_os = "macos")]
            let (fixture, expected_duration) = {
                let mut fixture = fixture;
                let duration = configure_recording_fixture(&mut fixture, "window");
                (fixture, duration)
            };
            std::fs::write(
                output.join("capture-fixture.json"),
                serde_json::to_vec(&fixture).unwrap(),
            )
            .unwrap();
            cx.update(|cx| {
                crate::state::state(cx).config.update(|config| {
                    config.storage.recordings_path = recordings.to_string_lossy().into_owned();
                    config.recording.start_delay = 0.0;
                    config.recording.show_preview = false;
                    config.recording.mode = "studio".into();
                    config.history.enabled = true;
                    config.all_in_one.remember_choices = true;
                    config.all_in_one.last_mode = "record".into();
                    config.all_in_one.last_targets.record = "window".into();
                    config.all_in_one.recording.system_audio = false;
                    config.all_in_one.recording.mic_enabled = false;
                    config.all_in_one.recording.camera_enabled = true;
                });
            });
            let recording_before = super::super::daemon_fixture::calls(output).len();
            click_measured(cx, control, "recording-controls", 2);
            cx.run_until_parked();
            wait_for_recording_start(cx);
            let first_calls = super::super::daemon_fixture::calls(output);
            let first_attempt = &first_calls[recording_before..];
            assert_eq!(
                first_attempt
                    .iter()
                    .filter(|call| call["module"] == "screen-recorder" && call["method"] == "start")
                    .count(),
                1
            );
            let failed_output = first_attempt
                .iter()
                .find(|call| call["module"] == "screen-recorder" && call["method"] == "start")
                .and_then(|call| call["params"]["outputPath"].as_str())
                .map(Path::new)
                .expect("failed start output path");
            let failed_project = failed_output
                .parent()
                .expect("failed project path")
                .to_path_buf();
            assert!(
                !failed_project.exists(),
                "failed start project must be removed"
            );
            assert!(cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)));
            assert_eq!(
                crate::video::recorder::state(),
                crate::video::recorder::RecorderState::Idle
            );
            let protection: Vec<_> = first_attempt
                .iter()
                .filter(|call| {
                    call["module"] == "camera-preview" && call["method"] == "setContentProtection"
                })
                .map(|call| call["params"]["enabled"].as_bool().unwrap())
                .collect();
            assert_eq!(protection, [true, false]);
            assert!(!first_attempt.iter().any(|call| {
                call["module"] == "screen-recorder" && call["method"] == "stop"
                    || call["module"] == "recording-overlay" && call["method"] == "hide"
            }));

            click_measured(cx, control, "recording-controls", 2);
            let started = std::time::Instant::now();
            loop {
                cx.run_until_parked();
                let calls = super::super::daemon_fixture::calls(output);
                let calls = &calls[recording_before..];
                let stopped = calls
                    .iter()
                    .any(|call| call["module"] == "screen-recorder" && call["method"] == "stop");
                let overlay_hidden = calls
                    .iter()
                    .any(|call| call["module"] == "recording-overlay" && call["method"] == "hide");
                let finalized = crate::history_store::load_history().iter().any(|item| {
                    item.r#type == HistoryItemType::Video
                        && Path::new(&item.original_path).parent() == Some(recordings.as_path())
                });
                let controls_closed =
                    cx.update(|cx| !registry::is_open(WindowKind::RecordingControl, cx));
                let overlay_closed = !cx.update(crate::capture::overlay::parity_is_active);
                if stopped && overlay_hidden && finalized && controls_closed && overlay_closed {
                    break;
                }
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(10),
                    "target-close handoff did not finalize and clean up"
                );
                std::thread::yield_now();
            }
            let calls = super::super::daemon_fixture::calls(output);
            let handoff_calls = &calls[before..];
            let outlines: Vec<_> = handoff_calls
                .iter()
                .filter(|call| {
                    call["module"] == "recording-overlay" && call["method"] == "showWindow"
                })
                .collect();
            assert_eq!(outlines.len(), 1, "the picked window keeps one outline");
            assert_eq!(outlines[0]["params"]["windowId"], 43);
            let outline = handoff_calls
                .iter()
                .position(|call| {
                    call["module"] == "recording-overlay" && call["method"] == "showWindow"
                })
                .unwrap();
            let start = handoff_calls
                .iter()
                .position(|call| call["module"] == "screen-recorder" && call["method"] == "start")
                .unwrap();
            assert!(
                outline < start,
                "the outline begins when the window is picked"
            );
            let calls = &calls[recording_before..];
            assert_eq!(
                calls
                    .iter()
                    .filter(|call| call["module"] == "screen-recorder" && call["method"] == "start")
                    .count(),
                2
            );
            assert_eq!(
                calls
                    .iter()
                    .filter(|call| call["module"] == "screen-recorder" && call["method"] == "stop")
                    .count(),
                2
            );
            let last_stop = calls
                .iter()
                .rposition(|call| call["module"] == "screen-recorder" && call["method"] == "stop")
                .unwrap();
            let preview_hide = calls
                .iter()
                .position(|call| call["module"] == "camera-preview" && call["method"] == "hide")
                .unwrap();
            assert!(
                last_stop < preview_hide,
                "the camera preview must survive a failed stop"
            );
            #[cfg(target_os = "macos")]
            {
                let recording = Path::new(
                    calls
                        .iter()
                        .rfind(|call| {
                            call["module"] == "screen-recorder" && call["method"] == "start"
                        })
                        .unwrap()["params"]["outputPath"]
                        .as_str()
                        .unwrap(),
                );
                let project = recording.parent().unwrap();
                assert!(recording.is_file());
                assert_eq!(
                    crate::windows::video_editor::model::load_state(project).source_duration,
                    Some(expected_duration)
                );
                let history = crate::history_store::load_history();
                assert_eq!(
                    history
                        .iter()
                        .find(|item| Path::new(&item.original_path) == project)
                        .unwrap()
                        .duration,
                    Some(expected_duration)
                );
                recorded_editor_and_export(cx, project, output, "window");
            }
            #[cfg(not(target_os = "macos"))]
            cx.update(|cx| registry::close(WindowKind::VideoEditor, cx));
            cx.update(|cx| {
                crate::state::state(cx).config.update(|config| {
                    config.storage.recordings_path = previous_settings.0;
                    config.recording.start_delay = previous_settings.1;
                    config.recording.show_preview = previous_settings.2;
                    config.history.enabled = previous_settings.3;
                    config.recording.mode = previous_settings.4;
                });
            });
            std::fs::write(
                output.join("capture-fixture.json"),
                serde_json::to_vec(&serde_json::json!({"freeze": "frozen"})).unwrap(),
            )
            .unwrap();
        } else {
            #[cfg(target_os = "macos")]
            if target == "screen" {
                recorded_screen_handoff(cx, control, output);
            }
            cx.update(|cx| {
                if registry::is_open(WindowKind::RecordingControl, cx) {
                    assert!(
                        crate::windows::recording_control::RecordingControl::cancel_pre_recording(
                            cx
                        )
                    );
                }
                crate::capture::overlay::close_all(cx);
            });
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        cx.update(|cx| {
            assert!(crate::windows::recording_control::RecordingControl::cancel_pre_recording(cx));
            crate::capture::overlay::close_all(cx);
        });
        cx.run_until_parked();
    }
    #[cfg(target_os = "macos")]
    if std::env::var_os("PORATAKE_PARITY_DISTINCT_RECORDINGS").is_some() {
        super::super::recording_preview_comparison::assert_distinct_exports(output);
    }
    #[cfg(target_os = "macos")]
    for (on_stop, queued, during_stop) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        recording_failure_preserves_project(cx, output, on_stop, queued, during_stop);
    }
    #[cfg(target_os = "macos")]
    for (succeeds, release_before_stop, target_closed, stop_first) in [
        (true, false, false, false),
        (false, false, false, false),
        (true, true, false, false),
        (false, true, false, false),
        (true, true, true, false),
        (false, false, false, true),
        (true, false, true, true),
    ] {
        recording_start_timeout_handoff(
            cx,
            output,
            succeeds,
            release_before_stop,
            target_closed,
            stop_first,
        );
    }
    #[cfg(target_os = "macos")]
    for case in [
        (false, false, false, false, false, false),
        (true, false, false, false, false, false),
        (true, true, false, false, false, false),
        (false, true, false, false, false, false),
        (false, false, true, false, false, false),
        (true, false, true, false, false, false),
        (false, false, false, true, false, false),
        (true, false, false, true, false, false),
        (false, false, true, true, false, false),
        (true, false, false, false, true, false),
        (true, false, false, false, false, true),
        (true, true, false, false, false, true),
    ] {
        recording_stop_timeout_handoff(cx, output, case, false);
    }
    #[cfg(target_os = "macos")]
    recording_stop_timeout_handoff(cx, output, (false, true, false, false, false, false), true);
    #[cfg(target_os = "macos")]
    recording_project_failure_and_retry(cx, output);
    #[cfg(windows)]
    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::fs::write(
            output.join("capture-fixture.json"),
            serde_json::to_vec(&serde_json::json!({
                "freeze": "frozen",
                "desktopShowHeld": true,
                "desktopShowHoldKey": "aio-record-multidisplay",
                "barrier": listener.local_addr().unwrap().to_string(),
            }))
            .unwrap(),
        )
        .unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let show = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.read_exact(&mut [1]).unwrap();
            ready_tx.send(()).unwrap();
            release_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            stream.write_all(&[0]).unwrap();
        });
        let before = super::super::daemon_fixture::calls(output).len();
        let duplicate_display = DuplicateDisplayTarget::enable();
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.screenshot.freeze_screen = true;
                config.screenshot.hide_desktop_icons = true;
                config.all_in_one.remember_choices = true;
                config.all_in_one.last_mode = "record".into();
                config.all_in_one.last_targets.record = "area".into();
            });
            crate::capture::start_all_in_one(cx);
        });
        cx.run_until_parked();
        drop(duplicate_display);
        let overlays = cx.update(crate::capture::overlay::parity_active_overlays);
        assert_eq!(
            overlays.len(),
            2,
            "the fixture must have two display overlays"
        );
        select_area(cx, overlays[0]);
        cx.run_until_parked();
        ready_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        assert!(
            cx.update(|cx| !registry::is_open(WindowKind::RecordingControl, cx)),
            "recording controls must wait for restoration on the selected display"
        );
        select_area(cx, overlays[1]);
        cx.run_until_parked();
        assert!(
            cx.update(|cx| !registry::is_open(WindowKind::RecordingControl, cx)),
            "the sibling display must be locked while restoration is pending"
        );
        assert!(!super::super::daemon_fixture::calls(output)[before..]
            .iter()
            .any(|call| call["module"] == "screen-recorder" && call["method"] == "start"));
        release_tx.send(()).unwrap();
        show.join().unwrap();
        wait_for_icon_restoration(cx);
        assert!(
            cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)),
            "only the selected display should open recording controls after restoration"
        );
        let calls = super::super::daemon_fixture::calls(output);
        let calls = &calls[before..];
        let show_index = calls
            .iter()
            .position(|call| call["module"] == "desktop-helper" && call["method"] == "show")
            .unwrap();
        let freeze_index = calls
            .iter()
            .position(|call| call["module"] == "freeze-screen" && call["method"] == "freeze")
            .unwrap();
        assert!(freeze_index < show_index);
        assert!(!calls
            .iter()
            .any(|call| call["module"] == "screen-recorder" && call["method"] == "start"));
        assert!(
            cx.update(crate::windows::recording_control::RecordingControl::cancel_pre_recording)
        );
        cx.update(crate::capture::overlay::close_all);
        cx.run_until_parked();
    }
    #[cfg(windows)]
    {
        super::super::take_notifications();
        std::fs::write(
            output.join("capture-fixture.json"),
            serde_json::to_vec(&serde_json::json!({
                "freeze": "frozen", "desktopHideError": "not-applied",
            }))
            .unwrap(),
        )
        .unwrap();
        let before = super::super::daemon_fixture::calls(output).len();
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.screenshot.freeze_screen = true;
                config.screenshot.hide_desktop_icons = true;
                config.all_in_one.remember_choices = true;
                config.all_in_one.last_mode = "record".into();
                config.all_in_one.last_targets.record = "area".into();
            });
            crate::capture::start_all_in_one(cx);
        });
        cx.run_until_parked();
        assert!(!cx.update(crate::capture::overlay::parity_is_active));
        assert!(!cx.update(|cx| registry::is_open(WindowKind::RecordingControl, cx)));
        assert_eq!(
            super::super::take_notifications(),
            [(
                "Recording failed".into(),
                "Could not hide desktop icons".into(),
                false
            )]
        );
        let calls = super::super::daemon_fixture::calls(output);
        let calls = &calls[before..];
        let hide = calls
            .iter()
            .position(|call| call["module"] == "desktop-helper" && call["method"] == "hide")
            .unwrap();
        let show = calls
            .iter()
            .position(|call| call["module"] == "desktop-helper" && call["method"] == "show")
            .unwrap();
        assert!(hide < show);
        assert!(!calls
            .iter()
            .any(|call| call["module"] == "freeze-screen" && call["method"] == "freeze"));
        assert!(!crate::capture::desktop_icons::are_hidden());
        cx.update(|cx| {
            crate::state::state(cx)
                .config
                .update(|config| config.screenshot.hide_desktop_icons = false);
        });

        std::fs::write(
            output.join("capture-fixture.json"),
            serde_json::to_vec(&serde_json::json!({
                "freeze": "frozen", "desktopShowError": true,
            }))
            .unwrap(),
        )
        .unwrap();
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.screenshot.freeze_screen = true;
                config.screenshot.hide_desktop_icons = true;
                config.all_in_one.remember_choices = true;
                config.all_in_one.last_mode = "record".into();
                config.all_in_one.last_targets.record = "area".into();
            });
            crate::capture::start_all_in_one(cx);
        });
        cx.run_until_parked();
        let picker = area_picker(cx);
        select_area(cx, picker);
        wait_for_icon_restoration(cx);
        assert!(
            cx.update(|cx| !registry::is_open(WindowKind::RecordingControl, cx)),
            "recording controls must stay closed when desktop icon restoration fails"
        );
        std::fs::write(
            output.join("capture-fixture.json"),
            serde_json::to_vec(&serde_json::json!({"freeze": "frozen"})).unwrap(),
        )
        .unwrap();
        let daemon = cx.update(|cx| crate::state::state(cx).daemon.clone());
        assert!(crate::capture::desktop_icons::restore_if_unowned(&daemon));
        assert!(!crate::capture::desktop_icons::are_hidden());

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::fs::write(
            output.join("capture-fixture.json"),
            serde_json::to_vec(&serde_json::json!({
                "freeze": "frozen",
                "desktopShowHeld": true,
                "desktopShowHoldKey": "aio-record-replacement",
                "barrier": listener.local_addr().unwrap().to_string(),
            }))
            .unwrap(),
        )
        .unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let show = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.read_exact(&mut [1]).unwrap();
            ready_tx.send(()).unwrap();
            release_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            stream.write_all(&[0]).unwrap();
        });
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.screenshot.freeze_screen = true;
                config.screenshot.hide_desktop_icons = true;
                config.all_in_one.remember_choices = true;
                config.all_in_one.last_mode = "record".into();
                config.all_in_one.last_targets.record = "area".into();
            });
            crate::capture::start_all_in_one(cx);
        });
        cx.run_until_parked();
        let picker = area_picker(cx);
        select_area(cx, picker);
        cx.run_until_parked();
        ready_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        assert!(
            cx.update(|cx| !registry::is_open(WindowKind::RecordingControl, cx)),
            "recording controls must wait for desktop icon restoration"
        );
        select_area(cx, picker);
        cx.run_until_parked();
        assert!(
            cx.update(|cx| !registry::is_open(WindowKind::RecordingControl, cx)),
            "a duplicate selection must not open controls before restoration"
        );
        cx.update(crate::capture::start_area_capture);
        release_tx.send(()).unwrap();
        show.join().unwrap();
        wait_for_icon_restoration(cx);
        assert_eq!(
            cx.update(crate::capture::overlay::active_intents_for_test),
            [crate::capture::intent::CaptureIntent::Screenshot],
            "the replacement selection must survive completion of the stale recording handoff"
        );
        assert!(
            cx.update(|cx| !registry::is_open(WindowKind::RecordingControl, cx)),
            "a replaced overlay must not open stale recording controls"
        );
        let replacement = area_picker(cx);
        super::super::escape(cx, replacement);
        cx.run_until_parked();
        assert!(!crate::capture::desktop_icons::are_hidden());
        cx.update(|cx| {
            crate::state::state(cx)
                .config
                .update(|config| config.screenshot.hide_desktop_icons = false);
        });
    }
}

#[cfg(target_os = "macos")]
pub(super) fn screenshot_destination_failure_and_retry(
    cx: &mut HeadlessAppContext,
    output: &Path,
    scratch: &Path,
) {
    use std::os::unix::fs::PermissionsExt;

    let captures = scratch.join("read-only-screenshot-destination");
    std::fs::create_dir_all(&captures).unwrap();
    let permissions = std::fs::metadata(&captures).unwrap().permissions();
    std::fs::set_permissions(&captures, std::fs::Permissions::from_mode(0o555)).unwrap();
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&serde_json::json!({
            "freeze": "live", "rect": SELECTED_RECT, "windowId": null,
        }))
        .unwrap(),
    )
    .unwrap();

    let service = cx.update(|cx| {
        use crate::windows::registry::{self, WindowKind};

        registry::close(WindowKind::CapturePreview, cx);
        crate::state::state(cx)
    });
    let previous = service.config.get();
    service.config.update(|config| {
        config.storage.screenshots_path = captures.to_string_lossy().into_owned();
        config.screenshot.freeze_screen = false;
        config.screenshot.hide_desktop_icons = false;
        config.screenshot.show_preview = true;
        config.screenshot.capture_to_clipboard = false;
        config.screenshot.auto_copy_to_clipboard = false;
    });
    take_notifications();
    let before = super::super::daemon_fixture::calls(output).len();
    cx.update(crate::capture::start_area_capture);
    cx.run_until_parked();
    let picker = area_picker(cx);
    select_area(cx, picker);
    cx.run_until_parked();
    std::fs::set_permissions(&captures, permissions).unwrap();

    assert!(captures.read_dir().unwrap().next().is_none());
    assert!(!super::super::daemon_fixture::calls(output)[before..]
        .iter()
        .any(|call| call["module"] == "screenshot" && call["method"] == "capture-area"));
    assert!(
        take_notifications().iter().any(|(title, body, _)| {
            title == "Capture Failed" && body.contains(captures.to_str().unwrap())
        }),
        "capture failure must name the destination folder"
    );

    cx.update(crate::capture::start_area_capture);
    cx.run_until_parked();
    let picker = area_picker(cx);
    select_area(cx, picker);
    cx.run_until_parked();
    verify_saved_capture(
        cx,
        scratch,
        &captures,
        (SELECTED_RECT, [240, 80, 64, 255]),
        "workflow-screenshot-destination-retry",
    );
    service.config.update(|config| {
        config.storage = previous.storage;
        config.screenshot = previous.screenshot;
    });
}
