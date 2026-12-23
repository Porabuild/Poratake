use super::*;

#[test]
fn failed_start_removes_only_empty_projects_after_definite_rejection() {
    let root = tempfile::tempdir().unwrap();
    let rejection = anyhow::Error::new(crate::daemon::DaemonRpcError {
        code: "START_FAILED".into(),
        message: "rejected".into(),
    })
    .context("start failed");
    let empty = root.path().join("empty.poratake");
    std::fs::create_dir(&empty).unwrap();
    assert!(remove_empty_failed_start_project(&empty, &rejection));
    assert!(!empty.exists());

    let partial = root.path().join("partial.poratake");
    std::fs::create_dir(&partial).unwrap();
    std::fs::write(partial.join("recording.mov"), b"partial").unwrap();
    assert!(!remove_empty_failed_start_project(&partial, &rejection));
    assert_eq!(
        std::fs::read(partial.join("recording.mov")).unwrap(),
        b"partial"
    );

    let uncertain = root.path().join("uncertain.poratake");
    std::fs::create_dir(&uncertain).unwrap();
    let timeout = anyhow::anyhow!("Request timeout: screen-recorder.start");
    assert!(!remove_empty_failed_start_project(&uncertain, &timeout));
    let disconnected = anyhow::Error::new(crate::daemon::DaemonRpcError {
        code: "DAEMON_UNAVAILABLE".into(),
        message: "Daemon exited".into(),
    });
    assert!(!remove_empty_failed_start_project(
        &uncertain,
        &disconnected
    ));
    assert!(uncertain.is_dir());
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn only_a_destroyed_window_closes_the_failed_start_toolbar(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));
    for (code, stays_open) in [
        ("CONFIGURATION_ERROR", true),
        (RECORDING_TARGET_CLOSED, false),
    ] {
        let project = directory.path().join(format!("{code}.poratake"));
        std::fs::create_dir(&project).unwrap();
        cx.update(|cx| {
            RecordingControl::open(
                cx,
                RecordingTarget::Window,
                ScreenRect {
                    x: 100,
                    y: 100,
                    width: 400,
                    height: 250,
                },
                None,
                Some(7),
                Some("Generated window".into()),
                PreferenceScope::Global,
            );
            registry::handle(RegistryKind::RecordingControl, cx)
                .unwrap()
                .downcast::<RecordingControl>()
                .unwrap()
                .update(cx, |toolbar, window, cx| {
                    let error = crate::daemon::DaemonRpcError {
                        code: code.into(),
                        message: "Target unavailable".into(),
                    };
                    toolbar.start_failed(&project, anyhow::Error::new(error), window, cx);
                })
                .unwrap();
            assert_eq!(
                registry::handle(RegistryKind::RecordingControl, cx).is_some(),
                stays_open
            );
            assert_eq!(RecordingControl::cancel_pre_recording(cx), stays_open);
        });
        assert!(!project.exists());
    }
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn target_closure_cancels_only_the_matching_pre_recording_countdown(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    config.update(|config| config.recording.start_delay = 5.);
    cx.update(|cx| {
        crate::state::set_test_state(cx, config);
        RecordingControl::open(
            cx,
            RecordingTarget::Window,
            ScreenRect {
                x: 100,
                y: 100,
                width: 400,
                height: 250,
            },
            None,
            Some(7),
            Some("Generated window".into()),
            PreferenceScope::Global,
        );
        let toolbar = registry::handle(RegistryKind::RecordingControl, cx)
            .unwrap()
            .downcast::<RecordingControl>()
            .unwrap();
        toolbar
            .update(cx, |toolbar, window, cx| {
                toolbar.start(window, cx);
                assert!(toolbar.countdown_active);
                toolbar.mode = Mode::Recording;
            })
            .unwrap();
        assert!(!RecordingControl::window_target_closed(7, cx));
        toolbar
            .update(cx, |toolbar, _, _| toolbar.mode = Mode::PreRecording)
            .unwrap();
        assert!(!RecordingControl::window_target_closed(8, cx));
        assert!(RecordingControl::window_target_closed(7, cx));
        assert!(registry::handle(RegistryKind::RecordingControl, cx).is_none());
    });
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();
    assert_eq!(recorder::state(), recorder::RecorderState::Idle);
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn unfocused_recording_tooltip_clears_on_exit_and_returns_on_reentry(
    cx: &mut gpui::TestAppContext,
) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.recording.system_audio = false;
        settings.recording.mic_enabled = false;
        settings.recording.camera.enabled = false;
    });
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            ScreenRect {
                x: 0,
                y: 0,
                width: 640,
                height: 360,
            },
            None,
            None,
            None,
            PreferenceScope::Global,
        );
    });
    let control = cx
        .update(|cx| registry::handle(RegistryKind::RecordingControl, cx))
        .unwrap()
        .downcast::<RecordingControl>()
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(control.into(), cx);
    visual.settle();
    let width = visual.update(|window, _| window.bounds().size.width.as_f32());
    let mut start = None;
    let mut close = None;
    let mut system_sound = None;
    for x in (0..width.ceil() as usize).step_by(2) {
        let point = gpui::point(px(x as f32), px(26.));
        visual.simulate_mouse_move(point, None, gpui::Modifiers::none());
        visual.settle();
        match crate::windows::scroll_capture::test_native_tooltip().as_deref() {
            Some("Start recording") => start = Some(point),
            Some("Close") => close = Some(point),
            Some("Turn system sounds on") => system_sound = Some(point),
            _ => {}
        }
    }
    let start = start.expect("start control must be hit-testable");
    let close = close.expect("close control must be hit-testable");
    for (point, expected) in [(start, "Start recording"), (close, "Close")] {
        visual.simulate_mouse_move(point, None, gpui::Modifiers::none());
        visual.settle();
        assert_eq!(
            crate::windows::scroll_capture::test_native_tooltip().as_deref(),
            Some(expected)
        );
        visual.simulate_event(gpui::MouseExitEvent {
            position: gpui::point(px(width + 1.), px(26.)),
            pressed_button: None,
            modifiers: gpui::Modifiers::none(),
        });
        visual.settle();
        assert_eq!(crate::windows::scroll_capture::test_native_tooltip(), None);
        visual.simulate_mouse_move(point, None, gpui::Modifiers::none());
        visual.settle();
        assert_eq!(
            crate::windows::scroll_capture::test_native_tooltip().as_deref(),
            Some(expected)
        );
    }
    let system_sound = system_sound.expect("system sound control must be hit-testable");
    for enabled in [true, false] {
        visual.simulate_click(system_sound, gpui::Modifiers::none());
        visual.settle();
        assert_eq!(
            control
                .update(&mut visual, |view, _, _| view.system_audio)
                .unwrap(),
            enabled
        );
    }
}

