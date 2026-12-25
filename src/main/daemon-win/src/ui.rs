use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
    PostMessageW, RegisterClassW, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_DISPLAYCHANGE,
    WM_SETTINGCHANGE, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_OVERLAPPED, WS_POPUP,
};
use windows::core::w;

type Job = Box<dyn FnOnce() + Send + 'static>;

const WM_JOB: u32 = WM_APP + 1;

static DISPLAY_CHANGE_GENERATION: AtomicU64 = AtomicU64::new(0);

struct UiThread {
    message_window: isize,
    jobs: Mutex<VecDeque<Job>>,
}

static UI: OnceLock<UiThread> = OnceLock::new();

pub fn display_change_generation() -> u64 {
    DISPLAY_CHANGE_GENERATION.load(Ordering::Acquire)
}

unsafe extern "system" fn display_listener_wndproc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if matches!(message, WM_DISPLAYCHANGE | WM_SETTINGCHANGE) {
        DISPLAY_CHANGE_GENERATION.fetch_add(1, Ordering::Release);
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

unsafe extern "system" fn message_wndproc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_JOB {
        run_pending_jobs();
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

pub fn init() {
    UI.get_or_init(|| {
        let (sender, receiver) = std::sync::mpsc::channel::<isize>();

        std::thread::spawn(move || {
            unsafe {
                let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            }

            let instance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
            let class_name = w!("PoratakeUiMessageWindow");
            let class = WNDCLASSW {
                lpfnWndProc: Some(message_wndproc),
                hInstance: instance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            unsafe {
                let _ = RegisterClassW(&class);
            }
            let message_window = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class_name,
                    w!(""),
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    Some(instance.into()),
                    None,
                )
            }
            .map(|hwnd| hwnd.0 as isize)
            .unwrap_or(0);

            let listener_class_name = w!("PoratakeDisplayListenerWindow");
            let listener_class = WNDCLASSW {
                lpfnWndProc: Some(display_listener_wndproc),
                hInstance: instance.into(),
                lpszClassName: listener_class_name,
                ..Default::default()
            };
            unsafe {
                let _ = RegisterClassW(&listener_class);
                let _ = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    listener_class_name,
                    w!(""),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                );
            }

            let _ = sender.send(message_window);

            let mut message = MSG::default();
            loop {
                let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
                if result.0 <= 0 {
                    break;
                }

                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        });

        let message_window = receiver.recv().expect("UI thread failed to start");
        UiThread {
            message_window,
            jobs: Mutex::new(VecDeque::new()),
        }
    });
}

pub fn run_on_ui<F: FnOnce() + Send + 'static>(job: F) {
    init();
    let Some(ui) = UI.get() else {
        return;
    };

    if let Ok(mut jobs) = ui.jobs.lock() {
        jobs.push_back(Box::new(job));
    }

    if ui.message_window != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(ui.message_window as *mut _)),
                WM_JOB,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn run_pending_jobs() {
    let Some(ui) = UI.get() else {
        return;
    };

    loop {
        let job = ui.jobs.lock().ok().and_then(|mut jobs| jobs.pop_front());
        let Some(job) = job else {
            break;
        };
        job();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_listener_bumps_generation_on_display_and_setting_changes() {
        let start = display_change_generation();
        let _ = unsafe {
            display_listener_wndproc(HWND::default(), WM_DISPLAYCHANGE, WPARAM(0), LPARAM(0))
        };
        let after_display = display_change_generation();
        assert!(after_display > start);
        let _ = unsafe {
            display_listener_wndproc(HWND::default(), WM_SETTINGCHANGE, WPARAM(0), LPARAM(0))
        };
        assert!(display_change_generation() > after_display);
    }
}
