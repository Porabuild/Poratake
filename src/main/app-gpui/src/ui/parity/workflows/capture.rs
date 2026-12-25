use gpui::{AppContext, MouseButton, MouseDownEvent, PlatformInput};
#[cfg(windows)]
use gpui::{MouseMoveEvent, MouseUpEvent};
use herogpui::gpui;
use poratake_daemon_common::geometry::CaptureRect;

use crate::editor::window::EditorWindow;

use super::super::{
    event, point, px, settle, size, take_notifications, HeadlessAppContext, Modifiers, Path,
};
#[cfg(target_os = "macos")]
use super::accept_fixture_barrier;
use super::annotation::annotate_capture_roundtrip;
#[cfg(target_os = "macos")]
use super::recording::screenshot_destination_failure_and_retry;
#[cfg(windows)]
use super::recording::wait_for_icon_restoration;
#[cfg(windows)]
use super::select_all_in_one_mode;
use super::{
    area_picker, open_verified_capture_editor, select_area, select_area_rect, verify_saved_capture,
    SELECTED_RECT,
};

pub(in crate::ui::parity) fn selection_captures(
    cx: &mut HeadlessAppContext,
    output: &Path,
    scratch: &Path,
) {
    #[cfg(target_os = "macos")]
    let display = cx.update(|cx| {
        let display = cx.primary_display().unwrap();
        let bounds = crate::system::work_area::display_bounds(display.as_ref());
        let scale = crate::capture::overlay::display_scale_factor(display.as_ref(), cx);
        crate::capture::overlay::physical_rect(bounds, scale)
    });
    #[cfg(not(target_os = "macos"))]
    let display = CaptureRect {
        x: 0,
        y: 0,
        width: 3840,
        height: 2160,
    };
    for (kind, start, rect) in [
        (
            "window",
            crate::capture::start_window_capture as fn(&mut gpui::App),
            SELECTED_RECT,
        ),
        (
            "area",
            crate::capture::start_area_capture as fn(&mut gpui::App),
            SELECTED_RECT,
        ),
        (
            "display",
            crate::capture::start_all_in_one as fn(&mut gpui::App),
            display,
        ),
    ] {
        for (name, freeze, color) in [
            ("live", false, [240, 80, 64, 255]),
            ("frozen", true, [64, 112, 192, 255]),
            ("freeze-failed", true, [240, 80, 64, 255]),
            ("freeze-unavailable", true, [240, 80, 64, 255]),
        ] {
            let captures = scratch.join(format!("{kind}-{name}"));
            std::fs::create_dir_all(&captures).unwrap();
            let sentinel = format!("clipboard before {kind}-{name}");
            std::fs::write(
                output.join("capture-fixture.json"),
                serde_json::to_vec(&serde_json::json!({
                    "freeze": name,
                    "rect": rect,
                    "windowId": (kind == "window").then_some(43),
                    "expectedExcludedWindowIds": (cfg!(target_os = "macos") && kind != "window")
                        .then_some(crate::capture::overlay::PARITY_OVERLAY_WINDOW_IDS),
                }))
                .unwrap(),
            )
            .unwrap();
            cx.update(|cx| {
                crate::state::state(cx).config.update(|config| {
                    config.storage.screenshots_path = captures.to_string_lossy().into_owned();
                    config.screenshot.freeze_screen = freeze;
                    config.screenshot.show_preview = true;
                    config.preview.corner = "bottom-right".into();
                    config.screenshot.hide_desktop_icons = false;
                    config.screenshot.capture_to_clipboard = false;
                    config.screenshot.auto_copy_to_clipboard = kind == "area";
                    config.all_in_one.remember_choices = true;
                    config.all_in_one.last_mode = "screenshot".into();
                    config.all_in_one.last_targets.screenshot = "screen".into();
                });
                crate::system::clipboard::ClipboardService::write_text(cx, sentinel.clone());
                start(cx);
            });
            cx.run_until_parked();
            let picker = area_picker(cx);
            if kind == "area" {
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
            if kind == "area" && name == "live" {
                let editor = open_verified_capture_editor(
                    cx,
                    output,
                    &captures,
                    (rect, color),
                    "workflow-area-live",
                );
                let source = std::fs::read_dir(&captures)
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path();
                annotate_capture_roundtrip(cx, editor, &source, scratch);
            } else {
                verify_saved_capture(
                    cx,
                    output,
                    &captures,
                    (rect, color),
                    &format!("workflow-{kind}-{name}"),
                );
            }
            if kind == "area" {
                let path = std::fs::read_dir(&captures)
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path();
                let clipboard = cx.update(|cx| {
                    crate::system::clipboard::ClipboardService::read_image(cx).unwrap()
                });
                assert_eq!(
                    image::load_from_memory(&clipboard.bytes)
                        .unwrap()
                        .to_rgba8(),
                    image::open(path).unwrap().to_rgba8(),
                    "{kind}-{name}: the copied pixels must match the saved capture"
                );
            } else {
                assert_eq!(
                    cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
                    Some(sentinel),
                    "{kind}-{name}: disabled automatic copy must not change the clipboard"
                );
            }
        }
    }

    let service_config = cx.update(|cx| crate::state::state(cx).config.clone());
    let previous_capture_settings = service_config.get();
    let captures = scratch.join("freeze-release-retry");
    std::fs::create_dir_all(&captures).unwrap();
    let release_failed_state = output.join("freeze-release-failed.json");
    let release_succeeded_state = output.join("freeze-release-succeeded.json");
    for path in [&release_failed_state, &release_succeeded_state] {
        let _ = std::fs::remove_file(path);
    }
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&serde_json::json!({
            "freeze": "frozen",
            "releaseFailure": "once",
            "rect": SELECTED_RECT,
            "windowId": null,
        }))
        .unwrap(),
    )
    .unwrap();
    let release_retry_before = super::super::daemon_fixture::calls(output).len();
    take_notifications();
    cx.update(|cx| {
        service_config.update(|config| {
            config.storage.screenshots_path = captures.to_string_lossy().into_owned();
            config.screenshot.freeze_screen = true;
            config.screenshot.hide_desktop_icons = false;
            config.screenshot.show_preview = true;
            config.screenshot.capture_to_clipboard = false;
            config.screenshot.auto_copy_to_clipboard = false;
        });
        crate::capture::start_area_capture(cx);
    });
    cx.run_until_parked();
    let picker = area_picker(cx);
    select_area(cx, picker);
    cx.run_until_parked();
    assert!(!cx.update(crate::capture::overlay::parity_is_active));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&release_failed_state).unwrap())
            .unwrap()["frozen"],
        true,
        "the fake daemon must retain its frozen state after the first release failure"
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(
            &std::fs::read(&release_succeeded_state).unwrap()
        )
        .unwrap()["frozen"],
        false,
        "the immediate retry must release the daemon's frozen state"
    );
    assert!(
        take_notifications().is_empty(),
        "successful release retry must not surface a capture failure"
    );
    let release_retry_calls = super::super::daemon_fixture::calls(output);
    let release_retry_calls = &release_retry_calls[release_retry_before..];
    let freeze_index = release_retry_calls
        .iter()
        .position(|call| call["module"] == "freeze-screen" && call["method"] == "freeze")
        .expect("the screenshot selection must freeze first");
    let capture_index = release_retry_calls
        .iter()
        .position(|call| call["module"] == "screenshot" && call["method"] == "capture-area")
        .expect("the screenshot must be captured");
    assert_eq!(release_retry_calls[capture_index]["params"]["cached"], true);
    let releases: Vec<_> = release_retry_calls
        .iter()
        .enumerate()
        .filter(|(_, call)| call["module"] == "freeze-screen" && call["method"] == "release")
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        releases.len(),
        2,
        "the failed release must be retried immediately"
    );
    assert!(
        freeze_index < capture_index && capture_index < releases[0] && releases[0] < releases[1]
    );
    verify_saved_capture(
        cx,
        scratch,
        &captures,
        (SELECTED_RECT, [64, 112, 192, 255]),
        "post-capture freeze release retry",
    );
    let next_selector_before = super::super::daemon_fixture::calls(output).len();
    cx.update(|cx| {
        crate::capture::start_area_selection(
            crate::capture::intent::CaptureIntent::ScrollCapture,
            cx,
        )
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(crate::capture::overlay::active_intents_for_test),
        [crate::capture::intent::CaptureIntent::ScrollCapture],
        "a live selector must open after release retry succeeds"
    );
    assert!(
        !super::super::daemon_fixture::calls(output)[next_selector_before..]
            .iter()
            .any(|call| call["module"] == "freeze-screen" && call["method"] == "freeze")
    );
    cx.update(crate::capture::overlay::close_all);
    cx.run_until_parked();
    service_config.update(|config| {
        config.storage.screenshots_path =
            previous_capture_settings.storage.screenshots_path.clone();
        config.screenshot.freeze_screen = previous_capture_settings.screenshot.freeze_screen;
        config.screenshot.hide_desktop_icons =
            previous_capture_settings.screenshot.hide_desktop_icons;
        config.screenshot.show_preview = previous_capture_settings.screenshot.show_preview;
        config.screenshot.capture_to_clipboard =
            previous_capture_settings.screenshot.capture_to_clipboard;
        config.screenshot.auto_copy_to_clipboard =
            previous_capture_settings.screenshot.auto_copy_to_clipboard;
    });
    println!("post-capture release failure was retried before the next live selector opened");

    let calls: Vec<serde_json::Value> =
        std::fs::read_to_string(output.join("daemon-fixture.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .filter(|call: &serde_json::Value| call["module"] == "screenshot")
            .collect();
    assert_eq!(
        calls
            .iter()
            .map(|call| call["method"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "capture-window",
            "capture-area",
            "capture-window",
            "capture-window",
            "capture-area",
            "capture-area",
            "capture-area",
            "capture-area",
            "capture-area",
            "capture-area",
            "capture-area",
            "capture-area",
            "capture-area",
        ]
    );

    let second_rect = CaptureRect {
        x: 240,
        y: 180,
        width: 400,
        height: 240,
    };
    let mut first_overlay: Option<image::RgbaImage> = None;
    for (name, rect) in [("first", SELECTED_RECT), ("second", second_rect)] {
        let captures = scratch.join(format!("selection-reset-{name}"));
        std::fs::create_dir_all(&captures).unwrap();
        std::fs::write(
            output.join("capture-fixture.json"),
            serde_json::to_vec(&serde_json::json!({
                "freeze": "live", "rect": rect, "windowId": null,
            }))
            .unwrap(),
        )
        .unwrap();
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.storage.screenshots_path = captures.to_string_lossy().into_owned();
                config.screenshot.freeze_screen = false;
                config.screenshot.show_preview = false;
                config.screenshot.hide_desktop_icons = false;
                config.screenshot.capture_to_clipboard = false;
                config.screenshot.auto_copy_to_clipboard = false;
            });
            crate::capture::start_area_capture(cx);
        });
        cx.run_until_parked();
        let picker = area_picker(cx);
        assert_eq!(
            cx.update(crate::capture::overlay::parity_selection),
            None,
            "{name}: a newly opened selector must not carry a previous rectangle"
        );
        event(
            cx,
            picker,
            PlatformInput::MouseMove(gpui::MouseMoveEvent {
                position: point(px(0.), px(0.)),
                pressed_button: None,
                modifiers: Modifiers::none(),
            }),
        );
        let overlay = cx.capture_screenshot(picker).unwrap();
        if let Some(first_overlay) = &first_overlay {
            if first_overlay != &overlay {
                first_overlay
                    .save(scratch.join("selection-reset-first-initial-overlay.png"))
                    .unwrap();
                overlay
                    .save(scratch.join("selection-reset-second-initial-overlay.png"))
                    .unwrap();
            }
            assert!(
                first_overlay == &overlay,
                "a reopened selector must render the same initial overlay pixels"
            );
        } else {
            first_overlay = Some(overlay);
        }
        select_area_rect(cx, picker, rect);
        cx.run_until_parked();
        assert!(!cx.update(crate::capture::overlay::parity_is_active));
        let files: Vec<_> = std::fs::read_dir(&captures)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "{name}: selection should save one capture");
        let saved = image::open(&files[0]).unwrap().to_rgba8();
        assert_eq!(saved.dimensions(), (rect.width as u32, rect.height as u32));
        assert!(saved.pixels().all(|pixel| pixel.0 == [240, 80, 64, 255]));
    }

    #[cfg(windows)]
    {
        use std::io::{Read, Write};

        let captures = scratch.join("capture-held-icons");
        std::fs::create_dir_all(&captures).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::fs::write(
            output.join("capture-fixture.json"),
            serde_json::to_vec(&serde_json::json!({
                "freeze": "live", "rect": SELECTED_RECT, "windowId": null,
                "desktopHideHeld": true, "expectDesktopHidden": true,
                "barrier": listener.local_addr().unwrap().to_string(),
            }))
            .unwrap(),
        )
        .unwrap();
        let before = super::super::daemon_fixture::calls(output).len();
        let daemon_output = output.to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.read_exact(&mut [0]).unwrap();
            let captured = super::super::daemon_fixture::calls(&daemon_output)[before..]
                .iter()
                .any(|call| call["module"] == "screenshot");
            stream.write_all(&[1]).unwrap();
            tx.send(captured).unwrap();
        });
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.storage.screenshots_path = captures.to_string_lossy().into_owned();
                config.screenshot.freeze_screen = false;
                config.screenshot.show_preview = true;
                config.screenshot.hide_desktop_icons = true;
                config.screenshot.capture_to_clipboard = false;
                config.screenshot.auto_copy_to_clipboard = false;
            });
            crate::capture::start_area_capture(cx);
        });
        cx.run_until_parked();
        let picker = area_picker(cx);
        select_area(cx, picker);
        cx.run_until_parked();
        assert!(
            !rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap(),
            "capture started while the desktop icon hide was held"
        );
        let calls = super::super::daemon_fixture::calls(output);
        let calls = &calls[before..];
        let position = |module: &str, method: &str| {
            calls
                .iter()
                .position(|call| call["module"] == module && call["method"] == method)
                .unwrap()
        };
        assert!(position("desktop-helper", "hide") < position("screenshot", "capture-area"));
        assert!(position("screenshot", "capture-area") < position("desktop-helper", "show"));
        verify_saved_capture(
            cx,
            scratch,
            &captures,
            (SELECTED_RECT, [240, 80, 64, 255]),
            "workflow-capture-held-icons",
        );
        cx.update(|cx| {
            crate::state::state(cx)
                .config
                .update(|config| config.screenshot.hide_desktop_icons = false);
        });
    }

    #[cfg(windows)]
    for (kind, rect) in [("area", SELECTED_RECT), ("display", display)] {
        use std::sync::atomic::Ordering;

        for name in ["capture", "cancelled"] {
            let captures = scratch.join(format!("{kind}-desktop-icons-{name}"));
            std::fs::create_dir_all(&captures).unwrap();
            std::fs::write(
                output.join("capture-fixture.json"),
                serde_json::to_vec(&serde_json::json!({
                    "freeze": "frozen", "rect": rect, "windowId": null,
                    "frozenDesktopIcon": true, "expectDesktopHidden": true,
                }))
                .unwrap(),
            )
            .unwrap();
            let before = super::super::daemon_fixture::calls(output).len();
            crate::capture::DUPLICATE_SCREEN_TARGET_FOR_PARITY
                .store(kind == "display", Ordering::SeqCst);
            cx.update(|cx| {
                crate::state::state(cx).config.update(|config| {
                    config.storage.screenshots_path = captures.to_string_lossy().into_owned();
                    config.screenshot.freeze_screen = true;
                    config.screenshot.show_preview = true;
                    config.screenshot.hide_desktop_icons = true;
                    config.screenshot.capture_to_clipboard = false;
                    config.screenshot.auto_copy_to_clipboard = false;
                });
                if kind == "display" {
                    crate::capture::start_screen_capture(cx);
                } else {
                    crate::capture::start_area_capture(cx);
                }
            });
            cx.run_until_parked();
            crate::capture::DUPLICATE_SCREEN_TARGET_FOR_PARITY.store(false, Ordering::SeqCst);
            if kind == "display" {
                assert_eq!(
                    cx.update(crate::capture::overlay::active_intents_for_test)
                        .len(),
                    2
                );
            }
            let picker = area_picker(cx);
            match (name, kind) {
                ("cancelled", _) => super::super::escape(cx, picker),
                (_, "display") => event(
                    cx,
                    picker,
                    PlatformInput::MouseDown(MouseDownEvent {
                        position: point(px(240.), px(180.)),
                        button: MouseButton::Left,
                        click_count: 1,
                        modifiers: Modifiers::none(),
                        first_mouse: false,
                    }),
                ),
                _ => select_area(cx, picker),
            }
            cx.run_until_parked();
            if name == "capture" {
                verify_saved_capture(
                    cx,
                    scratch,
                    &captures,
                    (rect, [64, 112, 192, 255]),
                    &format!("workflow-{kind}-desktop-icons"),
                );
            } else {
                assert_eq!(std::fs::read_dir(&captures).unwrap().count(), 0);
            }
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
            if name == "capture" {
                assert!(
                    position("screenshot", "capture-area") < position("desktop-helper", "show")
                );
            }
            assert_eq!(
                calls
                    .iter()
                    .filter(|call| call["module"] == "screenshot")
                    .count(),
                usize::from(name == "capture")
            );
            assert!(!crate::capture::desktop_icons::are_hidden());
        }
    }
    #[cfg(windows)]
    {
        let captures = scratch.join("all-in-one-desktop-icons");
        std::fs::create_dir_all(&captures).unwrap();
        std::fs::write(
            output.join("capture-fixture.json"),
            serde_json::to_vec(&serde_json::json!({
                "freeze": "frozen", "rect": display, "windowId": null,
                "frozenDesktopIcon": true, "expectDesktopHidden": true,
            }))
            .unwrap(),
        )
        .unwrap();
        let before = super::super::daemon_fixture::calls(output).len();
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.storage.screenshots_path = captures.to_string_lossy().into_owned();
                config.screenshot.freeze_screen = true;
                config.screenshot.show_preview = true;
                config.screenshot.hide_desktop_icons = true;
                config.screenshot.capture_to_clipboard = false;
                config.screenshot.auto_copy_to_clipboard = false;
                config.all_in_one.remember_choices = true;
                config.all_in_one.last_mode = "screenshot".into();
                config.all_in_one.last_targets.screenshot = "screen".into();
            });
            crate::capture::start_all_in_one(cx);
        });
        cx.run_until_parked();
        let picker = area_picker(cx);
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
        cx.run_until_parked();
        verify_saved_capture(
            cx,
            scratch,
            &captures,
            (display, [64, 112, 192, 255]),
            "workflow-all-in-one-desktop-icons",
        );
        let calls = super::super::daemon_fixture::calls(output);
        let calls = &calls[before..];
        let position = |module: &str, method: &str| {
            calls
                .iter()
                .position(|call| call["module"] == module && call["method"] == method)
                .unwrap()
        };
        assert!(position("desktop-helper", "hide") < position("freeze-screen", "freeze"));
        assert!(position("freeze-screen", "freeze") < position("screenshot", "capture-area"));
        assert!(position("screenshot", "capture-area") < position("desktop-helper", "show"));
        assert!(!crate::capture::desktop_icons::are_hidden());
    }
    #[cfg(windows)]
    {
        let captures = scratch.join("all-in-one-switch-record");
        std::fs::create_dir_all(&captures).unwrap();
        std::fs::write(
            output.join("capture-fixture.json"),
            serde_json::to_vec(&serde_json::json!({
                "freeze": "frozen",
                "rect": SELECTED_RECT,
                "windowId": null,
                "frozenDesktopIcon": true,
                "expectDesktopHidden": true,
            }))
            .unwrap(),
        )
        .unwrap();
        let before = super::super::daemon_fixture::calls(output).len();
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.storage.screenshots_path = captures.to_string_lossy().into_owned();
                config.screenshot.freeze_screen = true;
                config.screenshot.show_preview = true;
                config.screenshot.hide_desktop_icons = true;
                config.screenshot.capture_to_clipboard = false;
                config.screenshot.auto_copy_to_clipboard = false;
                config.all_in_one.remember_choices = true;
                config.all_in_one.last_mode = "screenshot".into();
                config.all_in_one.last_targets.screenshot = "area".into();
                config.all_in_one.last_targets.record = "area".into();
            });
            crate::capture::start_all_in_one(cx);
        });
        cx.run_until_parked();
        let picker = area_picker(cx);
        select_all_in_one_mode(cx, picker, crate::capture::all_in_one::Mode::Record);
        assert_eq!(
            cx.update(crate::capture::overlay::active_intents_for_test),
            [crate::capture::intent::CaptureIntent::Recording]
        );
        assert!(crate::capture::desktop_icons::are_hidden());
        select_area(cx, picker);
        wait_for_icon_restoration(cx);
        assert!(cx.update(|cx| crate::windows::registry::is_open(
            crate::windows::registry::WindowKind::RecordingControl,
            cx
        )));
        assert!(!crate::capture::desktop_icons::are_hidden());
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
        assert!(!calls.iter().any(|call| call["module"] == "screenshot"));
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
        let captures = scratch.join("all-in-one-switch-back-to-screenshot");
        std::fs::create_dir_all(&captures).unwrap();
        std::fs::write(
            output.join("capture-fixture.json"),
            serde_json::to_vec(&serde_json::json!({
                "freeze": "frozen",
                "rect": SELECTED_RECT,
                "windowId": null,
                "frozenDesktopIcon": true,
                "expectDesktopHidden": true,
            }))
            .unwrap(),
        )
        .unwrap();
        let before = super::super::daemon_fixture::calls(output).len();
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.storage.screenshots_path = captures.to_string_lossy().into_owned();
                config.screenshot.freeze_screen = true;
                config.screenshot.show_preview = true;
                config.screenshot.hide_desktop_icons = true;
                config.screenshot.capture_to_clipboard = false;
                config.screenshot.auto_copy_to_clipboard = false;
                config.all_in_one.remember_choices = true;
                config.all_in_one.last_mode = "screenshot".into();
                config.all_in_one.last_targets.screenshot = "area".into();
                config.all_in_one.last_targets.record = "area".into();
            });
            crate::capture::start_all_in_one(cx);
        });
        cx.run_until_parked();
        let picker = area_picker(cx);
        select_all_in_one_mode(cx, picker, crate::capture::all_in_one::Mode::Record);
        select_all_in_one_mode(cx, picker, crate::capture::all_in_one::Mode::Screenshot);
        assert_eq!(
            cx.update(crate::capture::overlay::active_intents_for_test),
            [crate::capture::intent::CaptureIntent::Screenshot]
        );
        select_area(cx, picker);
        cx.run_until_parked();
        let files: Vec<_> = std::fs::read_dir(&captures)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "one screenshot should be saved");
        let saved = image::open(&files[0]).unwrap().to_rgba8();
        assert_eq!(
            saved.dimensions(),
            (SELECTED_RECT.width as u32, SELECTED_RECT.height as u32)
        );
        assert!(
            saved.pixels().all(|pixel| pixel.0 == [64, 112, 192, 255]),
            "the cached screenshot must retain icon-free pixels after switching modes"
        );
        let calls = super::super::daemon_fixture::calls(output);
        let calls = &calls[before..];
        let position = |module: &str, method: &str| {
            calls
                .iter()
                .position(|call| call["module"] == module && call["method"] == method)
                .unwrap()
        };
        assert!(position("desktop-helper", "hide") < position("freeze-screen", "freeze"));
        assert!(position("freeze-screen", "freeze") < position("screenshot", "capture-area"));
        assert!(position("screenshot", "capture-area") < position("desktop-helper", "show"));
        assert!(!crate::capture::desktop_icons::are_hidden());
        cx.update(|cx| {
            crate::windows::registry::close(
                crate::windows::registry::WindowKind::CapturePreview,
                cx,
            );
            crate::state::state(cx).config.update(|config| {
                config.screenshot.freeze_screen = false;
                config.screenshot.hide_desktop_icons = false;
            });
        });
        cx.run_until_parked();
    }
    #[cfg(windows)]
    for (name, freeze) in [("live", false), ("frozen", true)] {
        let captures = scratch.join(format!("all-in-one-window-icons-{name}"));
        std::fs::create_dir_all(&captures).unwrap();
        std::fs::write(
            output.join("capture-fixture.json"),
            serde_json::to_vec(&serde_json::json!({
                "freeze": if freeze { "frozen" } else { "live" },
                "rect": SELECTED_RECT,
                "windowId": 43,
                "frozenDesktopIcon": true,
                "expectDesktopHidden": true,
            }))
            .unwrap(),
        )
        .unwrap();
        let before = super::super::daemon_fixture::calls(output).len();
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.storage.screenshots_path = captures.to_string_lossy().into_owned();
                config.screenshot.freeze_screen = freeze;
                config.screenshot.show_preview = true;
                config.screenshot.hide_desktop_icons = true;
                config.screenshot.capture_to_clipboard = false;
                config.screenshot.auto_copy_to_clipboard = false;
                config.all_in_one.remember_choices = true;
                config.all_in_one.last_mode = "screenshot".into();
                config.all_in_one.last_targets.screenshot = "window".into();
            });
            crate::capture::start_all_in_one(cx);
        });
        cx.run_until_parked();
        let picker = area_picker(cx);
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
        cx.run_until_parked();
        verify_saved_capture(
            cx,
            scratch,
            &captures,
            (
                SELECTED_RECT,
                if freeze {
                    [64, 112, 192, 255]
                } else {
                    [240, 80, 64, 255]
                },
            ),
            &format!("workflow-all-in-one-window-icons-{name}"),
        );
        let calls = super::super::daemon_fixture::calls(output);
        let calls = &calls[before..];
        let position = |module: &str, method: &str| {
            calls
                .iter()
                .position(|call| call["module"] == module && call["method"] == method)
                .unwrap()
        };
        let capture_method = if freeze {
            "capture-area"
        } else {
            "capture-window"
        };
        if freeze {
            assert!(position("desktop-helper", "hide") < position("freeze-screen", "freeze"));
        }
        assert!(position("desktop-helper", "hide") < position("screenshot", capture_method));
        assert!(
            position("screenshot", capture_method) < position("desktop-helper", "show"),
            "{name} window capture must retain the hide lease until pixels are read"
        );
        assert!(!crate::capture::desktop_icons::are_hidden());
    }
    #[cfg(windows)]
    cx.update(|cx| {
        crate::state::state(cx)
            .config
            .update(|config| config.screenshot.hide_desktop_icons = false);
    });

    let captures = scratch.join("capture-collision");
    std::fs::create_dir_all(&captures).unwrap();
    let existing = captures.join("Collision.png");
    std::fs::write(&existing, b"previous capture").unwrap();
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&serde_json::json!({
            "freeze": "live", "rect": SELECTED_RECT, "windowId": null,
        }))
        .unwrap(),
    )
    .unwrap();
    let pattern = cx.update(|cx| {
        let state = crate::state::state(cx);
        let pattern = state.config.get().storage.naming_pattern;
        state.config.update(|config| {
            config.storage.screenshots_path = captures.to_string_lossy().into_owned();
            config.storage.naming_pattern = "Collision".into();
            config.screenshot.freeze_screen = false;
            config.screenshot.show_preview = true;
            config.screenshot.capture_to_clipboard = false;
            config.screenshot.auto_copy_to_clipboard = false;
        });
        crate::capture::start_area_capture(cx);
        pattern
    });
    cx.run_until_parked();
    let picker = area_picker(cx);
    select_area(cx, picker);
    cx.run_until_parked();
    assert_eq!(std::fs::read(&existing).unwrap(), b"previous capture");
    assert!(captures.join("Collision (1).png").is_file());
    std::fs::remove_file(&existing).unwrap();
    verify_saved_capture(
        cx,
        scratch,
        &captures,
        (SELECTED_RECT, [240, 80, 64, 255]),
        "workflow-capture-collision",
    );
    std::fs::write(&existing, b"previous capture").unwrap();
    let clipboard_pixels = [70, 120, 180, 255].repeat(20 * 10);
    let clipboard_path = captures.join("Collision (2).png");
    cx.update(|cx| {
        crate::system::clipboard::ClipboardService::write_rgba(
            cx,
            20,
            10,
            clipboard_pixels.clone(),
        )
        .unwrap();
        crate::editor::open_clipboard(cx);
        assert!(
            !cx.windows()
                .into_iter()
                .filter_map(|window| window.downcast::<EditorWindow>())
                .any(|editor| Path::new(&editor.read(cx).unwrap().file_path) == clipboard_path),
            "the clipboard editor must not open in the command's UI turn"
        );
    });
    cx.run_until_parked();
    assert_eq!(std::fs::read(&existing).unwrap(), b"previous capture");
    assert_eq!(
        image::open(&clipboard_path).unwrap().to_rgba8().into_raw(),
        clipboard_pixels
    );
    let editor = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|window| window.downcast::<EditorWindow>())
            .find(|editor| Path::new(&editor.read(cx).unwrap().file_path) == clipboard_path)
            .unwrap()
    });
    let editor_pixels = cx.update(|cx| {
        image::load_from_memory(&editor.read(cx).unwrap().export_png().unwrap())
            .unwrap()
            .to_rgba8()
            .into_raw()
    });
    assert_eq!(editor_pixels, clipboard_pixels);
    cx.update_window(editor.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        crate::state::state(cx)
            .config
            .update(|config| config.storage.naming_pattern = pattern);
    });

    let captures = scratch.join("clipboard-only");
    std::fs::create_dir_all(&captures).unwrap();
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&serde_json::json!({
            "freeze": "live", "rect": SELECTED_RECT, "windowId": null,
        }))
        .unwrap(),
    )
    .unwrap();
    cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.storage.screenshots_path = captures.to_string_lossy().into_owned();
            config.screenshot.freeze_screen = false;
            config.screenshot.show_preview = false;
            config.screenshot.capture_to_clipboard = true;
            config.screenshot.auto_copy_to_clipboard = false;
        });
        crate::system::clipboard::ClipboardService::write_text(cx, "before capture".into());
        crate::capture::start_area_capture(cx);
    });
    cx.run_until_parked();
    let picker = area_picker(cx);
    select_area(cx, picker);
    cx.run_until_parked();
    let files: Vec<_> = std::fs::read_dir(&captures)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "clipboard-only capture must be saved");
    let path = &files[0];
    let copied = cx
        .update(|cx| crate::system::clipboard::ClipboardService::read_image(cx))
        .expect("clipboard-only capture must replace the clipboard with an image");
    let saved = image::open(path).unwrap().to_rgba8();
    assert_eq!(saved.dimensions(), (640, 360));
    assert!(saved.pixels().all(|pixel| pixel.0 == [240, 80, 64, 255]));
    assert_eq!(
        image::load_from_memory(&copied.bytes).unwrap().to_rgba8(),
        saved
    );
    assert!(crate::history_store::load_history()
        .iter()
        .any(|item| Path::new(&item.original_path) == path));
    assert!(cx.update(|cx| {
        crate::windows::registry::handle(crate::windows::registry::WindowKind::CapturePreview, cx)
            .is_none()
            && cx
                .windows()
                .into_iter()
                .filter_map(|window| window.downcast::<EditorWindow>())
                .all(|editor| Path::new(&editor.read(cx).unwrap().file_path) != path)
    }));
    let captures = scratch.join("screen-replaces-frozen-selection");
    std::fs::create_dir_all(&captures).unwrap();
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&serde_json::json!({
            "freeze": "frozen", "rect": display, "windowId": null,
        }))
        .unwrap(),
    )
    .unwrap();
    let before = super::super::daemon_fixture::calls(output).len();
    cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.storage.screenshots_path = captures.to_string_lossy().into_owned();
            config.screenshot.freeze_screen = true;
        });
        crate::capture::start_area_capture(cx);
    });
    cx.run_until_parked();
    assert!(cx.update(crate::capture::overlay::parity_is_active));
    cx.update(crate::capture::start_screen_capture);
    cx.run_until_parked();
    assert!(!cx.update(crate::capture::overlay::parity_is_active));
    let files: Vec<_> = std::fs::read_dir(&captures)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    let saved = image::open(&files[0]).unwrap().to_rgba8();
    assert_eq!(
        saved.dimensions(),
        (display.width as u32, display.height as u32)
    );
    assert!(saved.pixels().all(|pixel| pixel.0 == [240, 80, 64, 255]));
    let copied = cx
        .update(|cx| crate::system::clipboard::ClipboardService::read_image(cx))
        .unwrap();
    assert_eq!(
        image::load_from_memory(&copied.bytes).unwrap().to_rgba8(),
        saved
    );
    let calls = super::super::daemon_fixture::calls(output);
    let calls = &calls[before..];
    let release = calls
        .iter()
        .position(|call| call["module"] == "freeze-screen" && call["method"] == "release")
        .unwrap();
    let capture = calls
        .iter()
        .position(|call| call["module"] == "screenshot" && call["method"] == "capture-area")
        .unwrap();
    assert!(release < capture);
    assert_eq!(calls[capture]["params"]["cached"], false);
    cx.update(|cx| {
        crate::state::state(cx)
            .config
            .update(|config| config.recording.camera.enabled = false);
        crate::capture::start_area_capture(cx);
    });
    cx.run_until_parked();
    assert!(cx.update(crate::capture::overlay::parity_is_active));
    let before = super::super::daemon_fixture::calls(output).len();
    cx.update(|cx| {
        use crate::windows::registry::{self, WindowKind};

        crate::capture::start_screen_recording(cx);
        assert!(!crate::capture::overlay::parity_is_active(cx));
        assert!(!registry::is_open(WindowKind::RecordingControl, cx));
    });
    cx.run_until_parked();
    cx.update(|cx| {
        use crate::windows::registry::{self, WindowKind};

        assert!(registry::is_open(WindowKind::RecordingControl, cx));
        registry::close(WindowKind::RecordingControl, cx);
    });
    assert!(super::super::daemon_fixture::calls(output)[before..]
        .iter()
        .any(|call| call["module"] == "freeze-screen" && call["method"] == "release"));
    cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.screenshot.show_preview = true;
            config.screenshot.capture_to_clipboard = false;
        });
    });
    #[cfg(target_os = "macos")]
    screenshot_destination_failure_and_retry(cx, output, scratch);
    println!("selection capture clipboard modes and saved pixels passed");
}