#[cfg(windows)]
#[herogpui::test]
fn recording_tooltip_timer_requests_show_and_dismisses_on_leave_or_key(
    cx: &mut gpui::TestAppContext,
) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json"))
            .expect("load config"),
    );
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            ScreenRect {
                x: 0,
                y: 0,
                width: 640,
                height: 360,
            },
            None,
            None,
            None,
            PreferenceScope::Global,
        );
    });
    let control = cx
        .update(|cx| registry::handle(RegistryKind::RecordingControl, cx))
        .unwrap()
        .downcast::<RecordingControl>()
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(control.into(), cx);
    visual.settle();
    let microphone_point = visual.expect("microphone-tooltip-trigger").center();

    crate::system::native_tooltip::take_test_requests();
    visual.simulate_mouse_move(microphone_point, None, gpui::Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(149));
    cx.run_until_parked();
    assert!(crate::system::native_tooltip::take_test_requests().is_empty());

    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert_eq!(
        crate::system::native_tooltip::take_test_requests(),
        [crate::system::native_tooltip::TooltipRequest::Show(
            "recording-control",
            "Select microphone".into(),
        )]
    );
    cx.simulate_keystrokes(control.into(), "escape");
    cx.run_until_parked();
    assert_eq!(
        crate::system::native_tooltip::take_test_requests(),
        [crate::system::native_tooltip::TooltipRequest::Hide(
            "recording-control"
        )]
    );

    visual.simulate_mouse_move(gpui::point(px(0.0), px(0.0)), None, gpui::Modifiers::none());
    visual.settle();
    visual.simulate_mouse_move(microphone_point, None, gpui::Modifiers::none());
    visual.settle();
    visual.simulate_mouse_move(gpui::point(px(0.0), px(0.0)), None, gpui::Modifiers::none());
    visual.settle();
    crate::system::native_tooltip::take_test_requests();
    cx.executor().advance_clock(Duration::from_millis(150));
    cx.run_until_parked();
    assert!(crate::system::native_tooltip::take_test_requests().is_empty());

    for label in [
        "Start recording",
        "Select camera",
        "Select microphone",
        "Turn system sounds off",
        "Video settings",
        "Close",
        "Start recording",
    ] {
        visual.press("tab");
        for _ in 0..3 {
            visual.settle();
        }
        let tooltip = control
            .update(&mut visual, |control, _, _| {
                control.tooltip_presenter.active_content()
            })
            .unwrap();
        assert_eq!(tooltip.as_deref(), Some(label));
    }
}

#[cfg(any(target_os = "linux", windows))]
#[herogpui::test]
fn recording_target_title_tooltip_uses_measured_chip_bounds(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let target_name = "Browser — an exceptionally long recording target name that must remain accessible when its visible label is truncated";
    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json"))
            .expect("load config"),
    );
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
        RecordingControl::open(
            cx,
            RecordingTarget::Window,
            ScreenRect {
                x: 0,
                y: 0,
                width: 640,
                height: 360,
            },
            None,
            Some(1),
            Some(target_name.into()),
            PreferenceScope::Global,
        );
    });
    let control = cx
        .update(|cx| registry::handle(RegistryKind::RecordingControl, cx))
        .unwrap()
        .downcast::<RecordingControl>()
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(control.into(), cx);
    visual.settle();
    let window_size = visual.update(|window, _| window.bounds().size);
    let target_chip = visual.expect("recording-target-label");
    let target_center = target_chip.center();
    #[cfg(target_os = "linux")]
    let tooltip_geometry = |visual: &mut gpui::VisualTestContext| {
        visual.update(|window, cx| {
            let scale = window.scale_factor();
            let background =
                gpui::Background::from(crate::theme::vars::active_theme(cx).popover_surface);
            let tooltips = window
                .painted_quads()
                .into_iter()
                .filter(|quad| {
                    quad.background == background
                        && (31.0..=50.0)
                            .contains(&(quad.bounds.size.height.as_f32() / scale))
                        && quad.bounds.size.width.as_f32() / scale > 35.0
                })
                .collect::<Vec<_>>();
            let tooltip = tooltips.first().unwrap_or_else(|| {
                panic!(
                    "target-title tooltip must be painted after hovering {target_chip:?} at {target_center:?}"
                )
            });
            (
                tooltip.bounds,
                tooltip.content_mask.bounds,
                window.viewport_size(),
                scale,
                tooltips.len(),
            )
        })
    };
    visual.simulate_mouse_move(target_center, None, gpui::Modifiers::none());
    #[cfg(target_os = "linux")]
    visual.executor().advance_clock(Duration::from_millis(300));
    #[cfg(windows)]
    {
        cx.executor().advance_clock(Duration::from_millis(150));
        cx.run_until_parked();
        let tooltip = control
            .update(cx, |this, _, _| {
                this.tooltip_presenter
                    .active_content()
                    .map(|text| text.to_string())
            })
            .unwrap();
        assert_eq!(
            tooltip.as_deref(),
            Some(target_name),
            "pointer at {target_center:?} missed target chip {target_chip:?}"
        );
    }
    visual.settle();
    #[cfg(target_os = "linux")]
    {
        let (tooltip, mask, viewport, scale, tooltip_count) = tooltip_geometry(&mut visual);
        assert_eq!(tooltip_count, 1, "only the target-title tooltip is open");
        assert_eq!(tooltip.size.height.as_f32() / scale, 48.0);
        assert!(
            tooltip.left().as_f32() >= f32::from(target_chip.right()) * scale
                && tooltip.top().as_f32() >= 0.0
                && tooltip.right().as_f32() <= f32::from(viewport.width) * scale
                && tooltip.bottom().as_f32() <= f32::from(viewport.height) * scale
                && mask.left().as_f32() <= tooltip.left().as_f32()
                && mask.top().as_f32() <= tooltip.top().as_f32()
                && mask.right().as_f32() >= tooltip.right().as_f32()
                && mask.bottom().as_f32() >= tooltip.bottom().as_f32(),
            "long target-title tooltip is clipped: {tooltip:?}, mask {mask:?}"
        );
    }
    visual.simulate_mouse_move(
        gpui::point(px(-100.0), px(-100.0)),
        None,
        gpui::Modifiers::none(),
    );
    #[cfg(target_os = "linux")]
    {
        use herogpui::theme::ActiveTheme as _;

        let close_delay = visual.update(|_, cx| cx.layout().tooltip_close_delay_ms);
        visual
            .executor()
            .advance_clock(Duration::from_millis(close_delay + 1));
    }
    visual.settle();
    visual.press(if cfg!(windows) { "tab" } else { "tab tab" });
    assert!(visual.update(|window, cx| {
        window.focused(cx).is_some() && herogpui::extend::focus_visible(cx)
    }));
    #[cfg(windows)]
    assert_eq!(
        control
            .update(cx, |this, _, _| this.tooltip_presenter.active_content())
            .unwrap()
            .as_deref(),
        Some(target_name),
    );
    #[cfg(target_os = "linux")]
    {
        let (tooltip, mask, viewport, scale, tooltip_count) = tooltip_geometry(&mut visual);
        assert_eq!(
            tooltip_count, 1,
            "keyboard focus opens the target-title tooltip"
        );
        assert_eq!(tooltip.size.height.as_f32() / scale, 48.0);
        assert!(tooltip.size.width.as_f32() / scale > f32::from(target_chip.size.width));
        assert!(
            tooltip.left().as_f32() >= f32::from(target_chip.right()) * scale
                && tooltip.top().as_f32() >= 0.0
                && tooltip.right().as_f32() <= f32::from(viewport.width) * scale
                && tooltip.bottom().as_f32() <= f32::from(viewport.height) * scale
                && mask.left().as_f32() <= tooltip.left().as_f32()
                && mask.top().as_f32() <= tooltip.top().as_f32()
                && mask.right().as_f32() >= tooltip.right().as_f32()
                && mask.bottom().as_f32() >= tooltip.bottom().as_f32(),
            "keyboard target-title tooltip is clipped: {tooltip:?}, mask {mask:?}"
        );
    }
    assert_eq!(visual.update(|window, _| window.bounds().size), window_size);
}

