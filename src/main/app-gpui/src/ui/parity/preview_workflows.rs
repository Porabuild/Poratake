use gpui::{AppContext, Context, Entity, Render, Window};
use herogpui::gpui;

use crate::editor::window::EditorWindow;
use crate::windows::capture_preview::CapturePreviewWindow;
use crate::windows::registry::{self, WindowKind};

use super::{
    capture, click, event, hover, key, measured, point, px, settle, size, Duration,
    HeadlessAppContext, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Path,
    PlatformInput, GEOMETRY,
};

struct HoveredPreview {
    preview: Entity<CapturePreviewWindow>,
}

impl Render for HoveredPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        self.preview
            .update(cx, |preview, cx| preview.surface(true, window, cx))
    }
}

struct MultiDisplayPreview {
    preview: Entity<CapturePreviewWindow>,
}

fn await_preview_thumbnails(cx: &mut HeadlessAppContext, handle: gpui::AnyWindowHandle) {
    cx.run_until_parked();
    let ready = handle
        .downcast::<CapturePreviewWindow>()
        .expect("capture preview window")
        .update(cx, |view, _, _| view.thumbnails_ready_for_parity())
        .expect("capture preview remains open while thumbnails load");
    assert!(
        ready,
        "capture preview thumbnails must be applied before capture"
    );
}

impl Render for MultiDisplayPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let displays = [
            (gpui::DisplayId::new(1), true),
            (gpui::DisplayId::new(2), false),
            (gpui::DisplayId::new(3), false),
            (gpui::DisplayId::new(4), false),
        ];
        self.preview.update(cx, |preview, cx| {
            preview.surface_with_displays(true, &displays, window, cx)
        })
    }
}

#[cfg(target_os = "macos")]
fn assert_rounded_card_corners(
    image: &image::RgbaImage,
    card: gpui::Bounds<gpui::Pixels>,
    scale: f32,
) {
    let backdrop = *image.get_pixel(0, 0);
    let left = (f32::from(card.left()) * scale).round() as u32;
    let top = (f32::from(card.top()) * scale).round() as u32;
    let right = ((f32::from(card.right()) * scale).round() as u32).saturating_sub(1);
    let bottom = ((f32::from(card.bottom()) * scale).round() as u32).saturating_sub(1);
    for (corner, x, y) in [
        ("top-left", left, top),
        ("top-right", right, top),
        ("bottom-left", left, bottom),
        ("bottom-right", right, bottom),
    ] {
        let pixel = *image.get_pixel(x, y);
        assert_eq!(
            pixel, backdrop,
            "preview {corner} outer corner ({x}, {y}) must match backdrop {backdrop:?}: {pixel:?}"
        );
    }
}

#[cfg(target_os = "macos")]
fn video_thumbnail_edge_energy(image: &image::RgbaImage, scale: f32) -> f64 {
    let mut difference = 0u64;
    let mut count = 0u64;
    for y in 42..105 {
        for x in 12..70 {
            let pixel = image.get_pixel(
                (x as f32 * scale).round() as u32,
                (y as f32 * scale).round() as u32,
            );
            let next = image.get_pixel(
                ((x + 1) as f32 * scale).round() as u32,
                (y as f32 * scale).round() as u32,
            );
            for channel in 0..3 {
                difference += u64::from(pixel[channel].abs_diff(next[channel]));
                count += 1;
            }
        }
    }
    difference as f64 / count as f64
}

