use std::sync::Arc;

use gpui::{px, size, TestAppContext};
use herogpui::gpui;
use poratake_daemon_common::contract::RecordingOverlayShowWindowRequest;

use crate::config::store::ConfigStore;
use crate::ui::chrome;

#[test]
fn overlay_dim_label_and_handles_match_electron() {
    assert!(chrome::overlay_label_below(20.0, 80.0, 200.0));
    assert!(!chrome::overlay_label_below(150.0, 40.0, 200.0));
    assert_eq!(chrome::overlay_label_top(20.0, 80.0, 200.0), 108.0);
    assert_eq!(chrome::overlay_label_top(150.0, 40.0, 200.0), 154.0);
    let handles = chrome::overlay_handle_rects(100.0, 80.0);
    assert_eq!(handles.len(), 12);
    assert_eq!(handles[0], (0.0, 0.0, 20.0, 4.0));
    assert_eq!(handles[1], (0.0, 0.0, 4.0, 20.0));
    assert_eq!(handles[2], (80.0, 0.0, 20.0, 4.0));
    assert_eq!(handles[8], (40.0, 0.0, 20.0, 4.0));
}

#[test]
fn recording_and_the_timer_countdown_keep_the_selection_overlay() {
    use crate::capture::intent::CaptureIntent;

    assert!(super::retains_overlay_after_selection(
        CaptureIntent::Recording
    ));
    assert!(super::retains_overlay_after_selection(CaptureIntent::Timer));
    assert!(!super::retains_overlay_after_selection(
        CaptureIntent::Screenshot
    ));
    assert!(!super::retains_overlay_after_selection(CaptureIntent::Ocr));
}

#[test]
fn window_outline_uses_the_electron_daemon_contract() {
    let request = RecordingOverlayShowWindowRequest {
        window_id: 42,
        color: Some("#8892ef".to_string()),
        below_window_id: Some(84),
    };
    assert_eq!(
        serde_json::to_value(request).expect("serialize request"),
        serde_json::json!({
            "windowId": 42,
            "color": "#8892ef",
            "belowWindowId": 84,
        })
    );
}

#[test]
fn capture_rect_uses_platform_coordinate_units() {
    let bounds = gpui::Bounds {
        origin: gpui::point(px(100.0), px(50.0)),
        size: size(px(800.0), px(600.0)),
    };
    let rect = super::physical_rect(bounds, 1.5);
    let scale = super::capture_coordinate_scale(1.5);
    assert_eq!(rect.x, (100.0 * scale) as i32);
    assert_eq!(rect.y, (50.0 * scale) as i32);
    assert_eq!(rect.width, (800.0 * scale) as i32);
    assert_eq!(rect.height, (600.0 * scale) as i32);
}

#[test]
fn fractional_selection_stays_inside_display_edges() {
    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.5), px(0.5)),
        size: size(px(1727.5), px(1116.5)),
    };
    let rect = super::physical_selection_rect(bounds, 1.0);
    assert_eq!(rect.x, 1);
    assert_eq!(rect.y, 1);
    assert_eq!(rect.x + rect.width, 1728);
    assert_eq!(rect.y + rect.height, 1117);
    let layout = super::physical_rect(bounds, 1.0);
    assert_eq!(layout.width, 1728);
    assert_eq!(layout.height, 1117);

    let negative = gpui::Bounds {
        origin: gpui::point(px(-1599.5), px(-899.5)),
        size: size(px(1599.5), px(899.5)),
    };
    let rect = super::physical_selection_rect(negative, 1.0);
    assert_eq!(rect.x, -1600);
    assert_eq!(rect.y, -900);
    assert_eq!(rect.x + rect.width, 0);
    assert_eq!(rect.y + rect.height, 0);
}

#[test]
fn display_capture_keeps_target_display_geometry_scale_and_id_together() {
    let bounds = gpui::Bounds {
        origin: gpui::point(px(-1600.0), px(120.0)),
        size: size(px(1000.0), px(800.0)),
    };
    let capture = super::display_capture(bounds, 1.5, Some(73));
    let coordinate_scale = super::capture_coordinate_scale(1.5);

    assert_eq!(capture.rect.x, (-1600.0 * coordinate_scale) as i32);
    assert_eq!(capture.rect.y, (120.0 * coordinate_scale) as i32);
    assert_eq!(capture.rect.width, (1000.0 * coordinate_scale) as i32);
    assert_eq!(capture.rect.height, (800.0 * coordinate_scale) as i32);
    assert_eq!(capture.scale_factor, 1.5);
    assert_eq!(capture.display_origin().x, capture.rect.x);
    assert_eq!(capture.display_origin().y, capture.rect.y);
    assert_eq!(capture.display_id, Some(73));
}

#[test]
fn wayland_viewport_sync_tracks_the_compositor_surface() {
    let mut bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(px(1920.0), px(1200.0)),
    };
    let mut scale = 1.0f32;

    assert!(!super::sync_overlay_viewport(
        &mut bounds,
        &mut scale,
        size(px(0.0), px(0.0)),
        1.25
    ));
    assert_eq!(bounds.size, size(px(1920.0), px(1200.0)));
    assert_eq!(scale, 1.0);

    assert!(super::sync_overlay_viewport(
        &mut bounds,
        &mut scale,
        size(px(2400.0), px(1500.0)),
        1.25
    ));
    assert_eq!(bounds.size, size(px(2400.0), px(1500.0)));
    assert_eq!(bounds.origin, gpui::point(px(0.0), px(0.0)));
    assert_eq!(scale, 1.25);

    assert!(!super::sync_overlay_viewport(
        &mut bounds,
        &mut scale,
        size(px(2400.0), px(1500.0)),
        1.25
    ));
}

#[test]
fn wayland_viewport_sync_keeps_the_display_origin() {
    let mut bounds = gpui::Bounds {
        origin: gpui::point(px(1920.0), px(120.0)),
        size: size(px(1000.0), px(800.0)),
    };
    let mut scale = 1.0f32;

    assert!(super::sync_overlay_viewport(
        &mut bounds,
        &mut scale,
        size(px(2560.0), px(1440.0)),
        2.0
    ));
    assert_eq!(bounds.origin, gpui::point(px(1920.0), px(120.0)));
    assert_eq!(bounds.size, size(px(2560.0), px(1440.0)));
    assert_eq!(scale, 2.0);
}

#[herogpui::test]
fn opened_overlay_keeps_the_selected_display_id(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let (display_id, display_bounds) = cx.read(|cx| {
        let display = cx.primary_display().expect("primary display");
        (display.id(), display.bounds())
    });
    let opened = cx.update(|cx| {
        super::AreaOverlay::open(
            crate::state::state(cx),
            display_id,
            display_bounds,
            crate::capture::intent::CaptureIntent::Screenshot,
            super::OverlayLaunch {
                focus: false,
                deferred_show: false,
                generation: 0,
            },
            cx,
        )
        .expect("open overlay")
    });

    assert_eq!(
        opened
            .update(cx, |overlay, _, _| overlay.display_id)
            .expect("read display id"),
        Some(u64::from(display_id) as u32)
    );
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn scroll_selector_leases_are_independent_and_leave_new_selections_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let (display_id, bounds) = cx.read(|cx| {
        let display = cx.primary_display().unwrap();
        (display.id(), display.bounds())
    });
    let open = |cx: &mut gpui::App| {
        super::AreaOverlay::open(
            crate::state::state(cx),
            display_id,
            bounds,
            crate::capture::intent::CaptureIntent::ScrollCapture,
            super::OverlayLaunch {
                focus: false,
                deferred_show: false,
                generation: 0,
            },
            cx,
        )
        .unwrap()
    };
    let first = cx.update(open);
    let first_owner = cx.update(super::revision);
    first
        .update(cx, |_, window, cx| {
            super::conceal_for_scroll(window, first_owner, cx)
        })
        .unwrap();
    let second = cx.update(open);
    let second_owner = cx.update(super::revision);
    second
        .update(cx, |_, window, cx| {
            super::conceal_for_scroll(window, second_owner, cx)
        })
        .unwrap();
    let active = cx.update(open);
    assert_ne!(first_owner, second_owner);
    assert!(first.update(cx, |_, _, _| ()).is_ok());
    assert!(second.update(cx, |_, _, _| ()).is_ok());
    cx.update(|cx| super::release_scroll_selectors(Some(first_owner), cx));
    assert!(first.update(cx, |_, _, _| ()).is_err());
    assert!(second.update(cx, |_, _, _| ()).is_ok());
    assert!(active.update(cx, |_, _, _| ()).is_ok());
    cx.update(|cx| super::release_scroll_selectors(Some(second_owner), cx));
    assert!(second.update(cx, |_, _, _| ()).is_err());
    assert!(active.update(cx, |_, _, _| ()).is_ok());
    cx.update(super::replace_all);
}

