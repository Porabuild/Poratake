use gpui::{
    AppContext, KeyDownEvent, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput,
};
use herogpui::gpui;

use crate::editor::window::EditorWindow;
use crate::history_store::{HistoryItem, HistoryItemType};

use super::super::{
    click_measured, event, point, px, settle, size, HeadlessAppContext, Modifiers, Path,
};
use super::annotation::drag_rectangle;
use super::capture::{check_inset_reopen, check_redaction_draft};

pub(in crate::ui::parity) fn simple_inset_preview(
    cx: &mut HeadlessAppContext,
    scratch: &Path,
    scale: f32,
    padding_setting: f64,
    with_background: bool,
    inset_setting: f64,
    clipped_blur: bool,
) {
    let source = scratch.join(format!(
        "simple-inset-{scale}-{padding_setting}-{with_background}-{inset_setting}-{clipped_blur}.png"
    ));
    let alpha = if std::env::var_os("PORATAKE_PARITY_OPAQUE_SOURCE").is_some() {
        255
    } else {
        128
    };
    let rounding = if alpha == 255 { 2 } else { 3 };
    image::RgbaImage::from_fn(100, 80, |x, y| {
        if (30..70).contains(&x) && (20..60).contains(&y) {
            image::Rgba([220, 70, 90, alpha])
        } else {
            image::Rgba([40, 120, 180, 255])
        }
    })
    .save(&source)
    .unwrap();
    crate::history_store::add_item(
        HistoryItem {
            id: format!("simple-inset-{scale}-{padding_setting}-{with_background}-{inset_setting}-{clipped_blur}"),
            timestamp: 0,
            original_path: source.to_string_lossy().into_owned(),
            r#type: HistoryItemType::Screenshot,
            editor_state: Some(serde_json::json!({"annotations": [
                crate::editor::annotations::Annotation::Rectangle {
                    id: "before-inset-blur".into(),
                    x: 37.,
                    y: 26.,
                    width: 16.,
                    height: 16.,
                    stroke: "#ff00ff".into(),
                    stroke_width: 1.,
                    fill: Some("#ff00ff".into()),
                },
                crate::editor::annotations::Annotation::Redact {
                    id: "inset-blur".into(),
                    x: if clipped_blur { -5. } else { 32. },
                    y: 22.,
                    width: if clipped_blur { 40. } else { 30. },
                    height: 30.,
                    style: "blur".into(),
                    intensity: 2.,
                }
            ]})),
            duration: None,
            pinned: false,
        },
        100,
        true,
    );
    let editor = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(scale);
            cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
        })
        .unwrap();
    settle(cx, editor.into());
    editor
        .update(cx, |editor, _, cx| {
            editor.wallpaper.set_gradient(with_background.then(|| {
                crate::editor::wallpaper::GradientOption {
                    id: "inset-background".into(),
                    colors: if scale == 1. && padding_setting == 20. && inset_setting == 8. {
                        vec!["#2468ac".into(), "#de7840".into()]
                    } else {
                        vec!["#2468ac".into()]
                    },
                    angle: 45.,
                }
            }));
            editor.wallpaper.padding = padding_setting;
            editor.wallpaper.inset = inset_setting;
            let mut annotations = editor.history.current().to_vec();
            annotations.push(crate::editor::annotations::Annotation::Rectangle {
                id: "inset-annotation".into(),
                x: if clipped_blur { 18. } else { 42. },
                y: 32.,
                width: 16.,
                height: 16.,
                stroke: "#00ff00".into(),
                stroke_width: 1.,
                fill: Some("#00ff00".into()),
            });
            annotations.push(crate::editor::annotations::Annotation::Redact {
                id: "after-inset-blackout".into(),
                x: if clipped_blur { 22. } else { 46. },
                y: 36.,
                width: 6.,
                height: 6.,
                style: "blackout".into(),
                intensity: 2.,
            });
            annotations.push(crate::editor::annotations::Annotation::Redact {
                id: "after-inset-pixelation".into(),
                x: if clipped_blur { 5. } else { 32. },
                y: 24.,
                width: 8.,
                height: 8.,
                style: "pixelate".into(),
                intensity: 3.,
            });
            editor.history.push(annotations);
            cx.notify();
        })
        .unwrap();
    settle(cx, editor.into());
    editor
        .update(cx, |editor, _, cx| {
            editor.zoom = 1. / scale;
            cx.notify();
        })
        .unwrap();
    settle(cx, editor.into());
    let (bounds, png, matte) = cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        let theme = crate::theme::vars::active_theme(cx);
        let theme = gpui::Rgba::from(theme.background);
        (
            editor.bounds.borrow().unwrap(),
            editor.export_png().unwrap(),
            image::Rgba([
                (theme.r * 255.).round() as u8,
                (theme.g * 255.).round() as u8,
                (theme.b * 255.).round() as u8,
                255,
            ]),
        )
    });
    let saved = image::load_from_memory(&png).unwrap().to_rgba8();
    let native_inset = (inset_setting as f32 * scale).round() as u32;
    let margin = (padding_setting as f32 * scale).round() as u32 + native_inset;
    assert_eq!(saved.dimensions(), (100 + margin * 2, 80 + margin * 2));
    let original = image::open(&source).unwrap().to_rgba8();
    let mut unblurred = image::RgbaImage::from_pixel(
        100,
        80,
        if native_inset > 0 {
            image::Rgba([40, 120, 180, 255])
        } else {
            image::Rgba([0, 0, 0, 0])
        },
    );
    image::imageops::overlay(&mut unblurred, &original, 0, 0);
    assert_ne!(
        saved.get_pixel(margin + 33, margin + 23),
        unblurred.get_pixel(33, 23)
    );
    assert_eq!(
        saved
            .get_pixel(margin + if clipped_blur { 24 } else { 48 }, margin + 38)
            .0,
        [0, 0, 0, 255]
    );
    if native_inset > 0 {
        assert_eq!(
            saved.get_pixel(margin - 2, margin + 10).0,
            [40, 120, 180, 255]
        );
    }
    let mut expected = image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
    image::imageops::overlay(&mut expected, &saved, 0, 0);
    let screenshot = cx.capture_screenshot(editor.into()).unwrap();
    let left = (f32::from(bounds.left()) * scale).round() as u32 - margin;
    let top = (f32::from(bounds.top()) * scale).round() as u32 - margin;
    for y in 0..saved.height() {
        for x in 0..saved.width() {
            let actual = screenshot.get_pixel(left + x, top + y).0;
            let expected = expected.get_pixel(x, y).0;
            assert!(
                actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= rounding),
                "inset preview at {scale}x, padding {padding_setting}, inset {inset_setting}, background {with_background}, clipped {clipped_blur}, {x},{y}: {actual:?} vs {expected:?}"
            );
        }
    }
    if [1.25, 2., 1.3333333].contains(&scale) && inset_setting == 8. {
        for (name, corners, shadow) in [
            ("rounded", 24., 0.),
            ("shadow", 0., 50.),
            ("rounded-shadow", 24., 50.),
        ] {
            editor
                .update(cx, |editor, _, cx| {
                    editor.wallpaper.corners = corners;
                    editor.wallpaper.shadow = shadow;
                    cx.notify();
                })
                .unwrap();
            settle(cx, editor.into());
            editor
                .update(cx, |editor, _, cx| {
                    editor.zoom = 1. / scale;
                    cx.notify();
                })
                .unwrap();
            settle(cx, editor.into());
            let (bounds, saved, offset_x, offset_y) = cx.update(|cx| {
                let editor = editor.read(cx).unwrap();
                assert_eq!(editor.zoom, 1. / scale);
                let wallpaper = editor.wallpaper.for_scale(f64::from(scale));
                let (_, (x, y, _, _)) = crate::editor::wallpaper::layout(
                    &wallpaper,
                    100.,
                    80.,
                    f64::from(scale),
                    false,
                );
                (
                    editor.bounds.borrow().unwrap(),
                    image::load_from_memory(&editor.export_png().unwrap())
                        .unwrap()
                        .to_rgba8(),
                    x.round() as u32,
                    y.round() as u32,
                )
            });
            let screenshot = cx.capture_screenshot(editor.into()).unwrap();
            let left = (f32::from(bounds.left()) * scale).round() as u32 - offset_x;
            let top = (f32::from(bounds.top()) * scale).round() as u32 - offset_y;
            assert_eq!(
                saved.dimensions(),
                (100 + margin * 2, 80 + margin * 2),
                "inset {name} must surround the image in the saved PNG"
            );
            if scale == 1.25 && padding_setting == 20. && name == "rounded-shadow" {
                saved
                    .save(scratch.join("rounded-inset-output.png"))
                    .unwrap();
            }
            let preview =
                image::imageops::crop_imm(&screenshot, left, top, saved.width(), saved.height())
                    .to_image();
            let mut expected = image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
            image::imageops::overlay(&mut expected, &saved, 0, 0);
            let mismatched = preview
                .pixels()
                .zip(expected.pixels())
                .filter(|(actual, expected)| {
                    actual
                        .0
                        .iter()
                        .zip(expected.0)
                        .any(|(actual, expected)| actual.abs_diff(expected) > 2)
                })
                .count();
            if mismatched > 0 {
                preview
                    .save(scratch.join(format!(
                        "inset-{name}-{scale}-{padding_setting}-{with_background}-{clipped_blur}-preview.png"
                    )))
                    .unwrap();
                expected
                    .save(scratch.join(format!(
                        "inset-{name}-{scale}-{padding_setting}-{with_background}-{clipped_blur}-expected.png"
                    )))
                    .unwrap();
            }
            assert_eq!(mismatched, 0, "inset {name} preview differs from export at {scale}x, padding {padding_setting}, background {with_background}, clipped blur {clipped_blur}");
            if scale == 1.25 && padding_setting == 20. && name == "rounded-shadow" {
                let path = scratch.join("rounded-inset-output.png");
                check_inset_reopen(
                    cx,
                    editor,
                    scale,
                    &path,
                    (offset_x, offset_y),
                    scratch,
                    if with_background {
                        "rounded-inset"
                    } else {
                        "rounded-inset-transparent"
                    },
                    &[0.73, 1.0, 1.5],
                );
            }
        }
        for style in ["macos-light", "macos-dark", "windows-light", "windows-dark"] {
            for shadow in [0., 50.] {
                editor
                    .update(cx, |editor, _, cx| {
                        editor.wallpaper.window_frame.style = style.into();
                        editor.wallpaper.corners = 0.;
                        editor.wallpaper.shadow = shadow;
                        cx.notify();
                    })
                    .unwrap();
                settle(cx, editor.into());
                editor
                    .update(cx, |editor, _, cx| {
                        editor.zoom = 1. / scale;
                        cx.notify();
                    })
                    .unwrap();
                settle(cx, editor.into());
                let (bounds, saved) = cx.update(|cx| {
                    let editor = editor.read(cx).unwrap();
                    assert_eq!(editor.zoom, 1. / scale);
                    (
                        editor.bounds.borrow().unwrap(),
                        image::load_from_memory(&editor.export_png().unwrap())
                            .unwrap()
                            .to_rgba8(),
                    )
                });
                let title = (28. * scale).round() as u32;
                assert_eq!(
                    saved.dimensions(),
                    (100 + margin * 2, 80 + margin * 2 + title)
                );
                assert_eq!(
                    saved.get_pixel(margin - 2, margin + title + 10).0,
                    [40, 120, 180, 255]
                );
                assert_eq!(
                    saved
                        .get_pixel(
                            margin + if clipped_blur { 24 } else { 48 },
                            margin + title + 38
                        )
                        .0,
                    [0, 0, 0, 255]
                );
                let screenshot = cx.capture_screenshot(editor.into()).unwrap();
                let left = (f32::from(bounds.left()) * scale).round() as u32 - margin;
                let top = (f32::from(bounds.top()) * scale).round() as u32 - margin - title;
                let preview = image::imageops::crop_imm(
                    &screenshot,
                    left,
                    top,
                    saved.width(),
                    saved.height(),
                )
                .to_image();
                let mut expected =
                    image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
                image::imageops::overlay(&mut expected, &saved, 0, 0);
                let mismatched = preview
                    .pixels()
                    .zip(expected.pixels())
                    .filter(|(actual, expected)| {
                        actual
                            .0
                            .iter()
                            .zip(expected.0)
                            .any(|(actual, expected)| actual.abs_diff(expected) > 2)
                    })
                    .count();
                if mismatched > 0 {
                    preview
                        .save(scratch.join("framed-inset-preview.png"))
                        .unwrap();
                    expected
                        .save(scratch.join("framed-inset-expected.png"))
                        .unwrap();
                }
                assert_eq!(mismatched, 0, "framed inset {scale}x, {style}, shadow {shadow}, padding {padding_setting}, background {with_background}, clipped blur {clipped_blur}");
                if [1.25, 2.].contains(&scale)
                    && padding_setting == 20.
                    && !with_background
                    && !clipped_blur
                    && style.starts_with("macos-")
                {
                    if shadow == 0. {
                        assert_eq!(saved.get_pixel(0, 0).0[3], 0);
                    }
                    let path = scratch.join(format!("transparent-{style}-{shadow}.png"));
                    saved.save(&path).unwrap();
                    check_inset_reopen(
                        cx,
                        editor,
                        scale,
                        &path,
                        (margin, margin + title),
                        scratch,
                        &format!("transparent-{style}-{shadow}"),
                        &[0.73, 1.0, 1.5],
                    );
                }
                if scale == 1.25
                    && padding_setting == 20.
                    && with_background
                    && !clipped_blur
                    && style == "windows-dark"
                    && shadow == 50.
                {
                    let path = scratch.join("framed-inset-output.png");
                    saved.save(&path).unwrap();
                    check_inset_reopen(
                        cx,
                        editor,
                        scale,
                        &path,
                        (margin, margin + title),
                        scratch,
                        "framed-inset",
                        &[0.73, 1.0, 1.5],
                    );
                    let (original, original_tool) = cx.update(|cx| {
                        let editor = editor.read(cx).unwrap();
                        (editor.history.current().to_vec(), editor.tool)
                    });
                    editor
                        .update(cx, |editor, _, cx| {
                            let mut annotations = original.clone();
                            annotations.push(crate::editor::annotations::Annotation::Rectangle {
                                id: "framed-inset-selection".into(),
                                x: 2.,
                                y: 2.,
                                width: 32.,
                                height: 24.,
                                stroke: "#ffdb00".into(),
                                stroke_width: 1.,
                                fill: Some("#ffdb00".into()),
                            });
                            editor.history.push(annotations);
                            editor.tool = crate::ui::colors::Tool::Select;
                            editor.zoom = 1. / scale;
                            cx.notify();
                        })
                        .unwrap();
                    settle(cx, editor.into());
                    let bounds = cx.update(|cx| editor.read(cx).unwrap().bounds.borrow().unwrap());
                    let start = bounds.origin + point(px(18. / scale), px(14. / scale));
                    let end = bounds.origin + point(px(30. / scale), px(20. / scale));
                    super::super::click(cx, editor.into(), f32::from(start.x), f32::from(start.y));
                    cx.update(|cx| {
                        assert_eq!(
                            editor.read(cx).unwrap().snapshot.borrow().selected,
                            ["framed-inset-selection"]
                        );
                    });
                    let selected = cx.capture_screenshot(editor.into()).unwrap();
                    let foreground = cx.update(|cx| {
                        gpui::Rgba::from(crate::theme::vars::active_theme(cx).primary_foreground)
                    });
                    let left = (f32::from(bounds.left()) * scale).round() as i32 + 2;
                    let top = (f32::from(bounds.top()) * scale).round() as i32 + 2;
                    for (x, y) in [(-4, 0), (0, -4), (-2, -2), (2, 2)] {
                        assert!(
                            selected.get_pixel((left + x) as u32, (top + y) as u32).0[..3]
                                .iter()
                                .zip([foreground.r, foreground.g, foreground.b])
                                .all(|(actual, expected)| (f32::from(*actual) - expected * 255.)
                                    .abs()
                                    <= 2.),
                            "the framed inset selection handle must remain visible at {x},{y}"
                        );
                    }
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
                        event(cx, editor.into(), input);
                    }
                    settle(cx, editor.into());
                    cx.update(|cx| {
                        let editor = editor.read(cx).unwrap();
                        let annotation = editor
                            .history
                            .current()
                            .iter()
                            .find(|annotation| annotation.id() == "framed-inset-selection")
                            .unwrap();
                        let (left, top, right, bottom) = annotation.bounds();
                        for (actual, expected) in [left, top, right, bottom]
                            .into_iter()
                            .zip([14., 8., 46., 32.])
                        {
                            assert!(
                                (actual - expected).abs() < 0.01,
                                "framed inset drag: {actual} vs {expected}"
                            );
                        }
                    });
                    super::super::click(
                        cx,
                        editor.into(),
                        f32::from(bounds.left()) + 95. / scale,
                        f32::from(bounds.top()) + 75. / scale,
                    );
                    let png = cx.update(|cx| {
                        let editor = editor.read(cx).unwrap();
                        assert!(editor.snapshot.borrow().selected.is_empty());
                        editor.export_png().unwrap()
                    });
                    let path = scratch.join("framed-inset-drag.png");
                    std::fs::write(&path, png).unwrap();
                    check_inset_reopen(
                        cx,
                        editor,
                        scale,
                        &path,
                        (margin, margin + title),
                        scratch,
                        "framed-inset-drag",
                        &[0.73, 1.0, 1.5],
                    );
                    editor
                        .update(cx, |editor, _, cx| {
                            editor.history.push(original);
                            editor.tool = original_tool;
                            cx.notify();
                        })
                        .unwrap();
                    settle(cx, editor.into());
                    for (ratio_style, ratio_inset, ratio_shadow) in [
                        ("windows-dark", 8., 50.),
                        ("none", 8., 50.),
                        ("windows-dark", 0., 50.),
                        ("none", 0., 50.),
                        ("windows-dark", 0., 0.),
                    ] {
                        editor
                            .update(cx, |editor, _, cx| {
                                editor.wallpaper.window_frame.style = ratio_style.into();
                                editor.wallpaper.aspect_ratio = "9:16".into();
                                editor.wallpaper.inset = ratio_inset;
                                editor.wallpaper.shadow = ratio_shadow;
                                cx.notify();
                            })
                            .unwrap();
                        settle(cx, editor.into());
                        let (saved, offset) = cx.update(|cx| {
                            let editor = editor.read(cx).unwrap();
                            let wallpaper = editor.wallpaper.for_scale(f64::from(scale));
                            let ((width, height), (x, y, _, _)) = crate::editor::wallpaper::layout(
                                &wallpaper,
                                100.,
                                80.,
                                f64::from(scale),
                                false,
                            );
                            let title = crate::render::window_frame::title_bar_height(
                                ratio_style,
                                f64::from(scale),
                            ) as u32;
                            let inset = (ratio_inset as f32 * scale).round() as u32;
                            let frame_top = y - f64::from(inset);
                            let frame_height = 80. + f64::from(title + inset * 2);
                            assert!(
                                (frame_top - (height - frame_top - frame_height)).abs() < 0.001
                            );
                            let saved = image::load_from_memory(&editor.export_png().unwrap())
                                .unwrap()
                                .to_rgba8();
                            assert_eq!(
                                saved.dimensions(),
                                (width.round() as u32, height.round() as u32)
                            );
                            (saved, (x.round() as u32, y.round() as u32 + title))
                        });
                        let label = format!(
                            "{ratio_style}-inset-{ratio_inset}-shadow-{ratio_shadow}-ratio"
                        );
                        let path = scratch.join(format!("{label}-output.png"));
                        saved.save(&path).unwrap();
                        check_inset_reopen(
                            cx,
                            editor,
                            scale,
                            &path,
                            offset,
                            scratch,
                            &label,
                            &[0.73, 1.0, 1.5],
                        );
                    }
                    editor
                        .update(cx, |editor, _, cx| {
                            editor.wallpaper.shadow = 50.;
                            editor.wallpaper.window_frame.style = "none".into();
                            editor.push_image_layer(
                                source.to_string_lossy().into_owned(),
                                100.,
                                80.,
                                crate::editor::layers::Edge::Right,
                                cx,
                            );
                            cx.notify();
                        })
                        .unwrap();
                    settle(cx, editor.into());
                    let (saved, offset) = cx.update(|cx| {
                        let editor = editor.read(cx).unwrap();
                        let wallpaper = editor.wallpaper.for_scale(f64::from(scale));
                        let group = crate::editor::layers::compute(
                            100.,
                            80.,
                            &editor.snapshot.borrow().layers,
                            wallpaper.spacing.max(0.),
                        );
                        let ((width, height), (x, y, _, _)) = crate::editor::wallpaper::layout(
                            &wallpaper,
                            group.width,
                            group.height,
                            f64::from(scale),
                            true,
                        );
                        assert!((y - (height - y - group.height)).abs() < 0.001);
                        let saved = image::load_from_memory(&editor.export_png().unwrap())
                            .unwrap()
                            .to_rgba8();
                        assert_eq!(
                            saved.dimensions(),
                            (width.round() as u32, height.round() as u32)
                        );
                        (
                            saved,
                            (
                                (x.round() + group.primary.x) as u32,
                                (y.round() + group.primary.y) as u32,
                            ),
                        )
                    });
                    let path = scratch.join("attachment-ratio-output.png");
                    saved.save(&path).unwrap();
                    check_inset_reopen(
                        cx,
                        editor,
                        scale,
                        &path,
                        offset,
                        scratch,
                        "attachment-ratio",
                        &[0.73, 1.0, 1.5],
                    );
                    editor
                        .update(cx, |editor, _, cx| {
                            editor.clear_layers(cx);
                        })
                        .unwrap();
                    settle(cx, editor.into());
                }
            }
        }
        editor
            .update(cx, |editor, _, cx| {
                editor.wallpaper.corners = 0.;
                editor.wallpaper.shadow = 0.;
                editor.wallpaper.window_frame.style = "none".into();
                editor.wallpaper.aspect_ratio = "auto".into();
                editor.wallpaper.inset = inset_setting;
                cx.notify();
            })
            .unwrap();
        settle(cx, editor.into());
    }
    let flattened_path = scratch.join("simple-inset-blur-flattened.png");
    std::fs::write(&flattened_path, &png).unwrap();
    let flattened = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(scale);
            cx.new(|cx| EditorWindow::from_file(flattened_path.to_str().unwrap(), window, cx))
        })
        .unwrap();
    flattened
        .update(cx, |editor, _, cx| {
            editor
                .wallpaper
                .set_gradient(Some(crate::editor::wallpaper::GradientOption {
                    id: "zoom-matte".into(),
                    colors: vec![format!(
                        "#{:02x}{:02x}{:02x}",
                        matte.0[0], matte.0[1], matte.0[2]
                    )],
                    angle: 0.,
                }));
            editor.wallpaper.padding = 0.;
            cx.notify();
        })
        .unwrap();
    settle(cx, flattened.into());
    for effective_zoom in [0.5, 0.73, 1.37, 1.5] {
        let zoom = effective_zoom / scale;
        for window in [editor, flattened] {
            window
                .update(cx, |editor, _, cx| {
                    editor.zoom = zoom;
                    cx.notify();
                })
                .unwrap();
            settle(cx, window.into());
        }
        let (preview_bounds, flattened_bounds) = cx.update(|cx| {
            (
                editor.read(cx).unwrap().bounds.borrow().unwrap(),
                flattened.read(cx).unwrap().bounds.borrow().unwrap(),
            )
        });
        let preview = cx.capture_screenshot(editor.into()).unwrap();
        let flattened_image = cx.capture_screenshot(flattened.into()).unwrap();
        let snap = |value: f32| (value.abs() - 0.5).ceil().copysign(value) as u32;
        let margin_offset = snap(margin as f32 * zoom * scale);
        let left = snap(f32::from(preview_bounds.left()) * scale) - margin_offset;
        let top = snap(f32::from(preview_bounds.top()) * scale) - margin_offset;
        let flat_left = snap(f32::from(flattened_bounds.left()) * scale);
        let flat_top = snap(f32::from(flattened_bounds.top()) * scale);
        if scale == 1. && padding_setting == 0. && !with_background && inset_setting == 8. {
            let width = (saved.width() as f32 * effective_zoom).round() as u32;
            let height = (saved.height() as f32 * effective_zoom).round() as u32;
            image::imageops::crop_imm(&preview, left, top, width, height)
                .to_image()
                .save(scratch.join(format!(
                    "blur-zoom-{effective_zoom}-{clipped_blur}-preview.png"
                )))
                .unwrap();
            image::imageops::crop_imm(&flattened_image, flat_left, flat_top, width, height)
                .to_image()
                .save(scratch.join(format!(
                    "blur-zoom-{effective_zoom}-{clipped_blur}-saved.png"
                )))
                .unwrap();
        }
        let mut worst = (0, 0, 0, [0; 4], [0; 4]);
        let mut mismatched = 0;
        let (start_x, end_x) = if clipped_blur { (0, 36) } else { (31, 63) };
        for y in (((margin + 21) as f32 * effective_zoom).ceil() as u32)
            ..(((margin + 53) as f32 * effective_zoom).floor() as u32)
        {
            for x in (((margin + start_x) as f32 * effective_zoom).ceil() as u32)
                ..(((margin + end_x) as f32 * effective_zoom).floor() as u32)
            {
                let actual = preview.get_pixel(left + x, top + y).0;
                let expected = flattened_image.get_pixel(flat_left + x, flat_top + y).0;
                let difference = actual
                    .iter()
                    .zip(expected)
                    .map(|(a, b)| a.abs_diff(b))
                    .max()
                    .unwrap();
                if difference > rounding {
                    mismatched += 1;
                }
                if difference > worst.0 {
                    worst = (difference, x, y, actual, expected);
                }
            }
        }
        assert_eq!(
                mismatched, 0,
                "blur at {effective_zoom}x, DPI {scale}, padding {padding_setting}, background {with_background}, inset {inset_setting}, clipped {clipped_blur}: worst {worst:?}"
            );
    }
    cx.update_window(flattened.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    if scale == 1. && padding_setting == 20. && with_background && inset_setting == 8. {
        let annotations = cx.update(|cx| editor.read(cx).unwrap().history.current().to_vec());
        let mut without_redactions = annotations
            .iter()
            .filter(|annotation| {
                !matches!(
                    annotation,
                    crate::editor::annotations::Annotation::Redact { .. }
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        without_redactions.push(crate::editor::annotations::Annotation::Rectangle {
            id: "outside-image".into(),
            x: -6.,
            y: 24.,
            width: 12.,
            height: 12.,
            stroke: "#ff00ff".into(),
            stroke_width: 1.,
            fill: Some("#ff00ff".into()),
        });
        let shape = crate::editor::annotations::Annotation::Rectangle {
            id: "ordered-shape".into(),
            x: 30.,
            y: 20.,
            width: 24.,
            height: 24.,
            stroke: "#ff00ff".into(),
            stroke_width: 1.,
            fill: Some("#ff00ff".into()),
        };
        let blur = crate::editor::annotations::Annotation::Redact {
            id: "ordered-blur".into(),
            x: 20.,
            y: 15.,
            width: 40.,
            height: 40.,
            style: "blur".into(),
            intensity: 2.,
        };
        let blackout = crate::editor::annotations::Annotation::Redact {
            id: "ordered-blackout".into(),
            x: 32.,
            y: 22.,
            width: 20.,
            height: 20.,
            style: "blackout".into(),
            intensity: 2.,
        };
        let highlight = crate::editor::annotations::Annotation::Highlight {
            id: "ordered-highlight".into(),
            points: vec![25., 30., 55., 30.],
            fill: "#ffff00".into(),
            opacity: 0.5,
            stroke_width: 10.,
        };
        for (restored, draft_check, selection, current) in [
            (false, false, None, without_redactions),
            (false, true, None, Vec::new()),
            (false, false, None, Vec::new()),
            (
                false,
                false,
                None,
                vec![crate::editor::annotations::Annotation::Redact {
                    id: "outside-image-blackout".into(),
                    x: -6.,
                    y: 24.,
                    width: 12.,
                    height: 12.,
                    style: "blackout".into(),
                    intensity: 2.,
                }],
            ),
            (
                false,
                false,
                None,
                vec![crate::editor::annotations::Annotation::Redact {
                    id: "fractional-boundary-blackout".into(),
                    x: 32.8,
                    y: 22.8,
                    width: 20.3,
                    height: 20.3,
                    style: "blackout".into(),
                    intensity: 2.,
                }],
            ),
            (
                false,
                false,
                Some("ordered-blur"),
                vec![shape.clone(), blur],
            ),
            (
                false,
                false,
                Some("ordered-blackout"),
                vec![shape.clone(), blackout.clone()],
            ),
            (
                false,
                false,
                Some("ordered-shape"),
                vec![blackout, shape.clone()],
            ),
            (false, false, Some("ordered-shape"), vec![highlight, shape]),
            (true, false, None, annotations),
        ] {
            let unannotated_baseline = current.is_empty() && !draft_check;
            let fractional_boundary = current
                .iter()
                .any(|item| item.id() == "fractional-boundary-blackout");
            let zoomed_blackout_order = current.iter().any(|item| item.id() == "ordered-blackout")
                && current.iter().any(|item| item.id() == "ordered-shape");
            editor
                .update(cx, |editor, _, cx| {
                    editor.history.push(current);
                    editor.zoom = 1. / scale;
                    cx.notify();
                })
                .unwrap();
            settle(cx, editor.into());
            let (bounds, current_png) = cx.update(|cx| {
                let editor = editor.read(cx).unwrap();
                assert!(editor.snapshot.borrow().backdrop_composite);
                (
                    editor.bounds.borrow().unwrap(),
                    editor.export_png().unwrap(),
                )
            });
            if restored {
                assert_eq!(current_png, png);
            }
            let saved = image::load_from_memory(&current_png).unwrap().to_rgba8();
            if fractional_boundary {
                assert_eq!(saved.get_pixel(margin + 32, margin + 32).0, [0, 0, 0, 255]);
                assert_eq!(saved.get_pixel(margin + 53, margin + 32).0, [0, 0, 0, 255]);
                assert_eq!(saved.get_pixel(margin + 40, margin + 43).0, [0, 0, 0, 255]);
            }
            let mut expected = image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
            image::imageops::overlay(&mut expected, &saved, 0, 0);
            let screenshot = cx.capture_screenshot(editor.into()).unwrap();
            let left = (f32::from(bounds.left()) * scale).round() as u32 - margin;
            let top = (f32::from(bounds.top()) * scale).round() as u32 - margin;
            for y in 0..saved.height() {
                for x in 0..saved.width() {
                    let actual = screenshot.get_pixel(left + x, top + y).0;
                    let expected = expected.get_pixel(x, y).0;
                    assert!(
                        actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
                        "redaction transition {restored} at {x},{y}: {actual:?} vs {expected:?}"
                    );
                }
            }
            if zoomed_blackout_order || fractional_boundary || unannotated_baseline {
                let order_label = if unannotated_baseline {
                    "unannotated"
                } else {
                    selection.unwrap_or("fractional-boundary")
                };
                let flattened_path = scratch.join("ordered-blackout-flattened.png");
                std::fs::write(&flattened_path, &current_png).unwrap();
                let flattened = cx
                    .open_window(size(px(1280.), px(738.)), |window, cx| {
                        window.set_scale_factor(scale);
                        cx.new(|cx| {
                            EditorWindow::from_file(flattened_path.to_str().unwrap(), window, cx)
                        })
                    })
                    .unwrap();
                settle(cx, flattened.into());
                let zooms: &[f32] = if fractional_boundary {
                    &[0.5, 0.73, 1.5]
                } else {
                    &[0.73, 1.5]
                };
                for &zoom in zooms {
                    for window in [editor, flattened] {
                        window
                            .update(cx, |editor, _, cx| {
                                editor.zoom = zoom;
                                cx.notify();
                            })
                            .unwrap();
                        settle(cx, window.into());
                    }
                    let (preview_bounds, flattened_bounds) = cx.update(|cx| {
                        (
                            editor.read(cx).unwrap().bounds.borrow().unwrap(),
                            flattened.read(cx).unwrap().bounds.borrow().unwrap(),
                        )
                    });
                    let preview = cx.capture_screenshot(editor.into()).unwrap();
                    let flattened_image = cx.capture_screenshot(flattened.into()).unwrap();
                    let snap = |value: f32| (value.abs() - 0.5).ceil().copysign(value) as u32;
                    let left = snap(f32::from(preview_bounds.left())) - snap(margin as f32 * zoom);
                    let top = snap(f32::from(preview_bounds.top())) - snap(margin as f32 * zoom);
                    let flat_left = snap(f32::from(flattened_bounds.left()));
                    let flat_top = snap(f32::from(flattened_bounds.top()));
                    assert_eq!(
                        (left, top),
                        (flat_left, flat_top),
                        "ordered blackout {order_label} at {zoom}x"
                    );
                    if unannotated_baseline && zoom == 0.73 {
                        let width = ((100 + 2 * margin) as f32 * zoom).round() as u32;
                        let height = ((80 + 2 * margin) as f32 * zoom).round() as u32;
                        image::imageops::crop_imm(&preview, left, top, width, height)
                            .to_image()
                            .save(scratch.join("scaled-backdrop-preview.png"))
                            .unwrap();
                        image::imageops::crop_imm(
                            &flattened_image,
                            flat_left,
                            flat_top,
                            width,
                            height,
                        )
                        .to_image()
                        .save(scratch.join("scaled-backdrop-reopened.png"))
                        .unwrap();
                    }
                    let (x_range, y_range) = if unannotated_baseline {
                        (
                            0..((100 + 2 * margin) as f32 * zoom).round() as u32,
                            0..((80 + 2 * margin) as f32 * zoom).round() as u32,
                        )
                    } else {
                        (
                            ((margin + 29) as f32 * zoom).ceil() as u32
                                ..((margin + 55) as f32 * zoom).floor() as u32,
                            ((margin + 19) as f32 * zoom).ceil() as u32
                                ..((margin + 45) as f32 * zoom).floor() as u32,
                        )
                    };
                    for y in y_range {
                        for x in x_range.clone() {
                            let actual = preview.get_pixel(left + x, top + y).0;
                            let expected = flattened_image.get_pixel(flat_left + x, flat_top + y).0;
                            if actual.iter().zip(expected).any(|(a, e)| a.abs_diff(e) > 2) {
                                preview
                                    .save(scratch.join(format!(
                                        "ordered-blackout-preview-{order_label}-{zoom}.png"
                                    )))
                                    .unwrap();
                                flattened_image
                                    .save(scratch.join(format!(
                                        "ordered-blackout-reopened-{order_label}-{zoom}.png"
                                    )))
                                    .unwrap();
                            }
                            assert!(
                                actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
                                "ordered blackout {order_label} at {zoom}x, {x},{y}: {actual:?} vs {expected:?}, bounds {preview_bounds:?} vs {flattened_bounds:?}, origins ({left},{top}) vs ({flat_left},{flat_top})"
                            );
                        }
                    }
                }
                cx.update_window(flattened.into(), |_, window, _| window.remove_window())
                    .unwrap();
                editor
                    .update(cx, |editor, _, cx| {
                        editor.zoom = 1.;
                        cx.notify();
                    })
                    .unwrap();
                settle(cx, editor.into());
            }
            if let Some(selection) = selection {
                editor
                    .update(cx, |editor, _, cx| {
                        editor.tool = crate::ui::colors::Tool::Select;
                        cx.notify();
                    })
                    .unwrap();
                super::super::click(
                    cx,
                    editor.into(),
                    f32::from(bounds.left()) + 40.,
                    f32::from(bounds.top()) + 30.,
                );
                settle(cx, editor.into());
                cx.update(|cx| {
                    assert_eq!(
                        editor.read(cx).unwrap().snapshot.borrow().selected,
                        [selection]
                    );
                });
                super::super::click(
                    cx,
                    editor.into(),
                    f32::from(bounds.left()) + 90.,
                    f32::from(bounds.top()) + 70.,
                );
                settle(cx, editor.into());
            }
            if draft_check {
                for zoom in [1_f32, 1.5] {
                    editor
                        .update(cx, |editor, _, cx| {
                            editor.zoom = zoom / scale;
                            cx.notify();
                        })
                        .unwrap();
                    settle(cx, editor.into());
                    let bounds = cx.update(|cx| editor.read(cx).unwrap().bounds.borrow().unwrap());
                    let left =
                        (f32::from(bounds.left()) * scale - margin as f32 * zoom).round() as u32;
                    let top =
                        (f32::from(bounds.top()) * scale - margin as f32 * zoom).round() as u32;
                    let before = cx.capture_screenshot(editor.into()).unwrap();
                    if zoom == 1.5 {
                        let reference_path = scratch.join("draft-reference.png");
                        std::fs::write(&reference_path, &current_png).unwrap();
                        let reference = cx
                            .open_window(size(px(1280.), px(738.)), |window, cx| {
                                window.set_scale_factor(scale);
                                cx.new(|cx| {
                                    EditorWindow::from_file(
                                        reference_path.to_str().unwrap(),
                                        window,
                                        cx,
                                    )
                                })
                            })
                            .unwrap();
                        reference
                            .update(cx, |editor, _, cx| {
                                editor.wallpaper.set_gradient(None);
                                editor.wallpaper.padding = 0.;
                                editor.zoom = zoom / scale;
                                cx.notify();
                            })
                            .unwrap();
                        settle(cx, reference.into());
                        let reference_bounds =
                            cx.update(|cx| reference.read(cx).unwrap().bounds.borrow().unwrap());
                        let reference_image = cx.capture_screenshot(reference.into()).unwrap();
                        let ref_left = (f32::from(reference_bounds.left()) * scale).round() as u32;
                        let ref_top = (f32::from(reference_bounds.top()) * scale).round() as u32;
                        let left_edge = (margin as f32 * zoom).round() as u32;
                        let right_edge = ((margin + 100) as f32 * zoom).round() as u32 - 1;
                        let bottom_edge = ((margin + 80) as f32 * zoom).round() as u32 - 1;
                        let inner = ((margin + 10) as f32 * zoom).round() as u32;
                        for (x, y) in [
                            (left_edge, inner),
                            (right_edge, inner),
                            (inner, bottom_edge),
                        ] {
                            let actual = before.get_pixel(left + x, top + y).0;
                            let expected = reference_image.get_pixel(ref_left + x, ref_top + y).0;
                            assert!(
                                actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
                                "unannotated image edge differs from its reopened export at {x},{y}: {actual:?} vs {expected:?}"
                            );
                        }
                        for y in ((margin + 10) as f32 * zoom).round() as u32
                            ..((margin + 70) as f32 * zoom).round() as u32
                        {
                            for x in ((margin + 20) as f32 * zoom).round() as u32
                                ..((margin + 80) as f32 * zoom).round() as u32
                            {
                                let actual = before.get_pixel(left + x, top + y).0;
                                let expected =
                                    reference_image.get_pixel(ref_left + x, ref_top + y).0;
                                assert!(
                                    actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
                                    "translucent image differs from its reopened export at {x},{y}: {actual:?} vs {expected:?}"
                                );
                            }
                        }
                        cx.update_window(reference.into(), |_, window, _| window.remove_window())
                            .unwrap();
                    }
                    editor
                        .update(cx, |editor, _, cx| {
                            editor.draft =
                                Some(crate::editor::annotations::Annotation::Rectangle {
                                    id: "draft-outside-image".into(),
                                    x: -6.,
                                    y: 24.,
                                    width: 12.,
                                    height: 12.,
                                    stroke: "#ff00ff".into(),
                                    stroke_width: 1.,
                                    fill: Some("#ff00ff".into()),
                                });
                            cx.notify();
                        })
                        .unwrap();
                    settle(cx, editor.into());
                    cx.update(|cx| {
                        assert!(
                            editor
                                .read(cx)
                                .unwrap()
                                .snapshot
                                .borrow()
                                .backdrop_composite
                        );
                    });
                    let screenshot = cx.capture_screenshot(editor.into()).unwrap();
                    assert_eq!(
                        screenshot
                            .get_pixel(
                                left + ((margin - 3) as f32 * zoom).round() as u32,
                                top + ((margin + 30) as f32 * zoom).round() as u32
                            )
                            .0,
                        [255, 0, 255, 255]
                    );
                    let mut changed = 0;
                    let mut first = None;
                    for y in 0..(saved.height() as f32 * zoom).round() as u32 {
                        for x in 0..(saved.width() as f32 * zoom).round() as u32 {
                            if ((margin - 8) as f32 * zoom).floor() as u32 <= x
                                && x < ((margin + 8) as f32 * zoom).ceil() as u32
                                && ((margin + 22) as f32 * zoom).floor() as u32 <= y
                                && y < ((margin + 38) as f32 * zoom).ceil() as u32
                            {
                                continue;
                            }
                            let actual = screenshot.get_pixel(left + x, top + y).0;
                            let previous = before.get_pixel(left + x, top + y).0;
                            if actual.iter().zip(previous).any(|(a, b)| a.abs_diff(b) > 2) {
                                changed += 1;
                                first.get_or_insert((x, y, actual, previous));
                            }
                        }
                    }
                    if changed > 0 {
                        before
                            .save(scratch.join(format!("draft-before-{zoom}.png")))
                            .unwrap();
                        screenshot
                            .save(scratch.join(format!("draft-after-{zoom}.png")))
                            .unwrap();
                    }
                    assert_eq!(
                        changed, 0,
                        "draft at {zoom}x changed pixels outside its bounds: {first:?}"
                    );
                    editor
                        .update(cx, |editor, _, cx| {
                            editor.draft = None;
                            cx.notify();
                        })
                        .unwrap();
                    settle(cx, editor.into());
                }
            }
        }
        editor
            .update(cx, |editor, _, cx| {
                editor.wallpaper.aspect_ratio = "4:3".into();
                editor
                    .history
                    .push(vec![crate::editor::annotations::Annotation::Redact {
                        id: "fractional-offset-blur".into(),
                        x: -5.,
                        y: 22.,
                        width: 40.,
                        height: 30.,
                        style: "blur".into(),
                        intensity: 2.,
                    }]);
                cx.notify();
            })
            .unwrap();
        settle(cx, editor.into());
        editor
            .update(cx, |editor, _, cx| {
                editor.zoom = 1. / scale;
                cx.notify();
            })
            .unwrap();
        settle(cx, editor.into());
        let (bounds, current_png, offset) = cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            assert_eq!(editor.zoom, 1. / scale);
            let (_, (x, y, _, _)) = crate::editor::wallpaper::layout(
                &editor.wallpaper.for_scale(f64::from(scale)),
                100.,
                80.,
                f64::from(scale),
                false,
            );
            assert_ne!(x, x.round());
            (
                editor.bounds.borrow().unwrap(),
                editor.export_png().unwrap(),
                (x.round() as u32, y.round() as u32),
            )
        });
        let saved = image::load_from_memory(&current_png).unwrap().to_rgba8();
        assert!(saved.pixels().all(|pixel| pixel.0[3] == 255));
        let flattened_path = scratch.join("fractional-wallpaper-flattened.png");
        std::fs::write(&flattened_path, &current_png).unwrap();
        let flattened = cx
            .open_window(size(px(1280.), px(738.)), |window, cx| {
                window.set_scale_factor(scale);
                cx.new(|cx| EditorWindow::from_file(flattened_path.to_str().unwrap(), window, cx))
            })
            .unwrap();
        settle(cx, flattened.into());
        flattened
            .update(cx, |editor, _, cx| {
                editor.zoom = 1. / scale;
                cx.notify();
            })
            .unwrap();
        settle(cx, flattened.into());
        let flattened_bounds = cx.update(|cx| {
            let flattened = flattened.read(cx).unwrap();
            assert_eq!(flattened.zoom, 1. / scale);
            flattened.bounds.borrow().unwrap()
        });
        let screenshot = cx.capture_screenshot(editor.into()).unwrap();
        let expected = cx.capture_screenshot(flattened.into()).unwrap();
        let left = f32::from(bounds.left()).round() as u32 - offset.0;
        let top = f32::from(bounds.top()).round() as u32 - offset.1;
        let flat_left = f32::from(flattened_bounds.left()).round() as u32;
        let flat_top = f32::from(flattened_bounds.top()).round() as u32;
        assert_eq!((left, top), (flat_left, flat_top));
        assert_eq!(
            (
                (f32::from(flattened_bounds.size.width) * scale).round() as u32,
                (f32::from(flattened_bounds.size.height) * scale).round() as u32,
            ),
            saved.dimensions()
        );
        let mut mismatched = 0;
        let mut first = None;
        for y in 0..saved.height() {
            for x in 0..saved.width() {
                let actual = screenshot.get_pixel(left + x, top + y).0;
                let expected = expected.get_pixel(flat_left + x, flat_top + y).0;
                if actual.iter().zip(expected).any(|(a, e)| a.abs_diff(e) > 2) {
                    mismatched += 1;
                    first.get_or_insert((x, y, actual, expected));
                }
            }
        }
        if mismatched > 0 {
            image::imageops::crop_imm(&screenshot, left, top, saved.width(), saved.height())
                .to_image()
                .save(scratch.join("fractional-wallpaper-preview.png"))
                .unwrap();
            image::imageops::crop_imm(
                &expected,
                flat_left,
                flat_top,
                saved.width(),
                saved.height(),
            )
            .to_image()
            .save(scratch.join("fractional-wallpaper-expected.png"))
            .unwrap();
        }
        assert_eq!(mismatched, 0, "fractional wallpaper offset: {first:?}");
        cx.update_window(flattened.into(), |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
    }
    if scale == 1.
        && padding_setting == 0.
        && !with_background
        && inset_setting == 8.
        && !clipped_blur
    {
        check_redaction_draft(cx, editor, 36., 26.);
        editor
            .update(cx, |editor, _, cx| {
                editor.wallpaper.inset = 0.;
                editor.push_image_layer(
                    source.to_string_lossy().into_owned(),
                    100.,
                    80.,
                    crate::editor::layers::Edge::Right,
                    cx,
                );
                cx.notify();
            })
            .unwrap();
        settle(cx, editor.into());
        editor
            .update(cx, |editor, _, cx| {
                editor.zoom = 1.5;
                cx.notify();
            })
            .unwrap();
        settle(cx, editor.into());
        cx.update(|cx| {
            assert!(
                editor
                    .read(cx)
                    .unwrap()
                    .snapshot
                    .borrow()
                    .backdrop_composite
            );
        });
        check_redaction_draft(cx, editor, 36., 26.);
    }
    cx.update_window(editor.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}

pub(in crate::ui::parity) fn balance_restoration(
    cx: &mut HeadlessAppContext,
    scratch: &Path,
    scale: f32,
    padding_setting: f64,
    with_background: bool,
    inset: f64,
) {
    let source = scratch.join(format!(
        "balance-restoration-{scale}-{padding_setting}-{with_background}-{inset}.png"
    ));
    let image = image::RgbaImage::from_fn(200, 160, |x, y| {
        if (100..120).contains(&x) && (85..105).contains(&y) {
            image::Rgba([64, 112, 192, 128])
        } else if (40..160).contains(&x) && (30..130).contains(&y) {
            image::Rgba([64, 112, 192, 255])
        } else if (5..195).contains(&x) && (5..155).contains(&y) {
            image::Rgba([230, 230, 230, 255])
        } else {
            image::Rgba([255, 255, 255, 255])
        }
    });
    image.save(&source).unwrap();
    let expected = crate::render::color_detection::ContentBounds {
        left: 30,
        top: 20,
        right: 30,
        bottom: 20,
    };
    assert_eq!(
        crate::editor::export::balance_bounds(&image),
        Some(expected)
    );
    crate::history_store::add_item(
        HistoryItem {
            id: format!("balance-restoration-{scale}-{padding_setting}-{with_background}-{inset}"),
            timestamp: 0,
            original_path: source.to_string_lossy().into_owned(),
            r#type: HistoryItemType::Screenshot,
            editor_state: Some(serde_json::json!({"wallpaper": {
                "padding": padding_setting,
                "balance": true,
                "inset": inset,
                "gradient": with_background.then(|| serde_json::json!({
                    "id": "balance-background",
                    "colors": ["#2468ac"],
                    "angle": 0
                }))
            }})),
            duration: None,
            pinned: false,
        },
        100,
        true,
    );
    let editor = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(scale);
            cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
        })
        .unwrap();
    settle(cx, editor.into());
    cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        assert_eq!(
            editor.snapshot.borrow().balance_crop,
            Some((
                expected.left as f32,
                expected.top as f32,
                expected.right as f32,
                expected.bottom as f32,
            )),
            "reopening a balanced screenshot must restore its crop"
        );
    });
    let window = editor.into();
    editor
        .update(cx, |editor, _, cx| {
            editor.history.push(vec![
                crate::editor::annotations::Annotation::Rectangle {
                    id: "balance-border-annotation".into(),
                    x: 0.,
                    y: 50.,
                    width: 12.,
                    height: 30.,
                    stroke: "#ff00ff".into(),
                    stroke_width: 1.,
                    fill: Some("#ff00ff".into()),
                },
                crate::editor::annotations::Annotation::Rectangle {
                    id: "balance-content-annotation".into(),
                    x: 60.,
                    y: 60.,
                    width: 20.,
                    height: 20.,
                    stroke: "#ff00ff".into(),
                    stroke_width: 1.,
                    fill: Some("#ff00ff".into()),
                },
            ]);
            editor.tool = crate::ui::colors::Tool::Select;
            editor.zoom = 1. / scale;
            cx.notify();
        })
        .unwrap();
    settle(cx, window);
    let (bounds, png, backdrop, matte) = cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        let theme = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
        (
            editor.bounds.borrow().unwrap(),
            editor.export_png().unwrap(),
            editor.snapshot.borrow().backdrop.clone().unwrap(),
            image::Rgba([
                (theme.r * 255.).round() as u8,
                (theme.g * 255.).round() as u8,
                (theme.b * 255.).round() as u8,
                255,
            ]),
        )
    });
    let saved = image::load_from_memory(&png).unwrap().to_rgba8();
    let padding = (padding_setting as f32 * scale).round() as u32;
    let native_inset = (inset as f32 * scale).round() as u32;
    let dimensions = (
        200 - expected.left - expected.right + (padding + native_inset) * 2,
        160 - expected.top - expected.bottom + (padding + native_inset) * 2,
    );
    assert_eq!(
        saved.dimensions(),
        dimensions,
        "annotations must not alter the balance crop"
    );
    if inset > 0. {
        assert_eq!(
            saved
                .get_pixel(padding + native_inset / 2, saved.height() / 2)
                .0,
            [230, 230, 230, 255],
            "the inset must use the balanced source edge"
        );
    }
    assert_eq!(
        (
            u32::from(backdrop.size(0).width),
            u32::from(backdrop.size(0).height)
        ),
        dimensions,
        "balanced preview and export must have matching canvas dimensions"
    );
    let mut composited = image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
    image::imageops::overlay(&mut composited, &saved, 0, 0);
    let screenshot = cx.capture_screenshot(window).unwrap();
    let left =
        (f32::from(bounds.left()) * scale).round() as u32 + expected.left - padding - native_inset;
    let top =
        (f32::from(bounds.top()) * scale).round() as u32 + expected.top - padding - native_inset;
    for y in 0..saved.height() {
        for x in 0..saved.width() {
            let actual = screenshot.get_pixel(left + x, top + y).0;
            let expected = composited.get_pixel(x, y).0;
            assert!(
                actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
                "balanced preview differs at {x},{y}: {actual:?} vs {expected:?}"
            );
        }
    }
    if inset > 0. {
        editor
            .update(cx, |editor, _, cx| {
                editor.tool = crate::ui::colors::Tool::Crop;
                cx.notify();
            })
            .unwrap();
        settle(cx, window);
        let bounds = cx.update(|cx| editor.read(cx).unwrap().bounds.borrow().unwrap());
        for input in [
            PlatformInput::MouseDown(MouseDownEvent {
                position: bounds.origin + point(px(20. / scale), px(10. / scale)),
                button: MouseButton::Left,
                click_count: 1,
                modifiers: Modifiers::none(),
                first_mouse: false,
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                position: bounds.origin + point(px(180. / scale), px(150. / scale)),
                button: MouseButton::Left,
                click_count: 1,
                modifiers: Modifiers::none(),
            }),
        ] {
            event(cx, window, input);
        }
        editor
            .update(cx, |editor, _, cx| editor.apply_crop(cx))
            .unwrap();
        settle(cx, window);
        cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            let refreshed = editor.snapshot.borrow().backdrop.clone().unwrap();
            assert_eq!(
                (
                    u32::from(refreshed.size(0).width),
                    u32::from(refreshed.size(0).height)
                ),
                dimensions
            );
            assert_ne!(
                refreshed.id, backdrop.id,
                "a new image must refresh the inset backdrop"
            );
        });
        cx.update_window(window, |_, window, cx| {
            window.dispatch_action(Box::new(crate::editor::actions::Undo), cx);
        })
        .unwrap();
        settle(cx, window);
        cx.update(|cx| assert_eq!(editor.read(cx).unwrap().export_png().unwrap(), png));
    }
    editor
        .update(cx, |editor, _, cx| {
            editor.tool = crate::ui::colors::Tool::Crop;
            editor.zoom = 1. / scale;
            cx.notify();
        })
        .unwrap();
    settle(cx, window);
    let bounds = cx.update(|cx| editor.read(cx).unwrap().bounds.borrow().unwrap());
    let start = bounds.origin + point(px(40. / scale), px(30. / scale));
    let end = bounds.origin + point(px(160. / scale), px(130. / scale));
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
        PlatformInput::MouseUp(MouseUpEvent {
            position: end,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Modifiers::none(),
        }),
    );
    editor
        .update(cx, |editor, _, cx| editor.apply_crop(cx))
        .unwrap();
    settle(cx, window);
    cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        let snapshot = editor.snapshot.borrow();
        assert_eq!((snapshot.image_width, snapshot.image_height), (120., 100.));
        assert_eq!(
            snapshot.balance_crop, None,
            "cropping must discard the old balance margins"
        );
        assert_eq!(
            editor.base_image.as_ref().unwrap().to_rgba8(),
            image::imageops::crop_imm(&image, 40, 30, 120, 100).to_image(),
            "the crop must preserve the selected source pixels"
        );
    });
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(Box::new(crate::editor::actions::Undo), cx);
    })
    .unwrap();
    settle(cx, window);
    cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        let snapshot = editor.snapshot.borrow();
        assert_eq!((snapshot.image_width, snapshot.image_height), (200., 160.));
        assert_eq!(
            snapshot.balance_crop,
            Some((
                expected.left as f32,
                expected.top as f32,
                expected.right as f32,
                expected.bottom as f32
            )),
            "undo must restore the balance margins"
        );
        assert_eq!(editor.export_png().unwrap(), png);
    });
    cx.update_window(editor.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    let reopened = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(scale);
            cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
        })
        .unwrap();
    settle(cx, reopened.into());
    cx.update(|cx| {
        let editor = reopened.read(cx).unwrap();
        assert_eq!(
            editor.snapshot.borrow().balance_crop,
            Some((
                expected.left as f32,
                expected.top as f32,
                expected.right as f32,
                expected.bottom as f32
            ))
        );
        assert_eq!(editor.export_png().unwrap(), png);
    });
    if inset == 0. {
        let attached = scratch.join("balance-attachment.png");
        image::RgbaImage::from_pixel(100, 100, image::Rgba([240, 80, 64, 255]))
            .save(&attached)
            .unwrap();
        reopened
            .update(cx, |editor, _, cx| {
                editor.push_image_layer(
                    attached.to_string_lossy().into_owned(),
                    100.,
                    100.,
                    crate::editor::layers::Edge::Right,
                    cx,
                );
                let mut annotations = editor.history.current().to_vec();
                annotations.push(crate::editor::annotations::Annotation::Redact {
                    id: "balance-attachment-redaction".into(),
                    x: 155.,
                    y: 80.,
                    width: 30.,
                    height: 20.,
                    style: "pixelate".into(),
                    intensity: 5.,
                });
                editor.history.push(annotations);
                cx.notify();
            })
            .unwrap();
        settle(cx, reopened.into());
        reopened
            .update(cx, |editor, _, cx| {
                editor.zoom = 1. / scale;
                cx.notify();
            })
            .unwrap();
        settle(cx, reopened.into());
        let (bounds, png, matte) = cx.update(|cx| {
            let editor = reopened.read(cx).unwrap();
            let theme = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
            (
                editor.bounds.borrow().unwrap(),
                editor.export_png().unwrap(),
                image::Rgba([
                    (theme.r * 255.).round() as u8,
                    (theme.g * 255.).round() as u8,
                    (theme.b * 255.).round() as u8,
                    255,
                ]),
            )
        });
        let saved = image::load_from_memory(&png).unwrap().to_rgba8();
        let cropped_width = 200 - expected.left - expected.right;
        let cropped_height = 160 - expected.top - expected.bottom;
        assert_eq!(
            saved.dimensions(),
            (
                cropped_width + cropped_height + padding * 2,
                cropped_height + padding * 2
            ),
            "attachments must be laid out against the balanced primary image"
        );
        let mut composited = image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
        image::imageops::overlay(&mut composited, &saved, 0, 0);
        let screenshot = cx.capture_screenshot(reopened.into()).unwrap();
        let left = (f32::from(bounds.left()) * scale).round() as u32 + expected.left - padding;
        let top = (f32::from(bounds.top()) * scale).round() as u32 + expected.top - padding;
        assert_eq!(
            screenshot.get_pixel(left - 24, top + 40).0,
            matte.0,
            "annotations outside the balanced canvas must be clipped"
        );
        for y in 0..saved.height() {
            for x in 0..saved.width() {
                let actual = screenshot.get_pixel(left + x, top + y).0;
                let expected = composited.get_pixel(x, y).0;
                assert!(
                    actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
                    "balanced attachment differs at {x},{y}: {actual:?} vs {expected:?}"
                );
            }
        }
        cx.update_window(reopened.into(), |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        let layered = cx
            .open_window(size(px(1280.), px(738.)), |window, cx| {
                window.set_scale_factor(scale);
                cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
            })
            .unwrap();
        settle(cx, layered.into());
        cx.update(|cx| {
            let editor = layered.read(cx).unwrap();
            assert_eq!(editor.export_png().unwrap(), png);
            assert_eq!(
                editor.snapshot.borrow().balance_crop,
                Some((
                    expected.left as f32,
                    expected.top as f32,
                    expected.right as f32,
                    expected.bottom as f32
                ))
            );
        });
        layered
            .update(cx, |editor, _, cx| {
                editor.zoom = 1. / scale;
                cx.notify();
            })
            .unwrap();
        settle(cx, layered.into());
        let bounds = cx.update(|cx| layered.read(cx).unwrap().bounds.borrow().unwrap());
        let screenshot = cx.capture_screenshot(layered.into()).unwrap();
        let left = (f32::from(bounds.left()) * scale).round() as u32 + expected.left - padding;
        let top = (f32::from(bounds.top()) * scale).round() as u32 + expected.top - padding;
        for y in 0..saved.height() {
            for x in 0..saved.width() {
                let actual = screenshot.get_pixel(left + x, top + y).0;
                let expected = composited.get_pixel(x, y).0;
                assert!(
                    actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
                    "reopened balanced attachment differs at {x},{y}: {actual:?} vs {expected:?}"
                );
            }
        }
        cx.update_window(layered.into(), |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        return;
    }
    cx.update_window(reopened.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}

pub(in crate::ui::parity) fn balanced_attachment_edges(
    cx: &mut HeadlessAppContext,
    scratch: &Path,
    scale: f32,
    with_background: bool,
) {
    use crate::editor::layers::Edge;

    for (edge, primary_x, primary_y, width, height, redact) in [
        (Edge::Left, 120, 0, 260, 120, (15., 80., 30., 20.)),
        (Edge::Top, 0, 140, 140, 260, (80., 5., 20., 30.)),
        (Edge::Bottom, 0, 0, 140, 260, (80., 125., 20., 30.)),
    ] {
        let name = format!("balance-edge-{scale}-{with_background}-{edge:?}");
        let source = scratch.join(format!("{name}.png"));
        image::RgbaImage::from_fn(200, 160, |x, y| {
            if (100..120).contains(&x) && (85..105).contains(&y) {
                image::Rgba([64, 112, 192, 128])
            } else if (40..160).contains(&x) && (30..130).contains(&y) {
                image::Rgba([64, 112, 192, 255])
            } else if (5..195).contains(&x) && (5..155).contains(&y) {
                image::Rgba([230, 230, 230, 255])
            } else {
                image::Rgba([255, 255, 255, 255])
            }
        })
        .save(&source)
        .unwrap();
        let attached = scratch.join(format!("{name}-attachment.png"));
        image::RgbaImage::from_pixel(100, 100, image::Rgba([240, 80, 64, 255]))
            .save(&attached)
            .unwrap();
        let padding_setting = if with_background { 20. } else { 0. };
        crate::history_store::add_item(
            HistoryItem {
                id: name.clone(),
                timestamp: 0,
                original_path: source.to_string_lossy().into_owned(),
                r#type: HistoryItemType::Screenshot,
                editor_state: Some(serde_json::json!({"wallpaper": {
                    "padding": padding_setting,
                    "balance": true,
                    "gradient": with_background.then(|| serde_json::json!({
                        "id": "balance-background",
                        "colors": ["#2468ac"],
                        "angle": 0
                    }))
                }})),
                duration: None,
                pinned: false,
            },
            100,
            true,
        );
        let padding = (padding_setting as f32 * scale).round() as u32;
        let mut previous = None;
        for reopened in [false, true] {
            let editor = cx
                .open_window(size(px(1280.), px(738.)), |window, cx| {
                    window.set_scale_factor(scale);
                    cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
                })
                .unwrap();
            settle(cx, editor.into());
            if !reopened {
                editor
                    .update(cx, |editor, _, cx| {
                        editor.push_image_layer(
                            attached.to_string_lossy().into_owned(),
                            100.,
                            100.,
                            edge,
                            cx,
                        );
                        editor
                            .history
                            .push(vec![crate::editor::annotations::Annotation::Redact {
                                id: "balance-edge-redaction".into(),
                                x: redact.0,
                                y: redact.1,
                                width: redact.2,
                                height: redact.3,
                                style: "pixelate".into(),
                                intensity: 5.,
                            }]);
                        cx.notify();
                    })
                    .unwrap();
                settle(cx, editor.into());
            }
            editor
                .update(cx, |editor, _, cx| {
                    editor.zoom = 1. / scale;
                    cx.notify();
                })
                .unwrap();
            settle(cx, editor.into());
            let (bounds, png, matte) = cx.update(|cx| {
                let editor = editor.read(cx).unwrap();
                assert_eq!(
                    editor.snapshot.borrow().balance_crop,
                    Some((30., 20., 30., 20.))
                );
                let theme = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
                (
                    editor.bounds.borrow().unwrap(),
                    editor.export_png().unwrap(),
                    image::Rgba([
                        (theme.r * 255.).round() as u8,
                        (theme.g * 255.).round() as u8,
                        (theme.b * 255.).round() as u8,
                        255,
                    ]),
                )
            });
            if let Some(previous) = &previous {
                assert_eq!(&png, previous, "{name} must reopen with the same output");
            } else {
                previous = Some(png.clone());
            }
            let saved = image::load_from_memory(&png).unwrap().to_rgba8();
            assert_eq!(
                saved.dimensions(),
                (width + padding * 2, height + padding * 2),
                "{name} must use the balanced primary dimensions"
            );
            let (sample_x, sample_y) = match edge {
                Edge::Left | Edge::Top => (padding + 30, padding + 30),
                Edge::Bottom => (padding + 30, padding + 150),
                _ => unreachable!(),
            };
            assert_eq!(saved.get_pixel(sample_x, sample_y).0, [240, 80, 64, 255]);
            let mut composited = image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
            image::imageops::overlay(&mut composited, &saved, 0, 0);
            let screenshot = cx.capture_screenshot(editor.into()).unwrap();
            let left = ((f32::from(bounds.left()) * scale).round() as i32 + 30
                - padding as i32
                - primary_x) as u32;
            let top = ((f32::from(bounds.top()) * scale).round() as i32 + 20
                - padding as i32
                - primary_y) as u32;
            for y in 0..saved.height() {
                for x in 0..saved.width() {
                    let actual = screenshot.get_pixel(left + x, top + y).0;
                    let expected = composited.get_pixel(x, y).0;
                    assert!(
                        actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
                        "{name}, reopened {reopened}, at {x},{y}: {actual:?} vs {expected:?}"
                    );
                }
            }
            cx.update_window(editor.into(), |_, window, _| window.remove_window())
                .unwrap();
            cx.run_until_parked();
        }
    }
}

pub(in crate::ui::parity) fn framed_attachment_layout(
    cx: &mut HeadlessAppContext,
    scratch: &Path,
    scale: f32,
) {
    use crate::editor::annotations::Annotation;
    use crate::editor::layers::{Edge, ImageLayer};

    if scale == 1.0 {
        let reference_base = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            80,
            60,
            image::Rgba([64, 112, 192, 255]),
        ));
        let reference_top = scratch.join("framed-electron-reference-top.png");
        image::RgbaImage::from_pixel(40, 20, image::Rgba([240, 80, 64, 255]))
            .save(&reference_top)
            .unwrap();
        let reference_right = scratch.join("framed-electron-reference-right.png");
        image::RgbaImage::from_pixel(30, 40, image::Rgba([72, 192, 112, 255]))
            .save(&reference_right)
            .unwrap();
        let reference_layers = [
            ImageLayer {
                id: "top".into(),
                image_url: reference_top.to_string_lossy().into_owned(),
                natural_width: 40.0,
                natural_height: 20.0,
                edge: Edge::Top,
            },
            ImageLayer {
                id: "right".into(),
                image_url: reference_right.to_string_lossy().into_owned(),
                natural_width: 30.0,
                natural_height: 40.0,
                edge: Edge::Right,
            },
        ];
        let reference_annotations = [Annotation::Redact {
            id: "reference-blackout".into(),
            x: 10.0,
            y: 10.0,
            width: 5.0,
            height: 5.0,
            style: "blackout".into(),
            intensity: 5.0,
        }];
        let mut reference_wallpaper = crate::editor::wallpaper::WallpaperSettings::default();
        reference_wallpaper.window_frame.style = "windows-dark".into();
        let reference = crate::editor::export::compose_with_layers(
            Some(&reference_base),
            80,
            60,
            &reference_annotations,
            &reference_wallpaper,
            &reference_layers,
            1.0,
        );
        assert_eq!(reference.dimensions(), (119, 184));
        assert_eq!(reference.get_pixel(40, 38).0, [240, 80, 64, 255]);
        assert_eq!(reference.get_pixel(85, 134).0, [72, 192, 112, 255]);
        assert_eq!(reference.get_pixel(12, 136).0, [0, 0, 0, 255]);
        reference
            .save(scratch.join("gpui-framed-attachment-electron-reference.png"))
            .unwrap();
        std::fs::remove_file(reference_top).unwrap();
        std::fs::remove_file(reference_right).unwrap();
    }

    for (balanced, frame_style, transparent) in [
        (false, "windows-dark", false),
        (true, "windows-dark", false),
        (true, "macos-light", false),
        (true, "macos-dark", false),
        (false, "macos-light", true),
        (false, "macos-dark", true),
    ] {
        let name = format!("framed-attachments-{scale}-{balanced}-{frame_style}-{transparent}");
        let source = scratch.join(format!("{name}-source.png"));
        let (source_width, source_height, crop_left, crop_top, primary_width, primary_height) =
            if balanced {
                (200, 160, 30, 20, 140, 120)
            } else {
                (160, 120, 0, 0, 160, 120)
            };
        let image = image::RgbaImage::from_fn(source_width, source_height, |x, y| {
            if balanced {
                if (40..160).contains(&x) && (30..130).contains(&y) {
                    image::Rgba([64, 112, 192, 255])
                } else if (5..195).contains(&x) && (5..155).contains(&y) {
                    image::Rgba([230, 230, 230, 255])
                } else {
                    image::Rgba([255, 255, 255, 255])
                }
            } else if transparent && (70..130).contains(&x) && (70..100).contains(&y) {
                image::Rgba([64, 112, 192, 128])
            } else {
                image::Rgba([64, 112, 192, 255])
            }
        });
        if balanced {
            assert_eq!(
                crate::editor::export::balance_bounds(&image),
                Some(crate::render::color_detection::ContentBounds {
                    left: crop_left,
                    top: crop_top,
                    right: crop_left,
                    bottom: crop_top,
                }),
                "the bordered fixture must produce a known nonzero balance crop"
            );
        }
        image.save(&source).unwrap();

        let top_path = scratch.join(format!("{name}-top.png"));
        image::RgbaImage::from_pixel(80, 24, image::Rgba([240, 80, 64, 255]))
            .save(&top_path)
            .unwrap();
        let right_path = scratch.join(format!("{name}-right.png"));
        image::RgbaImage::from_pixel(30, 60, image::Rgba([72, 192, 112, 255]))
            .save(&right_path)
            .unwrap();

        let id = name.clone();
        crate::history_store::add_item(
            HistoryItem {
                id: id.clone(),
                timestamp: 0,
                original_path: source.to_string_lossy().into_owned(),
                r#type: HistoryItemType::Screenshot,
                editor_state: Some(serde_json::json!({
                    "wallpaper": {
                        "balance": balanced,
                        "windowFrame": {"style": frame_style}
                    },
                    "layers": [
                        {
                            "id": "top",
                            "imageUrl": top_path.to_string_lossy(),
                            "naturalWidth": 80.0,
                            "naturalHeight": 24.0,
                            "edge": "top"
                        },
                        {
                            "id": "right",
                            "imageUrl": right_path.to_string_lossy(),
                            "naturalWidth": 30.0,
                            "naturalHeight": 60.0,
                            "edge": "right"
                        }
                    ]
                })),
                duration: None,
                pinned: false,
            },
            100,
            true,
        );

        let editor = cx
            .open_window(size(px(1280.), px(738.)), |window, cx| {
                window.set_scale_factor(scale);
                cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
            })
            .unwrap();
        let window = editor.into();
        settle(cx, window);
        let native_scale = crate::editor::wallpaper::native_scale(
            f64::from(source_width),
            f64::from(source_height),
            f64::from(scale),
        );
        let zoom = (1.0 / native_scale) as f32;
        editor
            .update(cx, |editor, _, cx| {
                editor.zoom = zoom;
                cx.notify();
            })
            .unwrap();
        settle(cx, window);

        std::fs::write(
            scratch.join(format!("gpui-{name}-unannotated-export.png")),
            cx.update(|cx| editor.read(cx).unwrap().export_png().unwrap()),
        )
        .unwrap();

        let title_bar = crate::render::window_frame::title_bar_height(frame_style, native_scale);
        let primary_frame_height = f64::from(primary_height) + title_bar;
        let top_height = ((24.0 + title_bar) * f64::from(primary_width) / 80.0).round();
        let right_width = (30.0 * primary_frame_height / (60.0 + title_bar)).round();
        let composition_width = (f64::from(primary_width) + right_width).round() as u32;
        let composition_height = (top_height + primary_frame_height).round() as u32;

        let tool_start = if balanced { (70.0, 70.0) } else { (30.0, 30.0) };
        let tool_end = (tool_start.0 + 20.0, tool_start.1 + 20.0);
        click_measured(cx, window, "editor-tools", 2);
        settle(cx, window);
        let image_bounds = cx.update(|cx| editor.read(cx).unwrap().bounds.borrow().unwrap());
        drag_rectangle(
            cx,
            window,
            image_bounds.origin,
            (
                (tool_start.0 * f64::from(zoom)) as f32,
                (tool_start.1 * f64::from(zoom)) as f32,
            ),
            (
                (tool_end.0 * f64::from(zoom)) as f32,
                (tool_end.1 * f64::from(zoom)) as f32,
            ),
        );
        click_measured(cx, window, "editor-tools", 9);
        settle(cx, window);
        let selection_origin = (
            ((tool_start.0 + tool_end.0) / 2.0 * f64::from(zoom)) as f32,
            (tool_start.1 * f64::from(zoom)) as f32,
        );
        drag_rectangle(
            cx,
            window,
            image_bounds.origin,
            selection_origin,
            (
                selection_origin.0 + 8.0 * zoom,
                selection_origin.1 + 6.0 * zoom,
            ),
        );
        settle(cx, window);
        cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            assert!(
                matches!(
                    editor.history.current(),
                    [Annotation::Rectangle { x, y, width, height, .. }]
                        if (*x - (tool_start.0 + 8.0)).abs() < 0.01
                            && (*y - (tool_start.1 + 6.0)).abs() < 0.01
                            && (*width - 20.0).abs() < 0.01
                            && (*height - 20.0).abs() < 0.01
                ),
                "pointer selection and dragging must update the primary annotation coordinates"
            );
        });
        let escape = Keystroke::parse("escape").unwrap();
        event(
            cx,
            window,
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: escape.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
        );
        event(
            cx,
            window,
            PlatformInput::KeyUp(KeyUpEvent { keystroke: escape }),
        );
        settle(cx, window);
        cx.update(|cx| {
            assert!(
                editor
                    .read(cx)
                    .unwrap()
                    .snapshot
                    .borrow()
                    .selected
                    .is_empty(),
                "Escape must clear the selected annotation before preview comparison"
            );
        });

        let (png, matte, stage_bounds) = cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            assert!(
                matches!(
                    editor.history.current(),
                    [Annotation::Rectangle { x, y, width, height, .. }]
                        if (*x - (tool_start.0 + 8.0)).abs() < 0.01
                            && (*y - (tool_start.1 + 6.0)).abs() < 0.01
                            && (*width - 20.0).abs() < 0.01
                            && (*height - 20.0).abs() < 0.01
                ),
                "drawing, selecting and dragging must use the framed primary image coordinates"
            );
            let theme = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
            (
                editor.export_png().unwrap(),
                image::Rgba([
                    (theme.r * 255.0).round() as u8,
                    (theme.g * 255.0).round() as u8,
                    (theme.b * 255.0).round() as u8,
                    255,
                ]),
                super::super::measured("editor-stage", 0),
            )
        });
        let saved = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(
            saved.dimensions(),
            (composition_width, composition_height),
            "Electron's per-image title bars determine the full attachment composition"
        );
        std::fs::write(scratch.join(format!("gpui-{name}-export.png")), &png).unwrap();

        let (content_y, right_content_x) = (
            top_height.round() as u32 + title_bar.round() as u32 + 10,
            primary_width + 10,
        );
        assert_eq!(
            saved
                .get_pixel(primary_width / 2, title_bar.round() as u32 + 4)
                .0,
            [240, 80, 64, 255],
            "the top attachment content starts below its own title bar"
        );
        let frame_color = match frame_style {
            "macos-light" => [232, 232, 232, 255],
            "macos-dark" => [58, 58, 60, 255],
            _ => [32, 32, 32, 255],
        };
        assert_eq!(
            saved
                .get_pixel(primary_width / 2, top_height.round() as u32 + 2)
                .0,
            frame_color,
            "the primary image has a separate title bar"
        );
        assert_eq!(
            saved.get_pixel(primary_width / 2, content_y).0,
            [64, 112, 192, 255],
            "the primary image starts below its own title bar"
        );
        assert_eq!(
            saved
                .get_pixel(
                    right_content_x + 10,
                    top_height.round() as u32 + if transparent { 3 } else { 10 }
                )
                .0,
            frame_color,
            "the side attachment has its own title bar"
        );
        assert_eq!(
            saved.get_pixel(right_content_x, content_y).0,
            [72, 192, 112, 255],
            "the right attachment is laid out alongside the primary"
        );
        if balanced {
            assert_eq!(saved.get_pixel(2, content_y).0, [230, 230, 230, 255]);
        }
        if transparent {
            assert_eq!(
                saved
                    .get_pixel(
                        80,
                        top_height.round() as u32 + title_bar.round() as u32 + 80
                    )
                    .0[3],
                128,
                "the translucent primary image must stay translucent in the exported PNG"
            );
        }

        let mut composited = image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
        image::imageops::overlay(&mut composited, &saved, 0, 0);
        let screenshot = cx.capture_screenshot(window).unwrap();
        let stage_left = (f32::from(stage_bounds.left()) * scale).round() as u32;
        let stage_top = (f32::from(stage_bounds.top()) * scale).round() as u32;
        image::imageops::crop_imm(
            &screenshot,
            stage_left,
            stage_top,
            saved.width(),
            saved.height(),
        )
        .to_image()
        .save(scratch.join(format!("gpui-{name}-scale-{scale}-preview.png")))
        .unwrap();
        composited
            .save(scratch.join(format!("gpui-{name}-scale-{scale}-expected.png")))
            .unwrap();
        for y in 0..saved.height() {
            for x in 0..saved.width() {
                let actual = screenshot.get_pixel(stage_left + x, stage_top + y).0;
                let expected = composited.get_pixel(x, y).0;
                assert!(
                    actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
                    "{name} scale {scale} preview/export differs at {x},{y}: {actual:?} vs {expected:?}"
                );
            }
        }

        #[cfg(target_os = "macos")]
        if (balanced && frame_style == "macos-dark")
            || (transparent && frame_style == "macos-light")
        {
            let original_wallpaper = cx.update(|cx| editor.read(cx).unwrap().wallpaper.clone());
            for (with_inset, aspect_ratio) in [
                (false, "auto"),
                (true, "auto"),
                (true, "1:1"),
                (true, "9:16"),
            ] {
                let (variant, variant_png) = if with_inset {
                    editor
                        .update(cx, |editor, _, cx| {
                            editor.wallpaper.inset = 6.;
                            editor.wallpaper.spacing = 7.;
                            editor.wallpaper.aspect_ratio = aspect_ratio.into();
                            cx.notify();
                        })
                        .unwrap();
                    settle(cx, window);
                    let variant = if aspect_ratio == "auto" {
                        format!("{name}-inset-spacing")
                    } else {
                        format!("{name}-aspect-{}", aspect_ratio.replace(':', "x"))
                    };
                    (
                        variant,
                        cx.update(|cx| editor.read(cx).unwrap().export_png().unwrap()),
                    )
                } else {
                    (name.clone(), png.clone())
                };
                if balanced && scale == 1. && aspect_ratio == "1:1" {
                    let saved = image::load_from_memory(&variant_png).unwrap().to_rgba8();
                    let y = saved.height() * 3 / 4;
                    let mut visible =
                        (0..saved.width()).filter(|&x| saved.get_pixel(x, y).0[3] >= 128);
                    let first = visible.next().unwrap();
                    let last = visible.next_back().unwrap();
                    assert_eq!(
                        first,
                        saved.width() - 1 - last,
                        "{variant} horizontal margins"
                    );
                }
                let flattened_path = scratch.join(format!("gpui-{variant}-flattened.png"));
                std::fs::write(&flattened_path, &variant_png).unwrap();
                let flattened = cx
                    .open_window(size(px(1280.), px(738.)), |window, cx| {
                        window.set_scale_factor(scale);
                        cx.new(|cx| {
                            EditorWindow::from_file(flattened_path.to_str().unwrap(), window, cx)
                        })
                    })
                    .unwrap();
                for effective_zoom in [0.73, 1.37] {
                    let zoom = effective_zoom / scale;
                    let mut crops = Vec::new();
                    for (handle, is_flattened) in [(editor, false), (flattened, true)] {
                        handle
                            .update(cx, |editor, _, cx| {
                                editor.zoom = zoom;
                                cx.notify();
                            })
                            .unwrap();
                        settle(cx, handle.into());
                        let bounds = if is_flattened {
                            cx.update(|cx| handle.read(cx).unwrap().bounds.borrow().unwrap())
                        } else {
                            super::super::measured("editor-stage", 0)
                        };
                        let screenshot = cx.capture_screenshot(handle.into()).unwrap();
                        let snap = |value: gpui::Pixels| {
                            let value = f32::from(value) * scale;
                            (value.abs() - 0.5).ceil().copysign(value) as u32
                        };
                        let left = snap(bounds.left());
                        let top = snap(bounds.top());
                        crops.push(
                            image::imageops::crop_imm(
                                &screenshot,
                                left,
                                top,
                                snap(bounds.right()) - left,
                                snap(bounds.bottom()) - top,
                            )
                            .to_image(),
                        );
                    }
                    let actual = &crops[0];
                    let expected = &crops[1];
                    actual
                        .save(
                            scratch
                                .join(format!("gpui-{variant}-zoom-{effective_zoom}-preview.png")),
                        )
                        .unwrap();
                    expected
                        .save(scratch.join(format!(
                            "gpui-{variant}-zoom-{effective_zoom}-flattened.png"
                        )))
                        .unwrap();
                    assert_eq!(
                        actual.dimensions(),
                        expected.dimensions(),
                        "{variant} at {effective_zoom}x"
                    );
                    let mut changed = 0;
                    let mut worst = 0;
                    for (a, e) in actual.pixels().zip(expected.pixels()) {
                        let gap =
                            a.0.iter()
                                .zip(e.0)
                                .map(|(a, e)| a.abs_diff(e))
                                .max()
                                .unwrap();
                        changed += usize::from(gap > 2);
                        worst = worst.max(gap);
                    }
                    assert_eq!(
                        changed, 0,
                        "{variant} at {effective_zoom}x, worst channel difference {worst}"
                    );
                }
                cx.update_window(flattened.into(), |_, window, _| window.remove_window())
                    .unwrap();
            }
            editor
                .update(cx, |editor, _, cx| {
                    editor.wallpaper = original_wallpaper;
                    editor.zoom = zoom;
                    cx.notify();
                })
                .unwrap();
            settle(cx, window);
        }

        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        let reopened = cx
            .open_window(size(px(1280.), px(738.)), |window, cx| {
                window.set_scale_factor(scale);
                cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
            })
            .unwrap();
        settle(cx, reopened.into());
        reopened
            .update(cx, |editor, _, cx| {
                editor.zoom = zoom;
                cx.notify();
            })
            .unwrap();
        settle(cx, reopened.into());
        let (reopened_png, reopened_matte, reopened_stage_bounds) = cx.update(|cx| {
            let editor = reopened.read(cx).unwrap();
            assert!(matches!(
                editor.history.current(),
                [Annotation::Rectangle { x, y, width, height, .. }]
                    if (*x - (tool_start.0 + 8.0)).abs() < 0.01
                        && (*y - (tool_start.1 + 6.0)).abs() < 0.01
                        && (*width - 20.0).abs() < 0.01
                        && (*height - 20.0).abs() < 0.01
            ));
            let theme = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
            (
                editor.export_png().unwrap(),
                image::Rgba([
                    (theme.r * 255.0).round() as u8,
                    (theme.g * 255.0).round() as u8,
                    (theme.b * 255.0).round() as u8,
                    255,
                ]),
                super::super::measured("editor-stage", 0),
            )
        });
        assert_eq!(reopened_png, png);
        let reopened_saved = image::load_from_memory(&reopened_png).unwrap().to_rgba8();
        let mut reopened_composited = image::RgbaImage::from_pixel(
            reopened_saved.width(),
            reopened_saved.height(),
            reopened_matte,
        );
        image::imageops::overlay(&mut reopened_composited, &reopened_saved, 0, 0);
        let reopened_screenshot = cx.capture_screenshot(reopened.into()).unwrap();
        let reopened_stage_left = (f32::from(reopened_stage_bounds.left()) * scale).round() as u32;
        let reopened_stage_top = (f32::from(reopened_stage_bounds.top()) * scale).round() as u32;
        image::imageops::crop_imm(
            &reopened_screenshot,
            reopened_stage_left,
            reopened_stage_top,
            reopened_saved.width(),
            reopened_saved.height(),
        )
        .to_image()
        .save(scratch.join(format!("gpui-{name}-scale-{scale}-reopened-preview.png")))
        .unwrap();
        reopened_composited
            .save(scratch.join(format!("gpui-{name}-scale-{scale}-reopened-expected.png")))
            .unwrap();
        for y in 0..reopened_saved.height() {
            for x in 0..reopened_saved.width() {
                let actual = reopened_screenshot
                    .get_pixel(reopened_stage_left + x, reopened_stage_top + y)
                    .0;
                let expected = reopened_composited.get_pixel(x, y).0;
                assert!(
                    actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
                    "reopened {name} scale {scale} preview/export differs at {x},{y}: {actual:?} vs {expected:?}"
                );
            }
        }
        if !balanced && frame_style.starts_with("macos") {
            reopened
                .update(cx, |editor, _, cx| {
                    editor.history.replace_current(Vec::new());
                    cx.notify();
                })
                .unwrap();
            settle(cx, reopened.into());
            let baseline = cx.update(|cx| reopened.read(cx).unwrap().export_png().unwrap());
            let baseline = image::load_from_memory(&baseline).unwrap().to_rgba8();
            for style in ["blur", "pixelate"] {
                let mut plain_stripe = None;
                for shape_order in ["none", "before", "after"] {
                    reopened
                        .update(cx, |editor, _, cx| {
                            let stripe = Annotation::Rectangle {
                                id: "framed-seam-stripe".into(),
                                x: 156.,
                                y: 70.,
                                width: 2.,
                                height: 24.,
                                stroke: "#ff0000".into(),
                                stroke_width: 1.,
                                fill: Some("#ff0000".into()),
                            };
                            let redact = Annotation::Redact {
                                id: format!("framed-seam-{style}"),
                                x: 145.,
                                y: 70.,
                                width: 40.,
                                height: 24.,
                                style: style.into(),
                                intensity: 5.,
                            };
                            let annotations = match shape_order {
                                "before" => vec![stripe, redact],
                                "after" => vec![redact, stripe],
                                _ => vec![redact],
                            };
                            editor.history.replace_current(annotations);
                            cx.notify();
                        })
                        .unwrap();
                    settle(cx, reopened.into());
                    let (png, matte, stage) = cx.update(|cx| {
                        let editor = reopened.read(cx).unwrap();
                        let theme =
                            gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
                        (
                            editor.export_png().unwrap(),
                            image::Rgba([
                                (theme.r * 255.).round() as u8,
                                (theme.g * 255.).round() as u8,
                                (theme.b * 255.).round() as u8,
                                255,
                            ]),
                            super::super::measured("editor-stage", 0),
                        )
                    });
                    let saved = image::load_from_memory(&png).unwrap().to_rgba8();
                    let stripe = saved
                        .get_pixel(
                            157,
                            top_height.round() as u32 + title_bar.round() as u32 + 80,
                        )
                        .0;
                    if shape_order == "none" {
                        plain_stripe = Some(stripe);
                    }
                    if shape_order == "before" {
                        assert!(stripe[1] > 0, "{name} {style} filtered stripe: {stripe:?}");
                        assert_ne!(
                            Some(stripe),
                            plain_stripe,
                            "{name} {style} must filter the earlier stripe"
                        );
                    }
                    if shape_order == "after" {
                        assert_eq!(stripe, [255, 0, 0, 255], "{name} {style} upper stripe");
                    }
                    let mut modified = [false, false];
                    for (x, y, pixel) in saved.enumerate_pixels() {
                        if pixel != baseline.get_pixel(x, y) {
                            modified[usize::from(x >= primary_width)] = true;
                        }
                    }
                    assert_eq!(
                        modified,
                        [true, true],
                        "{style} must affect both sides of the seam"
                    );
                    let mut expected =
                        image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
                    image::imageops::overlay(&mut expected, &saved, 0, 0);
                    let screenshot = cx.capture_screenshot(reopened.into()).unwrap();
                    let left = (f32::from(stage.left()) * scale).round() as u32;
                    let top = (f32::from(stage.top()) * scale).round() as u32;
                    let actual = image::imageops::crop_imm(
                        &screenshot,
                        left,
                        top,
                        saved.width(),
                        saved.height(),
                    )
                    .to_image();
                    actual
                        .save(
                            scratch.join(format!("gpui-{name}-{style}-{shape_order}-preview.png")),
                        )
                        .unwrap();
                    expected
                        .save(
                            scratch.join(format!("gpui-{name}-{style}-{shape_order}-expected.png")),
                        )
                        .unwrap();
                    for (x, y, actual) in actual.enumerate_pixels() {
                        let expected = expected.get_pixel(x, y);
                        assert!(
                        actual.0.iter().zip(expected.0).all(|(a, b)| a.abs_diff(b) <= 2),
                        "{name} {style} preview/export differs at {x},{y}: {actual:?} vs {expected:?}"
                    );
                    }
                    println!("{name} {style} shape {shape_order}: stripe {stripe:?}, preview matches export within two levels");
                }
            }
        }
        cx.update_window(reopened.into(), |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        assert_eq!(
            crate::history_store::delete_item(&id),
            crate::history_store::DeleteOutcome::Deleted
        );
        std::fs::remove_file(top_path).unwrap();
        std::fs::remove_file(right_path).unwrap();
    }
}