#[cfg(any(target_os = "linux", windows))]
#[herogpui::test]
fn recording_target_tooltip_preserves_unbroken_and_unicode_titles_at_each_scale(
    cx: &mut gpui::TestAppContext,
) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json"))
            .expect("load config"),
    );
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
        RecordingControl::open(
            cx,
            RecordingTarget::Window,
            ScreenRect {
                x: 0,
                y: 0,
                width: 640,
                height: 360,
            },
            None,
            Some(1),
            Some("Initial title".into()),
            PreferenceScope::Global,
        );
    });
    let window_handle = cx
        .update(|cx| registry::handle(RegistryKind::RecordingControl, cx))
        .unwrap();
    let control = window_handle.downcast::<RecordingControl>().unwrap();
    let mut visual = gpui::VisualTestContext::from_window(window_handle, cx);
    visual.settle();
    let unbroken = "A".repeat(160);
    let unicode = "Cafe\u{0301} 👩‍💻 — recording window title 👨‍👩‍👧‍👦".to_owned();
    for (title, scale) in [
        (unbroken.clone(), 1.0),
        (unbroken, 2.0),
        (unicode.clone(), 1.0),
        (unicode, 2.0),
    ] {
        cx.update(|cx| {
            RecordingControl::open(
                cx,
                RecordingTarget::Window,
                ScreenRect {
                    x: 0,
                    y: 0,
                    width: 640,
                    height: 360,
                },
                None,
                Some(1),
                Some(title.clone()),
                PreferenceScope::Global,
            );
        });
        visual.simulate_scale_factor_change(scale);
        visual.settle();
        control
            .update(cx, |this, window, cx| window.focus(&this.focus_handle, cx))
            .unwrap();
        visual.settle();
        visual.simulate_mouse_move(
            gpui::point(px(-100.0), px(-100.0)),
            None,
            gpui::Modifiers::none(),
        );
        visual.settle();
        visual.press(if cfg!(windows) { "tab" } else { "tab tab" });

        #[cfg(windows)]
        assert_eq!(
            control
                .update(cx, |this, _, _| this.tooltip_presenter.active_content())
                .unwrap()
                .as_deref(),
            Some(title.as_str()),
        );
        #[cfg(target_os = "linux")]
        {
            let target_chip = visual.expect("recording-target-label");
            let (tip, mask, viewport, actual_scale, count) = visual.update(|window, cx| {
                let background =
                    gpui::Background::from(crate::theme::vars::active_theme(cx).popover_surface);
                let tips = window
                    .painted_quads()
                    .into_iter()
                    .filter(|quad| {
                        quad.background == background
                            && (31.0..=50.0).contains(&(quad.bounds.size.height.as_f32() / scale))
                            && quad.bounds.size.width.as_f32() / scale > 35.0
                    })
                    .collect::<Vec<_>>();
                let tip = tips.first().expect("target tooltip must be painted");
                (
                    tip.bounds,
                    tip.content_mask.bounds,
                    window.viewport_size(),
                    window.scale_factor(),
                    tips.len(),
                )
            });
            assert_eq!(actual_scale, scale);
            assert_eq!(count, 1, "only the target title tooltip is open");
            assert_eq!(tip.size.height.as_f32() / scale, 48.0);
            assert!(
                tip.left().as_f32() >= f32::from(target_chip.right()) * scale
                    && tip.top().as_f32() >= 0.0
                    && tip.right().as_f32() <= f32::from(viewport.width) * scale
                    && tip.bottom().as_f32() <= f32::from(viewport.height) * scale
                    && mask.left().as_f32() <= tip.left().as_f32()
                    && mask.top().as_f32() <= tip.top().as_f32()
                    && mask.right().as_f32() >= tip.right().as_f32()
                    && mask.bottom().as_f32() >= tip.bottom().as_f32(),
                "target tooltip is clipped at {scale}x for title {title:?}: {tip:?}, mask {mask:?}"
            );
        }
        assert_eq!(
            control
                .update(cx, |this, _, _| this
                    .target_name
                    .as_ref()
                    .unwrap()
                    .to_string())
                .unwrap(),
            title,
            "the input title must remain unchanged"
        );
    }
}

#[herogpui::test]
fn recording_countdown_displays_remaining_seconds(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    config.update(|config| config.recording.start_delay = 5.);
    let toolbar = cx.update(|cx| {
        crate::state::set_test_state(cx, config);
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            ScreenRect {
                x: 0,
                y: 0,
                width: 640,
                height: 360,
            },
            None,
            None,
            None,
            PreferenceScope::Global,
        );
        let toolbar = registry::handle(RegistryKind::RecordingControl, cx)
            .unwrap()
            .downcast::<RecordingControl>()
            .unwrap();
        toolbar
            .update(cx, |control, window, cx| control.start(window, cx))
            .unwrap();
        toolbar
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(2_250));
    cx.run_until_parked();
    let remaining = |cx: &mut gpui::TestAppContext| {
        toolbar
            .update(cx, |control, _, _| control.countdown_remaining)
            .unwrap()
    };
    assert_eq!(remaining(cx), Some(3));
    cx.executor().advance_clock(Duration::from_millis(750));
    cx.run_until_parked();
    assert_eq!(remaining(cx), Some(2));
    cx.update(|cx| {
        assert!(RecordingControl::cancel_pre_recording(cx));
    });
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn replacing_a_pre_recording_target_preserves_the_toolbar_and_cancels_the_countdown(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|config| config.recording.start_delay = 1.);
    let rect = ScreenRect {
        x: 100,
        y: 200,
        width: 640,
        height: 360,
    };
    let original = cx.update(|cx| {
        crate::state::set_test_state(cx, config);
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            rect,
            None,
            None,
            None,
            PreferenceScope::Global,
        );
        let toolbar = registry::handle(RegistryKind::RecordingControl, cx).unwrap();
        toolbar
            .downcast::<RecordingControl>()
            .unwrap()
            .update(cx, |control, window, cx| {
                control.microphone = true;
                control.start(window, cx);
                assert!(control.countdown_active);
            })
            .unwrap();
        toolbar
    });
    cx.update(|cx| {
        RecordingControl::open(
            cx,
            RecordingTarget::Window,
            rect,
            None,
            Some(7),
            Some("Generated window".into()),
            PreferenceScope::Global,
        );
        assert_eq!(
            registry::handle(RegistryKind::RecordingControl, cx),
            Some(original)
        );
        original
            .downcast::<RecordingControl>()
            .unwrap()
            .update(cx, |control, _, _| {
                assert_eq!(control.window_id, Some(7));
                assert!(control.microphone && !control.countdown_active);
                assert_eq!(control.countdown_remaining, None);
            })
            .unwrap();
    });
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(recorder::state(), recorder::RecorderState::Idle);
}

#[herogpui::test]
fn pre_recording_preferences_follow_the_entry_scope(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json"))
            .expect("load config"),
    );
    config.update(|config| {
        config.recording.system_audio = false;
        config.recording.mic_enabled = true;
        config.all_in_one.recording.system_audio = true;
        config.all_in_one.recording.mic_enabled = false;
    });
    cx.update(|cx| {
        crate::state::set_test_state(cx, config.clone());
        let rect = ScreenRect {
            x: 0,
            y: 0,
            width: 640,
            height: 360,
        };
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            rect,
            None,
            None,
            None,
            PreferenceScope::Global,
        );
        let global = registry::handle(RegistryKind::RecordingControl, cx)
            .unwrap()
            .downcast::<RecordingControl>()
            .unwrap();
        global
            .update(cx, |control, _, cx| {
                assert!(!control.system_audio);
                assert!(control.microphone);
                assert!(control.set_system_audio(true, cx));
                assert!(control.set_microphone(false, control.selected_mic_id.clone(), cx));
            })
            .unwrap();
        assert!(config.get().recording.system_audio);
        assert!(!config.get().recording.mic_enabled);

        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            rect,
            None,
            None,
            None,
            PreferenceScope::AllInOne,
        );
        let all_in_one = registry::handle(RegistryKind::RecordingControl, cx)
            .unwrap()
            .downcast::<RecordingControl>()
            .unwrap();
        all_in_one
            .update(cx, |control, _, cx| {
                assert_eq!(control.preference_scope, PreferenceScope::AllInOne);
                assert!(control.system_audio);
                assert!(!control.microphone);
                assert!(control.set_system_audio(false, cx));
            })
            .unwrap();
        assert!(config.get().recording.system_audio);
        assert!(!config.get().all_in_one.recording.system_audio);

        config.update(|config| {
            config.all_in_one.remember_choices = false;
            config.all_in_one.recording.mic_enabled = true;
            config.all_in_one.recording.camera_enabled = true;
        });
        all_in_one
            .update(cx, |control, _, cx| {
                assert!(control.set_system_audio(true, cx));
                control.mode = Mode::Recording;
                control
                    .persist_pre_recording_preference(RecordingPreference::Microphone(false), cx);
                control.persist_pre_recording_preference(RecordingPreference::Camera(false), cx);
                control.mode = Mode::PreRecording;
            })
            .unwrap();
        assert!(!config.get().all_in_one.recording.system_audio);
        assert!(config.get().all_in_one.recording.mic_enabled);
        assert!(config.get().all_in_one.recording.camera_enabled);

        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            rect,
            None,
            None,
            None,
            PreferenceScope::AllInOne,
        );
        all_in_one
            .update(cx, |control, _, _| assert!(control.system_audio))
            .unwrap();
        registry::close(RegistryKind::RecordingControl, cx);
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            rect,
            None,
            None,
            None,
            PreferenceScope::AllInOne,
        );
        let reopened = registry::handle(RegistryKind::RecordingControl, cx)
            .unwrap()
            .downcast::<RecordingControl>()
            .unwrap();
        reopened
            .update(cx, |control, _, _| {
                assert!(control.system_audio);
                assert!(!control.microphone);
                assert!(!control.camera);
            })
            .unwrap();
        registry::close(RegistryKind::RecordingControl, cx);
    });
}

