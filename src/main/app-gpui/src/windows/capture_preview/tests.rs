use super::*;

#[cfg(windows)]
#[herogpui::test]
fn failed_preview_deletion_reports_error_and_keeps_the_preview(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    const CHILD: &str = "PORATAKE_TEST_CAPTURE_PREVIEW_DELETE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let directory = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "windows::capture_preview::tests::failed_preview_deletion_reports_error_and_keeps_the_preview",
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

    let config_path = crate::config::store::config_dir().join("config.json");
    let config = Arc::new(crate::config::store::ConfigStore::load_at(config_path).unwrap());
    config.update(|settings| {
        settings.preview.auto_dismiss = false;
        settings.preview.corner = "bottom-right".into();
    });
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
    });
    let now = Instant::now();
    let preview = |id, kind, path| CapturePreview {
        id,
        kind,
        path,
        image: None,
        thumbnail_loading: false,
        thumbnail_cancel: None,
        thumbnail_generation: 0,
        #[cfg(all(test, feature = "parity"))]
        thumbnail_ready: None,
        blurred: None,
        video: None,
        export_cancel: None,
        hover_progress: 0.0,
        last_frame: None,
        hovered: false,
        busy: false,
        deleting: false,
        copying: false,
        finalizing: false,
        completed: None,
        export_progress: None,
        dismiss_token: Arc::new(AtomicU64::new(0)),
        #[cfg(target_os = "macos")]
        dismiss_viewport_clipped: Cell::new(false),
        entered_at: now,
        layout_y: None,
        layout_animation: None,
        dismiss_animation: None,
    };
    let notifications = crate::system::notification::capture_for_test();
    let screenshot_path = crate::config::store::config_dir().join("capture.png");
    std::fs::create_dir(&screenshot_path).unwrap();
    let recording_path = crate::config::store::config_dir().join("Recording.poratake");
    std::fs::write(&recording_path, b"not a project directory").unwrap();
    let preview = cx.update(|cx| {
        cx.new(|_| CapturePreviewWindow {
            previews: vec![preview(1, PreviewKind::Screenshot, screenshot_path.clone())],
            revealed: true,
            layout_generation: 0,
            #[cfg(target_os = "macos")]
            pointer_inside: false,
            #[cfg(target_os = "macos")]
            keyboard_controls: false,
            #[cfg(target_os = "macos")]
            pending_keyboard_tab: None,
            #[cfg(target_os = "macos")]
            viewport_scroll: None,
            display_menu: crate::ui::menu::MenuHandle::new(),
            tooltip_presenter: crate::ui::tooltip::NativeTooltipPresenter::new("capture-preview"),
            _display_observer: None,
            _visibility_observer: None,
        })
    });
    let (_wrapper, visual) = herogpui::test::open_window(cx, |_, _| HoveredPreview {
        preview: preview.clone(),
    });
    visual.simulate_resize(size(px(208.), px(604.)));
    visual.settle();

    for (kind, file_path) in [
        (PreviewKind::Screenshot, screenshot_path.clone()),
        (PreviewKind::Video, recording_path.clone()),
    ] {
        preview.update(visual, |view, _| {
            view.previews[0].kind = kind;
            view.previews[0].path = file_path.clone();
            view.previews[0].video = None;
            view.previews[0].image = None;
        });
        visual.settle();
        visual.simulate_mouse_move(
            gpui::point(px(100.), px(500.)),
            None,
            gpui::Modifiers::none(),
        );
        assert!(preview.update(visual, |view, _| view.previews[0].hovered));
        visual.executor().advance_clock(Duration::from_millis(250));
        visual.settle();
        let delete_bounds = visual
            .debug_bounds("preview-delete-1-tooltip-trigger")
            .expect("Delete control must render while the preview is hovered");
        assert!(
            delete_bounds.origin.x >= px(160.) && delete_bounds.origin.y >= px(450.),
            "Delete control unexpectedly laid out at {:?}",
            delete_bounds
        );
        visual.simulate_click(delete_bounds.center(), gpui::Modifiers::none());
        visual.run_until_parked();
        visual.settle();

        assert!(
            file_path.exists(),
            "failed deletion must keep the source path"
        );
        assert_eq!(
            preview.update(visual, |view, _| {
                (
                    view.previews.len(),
                    view.previews[0].dismiss_animation.is_none(),
                )
            }),
            (1, true),
            "failed deletion must keep its preview mounted and actionable"
        );
        assert_eq!(
            *notifications.borrow(),
            ["Delete failed"],
            "failed deletion must show user-visible feedback"
        );
        notifications.borrow_mut().clear();
    }

    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let source_directory = tempfile::tempdir().unwrap();
    let persisted_capture = source_directory.path().join("persisted-capture.png");
    image::RgbaImage::new(32, 24)
        .save(&persisted_capture)
        .unwrap();
    let history_path = crate::history_store::history_file_path();
    let history_items = [crate::history_store::HistoryItem {
        id: "persist-failure-preview".into(),
        timestamp: 1,
        original_path: persisted_capture.to_string_lossy().into_owned(),
        r#type: crate::history_store::HistoryItemType::Screenshot,
        editor_state: None,
        duration: None,
        pinned: false,
    }];
    let original_history = serde_json::to_vec_pretty(&history_items).unwrap();
    std::fs::write(&history_path, &original_history).unwrap();
    let _history_lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(&history_path)
        .unwrap();
    preview.update(visual, |view, _| {
        let preview = &mut view.previews[0];
        preview.kind = PreviewKind::Screenshot;
        preview.path = persisted_capture.clone();
        preview.image = None;
    });
    visual.settle();
    visual.simulate_mouse_move(
        gpui::point(px(100.), px(500.)),
        None,
        gpui::Modifiers::none(),
    );
    visual.executor().advance_clock(Duration::from_millis(250));
    visual.settle();
    let delete_bounds = visual
        .debug_bounds("preview-delete-1-tooltip-trigger")
        .expect("Delete control must render while the preview is hovered");
    visual.simulate_click(delete_bounds.center(), gpui::Modifiers::none());
    visual.run_until_parked();
    visual.settle();
    assert!(!persisted_capture.exists());
    assert!(preview.update(visual, |view, _| {
        view.previews[0].dismiss_animation.is_some()
    }));
    assert_eq!(*notifications.borrow(), ["History update failed"]);
    assert_eq!(std::fs::read(&history_path).unwrap(), original_history);
    notifications.borrow_mut().clear();

    let successful_capture = crate::config::store::config_dir().join("successful.png");
    image::RgbaImage::new(32, 24)
        .save(&successful_capture)
        .unwrap();
    preview.update(visual, |view, _| {
        let preview = &mut view.previews[0];
        preview.kind = PreviewKind::Screenshot;
        preview.path = successful_capture.clone();
        preview.image = None;
        preview.dismiss_animation = None;
        preview.deleting = false;
    });
    visual.settle();
    let delete_point = gpui::point(px(100.), px(500.));
    visual.simulate_mouse_move(delete_point, None, gpui::Modifiers::none());
    visual.executor().advance_clock(Duration::from_millis(250));
    visual.settle();
    let delete_bounds = visual
        .debug_bounds("preview-delete-1-tooltip-trigger")
        .expect("Delete control must render while the preview is hovered");
    visual.simulate_click(delete_bounds.center(), gpui::Modifiers::none());
    visual.run_until_parked();
    visual.settle();
    assert!(!successful_capture.exists());
    assert!(preview.update(visual, |view, _| {
        view.previews[0].dismiss_animation.is_some()
    }));
    assert!(notifications.borrow().is_empty());
    visual.update(|window, _| window.remove_window());
}

#[cfg(windows)]
fn preview_open_failure_context() -> (gpui::HeadlessAppContext, Arc<std::sync::atomic::AtomicU32>) {
    let attempts = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let factory_attempts = attempts.clone();
    let cx = gpui::HeadlessAppContext::with_platform(
        Arc::new(gpui::NoopTextSystem),
        Arc::new(()),
        move || {
            if factory_attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                anyhow::bail!("injected preview window creation failure")
            }
            Ok(None)
        },
    );
    (cx, attempts)
}

#[cfg(windows)]
#[test]
fn screenshot_preview_window_failure_notifies_without_opening_an_editor() {
    let directory = tempfile::tempdir().unwrap();
    let capture_path = directory.path().join("capture.png");
    image::RgbaImage::new(32, 24).save(&capture_path).unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    let notifications = crate::system::notification::capture_for_test();
    let (mut cx, attempts) = preview_open_failure_context();
    cx.update(|cx| crate::state::set_test_state(cx, config));

    cx.update(|cx| CapturePreviewWindow::open(cx, capture_path.clone()));

    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(&*notifications.borrow(), &["Preview unavailable"]);
    assert!(cx
        .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
        .is_none());
    assert_eq!(cx.update(|cx| cx.windows().len()), 0);
    assert!(capture_path.exists());
}

#[cfg(windows)]
#[test]
fn a_prewarmed_preview_window_is_discarded_until_a_preview_arrives() {
    let directory = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    let mut cx = gpui::HeadlessAppContext::with_platform(
        Arc::new(gpui::NoopTextSystem),
        Arc::new(()),
        || Ok(None),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));

    cx.update(CapturePreviewWindow::prewarm);
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);

    let handle = cx
        .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
        .expect("prewarmed window");
    cx.update(|cx| {
        handle
            .downcast::<CapturePreviewWindow>()
            .expect("preview window")
            .update(cx, |view, _, _| view.revealed = true)
            .unwrap();
    });
    cx.update(CapturePreviewWindow::discard_idle);
    assert!(cx
        .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
        .is_some());

    let handle = cx
        .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
        .unwrap();
    cx.update(|cx| {
        handle
            .downcast::<CapturePreviewWindow>()
            .unwrap()
            .update(cx, |view, _, _| view.revealed = false)
            .unwrap();
    });
    cx.update(CapturePreviewWindow::discard_idle);
    assert!(cx
        .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
        .is_none());
    assert_eq!(cx.update(|cx| cx.windows().len()), 0);
}

#[cfg(windows)]
#[test]
fn video_preview_window_failure_notifies_without_opening_an_editor() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("Recording.poratake");
    std::fs::create_dir(&project).unwrap();
    let recording_path = crate::video::project::recording_video_path(&project);
    std::fs::write(&recording_path, b"test recording").unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    let notifications = crate::system::notification::capture_for_test();
    let (mut cx, attempts) = preview_open_failure_context();
    cx.update(|cx| crate::state::set_test_state(cx, config));

    cx.update(|cx| CapturePreviewWindow::open_video(cx, project.clone(), None));

    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(&*notifications.borrow(), &["Preview unavailable"]);
    assert!(cx
        .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
        .is_none());
    assert_eq!(cx.update(|cx| cx.windows().len()), 0);
    assert!(recording_path.exists());
}

#[cfg(feature = "parity")]
#[test]
fn parity_headless_reveal_retains_preview_for_its_full_dismiss_delay() {
    let directory = tempfile::tempdir().unwrap();
    let capture_path = directory.path().join("capture.png");
    image::RgbaImage::new(32, 24).save(&capture_path).unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.preview.auto_dismiss = true;
        settings.preview.auto_dismiss_seconds = 1.0;
    });
    let mut cx = gpui::HeadlessAppContext::with_platform(
        Arc::new(gpui::NoopTextSystem),
        Arc::new(()),
        || Ok(None),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));

    let _reveal_guard = HeadlessPreviewRevealGuard::enter();
    cx.update(|cx| CapturePreviewWindow::open(cx, capture_path.clone()));
    cx.run_until_parked();
    let handle = cx
        .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
        .expect("headless preview window stays registered");
    let view = handle
        .downcast::<CapturePreviewWindow>()
        .expect("capture preview window")
        .root(&mut cx)
        .expect("capture preview root");
    let thumbnail_ready = handle
        .downcast::<CapturePreviewWindow>()
        .expect("capture preview window")
        .update(&mut cx, |view, _, _| {
            let preview = &mut view.previews[0];
            (
                !preview.thumbnail_loading && preview.image.is_some(),
                preview.thumbnail_ready.take(),
            )
        })
        .unwrap();
    assert!(thumbnail_ready.0);
    assert!(thumbnail_ready.1.unwrap().try_recv().is_ok());
    let state = view.update(&mut cx, |view, _| {
        view.revealed = false;
        for preview in &view.previews {
            preview.dismiss_token.fetch_add(1, Ordering::Relaxed);
        }
        (
            view.active_preview_count(),
            view.previews[0].layout_animation.is_some(),
        )
    });
    assert_eq!(state.0, 1);
    assert!(state.1);
    assert!(simulate_headless_preview_reveal());

    cx.update(|cx| reveal_preview_stack_view(handle, view, cx));

    assert_eq!(
        cx.update(|cx| registry::handle(WindowKind::CapturePreview, cx)),
        Some(handle)
    );
    cx.run_until_parked();
    let state = handle
        .downcast::<CapturePreviewWindow>()
        .expect("capture preview window")
        .update(&mut cx, |view, _, _| {
            (
                view.revealed,
                view.active_preview_count(),
                view.previews[0].layout_animation.is_some(),
            )
        })
        .unwrap();
    assert_eq!(state, (true, 1, true));
    cx.advance_clock(Duration::from_millis(999));
    cx.run_until_parked();
    assert!(cx.update(|cx| registry::is_open(WindowKind::CapturePreview, cx)));
    cx.advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    cx.advance_clock(Duration::from_millis(PREVIEW_EXIT_MS));
    cx.run_until_parked();
    assert!(!cx.update(|cx| registry::is_open(WindowKind::CapturePreview, cx)));
    assert!(capture_path.exists());
}