pub(in crate::ui::parity) fn large_attachment_preview(cx: &mut HeadlessAppContext, scratch: &Path) {
    let blue = image::Rgba([64, 112, 192, 255]);
    let red = image::Rgba([240, 80, 64, 255]);
    let translucent = image::Rgba([40, 190, 80, 128]);
    for vertical in [false, true] {
        let source = scratch.join(format!("large-primary-{vertical}.png"));
        let attached = scratch.join(format!("large-attached-{vertical}.png"));
        let (width, height) = if vertical { (160, 9600) } else { (9600, 160) };
        image::RgbaImage::from_pixel(width, height, blue)
            .save(&source)
            .unwrap();
        image::RgbaImage::from_fn(width, height, |x, y| {
            let position = if vertical { y } else { x };
            if position < 100 {
                blue
            } else if (6700..6900).contains(&position) {
                translucent
            } else {
                red
            }
        })
        .save(&attached)
        .unwrap();
        let editor = cx
            .open_window(size(px(1280.), px(738.)), |window, cx| {
                window.set_scale_factor(1.);
                cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
            })
            .unwrap();
        let window = editor.into();
        settle(cx, window);
        editor
            .update(cx, |editor, _, cx| {
                editor.push_image_layer(
                    attached.to_string_lossy().into_owned(),
                    f64::from(width),
                    f64::from(height),
                    if vertical {
                        crate::editor::layers::Edge::Bottom
                    } else {
                        crate::editor::layers::Edge::Right
                    },
                    cx,
                );
                let (x, y, width, height) = if vertical {
                    (80., 9200., 80., 800.)
                } else {
                    (9200., 80., 800., 80.)
                };
                editor
                    .history
                    .push(vec![crate::editor::annotations::Annotation::Rectangle {
                        id: "large-join".into(),
                        x,
                        y,
                        width,
                        height,
                        stroke: "#ff00ff".into(),
                        stroke_width: 1.,
                        fill: Some("#ff00ff".into()),
                    }]);
                cx.notify();
            })
            .unwrap();
        settle(cx, window);
        editor
            .update(cx, |editor, _, cx| {
                editor.zoom = 0.035;
                cx.notify();
            })
            .unwrap();
        settle(cx, window);
        let (bounds, png) = cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            (
                editor.bounds.borrow().unwrap(),
                editor.export_png().unwrap(),
            )
        });
        let saved = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(
            saved.dimensions(),
            if vertical { (160, 19200) } else { (19200, 160) }
        );
        let coordinate = |along, across| {
            if vertical {
                (across, along)
            } else {
                (along, across)
            }
        };
        let matte = cx.update(|cx| {
            let theme = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
            image::Rgba([
                (theme.r * 255.).round() as u8,
                (theme.g * 255.).round() as u8,
                (theme.b * 255.).round() as u8,
                255,
            ])
        });
        let mut composited = image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
        image::imageops::overlay(&mut composited, &saved, 0, 0);
        let screenshot = cx.capture_screenshot(window).unwrap();
        #[cfg(windows)]
        let tiles = cx.update(|cx| {
            editor
                .read(cx)
                .unwrap()
                .snapshot
                .borrow()
                .preview_edges
                .iter()
                .map(|tile| tile.image.clone())
                .collect::<Vec<_>>()
        });
        #[cfg(windows)]
        cx.update_window(window, |_, window, _| {
            assert_eq!(tiles.len(), 3);
            assert!(tiles
                .iter()
                .all(|image| window.has_image_atlas_entry(image)));
        })
        .unwrap();
        for (along, across, expected) in [
            (4100, 40, blue.0),
            (8190, 40, blue.0),
            (8210, 40, blue.0),
            (12300, 40, red.0),
            (16380, 40, translucent.0),
            (16400, 40, translucent.0),
            (17500, 40, red.0),
            (9400, 120, [255, 0, 255, 255]),
            (9800, 120, [255, 0, 255, 255]),
        ] {
            let (x, y) = coordinate(along, across);
            assert!(saved
                .get_pixel(x, y)
                .0
                .iter()
                .zip(expected)
                .all(|(a, e)| a.abs_diff(e) <= 2));
            let display = composited.get_pixel(x, y).0;
            let x = (f32::from(bounds.left()) + x as f32 * 0.035).round() as u32;
            let y = (f32::from(bounds.top()) + y as f32 * 0.035).round() as u32;
            let actual = screenshot.get_pixel(x, y).0;
            assert!(
                actual.iter().zip(display).all(|(a, e)| a.abs_diff(e) <= 2),
                "large attachment preview differs at {x},{y}: {actual:?} vs {display:?}"
            );
        }
        editor
            .update(cx, |editor, _, cx| {
                editor.zoom = 0.25;
                cx.notify();
            })
            .unwrap();
        settle(cx, window);
        for (scroll, join) in [(-1500., 8192.), (-2200., 16384.)] {
            event(
                cx,
                window,
                PlatformInput::Scroll(gpui::ScrollEvent {
                    position: point(px(600.), px(400.)),
                    delta: gpui::ScrollDelta::Pixels(if vertical {
                        point(px(0.), px(scroll))
                    } else {
                        point(px(scroll), px(0.))
                    }),
                    ..Default::default()
                }),
            );
            settle(cx, window);
            let bounds = cx.update(|cx| editor.read(cx).unwrap().bounds.borrow().unwrap());
            let seam = (f32::from(if vertical {
                bounds.top()
            } else {
                bounds.left()
            }) + join * 0.25)
                .round() as i32;
            let across = (f32::from(if vertical {
                bounds.left()
            } else {
                bounds.top()
            }) + 40. * 0.25)
                .round() as u32;
            assert!(
                (4..if vertical { 734 } else { 1276 }).contains(&seam),
                "the {join} tile join must be visible for vertical {vertical}: {seam}, {bounds:?}"
            );
            let screenshot = cx.capture_screenshot(window).unwrap();
            let (source_x, source_y) = coordinate(join as u32, 40);
            let color = composited.get_pixel(source_x, source_y).0;
            for delta in -3..=3 {
                let (x, y) = coordinate((seam + delta) as u32, across);
                let actual = screenshot.get_pixel(x, y).0;
                assert!(
                    actual.iter().zip(color).all(|(a, e)| a.abs_diff(e) <= 2),
                    "large tile seam differs at {delta}: {actual:?}"
                );
            }
        }
        #[cfg(windows)]
        {
            editor
                .update(cx, |editor, _, cx| {
                    editor.wallpaper.corners = 1.;
                    cx.notify();
                })
                .unwrap();
            settle(cx, window);
            cx.update_window(window, |_, window, _| {
                assert!(tiles
                    .iter()
                    .all(|image| !window.has_image_atlas_entry(image)));
            })
            .unwrap();
        }
        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
    }
}