#[cfg(target_os = "macos")]
pub(super) fn video_blur(cx: &mut HeadlessAppContext, output: &Path, video: &Path, scale: f32) {
    assert!(video.is_file());
    cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.preview.corner = "bottom-right".into();
            config.preview.auto_dismiss = false;
        });
        CapturePreviewWindow::open_video(cx, video.to_owned(), None);
    });
    let preview = cx
        .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
        .unwrap();
    cx.update_window(preview, |_, window, _| window.set_scale_factor(scale))
        .unwrap();
    settle(cx, preview);
    cx.run_until_parked();
    let view = cx
        .update_window(preview, |view, _, _| {
            view.downcast::<CapturePreviewWindow>().unwrap()
        })
        .unwrap();
    assert_eq!(
        view.read_with(cx, |view, _| view.video_thumbnail_status_for_parity()),
        Some((false, true, false)),
        "idle video should decode without blur"
    );
    capture(cx, preview, output, "video-thumbnail-idle");
    let idle = video_thumbnail_edge_energy(&cx.capture_screenshot(preview).unwrap(), scale);
    let hovered = cx
        .open_window(size(px(208.), px(148.)), |window, cx| {
            window.set_scale_factor(scale);
            cx.new(|_| HoveredPreview {
                preview: view.clone(),
            })
        })
        .unwrap()
        .into();
    settle(cx, hovered);
    hover(cx, hovered, 45., 70.);
    settle(cx, hovered);
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, _| view.video_thumbnail_status_for_parity()),
        Some((true, true, true)),
        "hovered video should decode a blurred frame"
    );
    capture(cx, hovered, output, "video-thumbnail-hover");
    let blurred = video_thumbnail_edge_energy(&cx.capture_screenshot(hovered).unwrap(), scale);
    assert!(blurred < idle / 4., "hover {blurred}, idle {idle}");
    hover(cx, hovered, 207., 147.);
    settle(cx, hovered);
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, _| view.video_thumbnail_status_for_parity()),
        Some((false, true, false)),
        "video blur should stop when controls close"
    );
    capture(cx, hovered, output, "video-thumbnail-exit");
    let exited = video_thumbnail_edge_energy(&cx.capture_screenshot(hovered).unwrap(), scale);
    assert!(exited > idle / 2., "exit {exited}, idle {idle}");
    println!("video thumbnail edge energy: idle={idle:.3}, hover={blurred:.3}, exit={exited:.3}");
    cx.update_window(hovered, |_, window, _| window.remove_window())
        .unwrap();
    cx.update(|cx| registry::close(WindowKind::CapturePreview, cx));
}