#[cfg(windows)]
#[herogpui::test]
fn preview_tooltip_timer_requests_show_only_while_hovered(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(20, 20, image::Rgba([64, 112, 192, 255]))
        .save(&path)
        .unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.preview.corner = "bottom-right".into();
        settings.preview.auto_dismiss = false;
    });
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
    });
    cx.simulate_display_added(gpui::DisplayId::new(10), None);
    cx.simulate_display_added(gpui::DisplayId::new(11), None);
    cx.update(|cx| CapturePreviewWindow::open(cx, path));
    let stack = stack_handle(cx)
        .unwrap()
        .downcast::<CapturePreviewWindow>()
        .unwrap();
    let preview = stack.update(cx, |_, _, cx| cx.entity()).unwrap();
    let preview_id = preview.update(cx, |view, _| view.previews[0].id);
    let (_wrapper, visual) = cx.add_window_view(|_, _| HoveredPreview { preview });
    visual.simulate_resize(size(px(208.), px(604.)));
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    visual.simulate_mouse_move(
        gpui::point(px(100.), px(500.)),
        None,
        gpui::Modifiers::none(),
    );
    visual.settle();
    visual.executor().advance_clock(Duration::from_millis(250));
    visual.settle();
    let trigger = visual
        .expect(&format!(
            "preview-display-menu-{preview_id}-tooltip-trigger"
        ))
        .center();

    crate::system::native_tooltip::take_test_requests();
    visual.simulate_mouse_move(trigger, None, gpui::Modifiers::none());
    visual.settle();
    visual.executor().advance_clock(Duration::from_millis(149));
    visual.settle();
    assert!(crate::system::native_tooltip::take_test_requests().is_empty());

    visual.executor().advance_clock(Duration::from_millis(1));
    visual.settle();
    assert_eq!(
        crate::system::native_tooltip::take_test_requests(),
        [crate::system::native_tooltip::TooltipRequest::Show(
            "capture-preview",
            "Move previews to another display".into(),
        )]
    );

    visual.press("escape");
    assert_eq!(
        crate::system::native_tooltip::take_test_requests(),
        [crate::system::native_tooltip::TooltipRequest::Hide(
            "capture-preview"
        )]
    );

    visual.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, gpui::Modifiers::none());
    visual.settle();
    visual.simulate_mouse_move(trigger, None, gpui::Modifiers::none());
    visual.settle();
    visual.executor().advance_clock(Duration::from_millis(150));
    visual.settle();
    crate::system::native_tooltip::take_test_requests();
    visual.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, gpui::Modifiers::none());
    visual.settle();
    assert_eq!(
        crate::system::native_tooltip::take_test_requests(),
        [crate::system::native_tooltip::TooltipRequest::Hide(
            "capture-preview"
        )]
    );

    visual.simulate_mouse_move(trigger, None, gpui::Modifiers::none());
    visual.settle();
    crate::system::native_tooltip::take_test_requests();
    visual.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, gpui::Modifiers::none());
    visual.settle();
    crate::system::native_tooltip::take_test_requests();
    visual.executor().advance_clock(Duration::from_millis(150));
    visual.settle();
    assert!(crate::system::native_tooltip::take_test_requests().is_empty());
}

struct HoveredPreview {
    preview: gpui::Entity<CapturePreviewWindow>,
}

impl Render for HoveredPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.preview
            .update(cx, |preview, cx| preview.surface(true, window, cx))
    }
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn keyboard_reveals_preview_controls_without_pointer_hover(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(20, 20, image::Rgba([64, 112, 192, 255]))
        .save(&path)
        .unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    config.update(|settings| settings.preview.auto_dismiss = false);
    cx.update(|cx| {
        crate::state::set_test_state(cx, config);
        CapturePreviewWindow::open(cx, path);
    });
    let stack = stack_handle(cx).unwrap();
    let control = stack.downcast::<CapturePreviewWindow>().unwrap();
    let mut visual = gpui::VisualTestContext::from_window(stack, cx);
    visual.update(|window, _| window.activate_window());
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    let (id, generation) = control
        .update(&mut visual, |view, _, _| {
            let preview = &view.previews[0];
            (preview.id, preview.dismiss_token.load(Ordering::Relaxed))
        })
        .unwrap();
    let selector: &'static str =
        Box::leak(format!("preview-delete-{id}-tooltip-trigger").into_boxed_str());
    let initial_focus = visual.update(|window, cx| {
        assert!(window.is_window_active());
        window.focused(cx)
    });
    assert!(visual.debug_bounds(selector).is_none());

    visual.press("tab");
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    assert!(visual.debug_bounds(selector).is_some());
    let first_focus = visual.update(|window, cx| window.focused(cx));
    assert!(first_focus.is_some() && first_focus != initial_focus);
    visual.press("tab");
    assert_ne!(visual.update(|window, cx| window.focused(cx)), first_focus);
    visual.cx.update(|cx| {
        assert_eq!(
            dismiss_verdict(stack, id, generation, cx),
            DismissVerdict::Blocked
        );
    });

    let button = visual.debug_bounds(selector).unwrap().center();
    visual.simulate_mouse_move(button, None, gpui::Modifiers::none());
    visual.executor().advance_clock(Duration::from_millis(200));
    visual.settle();
    assert_eq!(crate::windows::scroll_capture::test_native_tooltip(), None);
    visual.click_at(gpui::point(px(100.), px(15.)));
    visual.settle();
    assert!(!control
        .update(&mut visual, |view, _, _| view.keyboard_controls)
        .unwrap());
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn unfocused_preview_hover_and_exit_control_visibility(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    struct NativeHoverPreview {
        preview: gpui::Entity<CapturePreviewWindow>,
    }

    impl Render for NativeHoverPreview {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.preview.update(cx, |preview, cx| {
                preview.surface(preview.preview_window_hovered(window), window, cx)
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(20, 20, image::Rgba([64, 112, 192, 255]))
        .save(&path)
        .unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.preview.corner = "bottom-right".into();
        settings.preview.auto_dismiss = false;
    });
    cx.update(|cx| {
        herogpui::init(cx);
        crate::theme::vars::init_theme(
            cx,
            crate::theme::presets::ThemeMode::Light,
            crate::theme::presets::DEFAULT_THEME_ID,
        );
        crate::state::set_test_state(cx, config);
        CapturePreviewWindow::open(cx, path);
    });
    let stack = stack_handle(cx)
        .unwrap()
        .downcast::<CapturePreviewWindow>()
        .unwrap();
    let preview = stack.update(cx, |_, _, cx| cx.entity()).unwrap();
    let check = preview.clone();
    let (_, visual) = herogpui::test::open_window(cx, |_, _| NativeHoverPreview { preview });
    visual.update(|_, cx| {
        crate::theme::vars::init_theme(
            cx,
            crate::theme::presets::ThemeMode::Light,
            crate::theme::presets::DEFAULT_THEME_ID,
        );
    });
    visual.simulate_resize(size(px(208.), px(148.)));
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    let id = visual.update(|_, cx| check.read(cx).previews[0].id);
    let delete_selector: &'static str =
        Box::leak(format!("preview-delete-{id}-tooltip-trigger").into_boxed_str());

    for inside in [true, false, true] {
        if inside {
            visual.simulate_mouse_move(
                gpui::point(px(100.), px(60.)),
                None,
                gpui::Modifiers::none(),
            );
        } else {
            visual.simulate_event(gpui::MouseExitEvent {
                position: gpui::point(px(210.), px(60.)),
                pressed_button: None,
                modifiers: gpui::Modifiers::none(),
            });
        }
        visual.executor().advance_clock(Duration::from_millis(500));
        visual.settle();
        assert_eq!(visual.update(|_, cx| check.read(cx).pointer_inside), inside);
        assert_eq!(
            visual.debug_bounds(delete_selector).is_some(),
            inside,
            "preview controls must follow window entry and exit"
        );
        assert_eq!(
            dismiss_state(1, 1, true, inside, false),
            if inside {
                DismissVerdict::Blocked
            } else {
                DismissVerdict::Ready
            }
        );
    }
    visual.simulate_mouse_move(
        gpui::point(px(210.), px(60.)),
        None,
        gpui::Modifiers::none(),
    );
    visual.settle();
    assert!(!visual.update(|_, cx| check.read(cx).pointer_inside));
    visual.simulate_mouse_move(gpui::point(px(25.), px(25.)), None, gpui::Modifiers::none());
    visual.settle();
    visual.executor().advance_clock(Duration::from_millis(200));
    visual.settle();
    assert_eq!(
        crate::windows::scroll_capture::test_native_tooltip().as_deref(),
        Some("Close preview")
    );
    visual.simulate_mouse_move(
        gpui::point(px(183.), px(25.)),
        None,
        gpui::Modifiers::none(),
    );
    visual.settle();
    visual.executor().advance_clock(Duration::from_millis(200));
    visual.settle();
    assert_eq!(
        crate::windows::scroll_capture::test_native_tooltip().as_deref(),
        Some("Delete screenshot")
    );
    visual.simulate_event(gpui::MouseExitEvent {
        position: gpui::point(px(210.), px(25.)),
        pressed_button: None,
        modifiers: gpui::Modifiers::none(),
    });
    visual.executor().advance_clock(Duration::from_millis(200));
    visual.settle();
    assert_eq!(crate::windows::scroll_capture::test_native_tooltip(), None);
}

fn bind_stack(
    visual: &mut gpui::VisualTestContext,
    wrapper: &gpui::Entity<HoveredPreview>,
) -> (
    gpui::WindowHandle<CapturePreviewWindow>,
    gpui::Entity<CapturePreviewWindow>,
) {
    use herogpui::test::TestWindowExt;

    let stack = stack_handle(visual)
        .unwrap()
        .downcast::<CapturePreviewWindow>()
        .unwrap();
    let check = stack.update(visual, |_, _, cx| cx.entity()).unwrap();
    visual.update(|_, cx| {
        wrapper.update(cx, |view, cx| {
            view.preview = check.clone();
            cx.notify();
        });
    });
    visual.settle();
    (stack, check)
}

#[test]
fn preview_stack_fits_scaled_displays_on_either_side() {
    for (x, width, height, scale, expected) in [
        (1280.0, 1280.0, 680.0, 1.5, (3498, 84, 312, 906)),
        (-1536.0, 1536.0, 832.0, 1.25, (-285, 260, 260, 755)),
    ] {
        let display = Bounds {
            origin: gpui::point(px(x), px(0.0)),
            size: size(px(width), px(height)),
        };
        let bounds =
            preview_fitted_stack_bounds(display, PreviewCorner::BottomRight, PREVIEW_MAX_STACK);
        let physical = (
            (f32::from(bounds.origin.x) * scale).round() as i32,
            (f32::from(bounds.origin.y) * scale).round() as i32,
            (f32::from(bounds.size.width) * scale).round() as i32,
            (f32::from(bounds.size.height) * scale).round() as i32,
        );
        assert_eq!(physical, expected);
    }
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn display_menu_fits_a_single_fitted_preview(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(20, 20, image::Rgba([64, 112, 192, 255]))
        .save(&path)
        .unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.preview.corner = "bottom-right".into();
        settings.preview.auto_dismiss = false;
    });
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
    });
    for id in 10..13 {
        cx.simulate_display_added(gpui::DisplayId::new(id), None);
    }
    cx.update(|cx| CapturePreviewWindow::open(cx, path));
    let stack = stack_handle(cx)
        .unwrap()
        .downcast::<CapturePreviewWindow>()
        .unwrap();
    let preview = stack.update(cx, |_, _, cx| cx.entity()).unwrap();
    let check = preview.clone();
    let (_, visual) = herogpui::test::open_window(cx, |_, _| HoveredPreview { preview });
    visual.update(|_, cx| herogpui::theme::set_reduce_motion(true, cx));
    visual.simulate_resize(size(px(208.), px(148.)));
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    visual.simulate_mouse_move(
        gpui::point(px(184.), px(96.)),
        None,
        gpui::Modifiers::none(),
    );
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    visual.click_at(gpui::point(px(184.), px(96.)));
    assert!(visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    visual.update(|window, _| {
        let scale = window.scale_factor();
        let panel = window
            .painted_quads()
            .into_iter()
            .find(|quad| {
                (quad.bounds.size.width.0 / scale - 184.).abs() < 0.5
                    && (quad.bounds.size.height.0 / scale - 120.).abs() < 0.5
            })
            .expect("the display menu must paint within the fitted preview");
        assert!(panel.bounds.top().0 >= 0.);
        assert!(panel.bounds.bottom().0 <= 148. * scale);
    });
}

