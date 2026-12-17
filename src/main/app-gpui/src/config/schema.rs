//! Remaining `SettingsConfig` sections: appearance-adjacent preferences,
//! editor defaults, cloud, recording, wallpaper and history.

use serde::{Deserialize, Serialize};

use crate::config::shortcuts::{GeneralConfig, ScreenshotConfig, ShortcutsConfig};

// ---------------------------------------------------------------------------
// Editor preferences (types/settings.ts `EditorPreferences`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct EditorPreferences {
    pub last_tool: String,
    pub color: String,
    pub stroke_width: f64,
    pub arrow_style: String,
    pub highlight_color: String,
    pub highlight_opacity: f64,
    pub number_style: String,
    pub number_size: String,
    pub number_start_value: f64,
    pub text_background: bool,
    pub text_font_size: f64,
    pub text_font_family: String,
    pub redact_style: String,
    pub redact_intensity: f64,
    pub shape_fill_mode: String,
    pub color_picker_format: String,
}

impl Default for EditorPreferences {
    fn default() -> Self {
        Self {
            last_tool: "select".into(),
            color: "#FF3B30".into(),
            stroke_width: 3.0,
            arrow_style: "standard".into(),
            highlight_color: "#FFFF00".into(),
            highlight_opacity: 0.4,
            number_style: "numeric".into(),
            number_size: "medium".into(),
            number_start_value: 1.0,
            text_background: true,
            text_font_size: 20.0,
            text_font_family: "sans".into(),
            redact_style: "pixelate".into(),
            redact_intensity: 5.0,
            shape_fill_mode: "outline".into(),
            color_picker_format: "hex".into(),
        }
    }
}

// ---------------------------------------------------------------------------
// Storage / save locations / preview
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StorageConfig {
    pub screenshots_path: String,
    pub recordings_path: String,
    pub naming_pattern: String,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            screenshots_path: String::new(),
            recordings_path: String::new(),
            naming_pattern: default_naming_pattern(),
        }
    }
}

