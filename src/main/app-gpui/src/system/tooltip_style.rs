use std::ffi::c_void;
use std::sync::Once;

use herogpui::gpui::{Hsla, Rgba};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL,
    DWMWINDOWATTRIBUTE,
};
use windows::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, CreateFontIndirectW, DeleteObject, DrawTextW, GetDC, ReleaseDC,
    SelectObject, CLEARTYPE_QUALITY, DT_CALCRECT, DT_NOPREFIX, DT_WORDBREAK, FW_NORMAL, HFONT,
    HGDIOBJ, LOGFONTW,
};
use windows::Win32::UI::Controls::{
    SetWindowTheme, TTM_ADJUSTRECT, TTM_SETMARGIN, TTM_SETTIPBKCOLOR, TTM_SETTIPTEXTCOLOR,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, GetWindowLongPtrW, SendMessageW, SetWindowLongPtrW, GWL_STYLE, SM_CXBORDER,
    SM_CYBORDER, WM_GETFONT, WM_SETFONT, WS_BORDER,
};

use crate::theme::vars::ThemeVars;

const PADDING_X: f32 = 8.0;
const PADDING_Y: f32 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooltipColors {
    background: COLORREF,
    foreground: COLORREF,
    border: COLORREF,
}

impl TooltipColors {
    pub fn from_theme(vars: &ThemeVars) -> Self {
        let surface = vars.background.blend(vars.popover_surface);
        Self {
            background: color_ref(surface),
            foreground: color_ref(surface.blend(vars.foreground)),
            border: color_ref(surface.blend(vars.border)),
        }
    }
}

pub struct TooltipFont {
    handle: HFONT,
    scale: f32,
}

impl TooltipFont {
    fn new(scale: f32) -> Option<Self> {
        register_app_font();
        let mut font = LOGFONTW {
            lfHeight: -scaled(crate::ui::chrome::TEXT_XS, scale),
            lfWeight: FW_NORMAL.0 as i32,
            lfQuality: CLEARTYPE_QUALITY,
            ..Default::default()
        };
        for (slot, unit) in font
            .lfFaceName
            .iter_mut()
            .zip(crate::ui::font::UI_FONT.encode_utf16())
        {
            *slot = unit;
        }
        let handle = unsafe { CreateFontIndirectW(&font) };
        (!handle.is_invalid()).then_some(Self { handle, scale })
    }
}

impl Drop for TooltipFont {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.handle.into());
        }
    }
}

pub fn prepare(tooltip: HWND) {
    let empty = [0u16];
    unsafe {
        let _ = SetWindowTheme(tooltip, PCWSTR(empty.as_ptr()), PCWSTR(empty.as_ptr()));
        let style = GetWindowLongPtrW(tooltip, GWL_STYLE);
        SetWindowLongPtrW(tooltip, GWL_STYLE, style & !(WS_BORDER.0 as isize));
    }
    set_window_attribute(tooltip, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUNDSMALL);
}

pub fn apply(tooltip: HWND, colors: TooltipColors, font: &mut Option<TooltipFont>, scale: f32) {
    if font.as_ref().is_none_or(|font| font.scale != scale) {
        if let Some(next) = TooltipFont::new(scale) {
            unsafe {
                SendMessageW(
                    tooltip,
                    WM_SETFONT,
                    Some(WPARAM(next.handle.0 as usize)),
                    Some(LPARAM(0)),
                );
            }
            *font = Some(next);
        }
    }
    let mut margin = RECT {
        left: scaled(PADDING_X, scale),
        top: scaled(PADDING_Y, scale),
        right: scaled(PADDING_X, scale),
        bottom: scaled(PADDING_Y, scale),
    };
    unsafe {
        SendMessageW(
            tooltip,
            TTM_SETTIPBKCOLOR,
            Some(WPARAM(colors.background.0 as usize)),
            None,
        );
        SendMessageW(
            tooltip,
            TTM_SETTIPTEXTCOLOR,
            Some(WPARAM(colors.foreground.0 as usize)),
            None,
        );
        SendMessageW(
            tooltip,
            TTM_SETMARGIN,
            None,
            Some(LPARAM((&mut margin as *mut RECT).cast::<c_void>() as isize)),
        );
    }
    set_window_attribute(tooltip, DWMWA_BORDER_COLOR, &colors.border);
}

pub fn measure(tooltip: HWND, text: &mut [u16], max_width: i32) -> Option<(i32, i32)> {
    let length = text.len().checked_sub(1)?;
    let mut bounds = RECT {
        right: max_width,
        ..Default::default()
    };
    unsafe {
        let context = GetDC(Some(tooltip));
        if context.is_invalid() {
            return None;
        }
        let font = SendMessageW(tooltip, WM_GETFONT, None, None);
        let previous = SelectObject(context, HGDIOBJ(font.0 as *mut c_void));
        DrawTextW(
            context,
            &mut text[..length],
            &mut bounds,
            DT_CALCRECT | DT_NOPREFIX | DT_WORDBREAK,
        );
        SelectObject(context, previous);
        ReleaseDC(Some(tooltip), context);
        SendMessageW(
            tooltip,
            TTM_ADJUSTRECT,
            Some(WPARAM(1)),
            Some(LPARAM((&mut bounds as *mut RECT).cast::<c_void>() as isize)),
        );
    }
    let (frame_x, frame_y) =
        unsafe { (GetSystemMetrics(SM_CXBORDER), GetSystemMetrics(SM_CYBORDER)) };
    Some((
        bounds.right - bounds.left + frame_x * 2,
        bounds.bottom - bounds.top + frame_y * 2,
    ))
}

fn register_app_font() {
    static REGISTERED: Once = Once::new();
    REGISTERED.call_once(|| {
        let face = crate::ui::font::regular_face();
        let count = 0u32;
        let handle =
            unsafe { AddFontMemResourceEx(face.as_ptr().cast(), face.len() as u32, None, &count) };
        if handle.is_invalid() {
            eprintln!("[native-tooltip] the app font could not be registered");
        }
    });
}

fn set_window_attribute<T>(window: HWND, attribute: DWMWINDOWATTRIBUTE, value: &T) {
    let _ = unsafe {
        DwmSetWindowAttribute(
            window,
            attribute,
            std::ptr::from_ref(value).cast(),
            std::mem::size_of::<T>() as u32,
        )
    };
}

fn scaled(value: f32, scale: f32) -> i32 {
    (value * scale).round() as i32
}

fn color_ref(color: Hsla) -> COLORREF {
    let color = Rgba::from(color);
    let [red, green, blue] =
        [color.r, color.g, color.b].map(|channel| (channel * 255.0).round() as u32);
    COLORREF(red | green << 8 | blue << 16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::presets::{get_theme_preset, ThemeMode, DEFAULT_THEME_ID};

    #[test]
    fn colors_follow_the_theme_and_use_windows_channel_order() {
        assert_eq!(
            color_ref(
                Rgba {
                    r: 1.0,
                    g: 0.0,
                    b: 0.2,
                    a: 1.0
                }
                .into()
            ),
            COLORREF(0x3300FF)
        );
        let preset = get_theme_preset(DEFAULT_THEME_ID);
        let colors = [ThemeMode::Light, ThemeMode::Dark].map(|mode| {
            TooltipColors::from_theme(&ThemeVars::resolve(
                match mode {
                    ThemeMode::Dark => &preset.dark,
                    _ => &preset.light,
                },
                mode,
                false,
            ))
        });
        assert_ne!(colors[0].background, colors[1].background);
        assert!(colors
            .iter()
            .all(|colors| colors.background != colors.foreground));
    }
}