#[herogpui::test]
fn deactivation_clears_a_menu_key_whose_release_was_lost(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let (display_id, bounds) = cx.read(|cx| {
        let display = cx.primary_display().expect("primary display");
        (display.id(), display.bounds())
    });
    let first = cx.update(|cx| {
        super::AreaOverlay::open(
            crate::state::state(cx),
            display_id,
            bounds,
            crate::capture::intent::CaptureIntent::Screenshot,
            super::OverlayLaunch {
                focus: false,
                deferred_show: false,
                generation: 0,
            },
            cx,
        )
        .expect("open overlay")
    });
    let service = cx.read(crate::state::state);
    let second = cx.add_window(|_, cx| {
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            cx.focus_handle(),
        )
    });
    first
        .update(cx, |_, window, _| window.activate_window())
        .expect("activate overlay");
    cx.run_until_parked();
    first
        .update(cx, |overlay, window, _| {
            assert!(window.is_window_active());
            overlay.menu_activation_key = Some("enter");
            overlay.menu_return_focus = true;
        })
        .expect("hold menu key");
    second
        .update(cx, |_, window, _| window.activate_window())
        .expect("activate another window");
    cx.run_until_parked();
    assert_eq!(
        first
            .update(cx, |overlay, _, _| (
                overlay.menu_activation_key,
                overlay.menu_return_focus
            ))
            .expect("read menu key"),
        (None, false)
    );
}

#[herogpui::test]
fn screen_picker_keeps_the_recording_intent(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let (display_id, display_bounds) = cx.read(|cx| {
        let display = cx.primary_display().expect("primary display");
        (display.id(), display.bounds())
    });
    let opened = cx.update(|cx| {
        super::AreaOverlay::open_screen_picker(
            crate::state::state(cx),
            display_id,
            display_bounds,
            crate::capture::intent::CaptureIntent::Recording,
            super::OverlayLaunch {
                focus: false,
                deferred_show: false,
                generation: 0,
            },
            cx,
        )
        .expect("open picker")
    });

    assert_eq!(
        opened
            .update(cx, |overlay, _, _| (
                overlay.intent,
                overlay.is_picking_screen()
            ))
            .expect("read intent"),
        (crate::capture::intent::CaptureIntent::Recording, true)
    );
}

#[test]
fn recording_rect_maps_only_to_its_display() {
    let display = gpui::Bounds {
        origin: gpui::point(px(100.0), px(50.0)),
        size: size(px(800.0), px(600.0)),
    };
    let scale = super::capture_coordinate_scale(1.5);
    assert_eq!(
        super::local_recording_rect(
            super::ScreenRect {
                x: (200.0 * scale) as i32,
                y: (100.0 * scale) as i32,
                width: (400.0 * scale) as i32,
                height: (300.0 * scale) as i32,
            },
            display,
            1.5,
        ),
        Some(crate::capture::selection::Rect {
            x: 100.0,
            y: 50.0,
            width: 400.0,
            height: 300.0,
        })
    );
    assert_eq!(
        super::local_recording_rect(super::physical_rect(display, 1.5), display, 1.5,),
        Some(crate::capture::selection::Rect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        })
    );
    assert_eq!(
        super::local_recording_rect(
            super::ScreenRect {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            },
            display,
            1.5,
        ),
        None
    );
}

#[herogpui::test]
fn resizing_reaches_the_outer_screen_edge(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let overlay = cx.add_window(|_, cx| {
        let focus = cx.focus_handle();
        super::AreaOverlay::with_focus(
            bounds,
            1.25,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            focus,
        )
    });

    assert_eq!(
        overlay
            .update(cx, |overlay, _window, cx| {
                overlay.rect = Some(crate::capture::selection::Rect {
                    x: 100.0,
                    y: 100.0,
                    width: 200.0,
                    height: 100.0,
                });
                overlay.interaction = Some(super::Interaction::Resizing {
                    handle: crate::capture::selection::Handle::BottomRight,
                });
                overlay.drag_to(gpui::point(px(799.2), px(599.2)), cx);
                overlay.rect
            })
            .expect("resize selection"),
        Some(crate::capture::selection::Rect {
            x: 100.0,
            y: 100.0,
            width: 700.0,
            height: 500.0,
        })
    );
}