#[cfg(windows)]
pub(in crate::ui::parity) fn scaled_selection_capture(
    cx: &mut HeadlessAppContext,
    output: &Path,
    scratch: &Path,
    scale: f32,
) {
    let expected = CaptureRect {
        x: -517,
        y: -103,
        width: 517,
        height: 383,
    };
    let captures = scratch.join("scaled-selection");
    std::fs::create_dir_all(&captures).unwrap();
    std::fs::write(
        output.join("capture-fixture.json"),
        serde_json::to_vec(&serde_json::json!({
            "freeze": "live", "rect": expected, "windowId": null, "pattern": "quadrants",
        }))
        .unwrap(),
    )
    .unwrap();
    cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.storage.screenshots_path = captures.to_string_lossy().into_owned();
            config.screenshot.freeze_screen = false;
            config.screenshot.show_preview = true;
            config.screenshot.hide_desktop_icons = false;
            config.screenshot.capture_to_clipboard = false;
            config.screenshot.auto_copy_to_clipboard = false;
            config.preview.corner = "bottom-right".into();
            config.preview.auto_dismiss = false;
        });
    });
    let bounds = gpui::Bounds::new(
        point(px(-640. / scale), px(-200. / scale)),
        size(px(640. / scale), px(480. / scale)),
    );
    let picker = cx
        .open_window(bounds.size, |window, cx| {
            window.set_scale_factor(scale);
            cx.new(|cx| {
                crate::capture::overlay::AreaOverlay::with_focus(
                    bounds,
                    scale,
                    crate::state::state(cx),
                    crate::capture::intent::CaptureIntent::Screenshot,
                    cx.focus_handle(),
                )
            })
        })
        .unwrap()
        .into();
    settle(cx, picker);
    let start = point(px(123. / scale), px(97. / scale));
    let end = point(px(639. / scale), px(479. / scale));
    event(
        cx,
        picker,
        PlatformInput::MouseDown(MouseDownEvent {
            position: start,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Modifiers::none(),
            first_mouse: false,
        }),
    );
    event(
        cx,
        picker,
        PlatformInput::MouseMove(MouseMoveEvent {
            position: end,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::none(),
        }),
    );
    settle(cx, picker);
    assert!(
        cx.update_window(picker, |_, window, _| {
            window.painted_quads().iter().any(|quad| {
                [
                    (quad.bounds.left().0, 123.),
                    (quad.bounds.top().0, 97.),
                    (quad.bounds.right().0, 640.),
                    (quad.bounds.bottom().0, 480.),
                ]
                .iter()
                .all(|(actual, expected)| (actual - expected).abs() < 0.01)
            })
        })
        .unwrap(),
        "selection frame must reach the display edge at {scale}x"
    );
    event(
        cx,
        picker,
        PlatformInput::MouseUp(MouseUpEvent {
            position: end,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Modifiers::none(),
        }),
    );
    cx.run_until_parked();
    let calls = super::super::daemon_fixture::calls(output);
    let call = calls
        .iter()
        .rev()
        .find(|call| call["module"] == "screenshot" && call["method"] == "capture-area")
        .expect("the selected area must reach the screenshot daemon");
    for (key, value) in [
        ("x", expected.x),
        ("y", expected.y),
        ("width", expected.width),
        ("height", expected.height),
    ] {
        assert_eq!(call["params"][key], value, "capture {key} at {scale}x");
    }
    let files: Vec<_> = std::fs::read_dir(&captures)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    let image = image::open(&files[0]).unwrap().to_rgba8();
    assert_eq!(image.dimensions(), (517, 383));
    assert!(cx.update(|cx| cx
        .windows()
        .into_iter()
        .filter_map(|window| window.downcast::<EditorWindow>())
        .all(|editor| Path::new(&editor.read(cx).unwrap().file_path) != files[0])));
    let preview = cx
        .update(|cx| {
            crate::windows::registry::handle(
                crate::windows::registry::WindowKind::CapturePreview,
                cx,
            )
        })
        .expect("capture must open a preview");
    cx.update_window(preview, |_, window, _| window.set_scale_factor(scale))
        .unwrap();
    settle(cx, preview);
    let bounds = super::super::measured("capture-previews", 0);
    let rendered = cx.capture_screenshot(preview).unwrap();
    for (x, y) in [(1, 1), (3, 1), (1, 3), (3, 3)] {
        let saved = image
            .get_pixel(image.width() * x / 4, image.height() * y / 4)
            .0;
        assert_eq!(
            saved,
            [
                if x == 1 { 240 } else { 40 },
                if y == 1 { 80 } else { 180 },
                64,
                255
            ]
        );
        let preview_x = f32::from(bounds.left()) + f32::from(bounds.size.width) * x as f32 / 4.;
        let preview_y = f32::from(bounds.top()) + f32::from(bounds.size.height) * y as f32 / 4.;
        assert_eq!(
            rendered
                .get_pixel(
                    (preview_x * scale).round() as u32,
                    (preview_y * scale).round() as u32,
                )
                .0,
            saved,
            "preview must match the saved capture at {scale}x ({x}, {y})"
        );
    }
    cx.update(|cx| {
        crate::windows::registry::close(crate::windows::registry::WindowKind::CapturePreview, cx)
    });
    cx.run_until_parked();
    println!("scaled selection, saved crop and preview passed at {scale}x");
}

