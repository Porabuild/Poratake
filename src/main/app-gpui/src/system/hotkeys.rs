use std::collections::HashMap;

#[cfg(any(target_os = "linux", test))]
use global_hotkey::hotkey::Modifiers;
use global_hotkey::hotkey::{Code, HotKey};
use global_hotkey::GlobalHotKeyManager;

use crate::config::schema::SettingsConfig;
use crate::system::accelerator;
use crate::system::tray::Intent;

pub fn bindings(config: &SettingsConfig) -> Vec<(Intent, String)> {
    if !crate::system::capabilities::global_shortcuts_supported() {
        return Vec::new();
    }
    let shortcuts = &config.shortcuts;
    vec![
        (Intent::CaptureArea, shortcuts.screenshot.area.clone()),
        (Intent::CaptureWindow, shortcuts.screenshot.window.clone()),
        (Intent::CaptureScreen, shortcuts.screenshot.screen.clone()),
        (Intent::AllInOne, shortcuts.all_in_one.clone()),
        (Intent::CaptureText, shortcuts.capture_text.clone()),
        (Intent::ScanQrCode, shortcuts.scan_qrcode.clone()),
        (Intent::TimerCapture, shortcuts.timer_capture.clone()),
        (Intent::ScrollCapture, shortcuts.scroll_capture.clone()),
        (Intent::History, shortcuts.history.clone()),
        (Intent::OpenInEditor, shortcuts.open_in_editor.clone()),
        (
            Intent::OpenClipboardInEditor,
            shortcuts.clipboard_in_editor.clone(),
        ),
        (Intent::RecordArea, shortcuts.recording.area.clone()),
        (Intent::RecordWindow, shortcuts.recording.window.clone()),
        (Intent::RecordScreen, shortcuts.recording.screen.clone()),
        (
            Intent::ToggleInstantReplay,
            shortcuts.recording.toggle_instant_replay.clone(),
        ),
        (
            Intent::SaveInstantReplay,
            shortcuts.recording.save_instant_replay.clone(),
        ),
    ]
    .into_iter()
    .filter(|(intent, _)| intent.is_supported())
    .filter(|(_, value)| !value.trim().is_empty())
    .collect()
}

pub struct HotkeyRegistry {
    manager: Option<GlobalHotKeyManager>,
    registered: Vec<HotKey>,
    intents: HashMap<u32, Intent>,
    pre_recording_escape: Option<HotKey>,
    scroll_capture_done: Option<HotKey>,
    scroll_capture_cancel: Option<HotKey>,
    #[cfg(target_os = "linux")]
    wayland: Option<WaylandPortalShortcuts>,
}