/// `DEFAULT_STORAGE_CONFIG.namingPattern`, which the settings row's reset
/// button writes back.
pub fn default_naming_pattern() -> String {
    "%type %Y-%m-%d at %H.%M.%S".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
pub struct SaveLocationsConfig {
    pub screenshot: String,
    pub video: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PreviewConfig {
    pub display_id: Option<i64>,
    pub corner: String,
    pub auto_dismiss: bool,
    pub auto_dismiss_seconds: f64,
}

impl Default for PreviewConfig {
    fn default() -> Self {
        Self {
            display_id: None,
            corner: "bottom-right".to_string(),
            auto_dismiss: true,
            auto_dismiss_seconds: 10.0,
        }
    }
}

// ---------------------------------------------------------------------------
// History (types/history.ts)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct HistoryConfig {
    pub enabled: bool,
    pub max_items: f64,
    pub filter: String,
    pub sort_order: String,
    pub layout: String,
    pub delete_files_on_evict: bool,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_items: 50.0,
            filter: "all".into(),
            sort_order: "newest".into(),
            layout: "grid".into(),
            delete_files_on_evict: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Onboarding
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
pub struct OnboardingConfig {
    pub completed: bool,
    pub skipped: bool,
}

// ---------------------------------------------------------------------------
// Cloud (types/settings.ts) — secrets stay opaque strings; values written by
// the Electron shell may carry the safe-storage prefix and must pass through.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct S3ProviderConfig {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub path_prefix: String,
    pub custom_domain: String,
    pub acl: String,
}

impl Default for S3ProviderConfig {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            region: String::new(),
            bucket: String::new(),
            access_key_id: String::new(),
            secret_access_key: String::new(),
            path_prefix: String::new(),
            custom_domain: String::new(),
            acl: "private".to_string(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
pub struct RestHeader {
    pub key: String,
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RestProviderConfig {
    pub url: String,
    pub headers: Vec<RestHeader>,
    pub file_field_name: String,
    pub response_is_plain_text: bool,
    pub response_url_path: String,
}

impl Default for RestProviderConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            headers: Vec::new(),
            file_field_name: "file".to_string(),
            response_is_plain_text: false,
            response_url_path: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CloudConfig {
    pub enabled: bool,
    pub active_provider: String,
    pub s3: S3ProviderConfig,
    pub rest: RestProviderConfig,
}

impl Default for CloudConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            active_provider: "s3".to_string(),
            s3: S3ProviderConfig::default(),
            rest: RestProviderConfig::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Recording (types/settings.ts)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct CameraPosition {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CameraSettings {
    pub enabled: bool,
    pub selected_device_id: Option<String>,
    pub selected_device_name: Option<String>,
    pub shape: String,
    pub size: String,
    pub position: Option<CameraPosition>,
    pub resolution: String,
    pub flipped: bool,
}

impl Default for CameraSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            selected_device_id: None,
            selected_device_name: None,
            shape: "rounded".into(),
            size: "large".into(),
            position: None,
            resolution: "720p".into(),
            flipped: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct IosDeviceSettings {
    pub id: String,
    pub name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordingSettings {
    pub auto_zoom: bool,
    pub show_preview: bool,
    pub start_delay: f64,
    pub frame_rate: u32,
    pub system_audio: bool,
    pub mic_enabled: bool,
    pub selected_mic_id: Option<String>,
    pub selected_mic_name: Option<String>,
    pub camera: CameraSettings,
    pub ios_device: Option<IosDeviceSettings>,
}

impl Default for RecordingSettings {
    fn default() -> Self {
        Self {
            auto_zoom: false,
            show_preview: true,
            start_delay: 3.0,
            frame_rate: 60,
            system_audio: true,
            mic_enabled: false,
            selected_mic_id: None,
            selected_mic_name: None,
            camera: CameraSettings::default(),
            ios_device: None,
        }
    }
}

// ---------------------------------------------------------------------------
// All-in-one + scroll capture
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AllInOneLastArea {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AllInOneRecordingChoices {
    pub system_audio: bool,
    pub mic_enabled: bool,
    pub camera_enabled: bool,
}

impl Default for AllInOneRecordingChoices {
    fn default() -> Self {
        Self {
            system_audio: true,
            mic_enabled: false,
            camera_enabled: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AllInOneTargets {
    pub screenshot: String,
    pub record: String,
}

impl Default for AllInOneTargets {
    fn default() -> Self {
        Self {
            screenshot: ao_target(),
            record: ao_target(),
        }
    }
}

fn ao_target() -> String {
    "area".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AllInOneConfig {
    pub remember_choices: bool,
    pub last_mode: String,
    pub last_targets: AllInOneTargets,
    pub last_area: Option<AllInOneLastArea>,
    pub recording: AllInOneRecordingChoices,
}

impl Default for AllInOneConfig {
    fn default() -> Self {
        Self {
            remember_choices: true,
            last_mode: "screenshot".into(),
            last_targets: AllInOneTargets::default(),
            last_area: None,
            recording: AllInOneRecordingChoices::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ScrollCaptureConfig {
    pub auto_scroll_speed: String,
    pub max_height: f64,
}

impl Default for ScrollCaptureConfig {
    fn default() -> Self {
        Self {
            auto_scroll_speed: "medium".into(),
            max_height: 20000.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Wallpaper (types/settings.ts)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct GradientOption {
    pub id: String,
    pub colors: Vec<String>,
    pub angle: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GradientBackgroundData {
    #[serde(flatten)]
    pub gradient: GradientOption,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ImageBackgroundData {
    pub image_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CustomBackgroundData {
    Gradient { data: GradientBackgroundData },
    Image { data: ImageBackgroundData },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CustomBackground {
    #[serde(default)]
    pub id: String,
    #[serde(flatten)]
    pub data: CustomBackgroundData,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct WallpaperPreset {
    pub id: String,
    pub name: String,
    pub gradient: Option<GradientOption>,
    pub background_image: Option<String>,
    pub background_blur: Option<f64>,
    pub noise: Option<f64>,
    pub padding: f64,
    pub corners: f64,
    pub shadow: f64,
    pub spacing: Option<f64>,
    pub window_frame: Option<WindowFrameSettings>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowFrameSettings {
    pub style: String,
}

impl Default for WindowFrameSettings {
    fn default() -> Self {
        Self {
            style: "none".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CustomGradient {
    #[serde(flatten)]
    pub gradient: GradientOption,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
pub struct WallpaperConfig {
    pub custom_backgrounds: Vec<CustomBackground>,
    pub presets: Vec<WallpaperPreset>,
    pub custom_gradients: Option<Vec<CustomGradient>>,
    pub default_preset_id: Option<String>,
}

// ---------------------------------------------------------------------------
// Root config (settings.ts `SettingsConfig`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
pub struct SettingsConfig {
    pub appearance: Appearance,
    pub general: GeneralConfig,
    pub screenshot: ScreenshotConfig,
    pub shortcuts: ShortcutsConfig,
    pub editor: EditorPreferences,
    pub wallpaper: WallpaperConfig,
    pub history: HistoryConfig,
    pub onboarding: OnboardingConfig,
    pub cloud: CloudConfig,
    pub recording: RecordingSettings,
    pub storage: StorageConfig,
    pub save_locations: SaveLocationsConfig,
    pub preview: PreviewConfig,
    pub all_in_one: AllInOneConfig,
    pub scroll_capture: ScrollCaptureConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Appearance {
    pub mode: String,
    pub theme: String,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            mode: "dark".to_string(),
            theme: "default".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_the_keys_the_electron_shell_writes() {
        let json = serde_json::to_value(SettingsConfig::default()).expect("settings");

        let shortcuts = &json["shortcuts"];
        for key in [
            "screenshot",
            "captureText",
            "scanQRCode",
            "timerCapture",
            "scrollCapture",
            "recording",
            "history",
            "allInOne",
            "openInEditor",
            "clipboardInEditor",
            "editor",
            "editorActions",
            "videoEditorSidebar",
        ] {
            assert!(shortcuts.get(key).is_some(), "missing shortcuts.{key}");
        }

        let sidebar = &shortcuts["videoEditorSidebar"];
        for key in [
            "cursor",
            "zoom",
            "drawing",
            "camera",
            "audio",
            "wallpaper",
            "keyboard",
            "subtitle",
            "first-frame",
            "export",
        ] {
            assert!(
                sidebar.get(key).is_some(),
                "missing shortcuts.videoEditorSidebar.{key}"
            );
        }

        for key in [
            "general",
            "shortcuts",
            "editor",
            "wallpaper",
            "history",
            "onboarding",
            "cloud",
            "recording",
            "storage",
            "saveLocations",
            "preview",
            "allInOne",
        ] {
            assert!(json.get(key).is_some(), "missing {key}");
        }
        assert_eq!(json["recording"]["frameRate"], 60);
    }

    #[test]
    fn round_trips_through_the_shared_config_file() {
        let original = SettingsConfig::default();
        let encoded = serde_json::to_string(&original).expect("encode");
        let decoded: SettingsConfig = serde_json::from_str(&encoded).expect("decode");
        assert_eq!(decoded, original);
    }

    #[test]
    fn a_config_missing_any_key_loads_the_fresh_install_value() {
        let mismatches =
            crate::util::serde_defaults::missing_key_mismatches(&SettingsConfig::default());
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    #[test]
    fn optional_entries_missing_any_key_load_their_defaults() {
        use crate::util::serde_defaults::missing_key_mismatches;
        let mismatches = [
            missing_key_mismatches(&RestHeader::default()),
            missing_key_mismatches(&CameraPosition::default()),
            missing_key_mismatches(&IosDeviceSettings::default()),
            missing_key_mismatches(&AllInOneLastArea::default()),
            missing_key_mismatches(&GradientOption::default()),
            missing_key_mismatches(&ImageBackgroundData::default()),
            missing_key_mismatches(&WallpaperPreset::default()),
            missing_key_mismatches(&WindowFrameSettings::default()),
        ]
        .concat();
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }
}
