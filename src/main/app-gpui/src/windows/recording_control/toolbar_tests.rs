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

#[test]
fn the_bar_signals_state_by_icon_and_not_by_a_filled_background() {
    let source = include_str!("../recording_control.rs")
        .rsplit_once("\n#[cfg(test)]\nmod tests")
        .unwrap()
        .0;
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