#[herogpui::test]
fn the_camera_cannot_join_a_direct_recording(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            ScreenRect {
                x: 0,
                y: 0,
                width: 640,
                height: 360,
            },
            None,
            None,
            None,
            PreferenceScope::Global,
        );
        let control = registry::handle(RegistryKind::RecordingControl, cx)
            .unwrap()
            .downcast::<RecordingControl>()
            .unwrap();
        control
            .update(cx, |control, _, cx| {
                control.mode = Mode::Recording;
                control.project = Some(dir.path().join("Recording.mp4"));
                assert!(control.is_direct_recording());
                assert!(!control.set_camera(true, cx));
                assert!(!control.camera);

                control.project = Some(dir.path().join("Recording.poratake"));
                assert!(!control.is_direct_recording());
                control.mode = Mode::PreRecording;
            })
            .unwrap();
        registry::close(RegistryKind::RecordingControl, cx);
    });
}

#[test]
fn camera_bubble_sits_in_the_recording_area_bottom_right() {
    assert_eq!(
        camera_preview_position(ScreenRect {
            x: 100,
            y: 50,
            width: 1920,
            height: 1080,
        }),
        (100 + 1920 - 270 - 32, 50 + 1080 - 270 - 32)
    );
    assert_eq!(
        camera_preview_position(ScreenRect {
            x: 0,
            y: 0,
            width: 100,
            height: 100,
        }),
        (0, 0)
    );
}

#[test]
fn display_recording_requires_a_native_control_window_id() {
    assert_eq!(
        recording_control_exclusion_ids(Some(41), false),
        Ok(vec![41])
    );
    assert_eq!(
        recording_control_exclusion_ids(None, false),
        Err("Could not protect the recording controls from capture")
    );
    assert_eq!(recording_control_exclusion_ids(None, true), Ok(Vec::new()));
}

#[test]
fn generated_recording_leaves_camera_segments_uninitialized_for_sidecar_mapping() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("Generated.poratake");
    std::fs::create_dir(&project).unwrap();
    let state = crate::windows::video_editor::model::VideoEditorState {
        source_duration: Some(2.0),
        segments: vec![crate::windows::video_editor::model::Segment::spanning(2.0)],
        ..Default::default()
    };
    std::fs::write(
        crate::video::project::camera_meta_path(&project),
        r#"{"duration":2.0,"visibleRanges":[{"start":0.25,"end":1.25}]}"#,
    )
    .unwrap();

    save_initial_recording_state(&project, &state);

    let (loaded, camera_segments_were_saved) =
        crate::windows::video_editor::model::load_state_with_camera_segments_presence(&project);
    assert!(!camera_segments_were_saved);
    let meta = crate::video::sidecars::load_camera_meta(&project).unwrap();
    let camera_segments = crate::video::sidecars::map_visible_ranges_to_segments(
        meta.visible_ranges.as_deref(),
        &loaded.segments,
        crate::windows::video_editor::model::total_duration(
            &loaded.segments,
            loaded.source_duration.unwrap(),
        ),
    );
    assert_eq!(
        camera_segments,
        [crate::windows::video_editor::model::CameraSegment {
            id: "camera-0-0".into(),
            start_time: 0.25,
            end_time: 1.25,
        }]
    );
}

#[test]
fn bar_width_follows_mode_and_target_label() {
    assert_eq!(chrome::recording_control_width(false, false), 236.0);
    assert_eq!(chrome::recording_control_width(true, false), 400.0);
    assert_eq!(chrome::recording_control_width(false, true), 376.0);
    assert_eq!(chrome::recording_control_width(true, true), 540.0);
    assert_eq!(
        chrome::OVERLAY_BAR_HEIGHT,
        chrome::OVERLAY_BORDER_WIDTH * 2.0
            + chrome::OVERLAY_SURFACE_PADDING * 2.0
            + chrome::OVERLAY_BUTTON_SIZE
    );
    assert_ne!(chrome::OVERLAY_BAR_HEIGHT, chrome::RECORDING_WINDOW_HEIGHT);
    let (x, y) = chrome::recording_bar_origin(0.0, 10.0, 1920.0, 236.0);
    assert_eq!(y, 10.0 + chrome::OVERLAY_TOOLBAR_TOP);
    assert_eq!(x, ((1920.0_f32 - 236.0) / 2.0).round());
}

#[test]
fn escape_only_cancels_before_recording_starts() {
    assert!(can_cancel_with_escape(Mode::PreRecording));
    assert!(!can_cancel_with_escape(Mode::Recording));
}

#[test]
fn recording_target_selection_uses_each_displays_capture_scale() {
    let first = capture_display_geometry(
        Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(1920.0), px(1080.0)),
        },
        1.0,
    );
    let second = capture_display_geometry(
        Bounds {
            origin: point(px(1920.0), px(0.0)),
            size: size(px(1280.0), px(720.0)),
        },
        1.5,
    );
    let displays = [first, second];
    let scale = crate::capture::overlay::capture_coordinate_scale(1.5);

    assert_eq!(first, (0.0, 0.0, 1920.0, 1080.0));
    assert_eq!(second, (1920.0 * scale, 0.0, 1280.0 * scale, 720.0 * scale));
    assert_eq!(
        display_matching_rect(
            &displays,
            ScreenRect {
                x: (1920. * scale) as i32,
                y: 100,
                width: 1000,
                height: 500
            }
        ),
        Some(1)
    );
}

#[test]
fn recording_controls_use_the_largest_display_intersection() {
    let displays = [(0.0, 0.0, 1000.0, 1000.0), (1000.0, 300.0, 1000.0, 300.0)];
    let spanning = ScreenRect {
        x: 700,
        y: 100,
        width: 800,
        height: 800,
    };
    assert_eq!(display_matching_rect(&displays, spanning), Some(0));

    let separated = [(0.0, 0.0, 800.0, 800.0), (1000.0, 0.0, 800.0, 800.0)];
    assert_eq!(
        display_matching_rect(
            &separated,
            ScreenRect {
                x: 700,
                y: 0,
                width: 500,
                height: 200
            }
        ),
        Some(1)
    );
    assert_eq!(
        display_matching_rect(
            &separated,
            ScreenRect {
                x: 700,
                y: 0,
                width: 400,
                height: 200
            }
        ),
        Some(0)
    );

    let negative_origins = [(-1600.0, -200.0, 1600.0, 900.0), (0.0, 0.0, 1920.0, 1080.0)];
    assert_eq!(
        display_matching_rect(
            &negative_origins,
            ScreenRect {
                x: -200,
                y: 100,
                width: 800,
                height: 400
            }
        ),
        Some(1)
    );
    assert_eq!(
        display_matching_rect(
            &displays,
            ScreenRect {
                x: 1900,
                y: 700,
                width: 200,
                height: 200
            }
        ),
        Some(0)
    );
    assert_eq!(display_matching_rect(&[], spanning), None);
}

