use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
    PostMessageW, RegisterClassW, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WNDCLASSW,
    WS_OVERLAPPED,
};
use windows::core::w;

type Job = Box<dyn FnOnce() + Send + 'static>;

const WM_JOB: u32 = WM_APP + 1;

struct UiThread {
    message_window: isize,
    jobs: Mutex<VecDeque<Job>>,
}

static UI: OnceLock<UiThread> = OnceLock::new();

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