#[herogpui::test]
fn selection_size_label_stays_inside_display_edges(cx: &mut TestAppContext) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let (overlay, visual) = herogpui::test::open_window(cx, |_, cx| {
        super::AreaOverlay::with_focus(
            gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(400.), px(300.))),
            1.,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            cx.focus_handle(),
        )
    });
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        visual.simulate_scale_factor_change(scale);
        visual.simulate_resize(size(px(400.), px(300.)));
        for (width, height) in [(12., 12.), (20., 20.), (123., 40.)] {
            for y in [0., 100., 300. - height] {
                let mut label_width = None;
                for x in [0., (400. - width) / 2., 400. - width] {
                    visual.update(|_, cx| {
                        overlay.update(cx, |overlay, cx| {
                            overlay.rect = Some(super::selection::Rect {
                                x,
                                y,
                                width,
                                height,
                            });
                            cx.notify();
                        });
                    });
                    let label = visual.expect("overlay-size-label");
                    assert!(
                        label.left() >= px(0.)
                            && label.right() <= px(400.)
                            && label.top() >= px(0.)
                            && label.bottom() <= px(300.),
                        "scale {scale}, selection ({x}, {y}, {width}, {height}): label {label:?}"
                    );
                    if y == 300. - height && height < 36. {
                        assert!(
                            label.bottom() <= px(y - 7.),
                            "scale {scale}, selection ({x}, {y}, {width}, {height}): label overlaps selection {label:?}"
                        );
                    }
                    if let Some(previous) = label_width {
                        assert_eq!(label.size.width, previous);
                    }
                    label_width = Some(label.size.width);
                    if x == (400. - width) / 2. {
                        assert!((f32::from(label.center().x) - 200.).abs() <= 1.);
                    }
                    visual.update(|window, _| {
                        assert_eq!(window.scale_factor(), scale);
                        let quads: Vec<_> = window
                            .painted_quads()
                            .into_iter()
                            .filter(|quad| {
                                [
                                    (quad.bounds.left().0 / scale, f32::from(label.left())),
                                    (quad.bounds.top().0 / scale, f32::from(label.top())),
                                    (
                                        quad.bounds.size.width.0 / scale,
                                        f32::from(label.size.width),
                                    ),
                                    (
                                        quad.bounds.size.height.0 / scale,
                                        f32::from(label.size.height),
                                    ),
                                ]
                                .iter()
                                .all(|(actual, expected)| {
                                    (actual - expected).abs() <= 1. / scale + 0.001
                                })
                            })
                            .collect();
                        assert_eq!(quads.len(), 1, "label {label:?}: {quads:?}");
                        let quad = quads[0];
                        let bounds = quad.bounds;
                        let mask = quad.content_mask.bounds;
                        assert!(
                            mask.left().0 <= bounds.left().0
                                && mask.right().0 >= bounds.right().0
                                && mask.top().0 <= bounds.top().0
                                && mask.bottom().0 >= bounds.bottom().0,
                            "label {bounds:?}, mask {mask:?}"
                        );
                    });
                }
            }
        }
    }
    visual.update(|_, cx| {
        overlay.update(cx, |overlay, cx| {
            overlay.rect = Some(super::selection::Rect {
                x: 0.,
                y: 0.,
                width: 20.,
                height: 20.,
            });
            cx.notify();
        });
    });
    let label = visual.expect("overlay-size-label");
    visual.simulate_mouse_down(
        label.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    assert!(matches!(
        overlay.read_with(visual, |overlay, _| overlay.interaction),
        Some(super::Interaction::Creating { .. })
    ));
    visual.update(|_, cx| {
        overlay.update(cx, |overlay, cx| {
            overlay.rect = Some(super::selection::Rect {
                x: 100.,
                y: 100.,
                width: 123.,
                height: 40.,
            });
            overlay.interaction = None;
            cx.notify();
        });
    });
    visual.simulate_mouse_down(
        gpui::point(px(224.), px(120.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    assert!(matches!(
        overlay.read_with(visual, |overlay, _| overlay.interaction),
        Some(super::Interaction::Resizing {
            handle: super::selection::Handle::Right,
        })
    ));
}

#[herogpui::test]
fn recording_handoff_scrim_covers_the_display_without_seams(cx: &mut TestAppContext) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let (overlay, visual) = herogpui::test::open_window(cx, |_, cx| {
        super::AreaOverlay::with_focus(
            gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(400.), px(300.))),
            1.,
            service,
            crate::capture::intent::CaptureIntent::Recording,
            cx.focus_handle(),
        )
    });
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        visual.simulate_scale_factor_change(scale);
        visual.simulate_resize(size(px(400.), px(300.)));
        let viewport_width = (400. * scale) as u32;
        let viewport_height = (300. * scale) as u32;
        for (x, y, width, height) in [
            (53, 79, 173, 151),
            (0, 0, 119, 91),
            (viewport_width - 121, viewport_height - 101, 121, 101),
        ] {
            let rect = super::selection::Rect {
                x: x as f32 / scale,
                y: y as f32 / scale,
                width: width as f32 / scale,
                height: height as f32 / scale,
            };
            visual.update(|_, cx| {
                overlay.update(cx, |overlay, cx| {
                    overlay.scale = scale;
                    overlay.rect = Some(rect);
                    overlay.handed_off = true;
                    cx.notify();
                });
            });
            visual.settle();
            visual.update(|window, _| {
                assert_eq!(window.scale_factor(), scale);
                let edges = [
                    (rect.x - 1.).max(0.),
                    (rect.y - 1.).max(0.),
                    (rect.x + rect.width + 1.).min(400.),
                    (rect.y + rect.height + 1.).min(300.),
                ]
                .map(|value| (f32::from(window.pixel_snap(px(value))) * scale).round() as u32);
                let quads = window.painted_quads();
                for y in 0..viewport_height {
                    for x in 0..viewport_width {
                        let point_x = x as f32 + 0.5;
                        let point_y = y as f32 + 0.5;
                        let count = quads
                            .iter()
                            .filter(|quad| {
                                let bounds = quad.bounds;
                                let mask = quad.content_mask.bounds;
                                [bounds, mask].iter().all(|bounds| {
                                    point_x >= bounds.left().0
                                        && point_x < bounds.right().0
                                        && point_y >= bounds.top().0
                                        && point_y < bounds.bottom().0
                                })
                            })
                            .count();
                        let inside = x >= edges[0]
                            && y >= edges[1]
                            && x < edges[2]
                            && y < edges[3];
                        assert_eq!(
                            count,
                            usize::from(!inside),
                            "scale {scale}, selection {rect:?}, pixel ({x}, {y}), edges {edges:?}, quads {quads:?}"
                        );
                    }
                }
            });
        }
    }
}

#[herogpui::test]
fn deferred_show_keeps_overlay_hidden_until_freeze_completes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let (_, visual) = herogpui::test::open_window(cx, |_, cx| {
        super::AreaOverlay::with_focus(
            gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(400.), px(300.))),
            1.,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            cx.focus_handle(),
        )
    });
    visual.update(|window, _| {
        assert!(!super::reveal_overlay_window(
            window,
            super::OverlayLaunch {
                focus: true,
                deferred_show: true,
                generation: 1,
            },
            true,
        ));
        assert!(!super::reveal_overlay_window(
            window,
            super::OverlayLaunch {
                focus: true,
                deferred_show: false,
                generation: 1,
            },
            false,
        ));
        assert!(super::reveal_overlay_window(
            window,
            super::OverlayLaunch {
                focus: true,
                deferred_show: false,
                generation: 1,
            },
            true,
        ));
    });
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn macos_fresh_overlay_focused_reveal_activates(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let display_id = cx.read(|cx| cx.primary_display().expect("primary display").id());
    let display_bounds = cx.read(|cx| cx.primary_display().expect("primary display").bounds());
    let window_count = cx.read(|cx| cx.windows().len());

    let opened = cx.update(|cx| {
        super::AreaOverlay::open(
            crate::state::state(cx),
            display_id,
            display_bounds,
            crate::capture::intent::CaptureIntent::Screenshot,
            super::OverlayLaunch {
                focus: true,
                deferred_show: false,
                generation: 0,
            },
            cx,
        )
        .expect("open fresh overlay")
    });
    cx.run_until_parked();
    opened
        .update(cx, |_, window, _| assert!(window.is_window_active()))
        .expect("fresh focused reveal must activate");
    assert_eq!(cx.read(|cx| cx.windows().len()), window_count + 1);
    cx.update(super::close_all);
    cx.run_until_parked();
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn macos_deferred_all_in_one_raise_activates_after_deactivation(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let display_id = cx.read(|cx| cx.primary_display().expect("primary display").id());
    let display_bounds = cx.read(|cx| cx.primary_display().expect("primary display").bounds());
    cx.update(super::prewarm);

    let first = cx.update(|cx| {
        super::AreaOverlay::open_all_in_one(
            crate::state::state(cx),
            display_id,
            display_bounds,
            crate::capture::all_in_one::Choices::default(),
            super::OverlayLaunch {
                focus: true,
                deferred_show: true,
                generation: 0,
            },
            cx,
        )
        .expect("open deferred all-in-one overlay")
    });
    cx.run_until_parked();
    first
        .update(cx, |_, window, _| assert!(!window.is_window_active()))
        .expect("deferred overlay must remain inactive before raise");
    cx.update(|cx| super::raise_all(0, cx));
    cx.run_until_parked();
    first
        .update(cx, |_, window, _| assert!(window.is_window_active()))
        .expect("deferred raise must activate the first session");
    cx.update(|cx| {
        assert_eq!(super::replace_all(cx), Some(0));
    });
    cx.run_until_parked();

    let other = cx.add_window(|window, _| {
        window.activate_window();
        gpui::Empty
    });
    cx.run_until_parked();
    let second = cx.update(|cx| {
        super::AreaOverlay::open_all_in_one(
            crate::state::state(cx),
            display_id,
            display_bounds,
            crate::capture::all_in_one::Choices::default(),
            super::OverlayLaunch {
                focus: true,
                deferred_show: true,
                generation: 0,
            },
            cx,
        )
        .expect("reopen deferred all-in-one overlay")
    });
    assert_eq!(second, first);
    cx.update(|cx| super::raise_all(0, cx));
    cx.run_until_parked();
    second
        .update(cx, |_, window, _| assert!(window.is_window_active()))
        .expect("deferred raise must reactivate after another window was active");
    let _ = other.update(cx, |_, window, _| window.remove_window());
    cx.update(super::close_all);
    cx.run_until_parked();
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn macos_prewarmed_overlay_repeated_focused_reveal_reuses_window(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));

    let display_id = cx.read(|cx| cx.primary_display().expect("primary display").id());
    let display_bounds = cx.read(|cx| cx.primary_display().expect("primary display").bounds());
    cx.update(super::prewarm);
    let window_count = cx.read(|cx| cx.windows().len());

    let first = cx.update(|cx| {
        super::AreaOverlay::open(
            crate::state::state(cx),
            display_id,
            display_bounds,
            crate::capture::intent::CaptureIntent::Screenshot,
            super::OverlayLaunch {
                focus: true,
                deferred_show: false,
                generation: 0,
            },
            cx,
        )
        .expect("open prewarmed overlay")
    });
    cx.run_until_parked();
    first
        .update(cx, |_, window, _| assert!(window.is_window_active()))
        .expect("first focused reveal must activate");
    assert_eq!(cx.read(|cx| cx.windows().len()), window_count);

    cx.update(|cx| {
        assert_eq!(super::replace_all(cx), Some(0));
        assert!(super::session(cx)
            .pooled
            .iter()
            .any(|overlay| overlay.display_id == display_id));
    });

    let second = cx.update(|cx| {
        super::AreaOverlay::open(
            crate::state::state(cx),
            display_id,
            display_bounds,
            crate::capture::intent::CaptureIntent::Screenshot,
            super::OverlayLaunch {
                focus: true,
                deferred_show: false,
                generation: 0,
            },
            cx,
        )
        .expect("reopen pooled overlay")
    });
    cx.run_until_parked();
    assert_eq!(second, first);
    second
        .update(cx, |_, window, _| assert!(window.is_window_active()))
        .expect("repeated focused reveal must activate");
    assert_eq!(cx.read(|cx| cx.windows().len()), window_count);
    cx.update(super::close_all);
    cx.run_until_parked();
}

