use crate::overlay::{
    apply_round_region, create_popup_window, create_ui_font, default_wndproc,
    disable_window_transitions, ensure_window_class, rect_height, rect_width, scale_for_dpi,
};
use crate::panel::{
    BUTTON_TEXT, BUTTON_TEXT_ON_FILL, PANEL_ALPHA, PANEL_BACKGROUND, PANEL_FONT_SIZE,
    PANEL_FONT_WEIGHT, PRIMARY_BUTTON, draw_label, draw_pill, paint_buffered, parse_color,
};
use crate::ui::run_on_ui;
use poratake_daemon_common::contract::{normalize_replay_hud_corner, normalize_replay_hud_mode};
use std::cell::RefCell;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetMonitorInfoW, HFONT, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, HTTRANSPARENT, HWND_TOPMOST, KillTimer, LWA_ALPHA, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_NCHITTEST, WM_PAINT, WM_TIMER, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};

const HUD_CLASS_NAME: &str = "PoratakeInstantReplayHud";
const FLASH_TIMER_ID: usize = 1;
const FLASH_DURATION_MS: u32 = 2_500;
const HUD_MARGIN: i32 = 16;
const HUD_HEIGHT: i32 = 32;
const HUD_RADIUS: i32 = 16;
const HUD_MIN_WIDTH: i32 = 128;
const HUD_MAX_WIDTH: i32 = 248;
const HUD_CHAR_WIDTH: i32 = 7;
const HUD_HORIZONTAL_PADDING: i32 = 36;
const DEFAULT_DPI: u32 = 96;
const LIGHT_BACKGROUND: COLORREF = COLORREF(0x00F5_F5F5);
const LIGHT_TEXT: COLORREF = COLORREF(0x001E_1E1E);
const DARK_BORDER: COLORREF = COLORREF(0x0038_3838);
const LIGHT_BORDER: COLORREF = COLORREF(0x00D8_D8D8);
const ACCENT_FALLBACK: COLORREF = PRIMARY_BUTTON[0];
const SAVED_LABEL: &str = "\u{2713} Clip saved";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HudMode {
    PillAndToast,
    ToastOnly,
    SoundOnly,
    Off,
}

impl HudMode {
    pub fn parse(value: &str) -> Self {
        match normalize_replay_hud_mode(value) {
            "toast-only" => Self::ToastOnly,
            "sound-only" => Self::SoundOnly,
            "off" => Self::Off,
            _ => Self::PillAndToast,
        }
    }

