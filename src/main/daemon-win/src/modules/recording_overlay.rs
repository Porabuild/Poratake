use super::window_selector::window_bounds;
use crate::overlay::{
    create_popup_window, default_wndproc, disable_window_transitions, ensure_window_class,
    rect_height, rect_width, scale_for_dpi,
};
use crate::panel::parse_color;
use crate::protocol::{Request, params as parse_params, respond_error, respond_success};
use crate::router::{Module, Reply, method_not_found};
use crate::ui::run_on_ui;
use poratake_daemon_common::contract::{
    RECORDING_OVERLAY_MODULE, RecordingOverlayMethod, RecordingOverlayShowWindowRequest,
};
use poratake_daemon_common::geometry::CaptureRect;
use serde_json::json;
use std::cell::RefCell;
use std::ffi::c_void;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CombineRgn, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, EndPaint, FillRect,
    PAINTSTRUCT, RGN_DIFF,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, DestroyWindow, EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_FOREGROUND,
    GetWindowThreadProcessId, HTTRANSPARENT, HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible,
    LWA_ALPHA, OBJID_WINDOW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    WDA_EXCLUDEFROMCAPTURE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_NCHITTEST, WM_PAINT,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};

const HIGHLIGHT_CLASS_NAME: &str = "PoratakeRecordingHighlight";
const HIGHLIGHT_THICKNESS: i32 = 1;
const HIGHLIGHT_GAP: i32 = 1;
const HIGHLIGHT_RADIUS: i32 = 8;
const HIGHLIGHT_FALLBACK: COLORREF = COLORREF(0x00EF_9288);

enum OverlayWindowError {
    Create,
    ContentProtection,
}

struct WindowHighlight {
    target: HWND,
    frame: HWND,
    hook: HWINEVENTHOOK,
    insert_after: HWND,
    last_ring: Option<(i32, i32, i32, i32)>,
}

thread_local! {
    static HIGHLIGHT: RefCell<Option<WindowHighlight>> = const { RefCell::new(None) };
    static HIGHLIGHT_COLOR: RefCell<COLORREF> = const { RefCell::new(HIGHLIGHT_FALLBACK) };
}

unsafe extern "system" fn highlight_wndproc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }

    if message == WM_PAINT {
        paint(window, HIGHLIGHT_COLOR.with(|color| *color.borrow()));
        return LRESULT(0);
    }

    default_wndproc(window, message, wparam, lparam)
}

fn paint(window: HWND, color: COLORREF) {
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(window, &mut paint);
        let brush = CreateSolidBrush(color);
        FillRect(dc, &paint.rcPaint, brush);
        let _ = DeleteObject(brush.into());
        let _ = EndPaint(window, &paint);
    }
}

/// The ring sits just outside the window with a hair of breathing room, so it
/// points at the window without touching or covering a pixel of it.
fn highlight_frame(bounds: RECT, inset: i32) -> RECT {
    RECT {
        left: bounds.left - inset,
        top: bounds.top - inset,
        right: bounds.right + inset,
        bottom: bounds.bottom + inset,
    }
}

struct HighlightMetrics {
    inset: i32,
    thickness: i32,
    radius: i32,
}

fn highlight_metrics(window: HWND) -> HighlightMetrics {
    let dpi = unsafe { GetDpiForWindow(window) };
    let scaled = |value: i32| scale_for_dpi(value, dpi).max(1);
    let thickness = scaled(HIGHLIGHT_THICKNESS);

    HighlightMetrics {
        inset: thickness + scaled(HIGHLIGHT_GAP),
        thickness,
        radius: scaled(HIGHLIGHT_RADIUS),
    }
}

fn apply_ring(window: HWND, width: i32, height: i32, metrics: &HighlightMetrics) -> bool {
    let diameter = metrics.radius * 2;
    let inner_diameter = ((metrics.radius - metrics.thickness).max(0)) * 2;

    unsafe {
        let outer = CreateRoundRectRgn(0, 0, width + 1, height + 1, diameter, diameter);
        let inner = CreateRoundRectRgn(
            metrics.thickness,
            metrics.thickness,
            width - metrics.thickness + 1,
            height - metrics.thickness + 1,
            inner_diameter,
            inner_diameter,
        );
        if outer.is_invalid() || inner.is_invalid() {
            let _ = DeleteObject(outer.into());
            let _ = DeleteObject(inner.into());
            return false;
        }

        let combined = CombineRgn(Some(outer), Some(outer), Some(inner), RGN_DIFF);
        let _ = DeleteObject(inner.into());
        if combined == windows::Win32::Graphics::Gdi::RGN_ERROR {
            let _ = DeleteObject(outer.into());
            return false;
        }
        crate::overlay::apply_window_region(window, outer)
    }
}