impl HotkeyRegistry {
    pub fn new() -> Self {
        #[cfg(target_os = "linux")]
        if crate::system::linux_session::current()
            == crate::system::linux_session::LinuxSession::Wayland
        {
            return Self {
                manager: None,
                registered: Vec::new(),
                intents: HashMap::new(),
                pre_recording_escape: None,
                scroll_capture_done: None,
                scroll_capture_cancel: None,
                wayland: None,
            };
        }
        if !crate::system::capabilities::global_shortcuts_supported() {
            return Self {
                manager: None,
                registered: Vec::new(),
                intents: HashMap::new(),
                pre_recording_escape: None,
                scroll_capture_done: None,
                scroll_capture_cancel: None,
                #[cfg(target_os = "linux")]
                wayland: None,
            };
        }
        let manager = match GlobalHotKeyManager::new() {
            Ok(manager) => Some(manager),
            Err(error) => {
                eprintln!("[hotkey] manager unavailable: {error}");
                None
            }
        };
        Self {
            manager,
            registered: Vec::new(),
            intents: HashMap::new(),
            pre_recording_escape: None,
            scroll_capture_done: None,
            scroll_capture_cancel: None,
            #[cfg(target_os = "linux")]
            wayland: None,
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn set_wayland_intent_sink(&mut self, sink: Box<dyn Fn(Intent) + Send + 'static>) {
        if crate::system::linux_session::current()
            == crate::system::linux_session::LinuxSession::Wayland
        {
            self.wayland = Some(WaylandPortalShortcuts::start(sink));
        }
    }

    pub fn intent_for(&self, id: u32) -> Option<Intent> {
        self.intents.get(&id).copied()
    }

    pub fn is_pre_recording_escape(&self, id: u32) -> bool {
        self.pre_recording_escape
            .is_some_and(|hotkey| hotkey.id() == id)
    }

    pub fn set_pre_recording_escape(&mut self, enabled: bool) {
        let Some(manager) = &self.manager else {
            return;
        };
        if enabled {
            if self.pre_recording_escape.is_some() {
                return;
            }
            let hotkey = HotKey::new(None, Code::Escape);
            match manager.register(hotkey) {
                Ok(()) => self.pre_recording_escape = Some(hotkey),
                Err(error) => eprintln!("[hotkey] register pre-recording Escape failed: {error}"),
            }
            return;
        }
        let Some(hotkey) = self.pre_recording_escape else {
            return;
        };
        if let Err(error) = manager.unregister(hotkey) {
            eprintln!("[hotkey] unregister pre-recording Escape failed: {error}");
            return;
        }
        self.pre_recording_escape = None;
    }

    pub fn is_scroll_capture_done(&self, id: u32) -> bool {
        self.scroll_capture_done
            .is_some_and(|hotkey| hotkey.id() == id)
    }

    pub fn is_scroll_capture_cancel(&self, id: u32) -> bool {
        self.scroll_capture_cancel
            .is_some_and(|hotkey| hotkey.id() == id)
    }

    #[cfg(target_os = "macos")]
    pub fn set_scroll_capture_shortcuts(&mut self, enabled: bool) {
        let Some(manager) = &self.manager else {
            return;
        };
        if enabled {
            if self.scroll_capture_done.is_some() {
                return;
            }
            let done = HotKey::new(None, Code::Enter);
            let cancel = HotKey::new(None, Code::Escape);
            match manager.register(done).and(manager.register(cancel)) {
                Ok(()) => {
                    self.scroll_capture_done = Some(done);
                    self.scroll_capture_cancel = Some(cancel);
                }
                Err(error) => {
                    eprintln!("[hotkey] register scroll-capture shortcuts failed: {error}");
                    let _ = manager.unregister(done);
                }
            }
            return;
        }
        if let Some(hotkey) = self.scroll_capture_done.take() {
            if let Err(error) = manager.unregister(hotkey) {
                eprintln!("[hotkey] unregister scroll-capture Enter failed: {error}");
                self.scroll_capture_done = Some(hotkey);
            }
        }
        if let Some(hotkey) = self.scroll_capture_cancel.take() {
            if let Err(error) = manager.unregister(hotkey) {
                eprintln!("[hotkey] unregister scroll-capture Escape failed: {error}");
                self.scroll_capture_cancel = Some(hotkey);
            }
        }
    }

    pub fn apply(&mut self, bindings: &[(Intent, String)]) {
        self.register_bindings(bindings);
        #[cfg(windows)]
        crate::system::raw_input_hotkeys::update_bindings(bindings, |intent| {
            self.intents
                .values()
                .any(|registered| *registered == intent)
        });
    }

    fn register_bindings(&mut self, bindings: &[(Intent, String)]) {
        #[cfg(target_os = "linux")]
        if let Some(wayland) = &self.wayland {
            wayland.apply(bindings);
            return;
        }
        let Some(manager) = &self.manager else {
            return;
        };

        if !self.registered.is_empty() {
            if let Err(error) = manager.unregister_all(&self.registered) {
                eprintln!("[hotkey] unregister failed: {error}");
            }
            self.registered.clear();
        }
        self.intents.clear();

        for (intent, value) in bindings {
            let Some(parsed) = accelerator::parse(value) else {
                eprintln!("[hotkey] unsupported accelerator {value:?} for {intent:?}");
                continue;
            };
            let hotkey = parsed.hotkey();
            if self.intents.contains_key(&hotkey.id()) {
                continue;
            }
            match manager.register(hotkey) {
                Ok(()) => {
                    self.intents.insert(hotkey.id(), *intent);
                    self.registered.push(hotkey);
                }
                Err(error) => eprintln!("[hotkey] register {value:?} failed: {error}"),
            }
        }
    }
}

impl Default for HotkeyRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(target_os = "linux", test))]
pub fn xdg_preferred_trigger(value: &str) -> Option<String> {
    let parsed = accelerator::parse(value)?;
    let mut parts: Vec<String> = Vec::new();
    if parsed.modifiers.contains(Modifiers::SUPER) {
        parts.push("LOGO".into());
    }
    if parsed.modifiers.contains(Modifiers::CONTROL) {
        parts.push("CTRL".into());
    }
    if parsed.modifiers.contains(Modifiers::ALT) {
        parts.push("ALT".into());
    }
    if parsed.modifiers.contains(Modifiers::SHIFT) {
        parts.push("SHIFT".into());
    }
    let key = xdg_key_name(parsed.code)?;
    parts.push(key.into());
    Some(parts.join("+"))
}