    pub fn shows_toast(self) -> bool {
        matches!(self, Self::PillAndToast | Self::ToastOnly)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HudCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl HudCorner {
    pub fn parse(value: &str) -> Self {
        match normalize_replay_hud_corner(value) {
            "top-left" => Self::TopLeft,
            "bottom-left" => Self::BottomLeft,
            "bottom-right" => Self::BottomRight,
            _ => Self::TopRight,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlashAction {
    Preserve,
    Start,
    Clear,
}

#[derive(Clone, Debug)]
pub struct HudUpdate {
    pub visible: bool,
    pub mode: HudMode,
    pub corner: HudCorner,
    pub armed_label: String,
    pub toast_label: Option<String>,
    pub flash: FlashAction,
    pub dark: bool,
    pub accent_color: Option<String>,
    pub monitor_point: POINT,
}

struct HudUiState {
    window: Option<HWND>,
    font: Option<HFONT>,
    dpi: u32,
    visible: bool,
    mode: HudMode,
    corner: HudCorner,
    armed_label: String,
    toast_label: Option<String>,
    saved_flash: bool,
    dark: bool,
    accent: COLORREF,
    monitor_point: POINT,
}

impl HudUiState {
    const fn empty() -> Self {
        Self {
            window: None,
            font: None,
            dpi: DEFAULT_DPI,
            visible: false,
            mode: HudMode::PillAndToast,
            corner: HudCorner::TopRight,
            armed_label: String::new(),
            toast_label: None,
            saved_flash: false,
            dark: true,
            accent: ACCENT_FALLBACK,
            monitor_point: POINT { x: 0, y: 0 },
        }
    }

    fn active_label(&self) -> &str {
        if self.saved_flash {
            return self.toast_label.as_deref().unwrap_or(SAVED_LABEL);
        }
        if self.armed_label.is_empty() {
            return "\u{25CF} Replay 30s";
        }
        &self.armed_label
    }
}

thread_local! {
    static HUD_STATE: RefCell<HudUiState> = const { RefCell::new(HudUiState::empty()) };
}

pub fn format_armed_label(buffer_duration_seconds: u32) -> String {
    if buffer_duration_seconds < 60 {
        return format!("\u{25CF} Replay {buffer_duration_seconds}s");
    }
    let minutes = buffer_duration_seconds / 60;
    if buffer_duration_seconds.is_multiple_of(60) {
        return format!("\u{25CF} Replay {minutes}m");
    }
    let seconds = buffer_duration_seconds % 60;
    format!("\u{25CF} Replay {minutes}m {seconds}s")
}

pub fn apply(update: HudUpdate) {
    run_on_ui(move || {
        let _ = apply_on_ui(update);
    });
}

pub fn apply_with_callback(
    update: HudUpdate,
    callback: impl FnOnce(Result<bool, String>) + Send + 'static,
) {
    run_on_ui(move || {
        callback(apply_on_ui(update));
    });
}

pub fn hide() {
    run_on_ui(teardown_on_ui);
}

fn should_display(visible: bool, mode: HudMode, saved_flash: bool) -> bool {
    if !visible {
        return false;
    }
    match mode {
        HudMode::PillAndToast => true,
        HudMode::ToastOnly => saved_flash,
        HudMode::SoundOnly | HudMode::Off => false,
    }
}

fn pill_logical_width(label: &str) -> i32 {
    let estimated = label.chars().count() as i32 * HUD_CHAR_WIDTH + HUD_HORIZONTAL_PADDING;
    estimated.clamp(HUD_MIN_WIDTH, HUD_MAX_WIDTH)
}

fn hud_rect_for_corner(
    work_area: RECT,
    corner: HudCorner,
    width: i32,
    height: i32,
    margin: i32,
) -> RECT {
    let left = match corner {
        HudCorner::TopLeft | HudCorner::BottomLeft => work_area.left + margin,
        HudCorner::TopRight | HudCorner::BottomRight => work_area.right - margin - width,
    };
    let top = match corner {
        HudCorner::TopLeft | HudCorner::TopRight => work_area.top + margin,
        HudCorner::BottomLeft | HudCorner::BottomRight => work_area.bottom - margin - height,
    };
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

fn contrasting_text_color(background: COLORREF) -> COLORREF {
    let red = background.0 & 0xFF;
    let green = (background.0 >> 8) & 0xFF;
    let blue = (background.0 >> 16) & 0xFF;
    let luminance = red * 299 + green * 587 + blue * 114;
    if luminance >= 165_000 {
        LIGHT_TEXT
    } else {
        BUTTON_TEXT_ON_FILL
    }
}

fn monitor_dpi(monitor: windows::Win32::Graphics::Gdi::HMONITOR, window: Option<HWND>) -> u32 {
    let mut dpi_x = 0_u32;
    let mut dpi_y = 0_u32;
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok()
        && dpi_x >= DEFAULT_DPI
    {
        return dpi_x;
    }
    if let Some(window) = window {
        return unsafe { GetDpiForWindow(window) }.max(DEFAULT_DPI);
    }
    DEFAULT_DPI
}

fn monitor_work_area_and_dpi(anchor_point: POINT, window: Option<HWND>) -> (RECT, u32) {
    let monitor = unsafe { MonitorFromPoint(anchor_point, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let work_area = if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        info.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    };
    (work_area, monitor_dpi(monitor, window))
}

unsafe extern "system" fn hud_wndproc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_PAINT => {
            paint_hud(window);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == FLASH_TIMER_ID => {
            handle_flash_expired();
            LRESULT(0)
        }
        _ => default_wndproc(window, message, wparam, lparam),
    }
}

fn paint_hud(window: HWND) {
    let (font, dpi, label, saved_flash, dark, accent) = HUD_STATE.with(|state| {
        let state = state.borrow();
        (
            state.font,
            state.dpi,
            state.active_label().to_string(),
            state.saved_flash,
            state.dark,
            state.accent,
        )
    });

    let (fill_color, border_color, text_color) = match (saved_flash, dark) {
        (true, _) => (accent, accent, contrasting_text_color(accent)),
        (false, true) => (PANEL_BACKGROUND, DARK_BORDER, BUTTON_TEXT),
        (false, false) => (LIGHT_BACKGROUND, LIGHT_BORDER, LIGHT_TEXT),
    };

    paint_buffered(window, font, |dc, client| {
        let radius = scale_for_dpi(HUD_RADIUS, dpi);
        if saved_flash {
            draw_pill(dc, client, radius, fill_color);
        } else {
            draw_pill(dc, client, radius, border_color);
            let inset = scale_for_dpi(1, dpi).max(1);
            let inner = RECT {
                left: client.left + inset,
                top: client.top + inset,
                right: client.right - inset,
                bottom: client.bottom - inset,
            };
            draw_pill(dc, inner, (radius - inset).max(1), fill_color);
        }
        draw_label(dc, &label, client, text_color);
    });
}

fn handle_flash_expired() {
    let (window, keep_visible) = HUD_STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.saved_flash = false;
        state.toast_label = None;
        let keep_visible = should_display(state.visible, state.mode, false);
        (state.window, keep_visible)
    });

    let Some(window) = window else {
        return;
    };
    unsafe {
        let _ = KillTimer(Some(window), FLASH_TIMER_ID);
    }
    if !keep_visible {
        unsafe {
            let _ = ShowWindow(window, SW_HIDE);
        }
        return;
    }
    position_and_repaint(window);
}

fn ensure_hud_window(initial_rect: &RECT) -> Result<HWND, String> {
    if let Some(existing) = HUD_STATE.with(|state| state.borrow().window) {
        return Ok(existing);
    }

    ensure_window_class(HUD_CLASS_NAME, Some(hud_wndproc), None);
    let ex_style =
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED;
    let window = create_popup_window(HUD_CLASS_NAME, ex_style, initial_rect)
        .ok_or_else(|| "Failed to create instant replay HUD window".to_string())?;
    let _ = disable_window_transitions(window);
    unsafe {
        let _ = SetLayeredWindowAttributes(window, COLORREF(0), PANEL_ALPHA, LWA_ALPHA);
        if SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE).is_err() {
            let _ = DestroyWindow(window);
            return Err("Failed to exclude instant replay HUD from capture".to_string());
        }
    }

    HUD_STATE.with(|state| {
        state.borrow_mut().window = Some(window);
    });
    Ok(window)
}

fn ensure_font_for_dpi(dpi: u32) {
    HUD_STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.font.is_some() && state.dpi == dpi {
            return;
        }
        if let Some(previous) = state.font.take() {
            unsafe {
                let _ = DeleteObject(previous.into());
            }
        }
        state.font = Some(create_ui_font(dpi, PANEL_FONT_SIZE, PANEL_FONT_WEIGHT));
        state.dpi = dpi;
    });
}

fn position_and_repaint(window: HWND) {
    let (anchor_point, corner, label) = HUD_STATE.with(|state| {
        let state = state.borrow();
        (
            state.monitor_point,
            state.corner,
            state.active_label().to_string(),
        )
    });

    let (work_area, dpi) = monitor_work_area_and_dpi(anchor_point, Some(window));
    ensure_font_for_dpi(dpi);

    let width = scale_for_dpi(pill_logical_width(&label), dpi);
    let height = scale_for_dpi(HUD_HEIGHT, dpi);
    let margin = scale_for_dpi(HUD_MARGIN, dpi);
    let radius = scale_for_dpi(HUD_RADIUS, dpi);
    let rect = hud_rect_for_corner(work_area, corner, width, height, margin);

    unsafe {
        let _ = SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            rect.left,
            rect.top,
            rect_width(&rect),
            rect_height(&rect),
            SWP_NOACTIVATE,
        );
    }
    apply_round_region(window, radius);
    unsafe {
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        let _ = InvalidateRect(Some(window), None, false);
    }
}