#[cfg(windows)]
#[herogpui::test]
fn prewarmed_overlay_window_is_reused(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));

    let display_id = cx.read(|cx| cx.primary_display().expect("primary display").id());
    let display_bounds = cx.read(|cx| cx.primary_display().expect("primary display").bounds());
    cx.update(super::prewarm);
    let window_count = cx.read(|cx| cx.windows().len());

    cx.update(|cx| {
        let service = crate::state::state(cx);
        let opened = super::AreaOverlay::open(
            service,
            display_id,
            display_bounds,
            crate::capture::intent::CaptureIntent::Screenshot,
            super::OverlayLaunch {
                focus: false,
                deferred_show: true,
                generation: 0,
            },
            cx,
        )
        .expect("open pooled overlay");
        assert_eq!(
            opened
                .update(cx, |overlay, _, _| (
                    overlay.window_list_generation,
                    overlay.color_frame_generation,
                ))
                .expect("read pooled generations"),
            (1, 1)
        );
        assert_eq!(cx.windows().len(), window_count);
        assert!(super::session(cx)
            .pooled
            .iter()
            .all(|overlay| overlay.display_id != display_id));
        assert_eq!(super::session(cx).handles.len(), 1);
        let (window_list_generation, color_frame_generation) = opened
            .update(cx, |overlay, _, _| {
                overlay.picking_windows = true;
                overlay.picking_color = true;
                overlay.rect = Some(crate::capture::selection::Rect {
                    x: 100.,
                    y: 100.,
                    width: 200.,
                    height: 100.,
                });
                overlay.interaction = Some(super::Interaction::Creating {
                    start: crate::capture::selection::Point { x: 100., y: 100. },
                });
                (
                    overlay.window_list_generation,
                    overlay.color_frame_generation,
                )
            })
            .expect("prepare pending work");
        assert_eq!(super::replace_all(cx), Some(0));
        opened
            .update(cx, |overlay, _, _| {
                assert!(overlay.rect.is_none(), "parked selections must be cleared");
                assert!(
                    overlay.interaction.is_none(),
                    "parked gestures must be cleared"
                );
            })
            .unwrap();
        assert!(super::session(cx)
            .pooled
            .iter()
            .any(|overlay| overlay.display_id == display_id));
        assert!(!opened
            .update(cx, |overlay, _, cx| {
                overlay.apply_window_list(window_list_generation, Vec::new(), cx)
            })
            .expect("reject stale window list"));
        assert!(!opened
            .update(cx, |overlay, _, _| {
                overlay.accepts_color_frame(color_frame_generation)
            })
            .expect("reject stale color frame"));
        let reopened = super::AreaOverlay::open(
            crate::state::state(cx),
            display_id,
            display_bounds,
            crate::capture::intent::CaptureIntent::Screenshot,
            super::OverlayLaunch {
                focus: false,
                deferred_show: true,
                generation: 0,
            },
            cx,
        )
        .expect("reopen pooled overlay");
        assert_eq!(
            reopened
                .update(cx, |overlay, _, _| (
                    overlay.window_list_generation,
                    overlay.color_frame_generation,
                ))
                .expect("read reopened generations"),
            (3, 3)
        );
        assert_eq!(cx.windows().len(), window_count);
        super::close_all(cx);
    });
    cx.run_until_parked();

    cx.update(|cx| {
        assert!(super::session(cx)
            .pooled
            .iter()
            .any(|overlay| overlay.display_id == display_id));
    });
}

#[cfg(windows)]
#[herogpui::test]
fn parked_overlay_clears_surface_on_finish_before_reopen(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));

    let display_id = cx.read(|cx| cx.primary_display().expect("primary display").id());
    let display_bounds = cx.read(|cx| cx.primary_display().expect("primary display").bounds());
    cx.update(super::prewarm);

    let opened = cx.update(|cx| {
        let service = crate::state::state(cx);
        let opened = super::AreaOverlay::open_all_in_one(
            service,
            display_id,
            display_bounds,
            crate::capture::all_in_one::Choices::default(),
            super::OverlayLaunch {
                focus: false,
                deferred_show: true,
                generation: 0,
            },
            cx,
        )
        .expect("open pooled overlay");
        let any_window: gpui::AnyWindowHandle = opened.into();
        opened
            .update(cx, |overlay, _, _| {
                overlay.rect = Some(crate::capture::selection::Rect {
                    x: 40.,
                    y: 40.,
                    width: 160.,
                    height: 90.,
                });
            })
            .unwrap();
        any_window
            .update(cx, |_, window, cx| {
                window.draw(cx).clear(cx);
                assert!(
                    !window.painted_quads().is_empty(),
                    "active selection should paint quads"
                );
            })
            .unwrap();
        opened
            .update(cx, |overlay, _, _| {
                assert_eq!(overlay.surface_state, super::PooledSurfaceState::Live);
                overlay.screen_picker = true;
                overlay.hovered_window = Some(0);
            })
            .unwrap();
        super::close_all(cx);
        opened
    });
    cx.run_until_parked();

    let any_window: gpui::AnyWindowHandle = opened.into();

    cx.update(|cx| {
        opened
            .update(cx, |overlay, _, _| {
                assert!(overlay.parked);
                assert!(overlay.rect.is_none());
                assert!(overlay.all_in_one.is_none());
                assert!(!overlay.screen_picker);
                assert!(overlay.windows.is_empty());
                assert!(overlay.hovered_window.is_none());
                assert_eq!(overlay.surface_state, super::PooledSurfaceState::Dirty);
            })
            .unwrap();

        any_window
            .update(cx, |_, window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
                assert!(
                    window.painted_quads().is_empty(),
                    "parked finish frame must clear rendered selection"
                );
            })
            .unwrap();
        opened
            .update(cx, |overlay, _, _| {
                assert_eq!(overlay.surface_state, super::PooledSurfaceState::Dirty);
            })
            .unwrap();

        any_window
            .update(cx, |_, window, cx| {
                window.simulate_next_frame(cx);
            })
            .unwrap();
        opened
            .update(cx, |overlay, _, _| {
                assert_eq!(overlay.surface_state, super::PooledSurfaceState::Clean);
            })
            .unwrap();

        let reopened = super::AreaOverlay::open(
            crate::state::state(cx),
            display_id,
            display_bounds,
            crate::capture::intent::CaptureIntent::Screenshot,
            super::OverlayLaunch {
                focus: false,
                deferred_show: true,
                generation: 0,
            },
            cx,
        )
        .expect("reopen cleaned overlay");
        assert_eq!(reopened, opened);
        reopened
            .update(cx, |overlay, _, _| {
                assert!(!overlay.parked);
                assert!(overlay.rect.is_none());
                assert_eq!(overlay.surface_state, super::PooledSurfaceState::Clean);
            })
            .unwrap();
        super::raise_all(0, cx);
        reopened
            .update(cx, |overlay, _, _| {
                assert_eq!(overlay.surface_state, super::PooledSurfaceState::Live);
            })
            .unwrap();
        super::close_all(cx);
    });
    cx.run_until_parked();
}