pub(in crate::ui::parity) fn timer_captures(
    cx: &mut HeadlessAppContext,
    output: &Path,
    scratch: &Path,
) {
    #[cfg(target_os = "macos")]
    use std::io::Write;

    #[cfg(target_os = "macos")]
    let work_area = cx.update(|cx| {
        let display = cx.primary_display().expect("timer fixture display");
        crate::capture::overlay::physical_rect(
            crate::system::work_area::work_area(display.as_ref()),
            1.0,
        )
    });
    for name in [
        "completed",
        "cancelled",
        "timeout",
        "failed",
        "empty-screenshot",
        "retry",
        "edge",
    ] {
        let rect = if name == "edge" {
            CaptureRect {
                x: 0,
                y: 90,
                width: 100,
                height: 100,
            }
        } else {
            SELECTED_RECT
        };
        #[cfg(target_os = "macos")]
        let timer_position = {
            use poratake_daemon_common::contract::{TIMER_CONTROL_TOP_MARGIN, TIMER_CONTROL_WIDTH};
            let x = if name == "edge" { work_area.x } else { 330 };
            let right = work_area.x + work_area.width - TIMER_CONTROL_WIDTH;
            [
                x.clamp(work_area.x, right),
                work_area.y + TIMER_CONTROL_TOP_MARGIN,
            ]
        };
        #[cfg(not(target_os = "macos"))]
        let timer_position = [if name == "edge" { 0 } else { 260 }, 40];
        let captures = scratch.join(format!("timer-{name}"));
        std::fs::create_dir_all(&captures).unwrap();
        #[cfg(target_os = "macos")]
        let listener =
            (name == "completed").then(|| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
        #[cfg(target_os = "macos")]
        let barrier = listener
            .as_ref()
            .map(|listener| listener.local_addr().unwrap().to_string());
        #[cfg(not(target_os = "macos"))]
        let barrier: Option<String> = None;
        std::fs::write(
            output.join("capture-fixture.json"),
            serde_json::to_vec(&serde_json::json!({
                "freeze": "frozen", "rect": rect, "windowId": null, "timer": if name == "edge" { "completed" } else { name },
                "timerPosition": timer_position,
                "holdFreezeRelease": barrier.is_some(),
                "barrier": barrier,
                "expectedExcludedWindowIds": cfg!(target_os = "macos")
                    .then_some(crate::capture::overlay::PARITY_OVERLAY_WINDOW_IDS),
            }))
            .unwrap(),
        )
        .unwrap();
        let before = std::fs::read_to_string(output.join("daemon-fixture.jsonl"))
            .unwrap()
            .lines()
            .count();
        take_notifications();
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.storage.screenshots_path = captures.to_string_lossy().into_owned();
                config.screenshot.freeze_screen = name != "retry";
            });
            crate::capture::start_area_selection(crate::capture::intent::CaptureIntent::Timer, cx);
        });
        cx.run_until_parked();
        let picker = area_picker(cx);
        #[cfg(target_os = "macos")]
        let release = listener.as_ref().map(accept_fixture_barrier);
        select_area_rect(cx, picker, rect);
        cx.run_until_parked();
        #[cfg(target_os = "macos")]
        if let Some(release) = release {
            let mut release = release
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            assert!(cx.update(crate::capture::overlay::parity_is_active));
            assert!(!crate::capture::timer::is_active());
            assert!(!super::super::daemon_fixture::calls(output)[before..]
                .iter()
                .any(|call| { call["module"] == "timer-control" && call["method"] == "show" }));
            release.set_nonblocking(true).unwrap();
            assert!(
                matches!(release.peek(&mut [0]), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
                "timer selection must keep processing events while Release is held"
            );
            release.write_all(&[0]).unwrap();
        }
        #[cfg(target_os = "macos")]
        {
            let started = std::time::Instant::now();
            loop {
                cx.run_until_parked();
                let active = crate::capture::timer::is_active();
                let settled = if name == "timeout" {
                    active
                } else {
                    !active && !cx.update(crate::capture::overlay::parity_is_active)
                };
                if settled {
                    break;
                }
                assert!(started.elapsed() < std::time::Duration::from_secs(10));
                std::thread::yield_now();
            }
        }
        if name == "timeout" {
            assert!(crate::capture::timer::is_active());
            cx.advance_clock(std::time::Duration::from_secs(10));
            cx.run_until_parked();
        }
        assert!(
            !crate::capture::timer::is_active(),
            "{name}: timer session must settle"
        );
        assert!(
            !cx.update(crate::capture::overlay::parity_is_active),
            "{name}: timer selector must be cleared"
        );
        let saved = matches!(name, "completed" | "retry" | "edge");
        if saved {
            verify_saved_capture(
                cx,
                output,
                &captures,
                (rect, [240, 80, 64, 255]),
                &format!("workflow-timer-{name}"),
            );
        } else {
            assert_eq!(std::fs::read_dir(&captures).unwrap().count(), 0);
            assert!(!crate::history_store::load_history()
                .iter()
                .any(|item| Path::new(&item.original_path).parent() == Some(captures.as_path())));
        }
        if name == "empty-screenshot" {
            assert_eq!(
                take_notifications(),
                [(
                    "Capture Failed".into(),
                    "The screenshot produced no image".into(),
                    false
                )]
            );
        }
        let calls: Vec<serde_json::Value> =
            std::fs::read_to_string(output.join("daemon-fixture.jsonl"))
                .unwrap()
                .lines()
                .skip(before)
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        assert_eq!(
            calls
                .iter()
                .filter(|call| call["module"] == "screenshot")
                .count(),
            usize::from(saved || name == "empty-screenshot")
        );
        assert_eq!(
            calls
                .iter()
                .filter(|call| call["module"] == "timer-control" && call["method"] == "show")
                .count(),
            1
        );
        assert_eq!(
            calls
                .iter()
                .filter(|call| call["module"] == "timer-control" && call["method"] == "hide")
                .count(),
            usize::from(name != "failed")
        );
    }
}