#[cfg(any(target_os = "linux", test))]
fn xdg_key_name(code: Code) -> Option<&'static str> {
    match code {
        Code::Digit0 => Some("0"),
        Code::Digit1 => Some("1"),
        Code::Digit2 => Some("2"),
        Code::Digit3 => Some("3"),
        Code::Digit4 => Some("4"),
        Code::Digit5 => Some("5"),
        Code::Digit6 => Some("6"),
        Code::Digit7 => Some("7"),
        Code::Digit8 => Some("8"),
        Code::Digit9 => Some("9"),
        Code::KeyA => Some("a"),
        Code::KeyB => Some("b"),
        Code::KeyC => Some("c"),
        Code::KeyD => Some("d"),
        Code::KeyE => Some("e"),
        Code::KeyF => Some("f"),
        Code::KeyG => Some("g"),
        Code::KeyH => Some("h"),
        Code::KeyI => Some("i"),
        Code::KeyJ => Some("j"),
        Code::KeyK => Some("k"),
        Code::KeyL => Some("l"),
        Code::KeyM => Some("m"),
        Code::KeyN => Some("n"),
        Code::KeyO => Some("o"),
        Code::KeyP => Some("p"),
        Code::KeyQ => Some("q"),
        Code::KeyR => Some("r"),
        Code::KeyS => Some("s"),
        Code::KeyT => Some("t"),
        Code::KeyU => Some("u"),
        Code::KeyV => Some("v"),
        Code::KeyW => Some("w"),
        Code::KeyX => Some("x"),
        Code::KeyY => Some("y"),
        Code::KeyZ => Some("z"),
        Code::F1 => Some("F1"),
        Code::F2 => Some("F2"),
        Code::F3 => Some("F3"),
        Code::F4 => Some("F4"),
        Code::F5 => Some("F5"),
        Code::F6 => Some("F6"),
        Code::F7 => Some("F7"),
        Code::F8 => Some("F8"),
        Code::F9 => Some("F9"),
        Code::F10 => Some("F10"),
        Code::F11 => Some("F11"),
        Code::F12 => Some("F12"),
        Code::Space => Some("space"),
        Code::Enter => Some("Return"),
        Code::Tab => Some("Tab"),
        Code::Escape => Some("Escape"),
        Code::Backspace => Some("BackSpace"),
        Code::Delete => Some("Delete"),
        Code::Insert => Some("Insert"),
        Code::Home => Some("Home"),
        Code::End => Some("End"),
        Code::PageUp => Some("Page_Up"),
        Code::PageDown => Some("Page_Down"),
        Code::ArrowUp => Some("Up"),
        Code::ArrowDown => Some("Down"),
        Code::ArrowLeft => Some("Left"),
        Code::ArrowRight => Some("Right"),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
struct WaylandPortalShortcuts {
    pending: std::sync::Arc<std::sync::Mutex<Vec<(Intent, String)>>>,
    wake: std::sync::Mutex<Option<std::os::unix::net::UnixStream>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
impl WaylandPortalShortcuts {
    fn start(intent_sink: Box<dyn Fn(Intent) + Send + 'static>) -> Self {
        let pending = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let Ok((reader, writer)) = std::os::unix::net::UnixStream::pair() else {
            return Self {
                pending,
                wake: std::sync::Mutex::new(None),
                thread: None,
            };
        };
        let _ = reader.set_nonblocking(true);
        let thread_pending = pending.clone();
        let thread = std::thread::Builder::new()
            .name("wayland-global-shortcuts".into())
            .spawn(move || run_wayland_shortcuts_loop(reader, thread_pending, intent_sink))
            .ok();
        Self {
            pending,
            wake: std::sync::Mutex::new(Some(writer)),
            thread,
        }
    }

    fn apply(&self, bindings: &[(Intent, String)]) {
        if let Ok(mut guard) = self.pending.lock() {
            *guard = bindings.to_vec();
        }
        let Ok(mut guard) = self.wake.lock() else {
            return;
        };
        if let Some(writer) = guard.as_mut() {
            use std::io::Write as _;
            let _ = writer.write_all(&[1]);
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for WaylandPortalShortcuts {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.wake.lock() {
            guard.take();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(target_os = "linux")]
fn run_wayland_shortcuts_loop(
    mut wake_reader: std::os::unix::net::UnixStream,
    pending: std::sync::Arc<std::sync::Mutex<Vec<(Intent, String)>>>,
    intent_sink: Box<dyn Fn(Intent) + Send + 'static>,
) {
    use std::cell::RefCell;
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;
    use std::rc::Rc;
    use std::time::Duration;

    use dbus::arg::{prop_cast, PropMap, RefArg, Variant};
    use dbus::blocking::Connection;
    use dbus::channel::{BusType, Channel};
    use dbus::message::MatchRule;

    let Ok(mut channel) = Channel::get_private(BusType::Session) else {
        return;
    };
    channel.set_watch_enabled(true);
    let connection = Connection::from(channel);
    let Some(session_handle) = create_global_shortcuts_session(&connection) else {
        return;
    };

    let active_session = session_handle.clone();
    let rule = MatchRule::new_signal("org.freedesktop.portal.GlobalShortcuts", "Activated")
        .with_sender("org.freedesktop.portal.Desktop")
        .with_path("/org/freedesktop/portal/desktop");
    if connection
        .add_match(
            rule,
            move |(session, shortcut_id, _ts, _opts): (
                dbus::Path<'static>,
                String,
                u64,
                PropMap,
            ),
                  _,
                  _| {
                if session == active_session {
                    if let Some(intent) = Intent::from_id(&shortcut_id) {
                        intent_sink(intent);
                    }
                }
                true
            },
        )
        .is_err()
    {
        return;
    }

    let bound_once: Rc<RefCell<Option<Vec<(Intent, String)>>>> = Rc::new(RefCell::new(None));
    let mut seq = 0_u64;
    let mut sync_pending = |bound: &Rc<RefCell<Option<Vec<(Intent, String)>>>>| {
        let current = pending
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        if current.is_empty() || bound.borrow().as_ref() == Some(&current) {
            return;
        }
        seq = seq.wrapping_add(1);
        let shortcuts: Vec<(String, PropMap)> = current
            .iter()
            .map(|(intent, accel)| {
                let mut props: PropMap = HashMap::new();
                props.insert(
                    "description".into(),
                    Variant(Box::new(shortcut_label(*intent).to_string()) as Box<dyn RefArg>),
                );
                if let Some(trigger) = xdg_preferred_trigger(accel) {
                    props.insert(
                        "preferred_trigger".into(),
                        Variant(Box::new(trigger) as Box<dyn RefArg>),
                    );
                }
                (intent.id().to_string(), props)
            })
            .collect();
        let handle_token = format!("poratake_bind_{}_{}", std::process::id(), seq);
        let mut options: PropMap = HashMap::new();
        options.insert(
            "handle_token".into(),
            Variant(Box::new(handle_token) as Box<dyn RefArg>),
        );
        let proxy = connection.with_proxy(
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            Duration::from_secs(5),
        );
        let bind_result: Result<(dbus::Path<'static>,), _> = proxy.method_call(
            "org.freedesktop.portal.GlobalShortcuts",
            "BindShortcuts",
            (&session_handle, shortcuts, "", options),
        );
        if bind_result.is_ok() {
            *bound.borrow_mut() = Some(current);
        }
    };

    sync_pending(&bound_once);
    let wake_fd = wake_reader.as_raw_fd();
    'poll: loop {
        if !connection.channel().is_connected() {
            break;
        }
        let watch = connection.channel().watch();
        let mut events = 0_i16;
        if watch.read {
            events |= libc::POLLIN;
        }
        if watch.write {
            events |= libc::POLLOUT;
        }
        let mut fds = [
            libc::pollfd {
                fd: watch.fd,
                events,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
        if ready < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
            || !connection.channel().is_connected()
        {
            break;
        }
        loop {
            match connection.process(Duration::ZERO) {
                Ok(true) => {}
                Ok(false) => break,
                Err(_) => break 'poll,
            }
        }
        if !connection.channel().is_connected() {
            break;
        }
        if fds[1].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            let mut drain = [0_u8; 64];
            if matches!(wake_reader.read(&mut drain), Ok(0)) {
                break;
            }
        }
        if fds[1].revents & libc::POLLIN != 0 {
            let mut drain = [0_u8; 64];
            let mut eof = false;
            loop {
                match wake_reader.read(&mut drain) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(_) => continue,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        eof = true;
                        break;
                    }
                }
            }
            sync_pending(&bound_once);
            if eof {
                break;
            }
        }
    }

    fn create_global_shortcuts_session(connection: &Connection) -> Option<dbus::Path<'static>> {
        use std::sync::{Arc, Mutex};

        let pid = std::process::id();
        let handle_token = format!("poratake_gs_req_{pid}");
        let session_token = format!("poratake_gs_sess_{pid}");
        let sender = connection
            .unique_name()
            .trim_start_matches(':')
            .replace('.', "_");
        let expected_path =
            format!("/org/freedesktop/portal/desktop/request/{sender}/{handle_token}");
        let session_result: Arc<Mutex<Option<Option<dbus::Path<'static>>>>> =
            Arc::new(Mutex::new(None));
        let slot = session_result.clone();

        let rule = MatchRule::new_signal("org.freedesktop.portal.Request", "Response")
            .with_sender("org.freedesktop.portal.Desktop")
            .with_path(expected_path);
        let token = connection
            .add_match(rule, move |(code, results): (u32, PropMap), _, _| {
                let path = if code == 0 {
                    prop_cast::<String>(&results, "session_handle")
                        .and_then(|value| dbus::Path::new(value.clone()).ok())
                } else {
                    None
                };
                *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(path);
                false
            })
            .ok()?;

        let mut options: PropMap = HashMap::new();
        options.insert(
            "handle_token".into(),
            Variant(Box::new(handle_token) as Box<dyn RefArg>),
        );
        options.insert(
            "session_handle_token".into(),
            Variant(Box::new(session_token) as Box<dyn RefArg>),
        );
        let proxy = connection.with_proxy(
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            Duration::from_secs(5),
        );
        let call_result: Result<(dbus::Path<'static>,), _> = proxy.method_call(
            "org.freedesktop.portal.GlobalShortcuts",
            "CreateSession",
            (options,),
        );
        if call_result.is_err() {
            let _ = connection.remove_match(token);
            return None;
        }

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while session_result
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_none()
        {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = connection.process(remaining.min(Duration::from_millis(100)));
        }
        let _ = connection.remove_match(token);
        let resolved = session_result
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
            .flatten();
        resolved
    }

    fn shortcut_label(intent: Intent) -> &'static str {
        match intent {
            Intent::CaptureArea => "Capture Area",
            Intent::CaptureWindow => "Capture Window",
            Intent::CaptureScreen => "Capture Screen",
            Intent::AllInOne => "All-in-One Capture",
            Intent::CaptureText => "Capture Text (OCR)",
            Intent::ScanQrCode => "Scan QR Code",
            Intent::TimerCapture => "Timer Capture",
            Intent::ScrollCapture => "Scroll Capture",
            Intent::RecordArea => "Record Area",
            Intent::RecordWindow => "Record Window",
            Intent::RecordScreen => "Record Screen",
            Intent::ToggleInstantReplay => "Toggle Instant Replay",
            Intent::SaveInstantReplay => "Save Instant Replay",
            Intent::History => "Open Capture History",
            Intent::OpenInEditor => "Open Image in Editor",
            Intent::OpenClipboardInEditor => "Open Clipboard in Editor",
            _ => "Poratake Shortcut",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings_skip_unset_shortcuts() {
        let config = SettingsConfig::default();
        let bindings = bindings(&config);
        assert!(bindings.iter().all(|(_, value)| !value.is_empty()));
        assert!(bindings.iter().all(|(intent, _)| intent.is_supported()));
        assert!(bindings
            .iter()
            .any(|(intent, _)| *intent == Intent::CaptureArea));
        assert!(bindings
            .iter()
            .all(|(intent, _)| *intent != Intent::CaptureText));
    }

    #[test]
    fn every_default_binding_registers_its_own_hotkey() {
        let mut ids = std::collections::HashMap::new();
        for (intent, value) in bindings(&SettingsConfig::default()) {
            let hotkey = accelerator::parse(&value)
                .unwrap_or_else(|| panic!("{intent:?} default {value:?} does not parse"))
                .hotkey();
            if let Some(previous) = ids.insert(hotkey.id(), intent) {
                panic!("{intent:?} and {previous:?} both default to {value:?}");
            }
        }
    }

    #[test]
    fn converts_accelerators_into_xdg_global_shortcut_triggers() {
        assert_eq!(
            xdg_preferred_trigger("CommandOrControl+Shift+4").as_deref(),
            Some(if cfg!(target_os = "macos") {
                "LOGO+SHIFT+4"
            } else {
                "CTRL+SHIFT+4"
            })
        );
        assert_eq!(
            xdg_preferred_trigger("Alt+Super+R").as_deref(),
            Some("LOGO+ALT+r")
        );
        assert_eq!(
            xdg_preferred_trigger("Control+F12").as_deref(),
            Some("CTRL+F12")
        );
        assert_eq!(xdg_preferred_trigger(""), None);
    }
}
