use super::*;

#[cfg(windows)]
pub(super) fn exclude_toolbar_from_capture(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
    };

    unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok() }
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn recording_control_exclusion_ids(
    window_id: Option<i64>,
    is_window_recording: bool,
) -> Result<Vec<i64>, &'static str> {
    if is_window_recording {
        return Ok(Vec::new());
    }
    window_id
        .map(|window_id| vec![window_id])
        .ok_or("Could not protect the recording controls from capture")
}

#[cfg(all(windows, not(test)))]
static TOOLBAR_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

#[cfg(all(windows, not(test)))]
impl Drop for RecordingControl {
    fn drop(&mut self) {
        unregister_toolbar_raw_hwnd(self.native_hwnd);
    }
}

#[cfg(all(windows, not(test)))]
fn register_toolbar_hwnd(hwnd: windows::Win32::Foundation::HWND) {
    TOOLBAR_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::Release);
}

#[cfg(all(windows, not(test)))]
fn unregister_toolbar_raw_hwnd(raw: isize) {
    if raw == 0 {
        return;
    }
    let _ = TOOLBAR_HWND.compare_exchange(
        raw,
        0,
        std::sync::atomic::Ordering::AcqRel,
        std::sync::atomic::Ordering::Acquire,
    );
}

#[cfg(all(windows, not(test)))]
pub(crate) fn toolbar_hwnd() -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{IsWindow, IsWindowVisible};

    let raw = TOOLBAR_HWND.load(std::sync::atomic::Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    if !unsafe { IsWindow(Some(hwnd)).as_bool() && IsWindowVisible(hwnd).as_bool() } {
        return None;
    }
    Some(hwnd)
}

#[cfg(windows)]
pub(crate) fn raise_toolbar_hwnd_topmost(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    };

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    }
}

#[cfg(all(windows, not(test)))]
pub(super) fn raise_toolbar_topmost(window: &Window) {
    let Some(hwnd) = crate::windows::window_hwnd(window) else {
        return;
    };
    register_toolbar_hwnd(hwnd);
    raise_toolbar_hwnd_topmost(hwnd);
}

#[cfg(all(windows, test))]
pub(super) fn raise_toolbar_topmost(_window: &Window) {}

#[cfg(all(windows, not(test)))]
pub(crate) fn ensure_toolbar_on_top() {
    if let Some(hwnd) = toolbar_hwnd() {
        raise_toolbar_hwnd_topmost(hwnd);
    }
}

#[cfg(all(windows, not(test)))]
pub(super) fn ensure_toolbar_on_top_async() {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOPMOST, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    };

    let Some(hwnd) = toolbar_hwnd() else {
        return;
    };
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    }
}

#[cfg(windows)]
fn is_window_cloaked(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};

    let mut cloaked = 0u32;
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<core::ffi::c_void>(),
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
    };
    ok && cloaked != 0
}

#[cfg(windows)]
pub(super) fn is_occluded_by_other_topmost(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindow, GetWindowRect, IsWindowVisible, GW_HWNDPREV, GW_OWNER,
    };

    let mut toolbar_rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut toolbar_rect) }.is_err()
        || toolbar_rect.right <= toolbar_rect.left
        || toolbar_rect.bottom <= toolbar_rect.top
    {
        return false;
    }

    let mut current = hwnd;
    for _ in 0..512 {
        let Ok(prev) = (unsafe { GetWindow(current, GW_HWNDPREV) }) else {
            return false;
        };
        if prev.0.is_null() {
            return false;
        }
        current = prev;
        if !unsafe { IsWindowVisible(prev).as_bool() } {
            continue;
        }
        if is_window_cloaked(prev) {
            continue;
        }
        if unsafe { GetWindow(prev, GW_OWNER) }.ok() == Some(hwnd) {
            continue;
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(prev, &mut rect) }.is_err()
            || rect.right <= rect.left
            || rect.bottom <= rect.top
        {
            continue;
        }
        if rect.right <= toolbar_rect.left
            || rect.left >= toolbar_rect.right
            || rect.bottom <= toolbar_rect.top
            || rect.top >= toolbar_rect.bottom
        {
            continue;
        }
        return true;
    }
    false
}

#[cfg(all(windows, not(test)))]
pub(super) fn ensure_toolbar_on_top_if_occluded() {
    let Some(hwnd) = toolbar_hwnd() else {
        return;
    };
    if is_occluded_by_other_topmost(hwnd) {
        raise_toolbar_hwnd_topmost(hwnd);
    }
}

pub(super) fn configure_toolbar_window(window: &Window) {
    super::super::remove_popup_frame(window);
    #[cfg(all(target_os = "macos", not(test)))]
    {
        crate::system::window_visibility::disable_macos_transitions(window);
        super::super::pin_macos_window_contents(window, false);
    }
    #[cfg(all(windows, not(test)))]
    {
        let Some(hwnd) = crate::windows::window_hwnd(window) else {
            return;
        };
        crate::system::window_composition::configure_transparent_surface(hwnd);
        register_toolbar_hwnd(hwnd);
        raise_toolbar_hwnd_topmost(hwnd);
        if !exclude_toolbar_from_capture(hwnd) {
            eprintln!("[recording-control] failed to exclude toolbar from capture");
        }
    }
}

pub(super) fn close_toolbar(window: &mut Window) {
    #[cfg(all(windows, not(test)))]
    if let Some(hwnd) = crate::windows::window_hwnd(window) {
        unregister_toolbar_raw_hwnd(hwnd.0 as isize);
    }
    #[cfg(target_os = "macos")]
    crate::system::window_visibility::hide(window);
    window.remove_window();
}
