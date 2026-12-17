use gpui::{AppContext, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
use herogpui::gpui;

use crate::editor::window::EditorWindow;
use crate::history_store::{HistoryItem, HistoryItemType};

use super::super::{
    capture, click_measured, event, hover, point, px, settle, size, HeadlessAppContext, Modifiers,
    Path,
};

fn draw_workflow_annotations(
    cx: &mut HeadlessAppContext,
    editor: gpui::WindowHandle<EditorWindow>,
) -> (
    Vec<crate::editor::annotations::Annotation>,
    Vec<u8>,
    gpui::Bounds<gpui::Pixels>,
) {
    let window = editor.into();
    settle(cx, window);
    click_measured(cx, window, "editor-tools", 0);
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(Box::new(crate::editor::actions::ZoomReset), cx)
    })
    .unwrap();
    settle(cx, window);
    let bounds = cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        assert_eq!(editor.zoom, 1.);
        editor.bounds.borrow().unwrap()
    });
    for (index, start, end) in [
        (0, (80., 80.), (200., 140.)),
        (1, (240., 100.), (380., 100.)),
        (2, (60., 200.), (220., 300.)),
        (8, (400., 200.), (560., 300.)),
    ] {
        click_measured(cx, window, "editor-tools", index);
        let start = bounds.origin + point(px(start.0), px(start.1));
        let end = bounds.origin + point(px(end.0), px(end.1));
        event(
            cx,
            window,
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
            window,
            PlatformInput::MouseMove(MouseMoveEvent {
                position: end - point(px(20.), px(10.)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::none(),
            }),
        );
        event(
            cx,
            window,
            PlatformInput::MouseUp(MouseUpEvent {
                position: end,
                button: MouseButton::Left,
                click_count: 1,
                modifiers: Modifiers::none(),
            }),
        );
        settle(cx, window);
    }
    hover(cx, window, 20., 700.);
    let (annotations, png) = cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        assert_eq!(editor.history.current().len(), 4);
        assert!(matches!(&editor.history.current()[2], crate::editor::annotations::Annotation::Rectangle { width, height, .. } if *width == 160. && *height == 100.), "the release position must finish the shape");
        assert!(matches!(&editor.history.current()[0], crate::editor::annotations::Annotation::Pen { points, .. } if points.ends_with(&[200., 140.])), "the release position must finish the stroke");
        (
            editor.history.current().to_vec(),
            editor.export_png().unwrap(),
        )
    });
    (annotations, png, bounds)
}