#[cfg(windows)]
#[herogpui::test]
fn rapid_reopen_before_park_paint_gates_reveal_until_first_frame(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));

    let display_id = cx.read(|cx| cx.primary_display().expect("primary display").id());
    let display_bounds = cx.read(|cx| cx.primary_display().expect("primary display").bounds());
    cx.update(super::prewarm);

    cx.update(|cx| {
        let opened = super::AreaOverlay::open(
            crate::state::state(cx),
            display_id,
            display_bounds,
            crate::capture::intent::CaptureIntent::Screenshot,
            super::OverlayLaunch {
                focus: false,
                deferred_show: true,
                generation: 0,
            },
            cx,
        )
        .expect("open pooled overlay");
        let any_window: gpui::AnyWindowHandle = opened.into();
        opened
            .update(cx, |overlay, _, _| {
                overlay.rect = Some(crate::capture::selection::Rect {
                    x: 20.,
                    y: 20.,
                    width: 120.,
                    height: 80.,
                });
            })
            .unwrap();
        any_window
            .update(cx, |_, window, cx| {
                window.draw(cx).clear(cx);
            })
            .unwrap();

        super::replace_all(cx);

        let reopened = super::AreaOverlay::open(
            crate::state::state(cx),
            display_id,
            display_bounds,
            crate::capture::intent::CaptureIntent::Screenshot,
            super::OverlayLaunch {
                focus: false,
                deferred_show: true,
                generation: 0,
            },
            cx,
        )
        .expect("reopen before park frame");
        assert_eq!(reopened, opened);
        reopened
            .update(cx, |overlay, _, _| {
                assert!(!overlay.parked);
                assert!(overlay.rect.is_none());
                assert_eq!(overlay.surface_state, super::PooledSurfaceState::Dirty);
            })
            .unwrap();
        super::raise_all(0, cx);
        reopened
            .update(cx, |overlay, _, _| {
                assert_eq!(
                    overlay.surface_state,
                    super::PooledSurfaceState::AwaitingFirstPaint
                );
            })
            .unwrap();

        any_window
            .update(cx, |_, window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            })
            .unwrap();
        reopened
            .update(cx, |overlay, _, _| {
                assert!(!overlay.parked);
                assert_eq!(
                    overlay.surface_state,
                    super::PooledSurfaceState::AwaitingFirstPaint
                );
            })
            .unwrap();

        any_window
            .update(cx, |_, window, cx| {
                window.simulate_next_frame(cx);
            })
            .unwrap();
        reopened
            .update(cx, |overlay, _, _| {
                assert!(!overlay.parked);
                assert_eq!(overlay.surface_state, super::PooledSurfaceState::Live);
            })
            .unwrap();
        super::close_all(cx);
    });
    cx.run_until_parked();
}

#[herogpui::test]
fn pending_window_list_does_not_start_an_area_selection(cx: &mut TestAppContext) {
    use gpui::{point, Modifiers, MouseButton};
    use herogpui::gpui;

    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let (overlay, cx) = cx.add_window_view(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            focus,
        )
        .with_windows(Vec::new())
    });
    cx.refresh().expect("schedule a redraw");
    cx.run_until_parked();

    cx.simulate_mouse_down(
        point(px(100.0), px(100.0)),
        MouseButton::Left,
        Modifiers::none(),
    );

    assert!(overlay.read_with(cx, |overlay, _| {
        overlay.is_picking_windows() && overlay.interaction.is_none() && overlay.rect.is_none()
    }));
}

#[test]
fn window_lists_follow_the_overlay_generation_and_skip_ocr() {
    use crate::capture::all_in_one::{Choices, Mode, Target};

    assert!(super::accepts_window_list(
        Some(Choices {
            mode: Mode::Screenshot,
            target: Target::Window,
        }),
        2,
        2,
    ));
    assert!(!super::accepts_window_list(
        Some(Choices {
            mode: Mode::Screenshot,
            target: Target::Window,
        }),
        3,
        2,
    ));
    assert!(!super::accepts_window_list(
        Some(Choices {
            mode: Mode::Ocr,
            target: Target::Area,
        }),
        2,
        2,
    ));
    assert!(super::accepts_window_list(
        Some(Choices {
            mode: Mode::Record,
            target: Target::Screen,
        }),
        2,
        2,
    ));
}

#[herogpui::test]
fn switching_to_the_window_target_reuses_a_prefetched_list(cx: &mut TestAppContext) {
    use crate::capture::all_in_one::{Choices, Mode, Target};
    use crate::capture::windows_list::{Rect, WindowListItem};

    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let (overlay, cx) = cx.add_window_view(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut overlay = super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            focus,
        )
        .with_all_in_one(Choices {
            mode: Mode::Screenshot,
            target: Target::Area,
        });
        overlay.windows = vec![WindowListItem {
            window_id: 7,
            title: "Docs".into(),
            owner_name: "Browser".into(),
            owner_pid: 1,
            bounds: Rect {
                x: 10.0,
                y: 10.0,
                width: 300.0,
                height: 200.0,
            },
        }];
        overlay
    });
    cx.refresh().expect("schedule a redraw");
    cx.run_until_parked();
    let generation = overlay.read_with(cx, |overlay, _| overlay.window_list_generation());
    overlay.update(cx, |overlay, cx| {
        overlay.pointer = Some(gpui::point(px(80.), px(60.)));
        overlay.set_all_in_one_target(Target::Window, cx);
        assert_eq!(overlay.hovered_window, Some(0));
        let mut other = overlay.windows[0].clone();
        other.bounds.x = 400.;
        other.window_id = 8;
        overlay.replace_window_list(vec![other, overlay.windows[0].clone()], cx);
        assert_eq!(overlay.hovered_window, Some(1));
        overlay.replace_window_list(vec![overlay.windows[1].clone()], cx);
    });
    overlay.read_with(cx, |overlay, _| {
        assert!(overlay.is_picking_windows());
        assert!(overlay.window_list_generation() > generation);
        assert_eq!(overlay.windows.len(), 1);
        assert_eq!(overlay.windows[0].window_id, 7);
    });
}

#[herogpui::test]
fn escape_closes_the_focused_overlay(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| {
        crate::state::set_test_state(cx, config);
        super::init_bindings(cx);
    });
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let window = cx.add_window(|window, cx| {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            focus_handle,
        )
    });
    cx.refresh().expect("schedule a redraw");
    cx.run_until_parked();

    cx.simulate_keystrokes(window.into(), "escape");

    assert!(window.update(cx, |_, _, _| ()).is_err());
}