fn apply_on_ui(update: HudUpdate) -> Result<bool, String> {
    if !update.visible || matches!(update.mode, HudMode::SoundOnly | HudMode::Off) {
        teardown_on_ui();
        return Ok(false);
    }

    let accent = parse_color(update.accent_color.as_deref()).unwrap_or(ACCENT_FALLBACK);
    let (show_now, start_timer, clear_timer, label, monitor_point, corner) =
        HUD_STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.visible = update.visible;
            state.mode = update.mode;
            state.corner = update.corner;
            state.armed_label = update.armed_label;
            state.dark = update.dark;
            state.accent = accent;
            state.monitor_point = update.monitor_point;
            let (start_timer, clear_timer) = match update.flash {
                FlashAction::Start if update.mode.shows_toast() => {
                    state.saved_flash = true;
                    state.toast_label = update.toast_label;
                    (true, false)
                }
                FlashAction::Start | FlashAction::Clear => {
                    state.saved_flash = false;
                    state.toast_label = None;
                    (false, true)
                }
                FlashAction::Preserve => (false, false),
            };
            let show_now = should_display(state.visible, state.mode, state.saved_flash);
            (
                show_now,
                start_timer,
                clear_timer,
                state.active_label().to_string(),
                state.monitor_point,
                state.corner,
            )
        });

    if !show_now {
        if let Some(window) = HUD_STATE.with(|state| state.borrow().window) {
            unsafe {
                let _ = KillTimer(Some(window), FLASH_TIMER_ID);
                let _ = ShowWindow(window, SW_HIDE);
            }
        }
        return Ok(false);
    }

    let (work_area, dpi) = monitor_work_area_and_dpi(monitor_point, None);
    let initial_rect = hud_rect_for_corner(
        work_area,
        corner,
        scale_for_dpi(pill_logical_width(&label), dpi),
        scale_for_dpi(HUD_HEIGHT, dpi),
        scale_for_dpi(HUD_MARGIN, dpi),
    );
    let window = ensure_hud_window(&initial_rect)?;
    if clear_timer {
        unsafe {
            let _ = KillTimer(Some(window), FLASH_TIMER_ID);
        }
    }
    if start_timer {
        unsafe {
            let _ = SetTimer(Some(window), FLASH_TIMER_ID, FLASH_DURATION_MS, None);
        }
    }
    position_and_repaint(window);
    Ok(true)
}