pub(in crate::ui::parity) fn restored_pixelation(
    cx: &mut HeadlessAppContext,
    scratch: &Path,
    scale: f32,
    transparent: bool,
    clipped: bool,
) {
    let source = scratch.join(format!(
        "restored-pixelation-{scale}-{transparent}-{clipped}.png"
    ));
    image::RgbaImage::from_fn(200, 120, |x, y| {
        let red = if x % 16 < 8 { 24 } else { 224 };
        image::Rgba([
            red,
            (y % 32 * 6) as u8,
            80,
            if transparent { 128 } else { 255 },
        ])
    })
    .save(&source)
    .unwrap();
    let annotation = crate::editor::annotations::Annotation::Redact {
        id: "restored-pixelation".into(),
        x: if clipped { -8. } else { 40. },
        y: 30.,
        width: 80.,
        height: 40.,
        style: "pixelate".into(),
        intensity: 5.,
    };
    let shape = crate::editor::annotations::Annotation::Rectangle {
        id: "before-pixelation".into(),
        x: 64.,
        y: 40.,
        width: 32.,
        height: 20.,
        stroke: "#00ff00".into(),
        stroke_width: 1.,
        fill: Some("#00ff00".into()),
    };
    let mut annotations = Vec::new();
    if scale == 1. && !clipped {
        annotations.push(shape);
    }
    annotations.push(annotation);
    annotations.push(crate::editor::annotations::Annotation::Rectangle {
        id: "after-pixelation".into(),
        x: if clipped { 50. } else { 100. },
        y: 48.,
        width: 12.,
        height: 12.,
        stroke: "#ff00ff".into(),
        stroke_width: 1.,
        fill: Some("#ff00ff".into()),
    });
    annotations.push(crate::editor::annotations::Annotation::Redact {
        id: "after-pixelation-blackout".into(),
        x: if clipped { 54. } else { 104. },
        y: 52.,
        width: 5.,
        height: 5.,
        style: "blackout".into(),
        intensity: 2.,
    });
    crate::history_store::add_item(
        HistoryItem {
            id: format!("restored-pixelation-{scale}-{transparent}-{clipped}"),
            timestamp: 0,
            original_path: source.to_string_lossy().into_owned(),
            r#type: HistoryItemType::Screenshot,
            editor_state: Some(serde_json::json!({"annotations": annotations})),
            duration: None,
            pinned: false,
        },
        100,
        true,
    );
    let editor = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(scale);
            cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
        })
        .unwrap();
    settle(cx, editor.into());
    editor
        .update(cx, |editor, _, cx| {
            editor.zoom = 1. / scale;
            cx.notify();
        })
        .unwrap();
    settle(cx, editor.into());
    let (bounds, png, matte) = cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        let theme = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
        (
            editor.bounds.borrow().unwrap(),
            editor.export_png().unwrap(),
            image::Rgba([
                (theme.r * 255.).round() as u8,
                (theme.g * 255.).round() as u8,
                (theme.b * 255.).round() as u8,
                255,
            ]),
        )
    });
    let saved = image::load_from_memory(&png).unwrap().to_rgba8();
    let original = image::open(&source).unwrap().to_rgba8();
    let left_edge = if clipped { 0 } else { 40 };
    let right_edge = if clipped { 72 } else { 120 };
    assert_ne!(
        saved.get_pixel(left_edge + 3, 32),
        original.get_pixel(left_edge + 3, 32)
    );
    assert_eq!(
        saved.get_pixel(if clipped { 56 } else { 106 }, 54).0,
        [0, 0, 0, 255]
    );
    let mut composited = image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
    image::imageops::overlay(&mut composited, &saved, 0, 0);
    let screenshot = cx.capture_screenshot(editor.into()).unwrap();
    let left = (f32::from(bounds.left()) * scale).round() as u32;
    let top = (f32::from(bounds.top()) * scale).round() as u32;
    for y in 30..70 {
        for x in left_edge..right_edge {
            let actual = screenshot.get_pixel(left + x, top + y).0;
            let expected = composited.get_pixel(x, y).0;
            assert!(
                actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
                "restored pixelation {scale}x, transparent={transparent}, clipped={clipped} at {x},{y}: {actual:?} vs {expected:?}"
            );
        }
    }
    let flattened_path = scratch.join(format!("restored-pixelation-flat-{transparent}.png"));
    std::fs::write(&flattened_path, &png).unwrap();
    let flattened = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(scale);
            cx.new(|cx| EditorWindow::from_file(flattened_path.to_str().unwrap(), window, cx))
        })
        .unwrap();
    for effective_zoom in [0.5, 0.73, 1.37, 1.5] {
        let zoom = effective_zoom / scale;
        for window in [editor, flattened] {
            window
                .update(cx, |editor, _, cx| {
                    editor.zoom = zoom;
                    cx.notify();
                })
                .unwrap();
            settle(cx, window.into());
        }
        let (preview_bounds, flattened_bounds) = cx.update(|cx| {
            (
                editor.read(cx).unwrap().bounds.borrow().unwrap(),
                flattened.read(cx).unwrap().bounds.borrow().unwrap(),
            )
        });
        let preview = cx.capture_screenshot(editor.into()).unwrap();
        let flattened_image = cx.capture_screenshot(flattened.into()).unwrap();
        let snap = |value: f32| (value.abs() - 0.5).ceil().copysign(value) as u32;
        let left = snap(f32::from(preview_bounds.left()) * scale);
        let top = snap(f32::from(preview_bounds.top()) * scale);
        let flat_left = snap(f32::from(flattened_bounds.left()) * scale);
        let flat_top = snap(f32::from(flattened_bounds.top()) * scale);
        let width = snap(f32::from(preview_bounds.right()) * scale) - left;
        let height = snap(f32::from(preview_bounds.bottom()) * scale) - top;
        assert_eq!(
            (width, height),
            (
                snap(f32::from(flattened_bounds.right()) * scale) - flat_left,
                snap(f32::from(flattened_bounds.bottom()) * scale) - flat_top,
            ),
            "pixelation preview dimensions at zoom={effective_zoom}, DPI={scale}"
        );
        let mismatched = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                preview
                    .get_pixel(left + x, top + y)
                    .0
                    .iter()
                    .zip(flattened_image.get_pixel(flat_left + x, flat_top + y).0)
                    .any(|(actual, expected)| actual.abs_diff(expected) > 2)
            })
            .count();
        if mismatched > 0 {
            for (name, image, x, y) in [
                ("preview", &preview, left, top),
                ("saved", &flattened_image, flat_left, flat_top),
            ] {
                image::imageops::crop_imm(image, x, y, width, height)
                    .to_image()
                    .save(scratch.join(format!(
                        "pixelation-whole-{scale}-{effective_zoom}-{transparent}-{clipped}-{name}.png"
                    )))
                    .unwrap();
            }
        }
        assert_eq!(
            mismatched, 0,
            "whole pixelation image at zoom={effective_zoom}, DPI={scale}, transparent={transparent}, clipped={clipped}"
        );
        if scale == 1. {
            image::imageops::crop_imm(&preview, left, top, width, height)
                .to_image()
                .save(scratch.join(format!(
                    "pixelation-zoom-{effective_zoom}-{transparent}-{clipped}-preview.png"
                )))
                .unwrap();
            image::imageops::crop_imm(&flattened_image, flat_left, flat_top, width, height)
                .to_image()
                .save(scratch.join(format!(
                    "pixelation-zoom-{effective_zoom}-{transparent}-{clipped}-saved.png"
                )))
                .unwrap();
        }
    }
    cx.update_window(flattened.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    if scale == 1. && !clipped {
        check_redaction_draft(cx, editor, f64::from(left_edge + 4), 32.);
        cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            assert!(!editor
                .snapshot
                .borrow()
                .redact_patches
                .contains_key("restored-pixelation"));
        });
        for gradient in [false, true] {
            editor
                .update(cx, |editor, _, cx| {
                    editor.wallpaper.padding = 20.;
                    editor.wallpaper.set_gradient(
                        gradient
                            .then(|| crate::editor::wallpaper::preset("slate"))
                            .flatten(),
                    );
                    cx.notify();
                })
                .unwrap();
            settle(cx, editor.into());
            editor
                .update(cx, |editor, _, cx| {
                    editor.zoom = 1.;
                    cx.notify();
                })
                .unwrap();
            settle(cx, editor.into());
            let (bounds, png, background) = cx.update(|cx| {
                let editor = editor.read(cx).unwrap();
                assert!(!editor
                    .snapshot
                    .borrow()
                    .redact_patches
                    .contains_key("restored-pixelation"));
                let background = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
                (
                    editor.bounds.borrow().unwrap(),
                    editor.export_png().unwrap(),
                    image::Rgba([
                        (background.r * 255.).round() as u8,
                        (background.g * 255.).round() as u8,
                        (background.b * 255.).round() as u8,
                        255,
                    ]),
                )
            });
            let wallpaper = image::load_from_memory(&png).unwrap().to_rgba8();
            let mut composited =
                image::RgbaImage::from_pixel(wallpaper.width(), wallpaper.height(), background);
            image::imageops::overlay(&mut composited, &wallpaper, 0, 0);
            let screenshot = cx.capture_screenshot(editor.into()).unwrap();
            let left = f32::from(bounds.left()).round() as u32;
            let top = f32::from(bounds.top()).round() as u32;
            for y in 30..70 {
                for x in 40..120 {
                    let actual = screenshot.get_pixel(left + x, top + y).0;
                    let expected = composited.get_pixel(x + 20, y + 20).0;
                    assert!(
                        actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
                        "pixelation with wallpaper gradient={gradient}, transparent={transparent} at {x},{y}: {actual:?} vs {expected:?}"
                    );
                }
            }
        }
        editor
            .update(cx, |editor, _, cx| {
                editor.wallpaper.set_gradient(None);
                editor.wallpaper.padding = 0.;
                cx.notify();
            })
            .unwrap();
        settle(cx, editor.into());
        cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            assert!(!editor
                .snapshot
                .borrow()
                .redact_patches
                .contains_key("restored-pixelation"));
        });
        cx.update_window(editor.into(), |_, window, _| window.set_scale_factor(2.))
            .unwrap();
        editor
            .update(cx, |editor, _, cx| {
                editor.zoom = 0.5;
                cx.notify();
            })
            .unwrap();
        settle(cx, editor.into());
        let (bounds, png) = cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            (
                editor.bounds.borrow().unwrap(),
                editor.export_png().unwrap(),
            )
        });
        let changed = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_ne!(saved, changed, "DPI changes must resize pixelation blocks");
        let mut composited = image::RgbaImage::from_pixel(changed.width(), changed.height(), matte);
        image::imageops::overlay(&mut composited, &changed, 0, 0);
        let screenshot = cx.capture_screenshot(editor.into()).unwrap();
        let left = (f32::from(bounds.left()) * 2.).round() as u32;
        let top = (f32::from(bounds.top()) * 2.).round() as u32;
        for y in 30..70 {
            for x in 40..120 {
                let actual = screenshot.get_pixel(left + x, top + y).0;
                let expected = composited.get_pixel(x, y).0;
                assert!(
                    actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
                    "pixelation after DPI change at {x},{y}: {actual:?} vs {expected:?}"
                );
            }
        }
    }
    cx.update_window(editor.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}