pub(super) fn run(cx: &mut HeadlessAppContext, output: &Path, scratch: &Path, scale: f32) {
    let native_tooltips = cfg!(any(windows, target_os = "macos"));
    let single_window_size = size(
        px(208.),
        px(if cfg!(target_os = "macos") {
            148.
        } else {
            604.
        }),
    );
    let config = cx.update(|cx| crate::state::state(cx).config.get().preview);
    let wallpaper = cx.update(|cx| crate::state::state(cx).config.get().wallpaper);
    let history: Vec<_> = crate::history_store::load_history()
        .into_iter()
        .map(|item| item.original_path)
        .collect();
    let colors = [
        [64, 112, 192, 255],
        [239, 77, 59, 255],
        [34, 160, 87, 255],
        [152, 79, 192, 255],
        [232, 169, 38, 255],
    ];
    let paths: Vec<_> = colors
        .iter()
        .enumerate()
        .map(|(index, color)| {
            let path = scratch.join(format!("preview-{index}.png"));
            image::RgbaImage::from_pixel(640, 360, image::Rgba(*color))
                .save(&path)
                .unwrap();
            path
        })
        .collect();
    for corner in ["bottom-right", "top-left", "top-right", "bottom-left"] {
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.preview.corner = corner.into();
                config.preview.auto_dismiss = false;
            });
            CapturePreviewWindow::open(cx, paths[0].clone());
        });
        let preview = cx
            .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
            .unwrap();
        cx.update_window(preview, |_, window, _| window.set_scale_factor(scale))
            .unwrap();
        settle(cx, preview);
        await_preview_thumbnails(cx, preview);
        GEOMETRY.with_borrow(|geometry| assert_eq!(geometry["capture-previews"].len(), 1));
        let single = measured("capture-previews", 0);
        assert_eq!(single.size, size(px(200.), px(140.)));
        assert_eq!(single.left(), px(4.));
        assert_eq!(
            single.top(),
            px(
                if corner.starts_with("bottom") && !cfg!(target_os = "macos") {
                    460.
                } else {
                    4.
                }
            )
        );
        if corner.ends_with("right") {
            capture(cx, preview, output, &format!("preview-{corner}-single"));
            #[cfg(target_os = "macos")]
            assert_rounded_card_corners(&cx.capture_screenshot(preview).unwrap(), single, scale);
        }
        {
            let view = cx
                .update_window(preview, |view, _, _| {
                    view.downcast::<CapturePreviewWindow>().unwrap()
                })
                .unwrap();
            let hovered = cx
                .open_window(single_window_size, |window, cx| {
                    window.set_scale_factor(scale);
                    cx.new(|_| HoveredPreview {
                        preview: view.clone(),
                    })
                })
                .unwrap()
                .into();
            settle(cx, hovered);
            for (name, x, y) in [
                ("close", 24., 20.),
                ("delete", 184., 20.),
                ("copy", 24., 120.),
                ("upload", 184., 120.),
            ] {
                hover(
                    cx,
                    hovered,
                    f32::from(single.center().x),
                    f32::from(single.top()) + 100.,
                );
                cx.advance_clock(Duration::from_millis(600));
                settle(cx, hovered);
                hover(cx, hovered, x, f32::from(single.top()) + y);
                if corner.ends_with("right") {
                    capture(
                        cx,
                        hovered,
                        output,
                        &format!("preview-{corner}-hover-{name}"),
                    );
                    #[cfg(target_os = "macos")]
                    assert_rounded_card_corners(
                        &cx.capture_screenshot(hovered).unwrap(),
                        single,
                        scale,
                    );
                }
                if native_tooltips {
                    assert!(view.update(cx, |view, _| view.native_tooltip_active()));
                    cx.update_window(hovered, |_, window, _| {
                        assert!(window.painted_quads().into_iter().all(|quad| {
                            let height = quad.bounds.size.height.0 / scale;
                            !(31. ..=35.).contains(&height) || quad.bounds.size.width.0 / scale <= 30.
                        }), "{corner}/{name}: native tooltip must not be clipped into preview paint");
                    }).unwrap();
                    if name == "upload" {
                        key(cx, hovered, "tab");
                        hover(cx, hovered, 24., f32::from(single.top()) + 20.);
                        hover(cx, hovered, 184., f32::from(single.top()) + 120.);
                        cx.advance_clock(Duration::from_millis(200));
                        settle(cx, hovered);
                        assert!(view.update(cx, |view, _| view.native_tooltip_active()));
                        key(cx, hovered, "tab");
                        assert!(!view.update(cx, |view, _| view.native_tooltip_active()));
                    }
                } else {
                    cx.update_window(hovered, |_, window, _| {
                        let tips: Vec<_> = window
                            .painted_quads()
                            .into_iter()
                            .filter(|quad| {
                                let height = quad.bounds.size.height.0 / scale;
                                (31. ..=35.).contains(&height) && quad.bounds.size.width.0 / scale > 30.
                            })
                            .collect();
                        assert_eq!(tips.len(), 1, "{corner}/{name}: exactly one tooltip must paint");
                        for tip in tips {
                            let bounds = tip.bounds;
                            assert!(
                                bounds.left().0 >= f32::from(single.left()) * scale - 0.5
                                    && bounds.right().0 <= f32::from(single.right()) * scale + 0.5
                                    && bounds.top().0 >= f32::from(single.top()) * scale - 0.5
                                    && bounds.bottom().0 <= f32::from(single.bottom()) * scale + 0.5,
                                "{corner}/{name}: tooltip {bounds:?} must fit its preview {single:?}"
                            );
                        }
                    }).unwrap();
                }
            }
            hover(cx, hovered, -5., -5.);
            cx.advance_clock(Duration::from_millis(600));
            hover(
                cx,
                hovered,
                f32::from(single.center().x),
                f32::from(single.center().y),
            );
            if native_tooltips {
                cx.advance_clock(Duration::from_millis(200));
                settle(cx, hovered);
                assert!(
                    !view.update(cx, |view, _| view.native_tooltip_active()),
                    "Edit must not schedule a native tooltip"
                );
            }
            cx.update_window(hovered, |_, window, _| {
                assert!(
                    window.painted_quads().into_iter().all(|quad| {
                        let height = quad.bounds.size.height.0 / scale;
                        !(31. ..=35.).contains(&height) || quad.bounds.size.width.0 / scale <= 30.
                    }),
                    "Edit is already labelled and must not show a tooltip"
                );
            })
            .unwrap();
            if corner.ends_with("right") {
                capture(cx, hovered, output, &format!("preview-{corner}-edit-hover"));
            }
            cx.update_window(hovered, |_, window, _| window.remove_window())
                .unwrap();
            settle(cx, preview);
            await_preview_thumbnails(cx, preview);
        }
        {
            let view = cx
                .update_window(preview, |view, _, _| {
                    view.downcast::<CapturePreviewWindow>().unwrap()
                })
                .unwrap();
            let hovered = cx
                .open_window(single_window_size, |window, cx| {
                    window.set_scale_factor(scale);
                    cx.new(|_| MultiDisplayPreview { preview: view })
                })
                .unwrap()
                .into();
            settle(cx, hovered);
            hover(
                cx,
                hovered,
                f32::from(single.center().x),
                f32::from(single.top()) + 100.,
            );
            click(cx, hovered, 184., f32::from(single.top()) + 92.);
            hover(cx, hovered, 0., 0.);
            let panel = cx
                .update_window(hovered, |_, window, _| {
                    let panel = window
                        .painted_quads()
                        .into_iter()
                        .find(|quad| {
                            (quad.bounds.size.width.0 / scale - 184.).abs() < 0.5
                                && (quad.bounds.size.height.0 / scale - 120.).abs() < 0.5
                        })
                        .expect("four-display menu must remain open inside the preview");
                    let bounds = panel.bounds;
                    assert!(bounds.left().0 >= f32::from(single.left()) * scale);
                    assert!(bounds.right().0 <= f32::from(single.right()) * scale);
                    assert!(bounds.top().0 >= f32::from(single.top()) * scale);
                    assert!(bounds.bottom().0 <= f32::from(single.bottom()) * scale);
                    bounds
                })
                .unwrap();
            if corner.ends_with("right") {
                capture(
                    cx,
                    hovered,
                    output,
                    &format!("preview-{corner}-display-menu"),
                );
            }
            for (input, name) in [("home", "first"), ("end", "last")] {
                key(cx, hovered, input);
                if corner.ends_with("right") {
                    capture(
                        cx,
                        hovered,
                        output,
                        &format!("preview-{corner}-display-menu-{name}"),
                    );
                }
                let (row, focus, background) = cx
                    .update_window(hovered, |_, window, cx| {
                        let edge = if name == "first" {panel.top()} else {panel.bottom()};
                        let row = window.painted_quads().into_iter()
                            .map(|quad| quad.bounds)
                            .find(|bounds| {
                                (bounds.size.width.0 / scale - 176.).abs() < 0.5
                                    && (30. ..=42.).contains(&(bounds.size.height.0 / scale))
                                    && ((bounds.center().y.0 - edge.0).abs() / scale - 24.).abs() < 2.
                            })
                            .unwrap_or_else(|| panic!("{corner}/{name}: focused display row must paint at the visible edge"));
                        let theme = crate::theme::vars::active_theme(cx);
                        (
                            row,
                            gpui::Rgba::from(theme.accent),
                            gpui::Rgba::from(theme.popover),
                        )
                    })
                    .unwrap();
                let image = cx.capture_screenshot(hovered).unwrap();
                let distance = |pixel: &image::Rgba<u8>, color: gpui::Rgba| {
                    pixel.0[..3]
                        .iter()
                        .zip([color.r, color.g, color.b])
                        .map(|(actual, expected)| (f32::from(*actual) - expected * 255.).abs())
                        .sum::<f32>()
                };
                for index in 0..3 {
                    let top = panel.top().0 + (8. + 36. * index as f32) * scale;
                    let left = (panel.left().0 + 14. * scale) as u32;
                    let right = left + (115. * scale) as u32;
                    assert!(
                        (top as u32..(top + 30. * scale) as u32).any(|y| (left..right)
                            .any(|x| distance(image.get_pixel(x, y), background) > 180.)),
                        "{corner}/{name}: display label {index} missing"
                    );
                }
                if name == "last" {
                    let mut fragments = 0;
                    for y in
                        panel.top().0.floor() as u32..(panel.top().0 + 4. * scale).ceil() as u32
                    {
                        let reference = image.get_pixel((panel.right().0 - 14. * scale) as u32, y);
                        for x in (panel.left().0 + 16. * scale).ceil() as u32
                            ..(panel.right().0 - 30. * scale).floor() as u32
                        {
                            let pixel = image.get_pixel(x, y);
                            let difference: u32 = pixel.0[..3]
                                .iter()
                                .zip(reference.0[..3].iter())
                                .map(|(actual, expected)| actual.abs_diff(*expected) as u32)
                                .sum();
                            fragments += usize::from(difference > 80);
                        }
                    }
                    assert_eq!(fragments, 0, "{corner}: clipped text at the top of the scrolled display menu, scale={scale}");
                    for y in panel.bottom().0.ceil() as u32
                        ..((f32::from(single.bottom()) - 8.) * scale).floor() as u32
                    {
                        let background =
                            image.get_pixel((f32::from(single.center().x) * scale) as u32, y);
                        for x in [single.left() + px(20.), single.right() - px(20.)] {
                            let pixel = image.get_pixel((f32::from(x) * scale) as u32, y);
                            let difference: u32 = pixel.0[..3]
                                .iter()
                                .zip(background.0[..3].iter())
                                .map(|(actual, expected)| actual.abs_diff(*expected) as u32)
                                .sum();
                            assert!(difference < 80, "{corner}: preview controls remain visible beneath the display menu, scale={scale}");
                        }
                    }
                }
                for (side, x, y) in [
                    (
                        "left",
                        row.left().0 - scale,
                        (row.top().0 + row.bottom().0) / 2.,
                    ),
                    ("right", row.right().0, (row.top().0 + row.bottom().0) / 2.),
                    (
                        "top",
                        (row.left().0 + row.right().0) / 2.,
                        row.top().0 - scale,
                    ),
                    (
                        "bottom",
                        (row.left().0 + row.right().0) / 2.,
                        row.bottom().0,
                    ),
                ] {
                    let mut visible = 0;
                    for dx in -1..=1 {
                        for dy in -1..=1 {
                            let pixel = image.get_pixel(
                                (x.floor() as i32 + dx) as u32,
                                (y.floor() as i32 + dy) as u32,
                            );
                            if distance(pixel, focus) < distance(pixel, background) {
                                visible += 1;
                            }
                        }
                    }
                    assert!(visible >= 3, "{corner}/{name}: {side} focus ring clipped: {visible} focus pixels, row={row:?}, scale={scale}");
                }
            }
            cx.update_window(hovered, |_, window, _| window.remove_window())
                .unwrap();
            settle(cx, preview);
        }
        for path in &paths[1..] {
            cx.update(|cx| CapturePreviewWindow::open(cx, path.clone()));
            settle(cx, preview);
            cx.update_window(preview, |_, window, _| {
                assert_eq!(window.scale_factor(), scale);
            })
            .unwrap();
        }
        await_preview_thumbnails(cx, preview);
        GEOMETRY.with_borrow(|geometry| assert_eq!(geometry["capture-previews"].len(), 4));
        let rendered = cx.capture_screenshot(preview).unwrap();
        for index in 0..4 {
            let bounds = measured("capture-previews", index);
            assert_eq!(bounds.size, size(px(200.), px(140.)));
            let top = if corner.starts_with("bottom") {
                3 - index
            } else {
                index
            };
            assert_eq!(bounds.origin, point(px(4.), px(4. + top as f32 * 152.)));
            let center = bounds.center();
            let pixel = rendered.get_pixel(
                (f32::from(center.x) * scale).round() as u32,
                (f32::from(center.y) * scale).round() as u32,
            );
            assert_eq!(
                pixel.0,
                colors[index + 1],
                "{corner}: newest four captures must remain in order"
            );
        }
        if corner.ends_with("right") {
            capture(cx, preview, output, &format!("preview-{corner}-stack"));
        }
        #[cfg(target_os = "macos")]
        if corner == "bottom-right" {
            let viewport = cx
                .update_window(preview, |_, window, _| window.viewport_size())
                .unwrap();
            let resize = |cx: &mut HeadlessAppContext, height| {
                cx.update_window(preview, |_, window, cx| {
                    window.resize(size(viewport.width, height));
                    window.bounds_changed(cx);
                    window.set_scale_factor(scale);
                })
                .unwrap();
                settle(cx, preview);
            };
            resize(cx, px(480.));
            assert_eq!(measured("capture-previews", 0).bottom(), px(476.));
            capture(cx, preview, output, "preview-short-work-area");

            event(
                cx,
                preview,
                PlatformInput::Scroll(gpui::ScrollEvent {
                    position: point(px(100.), px(240.)),
                    delta: gpui::ScrollDelta::Pixels(point(px(0.), px(240.))),
                    touch_phase: gpui::TouchPhase::Moved,
                    ..Default::default()
                }),
            );
            settle(cx, preview);
            let newest = measured("capture-previews", 3);
            assert_eq!(newest.origin, point(px(4.), px(4.)));
            let center = newest.center();
            let rendered = cx.capture_screenshot(preview).unwrap();
            assert_eq!(
                rendered
                    .get_pixel(
                        (f32::from(center.x) * scale).round() as u32,
                        (f32::from(center.y) * scale).round() as u32,
                    )
                    .0,
                colors[4]
            );
            capture(cx, preview, output, "preview-short-work-area-scrolled");
            resize(cx, viewport.height);
        }
        let before = cx.update(|cx| cx.windows());
        let position = measured("capture-previews", 3).center();
        cx.update_window(preview, |_, window, cx| {
            let press = MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 2,
                modifiers: Modifiers::none(),
                first_mouse: false,
            };
            window.dispatch_event(PlatformInput::MouseDown(press.clone()), cx);
            window.dispatch_event(PlatformInput::MouseDown(press), cx);
            assert!(
                cx.windows()
                    .iter()
                    .all(|handle| before.contains(handle)
                        || handle.downcast::<EditorWindow>().is_none()),
                "preview clicks must return before decoding and opening the editor"
            );
        })
        .unwrap();
        event(
            cx,
            preview,
            PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 2,
                modifiers: Modifiers::none(),
            }),
        );
        settle(cx, preview);
        GEOMETRY.with_borrow(|geometry| assert_eq!(geometry["capture-previews"].len(), 3));
        let editor = cx.update(|cx| {
            let mut opened = cx.windows().into_iter().filter(|handle| {
                !before.contains(handle) && handle.downcast::<EditorWindow>().is_some()
            });
            let editor = opened
                .next()
                .expect("double-click must open the selected capture in the editor");
            assert!(
                opened.next().is_none(),
                "repeated edit requests opened duplicate editors"
            );
            editor
        });
        let saved = cx
            .update_window(editor, |view, _, cx| {
                let editor = view.downcast::<EditorWindow>().unwrap();
                let editor = editor.read(cx);
                assert!(editor.history.current().is_empty());
                assert_eq!(editor.file_path, paths[4].to_string_lossy());
                editor.export_png().unwrap()
            })
            .unwrap();
        assert_eq!(
            image::load_from_memory(&saved).unwrap().to_rgba8(),
            image::open(&paths[4]).unwrap().to_rgba8()
        );
        cx.update_window(editor, |_, window, _| window.remove_window())
            .unwrap();
        cx.update(|cx| registry::close(WindowKind::CapturePreview, cx));
        assert!(paths.iter().all(|path| path.exists()));
    }
    for (case, name) in [
        ("default", "Default"),
        ("words", "Presentation background glow"),
        ("token", "PresentationBackgroundGlow"),
        (
            "long",
            "PresentationBackgroundGlowWithAnExceptionallyLongPresetNameForTesting",
        ),
    ] {
        cx.update(|cx| {
            crate::state::state(cx).config.update(|config| {
                config.preview.corner = "bottom-right".into();
                config.wallpaper.presets = vec![serde_json::from_value(serde_json::json!({
                    "id": "parity", "name": name,
                    "padding": 20, "corners": 0, "shadow": 0,
                }))
                .unwrap()];
                config.wallpaper.default_preset_id = Some("parity".into());
            });
            CapturePreviewWindow::open(cx, paths[0].clone());
        });
        let preview = cx
            .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
            .unwrap();
        cx.update_window(preview, |_, window, _| window.set_scale_factor(scale))
            .unwrap();
        settle(cx, preview);
        await_preview_thumbnails(cx, preview);
        let single = measured("capture-previews", 0);
        let view = cx
            .update_window(preview, |view, _, _| {
                view.downcast::<CapturePreviewWindow>().unwrap()
            })
            .unwrap();
        let hovered = cx
            .open_window(single_window_size, |window, cx| {
                window.set_scale_factor(scale);
                cx.new(|_| HoveredPreview {
                    preview: view.clone(),
                })
            })
            .unwrap()
            .into();
        settle(cx, hovered);
        hover(
            cx,
            hovered,
            f32::from(single.center().x),
            f32::from(single.top()) + 56.,
        );
        capture(cx, hovered, output, &format!("preview-polish-hover-{case}"));
        if native_tooltips {
            assert!(view.update(cx, |view, _| view.native_tooltip_active()));
            #[cfg(target_os = "macos")]
            {
                let (trigger, placement, gap) = view
                    .update(cx, |view, _| view.native_tooltip_anchor())
                    .unwrap();
                assert!(placement.is_above());
                assert!((trigger.center().x - single.center().x).abs() <= px(0.5));
                assert!((trigger.center().y - single.top() - px(56.)).abs() <= px(0.5));
                assert_eq!(
                    trigger.size.height,
                    px(crate::ui::chrome::PREVIEW_PILL_HEIGHT)
                );
                assert!(gap > px(0.) && gap <= px(8.));
            }
        } else {
            let tip = cx
                .update_window(hovered, |_, window, _| {
                    window.painted_quads().into_iter().find(|quad| {
                        let height = quad.bounds.size.height.0 / scale;
                        let top = quad.bounds.top().0 / scale;
                        (31. ..=70.).contains(&height)
                            && quad.bounds.size.width.0 / scale > 90.
                            && (f32::from(single.top()) + 68. ..=f32::from(single.top()) + 80.)
                                .contains(&top)
                    })
                })
                .unwrap()
                .expect("Polish tooltip must paint");
            let bounds = tip.bounds;
            assert!(
                bounds.left().0 >= f32::from(single.left()) * scale - 0.5
                    && bounds.right().0 <= f32::from(single.right()) * scale + 0.5
                    && bounds.top().0 >= f32::from(single.top()) * scale - 0.5
                    && bounds.bottom().0 <= f32::from(single.bottom()) * scale + 0.5,
                "{case}: Polish tooltip {bounds:?} must fit its preview {single:?}"
            );
        }
        {
            let before = cx.update(|cx| cx.windows());
            let position = point(single.center().x, single.top() + px(84.));
            event(
                cx,
                hovered,
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers: Modifiers::none(),
                }),
            );
            event(
                cx,
                hovered,
                PlatformInput::MouseDown(MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: Modifiers::none(),
                    first_mouse: false,
                }),
            );
            event(
                cx,
                hovered,
                PlatformInput::MouseUp(MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: Modifiers::none(),
                }),
            );
            let editor = cx.update(|cx| {
                cx.windows()
                    .into_iter()
                    .find(|handle| {
                        !before.contains(handle) && handle.downcast::<EditorWindow>().is_some()
                    })
                    .expect("Edit must remain clickable after the Polish tooltip")
            });
            cx.update_window(editor, |_, window, _| window.remove_window())
                .unwrap();
        }
        cx.update_window(hovered, |_, window, _| window.remove_window())
            .unwrap();
        cx.update(|cx| registry::close(WindowKind::CapturePreview, cx));
    }
    cx.update(|cx| {
        crate::state::state(cx)
            .config
            .update(|config| config.wallpaper = wallpaper);
        CapturePreviewWindow::open_video(cx, scratch.join("preview-video.poratake"), None);
    });
    let preview = cx
        .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
        .unwrap();
    cx.update_window(preview, |_, window, _| window.set_scale_factor(scale))
        .unwrap();
    settle(cx, preview);
    await_preview_thumbnails(cx, preview);
    let single = measured("capture-previews", 0);
    let view = cx
        .update_window(preview, |view, _, _| {
            view.downcast::<CapturePreviewWindow>().unwrap()
        })
        .unwrap();
    capture(cx, preview, output, "preview-video-idle");
    let idle = cx.capture_screenshot(preview).unwrap();
    let center = single.center();
    let background = idle.get_pixel(
        (f32::from(single.left() + px(20.)) * scale).round() as u32,
        (f32::from(center.y) * scale).round() as u32,
    );
    let visible_pixels = (-24..=24)
        .flat_map(|x| (-24..=24).map(move |y| (x, y)))
        .filter(|(x, y)| {
            let pixel = idle.get_pixel(
                (f32::from(center.x) * scale + *x as f32 * scale).round() as u32,
                (f32::from(center.y) * scale + *y as f32 * scale).round() as u32,
            );
            pixel.0[..3]
                .iter()
                .zip(background.0[..3].iter())
                .map(|(actual, expected)| actual.abs_diff(*expected) as u32)
                .sum::<u32>()
                > 80
        })
        .count();
    assert!(
        visible_pixels >= 20,
        "idle video fallback film icon must remain visible, found {visible_pixels} contrasting pixels"
    );
    let hovered = cx
        .open_window(single_window_size, |window, cx| {
            window.set_scale_factor(scale);
            cx.new(|_| HoveredPreview {
                preview: view.clone(),
            })
        })
        .unwrap()
        .into();
    settle(cx, hovered);
    for (name, x, y) in [("copy", 104., 56.), ("folder", 24., 120.)] {
        hover(
            cx,
            hovered,
            f32::from(single.center().x),
            f32::from(single.top()) + 100.,
        );
        cx.advance_clock(Duration::from_millis(600));
        settle(cx, hovered);
        if name == "copy" {
            let image = cx.capture_screenshot(hovered).unwrap();
            let center = single.center();
            let reference = image.get_pixel(
                (f32::from(single.left() + px(20.)) * scale).round() as u32,
                (f32::from(center.y) * scale).round() as u32,
            );
            for x in -24..=24 {
                let pixel = image.get_pixel(
                    (f32::from(center.x) * scale + x as f32 * scale).round() as u32,
                    (f32::from(center.y) * scale).round() as u32,
                );
                let difference: u32 = pixel.0[..3]
                    .iter()
                    .zip(reference.0[..3].iter())
                    .map(|(actual, expected)| actual.abs_diff(*expected) as u32)
                    .sum();
                assert!(
                    difference <= 24,
                    "video fallback film icon bleeds through the Copy/Edit gap at x offset {x}: {pixel:?}, reference={reference:?}"
                );
            }
        }
        hover(cx, hovered, x, f32::from(single.top()) + y);
        capture(cx, hovered, output, &format!("preview-video-hover-{name}"));
        if native_tooltips {
            assert!(view.update(cx, |view, _| view.native_tooltip_active()));
            continue;
        }
        let tips = cx
            .update_window(hovered, |_, window, _| {
                window
                    .painted_quads()
                    .into_iter()
                    .filter(|quad| {
                        let height = quad.bounds.size.height.0 / scale;
                        (31. ..=35.).contains(&height) && quad.bounds.size.width.0 / scale > 30.
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(
            tips.len(),
            1,
            "video {name}: exactly one tooltip must paint"
        );
        let bounds = tips[0].bounds;
        assert!(
            bounds.left().0 >= f32::from(single.left()) * scale - 0.5
                && bounds.right().0 <= f32::from(single.right()) * scale + 0.5
                && bounds.top().0 >= f32::from(single.top()) * scale - 0.5
                && bounds.bottom().0 <= f32::from(single.bottom()) * scale + 0.5,
            "video {name} tooltip {bounds:?} must fit its preview {single:?}"
        );
    }
    cx.update_window(hovered, |_, window, _| window.remove_window())
        .unwrap();
    cx.update(|cx| registry::close(WindowKind::CapturePreview, cx));
    cx.update(|cx| {
        crate::state::state(cx).config.update(|config| {
            config.preview.auto_dismiss = true;
            config.preview.auto_dismiss_seconds = 1.;
        });
        CapturePreviewWindow::open(cx, paths[0].clone());
    });
    let preview = cx
        .update(|cx| registry::handle(WindowKind::CapturePreview, cx))
        .expect("auto-dismiss preview window opened");
    settle(cx, preview);
    await_preview_thumbnails(cx, preview);
    cx.run_until_parked();
    cx.advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    assert!(!cx.update(|cx| registry::is_open(WindowKind::CapturePreview, cx)));
    assert!(paths.iter().all(|path| path.exists()));
    assert_eq!(
        crate::history_store::load_history()
            .into_iter()
            .map(|item| item.original_path)
            .collect::<Vec<_>>(),
        history
    );
    cx.update(|cx| {
        crate::state::state(cx)
            .config
            .update(|settings| settings.preview = config)
    });
    println!("capture preview: four corners, newest-four stack, editor handoff, pixels and auto-dismiss passed");
}
