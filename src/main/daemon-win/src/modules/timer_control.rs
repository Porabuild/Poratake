use crate::overlay::{
    add_key_handler, create_popup_window, default_wndproc, ensure_window_class, remove_key_handler,
    scale_for_dpi, to_wide,
};
use crate::panel::parse_color;
use crate::protocol::{Request, params, respond_error, respond_success, send_event};
use crate::router::{Module, Reply, method_not_found};
use crate::ui::run_on_ui;
use poratake_daemon_common::contract::{
    TIMER_CONTROL_CANCEL_EVENT, TIMER_CONTROL_COMPLETED_EVENT, TIMER_CONTROL_HEIGHT,
    TIMER_CONTROL_MODULE, TIMER_CONTROL_WIDTH, TimerControlMethod, TimerShowRequest,
};
use serde_json::json;
use std::cell::RefCell;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DT_CENTER, DT_SINGLELINE,
    DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FONT_CHARSET, FONT_CLIP_PRECISION,
    FONT_OUTPUT_PRECISION, FONT_QUALITY, FW_SEMIBOLD, FillRect, HFONT, InvalidateRect, PAINTSTRUCT,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, HWND_TOPMOST, KillTimer, LWA_ALPHA, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity, SetWindowPos, SetWindowTextW,
    ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_LBUTTONDOWN, WM_PAINT, WM_TIMER, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::{PCWSTR, w};

const CLASS_NAME: &str = "PoratakeTimerControl";
const CORNER_RADIUS: i32 = 10;
const COUNTDOWN_TIMER_ID: usize = 1;

struct TimerUiState {
    window: Option<HWND>,
    font: Option<HFONT>,
    remaining: i32,
    background: COLORREF,
    foreground: COLORREF,
    key_token: Option<usize>,
}

thread_local! {
    static STATE: RefCell<TimerUiState> = const { RefCell::new(TimerUiState {
        window: None,
        font: None,
        remaining: 0,
        background: COLORREF(0),
        foreground: COLORREF(0),
        key_token: None,
    }) };
}

unsafe extern "system" fn wndproc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            paint(window);
            LRESULT(0)
        }
        WM_TIMER => {
            handle_tick();
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            cancel();
            LRESULT(0)
        }
        _ => default_wndproc(window, message, wparam, lparam),
    }
}

fn paint(window: HWND) {
    let (font, remaining, background, foreground) = STATE.with(|state| {
        let state = state.borrow();
        (
            state.font,
            state.remaining,
            state.background,
            state.foreground,
        )
    });

    unsafe {
        let mut paint_struct = PAINTSTRUCT::default();
        let dc = BeginPaint(window, &mut paint_struct);

        let background_brush = CreateSolidBrush(background);
        FillRect(dc, &paint_struct.rcPaint, background_brush);
        let _ = DeleteObject(background_brush.into());

        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, foreground);

        let previous_font = font.map(|font| SelectObject(dc, font.into()));

        let text = to_wide(&format!("{remaining}s"));
        let mut rect = paint_struct.rcPaint;
        let mut buffer: Vec<u16> = text[..text.len() - 1].to_vec();
        DrawTextW(
            dc,
            &mut buffer,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        if let Some(previous) = previous_font {
            SelectObject(dc, previous);
        }

        let _ = EndPaint(window, &paint_struct);
    }
}

fn handle_tick() {
    let remaining = STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.remaining -= 1;
        state.remaining
    });

    if remaining > 0 {
        let window = STATE.with(|state| state.borrow().window);
        if let Some(window) = window {
            unsafe {
                let _ = InvalidateRect(Some(window), None, true);
            }
        }
        return;
    }

    teardown();
    send_event(TIMER_CONTROL_COMPLETED_EVENT, None);
}

fn cancel() {
    let was_visible = STATE.with(|state| state.borrow().window.is_some());
    if !was_visible {
        return;
    }

    teardown();
    send_event(TIMER_CONTROL_CANCEL_EVENT, None);
}

fn apply_timer_dpi_layout(window: HWND, x: i32, y: i32) {
    unsafe {
        let _ = SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            x,
            y,
            0,
            0,
            SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
        );
        let dpi = GetDpiForWindow(window).max(96);
        let width = scale_for_dpi(TIMER_CONTROL_WIDTH, dpi);
        let height = scale_for_dpi(TIMER_CONTROL_HEIGHT, dpi);
        let radius = scale_for_dpi(CORNER_RADIUS, dpi) * 2;
        let _ = SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE,
        );
        let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, radius, radius);
        let _ = crate::overlay::apply_window_region(window, region);
        let font_name = to_wide("Segoe UI");
        let font = CreateFontW(
            -scale_for_dpi(22, dpi),
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            FONT_CHARSET(0),
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            FONT_QUALITY(0),
            0,
            PCWSTR(font_name.as_ptr()),
        );
        if !font.is_invalid() {
            let previous = STATE.with(|state| state.borrow_mut().font.replace(font));
            if let Some(previous) = previous {
                let _ = DeleteObject(previous.into());
            }
        }
    }
}

