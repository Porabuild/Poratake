use super::*;

#[cfg(feature = "parity")]
pub(crate) const PARITY_OVERLAY_WINDOW_IDS: [i64; 2] = [7101, 7102];

#[cfg(all(target_os = "macos", not(test)))]
pub(super) fn capture_overlay_window_ids(window: &Window, cx: &mut App) -> Option<Vec<i64>> {
    use gpui::AppContext;

    #[cfg(feature = "parity")]
    if std::env::var_os(crate::ui::parity::daemon_fixture::PROCESS_ENV).is_some() {
        return Some(PARITY_OVERLAY_WINDOW_IDS.to_vec());
    }
    let current = window.window_handle();
    let mut ids = vec![crate::windows::macos_window_id(window)?];
    let handles: Vec<_> = session(cx)
        .handles
        .iter()
        .map(|tracked| tracked.handle)
        .collect();
    for handle in handles {
        if handle == current {
            continue;
        }
        let id = cx
            .update_window(handle, |_, window, _| {
                crate::windows::macos_window_id(window)
            })
            .ok()
            .flatten()?;
        ids.push(id);
    }
    Some(ids)
}

#[cfg(any(not(target_os = "macos"), test))]
pub(super) fn capture_overlay_window_ids(_window: &Window, _cx: &mut App) -> Option<Vec<i64>> {
    Some(Vec::new())
}

#[cfg(any(not(target_os = "macos"), test))]
pub(super) fn local_recording_rect(
    rect: ScreenRect,
    display_bounds: Bounds<Pixels>,
    scale: f32,
) -> Option<selection::Rect> {
    let scale = capture_coordinate_scale(scale);
    let display_x = f32::from(display_bounds.left()) * scale;
    let display_y = f32::from(display_bounds.top()) * scale;
    let display_width = f32::from(display_bounds.size.width) * scale;
    let display_height = f32::from(display_bounds.size.height) * scale;
    let center_x = rect.x as f32 + rect.width as f32 / 2.0;
    let center_y = rect.y as f32 + rect.height as f32 / 2.0;
    if center_x < display_x
        || center_x >= display_x + display_width
        || center_y < display_y
        || center_y >= display_y + display_height
    {
        return None;
    }
    Some(selection::Rect {
        x: (rect.x as f32 - display_x) / scale,
        y: (rect.y as f32 - display_y) / scale,
        width: rect.width as f32 / scale,
        height: rect.height as f32 / scale,
    })
}

#[cfg(not(target_os = "macos"))]
pub(super) fn set_overlay_hole(window: &Window, hole: Option<selection::Rect>) {
    #[cfg(windows)]
    {
        use windows::Win32::Graphics::Gdi::{
            CombineRgn, CreateRectRgn, DeleteObject, SetWindowRgn, RGN_DIFF,
        };
        use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

        let Some(hwnd) = crate::windows::window_hwnd(window) else {
            return;
        };
        let mut client = windows::Win32::Foundation::RECT::default();
        if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
            return;
        }
        let region = unsafe { CreateRectRgn(0, 0, client.right, client.bottom) };
        if region.is_invalid() {
            return;
        }
        let Some(hole) = hole else {
            if unsafe { SetWindowRgn(hwnd, Some(region), true) } == 0 {
                unsafe {
                    let _ = DeleteObject(region.into());
                }
            }
            return;
        };
        let scale = window.scale_factor();
        let expand = scale.ceil() as i32;
        let left = ((hole.x * scale).round() as i32 - expand).max(0);
        let top = ((hole.y * scale).round() as i32 - expand).max(0);
        let right = (((hole.x + hole.width) * scale).round() as i32 + expand).min(client.right);
        let bottom = (((hole.y + hole.height) * scale).round() as i32 + expand).min(client.bottom);
        let hole_region = unsafe { CreateRectRgn(left, top, right, bottom) };
        if hole_region.is_invalid() {
            unsafe {
                let _ = DeleteObject(region.into());
            }
            return;
        }
        unsafe {
            let _ = CombineRgn(Some(region), Some(region), Some(hole_region), RGN_DIFF);
            let _ = DeleteObject(hole_region.into());
            if SetWindowRgn(hwnd, Some(region), true) == 0 {
                let _ = DeleteObject(region.into());
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (window, hole);
}

pub(super) fn overlay_options(
    display_bounds: Bounds<Pixels>,
    display_id: DisplayId,
    focus: bool,
    show: bool,
) -> WindowOptions {
    #[cfg(target_os = "macos")]
    let window_bounds = Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: display_bounds.size,
    };
    #[cfg(not(target_os = "macos"))]
    let window_bounds = display_bounds;
    let options = crate::windows::popup_window_options(
        window_bounds,
        crate::windows::PopupWindowConfig {
            focus: focus && show,
            show: !cfg!(windows) && show,
            display_id: Some(display_id),
            ..Default::default()
        },
    );
    #[cfg(target_os = "linux")]
    if crate::system::linux_session::current()
        == crate::system::linux_session::LinuxSession::Wayland
    {
        return WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Fullscreen(window_bounds)),
            ..options
        };
    }
    options
}