pub(super) fn check_redaction_draft(
    cx: &mut HeadlessAppContext,
    editor: gpui::WindowHandle<EditorWindow>,
    draft_x: f64,
    draft_y: f64,
) {
    let (bounds, original) = cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        (
            editor.bounds.borrow().unwrap(),
            editor.history.current().to_vec(),
        )
    });
    let left = f32::from(bounds.left()).round() as u32;
    let top = f32::from(bounds.top()).round() as u32;
    let x = left + ((draft_x as f32 + 8.5) * 1.5).floor() as u32;
    let y = top + ((draft_y as f32 + 8.5) * 1.5).floor() as u32;
    let baseline = cx
        .capture_screenshot(editor.into())
        .unwrap()
        .get_pixel(x, y)
        .0;
    assert!(baseline[..3].iter().any(|channel| *channel > 40));
    for style in ["blur", "pixelate", "blackout"] {
        let annotation = crate::editor::annotations::Annotation::Redact {
            id: "draft-over-redaction".into(),
            x: draft_x,
            y: draft_y,
            width: 24.,
            height: 16.,
            style: style.into(),
            intensity: 5.,
        };
        editor
            .update(cx, |editor, _, cx| {
                editor.draft = Some(annotation.clone());
                cx.notify();
            })
            .unwrap();
        settle(cx, editor.into());
        let draft = cx
            .capture_screenshot(editor.into())
            .unwrap()
            .get_pixel(x, y)
            .0;
        let mut with_committed = original.clone();
        with_committed.push(annotation);
        editor
            .update(cx, |editor, _, cx| {
                editor.draft = None;
                editor.history.push(with_committed);
                cx.notify();
            })
            .unwrap();
        settle(cx, editor.into());
        let committed = cx
            .capture_screenshot(editor.into())
            .unwrap()
            .get_pixel(x, y)
            .0;
        for channel in 0..3 {
            assert!(
                draft[channel].abs_diff(committed[channel]) <= 1,
                "{style} draft at {draft_x},{draft_y}: {draft:?} vs committed {committed:?}"
            );
        }
        editor
            .update(cx, |editor, _, cx| {
                editor.history.push(original.clone());
                cx.notify();
            })
            .unwrap();
        settle(cx, editor.into());
    }
}