#[herogpui::test]
fn all_in_one_area_capture_closes_the_overlay(cx: &mut TestAppContext) {
    use gpui::{point, Modifiers, MouseButton};
    use herogpui::gpui;

    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    config.update(|settings| settings.screenshot.hide_desktop_icons = false);
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let (_overlay, cx) = cx.add_window_view(|window, cx| {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            focus_handle,
        )
        .with_all_in_one(crate::capture::all_in_one::Choices::default())
    });
    cx.refresh().expect("schedule a redraw");
    cx.run_until_parked();

    cx.simulate_mouse_down(
        point(px(100.0), px(100.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(
        point(px(300.0), px(250.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_up(
        point(px(300.0), px(250.0)),
        MouseButton::Left,
        Modifiers::none(),
    );

    assert!(cx.read(|cx| {
        cx.windows()
            .into_iter()
            .all(|window| window.downcast::<super::AreaOverlay>().is_none())
    }));
}

#[herogpui::test]
fn all_in_one_toolbar_click_does_not_start_a_selection(cx: &mut TestAppContext) {
    use gpui::{point, Modifiers, MouseButton};

    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds {
        origin: point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let (overlay, cx) = cx.add_window_view(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            focus,
        )
        .with_all_in_one(crate::capture::all_in_one::Choices::default())
    });
    cx.simulate_resize(bounds.size);
    cx.refresh().expect("schedule a redraw");
    cx.run_until_parked();

    cx.simulate_mouse_down(
        point(px(400.0), px(chrome::OVERLAY_TOOLBAR_TOP + 22.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    assert!(overlay.read_with(cx, |overlay, _| overlay.interaction.is_none()));
}

#[herogpui::test]
fn video_area_selection_opens_the_recording_control(cx: &mut TestAppContext) {
    use gpui::{point, Modifiers, MouseButton};
    use herogpui::gpui;

    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let (overlay, cx) = cx.add_window_view(|window, cx| {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            focus_handle,
        )
        .with_all_in_one(crate::capture::all_in_one::Choices::default())
    });
    overlay.update(cx, |overlay, cx| {
        overlay.set_all_in_one_mode(crate::capture::all_in_one::Mode::Record, cx)
    });
    cx.refresh().expect("schedule a redraw");
    cx.run_until_parked();

    cx.simulate_mouse_down(
        point(px(100.0), px(100.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(
        point(px(300.0), px(250.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_up(
        point(px(300.0), px(250.0)),
        MouseButton::Left,
        Modifiers::none(),
    );

    assert!(cx.read(|cx| cx.windows().into_iter().any(|window| window
        .downcast::<crate::windows::recording_control::RecordingControl>()
        .is_some())));
}

#[herogpui::test]
fn video_window_selection_releases_the_freeze_and_removes_the_selector(cx: &mut TestAppContext) {
    use crate::capture::all_in_one::{Choices, Mode, Target};
    use crate::capture::windows_list::{Rect, WindowListItem};

    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let generation = service.begin_freeze();
    service
        .finish_freeze(generation, Ok(()))
        .expect("finish freeze");
    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let overlay = cx.add_window(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            crate::capture::intent::CaptureIntent::Recording,
            focus,
        )
        .with_all_in_one(Choices {
            mode: Mode::Record,
            target: Target::Window,
        })
        .with_windows(vec![WindowListItem {
            window_id: 42,
            title: "Video".into(),
            owner_name: "Player".into(),
            owner_pid: 7,
            bounds: Rect {
                x: 100.0,
                y: 100.0,
                width: 640.0,
                height: 360.0,
            },
        }])
    });
    cx.update(|cx| {
        let display_id = cx.primary_display().expect("primary display").id();
        super::track_overlay(overlay.into(), display_id, generation, true, cx);
    });

    overlay
        .update(cx, |overlay, window, cx| {
            overlay.on_move(
                &gpui::MouseMoveEvent {
                    position: gpui::point(px(200.0), px(200.0)),
                    ..Default::default()
                },
                window,
                cx,
            );
            overlay.on_down(
                &gpui::MouseDownEvent {
                    position: gpui::point(px(780.0), px(580.0)),
                    ..Default::default()
                },
                window,
                cx,
            );
        })
        .expect("click outside the hovered window");
    cx.run_until_parked();
    assert!(overlay.update(cx, |_, _, _| ()).is_ok());
    overlay
        .update(cx, |overlay, window, cx| {
            overlay.on_down(
                &gpui::MouseDownEvent {
                    position: gpui::point(px(300.0), px(300.0)),
                    ..Default::default()
                },
                window,
                cx,
            );
        })
        .expect("confirm from the click without another move");
    cx.run_until_parked();

    assert!(overlay.update(cx, |_, _, _| ()).is_err());
    cx.update(|cx| {
        assert_eq!(super::session(cx).handles.len(), 1);
        assert_eq!(super::session(cx).handles[0].generation, 0);
        assert_eq!(super::session(cx).outlined_window_id, Some(42));
        assert!(cx.windows().into_iter().any(|window| window
            .downcast::<crate::windows::recording_control::RecordingControl>()
            .is_some()));
        #[cfg(target_os = "macos")]
        {
            assert!(super::session(cx).native_recording_overlay_requested);
            assert!(crate::windows::recording_control::RecordingControl::cancel_pre_recording(cx));
            assert_eq!(super::session(cx).outlined_window_id, None);
        }
    });
    #[cfg(target_os = "macos")]
    {
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(!super::session(cx).native_recording_overlay_requested);
        });
    }
}

#[herogpui::test]
fn all_in_one_mode_and_intent_stay_in_sync(cx: &mut TestAppContext) {
    use crate::capture::all_in_one::{Choices, Mode, Target};
    use crate::capture::intent::CaptureIntent;

    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let (overlay, cx) = cx.add_window_view(|window, cx| {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            CaptureIntent::Screenshot,
            focus_handle,
        )
        .with_all_in_one(Choices {
            mode: Mode::Record,
            target: Target::Screen,
        })
    });
    overlay.update(cx, |overlay, cx| overlay.apply_all_in_one_target(cx));

    assert_eq!(
        overlay.read_with(cx, |overlay, _| overlay.intent),
        CaptureIntent::Recording
    );
    assert!(overlay.read_with(cx, |overlay, _| overlay.is_picking_screen()));
    assert_eq!(
        overlay.read_with(cx, |overlay, _| overlay.cursor),
        gpui::CursorStyle::default()
    );
    assert_eq!(
        overlay.read_with(cx, |overlay, _| (
            overlay.screen_picker_dimmed(false),
            overlay.screen_picker_dimmed(true),
        )),
        (Some(true), Some(false))
    );
    overlay.update(cx, |overlay, cx| overlay.set_all_in_one_mode(Mode::Ocr, cx));
    assert_eq!(
        overlay.read_with(cx, |overlay, _| overlay.intent),
        CaptureIntent::Ocr
    );
    assert_eq!(
        overlay.read_with(cx, |overlay, _| overlay.all_in_one.expect("choices").target),
        Target::Area
    );
    overlay.update(cx, |overlay, cx| {
        overlay.set_all_in_one_mode(Mode::Record, cx)
    });
    assert_eq!(
        overlay.read_with(cx, |overlay, _| overlay.intent),
        CaptureIntent::Recording
    );
    assert_eq!(
        overlay.read_with(cx, |overlay, _| overlay.all_in_one.expect("choices").target),
        Target::Screen
    );
}

#[herogpui::test]
fn dedicated_display_picker_reuses_the_screen_target_state(cx: &mut TestAppContext) {
    use crate::capture::intent::CaptureIntent;

    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let (overlay, cx) = cx.add_window_view(|window, cx| {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            CaptureIntent::Screenshot,
            focus_handle,
        )
        .with_screen_picker()
    });

    assert!(overlay.read_with(cx, |overlay, _| overlay.is_picking_screen()));
    assert_eq!(
        overlay.read_with(cx, |overlay, _| overlay.screen_picker_dimmed(false)),
        Some(true)
    );
    assert_eq!(overlay.read_with(cx, |overlay, _| overlay.all_in_one), None);
    assert_eq!(
        overlay.read_with(cx, |overlay, _| overlay.cursor),
        gpui::CursorStyle::default()
    );
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn unfocused_display_picker_highlights_pointer_entry_and_exit(cx: &mut TestAppContext) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
    });
    let service = cx.read(crate::state::state);
    let (_, visual) = herogpui::test::open_window(cx, move |_, cx| {
        super::AreaOverlay::with_focus(
            gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(800.), px(600.))),
            1.,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            cx.focus_handle(),
        )
        .with_screen_picker()
    });
    visual.simulate_resize(size(px(800.), px(600.)));
    visual.settle();
    assert!(!visual.update(|window, _| window.is_window_hovered()));
    assert!(visual.debug_bounds("display-picker-dim").is_some());

    for inside in [true, false, true] {
        if inside {
            visual.simulate_mouse_move(
                gpui::point(px(100.), px(100.)),
                None,
                gpui::Modifiers::none(),
            );
        } else {
            visual.simulate_event(gpui::MouseExitEvent {
                position: gpui::point(px(801.), px(100.)),
                pressed_button: None,
                modifiers: gpui::Modifiers::none(),
            });
        }
        visual.settle();
        assert_eq!(visual.debug_bounds("display-picker-dim").is_none(), inside);
    }
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn unfocused_window_picker_highlights_target_after_list_arrives(cx: &mut TestAppContext) {
    use crate::capture::windows_list::{Rect, WindowListItem};
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
    });
    let service = cx.read(crate::state::state);
    let (overlay, visual) = herogpui::test::open_window(cx, move |_, cx| {
        super::AreaOverlay::with_focus(
            gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(800.), px(600.))),
            1.,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            cx.focus_handle(),
        )
        .with_windows(Vec::new())
    });
    visual.simulate_resize(size(px(800.), px(600.)));
    visual.settle();
    visual.simulate_mouse_move(
        gpui::point(px(100.), px(100.)),
        None,
        gpui::Modifiers::none(),
    );
    visual.settle();
    assert!(visual.debug_bounds("window-picker-dim").is_some());
    visual.update(|_, cx| {
        overlay.update(cx, |overlay, cx| {
            assert!(overlay.apply_window_list(
                overlay.window_list_generation(),
                vec![WindowListItem {
                    window_id: 42,
                    title: "Target".into(),
                    owner_name: "App".into(),
                    owner_pid: 1,
                    bounds: Rect {
                        x: 50.,
                        y: 50.,
                        width: 200.,
                        height: 200.,
                    },
                }],
                cx,
            ));
        });
    });
    visual.settle();
    assert!(visual.debug_bounds("window-picker-dim").is_none());
    visual.simulate_event(gpui::MouseExitEvent {
        position: gpui::point(px(801.), px(100.)),
        pressed_button: None,
        modifiers: gpui::Modifiers::none(),
    });
    visual.settle();
    assert!(visual.debug_bounds("window-picker-dim").is_some());
    visual.simulate_mouse_move(
        gpui::point(px(100.), px(100.)),
        None,
        gpui::Modifiers::none(),
    );
    visual.settle();
    assert!(visual.debug_bounds("window-picker-dim").is_none());
}