pub(super) fn annotate_capture_roundtrip(
    cx: &mut HeadlessAppContext,
    editor: gpui::WindowHandle<EditorWindow>,
    source: &Path,
    scratch: &Path,
) {
    let original = image::open(source).unwrap().to_rgba8();
    let (annotations, png, bounds) = draw_workflow_annotations(cx, editor);
    let exported = image::load_from_memory(&png).unwrap().to_rgba8();
    assert_eq!(exported.dimensions(), original.dimensions());
    assert_ne!(
        exported, original,
        "annotations must change the captured pixels"
    );
    let rectangle = annotations
        .iter()
        .find_map(|annotation| match annotation {
            crate::editor::annotations::Annotation::Rectangle {
                x,
                y,
                width,
                height,
                fill,
                ..
            } => Some((*x, *y, *width, *height, fill.is_none())),
            _ => None,
        })
        .expect("the workflow must include its rectangle annotation");
    assert_eq!(rectangle, (60., 200., 160., 100., true));
    let background = original.get_pixel(140, 250).0;
    let changed_rectangle_edge = (130..150)
        .flat_map(|x| (197..204).map(move |y| (x, y)))
        .filter(|(x, y)| {
            exported
                .get_pixel(*x, *y)
                .0
                .iter()
                .zip(background)
                .any(|(actual, expected)| actual.abs_diff(expected) > 8)
        })
        .count();
    assert!(
        changed_rectangle_edge >= 10,
        "the rectangle's top edge must render over the captured source"
    );
    assert_eq!(exported.get_pixel(140, 250).0, background);
    let saved = scratch.join("capture-annotated.png");
    std::fs::write(&saved, &png).unwrap();
    assert_eq!(image::open(source).unwrap().to_rgba8(), original);

    let preview = cx.capture_screenshot(editor.into()).unwrap();
    let preview = image::imageops::crop_imm(
        &preview,
        f32::from(bounds.left()).round() as u32,
        f32::from(bounds.top()).round() as u32,
        exported.width(),
        exported.height(),
    )
    .to_image();
    assert!(
        preview
            .pixels()
            .zip(exported.pixels())
            .all(|(actual, expected)| {
                actual
                    .0
                    .iter()
                    .zip(expected.0)
                    .all(|(actual, expected)| actual.abs_diff(expected) <= 2)
            }),
        "captured editor preview must match the annotated PNG"
    );

    cx.update_window(editor.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    let reopened = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(1.);
            cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
        })
        .unwrap();
    settle(cx, reopened.into());
    cx.update(|cx| {
        let reopened = reopened.read(cx).unwrap();
        assert_eq!(reopened.history.current(), annotations);
        assert_eq!(
            image::load_from_memory(&reopened.export_png().unwrap())
                .unwrap()
                .to_rgba8(),
            exported
        );
    });
    cx.update_window(reopened.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();

    let flattened = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(1.);
            cx.new(|cx| EditorWindow::from_file(saved.to_str().unwrap(), window, cx))
        })
        .unwrap();
    settle(cx, flattened.into());
    cx.update(|cx| {
        let flattened = flattened.read(cx).unwrap();
        assert!(flattened.history.current().is_empty());
        assert_eq!(
            image::load_from_memory(&flattened.export_png().unwrap())
                .unwrap()
                .to_rgba8(),
            exported
        );
    });
    assert_eq!(image::open(saved).unwrap().to_rgba8(), exported);
    cx.update_window(flattened.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    println!("captured screenshot annotations, preview/export, history reopen, and flattened PNG reopen passed");
}

