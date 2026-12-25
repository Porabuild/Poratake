#[cfg(any(windows, test))]
use std::time::{Duration, Instant};

#[cfg(any(windows, test))]
use global_hotkey::hotkey::{Code, Modifiers};

#[cfg(any(windows, test))]
use crate::system::accelerator;
#[cfg(any(windows, test))]
use crate::system::tray::Intent;

#[cfg(any(windows, test))]
pub const DEDUPE_WINDOW: Duration = Duration::from_millis(250);

#[cfg(any(windows, test))]
pub fn is_replay_intent(intent: Intent) -> bool {
    matches!(
        intent,
        Intent::ToggleInstantReplay | Intent::SaveInstantReplay
    )
}

#[cfg(any(windows, test))]
#[derive(Default)]
pub struct ReplayHotkeyDeduper {
    last_toggle: Option<Instant>,
    last_save: Option<Instant>,
}

#[cfg(any(windows, test))]
impl ReplayHotkeyDeduper {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn allow_at(&mut self, intent: Intent, now: Instant) -> bool {
        let slot = match intent {
            Intent::ToggleInstantReplay => &mut self.last_toggle,
            Intent::SaveInstantReplay => &mut self.last_save,
            _ => return true,
        };
        if let Some(previous) = *slot {
            if now.saturating_duration_since(previous) < DEDUPE_WINDOW {
                return false;
            }
        }
        *slot = Some(now);
        true
    }

