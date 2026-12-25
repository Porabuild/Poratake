use crate::overlay::{
    bitmap_info, create_popup_window, default_wndproc, disable_window_transitions,
    ensure_window_class, scale_for_dpi, show_window_topmost,
};
use crate::ui::run_on_ui;
use poratake_daemon_common::contract::{normalize_replay_hud_corner, normalize_replay_hud_mode};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromPoint, SelectObject,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, HTTRANSPARENT, PostMessageW, SetWindowDisplayAffinity, ULW_ALPHA,
    UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_NCHITTEST, WM_SETTINGCHANGE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};

const HUD_CLASS_NAME: &str = "PoratakeInstantReplayHud";
const WM_REFRESH_PLACEMENT: u32 = WM_APP + 2;
const INDICATOR_OPACITY: u8 = 204;
const DOT_SIZE: i32 = 10;
const DOT_MARGIN: i32 = 14;
const DOT_COLOR: [f32; 3] = [239.0, 68.0, 68.0];
const DEFAULT_DPI: u32 = 96;

static INDICATOR_BOUNDS: Mutex<Option<RECT>> = Mutex::new(None);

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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudUpdate {
    pub visible: bool,
    pub corner: HudCorner,
    pub monitor_point: POINT,
}

struct Indicator {
    window: HWND,
    corner: HudCorner,
    monitor_point: POINT,
    placement: Option<(RECT, u32)>,
    drawn_placement: Option<(POINT, i32)>,
    bitmap: Option<(i32, DotBitmap)>,
}

thread_local! {
    static INDICATOR: RefCell<Option<Indicator>> = const { RefCell::new(None) };
    static PLACEMENT_DIRTY: Cell<bool> = const { Cell::new(false) };
}

struct DotBitmap {
    context: HDC,
    bitmap: HBITMAP,
    previous_bitmap: HGDIOBJ,
}

impl DotBitmap {
    fn new(size: i32) -> Result<Self, String> {
        let context = unsafe { CreateCompatibleDC(None) };
        if context.is_invalid() {
            return Err("Failed to create the replay indicator device context".to_string());
        }
        let pixels = dot_pixels(size as usize);
        let info = bitmap_info(size, size, pixels.len() as u32);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap =
            unsafe { CreateDIBSection(Some(context), &info, DIB_RGB_COLORS, &mut bits, None, 0) };
        match bitmap {
            Ok(bitmap) if !bits.is_null() => {
                let previous_bitmap = unsafe {
                    std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast(), pixels.len());
                    SelectObject(context, bitmap.into())
                };
                Ok(Self {
                    context,
                    bitmap,
                    previous_bitmap,
                })
            }
            _ => {
                unsafe {
                    let _ = DeleteDC(context);
                }
                Err("Failed to create the replay indicator bitmap".to_string())
            }
        }
    }
}

impl Drop for DotBitmap {
    fn drop(&mut self) {
        unsafe {
            if !self.previous_bitmap.is_invalid() {
                let _ = SelectObject(self.context, self.previous_bitmap);
            }
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.context);
        }
    }
}

pub fn indicator_visible(mode: &str) -> bool {
    normalize_replay_hud_mode(mode) == "pill-and-toast"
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

pub fn indicator_bounds() -> Option<RECT> {
    INDICATOR_BOUNDS.lock().ok().and_then(|bounds| *bounds)
}

fn set_indicator_bounds(bounds: Option<RECT>) {
    if let Ok(mut slot) = INDICATOR_BOUNDS.lock() {
        *slot = bounds;
    }
}

fn bounds_for_origin(origin: POINT, size: i32) -> RECT {
    RECT {
        left: origin.x,
        top: origin.y,
        right: origin.x.saturating_add(size),
        bottom: origin.y.saturating_add(size),
    }
}

fn dot_pixels(size: usize) -> Vec<u8> {
    let radius = size as f32 / 2.0;
    let mut pixels = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let distance = (x as f32 + 0.5 - radius).hypot(y as f32 + 0.5 - radius);
            let coverage = (radius - distance + 0.5).clamp(0.0, 1.0);
            let [red, green, blue] = DOT_COLOR.map(|channel| (channel * coverage).round() as u8);
            pixels.extend_from_slice(&[blue, green, red, (255.0 * coverage).round() as u8]);
        }
    }
    pixels
}