#[test]
fn recording_window_fits_the_bar_and_expands_for_menus() {
    assert_eq!(
        control_window_metrics(236.0, ExpandedPanel::None, false, false),
        if cfg!(target_os = "macos") {
            (236.0, 0.0, 44.0)
        } else {
            (332.0, 48.0, 52.0)
        }
    );
    assert_eq!(
        control_window_metrics(236.0, ExpandedPanel::None, true, false),
        (332.0, 48.0, 148.0)
    );
    assert_eq!(
        control_window_metrics(540.0, ExpandedPanel::None, false, false),
        if cfg!(target_os = "macos") {
            (540.0, 0.0, 44.0)
        } else {
            (572.0, 16.0, 52.0)
        }
    );
    assert_eq!(
        control_window_metrics(236.0, ExpandedPanel::DeviceMenu, false, false),
        (332.0, 48.0, 300.0)
    );
    assert_eq!(
        control_window_metrics(400.0, ExpandedPanel::DeviceMenu, false, false),
        (432.0, 16.0, 300.0)
    );
    let (settings_w, _, settings_h) =
        control_window_metrics(270.0, ExpandedPanel::VideoSettings, false, false);
    assert!(settings_w >= video_settings::MODAL_WIDTH + chrome::RECORDING_WINDOW_GUTTER * 2.0);
    assert!(settings_h >= video_settings::MODAL_WINDOW_HEIGHT);
    assert_eq!(
        (chrome::OVERLAY_TARGET_TRIGGER_WIDTH - DEVICE_DROPDOWN_WIDTH) / 2.0,
        -104.0
    );
    assert_eq!(
        control_window_metrics(236.0, ExpandedPanel::None, false, true),
        (332.0, 48.0, 52.0)
    );
}

#[herogpui::test]
fn microphone_menu_matches_electron_rows(cx: &mut gpui::TestAppContext) {
    let control = cx.update(|cx| {
        cx.new(|cx| RecordingControl {
            mode: Mode::PreRecording,
            preference_scope: PreferenceScope::Global,
            target: RecordingTarget::Area,
            target_name: None,
            rect: ScreenRect {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            },
            display_id: None,
            window_id: None,
            project: None,
            system_audio: true,
            #[cfg(target_os = "macos")]
            system_audio_pending: false,
            #[cfg(target_os = "macos")]
            microphone_pending: false,
            #[cfg(target_os = "macos")]
            camera_pending: false,
            #[cfg(target_os = "macos")]
            pause_pending: false,
            #[cfg(target_os = "macos")]
            camera_protection_pending: false,
            microphone: true,
            camera: false,
            camera_locked: false,
            camera_preview_visible: false,
            camera_preview_position: Arc::default(),
            camera_preview_subscription: None,
            selected_mic_id: Some("mic-1".into()),
            selected_camera_id: None,
            selected_ios_id: None,
            selected_ios_name: None,
            ios_devices: Vec::new(),
            devices: crate::system::devices::MediaDeviceLists {
                microphones: vec![crate::system::devices::MediaDevice {
                    id: "mic-1".into(),
                    label: "Built-in microphone".into(),
                }],
                cameras: Vec::new(),
                default_microphone_id: Some("mic-1".into()),
                default_camera_id: None,
            },
            device_request: 0,
            pending_device_menu: None,
            video_settings_open: false,
            capabilities_subscription: None,
            menu: MenuHandle::new(),
            bounds_subscription: None,
            #[cfg(any(target_os = "macos", windows))]
            activation_subscription: None,
            started_at: None,
            paused_at: None,
            paused_total: Duration::ZERO,
            elapsed: 0,
            countdown_generation: 0,
            countdown_active: false,
            countdown_remaining: None,
            measured_width: None,
            focus_handle: cx.focus_handle(),
            recorder_error_subscription: None,
            recorder_terminal_error: None,
            stop_previous_state: None,
            stop_target_closed: false,
            start_target_closed: false,
            start_stop_requested: None,
            recording_error_generation: 0,
            #[cfg(target_os = "macos")]
            pointer_inside: false,
            tooltip_presenter: crate::ui::tooltip::NativeTooltipPresenter::new("recording-control"),
        })
    });
    let weak = control.downgrade();
    let entries = control.read_with(cx, |control, _| {
        control.device_menu_entries(crate::system::devices::DeviceKind::Microphone, weak)
    });
    let [MenuEntry::Item(toggle), MenuEntry::Separator, MenuEntry::Item(default), MenuEntry::Item(device)] =
        entries.as_slice()
    else {
        panic!("unexpected microphone menu layout");
    };

    assert_eq!(toggle.label.as_ref(), "Microphone");
    assert!(toggle.trailing_check);
    assert_eq!(
        default.label.as_ref(),
        "System Default (Built-in microphone)"
    );
    assert!(!default.trailing_check);
    assert_eq!(device.label.as_ref(), "Built-in microphone");
    assert!(device.trailing_check);
}

#[test]
fn device_refresh_updates_only_the_requested_kind() {
    let mut devices = crate::system::devices::MediaDeviceLists {
        microphones: Vec::new(),
        cameras: vec![crate::system::devices::MediaDevice {
            id: "camera-1".into(),
            label: "Camera".into(),
        }],
        default_microphone_id: None,
        default_camera_id: Some("camera-1".into()),
    };
    let listed = crate::system::devices::MediaDeviceLists {
        microphones: vec![crate::system::devices::MediaDevice {
            id: "mic-1".into(),
            label: "Microphone".into(),
        }],
        cameras: Vec::new(),
        default_microphone_id: Some("mic-1".into()),
        default_camera_id: None,
    };

    assert!(merge_device_refresh(
        &mut devices,
        3,
        3,
        crate::system::devices::DeviceKind::Microphone,
        Ok(listed),
    ));
    assert_eq!(devices.microphones[0].id, "mic-1");
    assert_eq!(devices.cameras[0].id, "camera-1");
    assert_eq!(devices.default_microphone_id.as_deref(), Some("mic-1"));
    assert_eq!(devices.default_camera_id.as_deref(), Some("camera-1"));
}

#[test]
fn unchanged_device_refresh_does_not_reopen_the_menu() {
    use crate::system::devices::{DeviceKind, MediaDevice, MediaDeviceLists};

    for kind in [DeviceKind::Microphone, DeviceKind::Camera] {
        let mut devices = MediaDeviceLists {
            microphones: vec![MediaDevice {
                id: "mic-1".into(),
                label: "Built-in microphone".into(),
            }],
            cameras: vec![MediaDevice {
                id: "camera-1".into(),
                label: "Built-in camera".into(),
            }],
            default_microphone_id: Some("mic-1".into()),
            default_camera_id: Some("camera-1".into()),
        };
        let mut reply = devices.clone();
        match kind {
            DeviceKind::Microphone => {
                reply.cameras.clear();
                reply.default_camera_id = None;
            }
            DeviceKind::Camera => {
                reply.microphones.clear();
                reply.default_microphone_id = None;
            }
        }
        let before = devices.clone();
        assert!(
            !merge_device_refresh(&mut devices, 3, 3, kind, Ok(reply.clone())),
            "an identical list must not replace the open menu"
        );
        assert_eq!(devices, before);
        match kind {
            DeviceKind::Microphone => reply.default_microphone_id = None,
            DeviceKind::Camera => reply.default_camera_id = None,
        }
        assert!(merge_device_refresh(&mut devices, 3, 3, kind, Ok(reply)));
    }
}

