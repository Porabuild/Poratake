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
    static HOOK_STATE: std::cell::RefCell<Vec<HookState>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn register_hook_state(slots: &mut Vec<HookState>, state: HookState) {
    slots.retain(|existing| existing.hook != state.hook);
    slots.push(state);
}

fn remove_hook_state(slots: &mut Vec<HookState>, hook: isize) {
    slots.retain(|existing| existing.hook != hook);
}

fn matching_hook_states(slots: &[HookState], hook: isize) -> impl Iterator<Item = &HookState> {
    slots
        .iter()
        .filter(move |state| hook == 0 || state.hook == hook)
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
    hook: HWINEVENTHOOK,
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
    let hook_raw = hook.0 as isize;
    HOOK_STATE.with_borrow(|slots| {
        for state in matching_hook_states(slots, hook_raw) {
            if is_eligible_replay_window(root, &state.excluded_pids) {
                let _ = state.sender.send(root.0 as isize);
            }
        }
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
                HOOK_STATE.with_borrow_mut(|slots| {
                    register_hook_state(
                        slots,
                        HookState {
                            hook: hook_raw,
                            excluded_pids,
                            sender,
                        },
                    );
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
            HOOK_STATE.with_borrow_mut(|slots| {
                remove_hook_state(slots, hook);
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

    #[test]
    fn hook_state_tracks_multiple_watchers_independently() {
        let (tx1, _rx1) = mpsc::channel();
        let (tx2, _rx2) = mpsc::channel();
        let mut slots = Vec::new();
        register_hook_state(
            &mut slots,
            HookState {
                hook: 1,
                excluded_pids: vec![10],
                sender: tx1,
            },
        );
        register_hook_state(
            &mut slots,
            HookState {
                hook: 2,
                excluded_pids: vec![20],
                sender: tx2,
            },
        );
        assert_eq!(matching_hook_states(&slots, 1).count(), 1);
        assert_eq!(matching_hook_states(&slots, 2).count(), 1);
        assert_eq!(matching_hook_states(&slots, 0).count(), 2);

        remove_hook_state(&mut slots, 1);
        assert_eq!(matching_hook_states(&slots, 1).count(), 0);
        assert_eq!(matching_hook_states(&slots, 2).count(), 1);
    }
}