fn is_trackable(window: HWND) -> bool {
    unsafe {
        IsWindow(Some(window)).as_bool()
            && IsWindowVisible(window).as_bool()
            && !IsIconic(window).as_bool()
    }
}

fn place_frame(
    target: HWND,
    frame: HWND,
    insert_after: HWND,
    last_ring: &mut Option<(i32, i32, i32, i32)>,
) {
    let bounds = window_bounds(target).filter(|_| is_trackable(target));
    let Some(bounds) = bounds else {
        unsafe {
            let _ = ShowWindow(frame, SW_HIDE);
        }
        return;
    };

    let metrics = highlight_metrics(target);
    let rect = highlight_frame(bounds, metrics.inset);
    let width = rect_width(&rect).max(0);
    let height = rect_height(&rect).max(0);
    let insert_after = unsafe {
        if IsWindow(Some(insert_after)).as_bool() {
            insert_after
        } else {
            HWND_TOPMOST
        }
    };
    let ring_key = (width, height, metrics.thickness, metrics.radius);
    let size_changed = *last_ring != Some(ring_key);

    unsafe {
        let mut flags = SWP_NOACTIVATE;
        if !size_changed {
            flags |= windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE;
        }
        let positioned = SetWindowPos(
            frame,
            Some(insert_after),
            rect.left,
            rect.top,
            width,
            height,
            flags,
        )
        .is_ok();
        if size_changed && apply_ring(frame, width, height, &metrics) && positioned {
            *last_ring = Some(ring_key);
        }
        let _ = ShowWindow(frame, SW_SHOWNOACTIVATE);
    }
}

unsafe extern "system" fn highlight_event(
    _hook: HWINEVENTHOOK,
    _event: u32,
    window: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != CHILDID_SELF as i32 {
        return;
    }

    HIGHLIGHT.with(|state| {
        let mut state = state.borrow_mut();
        let Some(highlight) = state.as_mut() else {
            return;
        };
        if highlight.target != window {
            return;
        }
        place_frame(
            highlight.target,
            highlight.frame,
            highlight.insert_after,
            &mut highlight.last_ring,
        );
    });
}

fn create_frame_window() -> Result<HWND, OverlayWindowError> {
    let styles =
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT;
    let window = create_popup_window(HIGHLIGHT_CLASS_NAME, styles, &RECT::default())
        .ok_or(OverlayWindowError::Create)?;

    let _ = disable_window_transitions(window);
    unsafe {
        let _ = SetLayeredWindowAttributes(window, COLORREF(0), u8::MAX, LWA_ALPHA);
        if SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE).is_err() {
            let _ = DestroyWindow(window);
            return Err(OverlayWindowError::ContentProtection);
        }
    }

    Ok(window)
}

fn show_window_highlight(
    target: HWND,
    color: COLORREF,
    insert_after: Option<HWND>,
) -> Result<bool, OverlayWindowError> {
    teardown();
    HIGHLIGHT_COLOR.with(|current| *current.borrow_mut() = color);
    if !is_trackable(target) {
        return Ok(false);
    }
    ensure_window_class(HIGHLIGHT_CLASS_NAME, Some(highlight_wndproc), None);

    let frame = create_frame_window()?;
    let insert_after = insert_after.unwrap_or(HWND_TOPMOST);

    let mut process = 0u32;
    let thread = unsafe { GetWindowThreadProcessId(target, Some(&mut process)) };
    // Out-of-context hooks are delivered on this thread's message loop, which is
    // the same UI thread that owns the frame window.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_OBJECT_LOCATIONCHANGE,
            None,
            Some(highlight_event),
            process,
            thread,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };

    let mut last_ring = None;
    place_frame(target, frame, insert_after, &mut last_ring);
    HIGHLIGHT.with(|state| {
        *state.borrow_mut() = Some(WindowHighlight {
            target,
            frame,
            hook,
            insert_after,
            last_ring,
        });
    });
    Ok(true)
}

fn teardown() {
    let highlight = HIGHLIGHT.with(|state| state.borrow_mut().take());
    let Some(highlight) = highlight else {
        return;
    };
    unsafe {
        let _ = UnhookWinEvent(highlight.hook);
        let _ = DestroyWindow(highlight.frame);
    }
}

pub struct RecordingOverlayModule;

impl RecordingOverlayModule {
    pub fn new() -> Self {
        Self
    }
}