#[herogpui::test]
fn all_in_one_mode_syncs_across_overlay_windows(cx: &mut TestAppContext) {
    use crate::capture::all_in_one::{Choices, Mode};
    use crate::capture::intent::CaptureIntent;

    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let first = cx.add_window(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service.clone(),
            CaptureIntent::Screenshot,
            focus,
        )
        .with_all_in_one(Choices::default())
    });
    let second = cx.add_window(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        super::AreaOverlay::with_focus(bounds, 1.0, service, CaptureIntent::Screenshot, focus)
            .with_all_in_one(Choices::default())
    });
    cx.update(|cx| {
        let display_id = cx.primary_display().expect("primary display").id();
        super::track_overlay(first.into(), display_id, 1, true, cx);
        super::track_overlay(second.into(), display_id, 1, false, cx);
    });

    first
        .update(cx, |overlay, _window, cx| {
            overlay.set_all_in_one_mode(Mode::Record, cx);
        })
        .expect("update first overlay");
    cx.run_until_parked();

    let (choices, intent) = second
        .update(cx, |overlay, _window, _cx| {
            (overlay.all_in_one.expect("choices"), overlay.intent)
        })
        .expect("read second overlay");
    assert_eq!(choices.mode, Mode::Record);
    assert_eq!(intent, CaptureIntent::Recording);
}

#[herogpui::test]
fn color_picker_is_exclusive_and_escape_leaves_the_overlay_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config =
        Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
    cx.update(|cx| {
        crate::state::set_test_state(cx, config);
        super::init_bindings(cx);
    });
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let first = cx.add_window(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            focus,
        )
        .with_all_in_one(crate::capture::all_in_one::Choices::default())
    });
    cx.refresh().expect("schedule the initial redraw");
    cx.run_until_parked();
    first
        .update(cx, |overlay, window, cx| {
            let toolbar_focus = cx.focus_handle();
            window.focus(&toolbar_focus, cx);
            overlay.start_color_picker(window, cx);
            assert!(overlay.focus_handle.is_focused(window));
        })
        .expect("start color picker");

    assert!(first
        .update(cx, |overlay, _window, _cx| {
            overlay.picking_color && overlay.all_in_one.is_some()
        })
        .expect("read picker state"));
    first
        .update(cx, |overlay, _window, cx| {
            overlay.set_all_in_one_target(crate::capture::all_in_one::Target::Screen, cx);
            assert!(!overlay.picking_color);
        })
        .expect("select another target");
    first
        .update(cx, |overlay, window, cx| {
            overlay.start_color_picker(window, cx);
            overlay.set_all_in_one_mode(crate::capture::all_in_one::Mode::Record, cx);
            assert!(!overlay.picking_color);
            overlay.start_color_picker(window, cx);
        })
        .expect("select another mode");
    cx.simulate_keystrokes(first.into(), "escape");
    cx.run_until_parked();

    assert!(first
        .update(cx, |overlay, _window, _cx| !overlay.picking_color)
        .expect("overlay stays open after leaving pick mode"));
    cx.simulate_keystrokes(first.into(), "escape");
    cx.run_until_parked();

    assert!(first.update(cx, |_, _, _| ()).is_err());
}

#[herogpui::test]
fn color_picker_card_click_copies_the_display_pixel(cx: &mut TestAppContext) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let (overlay, visual) = herogpui::test::open_window(cx, |_, cx| {
        super::AreaOverlay::with_focus(
            gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(400.), px(300.))),
            1.,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            cx.focus_handle(),
        )
    });
    visual.simulate_resize(size(px(400.), px(300.)));
    visual.update(|_, cx| {
        overlay.update(cx, |overlay, cx| {
            overlay.picking_color = true;
            overlay.pointer = Some(gpui::point(px(100.), px(100.)));
            overlay.color_frame = Some(Arc::new(image::RgbaImage::from_fn(800, 600, |x, y| {
                image::Rgba(match (x >= 400, y >= 300) {
                    (false, false) => [240, 80, 64, 255],
                    (true, false) => [64, 112, 192, 255],
                    (false, true) => [48, 160, 104, 255],
                    (true, true) => [184, 96, 192, 255],
                })
            })));
            cx.notify();
        });
    });
    let card = visual.expect("color-picker-card");
    assert!(card.center().x > px(200.) && card.center().y > px(150.));
    visual.simulate_mouse_down(
        card.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    assert_eq!(
        cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("#b860c0".to_string())
    );
}

#[herogpui::test]
fn color_picker_cycles_formats_persists_selection_and_copies_formatted_value(
    cx: &mut TestAppContext,
) {
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.json");
    let config = Arc::new(ConfigStore::load_at(config_path.clone()).unwrap());
    config.update(|config| config.editor.color_picker_format = "rgb".into());
    cx.update(|cx| {
        crate::state::set_test_state(cx, config.clone());
        super::init_bindings(cx);
    });
    let service = cx.read(crate::state::state);
    let (overlay, visual) = herogpui::test::open_window(cx, |window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        super::AreaOverlay::with_focus(
            gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(400.), px(300.))),
            1.,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            focus,
        )
    });
    visual.simulate_resize(size(px(400.), px(300.)));
    visual.update(|_, cx| {
        overlay.update(cx, |overlay, cx| {
            overlay.picking_color = true;
            overlay.pointer = Some(gpui::point(px(100.), px(100.)));
            overlay.color_frame = Some(Arc::new(image::RgbaImage::from_pixel(
                400,
                300,
                image::Rgba([255, 0, 0, 255]),
            )));
            cx.notify();
        });
    });
    assert_eq!(
        overlay.read_with(visual, |overlay, _| overlay.color_format),
        crate::capture::color_picker::ColorFormat::Rgb
    );

    visual.simulate_keystrokes("tab");
    visual.settle();
    assert_eq!(
        overlay.read_with(visual, |overlay, _| overlay.color_format),
        crate::capture::color_picker::ColorFormat::Hsl
    );
    assert_eq!(config.get().editor.color_picker_format, "hsl");

    visual.simulate_keystrokes("tab");
    visual.settle();
    assert_eq!(
        overlay.read_with(visual, |overlay, _| overlay.color_format),
        crate::capture::color_picker::ColorFormat::Oklch
    );
    assert_eq!(config.get().editor.color_picker_format, "oklch");

    let card = visual.expect("color-picker-card");
    visual.simulate_mouse_down(
        card.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    let copied = cx
        .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .expect("clipboard text");
    assert_eq!(
        copied,
        crate::capture::color_picker::ColorFormat::Oklch.format_clipboard([255, 0, 0])
    );

    config.flush();
    let reloaded = ConfigStore::load_at(config_path).unwrap();
    assert_eq!(reloaded.get().editor.color_picker_format, "oklch");
}