#[test]
fn failed_device_refresh_preserves_the_last_successful_list() {
    use crate::system::devices::{DeviceKind, MediaDevice, MediaDeviceLists};

    let known = MediaDeviceLists {
        microphones: vec![MediaDevice {
            id: "mic-1".into(),
            label: "Built-in microphone".into(),
        }],
        cameras: vec![MediaDevice {
            id: "camera-1".into(),
            label: "Built-in camera".into(),
        }],
        default_microphone_id: Some("mic-1".into()),
        default_camera_id: Some("camera-1".into()),
    };
    for kind in [DeviceKind::Microphone, DeviceKind::Camera] {
        let mut devices = known.clone();
        let failure = Err(anyhow::anyhow!("enumeration failed"));
        assert!(!merge_device_refresh(&mut devices, 3, 3, kind, failure));
        assert_eq!(devices, known);
        assert!(merge_device_refresh(
            &mut devices,
            4,
            4,
            kind,
            Ok(MediaDeviceLists::default())
        ));
        match kind {
            DeviceKind::Microphone => {
                assert!(devices.microphones.is_empty());
                assert!(devices.default_microphone_id.is_none());
                assert_eq!(devices.cameras, known.cameras);
            }
            DeviceKind::Camera => {
                assert!(devices.cameras.is_empty());
                assert!(devices.default_camera_id.is_none());
                assert_eq!(devices.microphones, known.microphones);
            }
        }
    }
}

#[test]
fn stale_device_refresh_is_ignored() {
    let mut devices = crate::system::devices::MediaDeviceLists::default();
    let listed = crate::system::devices::MediaDeviceLists {
        microphones: vec![crate::system::devices::MediaDevice {
            id: "stale".into(),
            label: "Stale".into(),
        }],
        ..Default::default()
    };

    assert!(!merge_device_refresh(
        &mut devices,
        4,
        3,
        crate::system::devices::DeviceKind::Microphone,
        Ok(listed),
    ));
    assert!(devices.microphones.is_empty());
}

#[test]
fn device_menu_waits_for_the_expanded_gpui_viewport() {
    let mut pending = Some((
        DeviceMenuKind::Media(crate::system::devices::DeviceKind::Camera),
        SharedString::from("recording-camera"),
    ));

    assert!(take_ready_device_menu(&mut pending, px(52.0)).is_none());
    assert!(pending.is_some());
    assert!(take_ready_device_menu(&mut pending, px(300.0)).is_some());
    assert!(pending.is_none());
}

#[herogpui::test]
fn bounds_notification_opens_the_pending_device_menu(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = std::sync::Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json"))
            .expect("load config"),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let (control, cx) = cx.add_window_view(|window, cx| -> RecordingControl {
        let mut control = RecordingControl {
            mode: Mode::PreRecording,
            preference_scope: PreferenceScope::Global,
            target: RecordingTarget::Area,
            target_name: None,
            rect: ScreenRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            display_id: None,
            window_id: None,
            project: None,
            system_audio: true,
            #[cfg(target_os = "macos")]
            system_audio_pending: false,
            #[cfg(target_os = "macos")]
            microphone_pending: false,
            #[cfg(target_os = "macos")]
            camera_pending: false,
            #[cfg(target_os = "macos")]
            pause_pending: false,
            #[cfg(target_os = "macos")]
            camera_protection_pending: false,
            microphone: true,
            camera: false,
            camera_locked: false,
            camera_preview_visible: false,
            camera_preview_position: Arc::default(),
            camera_preview_subscription: None,
            selected_mic_id: None,
            selected_camera_id: None,
            selected_ios_id: None,
            selected_ios_name: None,
            ios_devices: Vec::new(),
            devices: crate::system::devices::MediaDeviceLists::default(),
            device_request: 0,
            pending_device_menu: None,
            video_settings_open: false,
            capabilities_subscription: None,
            menu: MenuHandle::new(),
            bounds_subscription: None,
            #[cfg(any(target_os = "macos", windows))]
            activation_subscription: None,
            started_at: None,
            paused_at: None,
            paused_total: Duration::ZERO,
            elapsed: 0,
            countdown_generation: 0,
            countdown_active: false,
            countdown_remaining: None,
            measured_width: None,
            focus_handle: cx.focus_handle(),
            recorder_error_subscription: None,
            recorder_terminal_error: None,
            stop_previous_state: None,
            stop_target_closed: false,
            start_target_closed: false,
            start_stop_requested: None,
            recording_error_generation: 0,
            #[cfg(target_os = "macos")]
            pointer_inside: false,
            tooltip_presenter: crate::ui::tooltip::NativeTooltipPresenter::new("recording-control"),
        };
        control.bounds_subscription = Some(cx.observe_window_bounds(
            window,
            |this: &mut RecordingControl, window, cx| {
                this.open_pending_device_menu(window, cx);
            },
        ));
        control
    });
    let toggle_camera = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            control.update(cx, |control, cx| {
                control.toggle_device_menu(
                    DeviceMenuKind::Media(crate::system::devices::DeviceKind::Camera),
                    "recording-camera".into(),
                    window,
                    cx,
                );
            });
        });
    };
    cx.simulate_resize(size(px(332.0), px(52.0)));

    toggle_camera(cx);
    assert!(control.read_with(cx, |control, cx| {
        control.pending_device_menu.is_some() && !control.menu.is_open(cx)
    }));

    toggle_camera(cx);
    cx.simulate_resize(size(px(332.0), px(300.0)));
    assert!(
        control.read_with(cx, |control, cx| {
            control.pending_device_menu.is_none() && !control.menu.is_open(cx)
        }),
        "a second press must cancel the pending menu before the resize arrives"
    );
    assert_eq!(
        control.read_with(cx, |control, _| control.device_request),
        0
    );

    cx.simulate_resize(size(px(332.0), px(52.0)));

    toggle_camera(cx);
    assert!(control.read_with(cx, |control, cx| {
        control.pending_device_menu.is_some() && !control.menu.is_open(cx)
    }));

    cx.update(|window, cx| {
        control.update(cx, |control, cx| {
            assert!(control.dismiss_device_menu(window, cx));
        });
    });
    cx.simulate_resize(size(px(332.0), px(300.0)));
    assert!(control.read_with(cx, |control, cx| {
        control.pending_device_menu.is_none() && !control.menu.is_open(cx)
    }));

    cx.simulate_resize(size(px(332.0), px(52.0)));
    toggle_camera(cx);
    cx.simulate_resize(size(px(332.0), px(300.0)));
    assert!(control.read_with(cx, |control, cx| {
        control.pending_device_menu.is_none() && control.menu.is_open_for("recording-camera", cx)
    }));
}

#[test]
fn terminal_stop_errors_distinguish_unrecoverable_and_retryable_failures() {
    use recorder::RecorderState;

    let rpc = |code: &str| {
        anyhow::Error::new(crate::daemon::DaemonRpcError {
            code: code.into(),
            message: "stop failed".into(),
        })
    };

    for state in [
        RecorderState::Idle,
        RecorderState::Starting,
        RecorderState::Recording,
        RecorderState::Paused,
    ] {
        assert!(is_terminal_stop_error(&rpc("CAPTURE_ERROR"), state));
        assert!(is_terminal_stop_error(&rpc("DAEMON_UNAVAILABLE"), state));
        assert!(!is_terminal_stop_error(&rpc("STOP_FAILED"), state));
        assert!(!is_terminal_stop_error(
            &anyhow::anyhow!("Request timeout: screen-recorder.stop"),
            state
        ));
    }

    assert!(!is_terminal_stop_error(
        &rpc("INVALID_STATE"),
        RecorderState::Starting
    ));
    assert!(is_terminal_stop_error(
        &rpc("INVALID_STATE"),
        RecorderState::Recording
    ));
    assert!(is_terminal_stop_error(
        &rpc("INVALID_STATE"),
        RecorderState::Paused
    ));
}

