use crate::config::shortcuts::ShortcutsConfig;
use crate::system::accelerator;
use crate::system::capabilities::{is_supported, Feature};
use crate::system::tray::intent::Intent;
use crate::ui::menu::{MenuEntry, MenuItem};

#[derive(Clone, Debug, Default, PartialEq)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Available(String),
    Downloading(u8),
    Ready(String),
}

impl UpdateStatus {
    pub fn from_status(status: &crate::update::Status) -> Self {
        match status {
            crate::update::Status::Available { version, .. } => Self::Available(version.clone()),
            crate::update::Status::Downloading { progress, .. } => {
                Self::Downloading((progress * 100.0).round().clamp(0.0, 100.0) as u8)
            }
            crate::update::Status::Ready { version, .. } => Self::Ready(version.clone()),
            _ => Self::Idle,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TrayMenuState {
    pub shortcuts: ShortcutsConfig,
    pub desktop_icons_hidden: bool,
    pub update: UpdateStatus,
    pub is_recording: bool,
    pub instant_replay_active: bool,
    pub dark_mode: bool,
    pub any_click_through_pin: bool,
}

impl TrayMenuState {
    pub fn from_config(
        config: &crate::config::schema::SettingsConfig,
        update: &crate::update::Status,
    ) -> Self {
        let appearance_mode = crate::theme::presets::ThemeMode::parse(&config.appearance.mode);
        Self {
            shortcuts: config.shortcuts.clone(),
            desktop_icons_hidden: crate::capture::desktop_icons::are_hidden(),
            update: UpdateStatus::from_status(update),
            is_recording: crate::video::recorder::is_recording(),
            instant_replay_active: crate::video::instant_replay::is_active(),
            dark_mode: matches!(
                crate::theme::presets::resolve_theme_mode(appearance_mode),
                crate::theme::presets::ThemeMode::Dark
            ),
            any_click_through_pin: false,
        }
    }

    pub fn with_click_through_pin(mut self, active: bool) -> Self {
        self.any_click_through_pin = active;
        self
    }
}

enum Spec {
    Item {
        intent: Intent,
        label: String,
        icon: Option<&'static str>,
        accelerator: Option<String>,
        enabled: bool,
    },
    Separator,
}

#[cfg(target_os = "linux")]
pub(crate) enum NativeMenuEntry {
    Item {
        intent: Intent,
        label: String,
        enabled: bool,
    },
    Separator,
}

fn item(intent: Intent, label: &str, icon: &'static str) -> Spec {
    Spec::Item {
        intent,
        label: label.to_string(),
        icon: Some(icon),
        accelerator: None,
        enabled: true,
    }
}

impl Spec {
    fn accelerator(mut self, value: &str) -> Self {
        if !crate::system::capabilities::global_shortcuts_supported() {
            return self;
        }
        if let Spec::Item {
            accelerator: slot, ..
        } = &mut self
        {
            if !value.is_empty() {
                *slot = Some(value.to_string());
            }
        }
        self
    }

    fn enabled(mut self, value: bool) -> Self {
        if let Spec::Item { enabled, .. } = &mut self {
            *enabled = value;
        }
        self
    }
}

fn push_gated(specs: &mut Vec<Spec>, feature: Feature, spec: Spec) {
    if is_supported(feature) {
        specs.push(spec);
    }
}

fn prune(specs: Vec<Spec>) -> Vec<Spec> {
    let mut result: Vec<Spec> = Vec::with_capacity(specs.len());
    for spec in specs {
        if matches!(spec, Spec::Separator) && matches!(result.last(), None | Some(Spec::Separator))
        {
            continue;
        }
        result.push(spec);
    }
    while matches!(result.last(), Some(Spec::Separator)) {
        result.pop();
    }
    result
}

fn specs(state: &TrayMenuState) -> Vec<Spec> {
    let shortcuts = &state.shortcuts;
    let screenshot = &shortcuts.screenshot;
    let recording = &shortcuts.recording;
    let mut specs: Vec<Spec> = Vec::new();

    if state.is_recording {
        specs.push(item(Intent::StopRecording, "Stop Recording", "square"));
        specs.push(Spec::Separator);
    }

    match &state.update {
        UpdateStatus::Ready(version) => {
            specs.push(item(
                Intent::OpenAbout,
                &format!("Update Ready (v{version})"),
                "rotate-ccw",
            ));
            specs.push(Spec::Separator);
        }
        UpdateStatus::Downloading(progress) => {
            specs.push(
                item(
                    Intent::OpenAbout,
                    &format!("Downloading Update ({progress}%)..."),
                    "rotate-ccw",
                )
                .enabled(false),
            );
            specs.push(Spec::Separator);
        }
        UpdateStatus::Available(version) => {
            specs.push(
                item(
                    Intent::OpenAbout,
                    &format!("Update Available (v{version})"),
                    "rotate-ccw",
                )
                .enabled(false),
            );
            specs.push(Spec::Separator);
        }
        UpdateStatus::Idle => {}
    }

    push_gated(
        &mut specs,
        Feature::AllInOne,
        item(Intent::AllInOne, "All-in-one", "box").accelerator(&shortcuts.all_in_one),
    );
    specs.push(Spec::Separator);

    push_gated(
        &mut specs,
        Feature::ScreenshotScreen,
        item(Intent::CaptureScreen, "Capture Screen", "monitor").accelerator(&screenshot.screen),
    );
    push_gated(
        &mut specs,
        Feature::ScreenshotArea,
        item(Intent::CaptureArea, "Capture Area", "scan").accelerator(&screenshot.area),
    );
    push_gated(
        &mut specs,
        Feature::ScreenshotWindow,
        item(Intent::CaptureWindow, "Capture Window", "app-window").accelerator(&screenshot.window),
    );
    push_gated(
        &mut specs,
        Feature::ScrollCapture,
        item(Intent::ScrollCapture, "Scroll Capture", "scroll")
            .accelerator(&shortcuts.scroll_capture),
    );
    push_gated(
        &mut specs,
        Feature::Ocr,
        item(Intent::CaptureText, "Capture Text (OCR)", "text-cursor")
            .accelerator(&shortcuts.capture_text),
    );
    push_gated(
        &mut specs,
        Feature::QrCode,
        item(Intent::ScanQrCode, "Scan QR Code", "qr-code").accelerator(&shortcuts.scan_qrcode),
    );
    push_gated(
        &mut specs,
        Feature::TimerCapture,
        item(Intent::TimerCapture, "Timer Capture", "timer-reset")
            .accelerator(&shortcuts.timer_capture),
    );
    specs.push(
        item(Intent::OpenInEditor, "Open in Editor", "pencil")
            .accelerator(&shortcuts.open_in_editor),
    );
    specs.push(
        item(
            Intent::OpenClipboardInEditor,
            "Open Clipboard in Editor",
            "copy",
        )
        .accelerator(&shortcuts.clipboard_in_editor),
    );
    specs.push(item(Intent::Pin, "Pin", "pin"));
    if state.any_click_through_pin {
        specs.push(item(
            Intent::UnlockAllPins,
            "Unlock Pinned Windows",
            "mouse-pointer-click",
        ));
    }
    specs.push(Spec::Separator);

    push_gated(
        &mut specs,
        Feature::Recording,
        item(Intent::RecordScreen, "Record Screen", "monitor")
            .accelerator(&recording.screen)
            .enabled(!state.is_recording),
    );
    push_gated(
        &mut specs,
        Feature::Recording,
        item(Intent::RecordArea, "Record Area", "scan")
            .accelerator(&recording.area)
            .enabled(!state.is_recording),
    );
    if Intent::RecordWindow.is_supported() {
        specs.push(
            item(Intent::RecordWindow, "Record Window", "app-window")
                .accelerator(&recording.window)
                .enabled(!state.is_recording),
        );
    }
    push_gated(
        &mut specs,
        Feature::InstantReplay,
        item(
            Intent::ToggleInstantReplay,
            if state.instant_replay_active {
                "Stop Instant Replay"
            } else {
                "Start Instant Replay"
            },
            "rotate-ccw",
        )
        .accelerator(&recording.toggle_instant_replay)
        .enabled(!state.is_recording),
    );
    if state.instant_replay_active {
        push_gated(
            &mut specs,
            Feature::InstantReplay,
            item(Intent::SaveInstantReplay, "Save Instant Replay", "save")
                .accelerator(&recording.save_instant_replay)
                .enabled(!state.is_recording),
        );
    }
    push_gated(
        &mut specs,
        Feature::VideoEditor,
        item(Intent::OpenInVideoEditor, "Open in Video Editor", "film"),
    );
    specs.push(Spec::Separator);

    specs.push(item(Intent::History, "History", "history").accelerator(&shortcuts.history));
    push_gated(
        &mut specs,
        Feature::DesktopIcons,
        item(
            Intent::ToggleDesktopIcons,
            if state.desktop_icons_hidden {
                "Show Desktop Icons"
            } else {
                "Hide Desktop Icons"
            },
            "monitor-dot",
        ),
    );
    specs.push(Spec::Separator);

    specs.push(item(Intent::OpenSettings, "Settings...", "settings"));
    specs.push(item(
        Intent::HideTrayIcon,
        if cfg!(windows) {
            "Hide Tray Icon"
        } else {
            "Hide Menu Bar Icon"
        },
        "eye-off",
    ));
    specs.push(item(Intent::OpenIssues, "Poratake Issues", "aperture"));
    specs.push(Spec::Separator);
    specs.push(item(Intent::Quit, "Quit", "power"));

    prune(specs)
}

fn modifier_rank(token: &str) -> Option<u8> {
    match token.trim().to_ascii_uppercase().as_str() {
        "CONTROL" | "CTRL" => Some(0),
        "ALT" | "OPTION" => Some(1),
        "SHIFT" => Some(2),
        "COMMAND" | "CMD" | "META" | "SUPER" | "COMMANDORCONTROL" | "CMDORCTRL"
        | "COMMANDORCTRL" | "CMDORCONTROL" => Some(3),
        _ => None,
    }
}

fn appkit_order(value: &str) -> String {
    if !cfg!(target_os = "macos") {
        return value.to_string();
    }
    let mut modifiers: Vec<(u8, &str)> = Vec::new();
    let mut rest: Vec<&str> = Vec::new();
    for token in value.split('+') {
        match modifier_rank(token) {
            Some(rank) => modifiers.push((rank, token)),
            None => rest.push(token),
        }
    }
    modifiers.sort_by_key(|(rank, _)| *rank);
    modifiers
        .into_iter()
        .map(|(_, token)| token)
        .chain(rest)
        .collect::<Vec<_>>()
        .join("+")
}

pub fn entries(
    state: &TrayMenuState,
    tray_rect: Option<crate::system::native::TrayRect>,
) -> Vec<MenuEntry> {
    specs(state)
        .into_iter()
        .map(|spec| match spec {
            Spec::Separator => MenuEntry::Separator,
            Spec::Item {
                intent,
                label,
                icon,
                accelerator,
                enabled,
            } => {
                let mut item = MenuItem::new(label).disabled(!enabled);
                if let Some(icon) = icon {
                    item = item.icon(icon);
                }
                if let Some(accelerator) = accelerator {
                    item = item.shortcut(accelerator::display(&appkit_order(&accelerator)));
                }
                item = item.on_select(move |window, cx| {
                    #[cfg(target_os = "macos")]
                    if intent.starts_capture() {
                        crate::windows::tray_menu::dismiss_immediately(window, cx);
                        cx.defer(move |cx| crate::intents::dispatch(intent, tray_rect, cx));
                        return;
                    }
                    let _ = window;
                    crate::intents::dispatch(intent, tray_rect, cx);
                });
                MenuEntry::Item(item)
            }
        })
        .collect()
}

#[cfg(target_os = "linux")]
pub(crate) fn native_entries(state: &TrayMenuState) -> Vec<NativeMenuEntry> {
    specs(state)
        .into_iter()
        .map(|spec| match spec {
            Spec::Separator => NativeMenuEntry::Separator,
            Spec::Item {
                intent,
                label,
                enabled,
                ..
            } => NativeMenuEntry::Item {
                intent,
                label,
                enabled,
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> TrayMenuState {
        TrayMenuState {
            shortcuts: ShortcutsConfig::default(),
            desktop_icons_hidden: false,
            update: UpdateStatus::Idle,
            is_recording: crate::video::recorder::is_recording(),
            instant_replay_active: false,
            dark_mode: true,
            any_click_through_pin: false,
        }
    }

    fn labels(specs: &[Spec]) -> Vec<String> {
        specs
            .iter()
            .map(|spec| match spec {
                Spec::Separator => "---".to_string(),
                Spec::Item { label, .. } => label.clone(),
            })
            .collect()
    }

    #[test]
    fn never_starts_or_ends_with_a_separator() {
        let built = specs(&state());
        assert!(matches!(built.first(), Some(Spec::Item { .. })));
        assert!(matches!(built.last(), Some(Spec::Item { .. })));
    }

    #[test]
    fn never_emits_adjacent_separators() {
        let built = specs(&state());
        for pair in built.windows(2) {
            assert!(
                !(matches!(pair[0], Spec::Separator) && matches!(pair[1], Spec::Separator)),
                "adjacent separators in {:?}",
                labels(&built)
            );
        }
    }

    #[test]
    fn tray_rows_map_from_the_updater_status() {
        use crate::update::Status;
        assert_eq!(UpdateStatus::from_status(&Status::Idle), UpdateStatus::Idle);
        assert_eq!(
            UpdateStatus::from_status(&Status::UpToDate),
            UpdateStatus::Idle
        );
        assert_eq!(
            UpdateStatus::from_status(&Status::Unsupported),
            UpdateStatus::Idle
        );
        assert_eq!(
            UpdateStatus::from_status(&Status::Downloading {
                version: "1.0".into(),
                progress: 0.156,
                notes: None,
            }),
            UpdateStatus::Downloading(16)
        );
        assert_eq!(
            UpdateStatus::from_status(&Status::Downloading {
                version: "1.0".into(),
                progress: 2.0,
                notes: None,
            }),
            UpdateStatus::Downloading(100)
        );
    }

    #[test]
    fn hide_icon_entry_uses_the_platform_label() {
        let built = labels(&specs(&state()));
        let expected = if cfg!(windows) {
            "Hide Tray Icon"
        } else {
            "Hide Menu Bar Icon"
        };
        assert!(built.contains(&expected.to_string()));
    }

    #[test]
    fn desktop_icons_label_follows_state() {
        let mut current = state();
        if !is_supported(Feature::DesktopIcons) {
            assert!(!labels(&specs(&current)).contains(&"Hide Desktop Icons".to_string()));
            return;
        }
        assert!(labels(&specs(&current)).contains(&"Hide Desktop Icons".to_string()));
        current.desktop_icons_hidden = true;
        assert!(labels(&specs(&current)).contains(&"Show Desktop Icons".to_string()));
    }

    #[test]
    fn recording_items_disable_while_recording() {
        let mut current = state();
        current.is_recording = true;
        let built = specs(&current);
        let stop = built.iter().find(
            |spec| matches!(spec, Spec::Item { intent, .. } if *intent == Intent::StopRecording),
        );
        assert!(
            matches!(stop, Some(Spec::Item { label, .. }) if label == "Stop Recording"),
            "a stop entry leads the menu while recording"
        );
        let record_screen = built.iter().find(
            |spec| matches!(spec, Spec::Item { intent, .. } if *intent == Intent::RecordScreen),
        );
        let record_area = built.iter().find(
            |spec| matches!(spec, Spec::Item { intent, .. } if *intent == Intent::RecordArea),
        );
        let record_window = built.iter().find(
            |spec| matches!(spec, Spec::Item { intent, .. } if *intent == Intent::RecordWindow),
        );
        assert_eq!(record_window.is_some(), Intent::RecordWindow.is_supported());
        if !is_supported(Feature::Recording) {
            assert!(record_screen.is_none());
            assert!(record_area.is_none());
            return;
        }
        assert!(record_area.is_some());
        match record_screen {
            Some(Spec::Item { enabled, .. }) => assert!(!enabled),
            _ => panic!("record screen item missing"),
        }
    }

    #[test]
    fn menu_accelerators_follow_the_appkit_modifier_order() {
        if !cfg!(target_os = "macos") {
            assert_eq!(
                appkit_order("CommandOrControl+Shift+S"),
                "CommandOrControl+Shift+S"
            );
            return;
        }
        assert_eq!(
            appkit_order("CommandOrControl+Shift+S"),
            "Shift+CommandOrControl+S"
        );
        assert_eq!(
            appkit_order("Command+Alt+Control+Shift+4"),
            "Control+Alt+Shift+Command+4"
        );
        assert_eq!(
            accelerator::display(&appkit_order("CommandOrControl+Shift+3")),
            "\u{21e7}\u{2318}3"
        );
    }

    #[test]
    fn update_status_prepends_a_row() {
        let mut current = state();
        current.update = UpdateStatus::Ready("1.2.3".into());
        let built = labels(&specs(&current));
        assert_eq!(
            built.first().map(String::as_str),
            Some("Update Ready (v1.2.3)")
        );
    }

    #[test]
    fn unlock_pinned_windows_appears_only_when_click_through_pins_exist() {
        let mut current = state();
        assert!(!labels(&specs(&current)).contains(&"Unlock Pinned Windows".to_string()));
        current.any_click_through_pin = true;
        let built = specs(&current);
        assert!(built.iter().any(|spec| matches!(
            spec,
            Spec::Item { intent, label, .. }
            if *intent == Intent::UnlockAllPins && label == "Unlock Pinned Windows"
        )));
    }

    #[test]
    fn instant_replay_items_follow_armed_state() {
        let mut current = state();
        let idle = specs(&current);
        if !is_supported(Feature::InstantReplay) {
            assert!(!idle.iter().any(|spec| matches!(
                spec,
                Spec::Item { intent, .. }
                if matches!(
                    intent,
                    Intent::ToggleInstantReplay | Intent::SaveInstantReplay
                )
            )));
            return;
        }
        assert!(idle.iter().any(|spec| matches!(
            spec,
            Spec::Item { intent, label, .. }
            if *intent == Intent::ToggleInstantReplay && label == "Start Instant Replay"
        )));
        assert!(!idle.iter().any(|spec| matches!(
            spec,
            Spec::Item { intent, .. } if *intent == Intent::SaveInstantReplay
        )));

        current.instant_replay_active = true;
        let armed = specs(&current);
        assert!(armed.iter().any(|spec| matches!(
            spec,
            Spec::Item { intent, label, .. }
            if *intent == Intent::ToggleInstantReplay && label == "Stop Instant Replay"
        )));
        assert!(armed.iter().any(|spec| matches!(
            spec,
            Spec::Item { intent, label, .. }
            if *intent == Intent::SaveInstantReplay && label == "Save Instant Replay"
        )));
    }

    #[test]
    fn clipboard_editor_uses_copy_icon_and_quit_is_separated() {
        let built = specs(&state());
        assert!(built.iter().any(|spec| matches!(
            spec,
            Spec::Item {
                intent: Intent::OpenInEditor,
                icon: Some("pencil"),
                ..
            }
        )));
        assert!(built.iter().any(|spec| matches!(
            spec,
            Spec::Item {
                intent: Intent::OpenClipboardInEditor,
                icon: Some("copy"),
                ..
            }
        )));
        let tail = &built[built.len().saturating_sub(2)..];
        assert!(matches!(
            tail,
            [
                Spec::Separator,
                Spec::Item {
                    intent: Intent::Quit,
                    ..
                }
            ]
        ));
    }
}