fn dot_origin(work_area: RECT, corner: HudCorner, size: i32, margin: i32) -> POINT {
    let x = match corner {
        HudCorner::TopLeft | HudCorner::BottomLeft => work_area.left + margin,
        HudCorner::TopRight | HudCorner::BottomRight => work_area.right - margin - size,
    };
    let y = match corner {
        HudCorner::TopLeft | HudCorner::TopRight => work_area.top + margin,
        HudCorner::BottomLeft | HudCorner::BottomRight => work_area.bottom - margin - size,
    };
    POINT { x, y }
}

fn work_area_and_dpi(point: POINT) -> Option<(RECT, u32)> {
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return None;
    }
    let (mut dpi_x, mut dpi_y) = (DEFAULT_DPI, DEFAULT_DPI);
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    Some((info.rcWork, dpi_x.max(DEFAULT_DPI)))
}

unsafe extern "system" fn hud_wndproc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
            PLACEMENT_DIRTY.with(|dirty| dirty.set(true));
            if !window.is_invalid() {
                unsafe {
                    let _ = PostMessageW(Some(window), WM_REFRESH_PLACEMENT, WPARAM(0), LPARAM(0));
                }
            }
            default_wndproc(window, message, wparam, lparam)
        }
        WM_REFRESH_PLACEMENT => {
            let _ = draw_indicator();
            LRESULT(0)
        }
        _ => default_wndproc(window, message, wparam, lparam),
    }
}

fn draw_indicator() -> Result<(), String> {
    let dirty = PLACEMENT_DIRTY.with(|dirty| dirty.replace(false));
    let target = INDICATOR.with(|indicator| {
        let mut indicator = indicator.borrow_mut();
        let indicator = indicator.as_mut()?;
        if dirty {
            indicator.placement = None;
        }
        Some((
            indicator.window,
            indicator.corner,
            indicator.monitor_point,
            indicator.placement,
            indicator.drawn_placement,
        ))
    });
    let Some((window, corner, monitor_point, cached_placement, drawn_placement)) = target else {
        return Ok(());
    };
    let (work_area, dpi) = match cached_placement {
        Some(placement) => placement,
        None => {
            let placement = work_area_and_dpi(monitor_point)
                .ok_or_else(|| "Failed to locate the replay indicator display".to_string())?;
            INDICATOR.with(|indicator| {
                if let Some(indicator) = indicator.borrow_mut().as_mut() {
                    indicator.placement = Some(placement);
                }
            });
            placement
        }
    };
    let size = scale_for_dpi(DOT_SIZE, dpi);
    let origin = dot_origin(work_area, corner, size, scale_for_dpi(DOT_MARGIN, dpi));
    if drawn_placement == Some((origin, size)) {
        return Ok(());
    }
    INDICATOR.with(|indicator| {
        let mut indicator = indicator.borrow_mut();
        let Some(indicator) = indicator.as_mut() else {
            return Ok(());
        };
        if indicator
            .bitmap
            .as_ref()
            .is_none_or(|(cached_size, _)| *cached_size != size)
        {
            let created = DotBitmap::new(size)?;
            indicator.bitmap = Some((size, created));
        }
        let Some((_, dot)) = indicator.bitmap.as_ref() else {
            return Ok(());
        };
        draw_with_bitmap(window, origin, size, INDICATOR_OPACITY, dot)?;
        indicator.drawn_placement = Some((origin, size));
        set_indicator_bounds(Some(bounds_for_origin(origin, size)));
        Ok(())
    })
}

fn draw_with_bitmap(
    window: HWND,
    origin: POINT,
    size: i32,
    opacity: u8,
    dot: &DotBitmap,
) -> Result<(), String> {
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: opacity,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    unsafe {
        UpdateLayeredWindow(
            window,
            None,
            Some(&origin),
            Some(&SIZE { cx: size, cy: size }),
            Some(dot.context),
            Some(&POINT::default()),
            Default::default(),
            Some(&blend),
            ULW_ALPHA,
        )
    }
    .map_err(|error| format!("Failed to draw the replay indicator: {error}"))
}