#[test]
fn only_a_cancelled_start_is_discarded_without_a_failure() {
    let rpc = |code: &str| {
        anyhow::Error::new(crate::daemon::DaemonRpcError {
            code: code.into(),
            message: "stop failed".into(),
        })
    };
    assert!(is_cancelled_start(&rpc("START_CANCELLED")));
    assert!(!is_cancelled_start(&rpc("INVALID_STATE")));
    assert!(!is_cancelled_start(&rpc("STOP_FAILED")));
    assert!(!is_cancelled_start(&anyhow::anyhow!("START_CANCELLED")));
}

#[herogpui::test]
fn stopping_a_cancelled_start_closes_the_toolbar_and_removes_the_project(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    let project = directory.path().join("cancelled.poratake");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("recording.mov"), b"partial").unwrap();
    let toolbar = cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
        RecordingControl::open(
            cx,
            RecordingTarget::Screen,
            ScreenRect {
                x: 0,
                y: 0,
                width: 400,
                height: 250,
            },
            None,
            None,
            None,
            PreferenceScope::Global,
        );
        registry::handle(RegistryKind::RecordingControl, cx)
            .unwrap()
            .downcast::<RecordingControl>()
            .unwrap()
    });
    let closed = toolbar
        .update(cx, |control, window, cx| {
            control.mode = Mode::Recording;
            control.project = Some(project.clone());
            control.stop_failed(
                anyhow::Error::new(crate::daemon::DaemonRpcError {
                    code: "START_CANCELLED".into(),
                    message: "the recording was stopped before it started".into(),
                }),
                recorder::RecorderState::Starting,
                false,
                window,
                cx,
            )
        })
        .unwrap();
    assert!(closed);
    cx.run_until_parked();
    assert!(!project.exists());
    cx.update(|cx| assert!(!registry::is_open(RegistryKind::RecordingControl, cx)));
    assert_eq!(recorder::state(), recorder::RecorderState::Idle);
}

#[herogpui::test]
fn daemon_exit_during_recording_closes_toolbar_and_resets_state(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            ScreenRect {
                x: 100,
                y: 100,
                width: 400,
                height: 250,
            },
            None,
            None,
            None,
            PreferenceScope::Global,
        );
        let control = registry::handle(RegistryKind::RecordingControl, cx)
            .unwrap()
            .downcast::<RecordingControl>()
            .unwrap();
        control
            .update(cx, |toolbar, window, cx| {
                toolbar.mode = Mode::Recording;
                toolbar.recording_error_generation = 1;
                toolbar.watch_recorder_errors(window, cx, 1);
            })
            .unwrap();
        crate::state::state(cx)
            .daemon
            .emit_for_test(SYSTEM_EXIT_EVENT);
    });
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(registry::handle(RegistryKind::RecordingControl, cx).is_none());
    });
    assert_eq!(recorder::state(), recorder::RecorderState::Idle);
}

#[herogpui::test]
fn terminal_stop_failure_closes_recording_toolbar(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
    });
    for (code, closes) in [
        ("STOP_FAILED", false),
        ("INVALID_STATE", true),
        ("CAPTURE_ERROR", true),
        ("DAEMON_UNAVAILABLE", true),
    ] {
        cx.update(|cx| {
            RecordingControl::open(
                cx,
                RecordingTarget::Area,
                ScreenRect {
                    x: 100,
                    y: 100,
                    width: 400,
                    height: 250,
                },
                None,
                None,
                None,
                PreferenceScope::Global,
            );
            let control = registry::handle(RegistryKind::RecordingControl, cx)
                .unwrap()
                .downcast::<RecordingControl>()
                .unwrap();
            let handled = control
                .update(cx, |toolbar, window, cx| {
                    toolbar.mode = Mode::Recording;
                    let error = crate::daemon::DaemonRpcError {
                        code: code.into(),
                        message: "stop failed".into(),
                    };
                    toolbar.stop_failed(
                        anyhow::Error::new(error),
                        recorder::RecorderState::Recording,
                        false,
                        window,
                        cx,
                    )
                })
                .unwrap();
            assert_eq!(handled, closes, "code={code}");
            assert_eq!(
                registry::handle(RegistryKind::RecordingControl, cx).is_none(),
                closes,
                "code={code}"
            );
            if !closes {
                registry::close(RegistryKind::RecordingControl, cx);
            }
        });
    }
    assert_eq!(recorder::state(), recorder::RecorderState::Idle);
}

#[cfg(not(target_os = "macos"))]
#[herogpui::test]
fn delayed_start_hands_off_overlay_and_failure_rolls_back_only_area_targets(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    config.update(|config| config.recording.start_delay = 3.);
    let rect = ScreenRect {
        x: 100,
        y: 120,
        width: 400,
        height: 250,
    };
    let (overlay, toolbar) = cx.update(|cx| {
        crate::state::set_test_state(cx, config);
        let display = cx.primary_display().expect("primary display");
        let overlay = crate::capture::overlay::AreaOverlay::open(
            crate::state::state(cx),
            display.id(),
            gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(800.), px(600.))),
            crate::capture::intent::CaptureIntent::Recording,
            crate::capture::overlay::OverlayLaunch {
                focus: true,
                deferred_show: false,
                generation: 0,
            },
            cx,
        )
        .expect("open recording overlay");
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            rect,
            None,
            None,
            None,
            PreferenceScope::Global,
        );
        let toolbar = registry::handle(RegistryKind::RecordingControl, cx)
            .unwrap()
            .downcast::<RecordingControl>()
            .unwrap();
        toolbar
            .update(cx, |control, window, cx| control.start(window, cx))
            .unwrap();
        (overlay, toolbar)
    });
    assert!(overlay
        .update(cx, |overlay, _, _| overlay.is_handed_off())
        .unwrap());

    let project = directory.path().join("failed-area.poratake");
    std::fs::create_dir(&project).unwrap();
    toolbar
        .update(cx, |control, window, cx| {
            control.countdown_active = false;
            control.countdown_remaining = None;
            control.start_failed(&project, anyhow::anyhow!("start rejected"), window, cx);
        })
        .unwrap();
    assert!(!overlay
        .update(cx, |overlay, _, _| overlay.is_handed_off())
        .unwrap());

    toolbar
        .update(cx, |control, window, cx| {
            control.target = RecordingTarget::Screen;
            control.start(window, cx);
        })
        .unwrap();
    assert!(overlay
        .update(cx, |overlay, _, _| overlay.is_handed_off())
        .unwrap());

    toolbar
        .update(cx, |control, _, cx| {
            control.project_creation_failed(std::io::Error::other("disk full"), cx);
        })
        .unwrap();
    assert!(overlay
        .update(cx, |overlay, _, _| overlay.is_handed_off())
        .unwrap());

    cx.update(|cx| {
        assert!(RecordingControl::cancel_pre_recording(cx));
    });
}

#[test]
fn failed_start_handles_direct_recording_files() {
    let root = tempfile::tempdir().unwrap();
    let rejection = anyhow::Error::new(crate::daemon::DaemonRpcError {
        code: "START_FAILED".into(),
        message: "rejected".into(),
    });
    let missing = root.path().join("missing.mp4");
    assert!(remove_empty_failed_start_project(&missing, &rejection));

    let empty = root.path().join("empty.mp4");
    std::fs::write(&empty, []).unwrap();
    assert!(remove_empty_failed_start_project(&empty, &rejection));
    assert!(!empty.exists());

    let partial = root.path().join("partial.mp4");
    std::fs::write(&partial, b"ftypmp42").unwrap();
    assert!(!remove_empty_failed_start_project(&partial, &rejection));
    assert!(partial.is_file());

    let uncertain = root.path().join("uncertain.mp4");
    std::fs::write(&uncertain, []).unwrap();
    let timeout = anyhow::anyhow!("Request timeout: screen-recorder.start");
    assert!(!remove_empty_failed_start_project(&uncertain, &timeout));
    assert!(uncertain.is_file());
}