#[cfg(windows)]
pub(crate) fn place_hwnd_below_toolbar(
    hwnd: windows::Win32::Foundation::HWND,
    toolbar: windows::Win32::Foundation::HWND,
) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, WS_EX_TOPMOST,
    };

    let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    if (ex_style & WS_EX_TOPMOST.0 as isize) == 0 {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
    crate::windows::recording_control::raise_toolbar_hwnd_topmost(toolbar);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(toolbar),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

#[cfg(all(windows, not(test)))]
pub(super) fn place_overlay_hwnd_below_toolbar(hwnd: windows::Win32::Foundation::HWND) -> bool {
    let Some(toolbar) = crate::windows::recording_control::toolbar_hwnd() else {
        return false;
    };
    place_hwnd_below_toolbar(hwnd, toolbar);
    true
}

#[cfg(all(windows, not(test)))]
pub(super) fn order_overlay_below_recording_control(window: &Window) {
    if let Some(hwnd) = crate::windows::window_hwnd(window) {
        let _ = place_overlay_hwnd_below_toolbar(hwnd);
    }
}

#[cfg(all(windows, test))]
pub(super) fn order_overlay_below_recording_control(_window: &Window) {}

#[cfg(windows)]
pub(super) fn show_noactivate_topmost(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SW_SHOWNOACTIVATE,
    };

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    #[cfg(not(test))]
    if place_overlay_hwnd_below_toolbar(hwnd) {
        return;
    }
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

#[cfg(all(windows, not(test)))]
pub(super) fn set_overlay_cloaked(window: &Window, cloaked: bool) -> bool {
    let Some(hwnd) = crate::windows::window_hwnd(window) else {
        return false;
    };
    crate::system::window_composition::set_cloaked(hwnd, cloaked)
}

#[cfg(all(windows, test))]
pub(super) fn set_overlay_cloaked(_window: &Window, _cloaked: bool) -> bool {
    true
}

#[cfg(all(windows, not(test)))]
pub(super) fn cloak_for_park(window: &Window) -> bool {
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindowVisible, SetWindowPos, HWND_BOTTOM, HWND_NOTOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE,
    };

    let Some(hwnd) = crate::windows::window_hwnd(window) else {
        return false;
    };
    if !unsafe { IsWindowVisible(hwnd).as_bool() } {
        return false;
    }
    if !crate::system::window_composition::set_cloaked(hwnd, true) {
        return false;
    }
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_BOTTOM),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        let tiny = CreateRectRgn(0, 0, 1, 1);
        if !tiny.is_invalid() && SetWindowRgn(hwnd, Some(tiny), false) == 0 {
            let _ = DeleteObject(tiny.into());
        }
        if windows_build() < 19041 {
            let _ = DwmFlush();
        }
    }
    true
}

#[cfg(all(windows, test))]
pub(super) fn cloak_for_park(_window: &Window) -> bool {
    true
}

#[cfg(windows)]
pub(super) fn after_next_present(
    window: &Window,
    callback: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    window.on_next_frame(move |window, _| {
        window.on_next_frame(callback);
    });
}

#[cfg(windows)]
pub(super) fn schedule_park_hide(
    view: gpui::WeakEntity<AreaOverlay>,
    park_generation: u64,
    window: &mut Window,
) {
    after_next_present(window, move |window, cx| {
        let Some(view) = view.upgrade() else {
            return;
        };
        view.update(cx, |overlay, _| {
            if !overlay.parked || overlay.park_generation != park_generation {
                return;
            }
            overlay.surface_state = PooledSurfaceState::Clean;
            park_overlay(window);
        });
    });
}

#[cfg(all(windows, not(test)))]
pub(super) fn park_overlay(window: &Window) {
    use windows::Win32::Graphics::Gdi::SetWindowRgn;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOREDRAW, SWP_NOZORDER, SW_HIDE,
    };

    crate::system::click_through::disable(window);
    if let Some(hwnd) = crate::windows::window_hwnd(window) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = SetWindowRgn(hwnd, None, false);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                1,
                1,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
            );
        }
        crate::system::window_composition::set_cloaked(hwnd, false);
    }
}

#[cfg(all(windows, test))]
pub(super) fn park_overlay(_window: &Window) {}

#[cfg(all(windows, not(test)))]
pub(super) fn hide_overlay_without_shrinking(window: &Window) {
    use windows::Win32::Graphics::Gdi::SetWindowRgn;
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};

    crate::system::click_through::disable(window);
    if let Some(hwnd) = crate::windows::window_hwnd(window) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = SetWindowRgn(hwnd, None, false);
        }
        crate::system::window_composition::set_cloaked(hwnd, false);
    }
}

#[cfg(all(windows, test))]
pub(super) fn hide_overlay_without_shrinking(_window: &Window) {}

#[cfg(target_os = "macos")]
pub(super) fn park_macos_overlay(window: &mut Window, origin: Point<Pixels>, cx: &mut App) {
    crate::system::window_visibility::hide(window);
    #[cfg(not(test))]
    {
        let parked_bounds = Bounds::new(origin, gpui::size(px(1.0), px(1.0)));
        if crate::windows::set_macos_window_bounds_with_display(window, parked_bounds, false) {
            window.bounds_changed(cx);
        }
    }
    #[cfg(test)]
    let _ = (origin, cx);
}

pub(super) fn set_overlay_topmost(window: &Window) {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
        };

        if let Some(hwnd) = crate::windows::window_hwnd(window) {
            unsafe {
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
            show_noactivate_topmost(hwnd);
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

#[cfg(windows)]
pub(crate) fn windows_build() -> u32 {
    use std::sync::OnceLock;

    use windows::Wdk::System::SystemServices::RtlGetVersion;
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;

    static BUILD: OnceLock<u32> = OnceLock::new();
    *BUILD.get_or_init(|| {
        let mut version = OSVERSIONINFOW {
            dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        if unsafe { RtlGetVersion(&mut version) }.0 < 0 {
            return 0;
        }
        version.dwBuildNumber
    })
}
