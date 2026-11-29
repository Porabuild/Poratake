#[cfg(any(windows, target_os = "macos"))]
use gpui::PlatformInput;
#[cfg(any(windows, target_os = "macos"))]
use herogpui::gpui;

#[cfg(any(windows, target_os = "macos"))]
use super::super::{
    capture, click, event, hover, point, px, settle, size, HeadlessAppContext, Path,
};

#[cfg(any(windows, target_os = "macos"))]
pub(in crate::ui::parity) fn video(
    cx: &mut HeadlessAppContext,
    output: &Path,
    scratch: &Path,
    width: f32,
    height: f32,
    scale: f32,
) {
    use crate::windows::registry::{self, WindowKind};
    use crate::windows::video_editor::{model, preview, sidebar::SidebarTab, VideoEditorWindow};

    let project = scratch.join("Visual regression.poratake");
    std::fs::create_dir_all(&project).unwrap();
    let recording = crate::video::project::recording_video_path(&project);
    std::fs::write(&recording, include_bytes!("../fixtures/capture.mov")).unwrap();
    std::fs::write(
        crate::video::project::system_audio_path(&project),
        include_bytes!("../fixtures/mic-static-clock.m4a"),
    )
    .unwrap();
    let mut state = model::VideoEditorState {
        source_duration: Some(2.),
        segments: vec![model::Segment::spanning(2.)],
        ..Default::default()
    };
    if (width, height) == (640., 440.) {
        use crate::windows::video_editor::timeline::{pane_height, MAX_PANE_TRACKS};
        state.ui.timeline_height = Some(f64::from(pane_height(MAX_PANE_TRACKS)));
    }
    state.drawing_segments.push(model::DrawingSegment {
        id: "visual-drawing".into(),
        start_time: 0.,
        end_time: 2.,
        canvas_width: 320.,
        canvas_height: 180.,
        annotations: vec![crate::editor::annotations::Annotation::Rectangle {
            id: "visual-shape".into(),
            x: 24.,
            y: 24.,
            width: 72.,
            height: 48.,
            stroke: "#ffffff".into(),
            stroke_width: 3.,
            fill: Some("#e04040".into()),
        }],
    });
    model::save_state(&project, &state);
    let video = cx.update(|cx| {
        VideoEditorWindow::open(cx, Some(project.to_string_lossy().into_owned()));
        registry::handle(WindowKind::VideoEditor, cx)
            .unwrap()
            .downcast::<VideoEditorWindow>()
            .unwrap()
    });
    let window = video.into();
    cx.update_window(window, |_, window, _| {
        let width = if cfg!(target_os = "macos") {
            width
        } else {
            width.max(1200.)
        };
        window.resize(size(px(width), px(height)));
        window.set_scale_factor(scale);
    })
    .unwrap();
    settle(cx, window);
    cx.update(|cx| {
        video
            .update(cx, |editor, _, cx| {
                editor.update_wallpaper(cx, |wallpaper| {
                    wallpaper.enabled = true;
                    wallpaper.padding = 12.;
                    wallpaper.corners = 8.;
                });
                editor.update_export(cx, |export| export.resolution = "original".into());
            })
            .unwrap();
    });
    cx.run_until_parked();
    cx.advance_clock(std::time::Duration::from_secs(1));
    settle(cx, window);
    let saved = model::load_state(&project);
    assert!(saved.wallpaper.enabled);
    assert_eq!(saved.wallpaper.padding, 12.);
    let mut expected = preview::Source::open(&project, saved).unwrap();
    let expected = preview::to_render_image_opaque(&expected.compose(0., None).unwrap()).unwrap();
    cx.update(|cx| {
        let actual = video.read(cx).unwrap().preview_image().unwrap();
        assert_eq!(actual.size(0), expected.size(0));
        let actual = actual.as_bytes(0).unwrap();
        let expected = expected.as_bytes(0).unwrap();
        assert_eq!(actual.len(), expected.len());
        if let Some(index) = actual.iter().zip(expected).position(|(a, b)| a != b) {
            panic!(
                "video preview differs at byte {index}: {} != {}",
                actual[index], expected[index]
            );
        }
    });
    hover(cx, window, 300., 300.);
    capture(cx, window, output, "video-loaded-default");
    #[cfg(target_os = "macos")]
    {
        let screenshot = image::open(output.join("gpui-video-loaded-default.png"))
            .unwrap()
            .to_rgba8();
        let stage_right = ((width
            - crate::ui::chrome::VIDEO_SIDEBAR_WIDTH
            - crate::ui::chrome::VIDEO_TAB_RAIL_WIDTH)
            * scale) as u32;
        let preview_pixels = screenshot
            .enumerate_pixels()
            .filter(|(x, y, _)| *x < stage_right && *y < screenshot.height() * 2 / 3);
        let (red, blue) = preview_pixels.fold((0, 0), |(red, blue), (_, _, pixel)| {
            let [r, g, b, _] = pixel.0;
            (
                red + usize::from(r > 170 && g < 120 && b < 120),
                blue + usize::from(b > 150 && u16::from(b) > u16::from(r) + 40),
            )
        });
        assert!(
            red > 100 && blue > 100,
            "rendered preview lacks fixture colors: red={red}, blue={blue}"
        );
        for (group, label_index) in [
            ("video-timeline-video-label", 0),
            ("video-timeline-audio-label", 2),
        ] {
            let label = super::super::measured(group, label_index);
            let pixel = |position: gpui::Pixels| (f32::from(position) * scale).round() as u32;
            let padding_x = pixel(super::super::measured(group, 0).left() - px(3.));
            let mut visible = false;
            for y in pixel(label.top())..pixel(label.bottom()) {
                let background = screenshot.get_pixel(padding_x, y);
                for x in pixel(label.left())..pixel(label.right()) {
                    let foreground = screenshot.get_pixel(x, y);
                    if foreground.0[..3].iter().all(|channel| *channel >= 245) {
                        visible = true;
                        let contrast = super::super::pixel_contrast(foreground, background);
                        assert!(contrast >= 4.5, "{group} contrast was {contrast:.2}");
                    }
                }
            }
            assert!(visible, "{group} did not paint its duration");
        }
    }
    if cfg!(target_os = "macos") && width == 720. {
        let stage_right = px(width
            - crate::ui::chrome::VIDEO_SIDEBAR_WIDTH
            - crate::ui::chrome::VIDEO_TAB_RAIL_WIDTH);
        let before = super::super::measured("video-timeline-controls", 9);
        assert!(before.right() > stage_right);
        let play = super::super::measured("video-timeline-controls", 0);
        event(
            cx,
            window,
            PlatformInput::Scroll(gpui::ScrollEvent {
                position: point(px(150.), play.center().y),
                delta: gpui::ScrollDelta::Pixels(point(px(-1000.), px(0.))),
                ..Default::default()
            }),
        );
        settle(cx, window);
        let scrub = super::super::measured("video-timeline-controls", 9);
        assert!(
            scrub.left() >= px(0.) && scrub.right() <= stage_right,
            "scrub {before:?} -> {scrub:?}, stage right {stage_right:?}"
        );
        capture(cx, window, output, "video-loaded-controls-scrolled");
        click(
            cx,
            window,
            f32::from(scrub.right() - px(14.)),
            f32::from(scrub.center().y),
        );
        cx.advance_clock(std::time::Duration::from_secs(1));
        settle(cx, window);
        assert!(model::load_state(&project).ui.scrub_audio_enabled);
        click(
            cx,
            window,
            f32::from(scrub.right() - px(14.)),
            f32::from(scrub.center().y),
        );
        cx.advance_clock(std::time::Duration::from_secs(1));
        settle(cx, window);
        assert!(!model::load_state(&project).ui.scrub_audio_enabled);
        let scrub_focus = cx
            .update_window(window, |_, window, cx| window.focused(cx))
            .unwrap()
            .expect("Scrub Audio should receive focus");
        event(
            cx,
            window,
            PlatformInput::Scroll(gpui::ScrollEvent {
                position: point(px(150.), play.center().y),
                delta: gpui::ScrollDelta::Pixels(point(px(1000.), px(0.))),
                ..Default::default()
            }),
        );
        let restored = super::super::measured("video-timeline-controls", 0);
        assert!(
            restored.left() >= px(0.) && restored.right() <= stage_right,
            "play control did not return into view: {restored:?}"
        );
        let play_focus = super::super::focus_measured(cx, window, "video-timeline-controls", 0);
        assert_ne!(
            play_focus, scrub_focus,
            "Play and Scrub Audio must retain their own focus after pointer interaction"
        );
        assert!(cx
            .update_window(window, |_, window, _| window
                .context_stack()
                .last()
                .is_some_and(|context| context.contains("Button")))
            .unwrap());
        assert!(!cx.update(|cx| video.read(cx).unwrap().parity_cut_tool_active()));
        super::super::key(cx, window, "c");
        assert!(
            cx.update(|cx| video.read(cx).unwrap().parity_cut_tool_active()),
            "C must activate Cut while Play has focus"
        );
        super::super::key(cx, window, "c");
        assert!(!cx.update(|cx| video.read(cx).unwrap().parity_cut_tool_active()));
        super::super::key(cx, window, "cmd-s");
        cx.advance_clock(std::time::Duration::from_secs(1));
        settle(cx, window);
        assert_eq!(model::load_state(&project).ui.sidebar_tab, "export");
        cx.update(|cx| {
            video
                .update(cx, |editor, _, cx| {
                    editor.activate_tab(SidebarTab::Cursor, cx)
                })
                .unwrap();
        });
        settle(cx, window);
        let cut_focus = super::super::focus_measured(cx, window, "video-timeline-controls", 2);
        assert_ne!(cut_focus, play_focus);
        super::super::key(cx, window, "space");
        assert!(cx.update(|cx| video.read(cx).unwrap().parity_cut_tool_active()));
        super::super::key(cx, window, "space");
        assert!(!cx.update(|cx| video.read(cx).unwrap().parity_cut_tool_active()));
        assert_eq!(
            super::super::focus_measured(cx, window, "video-timeline-controls", 0),
            play_focus
        );
        assert!(super::super::measured("video-timeline-controls", 9).right() > stage_right);
        let mut reached_scrub = false;
        let mut reached_slider = false;
        for _ in 0..30 {
            super::super::key(cx, window, "tab");
            let slider_focused = cx
                .update_window(window, |_, window, _| {
                    window
                        .context_stack()
                        .last()
                        .is_some_and(|context| context.contains("Slider"))
                })
                .unwrap();
            if slider_focused && !reached_slider {
                reached_slider = true;
                super::super::key(cx, window, "c");
                assert!(
                    !cx.update(|cx| video.read(cx).unwrap().parity_cut_tool_active()),
                    "C must not activate Cut while the slider has focus"
                );
                let zoom_before = model::load_state(&project).timeline_zoom;
                super::super::key(cx, window, "right");
                cx.advance_clock(std::time::Duration::from_secs(1));
                settle(cx, window);
                assert_ne!(model::load_state(&project).timeline_zoom, zoom_before);
            }
            reached_scrub = cx
                .update_window(window, |_, window, cx| {
                    window.focused(cx).is_some_and(|focus| focus == scrub_focus)
                })
                .unwrap();
            if reached_scrub {
                break;
            }
        }
        assert!(reached_slider, "Tab must reach the timeline zoom slider");
        assert!(reached_scrub, "Tab must reach Scrub Audio");
        assert!(!cx
            .update_window(window, |_, window, _| window
                .context_stack()
                .last()
                .is_some_and(|context| context.contains("Button")))
            .unwrap());
        super::super::key(cx, window, "c");
        assert!(
            !cx.update(|cx| video.read(cx).unwrap().parity_cut_tool_active()),
            "C must not activate Cut while the switch has focus"
        );
        cx.advance_clock(std::time::Duration::from_secs(1));
        settle(cx, window);
        let tab_before = model::load_state(&project).ui.sidebar_tab;
        super::super::key(cx, window, "cmd-s");
        cx.advance_clock(std::time::Duration::from_secs(1));
        settle(cx, window);
        assert_eq!(model::load_state(&project).ui.sidebar_tab, tab_before);
        let scrub = super::super::measured("video-timeline-controls", 9);
        assert!(
            scrub.left() >= px(0.) && scrub.right() <= stage_right,
            "keyboard-focused Scrub Audio is clipped: {scrub:?}, stage right {stage_right:?}"
        );
        capture(cx, window, output, "video-loaded-keyboard-scrub");
        super::super::key(cx, window, "space");
        cx.advance_clock(std::time::Duration::from_secs(1));
        settle(cx, window);
        assert!(model::load_state(&project).ui.scrub_audio_enabled);
        super::super::key(cx, window, "space");
        cx.advance_clock(std::time::Duration::from_secs(1));
        settle(cx, window);
        assert!(!model::load_state(&project).ui.scrub_audio_enabled);
        assert!(super::super::measured("video-timeline-controls", 0).left() < px(0.));
        let mut reached_play = false;
        for _ in 0..30 {
            super::super::key(cx, window, "shift-tab");
            reached_play = cx
                .update_window(window, |_, window, cx| {
                    window.focused(cx).is_some_and(|focus| focus == play_focus)
                })
                .unwrap();
            if reached_play {
                break;
            }
        }
        assert!(reached_play, "Shift-Tab must reach Play");
        let play = super::super::measured("video-timeline-controls", 0);
        assert!(
            play.left() >= px(0.) && play.right() <= stage_right,
            "keyboard-focused Play is clipped: {play:?}, stage right {stage_right:?}"
        );
        click(cx, window, 150., 100.);
        assert!(cx
            .update_window(window, |_, window, cx| window.focused(cx)
                != Some(play_focus))
            .unwrap());
        assert!(!cx.update(|cx| video.read(cx).unwrap().parity_cut_tool_active()));
        super::super::key(cx, window, "c");
        assert!(
            cx.update(|cx| video.read(cx).unwrap().parity_cut_tool_active()),
            "C must activate the cut control after a background click"
        );
        super::super::key(cx, window, "c");
        assert!(!cx.update(|cx| video.read(cx).unwrap().parity_cut_tool_active()));
    }
    for tab in SidebarTab::ALL {
        cx.update(|cx| {
            video
                .update(cx, |editor, _, cx| editor.activate_tab(tab, cx))
                .unwrap();
        });
        cx.run_until_parked();
        cx.advance_clock(std::time::Duration::from_secs(1));
        settle(cx, window);
        let saved = model::load_state(&project);
        assert!(saved.ui.sidebar_open);
        assert_eq!(saved.ui.sidebar_tab, tab.id());
        capture(cx, window, output, &format!("video-loaded-{}", tab.id()));
    }
    if cfg!(target_os = "macos") && height == 520. {
        let bounds = |cx: &mut HeadlessAppContext, index| {
            cx.update(|cx| {
                video
                    .read(cx)
                    .unwrap()
                    .parity_export_field_bounds(index)
                    .unwrap()
            })
        };
        let footer = super::super::measured("video-export-panel", 1);
        let before = bounds(cx, 4);
        assert!(
            before.bottom() > footer.top(),
            "frame rate should start below the fold"
        );
        let quality = bounds(cx, 3);
        click(
            cx,
            window,
            f32::from(quality.center().x),
            f32::from(quality.bottom() - px(14.)),
        );
        super::super::key(cx, window, "escape");
        let quality_focus = cx
            .update_window(window, |_, window, cx| window.focused(cx))
            .unwrap()
            .expect("Compression should be focused");
        super::super::key(cx, window, "tab");
        settle(cx, window);
        let rate_focus = cx
            .update_window(window, |_, window, cx| window.focused(cx))
            .unwrap()
            .expect("Frame Rate should receive focus");
        assert_ne!(rate_focus, quality_focus);
        let after = bounds(cx, 4);
        assert!(
            after.bottom() <= footer.top(),
            "tab left Frame Rate behind the footer: {after:?}"
        );
        assert_eq!(super::super::measured("video-export-panel", 1), footer);
        capture(cx, window, output, "video-export-frame-rate-focused");
    }
    let button = super::super::measured("video-export-start", 0);
    let viewport = cx
        .update_window(window, |_, window, _| window.viewport_size())
        .unwrap();
    assert!(button.size.width > px(0.) && button.size.height > px(0.));
    assert!(button.left() >= px(0.) && button.right() <= viewport.width);
    assert!(button.top() >= px(0.) && button.bottom() <= viewport.height);
    cx.update(|cx| {
        video
            .update(cx, |editor, _, cx| {
                editor.begin_export_for_parity(cx);
                editor.cancel_export(cx);
            })
            .unwrap();
    });
    settle(cx, window);
    capture(cx, window, output, "video-loaded-export-canceling");
    let footer = super::super::measured("video-export-panel", 1);
    let status = super::super::measured("video-export-canceling", 0);
    assert!(status.left() >= footer.left() && status.right() <= footer.right());
    assert!(status.top() >= footer.top() && status.bottom() <= footer.bottom());
    let viewport = cx
        .update_window(window, |_, window, _| window.viewport_size())
        .unwrap();
    assert!(footer.left() >= px(0.) && footer.right() <= viewport.width);
    assert!(footer.top() >= px(0.) && footer.bottom() <= viewport.height);
    cx.update(|cx| registry::close(WindowKind::VideoEditor, cx));
}