#[herogpui::test]
fn multi_display_menu_fits_and_selects_the_last_display(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(20, 20, image::Rgba([64, 112, 192, 255]))
        .save(&path)
        .unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.preview.corner = "bottom-right".into();
        settings.preview.auto_dismiss = false;
    });
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config.clone());
    });
    for id in 10..13 {
        cx.simulate_display_added(gpui::DisplayId::new(id), None);
    }
    cx.update(|cx| CapturePreviewWindow::open(cx, path.clone()));
    let mut stack = stack_handle(cx)
        .unwrap()
        .downcast::<CapturePreviewWindow>()
        .unwrap();
    let preview = stack.update(cx, |_, _, cx| cx.entity()).unwrap();
    let mut check = preview.clone();
    let (wrapper, visual) = herogpui::test::open_window(cx, |_, _| HoveredPreview { preview });
    visual.update(|_, cx| herogpui::theme::set_reduce_motion(true, cx));
    visual.simulate_resize(size(px(208.), px(604.)));
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    visual.simulate_mouse_move(
        gpui::point(px(184.), px(552.)),
        None,
        gpui::Modifiers::none(),
    );
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    visual.simulate_click(gpui::point(px(184.), px(552.)), gpui::Modifiers::none());
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    visual.update(|window, _| {
        let scale = window.scale_factor();
        let panel = window
            .painted_quads()
            .into_iter()
            .find(|quad| {
                (quad.bounds.size.width.0 / scale - 184.).abs() < 0.5
                    && (quad.bounds.size.height.0 / scale - 120.).abs() < 0.5
            })
            .expect("four-display menu must paint a bounded, scrollable panel");
        let bounds = panel.bounds;
        assert!(bounds.left().0 >= 4. * scale);
        assert!(bounds.right().0 <= 204. * scale);
        assert!(bounds.top().0 >= 460. * scale);
        assert!(bounds.bottom().0 <= 600. * scale);
    });
    visual.update(|_, cx| {
        crate::system::clipboard::ClipboardService::write_text(cx, "unchanged".into());
    });
    visual.click_at(gpui::point(px(24.), px(590.)));
    assert!(!visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    assert!(visual.update(|_, cx| check.read(cx).previews[0].dismiss_animation.is_none()));
    assert_eq!(
        visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("unchanged".to_string())
    );
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.click_at(gpui::point(px(184.), px(552.)));
    assert!(visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    visual.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, gpui::Modifiers::none());
    visual.settle();
    let (id, generation, open, hovered) = visual.update(|_, cx| {
        let view = check.read(cx);
        let preview = &view.previews[0];
        (
            preview.id,
            preview.dismiss_token.load(Ordering::Relaxed),
            view.display_menu.is_open(cx),
            preview.hovered,
        )
    });
    assert!(open && !hovered, "the menu stays open after pointer leave");
    assert_eq!(
        visual.update(|_, cx| dismiss_verdict(stack.into(), id, generation, cx)),
        DismissVerdict::Blocked
    );
    visual.press("home");
    visual.press("end");
    visual.press("enter");
    assert_eq!(config.get().preview.display_id, Some(12));
    assert!(!visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    (stack, check) = bind_stack(visual, &wrapper);
    assert_eq!(
        visual.update(|_, cx| dismiss_verdict(stack.into(), id, generation, cx)),
        DismissVerdict::Ready
    );
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.click_at(gpui::point(px(184.), px(552.)));
    assert!(visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    #[cfg(windows)]
    stack
        .update(visual, |_, window, _| {
            window.resize(size(px(32.), px(32.)));
        })
        .unwrap();
    let previous_stack: AnyWindowHandle = stack.into();
    visual.simulate_display_removed(gpui::DisplayId::new(10));
    visual.settle();
    assert!(!visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    #[cfg(any(windows, target_os = "macos"))]
    assert_eq!(stack_handle(visual), Some(previous_stack));
    #[cfg(windows)]
    assert_eq!(
        stack
            .update(visual, |_, window, _| window
                .window_bounds()
                .get_bounds()
                .size)
            .unwrap(),
        size(px(208.), px(604.))
    );
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        (stack, check) = bind_stack(visual, &wrapper);
        assert_ne!(AnyWindowHandle::from(stack), previous_stack);
    }
    assert_eq!(
        visual.update(|_, cx| selected_display(cx).unwrap().1),
        gpui::DisplayId::new(12)
    );
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.click_at(gpui::point(px(184.), px(552.)));
    assert!(visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    visual.press("end");
    let position = visual.update(|window, _| {
        let scale = window.scale_factor();
        let row = window
            .painted_quads()
            .into_iter()
            .find(|quad| {
                (quad.bounds.size.width.0 / scale - 180.).abs() < 0.5
                    && (quad.bounds.size.height.0 / scale - 40.).abs() < 0.5
            })
            .expect("the focused last display row must paint its gap");
        gpui::point(
            px(row.bounds.center().x.0 / scale),
            px(row.bounds.center().y.0 / scale),
        )
    });
    visual.click_at(position);
    assert_eq!(config.get().preview.display_id, Some(12));
    check = bind_stack(visual, &wrapper).1;
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.click_at(gpui::point(px(184.), px(552.)));
    assert!(visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    visual.press("escape");
    assert!(!visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.click_at(gpui::point(px(184.), px(552.)));
    assert!(visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    visual.simulate_display_removed(gpui::DisplayId::new(11));
    visual.settle();
    assert!(!visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        check = bind_stack(visual, &wrapper).1;
    }
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.click_at(gpui::point(px(184.), px(552.)));
    visual.press("home");
    visual.activate_test_a11y();
    let scale = visual.update(|window, _| window.scale_factor());
    let row_positions = |visual: &gpui::VisualTestContext| {
        let tree = visual
            .test_a11y_tree()
            .expect("display menu accessibility tree");
        let mut rows: Vec<_> = tree
            .nodes
            .iter()
            .filter(|(_, node)| {
                node.label()
                    .is_some_and(|label| label.starts_with("Display "))
            })
            .map(|(_, node)| node.bounds().expect("display menu item bounds").y0 as f32 / scale)
            .collect();
        rows.sort_by(f32::total_cmp);
        rows
    };
    let before = row_positions(visual);
    assert_eq!(before.len(), 2);
    let pointer = gpui::point(px(100.), px(before[0] + MENU_ROW_HEIGHT / 2.));
    visual.simulate_mouse_move(pointer, None, gpui::Modifiers::none());
    visual.simulate_event(gpui::ScrollEvent {
        position: pointer,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-100.))),
        modifiers: gpui::Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    visual.settle();
    assert_eq!(
        row_positions(visual),
        before,
        "a short menu must not scroll"
    );
    visual.simulate_display_removed(gpui::DisplayId::new(12));
    visual.settle();
    assert!(!visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    visual.update(|_, cx| {
        assert_eq!(
            selected_display(cx).unwrap().1,
            cx.primary_display().unwrap().id()
        );
    });
    assert_eq!(config.get().preview.display_id, Some(12));

    for id in 11..13 {
        visual.simulate_display_added(gpui::DisplayId::new(id), None);
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        (stack, check) = bind_stack(visual, &wrapper);
    }
    for _ in 1..PREVIEW_MAX_STACK {
        visual.update(|_, cx| CapturePreviewWindow::open(cx, path.clone()));
    }
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    visual.click_at(gpui::point(px(184.), px(552.)));
    assert!(visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    let (other_id, other_generation) = visual.update(|_, cx| {
        let other = &check.read(cx).previews[1];
        (other.id, other.dismiss_token.load(Ordering::Relaxed))
    });
    assert_eq!(
        visual.update(|_, cx| dismiss_verdict(stack.into(), other_id, other_generation, cx)),
        DismissVerdict::Ready
    );
    visual.update(|_, cx| CapturePreviewWindow::open(cx, path));
    assert!(!visual.update(|_, cx| check.read(cx).display_menu.is_open(cx)));
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.simulate_mouse_move(
        gpui::point(px(24.), px(480.)),
        None,
        gpui::Modifiers::none(),
    );
    visual.click_at(gpui::point(px(24.), px(480.)));
    assert!(visual.update(|_, cx| check.read(cx).previews[0].dismiss_animation.is_some()));
}

fn polish_and_copy(path: &Path, scale_factor: f32, cx: &mut App) -> bool {
    let Some(preset) = starred_preset(cx) else {
        return false;
    };
    let Ok(bytes) = prepare_screenshot_copy(path, Some(&preset), scale_factor) else {
        return false;
    };
    crate::system::clipboard::ClipboardService::write_png(cx, bytes);
    true
}

#[herogpui::test]
fn screenshot_copy_publishes_pixels_before_dismissing(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.png");
    let source = image::RgbaImage::from_fn(320, 240, |x, y| {
        image::Rgba([(x % 256) as u8, y as u8, 64, 255])
    });
    source.save(&path).unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| {
        crate::state::set_test_state(cx, config);
        CapturePreviewWindow::open(cx, path);
    });
    cx.run_until_parked();
    let handle = stack_handle(cx)
        .and_then(|handle| handle.downcast::<CapturePreviewWindow>())
        .unwrap();
    handle
        .update(cx, |view, window, cx| {
            let id = view.previews[0].id;
            let entity = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                copy_screenshot(&entity, id, false, window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let clipboard = crate::system::clipboard::ClipboardService::read_image(cx).unwrap();
        assert_eq!(
            image::load_from_memory(&clipboard.bytes)
                .unwrap()
                .into_rgba8(),
            source
        );
        handle
            .update(cx, |view, _, _| {
                assert!(view.previews[0].dismiss_animation.is_some());
                assert!(!view.previews[0].is_busy());
            })
            .unwrap();
    });
}

#[herogpui::test]
fn polish_copy_matches_electron_at_multiple_scales(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(1600, 1000, image::Rgba([240, 80, 64, 255]))
        .save(&path)
        .unwrap();
    let odd_path = dir.path().join("odd-capture.png");
    image::RgbaImage::from_pixel(641, 361, image::Rgba([240, 80, 64, 255]))
        .save(&odd_path)
        .unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.wallpaper.presets = vec![serde_json::from_value(serde_json::json!({
            "id": "scaled", "name": "Scaled", "padding": 50,
            "corners": 12, "shadow": 0,
        }))
        .unwrap()];
        settings.wallpaper.default_preset_id = Some("scaled".into());
    });
    cx.update(|cx| crate::state::set_test_state(cx, config.clone()));
    cx.update(|cx| CapturePreviewWindow::open(cx, path.clone()));
    let preview = stack_handle(cx)
        .unwrap()
        .downcast::<CapturePreviewWindow>()
        .unwrap();
    for (path, scale, dimensions, padding) in [
        (&path, 1., (1700, 1100), 50),
        (&path, 1.25, (1726, 1126), 63),
        (&odd_path, 1.25, (767, 487), 63),
        (&path, 2., (1800, 1200), 100),
    ] {
        let copied = preview
            .update(cx, |_, window, cx| {
                window.set_scale_factor(scale);
                assert_eq!(window.scale_factor(), scale);
                assert!(polish_and_copy(path, window.scale_factor(), cx));
                let copied = crate::system::clipboard::ClipboardService::read_image(cx).unwrap();
                image::load_from_memory(&copied.bytes).unwrap().to_rgba8()
            })
            .unwrap();
        assert_eq!(copied.dimensions(), dimensions);
        assert_eq!(copied.get_pixel(padding, padding).0[3], 0);
        assert_eq!(
            copied.get_pixel(padding + 30, padding + 30).0,
            [240, 80, 64, 255]
        );
    }
    config.update(|settings| {
        settings.wallpaper.presets[0].window_frame =
            Some(crate::config::schema::WindowFrameSettings {
                style: "macos-light".into(),
            });
    });
    let framed = preview
        .update(cx, |_, window, cx| {
            window.set_scale_factor(2.);
            assert!(polish_and_copy(&path, window.scale_factor(), cx));
            let copied = crate::system::clipboard::ClipboardService::read_image(cx).unwrap();
            image::load_from_memory(&copied.bytes).unwrap().to_rgba8()
        })
        .unwrap();
    assert_eq!(framed.dimensions(), (1800, 1256));
    assert_eq!(framed.get_pixel(900, 600).0, [240, 80, 64, 255]);
    config.update(|settings| {
        settings.wallpaper.presets[0].padding = 0.;
        settings.wallpaper.presets[0].corners = 0.;
    });
    let framed_without_padding = preview
        .update(cx, |_, window, cx| {
            assert!(polish_and_copy(&path, window.scale_factor(), cx));
            let copied = crate::system::clipboard::ClipboardService::read_image(cx).unwrap();
            image::load_from_memory(&copied.bytes).unwrap().to_rgba8()
        })
        .unwrap();
    assert_eq!(framed_without_padding.dimensions(), (1600, 1056));
    assert_eq!(
        framed_without_padding.get_pixel(800, 600).0,
        [240, 80, 64, 255]
    );
}

#[herogpui::test]
fn polish_copy_matches_editor_export_at_two_x(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(640, 360, image::Rgba([240, 80, 64, 255]))
        .save(&path)
        .unwrap();
    let preset: crate::config::schema::WallpaperPreset =
        serde_json::from_value(serde_json::json!({
            "id": "scaled", "name": "Scaled", "padding": 20,
            "corners": 12, "shadow": 0,
            "windowFrame": { "style": "windows-dark" },
        }))
        .unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.wallpaper.presets = vec![preset.clone()];
        settings.wallpaper.default_preset_id = Some("scaled".into());
    });
    cx.update(|cx| crate::state::set_test_state(cx, config.clone()));
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        window.set_scale_factor(2.);
        let mut editor =
            crate::editor::window::EditorWindow::from_file(path.to_str().unwrap(), window, cx);
        editor.file_path.clear();
        crate::editor::wallpaper::apply_preset(&mut editor.wallpaper, &preset);
        editor
    });
    let (saved, copied) = cx.update(|window, cx| {
        let saved = editor.read(cx).export_png().unwrap();
        assert!(polish_and_copy(&path, window.scale_factor(), cx));
        let copied = crate::system::clipboard::ClipboardService::read_image(cx).unwrap();
        (saved, copied.bytes)
    });
    let saved = image::load_from_memory(&saved).unwrap().to_rgba8();
    let copied = image::load_from_memory(&copied).unwrap().to_rgba8();
    assert_eq!(saved.dimensions(), (720, 496));
    assert_eq!(copied, saved);

    let mut zero_padding = preset.clone();
    zero_padding.padding = 0.;
    zero_padding.corners = 0.;
    config.update(|settings| settings.wallpaper.presets[0] = zero_padding.clone());
    let (saved, copied) = cx.update(|window, cx| {
        editor.update(cx, |editor, _| {
            crate::editor::wallpaper::apply_preset(&mut editor.wallpaper, &zero_padding);
        });
        let saved = editor.read(cx).export_png().unwrap();
        assert!(polish_and_copy(&path, window.scale_factor(), cx));
        let copied = crate::system::clipboard::ClipboardService::read_image(cx).unwrap();
        (saved, copied.bytes)
    });
    let saved = image::load_from_memory(&saved).unwrap().to_rgba8();
    let copied = image::load_from_memory(&copied).unwrap().to_rgba8();
    assert_eq!(saved.dimensions(), (640, 416));
    assert_eq!(saved.get_pixel(320, 20).0, [32, 32, 32, 255]);
    assert_eq!(saved.get_pixel(320, 200).0, [240, 80, 64, 255]);
    assert_eq!(copied, saved);

    zero_padding.window_frame = Some(crate::config::schema::WindowFrameSettings {
        style: "none".into(),
    });
    zero_padding.corners = 12.;
    config.update(|settings| settings.wallpaper.presets[0] = zero_padding.clone());
    let (saved, copied) = cx.update(|window, cx| {
        editor.update(cx, |editor, _| {
            crate::editor::wallpaper::apply_preset(&mut editor.wallpaper, &zero_padding);
        });
        let saved = editor.read(cx).export_png().unwrap();
        assert!(polish_and_copy(&path, window.scale_factor(), cx));
        let copied = crate::system::clipboard::ClipboardService::read_image(cx).unwrap();
        (saved, copied.bytes)
    });
    let saved = image::load_from_memory(&saved).unwrap().to_rgba8();
    let copied = image::load_from_memory(&copied).unwrap().to_rgba8();
    assert_eq!(saved.dimensions(), (640, 360));
    assert_eq!(saved.get_pixel(0, 0).0, [0, 0, 0, 0]);
    assert_eq!(saved.get_pixel(320, 200).0, [240, 80, 64, 255]);
    assert_eq!(copied, saved);
}

#[herogpui::test]
fn polish_copy_scales_blur_and_framed_shadow(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let background = dir.path().join("background.png");
    image::RgbaImage::from_fn(80, 80, |x, _| {
        if x < 40 {
            image::Rgba([0, 0, 0, 255])
        } else {
            image::Rgba([255, 255, 255, 255])
        }
    })
    .save(&background)
    .unwrap();
    let one = dir.path().join("one.png");
    let two = dir.path().join("two.png");
    for (path, width, height) in [(&one, 160, 100), (&two, 320, 200)] {
        image::RgbaImage::from_pixel(width, height, image::Rgba([240, 80, 64, 255]))
            .save(path)
            .unwrap();
    }
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.wallpaper.presets = vec![serde_json::from_value(serde_json::json!({
            "id": "effects", "name": "Effects", "padding": 80,
            "backgroundImage": background.to_string_lossy(),
            "windowFrame": { "style": "windows-dark" },
        }))
        .unwrap()];
        settings.wallpaper.default_preset_id = Some("effects".into());
    });
    cx.update(|cx| crate::state::set_test_state(cx, config.clone()));
    let mut images = Vec::new();
    for (path, scale) in [(&one, 1.), (&two, 2.)] {
        for (blur, shadow) in [(0., 0.), (30., 0.), (30., 70.)] {
            config.update(|settings| {
                settings.wallpaper.presets[0].background_blur = Some(blur);
                settings.wallpaper.presets[0].shadow = shadow;
            });
            images.push(cx.update(|cx| {
                assert!(polish_and_copy(path, scale, cx));
                let copied = crate::system::clipboard::ClipboardService::read_image(cx).unwrap();
                image::load_from_memory(&copied.bytes).unwrap().to_rgba8()
            }));
        }
    }
    let blur_delta: u64 = (140..180)
        .flat_map(|x| (20..60).map(move |y| (x, y)))
        .map(|(x, y)| {
            u64::from(images[0].get_pixel(x, y)[0].abs_diff(images[1].get_pixel(x, y)[0]))
        })
        .sum();
    let shadow_delta: u64 = (180..220)
        .flat_map(|x| (209..235).map(move |y| (x, y)))
        .map(|(x, y)| {
            u64::from(images[1].get_pixel(x, y)[0].abs_diff(images[2].get_pixel(x, y)[0]))
        })
        .sum();
    assert!(blur_delta > 10_000, "background blur had no visible effect");
    assert!(shadow_delta > 5_000, "frame shadow had no visible effect");
    let half_blur =
        image::imageops::resize(&images[4], 320, 288, image::imageops::FilterType::Triangle);
    let half_shadow =
        image::imageops::resize(&images[5], 320, 288, image::imageops::FilterType::Triangle);
    let blur_error: u64 = (140..180)
        .flat_map(|x| (20..60).map(move |y| (x, y)))
        .map(|(x, y)| {
            u64::from(images[1].get_pixel(x, y)[0].abs_diff(half_blur.get_pixel(x, y)[0]))
        })
        .sum();
    let shadow_error: u64 = (180..220)
        .flat_map(|x| (209..235).map(move |y| (x, y)))
        .map(|(x, y)| {
            u64::from(images[2].get_pixel(x, y)[0].abs_diff(half_shadow.get_pixel(x, y)[0]))
        })
        .sum();
    assert!(blur_error < 4_800, "scaled blur differs: {blur_error}");
    assert!(
        shadow_error < 3_120,
        "scaled shadow differs: {shadow_error}"
    );
}