pub(in crate::ui::parity) fn screenshot(
    cx: &mut HeadlessAppContext,
    output: &Path,
    scratch: &Path,
) {
    let source = scratch.join("workflow-capture.png");
    std::fs::copy(scratch.join("capture.png"), &source).unwrap();
    crate::history_store::add_item(
        HistoryItem {
            id: "visual-workflow".into(),
            timestamp: 0,
            original_path: source.to_string_lossy().into_owned(),
            r#type: HistoryItemType::Screenshot,
            editor_state: None,
            duration: None,
            pinned: false,
        },
        10,
        true,
    );
    let editor = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(1.);
            cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
        })
        .unwrap();
    let (annotations, png, bounds) = draw_workflow_annotations(cx, editor);
    let window = editor.into();
    let saved = scratch.join("workflow-saved.png");
    std::fs::write(&saved, &png).unwrap();
    capture(cx, editor.into(), output, "workflow-annotated");
    let preview = cx.capture_screenshot(window).unwrap();
    let preview = image::imageops::crop_imm(
        &preview,
        f32::from(bounds.left()).round() as u32,
        f32::from(bounds.top()).round() as u32,
        640,
        360,
    )
    .to_image();
    preview.save(output.join("workflow-preview.png")).unwrap();
    let exported = image::load_from_memory(&png).unwrap().to_rgba8();
    exported.save(output.join("workflow-export.png")).unwrap();
    let significant = preview
        .pixels()
        .zip(exported.pixels())
        .filter(|(actual, expected)| {
            actual
                .0
                .iter()
                .zip(expected.0)
                .any(|(actual, expected)| actual.abs_diff(expected) > 2)
        })
        .count();
    assert_eq!(
        significant, 0,
        "preview/export differ beyond two channel levels"
    );
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    let reopened = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(1.);
            cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
        })
        .unwrap();
    settle(cx, reopened.into());
    cx.update(|cx| {
        let reopened = reopened.read(cx).unwrap();
        assert_eq!(reopened.history.current(), annotations);
        assert_eq!(
            image::load_from_memory(&reopened.export_png().unwrap())
                .unwrap()
                .to_rgba8(),
            exported
        );
    });
    capture(cx, reopened.into(), output, "workflow-history-reopened");
    let flattened = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(1.);
            cx.new(|cx| EditorWindow::from_file(saved.to_str().unwrap(), window, cx))
        })
        .unwrap();
    settle(cx, flattened.into());
    cx.update(|cx| {
        let flattened = flattened.read(cx).unwrap();
        assert!(flattened.history.current().is_empty());
        assert_eq!(
            image::load_from_memory(&flattened.export_png().unwrap())
                .unwrap()
                .to_rgba8(),
            exported
        );
    });
    capture(cx, flattened.into(), output, "workflow-saved-reopened");
    println!("annotation, PNG save, history reopen and flattened reopen passed; preview/export changed pixels above two channel levels: {significant}");

    let delayed_source = scratch.join("workflow-delayed-state.png");
    std::fs::copy(scratch.join("capture.png"), &delayed_source).unwrap();
    crate::history_store::add_item(
        HistoryItem {
            id: "visual-debounced-editor-state".into(),
            timestamp: 0,
            original_path: delayed_source.to_string_lossy().into_owned(),
            r#type: HistoryItemType::Screenshot,
            editor_state: None,
            duration: None,
            pinned: false,
        },
        10,
        true,
    );
    let delayed_editor = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(1.);
            cx.new(|cx| EditorWindow::from_file(delayed_source.to_str().unwrap(), window, cx))
        })
        .unwrap();
    let delayed_window = delayed_editor.into();
    settle(cx, delayed_window);
    click_measured(cx, delayed_window, "editor-tools", 2);
    let delayed_bounds = cx.update(|cx| delayed_editor.read(cx).unwrap().bounds.borrow().unwrap());
    drag_rectangle(
        cx,
        delayed_window,
        delayed_bounds.origin,
        (40., 40.),
        (100., 80.),
    );
    let (delayed_annotations, delayed_png) = cx.update(|cx| {
        let editor = delayed_editor.read(cx).unwrap();
        (
            editor.history.current().to_vec(),
            editor.export_png().unwrap(),
        )
    });
    assert!(crate::history_store::editor_state_for_path(&delayed_source).is_none());
    cx.run_until_parked();
    cx.advance_clock(std::time::Duration::from_millis(200));
    cx.update(|cx| delayed_editor.update(cx, |editor, _, cx| editor.select_all_annotations(cx)))
        .unwrap();
    cx.run_until_parked();
    cx.advance_clock(std::time::Duration::from_millis(299));
    cx.run_until_parked();
    assert!(crate::history_store::editor_state_for_path(&delayed_source).is_none());
    cx.advance_clock(std::time::Duration::from_millis(1));
    cx.run_until_parked();
    assert_eq!(
        crate::history_store::editor_state_for_path(&delayed_source)
            .and_then(|state| state["annotations"]
                .as_array()
                .map(|annotations| annotations.len())),
        Some(1),
        "the debounced editor state must reach history while its window remains open"
    );
    let delayed_reopened = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(1.);
            cx.new(|cx| EditorWindow::from_file(delayed_source.to_str().unwrap(), window, cx))
        })
        .unwrap();
    settle(cx, delayed_reopened.into());
    cx.update(|cx| {
        let reopened = delayed_reopened.read(cx).unwrap();
        assert_eq!(reopened.history.current(), delayed_annotations);
        assert_eq!(reopened.export_png().unwrap(), delayed_png);
    });
    cx.update_window(delayed_reopened.into(), |_, window, _| {
        window.remove_window()
    })
    .unwrap();
    cx.update_window(delayed_window, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        crate::history_store::delete_item("visual-debounced-editor-state"),
        crate::history_store::DeleteOutcome::Deleted
    );

    let draft_source = scratch.join("workflow-draft-state.png");
    std::fs::copy(scratch.join("capture.png"), &draft_source).unwrap();
    crate::history_store::add_item(
        HistoryItem {
            id: "visual-draft-flush".into(),
            timestamp: 0,
            original_path: draft_source.to_string_lossy().into_owned(),
            r#type: HistoryItemType::Screenshot,
            editor_state: None,
            duration: None,
            pinned: false,
        },
        10,
        true,
    );
    let draft_editor = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(1.);
            cx.new(|cx| EditorWindow::from_file(draft_source.to_str().unwrap(), window, cx))
        })
        .unwrap();
    let draft_window = draft_editor.into();
    settle(cx, draft_window);
    click_measured(cx, draft_window, "editor-tools", 2);
    let draft_bounds = cx.update(|cx| draft_editor.read(cx).unwrap().bounds.borrow().unwrap());
    drag_rectangle(
        cx,
        draft_window,
        draft_bounds.origin,
        (40., 40.),
        (100., 80.),
    );
    let uncommitted_start = draft_bounds.origin + point(px(140.), px(100.));
    event(
        cx,
        draft_window,
        PlatformInput::MouseDown(MouseDownEvent {
            position: uncommitted_start,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Modifiers::none(),
            first_mouse: false,
        }),
    );
    cx.update_window(draft_window, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        crate::history_store::editor_state_for_path(&draft_source)
            .and_then(|state| state["annotations"]
                .as_array()
                .map(|annotations| annotations.len())),
        Some(1),
        "closing during a new draft must persist the last committed annotation"
    );
    assert_eq!(
        crate::history_store::delete_item("visual-draft-flush"),
        crate::history_store::DeleteOutcome::Deleted
    );
    println!("editor history saves after 500ms and reopens while the original editor stays open");
}

