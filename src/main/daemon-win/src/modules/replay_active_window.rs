use super::window_selector::eligible_capture_window;
use std::sync::mpsc::{self, Receiver, Sender};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_SYSTEM_FOREGROUND, EnumWindows, GA_ROOT, GetAncestor, GetForegroundWindow,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};

struct HookState {
    hook: isize,
    excluded_pids: Vec<u32>,
    sender: Sender<isize>,
}

thread_local! {
    static HOOK_STATE: std::cell::RefCell<Option<HookState>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn normalize_root_window(hwnd: HWND) -> Option<HWND> {
    if hwnd.0.is_null() {
        return None;
    }
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    let candidate = if root.0.is_null() { hwnd } else { root };
    Some(candidate)
}

pub(super) fn is_eligible_replay_window(hwnd: HWND, excluded_pids: &[u32]) -> bool {
    let Some((_, pid)) = eligible_capture_window(hwnd) else {
        return false;
    };
    !excluded_pids.contains(&pid)
}

pub(super) fn resolve_initial_active_window(excluded_pids: &[u32]) -> Option<HWND> {
    let foreground = unsafe { GetForegroundWindow() };
    if let Some(root) = normalize_root_window(foreground)
        && is_eligible_replay_window(root, excluded_pids)
    {
        return Some(root);
    }

    struct Search<'a> {
        excluded_pids: &'a [u32],
        found: Option<HWND>,
    }

    unsafe extern "system" fn enum_proc(window: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let search = unsafe { &mut *(lparam.0 as *mut Search<'_>) };
        if is_eligible_replay_window(window, search.excluded_pids) {
            search.found = Some(window);
            return windows::core::BOOL(0);
        }
        windows::core::BOOL(1)
    }

    let mut search = Search {
        excluded_pids,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut search as *mut _ as isize));
    }
    search.found
}

unsafe extern "system" fn foreground_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND || id_object != 0 {
        return;
    }
    let Some(root) = normalize_root_window(hwnd) else {
        return;
    };
    HOOK_STATE.with_borrow(|slot| {
        let Some(state) = slot.as_ref() else {
            return;
        };
        if !is_eligible_replay_window(root, &state.excluded_pids) {
            return;
        }
        let _ = state.sender.send(root.0 as isize);
    });
}

pub(super) struct ForegroundWatcher {
    hook: isize,
}

impl ForegroundWatcher {
    pub(super) fn start(excluded_pids: Vec<u32>) -> Result<(Self, Receiver<isize>), String> {
        let (sender, receiver) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        crate::ui::run_on_ui(move || {
            let hook = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(foreground_event_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            let hook_raw = hook.0 as isize;
            if hook_raw != 0 {
                HOOK_STATE.with_borrow_mut(|slot| {
                    *slot = Some(HookState {
                        hook: hook_raw,
                        excluded_pids,
                        sender,
                    });
                });
            }
            let _ = ready_tx.send(hook_raw);
        });
        let hook_raw = ready_rx
            .recv()
            .map_err(|_| "Foreground watcher failed to initialize".to_string())?;
        if hook_raw == 0 {
            return Err("Failed to register foreground window hook".to_string());
        }
        Ok((Self { hook: hook_raw }, receiver))
    }
}

impl Drop for ForegroundWatcher {
    fn drop(&mut self) {
        let hook = self.hook;
        crate::ui::run_on_ui(move || {
            if hook != 0 {
                unsafe {
                    let _ = UnhookWinEvent(HWINEVENTHOOK(hook as *mut _));
                }
            }
            HOOK_STATE.with_borrow_mut(|slot| {
                if slot.as_ref().is_some_and(|state| state.hook == hook) {
                    *slot = None;
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_root_window_rejects_null() {
        assert!(normalize_root_window(HWND::default()).is_none());
    }

    #[test]
    fn is_eligible_replay_window_rejects_null() {
        assert!(!is_eligible_replay_window(HWND::default(), &[]));
    }
}