impl Module for RecordingOverlayModule {
    fn name(&self) -> &'static str {
        RECORDING_OVERLAY_MODULE
    }

    fn handle(&mut self, request: &Request) -> Reply {
        match RecordingOverlayMethod::parse(&request.method) {
            Some(RecordingOverlayMethod::Show) => {
                let Ok(rect): Result<CaptureRect, _> = parse_params(request) else {
                    return Reply::Now(Err((
                        "INVALID_PARAMS".to_string(),
                        "show requires x, y, width, height".to_string(),
                    )));
                };

                if !rect.has_positive_size() {
                    return Reply::Now(Err((
                        "INVALID_PARAMS".to_string(),
                        "show requires positive width and height".to_string(),
                    )));
                }

                let request_id = request.id.clone();
                run_on_ui(move || {
                    teardown();
                    respond_success(&request_id, json!({ "visible": false }));
                });
                Reply::Deferred
            }
            Some(RecordingOverlayMethod::ShowWindow) => {
                let Ok(params): Result<RecordingOverlayShowWindowRequest, _> =
                    parse_params(request)
                else {
                    return Reply::Now(Err((
                        "INVALID_PARAMS".to_string(),
                        "showWindow requires windowId".to_string(),
                    )));
                };

                let color = parse_color(params.color.as_deref()).unwrap_or(HIGHLIGHT_FALLBACK);
                let request_id = request.id.clone();
                run_on_ui(move || {
                    let target = HWND(params.window_id as isize as *mut c_void);
                    let insert_after = params
                        .below_window_id
                        .map(|handle| HWND(handle as isize as *mut c_void));
                    match show_window_highlight(target, color, insert_after) {
                        Ok(shown) => {
                            respond_success(&request_id, json!({ "visible": shown }));
                        }
                        Err(OverlayWindowError::Create) => {
                            respond_error(
                                &request_id,
                                "WINDOW_ERROR",
                                "Failed to create recording highlight window",
                            );
                        }
                        Err(OverlayWindowError::ContentProtection) => {
                            respond_error(
                                &request_id,
                                "CONTENT_PROTECTION_ERROR",
                                "Failed to protect recording highlight window",
                            );
                        }
                    }
                });
                Reply::Deferred
            }
            Some(RecordingOverlayMethod::Hide) => {
                let request_id = request.id.clone();
                run_on_ui(move || {
                    teardown();
                    respond_success(&request_id, json!({ "visible": false }));
                });
                Reply::Deferred
            }
            None => method_not_found(&request.method),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_theme_accent_into_a_colorref() {
        assert_eq!(
            parse_color(Some("#8892ef")).map(|color| color.0),
            Some(0x00EF_9288)
        );
        assert_eq!(
            parse_color(Some("5F6CD9")).map(|color| color.0),
            Some(0x00D9_6C5F)
        );
    }

    #[test]
    fn falls_back_when_the_accent_is_unusable() {
        assert_eq!(
            parse_color(None).unwrap_or(HIGHLIGHT_FALLBACK),
            HIGHLIGHT_FALLBACK
        );
        assert_eq!(
            parse_color(Some("#fff")).unwrap_or(HIGHLIGHT_FALLBACK),
            HIGHLIGHT_FALLBACK
        );
        assert_eq!(
            parse_color(Some("#zzzzzz")).unwrap_or(HIGHLIGHT_FALLBACK),
            HIGHLIGHT_FALLBACK
        );
    }

    #[test]
    fn frames_the_window_without_touching_it() {
        let bounds = RECT {
            left: 100,
            top: 200,
            right: 500,
            bottom: 600,
        };
        let frame = highlight_frame(bounds, 2);

        assert_eq!(frame.left, bounds.left - 2);
        assert_eq!(frame.top, bounds.top - 2);
        assert_eq!(frame.right, bounds.right + 2);
        assert_eq!(frame.bottom, bounds.bottom + 2);
    }

    #[test]
    fn frame_grows_by_the_inset_on_every_side() {
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 40,
            bottom: 30,
        };
        let frame = highlight_frame(bounds, 3);

        assert_eq!(rect_width(&frame), rect_width(&bounds) + 6);
        assert_eq!(rect_height(&frame), rect_height(&bounds) + 6);
    }

    #[test]
    fn highlight_never_owns_pointer_input() {
        let result = unsafe {
            highlight_wndproc(
                HWND::default(),
                WM_NCHITTEST,
                WPARAM::default(),
                LPARAM::default(),
            )
        };

        assert_eq!(result, LRESULT(HTTRANSPARENT as isize));
    }
}
