use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
use herogpui::gpui;
use poratake_daemon_common::geometry::CaptureRect;

use crate::editor::window::EditorWindow;

use super::{capture, event, hover, point, px, settle, size, HeadlessAppContext, Modifiers, Path};

#[cfg(windows)]
use super::click;

mod annotation;
mod capture;
mod layout;
mod recording;
mod reopen;
mod video;
mod wallpaper;

pub(super) use annotation::screenshot;
#[cfg(windows)]
pub(super) use capture::scaled_selection_capture;
pub(super) use capture::{selection_captures, timer_captures};
pub(super) use layout::{
    balance_restoration, balanced_attachment_edges, framed_attachment_layout,
    large_attachment_preview, restored_pixelation, simple_inset_preview,
};
#[cfg(target_os = "macos")]
pub(super) use recording::accept_fixture_barrier;
pub(super) use recording::recording_preference_handoffs;
pub(super) use recording::wait_for_recording_start;
pub(super) use reopen::{fractional_annotation_draft, fractional_annotation_reopen};
#[cfg(target_os = "macos")]
pub(super) use reopen::{ordered_redaction_reopen, scaled_blackout_reopen};
#[cfg(any(windows, target_os = "macos"))]
pub(super) use video::video;
pub(super) use wallpaper::scaled_wallpaper_preview;

#[cfg(windows)]
struct DuplicateDisplayTarget;