fn show_panel(
    x: i32,
    y: i32,
    duration: i32,
    background: COLORREF,
    foreground: COLORREF,
) -> Result<(), String> {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.remaining = duration;
        state.background = background;
        state.foreground = foreground;
    });

    let existing = STATE.with(|state| state.borrow().window);
    if let Some(window) = existing {
        unsafe {
            apply_timer_dpi_layout(window, x, y);
            if SetTimer(Some(window), COUNTDOWN_TIMER_ID, 1000, None) == 0 {
                teardown();
                return Err("Failed to start the countdown timer".to_string());
            }
            let _ = InvalidateRect(Some(window), None, true);
        }
        return Ok(());
    }

    ensure_window_class(CLASS_NAME, Some(wndproc), None);

    let nominal = RECT {
        left: x,
        top: y,
        right: x + TIMER_CONTROL_WIDTH,
        bottom: y + TIMER_CONTROL_HEIGHT,
    };

    let ex_style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED;
    let Some(window) = create_popup_window(CLASS_NAME, ex_style, &nominal) else {
        teardown();
        return Err("Failed to create the timer control window".to_string());
    };

    unsafe {
        let _ = SetWindowTextW(window, w!("Poratake timer capture"));
        let _ = SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
        let _ = SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA);
        STATE.with(|state| {
            state.borrow_mut().window = Some(window);
        });
        apply_timer_dpi_layout(window, x, y);

        if SetTimer(Some(window), COUNTDOWN_TIMER_ID, 1000, None) == 0 {
            teardown();
            return Err("Failed to start the countdown timer".to_string());
        }
    }

    let token = match add_key_handler(VK_ESCAPE.0 as u32, cancel) {
        Ok(token) => token,
        Err(message) => {
            teardown();
            return Err(message);
        }
    };
    STATE.with(|state| {
        state.borrow_mut().key_token = Some(token);
    });
    unsafe {
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
    }
    Ok(())
}

fn teardown() {
    let (window, font, key_token) = STATE.with(|state| {
        let mut state = state.borrow_mut();
        (
            state.window.take(),
            state.font.take(),
            state.key_token.take(),
        )
    });

    if let Some(window) = window {
        unsafe {
            let _ = KillTimer(Some(window), COUNTDOWN_TIMER_ID);
            let _ = DestroyWindow(window);
        }
    }

    if let Some(font) = font {
        unsafe {
            let _ = DeleteObject(font.into());
        }
    }

    if let Some(token) = key_token {
        remove_key_handler(token);
    }
}

pub struct TimerControlModule;

impl Module for TimerControlModule {
    fn name(&self) -> &'static str {
        TIMER_CONTROL_MODULE
    }

    fn handle(&mut self, request: &Request) -> Reply {
        match TimerControlMethod::parse(&request.method) {
            Some(TimerControlMethod::Show) => {
                let params: TimerShowRequest = match params(request) {
                    Ok(params) => params,
                    Err(error) => return Reply::Now(Err(error)),
                };
                let (color, foreground_color) = match params.normalized_theme_colors() {
                    Ok(colors) => colors,
                    Err(error) => return Reply::Now(Err(("INVALID_PARAMS".into(), error))),
                };
                let (Some(background), Some(foreground)) = (
                    parse_color(Some(&color)),
                    parse_color(Some(&foreground_color)),
                ) else {
                    return Reply::Now(Err((
                        "INVALID_PARAMS".to_string(),
                        "show requires theme colors".to_string(),
                    )));
                };
                let request_id = request.id.clone();
                let duration = params.normalized_duration();

                run_on_ui(move || {
                    match show_panel(params.x, params.y, duration, background, foreground) {
                        Ok(()) => respond_success(&request_id, json!({ "visible": true })),
                        Err(message) => respond_error(&request_id, "UI_ERROR", &message),
                    }
                });

                Reply::Deferred
            }
            Some(TimerControlMethod::Hide) => {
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
    use serde_json::json;
    use std::collections::HashMap;

    fn show_request(params: Option<HashMap<String, serde_json::Value>>) -> Request {
        Request {
            id: "timer-theme".to_string(),
            module: "timer-control".to_string(),
            method: "show".to_string(),
            params,
        }
    }

    #[test]
    fn show_rejects_missing_or_invalid_theme_colors() {
        let mut module = TimerControlModule;
        let Reply::Now(result) = module.handle(&show_request(None)) else {
            panic!("missing timer request should respond immediately");
        };
        assert_eq!(
            result.expect_err("missing timer request").0,
            "INVALID_PARAMS"
        );

        let cases = [
            HashMap::from([
                ("x".to_string(), json!(100)),
                ("y".to_string(), json!(100)),
                ("duration".to_string(), json!(5)),
                ("color".to_string(), json!("invalid")),
                ("foregroundColor".to_string(), json!("#ffffff")),
            ]),
            HashMap::from([
                ("x".to_string(), json!(100)),
                ("y".to_string(), json!(100)),
                ("duration".to_string(), json!(5)),
                ("color".to_string(), json!("#000000")),
                ("foregroundColor".to_string(), json!("invalid")),
            ]),
        ];

        for params in cases {
            let mut module = TimerControlModule;
            let Reply::Now(result) = module.handle(&show_request(Some(params))) else {
                panic!("invalid theme colors should respond immediately");
            };
            assert_eq!(
                result,
                Err((
                    "INVALID_PARAMS".to_string(),
                    "show requires theme colors".to_string(),
                ))
            );
        }
    }
}