#[herogpui::test]
fn selection_uses_the_release_position_when_moving_and_resizing(cx: &mut TestAppContext) {
    use gpui::{point, Modifiers, MouseButton};

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let (overlay, cx) = cx.add_window_view(|_, cx| {
        super::AreaOverlay::with_focus(
            gpui::Bounds::new(point(px(-800.), px(0.)), size(px(800.), px(600.))),
            1.5,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            cx.focus_handle(),
        )
    });
    for (start, moved, released, expected) in [
        (
            (150., 150.),
            (160., 160.),
            (175., 180.),
            (125., 130., 200., 150.),
        ),
        (
            (300., 250.),
            (310., 260.),
            (330., 280.),
            (100., 100., 230., 180.),
        ),
    ] {
        overlay.update(cx, |overlay, cx| {
            overlay.rect = Some(super::selection::Rect {
                x: 100.,
                y: 100.,
                width: 200.,
                height: 150.,
            });
            cx.notify();
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        cx.simulate_mouse_down(
            point(px(start.0), px(start.1)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            point(px(moved.0), px(moved.1)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            point(px(released.0), px(released.1)),
            MouseButton::Left,
            Modifiers::none(),
        );
        let rect = overlay.read_with(cx, |overlay, _| overlay.rect.unwrap());
        assert_eq!((rect.x, rect.y, rect.width, rect.height), expected);
    }
}

#[cfg(not(target_os = "macos"))]
#[herogpui::test]
fn recording_handoff_and_rollback_toggle_every_recording_overlay(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
    cx.update(|cx| crate::state::set_test_state(cx, config));
    let service = cx.read(crate::state::state);
    let primary_bounds = gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(800.), px(600.)));
    let secondary_bounds =
        gpui::Bounds::new(gpui::point(px(800.), px(0.)), size(px(800.), px(600.)));
    let primary = cx.add_window(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        super::AreaOverlay::with_focus(
            primary_bounds,
            1.,
            service.clone(),
            crate::capture::intent::CaptureIntent::Recording,
            focus,
        )
    });
    let secondary = cx.add_window(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        super::AreaOverlay::with_focus(
            secondary_bounds,
            1.,
            service,
            crate::capture::intent::CaptureIntent::Recording,
            focus,
        )
    });
    cx.update(|cx| {
        let display_id = cx.primary_display().expect("primary display").id();
        super::track_overlay(primary.into(), display_id, 1, true, cx);
        super::track_overlay(secondary.into(), display_id, 1, false, cx);
        super::begin_recording_handoff(
            super::ScreenRect {
                x: 100,
                y: 120,
                width: 300,
                height: 200,
            },
            cx,
        );
    });
    let primary_after_handoff = primary
        .update(cx, |overlay, _, _| (overlay.handed_off, overlay.rect))
        .unwrap();
    let secondary_after_handoff = secondary
        .update(cx, |overlay, _, _| (overlay.handed_off, overlay.rect))
        .unwrap();
    assert!(primary_after_handoff.0);
    assert!(primary_after_handoff.1.is_some());
    assert!(secondary_after_handoff.0);
    assert!(secondary_after_handoff.1.is_none());

    cx.update(super::rollback_recording_handoff);
    let primary_after_rollback = primary
        .update(cx, |overlay, _, _| overlay.handed_off)
        .unwrap();
    let secondary_after_rollback = secondary
        .update(cx, |overlay, _, _| overlay.handed_off)
        .unwrap();
    assert!(!primary_after_rollback);
    assert!(!secondary_after_rollback);
}

#[herogpui::test]
fn all_in_one_record_mode_toggles_video_settings_modal_and_dismisses_on_escape(
    cx: &mut TestAppContext,
) {
    use crate::capture::all_in_one::{Choices, Mode, Target};
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
    });
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(1200.), px(800.)));
    let (overlay, visual) = herogpui::test::open_window(cx, |window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            crate::capture::intent::CaptureIntent::Recording,
            focus,
        )
        .with_all_in_one(Choices {
            mode: Mode::Record,
            target: Target::Area,
        })
    });
    visual.settle();
    assert!(visual.debug_bounds("video-settings-modal").is_none());

    visual.update(|window, cx| {
        overlay.update(cx, |this, cx| this.toggle_capture_settings(window, cx));
    });
    visual.settle();
    assert!(visual.debug_bounds("video-settings-modal").is_some());

    overlay.update(visual, |this, cx| {
        this.set_all_in_one_mode(Mode::Screenshot, cx);
    });
    visual.settle();
    assert!(visual.debug_bounds("video-settings-modal").is_none());

    visual.update(|window, cx| {
        overlay.update(cx, |this, cx| {
            this.set_all_in_one_mode(Mode::Record, cx);
            this.toggle_capture_settings(window, cx);
        });
    });
    visual.settle();
    assert!(visual.debug_bounds("video-settings-modal").is_some());

    visual.press("escape");
    visual.settle();
    assert!(visual.debug_bounds("video-settings-modal").is_none());
    assert!(!overlay.read_with(visual, |this, _| this.capture_settings_open));
}

#[herogpui::test]
fn all_in_one_screenshot_and_record_share_identical_toolbar_bounds_and_toggle_screenshot_settings(
    cx: &mut TestAppContext,
) {
    use crate::capture::all_in_one::{Choices, Mode, Target};
    use herogpui::test::TestWindowExt;

    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
    cx.update(|cx| {
        herogpui::init(cx);
        crate::state::set_test_state(cx, config);
    });
    let service = cx.read(crate::state::state);
    let bounds = gpui::Bounds::new(gpui::point(px(0.), px(0.)), size(px(1200.), px(800.)));
    let (overlay, visual) = herogpui::test::open_window(cx, |window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        super::AreaOverlay::with_focus(
            bounds,
            1.0,
            service,
            crate::capture::intent::CaptureIntent::Screenshot,
            focus,
        )
        .with_all_in_one(Choices {
            mode: Mode::Screenshot,
            target: Target::Area,
        })
    });
    visual.settle();
    let screenshot_close = visual.debug_bounds("all-in-one-close");
    let screenshot_settings_btn = visual.debug_bounds("all-in-one-screenshot-settings");
    assert!(screenshot_close.is_some());
    assert!(screenshot_settings_btn.is_some());
    assert!(visual.debug_bounds("screenshot-settings-modal").is_none());

    visual.update(|window, cx| {
        overlay.update(cx, |this, cx| this.toggle_capture_settings(window, cx));
    });
    visual.settle();
    assert!(visual.debug_bounds("screenshot-settings-modal").is_some());

    visual.press("escape");
    visual.settle();
    assert!(visual.debug_bounds("screenshot-settings-modal").is_none());
    assert!(!overlay.read_with(visual, |this, _| this.capture_settings_open));

    visual.update(|window, cx| {
        overlay.update(cx, |this, cx| {
            this.toggle_capture_settings(window, cx);
        });
    });
    visual.settle();
    assert!(visual.debug_bounds("screenshot-settings-modal").is_some());

    overlay.update(visual, |this, cx| {
        this.set_all_in_one_mode(Mode::Record, cx);
    });
    visual.settle();
    assert!(visual.debug_bounds("screenshot-settings-modal").is_none());
    assert!(!overlay.read_with(visual, |this, _| this.capture_settings_open));
    let record_close = visual.debug_bounds("all-in-one-close");
    let video_settings_btn = visual.debug_bounds("all-in-one-video-settings");
    assert!(record_close.is_some());
    assert!(video_settings_btn.is_some());
    assert_eq!(screenshot_close, record_close);
    assert_eq!(screenshot_settings_btn, video_settings_btn);
}