pub(super) fn check_inset_reopen(
    cx: &mut HeadlessAppContext,
    editor: gpui::WindowHandle<EditorWindow>,
    scale: f32,
    path: &Path,
    offset: (u32, u32),
    scratch: &Path,
    label: &str,
    zooms: &[f32],
) {
    let flattened = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(scale);
            cx.new(|cx| EditorWindow::from_file(path.to_str().unwrap(), window, cx))
        })
        .unwrap();
    settle(cx, flattened.into());
    for effective_zoom in zooms.iter().copied() {
        let mut stage_bounds = None;
        for (index, window) in [editor, flattened].into_iter().enumerate() {
            window
                .update(cx, |editor, _, cx| {
                    editor.zoom = effective_zoom / scale;
                    cx.notify();
                })
                .unwrap();
            settle(cx, window.into());
            if index == 0 {
                stage_bounds = Some(super::super::measured("editor-stage", 0));
            }
        }
        let stage_bounds = stage_bounds.unwrap();
        let (preview_bounds, flattened_bounds) = cx.update(|cx| {
            assert_eq!(editor.read(cx).unwrap().zoom, effective_zoom / scale);
            assert_eq!(flattened.read(cx).unwrap().zoom, effective_zoom / scale);
            (
                editor.read(cx).unwrap().bounds.borrow().unwrap(),
                flattened.read(cx).unwrap().bounds.borrow().unwrap(),
            )
        });
        let preview = cx.capture_screenshot(editor.into()).unwrap();
        let reopened = cx.capture_screenshot(flattened.into()).unwrap();
        let snap = |value: f32| (value.abs() - 0.5).ceil().copysign(value) as u32;
        let left = snap(f32::from(stage_bounds.left()) * scale);
        let top = snap(f32::from(stage_bounds.top()) * scale);
        let flat_left = snap(f32::from(flattened_bounds.left()) * scale);
        let flat_top = snap(f32::from(flattened_bounds.top()) * scale);
        assert_eq!(
            (left, top),
            (flat_left, flat_top),
            "{label} at {effective_zoom}"
        );
        for (actual, expected) in [
            (
                f32::from(preview_bounds.left() - stage_bounds.left()) * scale,
                offset.0 as f32 * effective_zoom,
            ),
            (
                f32::from(preview_bounds.top() - stage_bounds.top()) * scale,
                offset.1 as f32 * effective_zoom,
            ),
        ] {
            assert!(
                (actual - expected).abs() <= 1.0,
                "{label} image offset at {effective_zoom}: {actual} vs {expected}"
            );
        }
        let width = snap(f32::from(flattened_bounds.right()) * scale) - flat_left;
        let height = snap(f32::from(flattened_bounds.bottom()) * scale) - flat_top;
        assert_eq!(
            (
                snap(f32::from(stage_bounds.right()) * scale) - left,
                snap(f32::from(stage_bounds.bottom()) * scale) - top
            ),
            (width, height),
            "{label} stage size at {effective_zoom}"
        );
        if matches!(
            label,
            "rounded-inset-transparent" | "transparent-macos-dark-50"
        ) && effective_zoom == 0.73
        {
            for (name, image, x, y) in [
                ("preview", &preview, left, top),
                ("reopened", &reopened, flat_left, flat_top),
            ] {
                image::imageops::crop_imm(image, x, y, width, height)
                    .to_image()
                    .save(scratch.join(format!("{label}-{name}-crop.png")))
                    .unwrap();
            }
            eprintln!("{label} crop: {left},{top} {width}x{height}");
        }
        let mismatched = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                preview
                    .get_pixel(left + x, top + y)
                    .0
                    .iter()
                    .zip(reopened.get_pixel(flat_left + x, flat_top + y).0)
                    .any(|(actual, expected)| actual.abs_diff(expected) > 2)
            })
            .count();
        if mismatched > 0 {
            preview
                .save(scratch.join(format!("{label}-{effective_zoom}-preview.png")))
                .unwrap();
            reopened
                .save(scratch.join(format!("{label}-{effective_zoom}-reopened.png")))
                .unwrap();
        }
        assert_eq!(mismatched, 0, "{label} reopen at {effective_zoom}x");
        if label == "rounded-inset-transparent" {
            let margin = 8;
            let mismatched = (0..height + margin * 2)
                .flat_map(|y| (0..width + margin * 2).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    preview
                        .get_pixel(left - margin + x, top - margin + y)
                        .0
                        .iter()
                        .zip(
                            reopened
                                .get_pixel(flat_left - margin + x, flat_top - margin + y)
                                .0,
                        )
                        .any(|(actual, expected)| actual.abs_diff(expected) > 2)
                })
                .count();
            if mismatched > 0 {
                preview
                    .save(scratch.join(format!("{label}-{effective_zoom}-outer-preview.png")))
                    .unwrap();
                reopened
                    .save(scratch.join(format!("{label}-{effective_zoom}-outer-reopened.png")))
                    .unwrap();
            }
            assert_eq!(mismatched, 0, "{label} outer pixels at {effective_zoom}x");
        }
    }
    cx.update_window(flattened.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}
