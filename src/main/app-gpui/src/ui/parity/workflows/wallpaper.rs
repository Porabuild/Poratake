use gpui::{AppContext, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
use herogpui::gpui;

use crate::editor::window::EditorWindow;
use crate::history_store::{HistoryItem, HistoryItemType};

use super::super::{event, point, px, settle, size, HeadlessAppContext, Modifiers, Path};
use super::annotation::check_circle_selection;
use super::capture::check_inset_reopen;

pub(in crate::ui::parity) fn scaled_wallpaper_preview(cx: &mut HeadlessAppContext, scratch: &Path) {
    let source = scratch.join("scaled-wallpaper.png");
    image::RgbaImage::from_fn(640, 360, |x, y| {
        if (240..320).contains(&x) && (120..180).contains(&y) {
            return image::Rgba([240, 80, 64, 128]);
        }
        if (x / 80 + y / 60) % 2 == 0 {
            image::Rgba([240, 80, 64, 255])
        } else {
            image::Rgba([64, 112, 192, 255])
        }
    })
    .save(&source)
    .unwrap();
    crate::history_store::add_item(
        HistoryItem {
            id: "layered-wallpaper-workflow".into(),
            timestamp: 0,
            original_path: source.to_string_lossy().into_owned(),
            r#type: HistoryItemType::Screenshot,
            editor_state: None,
            duration: None,
            pinned: false,
        },
        100,
        true,
    );
    let editor = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(2.);
            cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
        })
        .unwrap();
    let window = editor.into();
    editor
        .update(cx, |editor, _, cx| {
            editor
                .wallpaper
                .set_gradient(crate::editor::wallpaper::preset("slate"));
            editor.wallpaper.padding = 20.;
            cx.notify();
        })
        .unwrap();
    settle(cx, window);
    let previous = cx.update(|cx| {
        editor
            .read(cx)
            .unwrap()
            .snapshot
            .borrow()
            .backdrop
            .clone()
            .unwrap()
    });
    let original_mode = cx.update(|cx| crate::theme::vars::active_mode(cx));
    let other_mode = match original_mode {
        crate::theme::presets::ThemeMode::Light => crate::theme::presets::ThemeMode::Dark,
        _ => crate::theme::presets::ThemeMode::Light,
    };
    cx.update(|cx| crate::theme::vars::update_theme(cx, other_mode, "default"));
    super::super::frame(cx, window);
    cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        assert!(editor
            .snapshot
            .borrow()
            .backdrop
            .as_ref()
            .is_some_and(|backdrop| { std::sync::Arc::ptr_eq(backdrop, &previous) }));
    });
    cx.update(|cx| crate::theme::vars::update_theme(cx, original_mode, "default"));
    let stage_matte = cx.update(|cx| {
        let theme = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
        image::Rgba([
            (theme.r * 255.).round() as u8,
            (theme.g * 255.).round() as u8,
            (theme.b * 255.).round() as u8,
            255,
        ])
    });
    super::super::frame(cx, window);
    editor
        .update(cx, |editor, _, cx| {
            editor.wallpaper.background_blur = 30.;
            cx.notify();
        })
        .unwrap();
    super::super::frame(cx, window);
    cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        let snapshot = editor.snapshot.borrow();
        assert!(snapshot.backdrop.is_some());
    });
    cx.update_window(window, |_, window, _| window.set_scale_factor(1.25))
        .unwrap();
    editor.update(cx, |_, _, cx| cx.notify()).unwrap();
    super::super::frame(cx, window);
    cx.update(|cx| {
        let snapshot = editor.read(cx).unwrap().snapshot.borrow();
        assert!(snapshot
            .backdrop
            .as_ref()
            .is_none_or(|backdrop| !std::sync::Arc::ptr_eq(backdrop, &previous)));
    });
    settle(cx, window);
    cx.update(|cx| {
        assert!(editor
            .read(cx)
            .unwrap()
            .snapshot
            .borrow()
            .backdrop
            .is_some());
    });
    let before_padding =
        cx.update(|cx| editor.read(cx).unwrap().snapshot.borrow().backdrop.clone());
    editor
        .update(cx, |editor, _, cx| {
            editor.wallpaper.padding = 40.;
            cx.notify();
        })
        .unwrap();
    super::super::frame(cx, window);
    cx.update(|cx| {
        let snapshot = editor.read(cx).unwrap().snapshot.borrow();
        assert!(snapshot.backdrop.as_ref().is_none_or(|backdrop| {
            before_padding
                .as_ref()
                .is_none_or(|before| !std::sync::Arc::ptr_eq(backdrop, before))
        }));
    });
    let alpha_background = scratch.join("scaled-wallpaper-alpha-background.png");
    image::RgbaImage::from_pixel(64, 64, image::Rgba([32, 96, 160, 128]))
        .save(&alpha_background)
        .unwrap();
    let pattern_background = scratch.join("scaled-wallpaper-pattern-background.png");
    image::RgbaImage::from_fn(64, 48, |x, y| {
        image::Rgba([
            ((x * 37 + y * 3) % 256) as u8,
            ((y * 53 + x * 5) % 256) as u8,
            ((x * 11 + y * 7) % 256) as u8,
            ((x * 19 + y * 17) % 256) as u8,
        ])
    })
    .save(&pattern_background)
    .unwrap();
    for (scale, padding, background, blurred) in [
        (1.25_f32, 25_u32, "slate", false),
        (2., 40, "slate", false),
        (1.25, 25, "none", false),
        (2., 40, "none", false),
        (1.25, 25, "alpha-gradient", false),
        (2., 40, "alpha-gradient", false),
        (1.25, 25, "alpha-image", false),
        (2., 40, "alpha-image", false),
        (1.25, 25, "pattern-image", false),
        (2., 40, "pattern-image", false),
        (1.25, 25, "pattern-image", true),
        (2., 40, "pattern-image", true),
        (1.25, 25, "slate", true),
        (2., 40, "slate", true),
    ] {
        editor
            .update(cx, |editor, _, cx| {
                match background {
                    "none" => editor.wallpaper.set_gradient(None),
                    "slate" => editor
                        .wallpaper
                        .set_gradient(crate::editor::wallpaper::preset("slate")),
                    "alpha-gradient" => editor.wallpaper.set_gradient(Some(
                        crate::editor::wallpaper::GradientOption {
                            id: "alpha-background".into(),
                            colors: vec!["#2060a080".into(), "#2060a080".into()],
                            angle: 0.,
                        },
                    )),
                    "alpha-image" => editor.wallpaper.set_background_image(Some(
                        alpha_background.to_string_lossy().into_owned(),
                    )),
                    "pattern-image" => editor.wallpaper.set_background_image(Some(
                        pattern_background.to_string_lossy().into_owned(),
                    )),
                    _ => unreachable!(),
                }
                editor.wallpaper.padding = 20.;
                editor.wallpaper.corners = 0.;
                editor.wallpaper.background_blur = if blurred { 30. } else { 0. };
                editor.wallpaper.shadow = 0.;
                cx.notify();
            })
            .unwrap();
        cx.update_window(window, |_, window, _| window.set_scale_factor(scale))
            .unwrap();
        settle(cx, window);
        cx.update(|cx| {
            editor
                .update(cx, |editor, _, cx| {
                    editor.zoom = 1. / scale;
                    cx.notify();
                })
                .unwrap();
        });
        cx.advance_clock(std::time::Duration::from_millis(32));
        settle(cx, window);
        let (bounds, saved) = cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            (
                editor.bounds.borrow().unwrap(),
                image::load_from_memory(&editor.export_png().unwrap())
                    .unwrap()
                    .to_rgba8(),
            )
        });
        assert_eq!(saved.dimensions(), (640 + 2 * padding, 360 + 2 * padding));
        if background == "pattern-image" {
            saved
                .save(scratch.join(format!("scaled-wallpaper-pattern-{scale}-{blurred}.png")))
                .unwrap();
        }
        if background != "slate" && background != "pattern-image" {
            assert_eq!(
                saved.get_pixel(0, 0).0[3],
                if background == "none" { 0 } else { 128 }
            );
        }
        let mut expected = saved.clone();
        if saved.pixels().any(|pixel| pixel.0[3] != 255) {
            expected = image::RgbaImage::from_pixel(saved.width(), saved.height(), stage_matte);
            image::imageops::overlay(&mut expected, &saved, 0, 0);
        }
        let screenshot = cx.capture_screenshot(window).unwrap();
        let left = (f32::from(bounds.left()) * scale).round() as u32 - padding;
        let top = (f32::from(bounds.top()) * scale).round() as u32 - padding;
        let preview =
            image::imageops::crop_imm(&screenshot, left, top, saved.width(), saved.height())
                .to_image();
        let significant = preview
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
        if significant > 0 {
            preview
                .save(scratch.join("scaled-wallpaper-preview.png"))
                .unwrap();
            expected
                .save(scratch.join("scaled-wallpaper-expected.png"))
                .unwrap();
        }
        assert_eq!(
            significant, 0,
            "wallpaper preview/export at {scale}x, background: {background}, blurred: {blurred}"
        );
    }
    for (scale, transparent, radius, shadow, padding_setting) in [
        (1.25_f32, true, 24., 0., 0.),
        (2., true, 24., 0., 0.),
        (1.25, true, 0., 50., 0.),
        (2., true, 24., 50., 0.),
        (1.25, false, 1., 0., 20.),
        (1.25, false, 24., 0., 20.),
        (1.25, true, 24., 0., 20.),
        (2., false, 200., 0., 20.),
        (2., false, 24., 0., 20.),
        (1.25, false, 24., 50., 20.),
        (1.25, true, 0., 50., 20.),
        (2., false, 0., 150., 20.),
        (2., true, 24., 50., 20.),
    ] {
        editor
            .update(cx, |editor, _, cx| {
                editor.wallpaper.set_gradient((!transparent).then(|| {
                    crate::editor::wallpaper::GradientOption {
                        id: "visual-solid".into(),
                        colors: vec!["#2468ac".into()],
                        angle: 0.,
                    }
                }));
                editor.wallpaper.padding = padding_setting;
                editor.wallpaper.corners = radius;
                editor.wallpaper.background_blur = 0.;
                editor.wallpaper.shadow = shadow;
                cx.notify();
            })
            .unwrap();
        cx.update_window(window, |_, window, _| window.set_scale_factor(scale))
            .unwrap();
        settle(cx, window);
        editor
            .update(cx, |editor, _, cx| {
                editor.zoom = 1. / scale;
                cx.notify();
            })
            .unwrap();
        settle(cx, window);
        if padding_setting == 0. && radius == 24. && shadow == 0. && scale == 1.25 {
            let previous = cx.update(|cx| {
                editor
                    .read(cx)
                    .unwrap()
                    .snapshot
                    .borrow()
                    .backdrop
                    .clone()
                    .unwrap()
            });
            cx.update(|cx| crate::theme::vars::update_theme(cx, other_mode, "default"));
            settle(cx, window);
            let (bounds, new_backdrop, other_matte) = cx.update(|cx| {
                let editor = editor.read(cx).unwrap();
                let theme = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
                (
                    editor.bounds.borrow().unwrap(),
                    editor.snapshot.borrow().backdrop.clone().unwrap(),
                    [
                        (theme.r * 255.).round() as u8,
                        (theme.g * 255.).round() as u8,
                        (theme.b * 255.).round() as u8,
                    ],
                )
            });
            assert_ne!(
                previous.id, new_backdrop.id,
                "theme change must replace the transparent backdrop"
            );
            let screenshot = cx.capture_screenshot(window).unwrap();
            let x = (f32::from(bounds.left()) * scale).round() as u32;
            let y = (f32::from(bounds.top()) * scale).round() as u32;
            assert!(
                screenshot.get_pixel(x, y).0[..3]
                    .iter()
                    .zip(other_matte)
                    .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                "transparent corner must use the new theme background"
            );
            #[cfg(windows)]
            cx.update_window(window, |_, window, _| {
                assert!(
                    !window.has_image_atlas_entry(&previous),
                    "the old theme backdrop must leave the GPU atlas"
                );
            })
            .unwrap();
            cx.update(|cx| crate::theme::vars::update_theme(cx, original_mode, "default"));
            settle(cx, window);
        }
        let (bounds, saved) = cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            (
                editor.bounds.borrow().unwrap(),
                image::load_from_memory(&editor.export_png().unwrap())
                    .unwrap()
                    .to_rgba8(),
            )
        });
        let screenshot = cx.capture_screenshot(window).unwrap();
        let left = (f32::from(bounds.left()) * scale).round() as u32;
        let top = (f32::from(bounds.top()) * scale).round() as u32;
        let padding = (padding_setting as f32 * scale).round() as u32;
        let mut expected = saved.clone();
        if transparent {
            expected = image::RgbaImage::from_pixel(saved.width(), saved.height(), stage_matte);
            image::imageops::overlay(&mut expected, &saved, 0, 0);
        }
        let mut worst = 0;
        let mut edge_outliers = 0;
        let mismatched = (0..expected.height())
            .flat_map(|y| (0..expected.width()).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let difference = screenshot
                    .get_pixel(left - padding + x, top - padding + y)
                    .0
                    .iter()
                    .zip(expected.get_pixel(x, y).0)
                    .map(|(actual, expected)| actual.abs_diff(expected))
                    .max()
                    .unwrap_or(0);
                worst = worst.max(difference);
                if difference > 2 && transparent && radius > 0. && shadow > 0. {
                    let radius = (radius * f64::from(scale)).min(180.);
                    let x = f64::from(x) - f64::from(padding) + 0.5;
                    let y = f64::from(y) - f64::from(padding) + 0.5;
                    let dx = x - x.clamp(radius, 640. - radius);
                    let dy = y - y.clamp(radius, 360. - radius);
                    if (dx.hypot(dy) - radius).abs() <= 1.5 {
                        edge_outliers += 1;
                    }
                }
                difference > 2
            })
            .count();
        if mismatched > 0 {
            image::imageops::crop_imm(
                &screenshot,
                left - padding,
                top - padding,
                expected.width(),
                expected.height(),
            )
            .to_image()
            .save(scratch.join("rounded-preview.png"))
            .unwrap();
            expected.save(scratch.join("rounded-export.png")).unwrap();
        }
        assert!(
            mismatched == edge_outliers && edge_outliers <= 1 && worst <= 3,
            "rounded preview differs from saved pixels at {scale}x, transparent {transparent}, radius {radius}, shadow {shadow}, padding {padding_setting}: {mismatched} pixels, worst difference {worst}"
        );
    }
    editor
        .update(cx, |editor, _, cx| {
            editor
                .history
                .push(vec![crate::editor::annotations::Annotation::Rectangle {
                    id: "rounded-edge".into(),
                    x: 0.,
                    y: 330.,
                    width: 40.,
                    height: 30.,
                    stroke: "#00ff00".into(),
                    stroke_width: 1.,
                    fill: Some("#00ff00".into()),
                }]);
            editor.tool = crate::ui::colors::Tool::Select;
            cx.notify();
        })
        .unwrap();
    settle(cx, window);
    let (bounds, saved) = cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        (
            editor.bounds.borrow().unwrap(),
            image::load_from_memory(&editor.export_png().unwrap())
                .unwrap()
                .to_rgba8(),
        )
    });
    let mut expected = image::RgbaImage::from_pixel(saved.width(), saved.height(), stage_matte);
    image::imageops::overlay(&mut expected, &saved, 0, 0);
    let screenshot = cx.capture_screenshot(window).unwrap();
    let left = (f32::from(bounds.left()) * 2.).round() as u32;
    let top = (f32::from(bounds.top()) * 2.).round() as u32;
    for y in 348..360 {
        for x in 0..12 {
            assert!(
                screenshot
                    .get_pixel(left + x, top + y)
                    .0
                    .iter()
                    .zip(expected.get_pixel(40 + x, 40 + y).0)
                    .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                "rounded annotation differs at {x},{y}"
            );
        }
    }
    super::super::click(
        cx,
        window,
        f32::from(bounds.left()) + 10.,
        f32::from(bounds.top()) + 172.5,
    );
    settle(cx, window);
    cx.update(|cx| {
        assert_eq!(
            editor.read(cx).unwrap().snapshot.borrow().selected,
            ["rounded-edge"]
        );
    });
    let selected = cx.capture_screenshot(window).unwrap();
    let foreground =
        cx.update(|cx| gpui::Rgba::from(crate::theme::vars::active_theme(cx).primary_foreground));
    for (x, y) in [(-2, -6), (2, -6), (-2, 2), (2, 2)] {
        assert!(
            selected
                .get_pixel((left as i32 + x) as u32, (top as i32 + 360 + y) as u32)
                .0[..3]
                .iter()
                .zip([foreground.r, foreground.g, foreground.b])
                .all(|(actual, expected)| (f32::from(*actual) - expected * 255.).abs() <= 2.),
            "the rounded selection handle must remain visible at {x},{y}"
        );
    }
    editor
        .update(cx, |editor, _, cx| {
            editor.history.push(Vec::new());
            editor.tool = crate::ui::colors::Tool::Crop;
            cx.notify();
        })
        .unwrap();
    settle(cx, window);
    let start = bounds.origin + point(px(50.), px(50.));
    let end = bounds.origin + point(px(150.), px(110.));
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
    settle(cx, window);
    let cropped = cx.capture_screenshot(window).unwrap();
    for (actual, original) in cropped.get_pixel(left, top).0[..3]
        .iter()
        .zip(screenshot.get_pixel(left, top).0[..3].iter())
    {
        assert!(
            actual.abs_diff(*original / 2) <= 1,
            "crop must dim the rounded cutout"
        );
    }
    editor
        .update(cx, |editor, _, cx| editor.cancel_crop(cx))
        .unwrap();
    let start = bounds.origin + point(px(0.5), px(0.5));
    let end = bounds.origin + point(px(35.), px(25.));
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
    settle(cx, window);
    cx.update(|cx| {
        assert_eq!(
            editor.read(cx).unwrap().snapshot.borrow().crop,
            Some((1., 1., 69., 49.))
        );
    });
    let cropped = cx.capture_screenshot(window).unwrap();
    let crop_handle_fill = gpui::Rgba::from(crate::ui::colors::white(1.0));
    for (x, y) in [(-2, -2), (2, -2), (-2, 2), (2, 2)] {
        assert!(
            cropped
                .get_pixel((left as i32 + x) as u32, (top as i32 + y) as u32)
                .0[..3]
                .iter()
                .zip([crop_handle_fill.r, crop_handle_fill.g, crop_handle_fill.b])
                .all(|(actual, expected)| (f32::from(*actual) - expected * 255.).abs() <= 2.),
            "the rounded crop handle must remain visible at {x},{y}"
        );
    }
    editor
        .update(cx, |editor, _, cx| editor.cancel_crop(cx))
        .unwrap();
    for (scale, style, content) in [
        (1.25_f32, "windows-dark", [18_u8, 18, 18]),
        (2., "windows-dark", [18, 18, 18]),
        (1.25, "windows-light", [255, 255, 255]),
        (2., "windows-light", [255, 255, 255]),
        (1.25, "macos-dark", [28, 28, 30]),
        (2., "macos-dark", [28, 28, 30]),
        (1.25, "macos-light", [255, 255, 255]),
        (2., "macos-light", [255, 255, 255]),
    ] {
        for shadow in [0., 50.] {
            #[cfg(windows)]
            let old_edges = cx.update(|cx| {
                editor
                    .read(cx)
                    .unwrap()
                    .snapshot
                    .borrow()
                    .preview_edges
                    .iter()
                    .map(|edge| edge.image.clone())
                    .collect::<Vec<_>>()
            });
            #[cfg(windows)]
            if !old_edges.is_empty() {
                cx.update_window(window, |_, window, _| {
                    assert!(
                        old_edges
                            .iter()
                            .any(|image| window.has_image_atlas_entry(image)),
                        "the previous frame edges must have been painted"
                    );
                })
                .unwrap();
            }
            editor
                .update(cx, |editor, _, cx| {
                    editor
                        .wallpaper
                        .set_gradient(Some(crate::editor::wallpaper::GradientOption {
                            id: "visual-solid".into(),
                            colors: vec!["#2468ac".into()],
                            angle: 0.,
                        }));
                    editor.wallpaper.padding = 20.;
                    editor.wallpaper.corners = 0.;
                    editor.wallpaper.background_blur = 0.;
                    editor.wallpaper.window_frame.style = style.into();
                    editor.wallpaper.shadow = shadow;
                    cx.notify();
                })
                .unwrap();
            cx.update_window(window, |_, window, _| window.set_scale_factor(scale))
                .unwrap();
            settle(cx, window);
            editor
                .update(cx, |editor, _, cx| {
                    editor.zoom = 1. / scale;
                    cx.notify();
                })
                .unwrap();
            cx.advance_clock(std::time::Duration::from_millis(32));
            settle(cx, window);
            #[cfg(windows)]
            cx.update_window(window, |_, window, _| {
                for image in &old_edges {
                    assert!(
                        !window.has_image_atlas_entry(image),
                        "replaced frame edges must leave the GPU atlas"
                    );
                }
            })
            .unwrap();
            let (bounds, saved) = cx.update(|cx| {
                let editor = editor.read(cx).unwrap();
                (
                    editor.bounds.borrow().unwrap(),
                    image::load_from_memory(&editor.export_png().unwrap())
                        .unwrap()
                        .to_rgba8(),
                )
            });
            let padding = (20. * scale).round() as u32;
            let title = (28. * scale).round() as u32;
            let screenshot = cx.capture_screenshot(window).unwrap();
            let left = (f32::from(bounds.left()) * scale).round() as u32;
            let top = (f32::from(bounds.top()) * scale).round() as u32;
            let expected = saved.get_pixel(padding + 250, padding + title + 130);
            let background = if shadow > 0. { content } else { [36, 104, 172] };
            for (actual, (foreground, background)) in expected.0[..3]
                .iter()
                .zip([240_u8, 80, 64].into_iter().zip(background))
            {
                let blended = (u16::from(foreground) * 128 + u16::from(background) * 127) / 255;
                assert!(actual.abs_diff(blended as u8) <= 2);
            }
            let significant = (120..180)
                .flat_map(|y| (240..320).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    screenshot
                        .get_pixel(left + x, top + y)
                        .0
                        .iter()
                        .zip(saved.get_pixel(padding + x, padding + title + y).0)
                        .any(|(actual, expected)| actual.abs_diff(expected) > 2)
                })
                .count();
            assert_eq!(
                significant, 0,
                "transparent framed preview at {scale}x, {style}, shadow {shadow}: preview {:?}, saved {:?}",
                screenshot.get_pixel(left + 250, top + 130),
                saved.get_pixel(padding + 250, padding + title + 130)
            );
            let mismatched = (0..360)
                .flat_map(|y| (0..640).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    screenshot
                        .get_pixel(left + x, top + y)
                        .0
                        .iter()
                        .zip(saved.get_pixel(padding + x, padding + title + y).0)
                        .any(|(actual, expected)| actual.abs_diff(expected) > 2)
                })
                .count();
            if mismatched > 0 {
                image::imageops::crop_imm(&screenshot, left, top, 640, 360)
                    .to_image()
                    .save(scratch.join("framed-preview.png"))
                    .unwrap();
                image::imageops::crop_imm(&saved, padding, padding + title, 640, 360)
                    .to_image()
                    .save(scratch.join("framed-export.png"))
                    .unwrap();
            }
            assert_eq!(
                mismatched, 0,
                "framed preview differs from saved pixels at {scale}x, {style}, shadow {shadow}"
            );
        }
    }
    editor
        .update(cx, |editor, _, cx| {
            editor.history.push(
                [("left", 0.), ("right", 600.)]
                    .into_iter()
                    .map(
                        |(id, x)| crate::editor::annotations::Annotation::Rectangle {
                            id: id.into(),
                            x,
                            y: 330.,
                            width: 40.,
                            height: 30.,
                            stroke: "#00ff00".into(),
                            stroke_width: 1.,
                            fill: Some("#00ff00".into()),
                        },
                    )
                    .collect(),
            );
            cx.notify();
        })
        .unwrap();
    for (scale, style) in [(1.25_f32, "macos-light"), (2., "windows-dark")] {
        editor
            .update(cx, |editor, _, cx| {
                editor.wallpaper.window_frame.style = style.into();
                editor.wallpaper.shadow = 0.;
                cx.notify();
            })
            .unwrap();
        cx.update_window(window, |_, window, _| window.set_scale_factor(scale))
            .unwrap();
        settle(cx, window);
        editor
            .update(cx, |editor, _, cx| {
                editor.zoom = 1. / scale;
                cx.notify();
            })
            .unwrap();
        settle(cx, window);
        let (bounds, saved) = cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            (
                editor.bounds.borrow().unwrap(),
                image::load_from_memory(&editor.export_png().unwrap())
                    .unwrap()
                    .to_rgba8(),
            )
        });
        let padding = (20. * scale).round() as u32;
        let title = (28. * scale).round() as u32;
        let screenshot = cx.capture_screenshot(window).unwrap();
        let left = (f32::from(bounds.left()) * scale).round() as u32;
        let top = (f32::from(bounds.top()) * scale).round() as u32;
        for y in 348..360 {
            for x in (0..12).chain(628..640) {
                assert!(
                    screenshot
                        .get_pixel(left + x, top + y)
                        .0
                        .iter()
                        .zip(saved.get_pixel(padding + x, padding + title + y).0)
                        .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                    "framed annotation differs at {x},{y}, {scale}x, {style}"
                );
            }
        }
    }
    editor
        .update(cx, |editor, _, cx| {
            editor.tool = crate::ui::colors::Tool::Select;
            cx.notify();
        })
        .unwrap();
    let bounds = cx.update(|cx| editor.read(cx).unwrap().bounds.borrow().unwrap());
    super::super::click(
        cx,
        window,
        f32::from(bounds.left()) + 20. * 0.5,
        f32::from(bounds.top()) + 345. * 0.5,
    );
    settle(cx, window);
    cx.update(|cx| {
        assert_eq!(
            editor.read(cx).unwrap().snapshot.borrow().selected,
            ["left"]
        );
    });
    let selected = cx.capture_screenshot(window).unwrap();
    let left = (f32::from(bounds.left()) * 2.).round() as u32;
    let top = (f32::from(bounds.top()) * 2.).round() as u32;
    let foreground =
        cx.update(|cx| gpui::Rgba::from(crate::theme::vars::active_theme(cx).primary_foreground));
    for (x, y) in [(-2, -6), (2, -6), (-2, 2), (2, 2)] {
        assert!(
            selected
                .get_pixel((left as i32 + x) as u32, (top as i32 + 360 + y) as u32)
                .0[..3]
                .iter()
                .zip([foreground.r, foreground.g, foreground.b])
                .all(|(actual, expected)| (f32::from(*actual) - expected * 255.).abs() <= 2.),
            "the selected bottom-left handle must remain visible at {x},{y}"
        );
    }
    let start = bounds.origin + point(px(40. * 0.5), px(330. * 0.5));
    let end = bounds.origin + point(px(50. * 0.5), px(320. * 0.5));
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
    settle(cx, window);
    cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        assert_eq!(
            editor.history.current()[0].bounds(),
            (0., 320., 50., 360.),
            "the framed annotation handle must resize the shape"
        );
    });
    let start = bounds.origin + point(px(-1.), px(180.5));
    let end = bounds.origin + point(px(5.), px(175.5));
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
    settle(cx, window);
    cx.update(|cx| {
        assert_eq!(
            editor.read(cx).unwrap().history.current()[0].bounds(),
            (10., 320., 50., 350.),
            "the part of the handle outside the image must resize the shape"
        );
    });
    editor
        .update(cx, |editor, _, cx| {
            editor.history.push(Vec::new());
            editor.tool = crate::ui::colors::Tool::Crop;
            cx.notify();
        })
        .unwrap();
    let start = bounds.origin + point(px(0.5), px(0.5));
    let end = bounds.origin + point(px(35.), px(25.));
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
    settle(cx, window);
    cx.update(|cx| {
        assert_eq!(
            editor.read(cx).unwrap().snapshot.borrow().crop,
            Some((1., 1., 69., 49.)),
            "the framed crop must track the pointer"
        );
    });
    let cropped = cx.capture_screenshot(window).unwrap();
    let crop_handle_fill = gpui::Rgba::from(crate::ui::colors::white(1.0));
    for (x, y) in [(-2, -2), (2, -2), (-2, 2), (2, 2)] {
        assert!(
            cropped
                .get_pixel((left as i32 + x) as u32, (top as i32 + y) as u32)
                .0[..3]
                .iter()
                .zip([crop_handle_fill.r, crop_handle_fill.g, crop_handle_fill.b])
                .all(|(actual, expected)| (f32::from(*actual) - expected * 255.).abs() <= 2.),
            "the crop handle must remain visible at {x},{y}"
        );
    }
    let transparent_wallpaper = scratch.join("transparent-wallpaper.png");
    image::RgbaImage::from_fn(32, 32, |x, y| {
        image::Rgba([100, 150, 200, [0, 128, 255][((x / 8 + y / 8) % 3) as usize]])
    })
    .save(&transparent_wallpaper)
    .unwrap();
    editor
        .update(cx, |editor, _, cx| {
            editor.cancel_crop(cx);
            editor
                .wallpaper
                .set_background_image(Some(transparent_wallpaper.to_string_lossy().into_owned()));
            editor.wallpaper.padding = 20.;
            cx.notify();
        })
        .unwrap();
    let original_mode = cx.update(|cx| crate::theme::vars::active_mode(cx));
    for mode in [
        crate::theme::presets::ThemeMode::Light,
        crate::theme::presets::ThemeMode::Dark,
    ] {
        cx.update(|cx| crate::theme::vars::update_theme(cx, mode, "default"));
        for (scale, style, shadow, blur) in [
            (1.25_f32, "windows-dark", 0., 0.),
            (2., "macos-light", 50., 0.),
            (1.25, "macos-light", 0., 30.),
            (2., "windows-dark", 50., 30.),
            (1.25, "none", 0., 0.),
            (1.25, "none", 50., 0.),
            (2., "none", 50., 30.),
            (2., "none", 0., 30.),
        ] {
            editor
                .update(cx, |editor, _, cx| {
                    editor.wallpaper.window_frame.style = style.into();
                    editor.wallpaper.corners = if style == "none" { 24. } else { 0. };
                    editor.wallpaper.shadow = shadow;
                    editor.wallpaper.background_blur = blur;
                    cx.notify();
                })
                .unwrap();
            cx.update_window(window, |_, window, _| window.set_scale_factor(scale))
                .unwrap();
            settle(cx, window);
            editor
                .update(cx, |editor, _, cx| {
                    editor.zoom = 1. / scale;
                    cx.notify();
                })
                .unwrap();
            settle(cx, window);
            let (bounds, saved, background) = cx.update(|cx| {
                let editor = editor.read(cx).unwrap();
                let background = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
                (
                    editor.bounds.borrow().unwrap(),
                    image::load_from_memory(&editor.export_png().unwrap())
                        .unwrap()
                        .to_rgba8(),
                    image::Rgba([
                        (background.r * 255.).round() as u8,
                        (background.g * 255.).round() as u8,
                        (background.b * 255.).round() as u8,
                        255,
                    ]),
                )
            });
            let mut expected =
                image::RgbaImage::from_pixel(saved.width(), saved.height(), background);
            image::imageops::overlay(&mut expected, &saved, 0, 0);
            let screenshot = cx.capture_screenshot(window).unwrap();
            let left = (f32::from(bounds.left()) * scale).round() as u32;
            let top = (f32::from(bounds.top()) * scale).round() as u32;
            let padding = (20. * scale).round() as u32;
            let title = if style == "none" {
                0
            } else {
                (28. * scale).round() as u32
            };
            let mismatched = (0..360)
                .flat_map(|y| (0..640).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    screenshot
                        .get_pixel(left + x, top + y)
                        .0
                        .iter()
                        .zip(expected.get_pixel(padding + x, padding + title + y).0)
                        .any(|(actual, expected)| {
                            actual.abs_diff(expected)
                                > if style != "none" && (!(20..620).contains(&x) || y >= 340) {
                                    2
                                } else {
                                    3
                                }
                        })
                })
                .count();
            if mismatched > 0 {
                image::imageops::crop_imm(&screenshot, left, top, 640, 360)
                    .to_image()
                    .save(scratch.join("transparent-custom-preview.png"))
                    .unwrap();
                image::imageops::crop_imm(&expected, padding, padding + title, 640, 360)
                    .to_image()
                    .save(scratch.join("transparent-custom-expected.png"))
                    .unwrap();
            }
            assert_eq!(
                mismatched, 0,
                "transparent custom framed wallpaper differs at {scale}x, {style}, shadow {shadow}, blur {blur}, {mode:?}"
            );
            if style == "none" && shadow > 0. {
                let mismatched = (0..expected.height())
                    .flat_map(|y| (0..expected.width()).map(move |x| (x, y)))
                    .filter(|&(x, y)| {
                        screenshot
                            .get_pixel(left - padding + x, top - padding + y)
                            .0
                            .iter()
                            .zip(expected.get_pixel(x, y).0)
                            .any(|(actual, expected)| actual.abs_diff(expected) > 3)
                    })
                    .count();
                assert_eq!(
                    mismatched, 0,
                    "transparent custom shadow differs at {scale}x, blur {blur}, {mode:?}"
                );
            }
        }
    }
    cx.update(|cx| crate::theme::vars::update_theme(cx, original_mode, "default"));
    editor
        .update(cx, |editor, _, cx| {
            editor.wallpaper.set_gradient(None);
            editor.wallpaper.padding = 20.;
            editor.wallpaper.shadow = 0.;
            editor.wallpaper.corners = 0.;
            editor.wallpaper.window_frame.style = "macos-light".into();
            cx.notify();
        })
        .unwrap();
    cx.update_window(window, |_, window, _| window.set_scale_factor(1.25))
        .unwrap();
    settle(cx, window);
    editor
        .update(cx, |editor, _, cx| {
            editor.zoom = 1. / 1.25;
            cx.notify();
        })
        .unwrap();
    cx.advance_clock(std::time::Duration::from_millis(32));
    settle(cx, window);
    let (bounds, saved) = cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        (
            editor.bounds.borrow().unwrap(),
            image::load_from_memory(&editor.export_png().unwrap())
                .unwrap()
                .to_rgba8(),
        )
    });
    let screenshot = cx.capture_screenshot(window).unwrap();
    let left = (f32::from(bounds.left()) * 1.25).round() as u32;
    let top = (f32::from(bounds.top()) * 1.25).round() as u32;
    let mut expected = image::RgbaImage::from_pixel(saved.width(), saved.height(), stage_matte);
    image::imageops::overlay(&mut expected, &saved, 0, 0);
    for y in 0..360 {
        for x in 0..640 {
            assert!(
                screenshot
                    .get_pixel(left + x, top + y)
                    .0
                    .iter()
                    .zip(expected.get_pixel(25 + x, 25 + 35 + y).0)
                    .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                "transparent framed preview differs at {x},{y}"
            );
        }
    }
    for y in 120..180 {
        for x in 240..320 {
            let pixel = saved.get_pixel(25 + x, 25 + 35 + y).0;
            assert_eq!(pixel[3], 128);
            for (actual, (foreground, background)) in screenshot.get_pixel(left + x, top + y).0[..3]
                .iter()
                .zip(pixel[..3].iter().zip(stage_matte.0[..3].iter().copied()))
            {
                let blended = (u16::from(*foreground) * 128 + u16::from(background) * 127) / 255;
                assert!(actual.abs_diff(blended as u8) <= 2);
            }
        }
    }
    for scale in [1.25_f32, 2.] {
        editor
            .update(cx, |editor, _, cx| {
                editor.wallpaper.padding = 0.;
                editor.wallpaper.window_frame.style = "windows-dark".into();
                cx.notify();
            })
            .unwrap();
        cx.update_window(window, |_, window, _| window.set_scale_factor(scale))
            .unwrap();
        settle(cx, window);
        editor
            .update(cx, |editor, _, cx| {
                editor.zoom = 1. / scale;
                cx.notify();
            })
            .unwrap();
        cx.advance_clock(std::time::Duration::from_millis(32));
        settle(cx, window);
        let (bounds, saved) = cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            (
                editor.bounds.borrow().unwrap(),
                image::load_from_memory(&editor.export_png().unwrap())
                    .unwrap()
                    .to_rgba8(),
            )
        });
        let title = (28. * scale).round() as u32;
        assert_eq!(saved.dimensions(), (640, 360 + title));
        let screenshot = cx.capture_screenshot(window).unwrap();
        let left = (f32::from(bounds.left()) * scale).round() as u32;
        let top = (f32::from(bounds.top()) * scale).round() as u32;
        assert_eq!(saved.get_pixel(320, 10).0, [32, 32, 32, 255]);
        assert_eq!(
            screenshot.get_pixel(left + 320, top - title + 10),
            saved.get_pixel(320, 10)
        );
        let mut expected = image::RgbaImage::from_pixel(saved.width(), saved.height(), stage_matte);
        image::imageops::overlay(&mut expected, &saved, 0, 0);
        for y in 0..360 {
            for x in 0..640 {
                assert!(
                    screenshot
                        .get_pixel(left + x, top + y)
                        .0
                        .iter()
                        .zip(expected.get_pixel(x, title + y).0)
                        .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                    "frame-only preview differs at {x},{y}, {scale}x"
                );
            }
        }
        for y in 120..180 {
            for x in 240..320 {
                let pixel = saved.get_pixel(x, title + y).0;
                assert_eq!(pixel[3], 128);
                for (actual, (foreground, background)) in screenshot.get_pixel(left + x, top + y).0
                    [..3]
                    .iter()
                    .zip(pixel[..3].iter().zip(stage_matte.0[..3].iter().copied()))
                {
                    let blended =
                        (u16::from(*foreground) * 128 + u16::from(background) * 127) / 255;
                    assert!(actual.abs_diff(blended as u8) <= 2);
                }
            }
        }
    }
    let side = scratch.join("wallpaper-layer-side.png");
    let vertical = scratch.join("wallpaper-layer-vertical.png");
    for (path, width, height) in [(&side, 120, 360), (&vertical, 640, 90)] {
        image::RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([
                40,
                190,
                80,
                if (x / 30 + y / 30) % 3 == 0 { 128 } else { 255 },
            ])
        })
        .save(path)
        .unwrap();
    }
    let inset_side = scratch.join("wallpaper-layer-inset-side.png");
    image::RgbaImage::from_fn(120, 360, |x, y| {
        if y == 0 || (x == 0 && (30..60).contains(&y)) {
            image::Rgba([240, 20, 40, 0])
        } else if (20..100).contains(&x)
            && ((105..155).contains(&y) || (275..325).contains(&y))
            && (x + y) % 2 == 0
        {
            image::Rgba([200, 20, 120, 255])
        } else {
            image::Rgba([40, 190, 80, 255])
        }
    })
    .save(&inset_side)
    .unwrap();
    for (name, scale, shadow, corners, spacing, background, aspect) in [
        ("plain125", 1.25_f32, 0., 0., 0., "none", "auto"),
        ("plain200", 2., 0., 0., 0., "none", "auto"),
        ("zero125", 1.25_f32, 50., 24., 0., "none", "auto"),
        ("zero200", 2., 50., 24., 0., "none", "auto"),
        ("inset125", 1.25_f32, 0., 0., 0., "none", "auto"),
        ("inset200", 2., 0., 0., 0., "none", "auto"),
        ("right", 1.25_f32, 50., 24., 10., "solid", "auto"),
        ("left", 2., 50., 24., 0., "solid", "auto"),
        ("top", 1.25, 0., 24., 0., "none", "auto"),
        ("bottom", 2., 50., 0., 10., "solid", "auto"),
        ("wide", 1.25, 50., 24., 10., "solid", "21:9"),
        ("tall", 1.25, 50., 24., 10., "solid", "4:3"),
        ("stacked", 1.25, 50., 24., 0., "alpha", "auto"),
    ] {
        let edges = match name {
            "plain125" | "plain200" | "zero125" | "zero200" | "inset125" | "inset200" | "right"
            | "wide" | "tall" => {
                vec![crate::editor::layers::Edge::Right]
            }
            "left" => vec![crate::editor::layers::Edge::Left],
            "top" => vec![crate::editor::layers::Edge::Top],
            "bottom" => vec![crate::editor::layers::Edge::Bottom],
            _ => vec![
                crate::editor::layers::Edge::Left,
                crate::editor::layers::Edge::Right,
                crate::editor::layers::Edge::Top,
                crate::editor::layers::Edge::Bottom,
                crate::editor::layers::Edge::Right,
            ],
        };
        #[cfg(windows)]
        let old_images = cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            let snapshot = editor.snapshot.borrow();
            snapshot
                .preview_edges
                .iter()
                .map(|edge| edge.image.clone())
                .chain(snapshot.backdrop.iter().cloned())
                .collect::<Vec<_>>()
        });
        #[cfg(windows)]
        if !old_images.is_empty() {
            cx.update_window(window, |_, window, _| {
                assert!(
                    old_images
                        .iter()
                        .any(|image| window.has_image_atlas_entry(image)),
                    "the previous layered images must have been painted"
                );
            })
            .unwrap();
        }
        editor
            .update(cx, |editor, _, cx| {
                editor.history.push(Vec::new());
                editor.clear_layers(cx);
                if background == "alpha" {
                    editor.wallpaper.set_background_image(Some(
                        transparent_wallpaper.to_string_lossy().into_owned(),
                    ));
                } else {
                    editor
                        .wallpaper
                        .set_gradient((background == "solid").then(|| {
                            crate::editor::wallpaper::GradientOption {
                                id: "visual-solid".into(),
                                colors: vec!["#2468ac".into()],
                                angle: 0.,
                            }
                        }));
                }
                editor.wallpaper.window_frame.style = "none".into();
                editor.wallpaper.padding = if name.starts_with("zero")
                    || name.starts_with("plain")
                    || name.starts_with("inset")
                {
                    0.
                } else {
                    20.
                };
                editor.wallpaper.inset = if name.starts_with("inset") { 6. } else { 0. };
                editor.wallpaper.spacing = spacing;
                editor.wallpaper.corners = corners;
                editor.wallpaper.shadow = shadow;
                editor.wallpaper.aspect_ratio = aspect.into();
                editor.wallpaper.background_blur = if background == "alpha" { 30. } else { 0. };
                if name.starts_with("inset") {
                    editor.history.push(vec![
                        crate::editor::annotations::Annotation::Redact {
                            id: "inset-redact-blackout".into(),
                            x: 40.,
                            y: 40.,
                            width: 100.,
                            height: 60.,
                            style: "blackout".into(),
                            intensity: 2.,
                        },
                        crate::editor::annotations::Annotation::Redact {
                            id: "inset-redact-blur".into(),
                            x: 200.,
                            y: 40.,
                            width: 100.,
                            height: 60.,
                            style: "blur".into(),
                            intensity: 2.,
                        },
                        crate::editor::annotations::Annotation::Redact {
                            id: "inset-redact-pixelate".into(),
                            x: 360.,
                            y: 40.,
                            width: 100.,
                            height: 60.,
                            style: "pixelate".into(),
                            intensity: 2.,
                        },
                        crate::editor::annotations::Annotation::Redact {
                            id: "inset-edge-blackout".into(),
                            x: 630.,
                            y: 20.,
                            width: 100.,
                            height: 50.,
                            style: "blackout".into(),
                            intensity: 2.,
                        },
                        crate::editor::annotations::Annotation::Redact {
                            id: "inset-edge-blur".into(),
                            x: 630.,
                            y: 105.,
                            width: 100.,
                            height: 50.,
                            style: "blur".into(),
                            intensity: 2.,
                        },
                        crate::editor::annotations::Annotation::Redact {
                            id: "inset-edge-pixelate".into(),
                            x: 630.,
                            y: 275.,
                            width: 100.,
                            height: 50.,
                            style: "pixelate".into(),
                            intensity: 2.,
                        },
                        crate::editor::annotations::Annotation::Rectangle {
                            id: "inset-layer-annotation".into(),
                            x: 280.,
                            y: 160.,
                            width: 100.,
                            height: 60.,
                            stroke: "#ff00ff".into(),
                            stroke_width: 1.,
                            fill: Some("#ff00ff".into()),
                        },
                        crate::editor::annotations::Annotation::Rectangle {
                            id: "inset-thick-rectangle".into(),
                            x: 40.,
                            y: 160.,
                            width: 100.,
                            height: 60.,
                            stroke: "#00ff00".into(),
                            stroke_width: 12.,
                            fill: Some("#ff00ff".into()),
                        },
                        crate::editor::annotations::Annotation::Rectangle {
                            id: "inset-layer-edge-annotation".into(),
                            x: 630.,
                            y: 200.,
                            width: 100.,
                            height: 30.,
                            stroke: "#ff00ff".into(),
                            stroke_width: 1.,
                            fill: Some("#ff00ff".into()),
                        },
                        crate::editor::annotations::Annotation::Highlight {
                            id: "inset-rectangle-overlap".into(),
                            points: vec![295., 158., 315., 158.],
                            fill: "#00ffff".into(),
                            opacity: 1.,
                            stroke_width: 8.,
                        },
                        crate::editor::annotations::Annotation::Highlight {
                            id: "inset-thick-rectangle-overlap".into(),
                            points: vec![65., 152., 85., 152.],
                            fill: "#00ffff".into(),
                            opacity: 1.,
                            stroke_width: 8.,
                        },
                        crate::editor::annotations::Annotation::Highlight {
                            id: "inset-layer-highlight".into(),
                            points: vec![60., 280., 180., 280.],
                            fill: "#ffff00".into(),
                            opacity: 0.5,
                            stroke_width: 20.,
                        },
                        crate::editor::annotations::Annotation::Highlight {
                            id: "inset-layer-later-highlight".into(),
                            points: vec![90., 269., 110., 269.],
                            fill: "#00ffff".into(),
                            opacity: 0.5,
                            stroke_width: 8.,
                        },
                    ]);
                }
                for edge in edges {
                    let (path, width, height) = match edge {
                        crate::editor::layers::Edge::Left | crate::editor::layers::Edge::Right => (
                            if name.starts_with("inset") {
                                &inset_side
                            } else {
                                &side
                            },
                            120.,
                            360.,
                        ),
                        _ => (&vertical, 640., 90.),
                    };
                    editor.push_image_layer(
                        path.to_string_lossy().into_owned(),
                        width,
                        height,
                        edge,
                        cx,
                    );
                }
                cx.notify();
            })
            .unwrap();
        cx.update_window(window, |_, window, _| window.set_scale_factor(scale))
            .unwrap();
        settle(cx, window);
        editor
            .update(cx, |editor, _, cx| {
                editor.zoom = 1. / scale;
                cx.notify();
            })
            .unwrap();
        settle(cx, window);
        #[cfg(windows)]
        cx.update_window(window, |_, window, _| {
            for image in &old_images {
                assert!(
                    !window.has_image_atlas_entry(image),
                    "replaced layered images must leave the GPU atlas"
                );
            }
        })
        .unwrap();
        let (bounds, saved, offset_x, offset_y, matte, rectangles, layer_inset) = cx.update(|cx| {
            let editor = editor.read(cx).unwrap();
            let wallpaper = editor.wallpaper.for_scale(f64::from(scale));
            let layer_inset = wallpaper.layer_inset(true);
            let group = crate::editor::layers::compute_with_inset(
                640.,
                360.,
                &editor.snapshot.borrow().layers,
                wallpaper.spacing,
                layer_inset,
            );
            let (_, (x, y, _, _)) = crate::editor::wallpaper::layout(
                &wallpaper,
                group.width,
                group.height,
                f64::from(scale),
                true,
            );
            let matte = stage_matte;
            let rectangles = std::iter::once(group.primary)
                .chain(group.layers.iter().map(|(_, rect)| *rect))
                .map(|rect| {
                    (
                        x.round() + rect.x,
                        y.round() + rect.y,
                        rect.width,
                        rect.height,
                    )
                })
                .collect::<Vec<_>>();
            (
                editor.bounds.borrow().unwrap(),
                image::load_from_memory(&editor.export_png().unwrap())
                    .unwrap()
                    .to_rgba8(),
                (x.round() + group.primary.x + layer_inset).round() as u32,
                (y.round() + group.primary.y + layer_inset).round() as u32,
                matte,
                rectangles,
                layer_inset,
            )
        });
        if name.starts_with("inset") {
            let original = editor
                .update(cx, |editor, _, _| {
                    let annotations = editor.history.current().to_vec();
                    editor.history.replace_current(
                        annotations
                            .iter()
                            .filter(|annotation| {
                                !matches!(
                                    annotation.id(),
                                    "inset-edge-blackout"
                                        | "inset-edge-blur"
                                        | "inset-edge-pixelate"
                                )
                            })
                            .cloned()
                            .collect(),
                    );
                    let png = editor.export_png().unwrap();
                    editor.history.replace_current(annotations);
                    image::load_from_memory(&png).unwrap().to_rgba8()
                })
                .unwrap();
            original
                .save(scratch.join(format!("layered-{name}-unredacted.png")))
                .unwrap();
            for y in 20..70 {
                for x in 630..730 {
                    assert_eq!(
                        saved.get_pixel(offset_x + x, offset_y + y).0,
                        [0, 0, 0, 255],
                        "blackout missed {x},{y}"
                    );
                }
            }
            let changed_outside = saved
                .enumerate_pixels()
                .filter(|&(x, y, pixel)| {
                    let in_redaction = x >= offset_x + 630
                        && x < offset_x + 730
                        && [20, 105, 275]
                            .into_iter()
                            .any(|top| y >= offset_y + top && y < offset_y + top + 50);
                    !in_redaction && pixel != original.get_pixel(x, y)
                })
                .count();
            assert_eq!(
                changed_outside, 0,
                "redaction changed pixels outside its bounds"
            );
            for x in [635, 680] {
                assert_ne!(
                    original.get_pixel(offset_x + x, offset_y + 40).0,
                    [0, 0, 0, 255]
                );
            }
            for (y, style) in [(120, "blur"), (300, "pixelate")] {
                let before = original.get_pixel(offset_x + 635, offset_y + y).0;
                let redacted = saved.get_pixel(offset_x + 635, offset_y + y).0;
                assert!(
                    before
                        .into_iter()
                        .zip(redacted)
                        .any(|(before, redacted)| before.abs_diff(redacted) > 10),
                    "{style} did not change the original image"
                );
            }
            let left = (rectangles[1].0 + layer_inset).round() as u32;
            let top = (rectangles[1].1 + layer_inset).round() as u32;
            for (y, style) in [(130, "blur"), (300, "pixelate")] {
                let original = original.get_pixel(left + 30, top + y).0;
                let redacted = saved.get_pixel(left + 30, top + y).0;
                assert!(
                    original
                        .into_iter()
                        .zip(redacted)
                        .any(|(original, redacted)| original.abs_diff(redacted) > 10),
                    "{style} did not change the attached image"
                );
            }
        }
        match name {
            "inset125" => {
                assert_eq!(saved.dimensions(), (792, 376));
                assert_eq!(saved.get_pixel(303, 183).0, [255, 0, 255, 255]);
                assert_eq!(saved.get_pixel(670, 223).0, [255, 0, 255, 255]);
                assert_eq!(saved.get_pixel(665, 8).0, [40, 190, 80, 255]);
            }
            "inset200" => {
                assert_eq!(saved.dimensions(), (808, 384));
                assert_eq!(saved.get_pixel(307, 187).0, [255, 0, 255, 255]);
                assert_eq!(saved.get_pixel(682, 227).0, [255, 0, 255, 255]);
                assert_eq!(saved.get_pixel(677, 12).0, [40, 190, 80, 255]);
            }
            _ => {}
        }
        let screenshot = cx.capture_screenshot(window).unwrap();
        let left = (f32::from(bounds.left()) * scale).round() as u32 - offset_x;
        let top = (f32::from(bounds.top()) * scale).round() as u32 - offset_y;
        assert!(
            left + saved.width() <= screenshot.width()
                && top + saved.height() <= screenshot.height(),
            "{name} composition must fit in the viewport"
        );
        let preview =
            image::imageops::crop_imm(&screenshot, left, top, saved.width(), saved.height())
                .to_image();
        let mut expected = image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
        image::imageops::overlay(&mut expected, &saved, 0, 0);
        let mut mismatched = 0;
        let mut overlap_rounding = 0;
        let shadow_extent = crate::editor::export::image_shadow(shadow).map_or(0., |shadow| {
            (crate::render::blur::box_radius(crate::render::blur::sigma_for_shadow_blur(
                shadow.blur,
            )) * 3
                + 2) as f64
                + f64::from(shadow.offset_x.abs().max(shadow.offset_y.abs()).ceil())
                + 2.
        });
        for (index, (actual, expected)) in preview.pixels().zip(expected.pixels()).enumerate() {
            let difference = actual
                .0
                .iter()
                .zip(expected.0)
                .map(|(actual, expected)| actual.abs_diff(expected))
                .max()
                .unwrap();
            if difference <= if background == "alpha" { 3 } else { 2 } {
                continue;
            }
            let x = (index as u32 % saved.width()) as f64;
            let y = (index as u32 / saved.width()) as f64;
            let overlap = rectangles
                .iter()
                .filter(|&&(left, top, width, height)| {
                    x >= left - shadow_extent
                        && x < left + width + shadow_extent
                        && y >= top - shadow_extent
                        && y < top + height + shadow_extent
                })
                .count();
            if name == "stacked" && difference == 4 && overlap >= 2 {
                overlap_rounding += 1;
            } else {
                mismatched += 1;
            }
        }
        if mismatched > 0 {
            preview
                .save(scratch.join(format!("layered-wallpaper-{name}-preview.png")))
                .unwrap();
            expected
                .save(scratch.join(format!("layered-wallpaper-{name}-export.png")))
                .unwrap();
        }
        assert_eq!(
            mismatched, 0,
            "{name} attached wallpaper preview differs from export at {scale}x"
        );
        assert!(
            overlap_rounding <= 16,
            "{name} has {overlap_rounding} four-level overlap differences"
        );
        if name.starts_with("inset") {
            let path = scratch.join(format!("layered-{name}.png"));
            saved.save(&path).unwrap();
            check_inset_reopen(
                cx,
                editor,
                scale,
                &path,
                (offset_x, offset_y),
                scratch,
                name,
                &[0.73, 1.0],
            );
            if name == "inset125" {
                editor
                    .update(cx, |editor, _, cx| {
                        editor.tool = crate::ui::colors::Tool::Select;
                        editor.zoom = 0.73 / scale;
                        cx.notify();
                    })
                    .unwrap();
                settle(cx, window);
                let bounds = cx.update(|cx| editor.read(cx).unwrap().bounds.borrow().unwrap());
                let before = cx.capture_screenshot(window).unwrap();
                super::super::click(
                    cx,
                    window,
                    f32::from(bounds.left()) + 330. * 0.73 / scale,
                    f32::from(bounds.top()) + 190. * 0.73 / scale,
                );
                settle(cx, window);
                cx.update(|cx| {
                    assert_eq!(
                        editor.read(cx).unwrap().snapshot.borrow().selected,
                        ["inset-layer-annotation"]
                    );
                });
                let selected = cx.capture_screenshot(window).unwrap();
                selected
                    .save(scratch.join("selected-overlapped-rectangle.png"))
                    .unwrap();
                let x = (f32::from(bounds.left()) * scale + 305. * 0.73).round() as u32;
                let y = (f32::from(bounds.top()) * scale + 158. * 0.73).round() as u32;
                let difference = before
                    .get_pixel(x, y)
                    .0
                    .iter()
                    .zip(selected.get_pixel(x, y).0)
                    .map(|(before, selected)| before.abs_diff(selected))
                    .max()
                    .unwrap();
                assert!(difference > 10, "selected inset annotation halo is hidden");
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
                let before = cx.capture_screenshot(window).unwrap();
                super::super::click(
                    cx,
                    window,
                    f32::from(bounds.left()) + 90. * 0.73 / scale,
                    f32::from(bounds.top()) + 190. * 0.73 / scale,
                );
                cx.update(|cx| {
                    assert_eq!(
                        editor.read(cx).unwrap().snapshot.borrow().selected,
                        ["inset-thick-rectangle"]
                    );
                    let selected_export =
                        image::load_from_memory(&editor.read(cx).unwrap().export_png().unwrap())
                            .unwrap()
                            .to_rgba8();
                    assert!(
                        selected_export == saved,
                        "selection must not change export pixels"
                    );
                });
                let selected = cx.capture_screenshot(window).unwrap();
                selected
                    .save(scratch.join("selected-thick-rectangle.png"))
                    .unwrap();
                for (x, y) in [(110., 160.), (90., 190.), (75., 149.), (75., 155.)] {
                    let x = (f32::from(bounds.left()) * scale + x * 0.73).round() as u32;
                    let y = (f32::from(bounds.top()) * scale + y * 0.73).round() as u32;
                    assert!(before
                        .get_pixel(x, y)
                        .0
                        .iter()
                        .zip(selected.get_pixel(x, y).0)
                        .all(|(before, selected)| before.abs_diff(selected) <= 2));
                }
                let left = (f32::from(bounds.left()) * scale + 60. * 0.73).round() as u32;
                let right = (f32::from(bounds.left()) * scale + 120. * 0.73).round() as u32;
                let top = (f32::from(bounds.top()) * scale + 160. * 0.73).round() as u32;
                let bottom = (f32::from(bounds.top()) * scale + 220. * 0.73).round() as u32;
                let content_difference = {
                    let before = &before;
                    let selected = &selected;
                    (top..=bottom)
                        .flat_map(|y| {
                            (left..=right).flat_map(move |x| {
                                before
                                    .get_pixel(x, y)
                                    .0
                                    .into_iter()
                                    .zip(selected.get_pixel(x, y).0)
                                    .map(|(before, selected)| before.abs_diff(selected))
                            })
                        })
                        .max()
                        .unwrap()
                };
                assert!(
                    content_difference <= 2,
                    "selecting the thick rectangle changed its stroke or fill"
                );
                let x = (f32::from(bounds.left()) * scale + 75. * 0.73).round() as u32;
                let y = (f32::from(bounds.top()) * scale + 152. * 0.73).round() as u32;
                let difference = before
                    .get_pixel(x, y)
                    .0
                    .iter()
                    .zip(selected.get_pixel(x, y).0)
                    .map(|(before, selected)| before.abs_diff(selected))
                    .max()
                    .unwrap();
                assert!(difference > 10, "selected thick rectangle halo is hidden");
                for (side, x, y, horizontal) in [
                    ("top", 100., 151., true),
                    ("bottom", 100., 226., true),
                    ("left", 31., 190., false),
                    ("right", 146., 190., false),
                ] {
                    let difference = (0..=3)
                        .flat_map(|step| {
                            let x = (f32::from(bounds.left()) * scale
                                + (x + if horizontal { 0. } else { step as f32 }) * 0.73)
                                .round() as u32;
                            let y = (f32::from(bounds.top()) * scale
                                + (y + if horizontal { step as f32 } else { 0. }) * 0.73)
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
                        "selected thick rectangle {side} halo is hidden"
                    );
                }
                super::super::click(
                    cx,
                    window,
                    f32::from(bounds.left()) + 500. * 0.73 / scale,
                    f32::from(bounds.top()) + 300. * 0.73 / scale,
                );
                let before = cx.capture_screenshot(window).unwrap();
                super::super::click(
                    cx,
                    window,
                    f32::from(bounds.left()) + 635. * 0.73 / scale,
                    f32::from(bounds.top()) + 215. * 0.73 / scale,
                );
                cx.update(|cx| {
                    assert_eq!(
                        editor.read(cx).unwrap().snapshot.borrow().selected,
                        ["inset-layer-edge-annotation"]
                    );
                });
                let selected = cx.capture_screenshot(window).unwrap();
                let x = (f32::from(bounds.left()) * scale + 660. * 0.73).round() as u32;
                selected
                    .save(scratch.join("selected-attached-rectangle.png"))
                    .unwrap();
                let top = (f32::from(bounds.top()) * scale + 196. * 0.73).round() as u32;
                let bottom = (f32::from(bounds.top()) * scale + 198. * 0.73).round() as u32;
                let difference = (top..=bottom)
                    .flat_map(|y| {
                        before
                            .get_pixel(x, y)
                            .0
                            .into_iter()
                            .zip(selected.get_pixel(x, y).0)
                            .map(|(before, selected)| before.abs_diff(selected))
                    })
                    .max()
                    .unwrap();
                assert!(difference > 10, "attached inset annotation halo is hidden");
                super::super::click(
                    cx,
                    window,
                    f32::from(bounds.left()) + 500. * 0.73 / scale,
                    f32::from(bounds.top()) + 300. * 0.73 / scale,
                );
                let before = cx.capture_screenshot(window).unwrap();
                let x = (f32::from(bounds.left()) * scale + 100. * 0.73).round() as u32;
                let y = (f32::from(bounds.top()) * scale + 282. * 0.73).round() as u32;
                let expected_highlight = saved.get_pixel(offset_x + 100, offset_y + 282).0;
                assert_eq!(expected_highlight, [64, 112, 96, 255]);
                assert!(before
                    .get_pixel(x, y)
                    .0
                    .iter()
                    .zip(expected_highlight)
                    .all(|(actual, expected)| actual.abs_diff(expected) <= 2));
                super::super::click(
                    cx,
                    window,
                    f32::from(bounds.left()) + 130. * 0.73 / scale,
                    f32::from(bounds.top()) + 280. * 0.73 / scale,
                );
                cx.update(|cx| {
                    assert_eq!(
                        editor.read(cx).unwrap().snapshot.borrow().selected,
                        ["inset-layer-highlight"]
                    );
                });
                let selected = cx.capture_screenshot(window).unwrap();
                selected
                    .save(scratch.join("selected-highlight-halo.png"))
                    .unwrap();
                assert!(
                    before
                        .get_pixel(x, y)
                        .0
                        .iter()
                        .zip(selected.get_pixel(x, y).0)
                        .all(|(before, selected)| before.abs_diff(selected) <= 2),
                    "selecting an inset highlight must preserve its blended color"
                );
                let halo_top = (f32::from(bounds.top()) * scale + 268. * 0.73).round() as u32;
                let halo_bottom = (f32::from(bounds.top()) * scale + 270. * 0.73).round() as u32;
                let halo_difference = (halo_top..=halo_bottom)
                    .flat_map(|y| {
                        before
                            .get_pixel(x, y)
                            .0
                            .into_iter()
                            .zip(selected.get_pixel(x, y).0)
                            .map(|(before, selected)| before.abs_diff(selected))
                    })
                    .max()
                    .unwrap();
                assert!(halo_difference > 10, "selected highlight halo is hidden");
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
                for (id, left) in [
                    ("inset-redact-blackout", 40.),
                    ("inset-redact-blur", 200.),
                    ("inset-redact-pixelate", 360.),
                ] {
                    let before = cx.capture_screenshot(window).unwrap();
                    super::super::click(
                        cx,
                        window,
                        f32::from(bounds.left()) + (left + 50.) * 0.73 / scale,
                        f32::from(bounds.top()) + 70. * 0.73 / scale,
                    );
                    cx.update(|cx| {
                        assert_eq!(editor.read(cx).unwrap().snapshot.borrow().selected, [id]);
                    });
                    let selected = cx.capture_screenshot(window).unwrap();
                    selected
                        .save(scratch.join(format!("selected-{id}.png")))
                        .unwrap();
                    let center_x =
                        (f32::from(bounds.left()) * scale + (left + 50.) * 0.73).round() as u32;
                    let center_y = (f32::from(bounds.top()) * scale + 70. * 0.73).round() as u32;
                    assert!(before
                        .get_pixel(center_x, center_y)
                        .0
                        .iter()
                        .zip(selected.get_pixel(center_x, center_y).0)
                        .all(|(before, selected)| before.abs_diff(selected) <= 2));
                    for (side, x, y, horizontal) in [
                        ("top", left + 25., 38., true),
                        ("bottom", left + 25., 100., true),
                        ("left", left - 2., 55., false),
                        ("right", left + 100., 55., false),
                    ] {
                        let difference = (0..=2)
                            .flat_map(|step| {
                                let x = (f32::from(bounds.left()) * scale
                                    + (x + if horizontal { 0. } else { step as f32 }) * 0.73)
                                    .round() as u32;
                                let y = (f32::from(bounds.top()) * scale
                                    + (y + if horizontal { step as f32 } else { 0. }) * 0.73)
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
                        assert!(difference > 10, "{id} {side} selection halo is hidden");
                    }
                    super::super::click(
                        cx,
                        window,
                        f32::from(bounds.left()) + 500. * 0.73 / scale,
                        f32::from(bounds.top()) + 300. * 0.73 / scale,
                    );
                }
                check_circle_selection(cx, editor, scale, scratch, "inset");
                editor
                    .update(cx, |editor, _, cx| {
                        editor.wallpaper.inset = 0.;
                        editor.clear_layers(cx);
                        cx.notify();
                    })
                    .unwrap();
                settle(cx, window);
                editor
                    .update(cx, |editor, _, cx| {
                        editor.zoom = 0.73 / scale;
                        cx.notify();
                    })
                    .unwrap();
                settle(cx, window);
                let bounds = cx.update(|cx| {
                    let editor = editor.read(cx).unwrap();
                    assert_eq!(editor.zoom, 0.73 / scale);
                    let snapshot = editor.snapshot.borrow();
                    assert!(!snapshot.backdrop_composite && snapshot.layers.is_empty());
                    drop(snapshot);
                    editor.bounds.borrow().unwrap()
                });
                for (id, click_x, click_y, sample_x, sample_top) in [
                    ("inset-redact-blackout", 90., 70., 65., 38.),
                    ("inset-layer-highlight", 130., 280., 100., 268.),
                    ("inset-layer-annotation", 330., 190., 305., 156.),
                ] {
                    let before = cx.capture_screenshot(window).unwrap();
                    super::super::click(
                        cx,
                        window,
                        f32::from(bounds.left()) + click_x * 0.73 / scale,
                        f32::from(bounds.top()) + click_y * 0.73 / scale,
                    );
                    cx.update(|cx| {
                        assert_eq!(editor.read(cx).unwrap().snapshot.borrow().selected, [id]);
                    });
                    let selected = cx.capture_screenshot(window).unwrap();
                    let x = (f32::from(bounds.left()) * scale + sample_x * 0.73).round() as u32;
                    let top = (f32::from(bounds.top()) * scale + sample_top * 0.73).round() as u32;
                    let bottom =
                        (f32::from(bounds.top()) * scale + (sample_top + 2.) * 0.73).round() as u32;
                    let difference = (top..=bottom)
                        .flat_map(|y| {
                            before
                                .get_pixel(x, y)
                                .0
                                .into_iter()
                                .zip(selected.get_pixel(x, y).0)
                                .map(|(before, selected)| before.abs_diff(selected))
                        })
                        .max()
                        .unwrap();
                    assert!(difference > 10, "plain {id} selection halo is hidden");
                    super::super::click(
                        cx,
                        window,
                        f32::from(bounds.left()) + 500. * 0.73 / scale,
                        f32::from(bounds.top()) + 300. * 0.73 / scale,
                    );
                }
                check_circle_selection(cx, editor, scale, scratch, "plain");
            }
        }
        if name.starts_with("plain") {
            editor
                .update(cx, |editor, _, cx| {
                    editor.history.push(vec![
                        crate::editor::annotations::Annotation::Rectangle {
                            id: "plain-edge".into(),
                            x: 620.,
                            y: 140.,
                            width: 30.,
                            height: 30.,
                            stroke: "#ff00ff".into(),
                            stroke_width: 1.,
                            fill: Some("#ff00ff".into()),
                        },
                        crate::editor::annotations::Annotation::Redact {
                            id: "plain-black".into(),
                            x: 625.,
                            y: 200.,
                            width: 30.,
                            height: 30.,
                            style: "black".into(),
                            intensity: 5.,
                        },
                        crate::editor::annotations::Annotation::Redact {
                            id: "plain-pixelate".into(),
                            x: 623.,
                            y: 240.,
                            width: 30.,
                            height: 30.,
                            style: "pixelate".into(),
                            intensity: 10.,
                        },
                        crate::editor::annotations::Annotation::Redact {
                            id: "plain-blur".into(),
                            x: 625.,
                            y: 280.,
                            width: 30.,
                            height: 30.,
                            style: "blur".into(),
                            intensity: 2.,
                        },
                    ]);
                    editor.tool = crate::ui::colors::Tool::Select;
                    cx.notify();
                })
                .unwrap();
            settle(cx, window);
            let annotated = cx.update(|cx| {
                image::load_from_memory(&editor.read(cx).unwrap().export_png().unwrap())
                    .unwrap()
                    .to_rgba8()
            });
            assert_eq!(
                annotated.get_pixel(offset_x + 645, offset_y + 150).0,
                [255, 0, 255, 255]
            );
            assert_eq!(
                annotated.get_pixel(offset_x + 645, offset_y + 215).0,
                [0, 0, 0, 255]
            );
            let mut expected =
                image::RgbaImage::from_pixel(annotated.width(), annotated.height(), matte);
            image::imageops::overlay(&mut expected, &annotated, 0, 0);
            let screenshot = cx.capture_screenshot(window).unwrap();
            for (start_x, start_y, width, height) in [
                (620, 140, 30, 30),
                (625, 200, 30, 30),
                (623, 240, 30, 30),
                (625, 280, 30, 30),
            ] {
                for y in start_y..start_y + height {
                    for x in start_x..start_x + width {
                        let actual = screenshot
                            .get_pixel(left + offset_x + x, top + offset_y + y)
                            .0;
                        let expected_pixel = expected.get_pixel(offset_x + x, offset_y + y).0;
                        assert!(
                            actual.iter()
                                .zip(expected_pixel)
                                .all(|(actual, expected)| actual.abs_diff(expected) <= 4),
                            "{name} annotation differs at {x},{y}: {actual:?} vs {expected_pixel:?}"
                        );
                    }
                }
            }
            for start_y in [200, 240, 280] {
                assert!(
                    (start_y..start_y + 30).any(|y| (625..655).any(|x| {
                        annotated.get_pixel(offset_x + x, offset_y + y)
                            != saved.get_pixel(offset_x + x, offset_y + y)
                    })),
                    "{name} redaction at y={start_y} must change the saved image"
                );
            }
        }
    }
    let unannotated = cx.update(|cx| {
        image::load_from_memory(&editor.read(cx).unwrap().export_png().unwrap())
            .unwrap()
            .to_rgba8()
    });
    editor
        .update(cx, |editor, _, cx| {
            editor.history.push(vec![
                crate::editor::annotations::Annotation::Rectangle {
                    id: "layered-corner".into(),
                    x: 0.,
                    y: 0.,
                    width: 40.,
                    height: 30.,
                    stroke: "#ff00ff".into(),
                    stroke_width: 1.,
                    fill: Some("#ff00ff".into()),
                },
                crate::editor::annotations::Annotation::Rectangle {
                    id: "layered-edge".into(),
                    x: 620.,
                    y: 140.,
                    width: 30.,
                    height: 30.,
                    stroke: "#ff00ff".into(),
                    stroke_width: 1.,
                    fill: Some("#ff00ff".into()),
                },
                crate::editor::annotations::Annotation::Redact {
                    id: "layered-black".into(),
                    x: 625.,
                    y: 200.,
                    width: 30.,
                    height: 30.,
                    style: "black".into(),
                    intensity: 5.,
                },
                crate::editor::annotations::Annotation::Redact {
                    id: "layered-pixelate".into(),
                    x: 625.,
                    y: 240.,
                    width: 30.,
                    height: 30.,
                    style: "pixelate".into(),
                    intensity: 10.,
                },
                crate::editor::annotations::Annotation::Redact {
                    id: "layered-blur".into(),
                    x: 625.,
                    y: 280.,
                    width: 30.,
                    height: 30.,
                    style: "blur".into(),
                    intensity: 2.,
                },
            ]);
            editor.tool = crate::ui::colors::Tool::Select;
            cx.notify();
        })
        .unwrap();
    settle(cx, window);
    let (bounds, png, layers, annotations, offset_x, offset_y, matte) = cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        let wallpaper = editor.wallpaper.for_scale(1.25);
        let layers = editor.snapshot.borrow().layers.clone();
        let group = crate::editor::layers::compute(640., 360., &layers, wallpaper.spacing);
        let (_, (x, y, _, _)) =
            crate::editor::wallpaper::layout(&wallpaper, group.width, group.height, 1.25, true);
        let theme = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
        (
            editor.bounds.borrow().unwrap(),
            editor.export_png().unwrap(),
            layers,
            editor.history.current().to_vec(),
            (x.round() + group.primary.x).round() as u32,
            (y.round() + group.primary.y).round() as u32,
            image::Rgba([
                (theme.r * 255.).round() as u8,
                (theme.g * 255.).round() as u8,
                (theme.b * 255.).round() as u8,
                255,
            ]),
        )
    });
    let saved = image::load_from_memory(&png).unwrap().to_rgba8();
    assert_eq!(
        saved.get_pixel(offset_x + 630, offset_y + 150).0,
        [255, 0, 255, 255]
    );
    assert_eq!(
        saved.get_pixel(offset_x + 645, offset_y + 150).0,
        [255, 0, 255, 255]
    );
    assert_eq!(
        saved.get_pixel(offset_x + 645, offset_y + 215).0,
        [0, 0, 0, 255]
    );
    for start_y in [200, 240, 280] {
        assert!(
            (start_y..start_y + 30).any(|y| (625..655).any(|x| {
                saved.get_pixel(offset_x + x, offset_y + y)
                    != unannotated.get_pixel(offset_x + x, offset_y + y)
            })),
            "redaction at y={start_y} must change the saved image"
        );
    }
    let mut expected = image::RgbaImage::from_pixel(saved.width(), saved.height(), matte);
    image::imageops::overlay(&mut expected, &saved, 0, 0);
    let screenshot = cx.capture_screenshot(window).unwrap();
    let left = (f32::from(bounds.left()) * 1.25).round() as u32;
    let top = (f32::from(bounds.top()) * 1.25).round() as u32;
    for (start_x, start_y, width, height) in [
        (0, 0, 40, 30),
        (620, 140, 35, 30),
        (625, 200, 30, 30),
        (625, 240, 30, 30),
        (625, 280, 30, 30),
    ] {
        for y in start_y..start_y + height {
            for x in start_x..start_x + width {
                assert!(
                    screenshot
                        .get_pixel(left + x, top + y)
                        .0
                        .iter()
                        .zip(expected.get_pixel(offset_x + x, offset_y + y).0)
                        .all(|(actual, expected)| actual.abs_diff(expected) <= 4),
                    "layered annotation differs at {x},{y}"
                );
            }
        }
    }
    cx.update_window(window, |_, window, _| window.set_scale_factor(2.))
        .unwrap();
    editor
        .update(cx, |editor, _, cx| {
            editor.zoom = 0.5;
            cx.notify();
        })
        .unwrap();
    settle(cx, window);
    let (bounds_2x, saved_2x, offset_x_2x, offset_y_2x, matte_2x) = cx.update(|cx| {
        let editor = editor.read(cx).unwrap();
        let wallpaper = editor.wallpaper.for_scale(2.);
        let group = crate::editor::layers::compute(
            640.,
            360.,
            &editor.snapshot.borrow().layers,
            wallpaper.spacing,
        );
        let (_, (x, y, _, _)) =
            crate::editor::wallpaper::layout(&wallpaper, group.width, group.height, 2., true);
        let theme = gpui::Rgba::from(crate::theme::vars::active_theme(cx).background);
        (
            editor.bounds.borrow().unwrap(),
            image::load_from_memory(&editor.export_png().unwrap())
                .unwrap()
                .to_rgba8(),
            (x.round() + group.primary.x).round() as u32,
            (y.round() + group.primary.y).round() as u32,
            image::Rgba([
                (theme.r * 255.).round() as u8,
                (theme.g * 255.).round() as u8,
                (theme.b * 255.).round() as u8,
                255,
            ]),
        )
    });
    assert_eq!(
        saved_2x.get_pixel(offset_x_2x + 645, offset_y_2x + 150).0,
        [255, 0, 255, 255]
    );
    assert_eq!(
        saved_2x.get_pixel(offset_x_2x + 645, offset_y_2x + 215).0,
        [0, 0, 0, 255]
    );
    let mut expected_2x =
        image::RgbaImage::from_pixel(saved_2x.width(), saved_2x.height(), matte_2x);
    image::imageops::overlay(&mut expected_2x, &saved_2x, 0, 0);
    let screenshot_2x = cx.capture_screenshot(window).unwrap();
    let left_2x = (f32::from(bounds_2x.left()) * 2.).round() as u32;
    let top_2x = (f32::from(bounds_2x.top()) * 2.).round() as u32;
    for (start_x, start_y, width, height) in [
        (0, 0, 40, 30),
        (620, 140, 35, 30),
        (625, 200, 30, 30),
        (625, 240, 30, 30),
        (625, 280, 30, 30),
    ] {
        for y in start_y..start_y + height {
            for x in start_x..start_x + width {
                assert!(
                    screenshot_2x
                        .get_pixel(left_2x + x, top_2x + y)
                        .0
                        .iter()
                        .zip(expected_2x.get_pixel(offset_x_2x + x, offset_y_2x + y).0)
                        .all(|(actual, expected)| actual.abs_diff(expected) <= 4),
                    "layered 2x annotation differs at {x},{y}"
                );
            }
        }
    }
    cx.update_window(window, |_, window, _| window.set_scale_factor(1.25))
        .unwrap();
    editor
        .update(cx, |editor, _, cx| {
            editor.zoom = 0.8;
            cx.notify();
        })
        .unwrap();
    settle(cx, window);
    super::super::click(
        cx,
        window,
        f32::from(bounds.left()) + 8.,
        f32::from(bounds.top()) + 12.,
    );
    settle(cx, window);
    cx.update(|cx| {
        assert_eq!(
            editor.read(cx).unwrap().snapshot.borrow().selected,
            ["layered-corner"]
        );
    });
    let selected = cx.capture_screenshot(window).unwrap();
    let foreground =
        cx.update(|cx| gpui::Rgba::from(crate::theme::vars::active_theme(cx).primary_foreground));
    for (dx, dy) in [(-2, -2), (2, -2), (-2, 2), (2, 2)] {
        assert!(
            selected
                .get_pixel((left as i32 + dx) as u32, (top as i32 + dy) as u32)
                .0[..3]
                .iter()
                .zip([foreground.r, foreground.g, foreground.b])
                .all(|(actual, expected)| (f32::from(*actual) - expected * 255.).abs() <= 2.),
            "layered selection handle is clipped at {dx},{dy}"
        );
    }
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    let reopened = cx
        .open_window(size(px(1280.), px(738.)), |window, cx| {
            window.set_scale_factor(1.25);
            cx.new(|cx| EditorWindow::from_file(source.to_str().unwrap(), window, cx))
        })
        .unwrap();
    settle(cx, reopened.into());
    cx.update(|cx| {
        let reopened = reopened.read(cx).unwrap();
        super::super::attachment_workflows::assert_layers_match(
            &reopened.snapshot.borrow().layers,
            &layers,
        );
        assert_eq!(reopened.history.current(), annotations);
        assert_eq!(reopened.export_png().unwrap(), png);
    });
    reopened
        .update(cx, |editor, _, cx| {
            editor.tool = crate::ui::colors::Tool::Crop;
            editor.zoom = 0.8;
            cx.notify();
        })
        .unwrap();
    settle(cx, reopened.into());
    let (crop_bounds, old_backdrop) = cx.update(|cx| {
        let editor = reopened.read(cx).unwrap();
        (
            editor.bounds.borrow().unwrap(),
            editor.snapshot.borrow().backdrop.clone().unwrap(),
        )
    });
    let start = crop_bounds.origin + point(px(8.), px(8.));
    let end = crop_bounds.origin + point(px(208.), px(128.));
    event(
        cx,
        reopened.into(),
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
        reopened.into(),
        PlatformInput::MouseUp(MouseUpEvent {
            position: end,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Modifiers::none(),
        }),
    );
    settle(cx, reopened.into());
    let (expected_width, expected_height) = cx.update(|cx| {
        let editor = reopened.read(cx).unwrap();
        let (_, _, width, height) = editor.snapshot.borrow().crop.unwrap();
        (width.abs() as u32, height.abs() as u32)
    });
    assert!((249..=250).contains(&expected_width) && (149..=150).contains(&expected_height));
    reopened
        .update(cx, |editor, _, cx| editor.apply_crop(cx))
        .unwrap();
    settle(cx, reopened.into());
    reopened
        .update(cx, |editor, _, cx| {
            editor.zoom = 0.8;
            cx.notify();
        })
        .unwrap();
    settle(cx, reopened.into());
    let (cropped_bounds, cropped_png, cropped_offset_x, cropped_offset_y) = cx.update(|cx| {
        let editor = reopened.read(cx).unwrap();
        assert_eq!(
            (editor.image_width as u32, editor.image_height as u32),
            (expected_width, expected_height)
        );
        assert!(editor.snapshot.borrow().backdrop_composite);
        assert_ne!(
            editor.snapshot.borrow().backdrop.as_ref().unwrap().id,
            old_backdrop.id
        );
        let snapshot = editor.snapshot.borrow();
        let wallpaper = &snapshot.wallpaper;
        let group = crate::editor::layers::compute(
            f64::from(expected_width),
            f64::from(expected_height),
            &snapshot.layers,
            wallpaper.spacing,
        );
        let (_, (x, y, _, _)) = crate::editor::wallpaper::layout(
            wallpaper,
            group.width,
            group.height,
            snapshot.frame_scale,
            true,
        );
        (
            editor.bounds.borrow().unwrap(),
            image::load_from_memory(&editor.export_png().unwrap())
                .unwrap()
                .to_rgba8(),
            (x.round() + group.primary.x).round() as u32,
            (y.round() + group.primary.y).round() as u32,
        )
    });
    #[cfg(windows)]
    cx.update_window(reopened.into(), |_, window, _| {
        assert!(
            !window.has_image_atlas_entry(&old_backdrop),
            "the pre-crop composite must leave the GPU atlas"
        );
    })
    .unwrap();
    let mut cropped_expected =
        image::RgbaImage::from_pixel(cropped_png.width(), cropped_png.height(), matte);
    image::imageops::overlay(&mut cropped_expected, &cropped_png, 0, 0);
    let cropped_screenshot = cx.capture_screenshot(reopened.into()).unwrap();
    let cropped_left = (f32::from(cropped_bounds.left()) * 1.25).round() as u32;
    let cropped_top = (f32::from(cropped_bounds.top()) * 1.25).round() as u32;
    for y in 0..expected_height {
        for x in 0..expected_width {
            assert!(
                cropped_screenshot
                    .get_pixel(cropped_left + x, cropped_top + y)
                    .0
                    .iter()
                    .zip(
                        cropped_expected
                            .get_pixel(cropped_offset_x + x, cropped_offset_y + y)
                            .0
                    )
                    .all(|(actual, expected)| actual.abs_diff(expected) <= 4),
                "cropped layered preview differs at {x},{y}"
            );
        }
    }
    cx.update_window(reopened.into(), |_, window, cx| {
        window.dispatch_action(Box::new(crate::editor::actions::Undo), cx);
    })
    .unwrap();
    settle(cx, reopened.into());
    cx.update(|cx| {
        let editor = reopened.read(cx).unwrap();
        assert_eq!((editor.image_width, editor.image_height), (640., 360.));
        assert_eq!(editor.export_png().unwrap(), png);
    });
    cx.update_window(reopened.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    println!(
        "wallpaper, rounded and framed previews match saved pixels at 1.25x and 2x, including transparent content and edge annotations"
    );
}
