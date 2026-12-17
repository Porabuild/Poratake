use gpui::Window;
use herogpui::gpui;

pub fn enable(window: &Window) {
    set_enabled(window, true);
}

pub fn disable(window: &Window) {
    set_enabled(window, false);
}

#[cfg(any(windows, test))]
fn click_through_ex_style(style: isize, flags: isize, enabled: bool) -> isize {
    if enabled {
        style | flags
    } else {
        style & !flags
    }
}

#[cfg(windows)]
fn apply_hwnd(hwnd: windows::Win32::Foundation::HWND, enabled: bool) {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos,
        GWL_EXSTYLE, LWA_ALPHA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
        WS_EX_TRANSPARENT,
    };

    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let flags = (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0) as isize;
        let next = click_through_ex_style(style, flags, enabled);
        if next == style {
            return;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        if enabled && (style & WS_EX_NOREDIRECTIONBITMAP.0 as isize) == 0 {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), u8::MAX, LWA_ALPHA);
        }
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_input_region(enabled: bool) -> Option<&'static [gpui::Bounds<gpui::Pixels>]> {
    if enabled {
        Some(&[])
    } else {
        None
    }
}

pub fn set_enabled(window: &Window, enabled: bool) {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        use objc::{msg_send, sel, sel_impl};
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};

        let Some(handle) = HasWindowHandle::window_handle(window).ok() else {
            return;
        };
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return;
        };
        unsafe {
            let view = appkit.ns_view.as_ptr() as cocoa::base::id;
            let ns_window: cocoa::base::id = msg_send![view, window];
            if ns_window == cocoa::base::nil {
                return;
            }
            let _: () = msg_send![ns_window, setIgnoresMouseEvents: enabled];
        }
    }
    #[cfg(all(windows, not(test)))]
    {
        let Some(hwnd) = crate::windows::window_hwnd(window) else {
            return;
        };
        apply_hwnd(hwnd, enabled);
    }
    #[cfg(all(target_os = "linux", not(test)))]
    {
        window.set_input_region(linux_input_region(enabled));
    }
    #[cfg(any(
        test,
        all(not(windows), not(target_os = "macos"), not(target_os = "linux"))
    ))]
    let _ = (window, enabled);
}

#[cfg(test)]
mod tests {
    use super::click_through_ex_style;

    #[test]
    fn toggling_click_through_preserves_unrelated_ex_style_bits() {
        let base = 0x0020_0188_isize;
        let flags = 0x0808_0020_isize;
        let enabled = click_through_ex_style(base, flags, true);
        assert_eq!(enabled, base | flags);
        let disabled = click_through_ex_style(enabled, flags, false);
        assert_eq!(disabled, base);
    }

    #[test]
    fn linux_input_region_maps_enable_to_empty_slice_and_disable_to_none() {
        assert_eq!(super::linux_input_region(true), Some(&[][..]));
        assert_eq!(super::linux_input_region(false), None);
    }

    #[cfg(windows)]
    #[test]
    fn native_window_click_through_toggles_hit_testing_and_styles() {
        use super::apply_hwnd;
        use std::ffi::c_void;
        use std::thread;
        use windows::core::{w, PCWSTR};
        use windows::Win32::Foundation::POINT;
        use windows::Win32::System::StationsAndDesktops::{
            CloseDesktop, CreateDesktopW, SetThreadDesktop, DESKTOP_CONTROL_FLAGS,
            DESKTOP_CREATEWINDOW, DESKTOP_READOBJECTS, DESKTOP_WRITEOBJECTS, HDESK,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetWindowLongPtrW, ShowWindow, WindowFromPoint,
            GWL_EXSTYLE, SW_SHOWNOACTIVATE, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
            WS_POPUP,
        };

        let desktop_name = format!("PoratakeClickThroughTest{}", std::process::id());
        let desktop_name = desktop_name.encode_utf16().chain([0]).collect::<Vec<_>>();
        let desktop = unsafe {
            CreateDesktopW(
                PCWSTR(desktop_name.as_ptr()),
                PCWSTR::null(),
                None,
                DESKTOP_CONTROL_FLAGS(0),
                DESKTOP_CREATEWINDOW.0 | DESKTOP_READOBJECTS.0 | DESKTOP_WRITEOBJECTS.0,
                None,
            )
        }
        .expect("create isolated desktop");
        let desktop_handle = desktop.0 as usize;
        let result = thread::spawn(move || {
            unsafe { SetThreadDesktop(HDESK(desktop_handle as *mut c_void)) }
                .expect("attach isolated desktop");
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                    w!("BUTTON"),
                    w!("poratake-click-through-test"),
                    WS_POPUP,
                    12,
                    12,
                    40,
                    40,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("create isolated native window");
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }

            let initial_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
            let flags = (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0) as isize;
            let hit_before = unsafe { WindowFromPoint(POINT { x: 24, y: 24 }) };

            apply_hwnd(hwnd, true);
            let enabled_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
            let hit_when_enabled = unsafe { WindowFromPoint(POINT { x: 24, y: 24 }) };

            apply_hwnd(hwnd, false);
            let restored_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
            let hit_after_disable = unsafe { WindowFromPoint(POINT { x: 24, y: 24 }) };
            let _ = unsafe { DestroyWindow(hwnd) };

            assert_eq!(initial_style & flags, 0);
            assert_eq!(hit_before, hwnd);
            assert_eq!(enabled_style & flags, flags);
            assert_ne!(hit_when_enabled, hwnd);
            assert_eq!(restored_style, initial_style);
            assert_eq!(hit_after_disable, hwnd);
        })
        .join();
        unsafe {
            let _ = CloseDesktop(desktop);
        }
        result.unwrap();
    }
}