fn create_indicator_window() -> Result<HWND, String> {
    ensure_window_class(HUD_CLASS_NAME, Some(hud_wndproc), None);
    let ex_style =
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED;
    let window = create_popup_window(HUD_CLASS_NAME, ex_style, &RECT::default())
        .ok_or_else(|| "Failed to create the replay indicator window".to_string())?;
    let _ = disable_window_transitions(window);
    if unsafe { SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE) }.is_err() {
        unsafe {
            let _ = DestroyWindow(window);
        }
        return Err("Failed to exclude the replay indicator from capture".to_string());
    }
    Ok(window)
}

fn apply_on_ui(update: HudUpdate) -> Result<bool, String> {
    if !update.visible {
        teardown_on_ui();
        return Ok(false);
    }
    let existing = INDICATOR.with(|indicator| {
        let mut indicator = indicator.borrow_mut();
        let indicator = indicator.as_mut()?;
        if indicator.corner != update.corner || indicator.monitor_point != update.monitor_point {
            indicator.placement = None;
        }
        indicator.corner = update.corner;
        indicator.monitor_point = update.monitor_point;
        Some(indicator.window)
    });
    if existing.is_some() {
        draw_indicator()?;
        return Ok(true);
    }

    PLACEMENT_DIRTY.with(|dirty| dirty.set(false));
    let window = create_indicator_window()?;
    INDICATOR.with(|indicator| {
        *indicator.borrow_mut() = Some(Indicator {
            window,
            corner: update.corner,
            monitor_point: update.monitor_point,
            placement: None,
            drawn_placement: None,
            bitmap: None,
        });
    });
    if let Err(error) = draw_indicator() {
        teardown_on_ui();
        return Err(error);
    }
    show_window_topmost(window);
    Ok(true)
}

fn teardown_on_ui() {
    set_indicator_bounds(None);
    let Some(indicator) = INDICATOR.with(|indicator| indicator.borrow_mut().take()) else {
        return;
    };
    unsafe {
        let _ = DestroyWindow(indicator.window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_the_dot_in_all_four_corners() {
        let work_area = RECT {
            left: 100,
            top: 50,
            right: 2020,
            bottom: 1090,
        };
        for (corner, x, y) in [
            (HudCorner::TopLeft, 114, 64),
            (HudCorner::TopRight, 1996, 64),
            (HudCorner::BottomLeft, 114, 1066),
            (HudCorner::BottomRight, 1996, 1066),
        ] {
            assert_eq!(dot_origin(work_area, corner, 10, 14), POINT { x, y });
        }
    }

    #[test]
    fn the_dot_is_red_with_transparent_corners_and_premultiplied_edges() {
        let pixels = dot_pixels(10);
        assert_eq!(pixels[..4], [0, 0, 0, 0]);
        let center = (5 * 10 + 5) * 4;
        assert_eq!(pixels[center..center + 4], [68, 68, 239, 255]);
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[..3].iter().all(|&channel| channel <= pixel[3]))
        );
    }

    #[test]
    fn the_indicator_uses_static_translucent_opacity_and_reports_bounds() {
        assert_eq!(INDICATOR_OPACITY, 204);
        assert_eq!(
            bounds_for_origin(POINT { x: 1996, y: 64 }, 10),
            RECT {
                left: 1996,
                top: 64,
                right: 2006,
                bottom: 74,
            }
        );
    }

    #[test]
    fn display_change_marks_placement_dirty_without_borrowing_indicator() {
        PLACEMENT_DIRTY.with(|dirty| dirty.set(false));
        INDICATOR.with(|indicator| {
            let _borrow = indicator.borrow_mut();
            let _ = unsafe { hud_wndproc(HWND::default(), WM_DPICHANGED, WPARAM(0), LPARAM(0)) };
        });
        assert!(PLACEMENT_DIRTY.with(|dirty| dirty.get()));
        PLACEMENT_DIRTY.with(|dirty| dirty.set(false));
    }

    #[test]
    fn only_the_default_mode_shows_the_indicator() {
        assert!(indicator_visible("pill-and-toast"));
        for mode in ["toast-only", "sound-only", "off"] {
            assert!(!indicator_visible(mode));
        }
    }

    #[test]
    fn indicator_never_owns_pointer_input() {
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
}
