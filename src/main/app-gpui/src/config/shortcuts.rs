use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct GeneralConfig {
    pub start_on_login: bool,
    pub play_sound_on_screenshot: bool,
    pub hide_menu_bar_icon: bool,
    pub show_deletion_notifications: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            start_on_login: true,
            play_sound_on_screenshot: false,
            hide_menu_bar_icon: false,
            show_deletion_notifications: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ScreenshotConfig {
    pub close_on_copy: bool,
    pub close_on_save: bool,
    pub capture_to_clipboard: bool,
    pub auto_copy_to_clipboard: bool,
    pub show_preview: bool,
    pub hide_desktop_icons: bool,
    pub freeze_screen: bool,
    pub format: String,
    pub multi_image_attach_edge: String,
}

impl Default for ScreenshotConfig {
    fn default() -> Self {
        Self {
            close_on_copy: false,
            close_on_save: false,
            capture_to_clipboard: false,
            auto_copy_to_clipboard: true,
            show_preview: true,
            hide_desktop_icons: false,
            freeze_screen: true,
            format: "png".to_string(),
            multi_image_attach_edge: "right".to_string(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct EditorShortcuts {
    pub pen: String,
    pub highlight: String,
    pub rectangle: String,
    pub circle: String,
    pub line: String,
    pub arrow: String,
    pub text: String,
    pub number: String,
    pub redact: String,
    pub select: String,
    pub crop: String,
    pub wallpaper: String,
}

impl Default for EditorShortcuts {
    fn default() -> Self {
        Self {
            pen: "p".into(),
            highlight: "h".into(),
            rectangle: "r".into(),
            circle: "o".into(),
            line: "l".into(),
            arrow: "a".into(),
            text: "t".into(),
            number: "n".into(),
            redact: "x".into(),
            select: "v".into(),
            crop: "c".into(),
            wallpaper: sc_wallpaper(),
        }
    }
}

fn sc_wallpaper() -> String {
    "w".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct VideoEditorSidebarShortcuts {
    pub cursor: String,
    pub zoom: String,
    pub drawing: String,
    pub camera: String,
    pub audio: String,
    pub wallpaper: String,
    pub keyboard: String,
    pub subtitle: String,
    #[serde(rename = "first-frame")]
    pub first_frame: String,
    pub export: String,
}

impl Default for VideoEditorSidebarShortcuts {
    fn default() -> Self {
        Self {
            cursor: "q".into(),
            zoom: "z".into(),
            drawing: "d".into(),
            camera: "m".into(),
            audio: "a".into(),
            wallpaper: sc_wallpaper(),
            keyboard: "k".into(),
            subtitle: "s".into(),
            first_frame: "f".into(),
            export: "e".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordingShortcuts {
    pub area: String,
    pub screen: String,
    pub window: String,
    pub toggle_instant_replay: String,
    pub save_instant_replay: String,
}

impl Default for RecordingShortcuts {
    fn default() -> Self {
        Self {
            area: String::new(),
            screen: String::new(),
            window: String::new(),
            toggle_instant_replay: default_toggle_instant_replay_shortcut(),
            save_instant_replay: default_save_instant_replay_shortcut(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ShortcutsConfig {
    pub screenshot: ScreenshotShortcuts,
    pub capture_text: String,
    #[serde(rename = "scanQRCode")]
    pub scan_qrcode: String,
    pub timer_capture: String,
    pub scroll_capture: String,
    pub recording: RecordingShortcuts,
    pub history: String,
    pub all_in_one: String,
    pub open_in_editor: String,
    pub clipboard_in_editor: String,
    pub editor: EditorShortcuts,
    pub editor_actions: EditorActionShortcuts,
    pub video_editor_sidebar: VideoEditorSidebarShortcuts,
}

impl Default for ShortcutsConfig {
    fn default() -> Self {
        Self {
            screenshot: ScreenshotShortcuts::default(),
            capture_text: String::new(),
            scan_qrcode: String::new(),
            timer_capture: String::new(),
            scroll_capture: String::new(),
            recording: RecordingShortcuts::default(),
            history: String::new(),
            all_in_one: default_all_in_one_shortcut(),
            open_in_editor: String::new(),
            clipboard_in_editor: String::new(),
            editor: EditorShortcuts::default(),
            editor_actions: EditorActionShortcuts::default(),
            video_editor_sidebar: VideoEditorSidebarShortcuts::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ScreenshotShortcuts {
    pub area: String,
    pub window: String,
    pub screen: String,
}

impl Default for ScreenshotShortcuts {
    fn default() -> Self {
        let modifiers = default_global_shortcut_modifiers();
        Self {
            area: format!("{modifiers}+4"),
            window: default_screenshot_window_shortcut(),
            screen: format!("{modifiers}+3"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct EditorActionShortcuts {
    pub upload_to_cloud: String,
}

impl Default for EditorActionShortcuts {
    fn default() -> Self {
        Self {
            upload_to_cloud: default_upload_to_cloud_shortcut(),
        }
    }
}

pub fn default_global_shortcut_modifiers() -> &'static str {
    if cfg!(windows) {
        "Alt+Shift"
    } else {
        "CommandOrControl+Shift"
    }
}

pub fn default_all_in_one_shortcut() -> String {
    format!("{}+S", default_global_shortcut_modifiers())
}

pub fn default_screenshot_window_shortcut() -> String {
    if cfg!(windows) {
        format!("{}+2", default_global_shortcut_modifiers())
    } else {
        format!("{}+5", default_global_shortcut_modifiers())
    }
}

pub const DEFAULT_UPLOAD_TO_CLOUD_SHORTCUT: &str = "CommandOrControl+Shift+U";

pub fn default_upload_to_cloud_shortcut() -> String {
    DEFAULT_UPLOAD_TO_CLOUD_SHORTCUT.to_string()
}

pub fn default_toggle_instant_replay_shortcut() -> String {
    if cfg!(target_os = "macos") {
        return String::new();
    }
    format!("{}+R", default_global_shortcut_modifiers())
}

pub fn default_save_instant_replay_shortcut() -> String {
    if cfg!(windows) {
        "Alt+F10".to_string()
    } else {
        "CommandOrControl+Shift+F10".to_string()
    }
}
