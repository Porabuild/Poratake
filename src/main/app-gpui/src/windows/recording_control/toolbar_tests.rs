#[cfg(windows)]
#[test]
fn windows_capture_affinity_excludes_an_isolated_native_window() {
    use super::exclude_toolbar_from_capture;
    use windows::core::w;
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::Graphics::Dwm::DwmIsCompositionEnabled;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetWindowDisplayAffinity, SetLayeredWindowAttributes,
        LWA_ALPHA, WDA_EXCLUDEFROMCAPTURE, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let composition_enabled =
        unsafe { DwmIsCompositionEnabled() }.expect("query desktop window composition");
    assert!(composition_enabled.as_bool());

    let window = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            w!("STATIC"),
            w!("recording-capture-affinity-test"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )
    }
    .expect("create isolated native test window");
    let layered = unsafe { SetLayeredWindowAttributes(window, COLORREF(0), u8::MAX, LWA_ALPHA) };
    let applied = exclude_toolbar_from_capture(window);
    let mut affinity = 0;
    let observed = unsafe { GetWindowDisplayAffinity(window, &mut affinity) };
    let _ = unsafe { DestroyWindow(window) };
    let expected_affinity = if crate::capture::overlay::windows_build() >= 19041 {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        windows::Win32::UI::WindowsAndMessaging::WDA_MONITOR
    };

    layered.expect("make isolated native test window layered");
    assert!(applied, "set WDA_EXCLUDEFROMCAPTURE on native test window");
    observed.expect("read native test window capture affinity");
    assert_eq!(affinity, expected_affinity.0);
}

#[cfg(windows)]
#[test]
fn windows_capture_affinity_accepts_gpui_transparent_window_style() {
    use super::exclude_toolbar_from_capture;
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let window = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
            w!("STATIC"),
            w!("recording-capture-affinity-style-test"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )
    }
    .expect("create GPUI-style native test window");
    let applied = exclude_toolbar_from_capture(window);
    let _ = unsafe { DestroyWindow(window) };

    assert!(applied, "set capture affinity on GPUI-style native window");
}

#[cfg(windows)]
#[test]
fn windows_toolbar_stays_above_overlay_while_preserving_owned_tooltip_order() {
    use super::{is_occluded_by_other_topmost, raise_toolbar_hwnd_topmost};
    use crate::capture::overlay::place_hwnd_below_toolbar;
    use std::ffi::c_void;
    use std::thread;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, CreateDesktopW, SetThreadDesktop, DESKTOP_CONTROL_FLAGS,
        DESKTOP_CREATEWINDOW, DESKTOP_READOBJECTS, DESKTOP_WRITEOBJECTS, HDESK,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetWindow, GetWindowLongPtrW, SetWindowPos, ShowWindow,
        GWL_EXSTYLE, GW_HWNDPREV, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SW_SHOWNOACTIVATE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    fn is_above(upper: HWND, lower: HWND) -> bool {
        let mut current = lower;
        for _ in 0..512 {
            let Ok(prev) = (unsafe { GetWindow(current, GW_HWNDPREV) }) else {
                return false;
            };
            if prev.0.is_null() {
                return false;
            }
            if prev == upper {
                return true;
            }
            current = prev;
        }
        false
    }

    let desktop_name = format!("PoratakeToolbarZOrderTest{}", std::process::id());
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
        let style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let toolbar = unsafe {
            CreateWindowExW(
                style,
                w!("STATIC"),
                w!("poratake-zorder-toolbar"),
                WS_POPUP,
                16,
                16,
                40,
                24,
                None,
                None,
                None,
                None,
            )
        }
        .expect("create toolbar test window");
        let tooltip = unsafe {
            CreateWindowExW(
                style,
                w!("STATIC"),
                w!("poratake-zorder-tooltip"),
                WS_POPUP,
                16,
                44,
                40,
                20,
                Some(toolbar),
                None,
                None,
                None,
            )
        }
        .expect("create owned tooltip test window");
        let overlay = unsafe {
            CreateWindowExW(
                style,
                w!("STATIC"),
                w!("poratake-zorder-overlay"),
                WS_POPUP,
                16,
                16,
                80,
                80,
                None,
                None,
                None,
                None,
            )
        }
        .expect("create overlay test window");
        let distant = unsafe {
            CreateWindowExW(
                style,
                w!("STATIC"),
                w!("poratake-zorder-distant"),
                WS_POPUP,
                200,
                200,
                40,
                40,
                None,
                None,
                None,
                None,
            )
        }
        .expect("create non-overlapping topmost window");

        unsafe {
            let _ = ShowWindow(toolbar, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(tooltip, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(overlay, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(distant, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                overlay,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }

        let occluded_before = is_occluded_by_other_topmost(toolbar);
        let overlay_above_before = is_above(overlay, toolbar);

        raise_toolbar_hwnd_topmost(toolbar);

        let toolbar_above_overlay = is_above(toolbar, overlay);
        let tooltip_above_toolbar = is_above(tooltip, toolbar);
        let occluded_after = is_occluded_by_other_topmost(toolbar);

        unsafe {
            let _ = SetWindowPos(
                distant,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
        let occluded_by_distant = is_occluded_by_other_topmost(toolbar);

        unsafe {
            let _ = SetWindowPos(
                overlay,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
        place_hwnd_below_toolbar(overlay, toolbar);
        let overlay_promoted_topmost =
            (unsafe { GetWindowLongPtrW(overlay, GWL_EXSTYLE) } & WS_EX_TOPMOST.0 as isize) != 0;
        let toolbar_above_promoted_overlay = is_above(toolbar, overlay);

        unsafe {
            let _ = DestroyWindow(distant);
            let _ = DestroyWindow(overlay);
            let _ = DestroyWindow(tooltip);
            let _ = DestroyWindow(toolbar);
        }

        assert!(occluded_before);
        assert!(overlay_above_before);
        assert!(toolbar_above_overlay);
        assert!(tooltip_above_toolbar);
        assert!(!occluded_after);
        assert!(!occluded_by_distant);
        assert!(overlay_promoted_topmost);
        assert!(toolbar_above_promoted_overlay);
    })
    .join();
    unsafe {
        let _ = CloseDesktop(desktop);
    }
    result.unwrap();
}

#[test]
fn the_bar_signals_state_by_icon_and_not_by_a_filled_background() {
    let source = [
        include_str!("../recording_control.rs")
            .rsplit_once("\n#[cfg(test)]\nmod tests")
            .unwrap()
            .0,
        include_str!("camera.rs"),
        include_str!("devices.rs"),
        include_str!("platform.rs"),
        include_str!("view.rs"),
    ]
    .join("\n");
    assert!(source.contains("\"volume-2\"") && source.contains("\"volume-x\""));
    let call = source
        .lines()
        .find(|line| line.trim_start().starts_with(".selected("));
    assert!(
        call.is_none(),
        "no button in the recording bar may paint a selected background, found `{}`",
        call.unwrap_or_default().trim()
    );
}