#[cfg(windows)]
impl DuplicateDisplayTarget {
    fn enable() -> Self {
        crate::capture::DUPLICATE_DISPLAY_FOR_PARITY
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

#[cfg(windows)]
impl Drop for DuplicateDisplayTarget {
    fn drop(&mut self) {
        crate::capture::DUPLICATE_DISPLAY_FOR_PARITY
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(windows)]
fn select_all_in_one_mode(
    cx: &mut HeadlessAppContext,
    window: gpui::AnyWindowHandle,
    mode: crate::capture::all_in_one::Mode,
) {
    let modes = super::measured("all-in-one-controls", 0);
    let x = f32::from(modes.left())
        + f32::from(modes.size.width)
            * if mode == crate::capture::all_in_one::Mode::Record {
                0.75
            } else {
                0.25
            };
    click(cx, window, x, f32::from(modes.center().y));
}

pub(super) const SELECTED_RECT: CaptureRect = CaptureRect {
    x: 80,
    y: 90,
    width: 640,
    height: 360,
};

pub(super) fn editor_sizes(cx: &mut HeadlessAppContext, scratch: &Path) {
    let mut expected = None;
    for (index, width, height) in [(0, 1800, 900), (1, 320, 240), (2, 2200, 1200)] {
        let path = scratch.join(format!("editor-size-{index}.png"));
        image::RgbaImage::from_pixel(width, height, image::Rgba([64, 112, 192, 255]))
            .save(&path)
            .unwrap();
        assert!(cx.update(|cx| crate::open_editor_for(cx, path.to_str().unwrap())));
        let editor = cx.update(|cx| {
            cx.windows()
                .into_iter()
                .find(|handle| handle.downcast::<EditorWindow>().is_some())
                .unwrap()
        });
        settle(cx, editor);
        let viewport = cx
            .update_window(editor, |_, window, _| window.viewport_size())
            .unwrap();
        let actual = (f32::from(viewport.width), f32::from(viewport.height));
        assert_eq!(
            crate::config::window_state::get(crate::config::window_state::SCREENSHOT_EDITOR),
            Some(actual),
            "the first editor size must be remembered without requiring a resize"
        );
        if let Some(expected) = expected {
            assert_eq!(
                actual, expected,
                "opening another image must retain the editor size"
            );
        }
        expected = Some(actual);
        if index == 1 {
            cx.update_window(editor, |_, window, _| {
                window.resize(size(px(1300.), px(820.)))
            })
            .unwrap();
            settle(cx, editor);
            expected = Some((1300., 820.));
        }
        cx.update_window(editor, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
    }
    println!("editor initial and resized dimensions survive reopening different image sizes");
}

pub(super) fn area_picker(cx: &mut HeadlessAppContext) -> gpui::AnyWindowHandle {
    let picker = cx.update(|cx| crate::capture::overlay::parity_active_overlay(cx).unwrap());
    settle(cx, picker);
    picker
}

pub(super) fn select_area(cx: &mut HeadlessAppContext, picker: gpui::AnyWindowHandle) {
    select_area_rect(cx, picker, SELECTED_RECT);
}

fn select_area_rect(cx: &mut HeadlessAppContext, picker: gpui::AnyWindowHandle, rect: CaptureRect) {
    let scale = cx
        .update_window(picker, |_, window, _| window.scale_factor())
        .unwrap();
    assert_eq!(scale, 2.);
    let scale = crate::capture::overlay::capture_coordinate_scale(scale);
    let start = point(px(rect.x as f32 / scale), px(rect.y as f32 / scale));
    let end = point(
        px((rect.x + rect.width) as f32 / scale),
        px((rect.y + rect.height) as f32 / scale),
    );
    let drag = point(
        px((rect.x + rect.width - 20) as f32 / scale),
        px((rect.y + rect.height - 20) as f32 / scale),
    );
    for input in [
        PlatformInput::MouseDown(MouseDownEvent {
            position: start,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Modifiers::none(),
            first_mouse: false,
        }),
        PlatformInput::MouseMove(MouseMoveEvent {
            position: drag,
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
        event(cx, picker, input);
    }
}

pub(super) fn verify_saved_capture(
    cx: &mut HeadlessAppContext,
    output: &Path,
    captures: &Path,
    expected: (CaptureRect, [u8; 4]),
    name: &str,
) {
    let editor = open_verified_capture_editor(cx, output, captures, expected, name);
    cx.update_window(editor.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}

fn open_verified_capture_editor(
    cx: &mut HeadlessAppContext,
    output: &Path,
    captures: &Path,
    expected: (CaptureRect, [u8; 4]),
    name: &str,
) -> gpui::WindowHandle<EditorWindow> {
    let files: Vec<_> = std::fs::read_dir(captures)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "{name}: exactly one capture must be saved");
    let path = &files[0];
    assert_eq!(
        path.parent().unwrap().canonicalize().unwrap(),
        captures.canonicalize().unwrap()
    );
    assert!(
        cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter_map(|window| window.downcast::<EditorWindow>())
                .all(|editor| Path::new(&editor.read(cx).unwrap().file_path) != path)
        }),
        "{name}: capturing must show a preview without opening an editor"
    );
    let preview = cx
        .update(|cx| {
            crate::windows::registry::handle(
                crate::windows::registry::WindowKind::CapturePreview,
                cx,
            )
        })
        .expect("capturing with previews enabled must open its preview");
    cx.update_window(preview, |_, window, _| window.set_scale_factor(1.))
        .unwrap();
    settle(cx, preview);
    let position = super::measured("capture-previews", 0).center();
    event(
        cx,
        preview,
        PlatformInput::MouseDown(MouseDownEvent {
            position,
            button: MouseButton::Left,
            click_count: 2,
            modifiers: Modifiers::none(),
            first_mouse: false,
        }),
    );
    if cx.update(|cx| cx.windows().contains(&preview)) {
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
    }
    cx.advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    let editor = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|window| window.downcast::<EditorWindow>())
            .find(|editor| Path::new(&editor.read(cx).unwrap().file_path) == path)
            .unwrap()
    });
    let saved = image::open(path).unwrap().to_rgba8();
    assert_eq!(
        saved.dimensions(),
        (expected.0.width as u32, expected.0.height as u32)
    );
    assert!(
        saved.pixels().all(|pixel| pixel.0 == expected.1),
        "{name}: incorrect live or frozen pixels"
    );
    assert!(crate::history_store::load_history()
        .iter()
        .any(|item| Path::new(&item.original_path) == path));
    let preview = cx.update(|cx| editor.read(cx).unwrap().export_png().unwrap());
    assert_eq!(image::load_from_memory(&preview).unwrap().to_rgba8(), saved);
    let window = editor.into();
    cx.update_window(window, |_, window, _| {
        window.resize(size(px(1280.), px(738.)));
        window.set_scale_factor(1.);
    })
    .unwrap();
    settle(cx, window);
    hover(cx, window, 20., 700.);
    capture(cx, window, output, name);
    editor
}
