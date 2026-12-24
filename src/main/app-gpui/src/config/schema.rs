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

pub fn normalize_replay_post_save_action(action: &str) -> &'static str {
    match action {
        "copy" => "copy",
        "editor" => "editor",
        "reveal" => "reveal",
        "none" => "none",
        _ => "preview",
    }
}

const REPLAY_INDICATOR_SHOWN: &str = "pill-and-toast";
const REPLAY_INDICATOR_HIDDEN: &str = "off";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct InstantReplaySettings {
    pub enabled: bool,
    pub capture_mode: String,
    pub duration_seconds: u32,
    pub max_ram_mb: u32,
    pub disk_spill_enabled: bool,
    pub hud_mode: String,
    pub hud_corner: String,
    pub post_save_action: String,
}

impl Default for InstantReplaySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            capture_mode: poratake_daemon_common::contract::INSTANT_REPLAY_DEFAULT_CAPTURE_MODE
                .into(),
            duration_seconds:
                poratake_daemon_common::contract::INSTANT_REPLAY_DEFAULT_DURATION_SECS,
            max_ram_mb: poratake_daemon_common::contract::INSTANT_REPLAY_DEFAULT_RAM_MB,
            disk_spill_enabled: true,
            hud_mode: "pill-and-toast".into(),
            hud_corner: "top-right".into(),
            post_save_action: "preview".into(),
        }
    }
}

impl InstantReplaySettings {
    pub fn shows_indicator(&self) -> bool {
        self.hud_mode == REPLAY_INDICATOR_SHOWN
    }

    pub fn set_shows_indicator(&mut self, shown: bool) {
        self.hud_mode = if shown {
            REPLAY_INDICATOR_SHOWN
        } else {
            REPLAY_INDICATOR_HIDDEN
        }
        .into();
    }

    pub fn normalize(&mut self) {
        self.capture_mode =
            poratake_daemon_common::contract::normalize_replay_capture_mode(&self.capture_mode)
                .into();
        self.duration_seconds = poratake_daemon_common::contract::normalize_replay_duration_seconds(
            self.duration_seconds,
        );
        self.max_ram_mb =
            poratake_daemon_common::contract::normalize_replay_max_ram_mb(self.max_ram_mb);
        self.set_shows_indicator(
            poratake_daemon_common::contract::normalize_replay_hud_mode(&self.hud_mode)
                == REPLAY_INDICATOR_SHOWN,
        );
        self.hud_corner =
            poratake_daemon_common::contract::normalize_replay_hud_corner(&self.hud_corner).into();
        self.post_save_action = normalize_replay_post_save_action(&self.post_save_action).into();
    }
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
    pub mode: String,
    pub quality_preset: String,
    pub resolution: String,
    pub codec: String,
    pub container: String,
    pub bitrate_mbps: u32,
    pub capture_cursor: bool,
    pub post_stop_action: String,
    pub instant_replay: InstantReplaySettings,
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
            mode: "direct".into(),
            quality_preset: "medium".into(),
            resolution: "native".into(),
            codec: "auto".into(),
            container: "mp4".into(),
            bitrate_mbps: 12,
            capture_cursor: true,
            post_stop_action: "preview".into(),
            instant_replay: InstantReplaySettings::default(),
        }
    }
}

impl RecordingSettings {
    pub fn normalize(&mut self) {
        if !matches!(self.mode.as_str(), "direct" | "studio") {
            self.mode = "direct".into();
        }
        if !matches!(
            self.quality_preset.as_str(),
            "low" | "medium" | "high" | "custom"
        ) {
            self.quality_preset = "medium".into();
        }
        if !matches!(
            self.resolution.as_str(),
            "native" | "2160p" | "1440p" | "1080p" | "720p"
        ) {
            self.resolution = "native".into();
        }
        if !matches!(
            self.codec.as_str(),
            "auto" | "h264" | "hevc" | "av1" | "prores"
        ) {
            self.codec = "auto".into();
        }
        if !matches!(self.container.as_str(), "mp4" | "mkv" | "mov") {
            self.container = "mp4".into();
        }
        self.bitrate_mbps = self.bitrate_mbps.clamp(2, 100);
        if !matches!(
            self.post_stop_action.as_str(),
            "preview" | "copy" | "editor" | "reveal" | "none"
        ) {
            self.post_stop_action = "preview".into();
        }
        self.instant_replay.normalize();
    }