#[test]
fn discard_cleanup_removes_both_direct_files_and_studio_projects() {
    let root = tempfile::tempdir().unwrap();
    let direct = root.path().join("clip.mp4");
    std::fs::write(&direct, b"mp4data").unwrap();
    remove_recording_output(&direct).unwrap();
    assert!(!direct.exists());

    let studio = root.path().join("take.poratake");
    std::fs::create_dir(&studio).unwrap();
    std::fs::write(studio.join("recording.mov"), b"movdata").unwrap();
    remove_recording_output(&studio).unwrap();
    assert!(!studio.exists());
}

#[herogpui::test]
fn video_settings_modal_opens_renders_codec_hint_and_closes_on_escape(
    cx: &mut gpui::TestAppContext,
) {
    use herogpui::test::TestWindowExt;
    use poratake_daemon_common::contract::{EncoderCapability, ScreenRecorderCapabilities};

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config.clone());
        crate::state::set_recorder_capabilities_for_test(
            cx,
            Some(ScreenRecorderCapabilities {
                encoders: vec![
                    EncoderCapability {
                        codec: "av1".into(),
                        backend: "nvenc".into(),
                        hardware: true,
                        can_decode_locally: false,
                        max_width: None,
                        max_height: None,
                        max_fps: None,
                    },
                    EncoderCapability {
                        codec: "h264".into(),
                        backend: "nvenc".into(),
                        hardware: true,
                        can_decode_locally: true,
                        max_width: None,
                        max_height: None,
                        max_fps: None,
                    },
                ],
                supports_muxed_audio: true,
                supports_output_scaling: true,
                supports_cursor_capture: true,
                supports_fragmented_mp4: true,
                supports_mkv: true,
            }),
        );
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            ScreenRect {
                x: 0,
                y: 0,
                width: 640,
                height: 360,
            },
            None,
            None,
            None,
            PreferenceScope::Global,
        );
    });
    let control = cx
        .update(|cx| registry::handle(RegistryKind::RecordingControl, cx))
        .unwrap()
        .downcast::<RecordingControl>()
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(control.into(), cx);
    visual.settle();
    assert!(visual.debug_bounds("video-settings-modal").is_none());

    control
        .update(&mut visual, |this, window, cx| {
            this.toggle_video_settings(window, cx);
        })
        .unwrap();
    visual.settle();
    assert!(control
        .update(&mut visual, |this, _, _| this.video_settings_open)
        .unwrap());
    let modal_bounds = visual.update(|window, cx| {
        let size = gpui::size(
            px(video_settings::MODAL_WIDTH + chrome::RECORDING_WINDOW_GUTTER * 2.0),
            px(video_settings::MODAL_WINDOW_HEIGHT),
        );
        window.resize(size);
        window.bounds_changed(cx);
        size
    });
    assert!(modal_bounds.height >= px(video_settings::MODAL_WINDOW_HEIGHT));
    visual.settle();
    let modal = visual.expect("video-settings-modal");
    let post_stop = visual.expect("video-settings-post-stop");
    assert!(
        post_stop.bottom() + px(12.0) <= modal.bottom(),
        "video settings modal clipped bottom controls: post_stop={post_stop:?}, modal={modal:?}"
    );
    assert!(visual.debug_bounds("video-settings-codec-hint").is_none());

    visual.update(|_, cx| {
        video_settings::update_recording_settings(cx, |recording| {
            recording.codec = "av1".into();
        });
    });
    visual.settle();
    assert!(visual.debug_bounds("video-settings-codec-hint").is_some());

    visual.press("escape");
    visual.settle();
    assert!(!control
        .update(&mut visual, |this, _, _| this.video_settings_open)
        .unwrap());
    assert!(visual.debug_bounds("video-settings-modal").is_none());
    drop(visual);
    assert!(cx.update(|cx| registry::handle(RegistryKind::RecordingControl, cx).is_some()));

    cx.update(|cx| {
        assert!(RecordingControl::cancel_pre_recording(cx));
    });
}

#[herogpui::test]
fn direct_mode_finish_stopped_skips_state_json_and_honors_post_stop_action(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.history.enabled = false;
        settings.recording.mode = "direct".into();
        settings.recording.post_stop_action = "none".into();
        settings.recording.show_preview = false;
        settings.recording.auto_zoom = true;
    });
    let output_file = dir.path().join("Recording 2026-12-19.mp4");
    std::fs::write(&output_file, b"mp4-content").unwrap();
    let notifications = crate::system::notification::capture_for_test();

    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            ScreenRect {
                x: 0,
                y: 0,
                width: 640,
                height: 360,
            },
            None,
            None,
            None,
            PreferenceScope::Global,
        );
        let control = registry::handle(RegistryKind::RecordingControl, cx)
            .unwrap()
            .downcast::<RecordingControl>()
            .unwrap();
        control
            .update(cx, |this, window, cx| {
                this.mode = Mode::Recording;
                this.project = Some(output_file.clone());
                let stopped = this.finish_stopped(
                    false,
                    crate::daemon::ScreenRecordingStopInfo {
                        duration: Some(3.0),
                        camera_track_missing: false,
                    },
                    3.0,
                    window,
                    cx,
                );
                assert!(stopped);
            })
            .unwrap();
    });
    cx.run_until_parked();

    let state_sidecar = crate::video::project::editor_state_path(&output_file);
    assert!(
        !state_sidecar.exists(),
        "direct mode must not create a sidecar state file at {}",
        state_sidecar.display()
    );
    assert!(cx.update(|cx| registry::handle(RegistryKind::CapturePreview, cx).is_none()));
    assert!(cx.update(|cx| registry::handle(RegistryKind::VideoEditor, cx).is_none()));
    assert!(notifications
        .borrow()
        .iter()
        .any(|title| title == "Recording saved"));
}

#[herogpui::test]
fn video_settings_modal_switches_between_video_and_instant_replay_tabs(
    cx: &mut gpui::TestAppContext,
) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config.clone());
        video_settings::set_active_modal_tab("video", cx);
        RecordingControl::open(
            cx,
            RecordingTarget::Area,
            ScreenRect {
                x: 0,
                y: 0,
                width: 640,
                height: 360,
            },
            None,
            None,
            None,
            PreferenceScope::Global,
        );
    });
    let control = cx
        .update(|cx| registry::handle(RegistryKind::RecordingControl, cx))
        .unwrap()
        .downcast::<RecordingControl>()
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(control.into(), cx);
    visual.settle();

    control
        .update(&mut visual, |this, window, cx| {
            this.toggle_video_settings(window, cx);
        })
        .unwrap();
    visual.settle();
    assert!(visual.debug_bounds("video-settings-modal").is_some());
    assert!(visual
        .debug_bounds("video-settings-bitrate-readout")
        .is_some());
    assert!(visual.debug_bounds("video-settings-replay-panel").is_none());

    visual.update(|_, cx| {
        video_settings::set_active_modal_tab("replay", cx);
        video_settings::notify_recording_views_only(cx);
    });
    visual.settle();

    let supported = crate::system::capabilities::is_supported(
        crate::system::capabilities::Feature::InstantReplay,
    );
    assert_eq!(
        visual.debug_bounds("video-settings-replay-panel").is_some(),
        supported
    );
    if supported {
        assert!(visual
            .debug_bounds("video-settings-replay-paused")
            .is_none());
        assert!(visual
            .debug_bounds("video-settings-replay-storage")
            .is_some());
    }

    visual.update(|_, cx| {
        video_settings::set_active_modal_tab("video", cx);
        video_settings::notify_recording_views_only(cx);
    });
    visual.settle();
    assert!(visual
        .debug_bounds("video-settings-bitrate-readout")
        .is_some());
    visual.press("escape");
    visual.settle();
    assert!(visual.debug_bounds("video-settings-modal").is_none());
    drop(visual);
    cx.update(|cx| {
        assert!(RecordingControl::cancel_pre_recording(cx));
    });
}