pub(super) fn drag_rectangle(
    cx: &mut HeadlessAppContext,
    window: gpui::AnyWindowHandle,
    origin: gpui::Point<gpui::Pixels>,
    start: (f32, f32),
    end: (f32, f32),
) {
    let start = origin + point(px(start.0), px(start.1));
    let end = origin + point(px(end.0), px(end.1));
    for input in [
        PlatformInput::MouseDown(MouseDownEvent {
            position: start,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Modifiers::none(),
            first_mouse: false,
        }),
        PlatformInput::MouseMove(MouseMoveEvent {
            position: end,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::none(),
        }),
        PlatformInput::MouseUp(MouseUpEvent {
            position: end,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Modifiers::none(),
        }),
    ] {
        event(cx, window, input);
    }
}

pub(super) fn check_circle_selection(
    cx: &mut HeadlessAppContext,
    editor: gpui::WindowHandle<EditorWindow>,
    scale: f32,
    scratch: &Path,
    label: &str,
) {
    let window = editor.into();
    let original = editor
        .update(cx, |editor, _, _| {
            std::mem::replace(
                &mut editor.history,
                crate::editor::annotations::AnnotationHistory::new(Vec::new()),
            )
        })
        .unwrap();
    for (weight, stroke_width) in [("thin", 1.), ("thick", 12.)] {
        editor
            .update(cx, |editor, _, cx| {
                editor.history.replace_current(vec![
                    crate::editor::annotations::Annotation::Circle {
                        id: "overlapped-circle".into(),
                        x: 300.,
                        y: 180.,
                        radius: 70.,
                        stroke: "#ff00ff".into(),
                        stroke_width,
                        fill: Some("#ff00ff".into()),
                    },
                    crate::editor::annotations::Annotation::Highlight {
                        id: "circle-overlap".into(),
                        points: vec![240., 110., 360., 110.],
                        fill: "#00ffff".into(),
                        opacity: 1.,
                        stroke_width: 40.,
                    },
                ]);
                let mut later = editor.history.current().to_vec();
                if let crate::editor::annotations::Annotation::Circle { x, .. } = &mut later[0] {
                    *x += 20.;
                }
                editor.history.push(later);
                assert!(editor.history.undo());
                cx.notify();
            })
            .unwrap();
        settle(cx, window);
        let bounds = cx.update(|cx| editor.read(cx).unwrap().bounds.borrow().unwrap());
        let before = cx.capture_screenshot(window).unwrap();
        let saved = cx.update(|cx| editor.read(cx).unwrap().export_png().unwrap());
        super::super::click(
            cx,
            window,
            f32::from(bounds.left()) + 300. * 0.73 / scale,
            f32::from(bounds.top()) + 180. * 0.73 / scale,
        );
        cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            assert_eq!(editor.snapshot.borrow().selected, ["overlapped-circle"]);
            assert_eq!(editor.export_png().unwrap(), saved);
            assert!(editor.history.can_redo());
        });
        let selected = cx.capture_screenshot(window).unwrap();
        before
            .save(scratch.join(format!("circle-{label}-{weight}-before.png")))
            .unwrap();
        selected
            .save(scratch.join(format!("circle-{label}-{weight}-selected.png")))
            .unwrap();
        let left = (f32::from(bounds.left()) * scale + 260. * 0.73).round() as u32;
        let right = (f32::from(bounds.left()) * scale + 340. * 0.73).round() as u32;
        let top = (f32::from(bounds.top()) * scale + 150. * 0.73).round() as u32;
        let bottom = (f32::from(bounds.top()) * scale + 210. * 0.73).round() as u32;
        for y in top..bottom {
            for x in left..right {
                assert!(
                    before
                        .get_pixel(x, y)
                        .0
                        .iter()
                        .zip(selected.get_pixel(x, y).0)
                        .all(|(before, selected)| before.abs_diff(selected) <= 2),
                    "selecting {label} {weight} circle changed its interior"
                );
            }
        }
        let content_radius = if stroke_width < 2. { 68. } else { 70. };
        for (x, y) in [
            (300., 180.),
            (300., 180. - content_radius),
            (300. - content_radius, 180.),
            (300. + content_radius, 180.),
            (300., 180. + content_radius),
        ] {
            let x = (f32::from(bounds.left()) * scale + x * 0.73).round() as u32;
            let y = (f32::from(bounds.top()) * scale + y * 0.73).round() as u32;
            assert!(
                before
                    .get_pixel(x, y)
                    .0
                    .iter()
                    .zip(selected.get_pixel(x, y).0)
                    .all(|(before, selected)| before.abs_diff(selected) <= 2),
                "selecting {label} {weight} circle changed its content"
            );
        }
        let inner = 70. + stroke_width as f32 / 2.;
        for (side, x, y, horizontal) in [
            ("top", 300., 180. - inner - 4., false),
            ("bottom", 300., 180. + inner, false),
            ("left", 300. - inner - 4., 180., true),
            ("right", 300. + inner, 180., true),
        ] {
            let difference = (0..=4)
                .flat_map(|step| {
                    let x = (f32::from(bounds.left()) * scale
                        + (x + if horizontal { step as f32 } else { 0. }) * 0.73)
                        .round() as u32;
                    let y = (f32::from(bounds.top()) * scale
                        + (y + if horizontal { 0. } else { step as f32 }) * 0.73)
                        .round() as u32;
                    before
                        .get_pixel(x, y)
                        .0
                        .into_iter()
                        .zip(selected.get_pixel(x, y).0)
                        .map(|(before, selected)| before.abs_diff(selected))
                })
                .max()
                .unwrap();
            assert!(
                difference > 10,
                "{label} {weight} circle {side} halo is hidden"
            );
        }
        cx.update_window(window, |_, window, cx| {
            window.dispatch_action(Box::new(crate::editor::actions::Redo), cx);
        })
        .unwrap();
        cx.update(|cx| {
            assert!(matches!(
                &editor.read(cx).unwrap().history.current()[0],
                crate::editor::annotations::Annotation::Circle { x, .. } if *x == 320.
            ));
        });
        cx.update_window(window, |_, window, cx| {
            window.dispatch_action(Box::new(crate::editor::actions::Undo), cx);
        })
        .unwrap();
        cx.update(|cx| {
            assert!(matches!(
                &editor.read(cx).unwrap().history.current()[0],
                crate::editor::annotations::Annotation::Circle { x, .. } if *x == 300.
            ));
        });
        super::super::click(
            cx,
            window,
            f32::from(bounds.left()) + 500. * 0.73 / scale,
            f32::from(bounds.top()) + 300. * 0.73 / scale,
        );
        cx.update(|cx| {
            assert!(editor
                .read(cx)
                .unwrap()
                .snapshot
                .borrow()
                .selected
                .is_empty());
        });
    }
    editor
        .update(cx, |editor, _, cx| {
            editor.history = original;
            cx.notify();
        })
        .unwrap();
    settle(cx, window);
}