    pub fn effective_post_stop_action(&self) -> &str {
        if self.post_stop_action == "preview" && !self.show_preview {
            return "editor";
        }
        match self.post_stop_action.as_str() {
            "preview" | "copy" | "editor" | "reveal" | "none" => self.post_stop_action.as_str(),
            _ => "preview",
        }
    }

    pub fn effective_bitrate_mbps(&self, source_size: (u32, u32)) -> u32 {
        if self.quality_preset == "custom" {
            return self.bitrate_mbps.clamp(2, 100);
        }
        Self::preset_bitrate_mbps(
            &self.quality_preset,
            source_size,
            &self.resolution,
            self.frame_rate,
            &self.codec,
        )
    }

    pub fn sync_preset_bitrate(&mut self) {
        if self.quality_preset != "custom" {
            self.bitrate_mbps =
                self.effective_bitrate_mbps(crate::system::work_area::primary_pixel_size());
        }
    }

    pub fn preset_bitrate_mbps(
        quality_preset: &str,
        source_size: (u32, u32),
        resolution: &str,
        frame_rate: u32,
        codec: &str,
    ) -> u32 {
        let (max_width, max_height) =
            poratake_daemon_common::contract::resolution_bounds(resolution).unzip();
        let (width, height) = poratake_daemon_common::contract::resolve_scaled_dimensions(
            source_size.0,
            source_size.1,
            max_width,
            max_height,
        );
        let kbps = poratake_daemon_common::contract::recording_bitrate_kbps(
            width,
            height,
            frame_rate,
            quality_preset,
            codec,
        );
        ((kbps + 500) / 1_000).clamp(2, 100)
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
        assert_eq!(json["recording"]["mode"], "direct");
        assert_eq!(json["recording"]["qualityPreset"], "medium");
        assert_eq!(json["recording"]["resolution"], "native");
        assert_eq!(json["recording"]["codec"], "auto");
        assert_eq!(json["recording"]["container"], "mp4");
        assert_eq!(json["recording"]["bitrateMbps"], 12);
        assert_eq!(json["recording"]["captureCursor"], true);
        assert_eq!(json["recording"]["postStopAction"], "preview");
        assert_eq!(json["recording"]["showPreview"], true);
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

    #[test]
    fn recording_settings_normalize_clamps_bitrate_and_resets_invalid_values() {
        let mut invalid = RecordingSettings {
            mode: "bad".into(),
            quality_preset: "ultra".into(),
            resolution: "8k".into(),
            codec: "vp9".into(),
            container: "avi".into(),
            bitrate_mbps: 1,
            post_stop_action: "email".into(),
            ..RecordingSettings::default()
        };
        invalid.normalize();
        assert_eq!(invalid.mode, "direct");
        assert_eq!(invalid.quality_preset, "medium");
        assert_eq!(invalid.resolution, "native");
        assert_eq!(invalid.codec, "auto");
        assert_eq!(invalid.container, "mp4");
        assert_eq!(invalid.bitrate_mbps, 2);
        assert_eq!(invalid.post_stop_action, "preview");

        let mut valid = RecordingSettings {
            mode: "studio".into(),
            quality_preset: "custom".into(),
            resolution: "1440p".into(),
            codec: "hevc".into(),
            container: "mkv".into(),
            bitrate_mbps: 250,
            post_stop_action: "editor".into(),
            ..RecordingSettings::default()
        };
        valid.normalize();
        assert_eq!(valid.mode, "studio");
        assert_eq!(valid.quality_preset, "custom");
        assert_eq!(valid.resolution, "1440p");
        assert_eq!(valid.codec, "hevc");
        assert_eq!(valid.container, "mkv");
        assert_eq!(valid.bitrate_mbps, 100);
        assert_eq!(valid.post_stop_action, "editor");

        let mut copy_action = RecordingSettings {
            post_stop_action: "copy".into(),
            ..RecordingSettings::default()
        };
        copy_action.normalize();
        assert_eq!(copy_action.post_stop_action, "copy");
        assert_eq!(copy_action.effective_post_stop_action(), "copy");

        let legacy_no_preview = RecordingSettings {
            show_preview: false,
            post_stop_action: "preview".into(),
            ..RecordingSettings::default()
        };
        assert_eq!(legacy_no_preview.effective_post_stop_action(), "editor");
    }

    #[test]
    fn recording_settings_preset_bitrate_mbps_matches_resolution_preset_and_codec() {
        const FULL_HD: (u32, u32) = (1920, 1080);
        const UHD: (u32, u32) = (3840, 2160);
        const RETINA: (u32, u32) = (3456, 2234);
        let preset = RecordingSettings::preset_bitrate_mbps;
        let default_mbps = preset("medium", FULL_HD, "native", 60, "auto");
        assert_eq!(default_mbps, 12);

        let low = preset("low", FULL_HD, "1080p", 60, "h264");
        let high = preset("high", FULL_HD, "1080p", 60, "h264");
        assert!(low < default_mbps && default_mbps < high);

        let av1 = preset("medium", FULL_HD, "1080p", 60, "av1");
        let hevc = preset("medium", FULL_HD, "1080p", 60, "hevc");
        assert!(av1 < hevc && hevc < default_mbps);

        let uhd = preset("medium", UHD, "2160p", 60, "h264");
        assert!(uhd > default_mbps && uhd <= 100);

        let retina = preset("medium", RETINA, "native", 60, "h264");
        assert!(retina > 3 * default_mbps && retina < uhd);
        assert_eq!(preset("medium", FULL_HD, "2160p", 60, "h264"), default_mbps);
        assert_eq!(preset("medium", UHD, "1080p", 60, "h264"), default_mbps);
    }

    #[test]
    fn instant_replay_settings_normalize_and_serialize_defaults() {
        let mut settings = RecordingSettings {
            instant_replay: InstantReplaySettings {
                enabled: true,
                capture_mode: "display".into(),
                duration_seconds: 5,
                max_ram_mb: 32,
                disk_spill_enabled: false,
                hud_mode: "invalid".into(),
                hud_corner: "center".into(),
                post_save_action: "email".into(),
            },
            ..RecordingSettings::default()
        };
        settings.normalize();
        assert!(settings.instant_replay.enabled);
        assert_eq!(settings.instant_replay.duration_seconds, 15);
        assert_eq!(settings.instant_replay.max_ram_mb, 128);
        assert!(!settings.instant_replay.disk_spill_enabled);
        assert_eq!(settings.instant_replay.hud_mode, "pill-and-toast");
        assert_eq!(settings.instant_replay.hud_corner, "top-right");
        assert_eq!(settings.instant_replay.post_save_action, "preview");

        settings.instant_replay.duration_seconds = 9999;
        settings.instant_replay.max_ram_mb = 99999;
        settings.instant_replay.hud_mode = "sound-only".into();
        settings.instant_replay.hud_corner = "bottom-left".into();
        settings.instant_replay.post_save_action = "editor".into();
        settings.normalize();
        assert_eq!(settings.instant_replay.duration_seconds, 1200);
        assert_eq!(settings.instant_replay.max_ram_mb, 8192);
        assert!(!settings.instant_replay.shows_indicator());
        assert_eq!(settings.instant_replay.hud_corner, "bottom-left");
        assert_eq!(settings.instant_replay.post_save_action, "editor");

        let json = serde_json::to_value(SettingsConfig::default()).expect("settings");
        assert_eq!(json["recording"]["instantReplay"]["enabled"], false);
        assert_eq!(json["recording"]["instantReplay"]["durationSeconds"], 30);
        assert_eq!(json["recording"]["instantReplay"]["maxRamMb"], 1024);
        assert_eq!(json["recording"]["instantReplay"]["diskSpillEnabled"], true);
        assert_eq!(
            json["recording"]["instantReplay"]["hudMode"],
            "pill-and-toast"
        );
        assert_eq!(json["recording"]["instantReplay"]["hudCorner"], "top-right");
        assert_eq!(
            json["recording"]["instantReplay"]["postSaveAction"],
            "preview"
        );
    }

    #[test]
    fn instant_replay_settings_saved_by_older_versions_adopt_the_preview() {
        let mut settings: InstantReplaySettings = serde_json::from_value(serde_json::json!({
            "hudMode": "pill-and-toast",
            "hudCorner": "bottom-left",
            "playSaveSound": true,
            "postSaveAction": "toast"
        }))
        .expect("older settings");
        settings.normalize();
        assert!(settings.shows_indicator());
        assert_eq!(settings.hud_corner, "bottom-left");
        assert_eq!(settings.post_save_action, "preview");
    }
}