    #[cfg(windows)]
    pub fn allow(&mut self, intent: Intent) -> bool {
        self.allow_at(intent, Instant::now())
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayBinding {
    pub intent: Intent,
    pub modifiers: Modifiers,
    pub code: Code,
    pub registered: bool,
}

#[cfg(any(windows, test))]
pub fn extract_replay_bindings(
    bindings: &[(Intent, String)],
    is_registered: impl Fn(Intent) -> bool,
) -> Vec<ReplayBinding> {
    bindings
        .iter()
        .filter(|(intent, _)| is_replay_intent(*intent))
        .filter_map(|(intent, value)| {
            let parsed = accelerator::parse(value)?;
            Some(ReplayBinding {
                intent: *intent,
                modifiers: parsed.modifiers,
                code: parsed.code,
                registered: is_registered(*intent),
            })
        })
        .collect()
}

#[cfg(any(windows, test))]
pub fn vkey_to_code(vkey: u16) -> Option<Code> {
    match vkey {
        0x30 => Some(Code::Digit0),
        0x31 => Some(Code::Digit1),
        0x32 => Some(Code::Digit2),
        0x33 => Some(Code::Digit3),
        0x34 => Some(Code::Digit4),
        0x35 => Some(Code::Digit5),
        0x36 => Some(Code::Digit6),
        0x37 => Some(Code::Digit7),
        0x38 => Some(Code::Digit8),
        0x39 => Some(Code::Digit9),
        0x41 => Some(Code::KeyA),
        0x42 => Some(Code::KeyB),
        0x43 => Some(Code::KeyC),
        0x44 => Some(Code::KeyD),
        0x45 => Some(Code::KeyE),
        0x46 => Some(Code::KeyF),
        0x47 => Some(Code::KeyG),
        0x48 => Some(Code::KeyH),
        0x49 => Some(Code::KeyI),
        0x4A => Some(Code::KeyJ),
        0x4B => Some(Code::KeyK),
        0x4C => Some(Code::KeyL),
        0x4D => Some(Code::KeyM),
        0x4E => Some(Code::KeyN),
        0x4F => Some(Code::KeyO),
        0x50 => Some(Code::KeyP),
        0x51 => Some(Code::KeyQ),
        0x52 => Some(Code::KeyR),
        0x53 => Some(Code::KeyS),
        0x54 => Some(Code::KeyT),
        0x55 => Some(Code::KeyU),
        0x56 => Some(Code::KeyV),
        0x57 => Some(Code::KeyW),
        0x58 => Some(Code::KeyX),
        0x59 => Some(Code::KeyY),
        0x5A => Some(Code::KeyZ),
        0x70 => Some(Code::F1),
        0x71 => Some(Code::F2),
        0x72 => Some(Code::F3),
        0x73 => Some(Code::F4),
        0x74 => Some(Code::F5),
        0x75 => Some(Code::F6),
        0x76 => Some(Code::F7),
        0x77 => Some(Code::F8),
        0x78 => Some(Code::F9),
        0x79 => Some(Code::F10),
        0x7A => Some(Code::F11),
        0x7B => Some(Code::F12),
        0x20 => Some(Code::Space),
        0x0D => Some(Code::Enter),
        0x09 => Some(Code::Tab),
        0x1B => Some(Code::Escape),
        0x08 => Some(Code::Backspace),
        0x2E => Some(Code::Delete),
        0x2D => Some(Code::Insert),
        0x24 => Some(Code::Home),
        0x23 => Some(Code::End),
        0x21 => Some(Code::PageUp),
        0x22 => Some(Code::PageDown),
        0x26 => Some(Code::ArrowUp),
        0x28 => Some(Code::ArrowDown),
        0x25 => Some(Code::ArrowLeft),
        0x27 => Some(Code::ArrowRight),
        0x2C => Some(Code::PrintScreen),
        0xBD => Some(Code::Minus),
        0xBB => Some(Code::Equal),
        0xDB => Some(Code::BracketLeft),
        0xDD => Some(Code::BracketRight),
        0xDC => Some(Code::Backslash),
        0xBA => Some(Code::Semicolon),
        0xDE => Some(Code::Quote),
        0xBC => Some(Code::Comma),
        0xBE => Some(Code::Period),
        0xBF => Some(Code::Slash),
        0xC0 => Some(Code::Backquote),
        _ => None,
    }
}

#[cfg(any(windows, test))]
#[derive(Default)]
pub struct RawInputMatcher {
    lshift: bool,
    rshift: bool,
    lctrl: bool,
    rctrl: bool,
    lalt: bool,
    ralt: bool,
    lwin: bool,
    rwin: bool,
    chord: Modifiers,
    pressed: Vec<Code>,
    bindings: Vec<ReplayBinding>,
}

#[cfg(any(windows, test))]
impl RawInputMatcher {
    pub fn set_bindings(&mut self, bindings: Vec<ReplayBinding>) {
        self.bindings = bindings;
    }

    pub fn current_modifiers(&self) -> Modifiers {
        let mut modifiers = Modifiers::empty();
        if self.lshift || self.rshift {
            modifiers |= Modifiers::SHIFT;
        }
        if self.lctrl || self.rctrl {
            modifiers |= Modifiers::CONTROL;
        }
        if self.lalt || self.ralt {
            modifiers |= Modifiers::ALT;
        }
        if self.lwin || self.rwin {
            modifiers |= Modifiers::SUPER;
        }
        modifiers
    }

    fn modifier_state(&mut self, vkey: u16, make_code: u16, is_e0: bool) -> Option<&mut bool> {
        match vkey {
            0x10 if make_code == 0x36 => Some(&mut self.rshift),
            0x10 => Some(&mut self.lshift),
            0xA0 => Some(&mut self.lshift),
            0xA1 => Some(&mut self.rshift),
            0x11 if is_e0 => Some(&mut self.rctrl),
            0x11 => Some(&mut self.lctrl),
            0xA2 => Some(&mut self.lctrl),
            0xA3 => Some(&mut self.rctrl),
            0x12 if is_e0 => Some(&mut self.ralt),
            0x12 => Some(&mut self.lalt),
            0xA4 => Some(&mut self.lalt),
            0xA5 => Some(&mut self.ralt),
            0x5B => Some(&mut self.lwin),
            0x5C => Some(&mut self.rwin),
            _ => None,
        }
    }

    pub fn process_key(
        &mut self,
        vkey: u16,
        make_code: u16,
        is_break: bool,
        is_e0: bool,
    ) -> Option<Intent> {
        if vkey == 0 || vkey == 0xFF {
            return None;
        }
        if let Some(held) = self.modifier_state(vkey, make_code, is_e0) {
            *held = !is_break;
            if !is_break {
                self.chord = self.current_modifiers();
            }
            return None;
        }

        let code = vkey_to_code(vkey)?;
        let was_pressed = self.pressed.contains(&code);
        let held = self.current_modifiers();
        let chord = std::mem::replace(&mut self.chord, held);
        match (is_break, was_pressed) {
            (false, true) => None,
            (false, false) => {
                self.pressed.push(code);
                self.find_binding(code, held).map(|binding| binding.intent)
            }
            (true, true) => {
                self.pressed.retain(|held| *held != code);
                None
            }
            (true, false) => self
                .find_binding(code, chord)
                .filter(|binding| !binding.registered)
                .map(|binding| binding.intent),
        }
    }

    fn find_binding(&self, code: Code, modifiers: Modifiers) -> Option<&ReplayBinding> {
        self.bindings
            .iter()
            .find(|binding| binding.code == code && binding.modifiers == modifiers)
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use std::thread::JoinHandle;

    use parking_lot::Mutex;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::{
        GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
        RAWINPUTHEADER, RAWKEYBOARD, RIDEV_INPUTSINK, RIDEV_REMOVE, RID_INPUT, RIM_TYPEKEYBOARD,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        PostMessageW, PostQuitMessage, RegisterClassExW, TranslateMessage, UnregisterClassW,
        HWND_MESSAGE, MSG, RI_KEY_BREAK, RI_KEY_E0, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE,
        WM_DESTROY, WM_INPUT, WNDCLASSEXW,
    };

    use super::{extract_replay_bindings, RawInputMatcher, ReplayHotkeyDeduper};
    use crate::system::tray::Intent;

    const CLASS_NAME: PCWSTR = w!("PoratakeRawInputHotkeys");

    struct ObserverState {
        matcher: RawInputMatcher,
        deduper: ReplayHotkeyDeduper,
        sender: Option<smol::channel::Sender<Intent>>,
        hwnd: isize,
        stopping: bool,
        thread: Option<JoinHandle<()>>,
    }

    impl ObserverState {
        fn new() -> Self {
            Self {
                matcher: RawInputMatcher::default(),
                deduper: ReplayHotkeyDeduper::new(),
                sender: None,
                hwnd: 0,
                stopping: false,
                thread: None,
            }
        }
    }

    static OBSERVER: OnceLock<Mutex<ObserverState>> = OnceLock::new();

    fn observer() -> &'static Mutex<ObserverState> {
        OBSERVER.get_or_init(|| Mutex::new(ObserverState::new()))
    }

    pub fn start(bindings: &[(Intent, String)]) -> smol::channel::Receiver<Intent> {
        let (tx, rx) = smol::channel::unbounded();
        let parsed = extract_replay_bindings(bindings, |_| false);
        let mut state = observer().lock();
        state.matcher.set_bindings(parsed);
        state.sender = Some(tx);
        state.stopping = false;
        if state.thread.is_none() {
            state.thread = std::thread::Builder::new()
                .name("raw-input-hotkeys".into())
                .spawn(run_observer_loop)
                .ok();
        }
        rx
    }

    pub fn update_bindings(bindings: &[(Intent, String)], is_registered: impl Fn(Intent) -> bool) {
        let parsed = extract_replay_bindings(bindings, is_registered);
        observer().lock().matcher.set_bindings(parsed);
    }

    pub fn should_dispatch(intent: Intent) -> bool {
        observer().lock().deduper.allow(intent)
    }

    pub fn stop() {
        let (hwnd, thread) = {
            let mut state = observer().lock();
            state.stopping = true;
            state.sender = None;
            (state.hwnd, state.thread.take())
        };
        if hwnd != 0 {
            let _ = unsafe {
                PostMessageW(
                    Some(HWND(hwnd as *mut c_void)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        }
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }

    fn run_observer_loop() {
        let instance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(raw_input_wnd_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        unsafe {
            RegisterClassExW(&class);
        }

        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS_NAME,
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance.into()),
                None,
            )
        }) else {
            let _ = unsafe { UnregisterClassW(CLASS_NAME, Some(instance.into())) };
            observer().lock().thread = None;
            return;
        };

        let device = RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x06,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        };
        if let Err(error) = unsafe {
            RegisterRawInputDevices(&[device], std::mem::size_of::<RAWINPUTDEVICE>() as u32)
        } {
            eprintln!("[raw-input] RegisterRawInputDevices failed: {error}");
            let _ = unsafe { DestroyWindow(hwnd) };
            let _ = unsafe { UnregisterClassW(CLASS_NAME, Some(instance.into())) };
            observer().lock().thread = None;
            return;
        }

        let already_stopping = {
            let mut state = observer().lock();
            if state.stopping {
                true
            } else {
                state.hwnd = hwnd.0 as isize;
                false
            }
        };
        if already_stopping {
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }

        let mut message = MSG::default();
        loop {
            let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
            if result.0 == 0 || result.0 == -1 {
                break;
            }
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }

        let _ = unsafe { UnregisterClassW(CLASS_NAME, Some(instance.into())) };
        let mut state = observer().lock();
        state.hwnd = 0;
        state.thread = None;
    }

    fn handle_wm_input(lparam: LPARAM) {
        let hrawinput = HRAWINPUT(lparam.0 as *mut c_void);
        let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
        let mut needed = 0_u32;
        let query =
            unsafe { GetRawInputData(hrawinput, RID_INPUT, None, &mut needed, header_size) };
        if query == u32::MAX || needed == 0 || (needed as usize) > std::mem::size_of::<RAWINPUT>() {
            return;
        }

        let mut raw = RAWINPUT::default();
        let mut capacity = std::mem::size_of::<RAWINPUT>() as u32;
        let read = unsafe {
            GetRawInputData(
                hrawinput,
                RID_INPUT,
                Some((&mut raw as *mut RAWINPUT).cast::<c_void>()),
                &mut capacity,
                header_size,
            )
        };
        let min_keyboard_bytes =
            std::mem::size_of::<RAWINPUTHEADER>() + std::mem::size_of::<RAWKEYBOARD>();
        if read == u32::MAX
            || (read as usize) < min_keyboard_bytes
            || raw.header.dwType != RIM_TYPEKEYBOARD.0
        {
            return;
        }

        let keyboard = unsafe { raw.data.keyboard };
        let is_break = (keyboard.Flags & RI_KEY_BREAK as u16) != 0;
        let is_e0 = (keyboard.Flags & RI_KEY_E0 as u16) != 0;

        let matched = {
            let mut state = observer().lock();
            state
                .matcher
                .process_key(keyboard.VKey, keyboard.MakeCode, is_break, is_e0)
                .and_then(|intent| state.sender.clone().map(|sender| (intent, sender)))
        };
        if let Some((intent, sender)) = matched {
            let _ = sender.try_send(intent);
        }
    }

    unsafe extern "system" fn raw_input_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_INPUT => {
                handle_wm_input(lparam);
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_CLOSE => {
                let remove = RAWINPUTDEVICE {
                    usUsagePage: 0x01,
                    usUsage: 0x06,
                    dwFlags: RIDEV_REMOVE,
                    hwndTarget: HWND::default(),
                };
                let _ = unsafe {
                    RegisterRawInputDevices(&[remove], std::mem::size_of::<RAWINPUTDEVICE>() as u32)
                };
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}

#[cfg(windows)]
pub use platform::{should_dispatch, start, stop, update_bindings};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduper_suppresses_duplicate_replay_triggers_within_250ms() {
        let mut deduper = ReplayHotkeyDeduper::new();
        let t0 = Instant::now();
        assert!(deduper.allow_at(Intent::SaveInstantReplay, t0));
        assert!(!deduper.allow_at(Intent::SaveInstantReplay, t0 + Duration::from_millis(50)));
        assert!(!deduper.allow_at(Intent::SaveInstantReplay, t0 + Duration::from_millis(249)));
        assert!(deduper.allow_at(Intent::ToggleInstantReplay, t0 + Duration::from_millis(10)));
        assert!(deduper.allow_at(Intent::SaveInstantReplay, t0 + Duration::from_millis(250)));
        assert!(deduper.allow_at(Intent::CaptureArea, t0));
        assert!(deduper.allow_at(Intent::CaptureArea, t0 + Duration::from_millis(1)));
    }

    #[test]
    fn matcher_observes_modifiers_suppresses_repeat_and_matches_replay_bindings() {
        let mut matcher = RawInputMatcher::default();
        matcher.set_bindings(extract_replay_bindings(
            &[
                (Intent::CaptureArea, "Alt+Shift+4".into()),
                (Intent::ToggleInstantReplay, "Alt+Shift+R".into()),
                (Intent::SaveInstantReplay, "Alt+F10".into()),
            ],
            |_| false,
        ));

        assert_eq!(matcher.process_key(0x12, 0x38, false, false), None);
        assert_eq!(
            matcher.process_key(0x79, 0x44, false, false),
            Some(Intent::SaveInstantReplay)
        );
        assert_eq!(matcher.process_key(0x79, 0x44, false, false), None);
        assert_eq!(matcher.process_key(0x79, 0x44, true, false), None);
        assert_eq!(
            matcher.process_key(0x79, 0x44, false, false),
            Some(Intent::SaveInstantReplay)
        );
        assert_eq!(matcher.process_key(0x79, 0x44, true, false), None);

        assert_eq!(matcher.process_key(0x10, 0x2A, false, false), None);
        assert_eq!(matcher.process_key(0x34, 0x05, false, false), None);
        assert_eq!(matcher.process_key(0x34, 0x05, true, false), None);
        assert_eq!(
            matcher.process_key(0x52, 0x13, false, false),
            Some(Intent::ToggleInstantReplay)
        );
        assert_eq!(matcher.process_key(0x52, 0x13, true, false), None);
        assert_eq!(matcher.process_key(0x10, 0x2A, true, false), None);
        assert_eq!(matcher.process_key(0x12, 0x38, true, false), None);
        assert_eq!(matcher.current_modifiers(), Modifiers::empty());
    }

    #[test]
    fn matcher_tracks_left_and_right_modifiers_independently() {
        let mut matcher = RawInputMatcher::default();
        matcher.set_bindings(extract_replay_bindings(
            &[(Intent::ToggleInstantReplay, "Control+Shift+R".into())],
            |_| false,
        ));

        assert_eq!(matcher.process_key(0x11, 0x1D, false, false), None);
        assert_eq!(matcher.process_key(0x11, 0x1D, false, true), None);
        assert_eq!(matcher.process_key(0x11, 0x1D, true, false), None);
        assert_eq!(matcher.current_modifiers(), Modifiers::CONTROL);

        assert_eq!(matcher.process_key(0x10, 0x36, false, false), None);
        assert_eq!(
            matcher.process_key(0x52, 0x13, false, false),
            Some(Intent::ToggleInstantReplay)
        );
        assert_eq!(matcher.process_key(0x52, 0x13, true, false), None);
        assert_eq!(matcher.process_key(0x11, 0x1D, true, true), None);
        assert_eq!(matcher.process_key(0x10, 0x36, true, false), None);
        assert_eq!(matcher.current_modifiers(), Modifiers::empty());
    }

    fn swallowed_toggle(registered: bool, modifiers_released_first: bool) -> Option<Intent> {
        let mut matcher = RawInputMatcher::default();
        matcher.set_bindings(extract_replay_bindings(
            &[(Intent::ToggleInstantReplay, "Alt+Shift+R".into())],
            |_| registered,
        ));
        matcher.process_key(0x12, 0x38, false, false);
        matcher.process_key(0x10, 0x2A, false, false);
        if modifiers_released_first {
            matcher.process_key(0x10, 0x2A, true, false);
            matcher.process_key(0x12, 0x38, true, false);
        }
        matcher.process_key(0x52, 0x13, true, false)
    }

    #[test]
    fn a_shortcut_taken_by_another_program_fires_when_its_key_is_released() {
        for modifiers_released_first in [false, true] {
            assert_eq!(
                swallowed_toggle(false, modifiers_released_first),
                Some(Intent::ToggleInstantReplay)
            );
            assert_eq!(swallowed_toggle(true, modifiers_released_first), None);
        }
    }

    #[test]
    fn a_swallowed_key_only_matches_the_modifiers_of_its_own_press() {
        let mut matcher = RawInputMatcher::default();
        matcher.set_bindings(extract_replay_bindings(
            &[(Intent::ToggleInstantReplay, "Alt+Shift+R".into())],
            |_| false,
        ));
        matcher.process_key(0x12, 0x38, false, false);
        assert_eq!(matcher.process_key(0x52, 0x13, true, false), None);
        matcher.process_key(0x10, 0x2A, false, false);
        matcher.process_key(0x10, 0x2A, true, false);
        matcher.process_key(0x12, 0x38, true, false);
        matcher.process_key(0x5B, 0x5B, false, true);
        assert_eq!(matcher.process_key(0x52, 0x13, true, false), None);
    }

    #[test]
    fn virtual_key_mapping_covers_alphanumerics_function_and_navigation_keys() {
        assert_eq!(vkey_to_code(0x41), Some(Code::KeyA));
        assert_eq!(vkey_to_code(0x5A), Some(Code::KeyZ));
        assert_eq!(vkey_to_code(0x30), Some(Code::Digit0));
        assert_eq!(vkey_to_code(0x39), Some(Code::Digit9));
        assert_eq!(vkey_to_code(0x70), Some(Code::F1));
        assert_eq!(vkey_to_code(0x79), Some(Code::F10));
        assert_eq!(vkey_to_code(0x7B), Some(Code::F12));
        assert_eq!(vkey_to_code(0x20), Some(Code::Space));
        assert_eq!(vkey_to_code(0xFF), None);
    }
}