fn teardown_on_ui() {
    let (window, font) = HUD_STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.visible = false;
        state.saved_flash = false;
        state.toast_label = None;
        state.dpi = DEFAULT_DPI;
        (state.window.take(), state.font.take())
    });

    if let Some(window) = window {
        unsafe {
            let _ = KillTimer(Some(window), FLASH_TIMER_ID);
            let _ = DestroyWindow(window);
        }
    }
    if let Some(font) = font {
        unsafe {
            let _ = DeleteObject(font.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_hud_pill_in_all_four_corners_with_margin() {
        let work_area = RECT {
            left: 100,
            top: 50,
            right: 2020,
            bottom: 1090,
        };
        let top_left = hud_rect_for_corner(work_area, HudCorner::TopLeft, 140, 32, 16);
        assert_eq!(top_left.left, 116);
        assert_eq!(top_left.top, 66);
        assert_eq!(top_left.right, 256);
        assert_eq!(top_left.bottom, 98);

        let top_right = hud_rect_for_corner(work_area, HudCorner::TopRight, 140, 32, 16);
        assert_eq!(top_right.left, 1864);
        assert_eq!(top_right.top, 66);
        assert_eq!(top_right.right, 2004);
        assert_eq!(top_right.bottom, 98);

        let bottom_left = hud_rect_for_corner(work_area, HudCorner::BottomLeft, 140, 32, 16);
        assert_eq!(bottom_left.left, 116);
        assert_eq!(bottom_left.top, 1042);
        assert_eq!(bottom_left.right, 256);
        assert_eq!(bottom_left.bottom, 1074);

        let bottom_right = hud_rect_for_corner(work_area, HudCorner::BottomRight, 140, 32, 16);
        assert_eq!(bottom_right.left, 1864);
        assert_eq!(bottom_right.top, 1042);
        assert_eq!(bottom_right.right, 2004);
        assert_eq!(bottom_right.bottom, 1074);
    }

    #[test]
    fn formats_armed_labels_for_seconds_and_minutes() {
        assert_eq!(format_armed_label(30), "\u{25CF} Replay 30s");
        assert_eq!(format_armed_label(60), "\u{25CF} Replay 1m");
        assert_eq!(format_armed_label(90), "\u{25CF} Replay 1m 30s");
        assert_eq!(format_armed_label(300), "\u{25CF} Replay 5m");
    }

    #[test]
    fn computes_visibility_across_all_four_hud_modes() {
        assert!(should_display(true, HudMode::PillAndToast, false));
        assert!(should_display(true, HudMode::PillAndToast, true));
        assert!(!should_display(true, HudMode::ToastOnly, false));
        assert!(should_display(true, HudMode::ToastOnly, true));
        assert!(!should_display(true, HudMode::SoundOnly, false));
        assert!(!should_display(true, HudMode::SoundOnly, true));
        assert!(!should_display(true, HudMode::Off, false));
        assert!(!should_display(true, HudMode::Off, true));
        assert!(!should_display(false, HudMode::PillAndToast, true));
    }

    #[test]
    fn hud_never_owns_pointer_input() {
        let result = unsafe {
            hud_wndproc(
                HWND::default(),
                WM_NCHITTEST,
                WPARAM::default(),
                LPARAM::default(),
            )
        };
        assert_eq!(result, LRESULT(HTTRANSPARENT as isize));
    }

    #[test]
    fn chooses_contrasting_text_color_for_accent_backgrounds() {
        let bright = COLORREF(0x00FF_FFFF);
        let dark = COLORREF(0x0020_2020);
        assert_eq!(contrasting_text_color(bright), LIGHT_TEXT);
        assert_eq!(contrasting_text_color(dark), BUTTON_TEXT_ON_FILL);
    }
}