fn stack_handle(cx: &mut gpui::TestAppContext) -> Option<AnyWindowHandle> {
    cx.update(|cx| registry::handle(WindowKind::CapturePreview, cx))
}

#[test]
fn stack_height_preserves_card_size_and_shadow_gutters() {
    assert_eq!(
        preview_stack_height(1),
        PREVIEW_HEIGHT + PREVIEW_SHADOW_PADDING * 2.0
    );
    assert_eq!(
        preview_stack_height(2),
        PREVIEW_HEIGHT * 2.0 + PREVIEW_STACK_GAP + PREVIEW_SHADOW_PADDING * 2.0
    );
    assert_eq!(
        preview_stack_height(3),
        PREVIEW_HEIGHT * 3.0 + PREVIEW_STACK_GAP * 2.0 + PREVIEW_SHADOW_PADDING * 2.0
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_capture_preview_viewport_fits_small_work_areas() {
    for (width, height) in [(800., 610.), (800., 600.), (640., 480.), (180., 120.)] {
        let display = Bounds::new(
            gpui::point(px(-800.), px(-300.)),
            size(px(width), px(height)),
        );
        for corner in [
            PreviewCorner::TopLeft,
            PreviewCorner::TopRight,
            PreviewCorner::BottomLeft,
            PreviewCorner::BottomRight,
        ] {
            let viewport = preview_fitted_stack_bounds(display, corner, PREVIEW_MAX_STACK);
            assert!(
                viewport.left() >= display.left()
                    && viewport.right() <= display.right()
                    && viewport.top() >= display.top()
                    && viewport.bottom() <= display.bottom(),
                "{corner:?} preview {viewport:?} must fit {display:?}"
            );
            assert_eq!(
                viewport.size,
                size(
                    px(width.min(PREVIEW_WIDTH + PREVIEW_SHADOW_PADDING * 2.)),
                    px(height.min(preview_stack_height(PREVIEW_MAX_STACK))),
                )
            );
        }
    }
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn a_short_preview_viewport_scrolls_to_the_clipped_card_controls(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    store.update(|config| {
        config.preview.corner = "bottom-right".into();
        config.preview.auto_dismiss = false;
    });
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(20, 20, image::Rgba([64, 112, 192, 255]))
        .save(&path)
        .unwrap();
    cx.update(|cx| {
        crate::state::set_test_state(cx, store);
        for _ in 0..PREVIEW_MAX_STACK {
            CapturePreviewWindow::open(cx, path.clone());
        }
    });
    cx.run_until_parked();
    let stack = stack_handle(cx).unwrap();
    let handle = stack.downcast::<CapturePreviewWindow>().unwrap();
    let newest = handle
        .update(cx, |view, _, _| view.previews.last().unwrap().id)
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(stack, cx);
    visual.simulate_resize(size(px(208.), px(480.)));
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    let scroll_offset = |visual: &mut gpui::VisualTestContext| {
        handle
            .update(visual, |view, _, _| {
                view.viewport_scroll.as_ref().unwrap().1.offset().y
            })
            .unwrap()
    };
    assert_eq!(scroll_offset(&mut visual), px(-124.));
    visual.simulate_resize(size(px(208.), px(360.)));
    visual.settle();
    assert_eq!(scroll_offset(&mut visual), px(-244.));

    visual.simulate_event(gpui::ScrollEvent {
        position: gpui::point(px(100.), px(240.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(320.))),
        modifiers: gpui::Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    visual.settle();
    assert_eq!(scroll_offset(&mut visual), px(0.));
    visual.simulate_resize(size(px(208.), px(480.)));
    visual.settle();
    assert_eq!(scroll_offset(&mut visual), px(0.));

    let oldest = handle
        .update(&mut visual, |view, _, _| view.previews[0].id)
        .unwrap();
    let oldest_close: &'static str =
        Box::leak(format!("preview-close-{oldest}-tooltip-trigger").into_boxed_str());
    visual.simulate_resize(size(px(208.), px(360.)));
    visual.update(|window, _| window.activate_window());
    visual.settle();
    assert_eq!(scroll_offset(&mut visual), px(0.));
    visual.press("tab");
    visual.executor().advance_clock(Duration::from_millis(500));
    let bounds = visual.expect(oldest_close);
    assert!(
        bounds.top() >= px(0.) && bounds.bottom() < px(360.),
        "{bounds:?}"
    );
    assert!(scroll_offset(&mut visual) < px(0.));
    assert!(
        visual.update(|window, cx| {
            let overlay =
                gpui::Background::from(crate::theme::vars::active_theme(cx).popover_surface);
            let scale = window.scale_factor();
            window.painted_quads().into_iter().any(|quad| {
                quad.background == overlay
                    && (31. ..=35.).contains(&(quad.bounds.size.height.0 / scale))
                    && quad.bounds.top().0 >= 0.
                    && quad.bounds.bottom().0 <= f32::from(window.viewport_size().height) * scale
            })
        }),
        "the focused action's keyboard label must also be visible"
    );
    let close_focus = visual.update(|window, cx| window.focused(cx)).unwrap();
    visual.simulate_resize(size(px(128.), px(100.)));
    let bounds = visual.expect(oldest_close);
    assert!(
        bounds.top() >= px(0.) && bounds.bottom() <= px(100.),
        "{bounds:?}"
    );
    assert_eq!(
        visual.update(|window, cx| window.focused(cx)),
        Some(close_focus.clone())
    );
    let oldest_delete: &'static str =
        Box::leak(format!("preview-delete-{oldest}-tooltip-trigger").into_boxed_str());
    visual.press("tab");
    let bounds = visual.expect(oldest_delete);
    assert!(
        bounds.left() >= px(0.) && bounds.right() <= px(128.),
        "{bounds:?}"
    );
    assert!(
        bounds.top() >= px(0.) && bounds.bottom() <= px(100.),
        "{bounds:?}"
    );
    assert_ne!(
        visual.update(|window, cx| window.focused(cx)),
        Some(close_focus)
    );
    visual.simulate_resize(size(px(208.), px(480.)));
    visual.settle();
    visual.click_at(gpui::point(px(100.), px(12.)));
    visual.simulate_event(gpui::ScrollEvent {
        position: gpui::point(px(100.), px(240.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(320.))),
        modifiers: gpui::Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    visual.simulate_resize(size(px(208.), px(480.)));
    visual.settle();

    let close = gpui::point(px(25.), px(25.));
    visual.simulate_mouse_move(close, None, gpui::Modifiers::none());
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    visual.click_at(close);
    visual
        .executor()
        .advance_clock(Duration::from_millis(PREVIEW_EXIT_MS + 1));
    visual.settle();
    handle
        .update(&mut visual, |view, _, _| {
            assert_eq!(view.previews.len(), PREVIEW_MAX_STACK - 1);
            assert!(view.previews.iter().all(|preview| preview.id != newest));
        })
        .unwrap();
    assert!(path.is_file());
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn clipped_capture_preview_gets_its_full_dismiss_delay_after_scrolling_into_view(
    cx: &mut gpui::TestAppContext,
) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    store.update(|config| {
        config.preview.corner = "bottom-right".into();
        config.preview.auto_dismiss = false;
        config.preview.auto_dismiss_seconds = 2.;
    });
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(20, 20, image::Rgba([64, 112, 192, 255]))
        .save(&path)
        .unwrap();
    let project = dir.path().join("Take.poratake");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        crate::video::project::recording_video_path(&project),
        include_bytes!("../../ui/parity/fixtures/capture.mov"),
    )
    .unwrap();
    cx.update(|cx| {
        crate::state::set_test_state(cx, store.clone());
        for _ in 1..PREVIEW_MAX_STACK {
            CapturePreviewWindow::open(cx, path.clone());
        }
        CapturePreviewWindow::open_video(cx, project, None);
    });
    cx.run_until_parked();
    let stack = stack_handle(cx).unwrap();
    let handle = stack.downcast::<CapturePreviewWindow>().unwrap();
    let mut visual = gpui::VisualTestContext::from_window(stack, cx);
    visual.simulate_resize(size(px(208.), px(300.)));
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    let (id, token, hidden_frame) = handle
        .update(&mut visual, |view, window, _| {
            let newest = view.previews.last().unwrap();
            assert!(view.preview_is_clipped(newest, window));
            assert!(newest.video.as_ref().unwrap().frames_released);
            (
                newest.id,
                newest.dismiss_token.clone(),
                newest.image.clone().expect("initial video frame"),
            )
        })
        .unwrap();
    store.update(|config| config.preview.auto_dismiss = true);
    visual.update(|_, cx| schedule_auto_dismiss(stack, id, cx, token));
    visual.settle();
    let current_frame = |visual: &mut gpui::VisualTestContext| {
        handle
            .update(visual, |view, _, _| {
                view.previews
                    .iter()
                    .find(|preview| preview.id == id)
                    .unwrap()
                    .image
                    .clone()
                    .unwrap()
            })
            .unwrap()
    };
    let pending = |visual: &mut gpui::VisualTestContext| {
        handle
            .update(visual, |view, _, _| {
                view.previews
                    .iter()
                    .any(|preview| preview.id == id && preview.dismiss_animation.is_none())
            })
            .unwrap()
    };
    visual.executor().advance_clock(Duration::from_secs(3));
    visual.settle();
    assert!(
        pending(&mut visual),
        "a completely clipped card must stay available"
    );
    assert!(
        Arc::ptr_eq(&hidden_frame, &current_frame(&mut visual)),
        "a completely clipped card must stop decoding frames"
    );

    visual.simulate_event(gpui::ScrollEvent {
        position: gpui::point(px(100.), px(240.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(400.))),
        modifiers: gpui::Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    visual.settle();
    assert!(
        !Arc::ptr_eq(&hidden_frame, &current_frame(&mut visual)),
        "a revealed card must decode frames again without a playback tick"
    );
    visual
        .executor()
        .advance_clock(Duration::from_millis(1_999));
    visual.settle();
    assert!(pending(&mut visual), "the revealed card gets a full delay");
    handle
        .update(&mut visual, |view, _, _| {
            let preview = view
                .previews
                .iter()
                .find(|preview| preview.id == id)
                .unwrap();
            assert!(!preview.video.as_ref().unwrap().frames_released);
        })
        .unwrap();
    visual.executor().advance_clock(Duration::from_millis(1));
    visual.settle();
    assert!(!pending(&mut visual));
    assert!(path.is_file());
}

#[test]
fn fitted_stack_keeps_each_card_at_the_same_screen_position() {
    let display = Bounds {
        origin: gpui::point(px(-1920.), px(100.)),
        size: size(px(1920.), px(1080.)),
    };
    for corner in [
        PreviewCorner::TopLeft,
        PreviewCorner::TopRight,
        PreviewCorner::BottomLeft,
        PreviewCorner::BottomRight,
    ] {
        let bottom = matches!(
            corner,
            PreviewCorner::BottomLeft | PreviewCorner::BottomRight
        );
        let full = preview_fitted_stack_bounds(display, corner, PREVIEW_MAX_STACK);
        for count in 1..=PREVIEW_MAX_STACK {
            let fitted = preview_fitted_stack_bounds(display, corner, count);
            let offset = if bottom {
                preview_stack_height(PREVIEW_MAX_STACK) - preview_stack_height(count)
            } else {
                0.0
            };
            assert_eq!(fitted.size.height, px(preview_stack_height(count)));
            assert_eq!(fitted.left(), full.left());
            for index in 0..count {
                let full_y = full.top() + px(preview_layout_y(index, bottom));
                let fitted_y = fitted.top() + px(preview_layout_y(index, bottom) - offset);
                assert_eq!(fitted_y, full_y);
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn moving_the_preview_to_another_display_keeps_pending_work(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    let display = gpui::DisplayId::new(42);
    cx.simulate_display_added(display, None);
    store.update(|config| {
        config.preview.auto_dismiss = false;
        config.preview.display_id = Some(42);
    });
    cx.update(|cx| crate::state::set_test_state(cx, store.clone()));
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(20, 20, image::Rgba([64, 112, 192, 255]))
        .save(&path)
        .unwrap();

    cx.update(|cx| {
        assert_eq!(selected_display(cx).unwrap().1, display);
        CapturePreviewWindow::open(cx, path.clone());
        CapturePreviewWindow::open(cx, path.clone());
    });
    cx.run_until_parked();
    let original = stack_handle(cx).unwrap();
    let (survivor, pending_owner) = original
        .downcast::<CapturePreviewWindow>()
        .unwrap()
        .update(cx, |view, window, cx| {
            let dismissed = view.previews[0].id;
            begin_remove_preview(view, dismissed, DismissBehavior::Automatic, window, cx);
            view.previews[1].busy = true;
            (view.previews[1].id, cx.entity().downgrade())
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_display_removed(display);
    cx.run_until_parked();
    cx.update(|cx| {
        let _ = pending_owner.update(cx, |view, _| {
            if let Some(preview) = view
                .previews
                .iter_mut()
                .find(|preview| preview.id == survivor)
            {
                preview.busy = false;
            }
        });
    });
    cx.executor()
        .advance_clock(Duration::from_millis(PREVIEW_EXIT_MS + 1));
    cx.run_until_parked();

    let current = stack_handle(cx).unwrap();
    current
        .downcast::<CapturePreviewWindow>()
        .unwrap()
        .update(cx, |view, _, cx| {
            assert_eq!(view.previews.len(), 1);
            assert_eq!(view.previews[0].id, survivor);
            assert!(
                !view.previews[0].busy,
                "the pending preview action must finish"
            );
            assert_eq!(
                selected_display(cx).unwrap().1,
                cx.primary_display().unwrap().id()
            );
        })
        .unwrap();
    assert_eq!(current, original);
    assert_eq!(store.get().preview.display_id, Some(42));
    assert!(path.is_file());
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn preview_window_grows_and_shrinks_with_its_stack(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    store.update(|config| config.preview.auto_dismiss = false);
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(20, 20, image::Rgba([64, 112, 192, 255]))
        .save(&path)
        .unwrap();

    for count in 1..=3 {
        cx.update(|cx| CapturePreviewWindow::open(cx, path.clone()));
        cx.run_until_parked();
        let handle = stack_handle(cx).unwrap();
        handle
            .update(cx, |_, window, cx| {
                window.bounds_changed(cx);
                assert_eq!(
                    window.viewport_size().height,
                    px(preview_stack_height(count))
                );
            })
            .unwrap();
    }
    let handle = stack_handle(cx)
        .unwrap()
        .downcast::<CapturePreviewWindow>()
        .unwrap();
    handle
        .update(cx, |view, window, cx| {
            let id = view.previews[0].id;
            remove_preview_now(view, id, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            window.bounds_changed(cx);
            assert_eq!(window.viewport_size().height, px(preview_stack_height(2)));
        })
        .unwrap();
}

#[test]
fn fixed_stack_slots_anchor_to_the_selected_edge() {
    let step = PREVIEW_HEIGHT + PREVIEW_STACK_GAP;
    assert_eq!(preview_layout_y(0, false), PREVIEW_SHADOW_PADDING);
    assert_eq!(
        preview_layout_y(2, false),
        PREVIEW_SHADOW_PADDING + step * 2.0
    );
    assert_eq!(
        preview_layout_y(0, true),
        PREVIEW_SHADOW_PADDING + step * 3.0
    );
    assert_eq!(preview_layout_y(2, true), PREVIEW_SHADOW_PADDING + step);
}

#[test]
fn layout_motion_is_time_based() {
    let now = Instant::now();
    let animation = LayoutAnimation {
        from: 0.0,
        to: 100.0,
        started: now - Duration::from_millis(PREVIEW_MOVE_MS / 2),
        duration_ms: PREVIEW_MOVE_MS,
    };
    let (position, animating) = layout_position(animation, now);
    assert!((position - 75.0).abs() < 0.01);
    assert!(animating);
}

#[test]
fn newer_layout_invalidates_an_older_region_completion() {
    let mut view = CapturePreviewWindow {
        previews: Vec::new(),
        revealed: false,
        layout_generation: 0,
        #[cfg(target_os = "macos")]
        pointer_inside: false,
        #[cfg(target_os = "macos")]
        keyboard_controls: false,
        #[cfg(target_os = "macos")]
        pending_keyboard_tab: None,
        #[cfg(target_os = "macos")]
        viewport_scroll: None,
        display_menu: crate::ui::menu::MenuHandle::new(),
        tooltip_presenter: crate::ui::tooltip::NativeTooltipPresenter::new("capture-preview"),
        _display_observer: None,
        _visibility_observer: None,
    };
    let first = start_layout_transition(&mut view, true, Instant::now());
    let second = start_layout_transition(&mut view, true, Instant::now());
    assert_ne!(first, second);
    assert_eq!(view.layout_generation, second);
}

#[test]
fn controls_hide_once_an_operation_finishes() {
    assert!(CapturePreviewWindow::show_controls(true, false, false));
    assert!(CapturePreviewWindow::show_controls(false, true, false));
    assert!(!CapturePreviewWindow::show_controls(false, false, false));
    assert!(!CapturePreviewWindow::show_controls(true, true, true));
}

#[test]
fn a_finished_preview_blocks_the_auto_dismiss_timer() {
    assert_eq!(
        dismiss_state(4, 4, false, false, true),
        DismissVerdict::Blocked
    );
    assert_eq!(
        dismiss_state(4, 4, false, false, false),
        DismissVerdict::Ready
    );
}

#[test]
fn the_finished_badge_zooms_in_from_half_size_over_its_enter_duration() {
    let started = Instant::now();
    assert_eq!(
        crate::ui::preview::finished_zoom(finished_progress(started, started)),
        crate::ui::preview::FINISHED_ZOOM_FROM
    );
    let half = started + Duration::from_millis(crate::ui::preview::FINISHED_ENTER_MS / 2);
    assert!((finished_progress(started, half) - 0.5).abs() < 0.01);
    let done = started + Duration::from_millis(crate::ui::preview::FINISHED_ENTER_MS * 2);
    assert_eq!(finished_progress(started, done), 1.0);
    assert_eq!(crate::ui::preview::finished_zoom(1.0), 1.0);
}

#[test]
fn export_progress_reads_back_as_a_clamped_fraction() {
    let progress = Arc::new(AtomicU32::new(0));
    assert_eq!(export_fraction(&progress), 0.0);
    progress.store(250, Ordering::Relaxed);
    assert_eq!(export_fraction(&progress), 0.25);
    progress.store(4000, Ordering::Relaxed);
    assert_eq!(export_fraction(&progress), 1.0);
}

#[test]
fn copying_an_unpolished_srgb_png_keeps_the_file_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let image = image::RgbaImage::from_fn(12, 8, |x, y| {
        image::Rgba([(x * 20) as u8, (y * 30) as u8, 120, 255])
    });
    let plain = directory.path().join("plain.png");
    let bytes = crate::render::images::encode_srgb_png(&image).unwrap();
    std::fs::write(&plain, &bytes).unwrap();
    assert_eq!(prepare_screenshot_copy(&plain, None, 1.0).unwrap(), bytes);

    let untagged = directory.path().join("untagged.png");
    image.save(&untagged).unwrap();
    assert_eq!(
        prepare_screenshot_copy(&untagged, None, 1.0).unwrap(),
        bytes
    );
}

#[test]
fn export_progress_reports_only_visible_steps() {
    let progress = AtomicU32::new(0);
    let changes = (0..=10_000)
        .filter(|frame| super::store_export_progress(&progress, *frame as f32 / 10_000.0))
        .count();
    assert_eq!(changes, 200);
    assert_eq!(progress.load(Ordering::Relaxed), 1000);
    assert!(!super::store_export_progress(&progress, 2.0));
}

#[test]
fn the_video_playhead_loops_over_the_duration() {
    assert_eq!(super::looped_playhead(1.0, 10.0), 1.0);
    assert_eq!(super::looped_playhead(12.5, 10.0), 2.5);
    assert_eq!(super::looped_playhead(5.0, 0.0), 0.0);
    assert_eq!(super::looped_playhead(5.0, f64::NAN), 0.0);
}

#[test]
fn video_thumbnail_decodes_cover_the_card_at_every_aspect_ratio() {
    let decode_size = |width, height| {
        super::video_thumbnail_decode_size(crate::video::decoder::VideoInfo {
            width,
            height,
            ..Default::default()
        })
    };
    for (width, height) in [
        (1920, 1080),
        (3840, 2160),
        (1080, 1920),
        (3840, 600),
        (900, 3840),
    ] {
        let limit = decode_size(width, height).unwrap();
        let (decoded_width, decoded_height) =
            crate::video::decoder::resolve_decode_dimensions(width, height, Some(limit));
        assert!(decoded_width < width && decoded_height < height);
        assert!(f64::from(decoded_width) >= f64::from(PREVIEW_WIDTH) * 2.9);
        assert!(f64::from(decoded_height) >= f64::from(PREVIEW_HEIGHT) * 2.9);
    }
    for (width, height) in [(320, 180), (3840, 400), (0, 0)] {
        assert_eq!(decode_size(width, height), None);
    }
}

#[test]
fn video_thumbnail_initial_max_size_bounds_4k_frames() {
    let initial = super::video_thumbnail_initial_max_size();
    let (decoded_width, decoded_height) =
        crate::video::decoder::resolve_decode_dimensions(3840, 2160, Some(initial));
    assert!(decoded_width < 3840 && decoded_height < 2160);
    assert!(f64::from(decoded_width) >= f64::from(PREVIEW_WIDTH));
    assert!(f64::from(decoded_height) >= f64::from(PREVIEW_HEIGHT));
}

#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", ignore = "requires development FFmpeg")]
#[test]
fn quick_video_export_completes_when_uncancelled() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("take.poratake");
    std::fs::create_dir_all(&project).unwrap();
    let recording = crate::video::project::recording_video_path(&project);
    let mut encoder = crate::video::encoder::Encoder::create(
        &recording,
        crate::video::encoder::Settings {
            width: 160,
            height: 90,
            frame_rate: 12,
            bitrate: 1_000_000,
            has_audio: false,
        },
    )
    .unwrap();
    for _ in 0..12 {
        encoder
            .write_frame([40u8, 120, 220, 255].repeat(160 * 90))
            .unwrap();
    }
    encoder.finish().unwrap();

    let progress = Arc::new(AtomicU32::new(0));
    let (progress_changed, _progress_changes) = smol::channel::bounded(1);
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (result, cancelled) =
        super::run_quick_video_export(project, progress, progress_changed, cancel);
    assert!(!cancelled);
    let output = result.expect("uncancelled quick export should succeed");
    assert!(output.is_file());
    assert!(std::fs::metadata(&output).unwrap().len() > 0);
}

#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", ignore = "requires development FFmpeg")]
#[test]
fn quick_video_export_aborts_when_cancelled_and_cleans_output() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("take.poratake");
    std::fs::create_dir_all(&project).unwrap();
    let recording = crate::video::project::recording_video_path(&project);
    let mut encoder = crate::video::encoder::Encoder::create(
        &recording,
        crate::video::encoder::Settings {
            width: 160,
            height: 90,
            frame_rate: 12,
            bitrate: 1_000_000,
            has_audio: false,
        },
    )
    .unwrap();
    for _ in 0..24 {
        encoder
            .write_frame([220u8, 80, 40, 255].repeat(160 * 90))
            .unwrap();
    }
    encoder.finish().unwrap();

    let (state, _) =
        crate::windows::video_editor::model::load_state_with_camera_segments_presence(&project);
    let expected_output = crate::video::export::default_output_path(&project, &state);
    let progress = Arc::new(AtomicU32::new(0));
    let (progress_changed, _progress_changes) = smol::channel::bounded(1);
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (result, cancelled) =
        super::run_quick_video_export(project, progress, progress_changed, cancel);
    assert!(cancelled);
    assert!(result.is_err() || !expected_output.exists());
    assert!(!expected_output.exists());
}

#[test]
fn a_decoded_frame_cover_fits_the_thumbnail() {
    let frame = crate::video::decoder::DecodedFrame {
        width: 4,
        height: 2,
        bgra: vec![10u8; 4 * 4 * 2].into(),
    };
    assert!(super::video_thumbnails(&frame, false).is_some());
    let empty = crate::video::decoder::DecodedFrame {
        width: 0,
        height: 0,
        bgra: Vec::new().into(),
    };
    assert!(super::video_thumbnails(&empty, true).is_none());
}

#[test]
fn video_thumbnails_preserve_the_cover_crop_and_alpha() {
    for (width, height) in [
        (3840, 2160),
        (2160, 3840),
        (1543, 663),
        (663, 1543),
        (200, 140),
        (7, 5),
        (3, 7),
    ] {
        let pixels = image::RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([
                (x.wrapping_mul(7) % 256) as u8,
                (y.wrapping_mul(11) % 256) as u8,
                ((x + y).wrapping_mul(3) % 256) as u8,
                ((x + y) % 256) as u8,
            ])
        });
        let expected = image::DynamicImage::ImageRgba8(pixels.clone())
            .resize_to_fill(
                PREVIEW_WIDTH as u32,
                PREVIEW_HEIGHT as u32,
                image::imageops::FilterType::Triangle,
            )
            .into_rgba8();
        let mut rgba = expected.clone();
        for pixel in rgba.as_mut().as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let blurred = blur_thumbnail(&rgba).unwrap();
        let source = crate::video::decoder::DecodedFrame {
            width,
            height,
            bgra: pixels.into_raw().into(),
        };
        let (thumbnail, no_blur) = video_thumbnails(&source, false).unwrap();
        assert_eq!(thumbnail.as_bytes(0), Some(expected.as_raw().as_slice()));
        assert!(no_blur.is_none());
        let (thumbnail, actual_blur) = video_thumbnails(&source, true).unwrap();
        assert_eq!(thumbnail.as_bytes(0), Some(expected.as_raw().as_slice()));
        assert_eq!(actual_blur.unwrap().as_bytes(0), blurred.as_bytes(0));
    }
}

#[test]
fn video_hover_blur_matches_the_screenshot_thumbnail() {
    let directory = tempfile::tempdir().unwrap();
    for (width, height) in [(320, 180), (180, 320)] {
        let path = directory.path().join("frame.png");
        let pixels = image::RgbaImage::from_fn(width, height, |x, y| {
            let value = if (x / 12 + y / 12) % 2 == 0 { 0 } else { 255 };
            image::Rgba([value, 80, 255 - value, 255])
        });
        pixels.save(&path).unwrap();
        let mut bgra = pixels.into_raw();
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let frame = crate::video::decoder::DecodedFrame {
            width,
            height,
            bgra: bgra.into(),
        };
        let (thumbnail, blurred) = super::video_thumbnails(&frame, true).unwrap();
        let (screenshot, screenshot_blurred) =
            super::build_preview_thumbnails(super::decode_preview_fallback(&path).unwrap());
        let blurred = blurred.unwrap();
        assert_eq!(thumbnail.as_bytes(0), screenshot.unwrap().as_bytes(0));
        assert_eq!(blurred.as_bytes(0), screenshot_blurred.unwrap().as_bytes(0));
        assert_ne!(thumbnail.as_bytes(0), blurred.as_bytes(0));
        let (native_thumb, native_blur) = load_preview_thumbnails(&path);
        let native_thumb = native_thumb.unwrap();
        let native_blur = native_blur.unwrap();
        assert_eq!(native_thumb.size(0), thumbnail.size(0));
        assert_eq!(native_blur.size(0), blurred.size(0));
        assert_ne!(native_thumb.as_bytes(0), native_blur.as_bytes(0));
        assert!(super::video_thumbnails(&frame, false).unwrap().1.is_none());
    }
}

#[test]
fn video_thumbnails_streaming_reuses_surface_ids_with_monotonic_revisions() {
    let source = crate::video::decoder::DecodedFrame {
        width: 320,
        height: 180,
        bgra: vec![100u8; 320 * 180 * 4].into(),
    };
    let surface_id = gpui::RenderImage::allocate_id();
    let blurred_surface_id = gpui::RenderImage::allocate_id();
    let revision = AtomicU64::new(0);

    let (first, first_blur) = super::video_thumbnails_streaming(
        &source,
        false,
        surface_id,
        blurred_surface_id,
        &revision,
    )
    .unwrap();
    assert_eq!(first.id, surface_id);
    assert_eq!(first.revision(), 1);
    assert!(first_blur.is_none());

    let (second, second_blur) =
        super::video_thumbnails_streaming(&source, true, surface_id, blurred_surface_id, &revision)
            .unwrap();
    assert_eq!(second.id, surface_id);
    assert_eq!(second.revision(), 2);
    let second_blur = second_blur.unwrap();
    assert_eq!(second_blur.id, blurred_surface_id);
    assert_eq!(second_blur.revision(), 2);
}

#[test]
fn single_decode_thumbnails_match_the_previous_two_decode_output() {
    let directory = tempfile::tempdir().unwrap();
    for (index, (width, height, translucent)) in
        [(640, 360, false), (90, 240, true), (180, 180, true)]
            .into_iter()
            .enumerate()
    {
        let path = directory.path().join(format!("fixture-{index}.png"));
        let fixture = image::RgbaImage::from_fn(width, height, |x, y| {
            let alpha = if translucent {
                ((x + y) % 5 * 63) as u8
            } else {
                255
            };
            image::Rgba([
                (x.wrapping_mul(7) % 256) as u8,
                (y.wrapping_mul(11) % 256) as u8,
                ((x + y).wrapping_mul(3) % 256) as u8,
                alpha,
            ])
        });
        fixture.save(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let expected_thumbnail = render_thumbnail(
            image::load_from_memory(&bytes)
                .unwrap()
                .resize_to_fill(
                    PREVIEW_WIDTH as u32,
                    PREVIEW_HEIGHT as u32,
                    image::imageops::FilterType::Triangle,
                )
                .to_rgba8(),
        );
        let mut expected_blur = image::load_from_memory(&bytes)
            .unwrap()
            .resize_to_fill(
                PREVIEW_WIDTH as u32,
                PREVIEW_HEIGHT as u32,
                image::imageops::FilterType::Triangle,
            )
            .to_rgba8();
        let mut pixmap = crate::editor::export::from_rgba(&expected_blur).unwrap();
        crate::render::blur::blur(&mut pixmap, BLUR_SIGMA);
        expected_blur = crate::editor::export::to_rgba(&pixmap);
        let expected_blur = render_thumbnail(expected_blur);

        let (fallback_thumb, fallback_blur) =
            super::build_preview_thumbnails(super::decode_preview_fallback(&path).unwrap());
        assert_eq!(
            fallback_thumb.unwrap().as_bytes(0),
            expected_thumbnail.as_bytes(0),
            "thumbnail pixels differ for {width}x{height}, translucent={translucent}"
        );
        assert_eq!(
            fallback_blur.unwrap().as_bytes(0),
            expected_blur.as_bytes(0),
            "blurred pixels differ for {width}x{height}, translucent={translucent}"
        );

        let (thumbnail, blurred) = load_preview_thumbnails(&path);
        let thumbnail = thumbnail.unwrap();
        let blurred = blurred.unwrap();
        assert_eq!(thumbnail.size(0), expected_thumbnail.size(0));
        assert_eq!(blurred.size(0), expected_blur.size(0));
        let mut rgba = thumbnail.as_bytes(0).unwrap().to_vec();
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let reblurred = super::blur_thumbnail(
            &image::RgbaImage::from_raw(PREVIEW_WIDTH as u32, PREVIEW_HEIGHT as u32, rgba).unwrap(),
        )
        .unwrap();
        assert_eq!(
            blurred.as_bytes(0),
            reblurred.as_bytes(0),
            "single-decode blur differs for {width}x{height}, translucent={translucent}"
        );
    }
}

#[herogpui::test]
fn open_video_stacks_a_recording_preview(cx: &mut gpui::TestAppContext) {
    use crate::config::store::ConfigStore;

    let dir = tempfile::tempdir().expect("temp dir");
    let project = dir.path().join("Take 1.poratake");
    std::fs::create_dir(&project).expect("project dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    cx.update(|cx| CapturePreviewWindow::open_video(cx, project.clone(), None));
    cx.run_until_parked();

    let kinds = stack_handle(cx)
        .and_then(|stack| stack.downcast::<CapturePreviewWindow>())
        .and_then(|handle| {
            handle
                .update(cx, |view, _, _| {
                    view.previews
                        .iter()
                        .map(|preview| {
                            assert!(!preview.thumbnail_loading);
                            assert!(preview.dismiss_token.load(Ordering::Relaxed) > 0);
                            (preview.kind, preview.path.clone())
                        })
                        .collect::<Vec<_>>()
                })
                .ok()
        })
        .expect("stack window");
    assert_eq!(kinds, vec![(super::PreviewKind::Video, project)]);
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn video_preview_decodes_its_first_frame_before_the_playback_tick(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("Take.poratake");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        crate::video::project::recording_video_path(&project),
        include_bytes!("../../ui/parity/fixtures/capture.mov"),
    )
    .unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| {
        crate::state::set_test_state(cx, config);
        CapturePreviewWindow::open_video(cx, project, None);
        let handle = registry::handle(WindowKind::CapturePreview, cx)
            .and_then(|handle| handle.downcast::<CapturePreviewWindow>())
            .unwrap();
        handle
            .update(cx, |view, _, _| {
                let preview = &view.previews[0];
                assert!(preview.thumbnail_loading);
                assert_eq!(preview.dismiss_token.load(Ordering::Relaxed), 0);
            })
            .unwrap();
    });
    cx.run_until_parked();

    let stack = stack_handle(cx)
        .and_then(|stack| stack.downcast::<CapturePreviewWindow>())
        .unwrap();
    let redraw = |cx: &mut gpui::TestAppContext, current: &gpui::RenderImage| {
        cx.update(|cx| {
            cx.update_window(stack.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                assert!(window.has_image_atlas_entry(current));
            })
            .unwrap();
        });
    };
    let first = stack
        .update(cx, |view, _, _| {
            let preview = &view.previews[0];
            assert!(!preview.thumbnail_loading);
            assert!(preview.dismiss_token.load(Ordering::Relaxed) > 0);
            preview.image.clone()
        })
        .unwrap()
        .expect("the video thumbnail should be ready");
    redraw(cx, &first);

    cx.simulate_window_visibility_change(stack.into(), gpui::WindowVisibility::Hidden);
    cx.run_until_parked();
    stack
        .update(cx, |view, _, _| {
            let preview = &view.previews[0];
            assert!(preview.video.as_ref().unwrap().frames_released);
            assert!(Arc::ptr_eq(preview.image.as_ref().unwrap(), &first));
        })
        .unwrap();
    cx.simulate_window_visibility_change(stack.into(), gpui::WindowVisibility::Visible);
    cx.run_until_parked();
    let resumed = stack
        .update(cx, |view, _, _| {
            let preview = &view.previews[0];
            assert!(!preview.video.as_ref().unwrap().frames_released);
            preview.image.clone().unwrap()
        })
        .unwrap();
    assert!(!Arc::ptr_eq(&resumed, &first));
    assert_eq!(resumed.id, first.id);
    assert!(resumed.revision() > first.revision());
    redraw(cx, &resumed);

    stack
        .update(cx, |view, _, _| view.previews[0].busy = true)
        .unwrap();

    cx.executor().advance_clock(super::VIDEO_PLAYBACK_TICK);
    cx.run_until_parked();
    let (id, blurred) = stack
        .update(cx, |view, _, _| {
            let preview = &view.previews[0];
            (
                preview.id,
                preview.blurred.clone().expect("blurred playback frame"),
            )
        })
        .unwrap();
    assert_ne!(blurred.id, resumed.id);
    assert!(blurred.revision() > resumed.revision());
    redraw(cx, &blurred);

    let decoder = stack
        .update(cx, |view, window, cx| {
            let preview = &view.previews[0];
            let decoder = Arc::downgrade(&preview.video.as_ref().unwrap().decoder);
            let displayed = preview.image.clone().unwrap();
            begin_remove_preview(view, id, DismissBehavior::PreserveControls, window, cx);
            let dismissing = &view.previews[0];
            assert!(dismissing.dismiss_animation.is_some());
            assert!(dismissing.video.is_none());
            assert!(Arc::ptr_eq(dismissing.image.as_ref().unwrap(), &displayed));
            assert!(Arc::ptr_eq(dismissing.blurred.as_ref().unwrap(), &blurred));
            decoder
        })
        .unwrap();
    assert!(
        decoder.upgrade().is_none(),
        "dismissal retained the decoder"
    );

    cx.update(|cx| CapturePreviewWindow::open_video(cx, dir.path().join("Other.poratake"), None));
    stack
        .update(cx, |view, window, cx| {
            super::remove_preview_now(view, id, window, cx);
            assert_eq!(view.previews.len(), 1);
        })
        .unwrap();
    cx.update(|cx| {
        cx.update_window(stack.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            assert!(!window.has_image_atlas_entry(&resumed));
            assert!(!window.has_image_atlas_entry(&blurred));
        })
        .unwrap();
    });
}

#[test]
fn interactive_dismissal_preserves_controls_after_window_hover_ends() {
    let now = Instant::now();
    let mut preview = CapturePreview {
        id: 1,
        kind: super::PreviewKind::Screenshot,
        path: PathBuf::new(),
        image: None,
        thumbnail_loading: false,
        thumbnail_cancel: None,
        thumbnail_generation: 0,
        #[cfg(all(test, feature = "parity"))]
        thumbnail_ready: None,
        blurred: None,
        video: None,
        export_cancel: None,
        hover_progress: 0.75,
        last_frame: Some(now),
        hovered: true,
        busy: false,
        deleting: false,
        copying: false,
        finalizing: false,
        completed: None,
        export_progress: None,
        dismiss_token: Arc::new(AtomicU64::new(0)),
        #[cfg(target_os = "macos")]
        dismiss_viewport_clipped: Cell::new(false),
        entered_at: now,
        layout_y: None,
        layout_animation: None,
        dismiss_animation: None,
    };
    preview.dismiss_animation = Some(start_dismiss_animation(
        &preview,
        DismissBehavior::PreserveControls,
        now,
    ));

    assert_eq!(
        CapturePreviewWindow::control_frame(&mut preview, false, false, false, now),
        (true, 0.75, false)
    );
}

#[test]
fn canceled_or_removed_thumbnail_generation_cannot_be_applied() {
    let now = Instant::now();
    let path = PathBuf::from("capture.png");
    let (cancel, canceled) = smol::channel::bounded(1);
    let mut preview = CapturePreview {
        id: 71,
        kind: PreviewKind::Screenshot,
        path: path.clone(),
        image: None,
        thumbnail_loading: true,
        thumbnail_cancel: Some(cancel),
        thumbnail_generation: 9,
        #[cfg(all(test, feature = "parity"))]
        thumbnail_ready: None,
        blurred: None,
        video: None,
        export_cancel: None,
        hover_progress: 0.0,
        last_frame: None,
        hovered: false,
        busy: false,
        deleting: false,
        copying: false,
        finalizing: false,
        completed: None,
        export_progress: None,
        dismiss_token: Arc::new(AtomicU64::new(0)),
        #[cfg(target_os = "macos")]
        dismiss_viewport_clipped: Cell::new(false),
        entered_at: now,
        layout_y: None,
        layout_animation: None,
        dismiss_animation: None,
    };
    assert!(thumbnail_preview_matches(&preview, 71, &path, 9));

    cancel_thumbnail_load(&mut preview);

    assert!(canceled.try_recv().is_ok());
    assert!(!thumbnail_preview_matches(&preview, 71, &path, 9));
    assert!(thumbnail_preview_mut(&mut [], 71, &path, 9).is_none());
}

#[test]
fn thumbnail_decode_gate_is_one_slot_per_app() {
    let mut first_app = gpui::HeadlessAppContext::with_platform(
        Arc::new(gpui::NoopTextSystem),
        Arc::new(()),
        || Ok(None),
    );
    let slots = first_app.update(preview_thumbnail_decode_slots);
    let same_app_slots = first_app.update(preview_thumbnail_decode_slots);
    assert!(Arc::ptr_eq(&slots, &same_app_slots));

    let mut second_app = gpui::HeadlessAppContext::with_platform(
        Arc::new(gpui::NoopTextSystem),
        Arc::new(()),
        || Ok(None),
    );
    let other_app_slots = second_app.update(preview_thumbnail_decode_slots);
    assert!(!Arc::ptr_eq(&slots, &other_app_slots));

    smol::block_on(async {
        let first = slots.acquire().await;
        let mut second = std::pin::pin!(slots.acquire());
        assert!(smol::future::poll_once(second.as_mut()).await.is_none());
        drop(first);
        assert!(smol::future::poll_once(second.as_mut()).await.is_some());
    });
}

#[cfg(feature = "parity")]
#[test]
fn queued_thumbnail_cancel_and_reopen_reuses_the_app_decode_gate() {
    let directory = tempfile::tempdir().unwrap();
    let first_path = directory.path().join("first.png");
    let second_path = directory.path().join("second.png");
    image::RgbaImage::new(32, 24).save(&first_path).unwrap();
    image::RgbaImage::new(24, 32).save(&second_path).unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    let mut cx = gpui::HeadlessAppContext::with_platform(
        Arc::new(gpui::NoopTextSystem),
        Arc::new(()),
        || Ok(None),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let _reveal_guard = HeadlessPreviewRevealGuard::enter();
    let decode_slots = cx.update(preview_thumbnail_decode_slots);
    let held_slot = smol::block_on(decode_slots.acquire());

    cx.update(|cx| CapturePreviewWindow::open(cx, first_path));
    cx.run_until_parked();
    let first_handle = cx
        .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
        .expect("first preview stack");
    assert!(first_handle
        .downcast::<CapturePreviewWindow>()
        .unwrap()
        .update(&mut cx, |view, _, _| view.previews[0].thumbnail_loading)
        .unwrap());
    first_handle
        .downcast::<CapturePreviewWindow>()
        .unwrap()
        .update(&mut cx, |view, window, cx| {
            for preview in &mut view.previews {
                cancel_thumbnail_load(preview);
            }
            view.previews.clear();
            registry::forget(WindowKind::CapturePreview, cx);
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();

    cx.update(|cx| CapturePreviewWindow::open(cx, second_path));
    cx.run_until_parked();
    let second_handle = cx
        .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
        .expect("reopened preview stack");
    let ready = second_handle
        .downcast::<CapturePreviewWindow>()
        .unwrap()
        .update(&mut cx, |view, _, _| {
            assert!(view.previews[0].thumbnail_loading);
            view.previews[0].thumbnail_ready.take().unwrap()
        })
        .unwrap();
    drop(held_slot);
    cx.run_until_parked();

    assert!(ready.try_recv().is_ok());
    assert!(second_handle
        .downcast::<CapturePreviewWindow>()
        .unwrap()
        .update(&mut cx, |view, _, _| {
            !view.previews[0].thumbnail_loading && view.previews[0].image.is_some()
        })
        .unwrap());
}

/// The whole point of the transition is that it takes 200ms, so a full
/// second of frames must not overshoot and a single frame must not jump.
#[test]
fn the_hover_transition_takes_two_hundred_milliseconds() {
    // 200ms in one go is exactly the whole way.
    assert_eq!(step_hover(0.0, 1.0, 0.200), 1.0);
    // Half the duration is half the distance.
    assert_eq!(step_hover(0.0, 1.0, 0.100), 0.5);
    // A 60fps frame moves 16.6ms worth, not the whole distance.
    let frame = step_hover(0.0, 1.0, 1.0 / 60.0);
    assert!(frame > 0.08 && frame < 0.09, "one frame moved {frame}");
}

/// `transition-transform` animates out as well as in, and neither
/// direction may overshoot its target.
#[test]
fn the_hover_transition_reverses_and_never_overshoots() {
    assert_eq!(step_hover(1.0, 0.0, 0.200), 0.0, "eases back out");
    assert_eq!(step_hover(0.5, 0.0, 10.0), 0.0, "a long frame clamps at 0");
    assert_eq!(step_hover(0.5, 1.0, 10.0), 1.0, "and clamps at 1");
    assert_eq!(step_hover(0.3, 0.3, 0.016), 0.3, "already there, no drift");
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn covering_a_preview_cancels_pending_hover_tooltips(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(20, 20, image::Rgba([64, 112, 192, 255]))
        .save(&path)
        .unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|config| config.preview.auto_dismiss = false);
    cx.update(|cx| {
        crate::state::set_test_state(cx, config);
        CapturePreviewWindow::open(cx, path);
    });
    cx.run_until_parked();
    let window = stack_handle(cx).unwrap();
    let stack = window.downcast::<CapturePreviewWindow>().unwrap();
    stack
        .update(cx, |view, window, _| {
            view.pointer_inside = true;
            view.previews[0].hovered = true;
            view.tooltip_presenter
                .show_for_test("close".into(), "Close preview".into(), window);
            assert!(view.tooltip_presenter.active_content().is_some());
        })
        .unwrap();
    cx.simulate_window_visibility_change(window, gpui::WindowVisibility::Hidden);
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    stack
        .update(cx, |view, window, _| {
            assert!(!view.preview_window_hovered(window));
            assert!(view.tooltip_presenter.active_content().is_none());
        })
        .unwrap();
    assert_eq!(crate::windows::scroll_capture::test_native_tooltip(), None);

    cx.simulate_window_visibility_change(window, gpui::WindowVisibility::Visible);
    cx.run_until_parked();
    assert_eq!(crate::windows::scroll_capture::test_native_tooltip(), None);
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn covered_preview_gets_its_dismiss_delay_after_becoming_visible(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(20, 20, image::Rgba([64, 112, 192, 255]))
        .save(&path)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    store.update(|config| {
        config.preview.auto_dismiss = true;
        config.preview.auto_dismiss_seconds = 2.0;
    });
    cx.update(|cx| {
        crate::state::set_test_state(cx, store);
        CapturePreviewWindow::open(cx, path.clone());
    });
    cx.run_until_parked();
    let window = stack_handle(cx).unwrap();
    let stack = window.downcast::<CapturePreviewWindow>().unwrap();
    let active = |cx: &mut gpui::TestAppContext| {
        stack
            .update(cx, |view, _, _| view.active_preview_count())
            .unwrap_or(0)
    };

    cx.executor().advance_clock(Duration::from_secs(1));
    cx.simulate_window_visibility_change(window, gpui::WindowVisibility::Hidden);
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    assert_eq!(active(cx), 1, "the covered card must stay available");

    cx.simulate_window_visibility_change(window, gpui::WindowVisibility::Visible);
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(1_900));
    cx.run_until_parked();
    assert_eq!(active(cx), 1, "the revealed card gets a full delay");
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(active(cx), 0);
    assert!(path.is_file());
}

#[herogpui::test]
fn the_preview_closes_itself_when_the_dismiss_timer_elapses(cx: &mut gpui::TestAppContext) {
    use crate::config::store::ConfigStore;

    let dir = tempfile::tempdir().expect("temp dir");
    let store = std::sync::Arc::new(
        ConfigStore::load_at(dir.path().join("config.json")).expect("load config"),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));

    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(60, 40, image::Rgba([10, 20, 30, 255]))
        .save(&path)
        .expect("write capture");

    for _ in 0..PREVIEW_MAX_STACK {
        cx.update(|cx| CapturePreviewWindow::open(cx, path.clone()));
        cx.run_until_parked();
    }
    let handle = stack_handle(cx).expect("the preview opened the shared stack window");
    handle
        .downcast::<CapturePreviewWindow>()
        .expect("preview stack")
        .update(cx, |view, _, _| {
            view.previews.first_mut().expect("oldest preview").hovered = true;
        })
        .expect("hover oldest preview");
    cx.update(|cx| CapturePreviewWindow::open(cx, path.clone()));
    cx.run_until_parked();
    let (
        total,
        active,
        oldest_id,
        oldest_hovered,
        survivor_id,
        survivor_started,
        layout_generation,
    ) = handle
        .downcast::<CapturePreviewWindow>()
        .expect("preview stack")
        .update(cx, |view, _, _| {
            let oldest = view.previews.first().expect("oldest preview");
            let survivor = view
                .previews
                .iter()
                .find(|preview| {
                    preview.dismiss_animation.is_none() && preview.layout_animation.is_some()
                })
                .expect("moving survivor");
            (
                view.previews.len(),
                view.active_preview_count(),
                oldest.id,
                oldest.hovered,
                survivor.id,
                survivor.layout_animation.expect("layout animation").started,
                view.layout_generation,
            )
        })
        .expect("read preview stack");
    assert_eq!(total, PREVIEW_MAX_STACK + 1);
    assert_eq!(active, PREVIEW_MAX_STACK);
    assert!(oldest_hovered);
    let (started_after_removal, generation_after_removal) = handle
        .downcast::<CapturePreviewWindow>()
        .expect("preview stack")
        .update(cx, |view, window, cx| {
            remove_preview_now(view, oldest_id, window, cx);
            let survivor = view
                .previews
                .iter()
                .find(|preview| preview.id == survivor_id)
                .expect("survivor remains");
            (
                survivor.layout_animation.expect("layout animation").started,
                view.layout_generation,
            )
        })
        .expect("remove oldest preview");
    assert_eq!(started_after_removal, survivor_started);
    assert_eq!(generation_after_removal, layout_generation);

    cx.executor().advance_clock(Duration::from_secs(11));
    cx.run_until_parked();
    cx.executor()
        .advance_clock(Duration::from_millis(PREVIEW_EXIT_MS));
    cx.run_until_parked();
    assert!(
        handle.update(cx, |_, _, _| ()).is_err(),
        "the preview must dismiss after the configured delay"
    );
}

#[herogpui::test]
fn an_out_of_range_dismiss_delay_keeps_the_preview_open(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let config_path = directory.path().join("config.json");
    std::fs::write(
        &config_path,
        r#"{"preview":{"autoDismiss":true,"autoDismissSeconds":1e40}}"#,
    )
    .unwrap();
    let store = Arc::new(crate::config::store::ConfigStore::load_at(config_path).unwrap());
    assert_eq!(store.get().preview.auto_dismiss_seconds, 1e40);
    let path = directory.path().join("capture.png");
    image::RgbaImage::new(20, 20).save(&path).unwrap();

    cx.update(|cx| {
        crate::state::set_test_state(cx, store);
        CapturePreviewWindow::open(cx, path);
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();

    let window = stack_handle(cx)
        .unwrap()
        .downcast::<CapturePreviewWindow>()
        .unwrap();
    assert_eq!(
        window
            .update(cx, |view, _, _| view.active_preview_count())
            .unwrap(),
        1
    );
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn auto_dismiss_waits_for_unfocused_pointer_exit(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(60, 40, image::Rgba([10, 20, 30, 255]))
        .save(&path)
        .unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.preview.auto_dismiss = true;
        settings.preview.auto_dismiss_seconds = 1.0;
    });
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
        CapturePreviewWindow::open(cx, path.clone());
    });
    let handle = stack_handle(cx)
        .unwrap()
        .downcast::<CapturePreviewWindow>()
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
    visual.settle();
    visual.simulate_mouse_move(
        gpui::point(px(100.), px(60.)),
        None,
        gpui::Modifiers::none(),
    );
    visual.settle();
    assert!(handle
        .update(&mut visual, |view, _, _| view.pointer_inside
            && view.previews[0].hovered)
        .unwrap());
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    assert!(
        handle.update(cx, |_, _, _| ()).is_ok(),
        "hover must hold the preview open"
    );
    visual.simulate_event(gpui::MouseExitEvent {
        position: gpui::point(px(210.), px(60.)),
        pressed_button: None,
        modifiers: gpui::Modifiers::none(),
    });
    visual.settle();
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    cx.executor()
        .advance_clock(Duration::from_millis(PREVIEW_EXIT_MS));
    cx.run_until_parked();
    assert!(
        handle.update(cx, |_, _, _| ()).is_err(),
        "preview must close after exit"
    );
    assert!(
        path.is_file(),
        "automatic dismissal must preserve the source image"
    );
}

#[herogpui::test]
fn hidden_preview_starts_its_dismiss_delay_after_reveal(cx: &mut gpui::TestAppContext) {
    use crate::config::store::ConfigStore;

    let dir = tempfile::tempdir().expect("temp dir");
    let store = std::sync::Arc::new(
        ConfigStore::load_at(dir.path().join("config.json")).expect("load config"),
    );
    store.update(|config| {
        config.preview.auto_dismiss = true;
        config.preview.auto_dismiss_seconds = 3.0;
    });
    cx.update(|cx| crate::state::set_test_state(cx, store));

    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(60, 40, image::Rgba([10, 20, 30, 255]))
        .save(&path)
        .expect("write capture");
    cx.update(|cx| CapturePreviewWindow::open(cx, path.clone()));
    cx.run_until_parked();
    let handle = stack_handle(cx)
        .expect("the preview opened the shared stack window")
        .downcast::<CapturePreviewWindow>()
        .expect("preview stack");
    handle
        .update(cx, |view, _, _| {
            view.revealed = false;
            for preview in &view.previews {
                preview.dismiss_token.fetch_add(1, Ordering::Relaxed);
            }
        })
        .expect("delay preview reveal");

    cx.update(|cx| CapturePreviewWindow::open(cx, path));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    assert_eq!(
        handle
            .update(cx, |view, _, _| view.active_preview_count())
            .unwrap(),
        2,
        "hidden previews must not consume their dismiss delay"
    );

    let view = handle.root(cx).expect("preview stack root");
    let any_handle: AnyWindowHandle = handle.into();
    cx.update(|cx| reveal_preview_stack_view(any_handle, view, cx));
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    cx.executor()
        .advance_clock(Duration::from_millis(PREVIEW_EXIT_MS));
    cx.run_until_parked();
    assert!(
        handle.update(cx, |_, _, _| ()).is_err(),
        "both hidden previews must start their full dismiss delay after reveal"
    );
}

#[test]
fn auto_dismiss_is_blocked_by_interaction() {
    assert_eq!(
        [
            dismiss_state(4, 4, true, true, false),
            dismiss_state(4, 4, false, false, true),
        ],
        [DismissVerdict::Blocked, DismissVerdict::Blocked]
    );
}

#[test]
fn stale_auto_dismiss_generation_is_gone() {
    assert_eq!(
        dismiss_state(5, 4, false, false, false),
        DismissVerdict::Gone
    );
}

#[test]
fn leaving_the_stack_unblocks_auto_dismiss() {
    assert_eq!(
        dismiss_state(4, 4, true, false, false),
        DismissVerdict::Ready
    );
    assert_eq!(
        dismiss_state(4, 4, false, false, false),
        DismissVerdict::Ready
    );
}

#[test]
fn window_exit_and_reentry_gate_the_stored_hover() {
    let stored_hover = true;
    let visible = [false, true].map(|window_hovered| {
        CapturePreviewWindow::show_controls(stored_hover && window_hovered, false, false)
    });
    assert_eq!(visible, [false, true]);
}

#[test]
fn stale_preview_viewport_cannot_reveal() {
    let bounds = Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(
            px(PREVIEW_WIDTH + PREVIEW_SHADOW_PADDING * 2.0),
            px(preview_stack_height(PREVIEW_MAX_STACK)),
        ),
    };
    assert!(!preview_viewport_ready(size(px(400.0), px(300.0)), bounds));
    assert!(preview_viewport_ready(bounds.size, bounds));
}

#[test]
fn destructive_controls_hover_destructive_and_the_rest_hover_primary() {
    let source = include_str!("../capture_preview.rs");
    let control_call = |id: &str| {
        let marker = format!("(\"{id}\", id),");
        source
            .split_once(&marker)
            .unwrap_or_else(|| panic!("missing {id}"))
            .1
            .split_once("cx.listener")
            .unwrap_or_else(|| panic!("missing {id} listener"))
            .0
    };

    for id in ["preview-close", "preview-delete"] {
        assert!(control_call(id).contains("theme.destructive,"), "{id}");
    }
    for id in ["preview-copy", "preview-upload"] {
        assert!(control_call(id).contains("theme.primary,"), "{id}");
    }
    let display = source
        .split_once("let owner = format!(\"preview-display-menu-")
        .unwrap_or_else(|| panic!("missing preview-display-menu"))
        .1
        .split_once("cx.stop_propagation")
        .unwrap_or_else(|| panic!("missing display menu listener"))
        .0;
    assert!(
        display.contains("theme.primary,"),
        "display menu hover is primary"
    );
    assert!(
        control_call("preview-show-in-folder").contains("theme.primary,"),
        "preview-show-in-folder"
    );

    let pill = include_str!("../../ui/preview.rs")
        .split_once("pub fn pill")
        .expect("pill helper")
        .1
        .split_once("fn chip")
        .expect("pill helper body")
        .0;
    assert!(pill.contains("theme.primary,"));
}

fn open_hovered_screenshot_preview<'a>(
    cx: &'a mut gpui::TestAppContext,
    dir: &tempfile::TempDir,
) -> (
    gpui::Entity<CapturePreviewWindow>,
    &'a mut gpui::VisualTestContext,
    &'static str,
    gpui::Point<Pixels>,
) {
    use herogpui::test::TestWindowExt;

    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(60, 40, image::Rgba([10, 20, 30, 255]))
        .save(&path)
        .unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.preview.corner = "top-right".into();
        settings.preview.auto_dismiss = false;
    });
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
        CapturePreviewWindow::open(cx, path);
    });
    let stack = stack_handle(cx)
        .unwrap()
        .downcast::<CapturePreviewWindow>()
        .unwrap();
    let preview = stack.update(cx, |_, _, cx| cx.entity()).unwrap();
    let check = preview.clone();
    let (_, visual) = herogpui::test::open_window(cx, |_, _| HoveredPreview { preview });
    visual.simulate_resize(preview_stack_size(PREVIEW_MAX_STACK));
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.settle();
    visual.simulate_mouse_move(
        gpui::point(px(100.), px(70.)),
        None,
        gpui::Modifiers::none(),
    );
    visual.executor().advance_clock(Duration::from_millis(250));
    visual.settle();
    let id = visual.update(|_, cx| check.read(cx).previews[0].id);
    let close_selector: &'static str =
        Box::leak(format!("preview-close-{id}-tooltip-trigger").into_boxed_str());
    let close_point = visual
        .debug_bounds(close_selector)
        .expect("Close control must render while hovered")
        .center();
    (check, visual, close_selector, close_point)
}

#[herogpui::test]
fn mouse_down_on_preview_icon_keeps_controls_until_drag_starts(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let (preview, visual, close_selector, close_point) = open_hovered_screenshot_preview(cx, &dir);

    visual.simulate_mouse_move(close_point, None, gpui::Modifiers::none());
    visual.settle();
    visual.simulate_mouse_down(close_point, MouseButton::Left, gpui::Modifiers::none());
    visual.settle();
    visual.simulate_mouse_move(
        close_point,
        Some(MouseButton::Left),
        gpui::Modifiers::none(),
    );
    visual.settle();
    visual.simulate_mouse_move(
        gpui::point(close_point.x + px(1.), close_point.y),
        Some(MouseButton::Left),
        gpui::Modifiers::none(),
    );
    visual.settle();

    assert!(!visual.update(|_, cx| cx.has_active_drag()));
    assert!(visual.update(|_, cx| preview.read(cx).previews[0].hovered));
    assert!(visual.debug_bounds(close_selector).is_some());

    visual.simulate_mouse_move(
        gpui::point(close_point.x + px(12.), close_point.y),
        Some(MouseButton::Left),
        gpui::Modifiers::none(),
    );
    visual.settle();

    assert!(visual.update(|_, cx| cx.has_active_drag()));
    assert!(!visual.update(|_, cx| preview.read(cx).previews[0].hovered));
    assert!(visual.debug_bounds(close_selector).is_none());

    visual.simulate_mouse_up(
        gpui::point(close_point.x + px(12.), close_point.y),
        MouseButton::Left,
        gpui::Modifiers::none(),
    );
    visual.settle();
    visual.executor().advance_clock(Duration::from_millis(250));
    visual.settle();

    assert!(!visual.update(|_, cx| cx.has_active_drag()));
    assert!(visual.update(|_, cx| preview.read(cx).previews[0].dismiss_animation.is_none()));
    assert!(visual.update(|_, cx| preview.read(cx).previews[0].hovered));
    assert!(visual.debug_bounds(close_selector).is_some());
}

#[herogpui::test]
fn mouse_down_with_stationary_move_still_clicks_preview_icon(cx: &mut gpui::TestAppContext) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let (preview, visual, _, close_point) = open_hovered_screenshot_preview(cx, &dir);

    visual.simulate_mouse_move(close_point, None, gpui::Modifiers::none());
    visual.settle();
    visual.simulate_mouse_down(close_point, MouseButton::Left, gpui::Modifiers::none());
    visual.settle();
    visual.simulate_mouse_move(
        close_point,
        Some(MouseButton::Left),
        gpui::Modifiers::none(),
    );
    visual.settle();
    visual.simulate_mouse_up(close_point, MouseButton::Left, gpui::Modifiers::none());
    visual.settle();

    assert!(visual.update(|_, cx| preview.read(cx).previews[0].dismiss_animation.is_some()));
}

#[test]
fn direct_video_preview_capabilities_differ_from_studio_bundles() {
    let png = Path::new("/tmp/shot.png");
    let mp4 = Path::new("/tmp/clip.mp4");
    let mkv = Path::new("/tmp/clip.mkv");
    let studio = Path::new("/tmp/take.poratake");

    assert!(!is_direct_video_preview(PreviewKind::Screenshot, png));
    assert!(allows_external_file_drag(PreviewKind::Screenshot, png));
    assert!(allows_cloud_upload(PreviewKind::Screenshot, png));

    for direct in [mp4, mkv] {
        assert!(is_direct_video_preview(PreviewKind::Video, direct));
        assert!(allows_external_file_drag(PreviewKind::Video, direct));
        assert!(allows_cloud_upload(PreviewKind::Video, direct));
    }

    assert!(!is_direct_video_preview(PreviewKind::Video, studio));
    assert!(!allows_external_file_drag(PreviewKind::Video, studio));
    assert!(!allows_cloud_upload(PreviewKind::Video, studio));
}

#[herogpui::test]
fn direct_video_preview_renders_cloud_upload_and_avoids_export_pills_during_upload(
    cx: &mut gpui::TestAppContext,
) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|settings| {
        settings.preview.auto_dismiss = false;
        settings.preview.corner = "bottom-right".into();
    });
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
    });
    let direct_path = dir.path().join("direct.mp4");
    std::fs::write(&direct_path, b"mp4").unwrap();
    let studio_path = dir.path().join("studio.poratake");
    std::fs::create_dir(&studio_path).unwrap();
    let now = Instant::now();
    let make_video = |path: PathBuf| CapturePreview {
        id: 1,
        kind: PreviewKind::Video,
        path,
        image: None,
        thumbnail_loading: false,
        thumbnail_cancel: None,
        thumbnail_generation: 0,
        #[cfg(all(test, feature = "parity"))]
        thumbnail_ready: None,
        blurred: None,
        video: None,
        export_cancel: None,
        hover_progress: 0.0,
        last_frame: None,
        hovered: false,
        busy: false,
        deleting: false,
        copying: false,
        finalizing: false,
        completed: None,
        export_progress: None,
        dismiss_token: Arc::new(AtomicU64::new(0)),
        #[cfg(target_os = "macos")]
        dismiss_viewport_clipped: Cell::new(false),
        entered_at: now,
        layout_y: None,
        layout_animation: None,
        dismiss_animation: None,
    };
    let preview = cx.update(|cx| {
        cx.new(|_| CapturePreviewWindow {
            previews: vec![make_video(direct_path.clone())],
            revealed: true,
            layout_generation: 0,
            #[cfg(target_os = "macos")]
            pointer_inside: false,
            #[cfg(target_os = "macos")]
            keyboard_controls: false,
            #[cfg(target_os = "macos")]
            pending_keyboard_tab: None,
            #[cfg(target_os = "macos")]
            viewport_scroll: None,
            display_menu: crate::ui::menu::MenuHandle::new(),
            tooltip_presenter: crate::ui::tooltip::NativeTooltipPresenter::new("capture-preview"),
            _display_observer: None,
            _visibility_observer: None,
        })
    });
    let (_wrapper, visual) = herogpui::test::open_window(cx, |_, _| HoveredPreview {
        preview: preview.clone(),
    });
    visual.simulate_resize(size(px(208.), px(604.)));
    visual.settle();
    visual.simulate_mouse_move(
        gpui::point(px(100.), px(500.)),
        None,
        gpui::Modifiers::none(),
    );
    visual.executor().advance_clock(Duration::from_millis(250));
    visual.settle();

    assert!(visual
        .debug_bounds("preview-upload-1-tooltip-trigger")
        .is_some());
    assert!(visual
        .debug_bounds("preview-copy-video-1-tooltip-trigger")
        .is_some());
    assert!(visual
        .debug_bounds("preview-show-in-folder-1-tooltip-trigger")
        .is_some());

    preview.update(visual, |view, cx| {
        view.previews[0].busy = true;
        cx.notify();
    });
    visual.settle();
    assert!(visual
        .debug_bounds("preview-exporting-1-tooltip-trigger")
        .is_none());
    assert!(visual
        .debug_bounds("preview-cancel-export-1-tooltip-trigger")
        .is_none());

    preview.update(visual, |view, cx| {
        view.previews[0].busy = false;
        view.previews[0].path = studio_path;
        cx.notify();
    });
    visual.settle();
    assert!(visual
        .debug_bounds("preview-upload-1-tooltip-trigger")
        .is_none());
}
