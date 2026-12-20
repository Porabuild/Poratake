use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CursorStyle {
    pub enabled: bool,
    pub size: f64,
    pub color: String,
    pub border_color: String,
    pub border_width: f64,
    pub smoothing: f64,
    pub show_click_highlight: bool,
    pub click_highlight_color: String,
    pub click_highlight_radius: f64,
    pub click_highlight_duration: f64,
    pub hide_on_idle: bool,
    pub hide_on_idle_timeout: f64,
    pub show_trail: bool,
    pub trail_length: f64,
    pub trail_opacity_decay: f64,
    pub motion_blur: bool,
    pub motion_blur_strength: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_cursor_image: Option<String>,
}

impl Default for CursorStyle {
    fn default() -> Self {
        Self {
            enabled: true,
            size: 100.0,
            color: "#000000".into(),
            border_color: "#ffffff".into(),
            border_width: 2.0,
            smoothing: 0.5,
            show_click_highlight: true,
            click_highlight_color: "rgba(255, 200, 0, 0.5)".into(),
            click_highlight_radius: 30.0,
            click_highlight_duration: 15.0,
            hide_on_idle: false,
            hide_on_idle_timeout: 2.0,
            show_trail: false,
            trail_length: 10.0,
            trail_opacity_decay: 0.8,
            motion_blur: true,
            motion_blur_strength: 0.5,
            custom_cursor_image: None,
        }
    }
}

fn default_camera_layout_mode() -> String {
    "pip".into()
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CameraStyle {
    pub visible: bool,
    pub position: String,
    pub shape: String,
    pub size: String,
    pub border_radius: f64,
    pub padding: f64,
    pub shadow: f64,
    pub mirrored: bool,
    #[serde(default = "default_camera_layout_mode")]
    pub layout_mode: String,
}

impl CameraStyle {
    pub fn normalized_layout_mode(&self) -> &'static str {
        match self.layout_mode.as_str() {
            "split" => "split",
            "camera-focus" => "camera-focus",
            "screen-only" => "screen-only",
            _ => "pip",
        }
    }
}

impl Default for CameraStyle {
    fn default() -> Self {
        Self {
            visible: true,
            position: "bottom-right".into(),
            shape: "square".into(),
            size: "medium".into(),
            border_radius: 50.0,
            padding: 3.0,
            shadow: 100.0,
            mirrored: true,
            layout_mode: default_camera_layout_mode(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KeyboardStyle {
    pub visible: bool,
    pub display_duration: f64,
    pub position: String,
    pub font_size: String,
    pub opacity: f64,
}

impl Default for KeyboardStyle {
    fn default() -> Self {
        Self {
            visible: false,
            display_duration: 1.0,
            position: "bottom-center".into(),
            font_size: "medium".into(),
            opacity: 0.75,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubtitleStyle {
    pub visible: bool,
    pub font_size: String,
    pub position: String,
    pub background_color: String,
    pub opacity: f64,
}

impl Default for SubtitleStyle {
    fn default() -> Self {
        Self {
            visible: true,
            font_size: "medium".into(),
            position: "bottom".into(),
            background_color: "dark".into(),
            opacity: 0.9,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioStyle {
    pub system_audio_enabled: bool,
    pub mic_audio_enabled: bool,
    pub system_audio_volume: f64,
    pub mic_audio_volume: f64,
    #[serde(default)]
    pub mic_noise_reduction: bool,
    pub keyboard_sound_enabled: bool,
    pub keyboard_sound_volume: f64,
    pub keyboard_sound_type: String,
}

impl Default for AudioStyle {
    fn default() -> Self {
        Self {
            system_audio_enabled: true,
            mic_audio_enabled: true,
            system_audio_volume: 1.0,
            mic_audio_volume: 1.0,
            mic_noise_reduction: false,
            keyboard_sound_enabled: false,
            keyboard_sound_volume: 0.7,
            keyboard_sound_type: "cherry-blue".into(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VideoWallpaperSettings {
    pub enabled: bool,
    pub gradient: Option<serde_json::Value>,
    pub background_image: Option<String>,
    pub padding: f64,
    pub corners: f64,
    pub shadow: f64,
    pub aspect_ratio: Option<serde_json::Value>,
    pub device_frame: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FirstFrameSettings {
    pub enabled: bool,
    pub image_data: Option<String>,
    pub fit: String,
}

impl Default for FirstFrameSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            image_data: None,
            fit: "cover".into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExportSettings {
    pub format: String,
    pub resolution: String,
    pub quality_preset: String,
    pub frame_rate: String,
    pub open_in_finder: bool,
}

impl Default for ExportSettings {
    fn default() -> Self {
        let defaults = MP4_DEFAULTS;
        Self {
            format: DEFAULT_EXPORT_FORMAT.into(),
            resolution: defaults.resolution.to_string(),
            quality_preset: defaults.quality_preset.to_string(),
            frame_rate: defaults.frame_rate.to_string(),
            open_in_finder: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ZoomSettings {
    pub transition_in_duration: f64,
    pub transition_out_duration: f64,
    pub easing: String,
    pub follow_smoothness: f64,
    pub look_ahead: f64,
}

impl Default for ZoomSettings {
    fn default() -> Self {
        Self {
            transition_in_duration: 1.2,
            transition_out_duration: 1.2,
            easing: "ease-in-out".into(),
            follow_smoothness: 0.3,
            look_ahead: 0.12,
        }
    }
}

pub const CAMERA_SHAPES: [(&str, &str); 3] = [
    ("rectangle", "Rectangle"),
    ("square", "Square"),
    ("vertical", "Vertical"),
];

pub const SIZE_OPTIONS: [(&str, &str); 3] =
    [("small", "Small"), ("medium", "Medium"), ("large", "Large")];

pub const SUBTITLE_POSITIONS: [(&str, &str); 2] = [("bottom", "Bottom"), ("top", "Top")];

pub const SUBTITLE_BACKGROUNDS: [(&str, &str); 3] =
    [("dark", "Dark"), ("light", "Light"), ("none", "None")];

pub const KEYBOARD_SOUND_TYPES: [(&str, &str); 3] = [
    ("cherry-blue", "Cherry MX Blue"),
    ("cherry-brown", "Cherry MX Brown"),
    ("cherry-red", "Cherry MX Red"),
];

pub const EXPORT_FORMATS: [(&str, &str); 4] = [
    ("mp4", "MP4"),
    ("webm", "WebM"),
    ("gif", "GIF"),
    ("webp", "Animated WebP"),
];

pub const EXPORT_RESOLUTIONS: [(&str, &str); 5] = [
    ("original", "Original"),
    ("4k", "4K (3840x2160)"),
    ("1080p", "1080p (1920x1080)"),
    ("720p", "720p (1280x720)"),
    ("480p", "480p (854x480)"),
];

pub const EXPORT_QUALITY_PRESETS: [(&str, &str); 4] = [
    ("studio", "Studio"),
    ("social", "Social Media"),
    ("web", "Web"),
    ("web-low", "Web (Low)"),
];

pub const EXPORT_FRAME_RATES: [(&str, &str); 7] = [
    ("60", "60 FPS"),
    ("50", "50 FPS"),
    ("30", "30 FPS"),
    ("25", "25 FPS"),
    ("24", "24 FPS"),
    ("20", "20 FPS"),
    ("10", "10 FPS"),
];

const DEFAULT_EXPORT_FORMAT: &str = "mp4";

pub struct FormatDefaults {
    pub resolution: &'static str,
    pub quality_preset: &'static str,
    pub frame_rate: &'static str,
}

pub const MP4_DEFAULTS: FormatDefaults = FormatDefaults {
    resolution: "4k",
    quality_preset: "studio",
    frame_rate: "30",
};

pub const WEBM_DEFAULTS: FormatDefaults = FormatDefaults {
    resolution: "1080p",
    quality_preset: "social",
    frame_rate: "30",
};

pub const GIF_DEFAULTS: FormatDefaults = FormatDefaults {
    resolution: "720p",
    quality_preset: "web",
    frame_rate: "20",
};

pub const WEBP_DEFAULTS: FormatDefaults = FormatDefaults {
    resolution: "720p",
    quality_preset: "web",
    frame_rate: "20",
};

pub fn format_defaults(format: &str) -> &'static FormatDefaults {
    match format {
        "webm" => &WEBM_DEFAULTS,
        "gif" => &GIF_DEFAULTS,
        "webp" => &WEBP_DEFAULTS,
        _ => &MP4_DEFAULTS,
    }
}

pub fn format_resolutions(format: &str) -> &'static [&'static str] {
    match format {
        "gif" | "webp" => GIF_RESOLUTIONS,
        _ => MP4_RESOLUTIONS,
    }
}

pub fn format_frame_rates(format: &str) -> &'static [&'static str] {
    match format {
        "gif" | "webp" => GIF_FRAME_RATES,
        _ => MP4_FRAME_RATES,
    }
}

pub fn format_extension(format: &str) -> &'static str {
    match format {
        "webm" => "webm",
        "gif" => "gif",
        "webp" => "webp",
        _ => "mp4",
    }
}

pub fn format_file_filter(format: &str) -> (&'static str, &'static [&'static str]) {
    match format {
        "webm" => ("WebM Video", &["webm"]),
        "gif" => ("GIF Image", &["gif"]),
        "webp" => ("Animated WebP", &["webp"]),
        _ => ("MP4 Video", &["mp4"]),
    }
}

pub fn format_button_label(format: &str) -> &'static str {
    match format {
        "gif" => "Export GIF",
        "webp" => "Export WebP",
        _ => "Export Video",
    }
}

pub fn apply_format_defaults(settings: &mut ExportSettings) {
    let defaults = format_defaults(&settings.format);
    settings.resolution = defaults.resolution.to_string();
    settings.quality_preset = defaults.quality_preset.to_string();
    settings.frame_rate = defaults.frame_rate.to_string();
}

pub fn normalize_export_settings(settings: &mut ExportSettings) {
    if !EXPORT_FORMATS
        .iter()
        .any(|(value, _)| *value == settings.format)
    {
        settings.format = DEFAULT_EXPORT_FORMAT.into();
    }
    let defaults = format_defaults(&settings.format);
    if !format_resolutions(&settings.format).contains(&settings.resolution.as_str()) {
        settings.resolution = defaults.resolution.to_string();
    }
    if !EXPORT_QUALITY_PRESETS
        .iter()
        .any(|(value, _)| *value == settings.quality_preset)
    {
        settings.quality_preset = defaults.quality_preset.to_string();
    }
    if !format_frame_rates(&settings.format).contains(&settings.frame_rate.as_str()) {
        settings.frame_rate = defaults.frame_rate.to_string();
    }
}

pub const VIDEO_SLIDER_STEPS: [(&str, f64); 18] = [
    ("cursor-size", 5.0),
    ("cursor-smoothing", 0.1),
    ("cursor-blur-strength", 0.05),
    ("cursor-idle-timeout", 0.5),
    ("zoom-level", 0.25),
    ("zoom-speed", 0.1),
    ("zoom-follow-smoothness", 0.02),
    ("zoom-look-ahead", 0.02),
    ("music-volume", 0.01),
    ("audio-keyboard-volume", 0.01),
    ("drawing-thickness", 1.0),
    ("drawing-redact-intensity", 1.0),
    ("camera-padding", 1.0),
    ("camera-corners", 1.0),
    ("camera-shadow", 1.0),
    ("wallpaper-padding", 1.0),
    ("wallpaper-corners", 1.0),
    ("wallpaper-shadow", 1.0),
];

pub fn slider_step(key: &str) -> Option<f64> {
    VIDEO_SLIDER_STEPS
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, step)| *step)
}

pub const MP4_RESOLUTIONS: &[&str] = &["original", "4k", "1080p", "720p", "480p"];
pub const GIF_RESOLUTIONS: &[&str] = &["1080p", "720p", "480p"];
pub const MP4_FRAME_RATES: &[&str] = &["60", "50", "30", "25", "24", "20", "10"];
pub const GIF_FRAME_RATES: &[&str] = &["50", "30", "25", "24", "20", "10"];

pub const CURSOR_SIZE_MIN: f64 = 50.0;
pub const CURSOR_SIZE_MAX: f64 = 250.0;
pub const CAMERA_PADDING_MAX: f64 = 10.0;
pub const CAMERA_RADIUS_MAX: f64 = 100.0;
pub const CAMERA_SHADOW_MAX: f64 = 100.0;
pub const ZOOM_LEVEL_MIN: f64 = 1.0;
pub const ZOOM_LEVEL_MAX: f64 = 3.0;
pub const ZOOM_SPEED_MIN: f64 = 0.2;
pub const ZOOM_SPEED_MAX: f64 = 2.0;
pub const MUSIC_SPEEDS: [(&str, &str); 8] = [
    ("0.5", "0.5x"),
    ("0.75", "0.75x"),
    ("1", "1x"),
    ("1.25", "1.25x"),
    ("1.5", "1.5x"),
    ("2", "2x"),
    ("3", "3x"),
    ("4", "4x"),
];
pub const CURSOR_COLORS: [(&str, &str); 9] = [
    ("#ffffff", "White"),
    ("#000000", "Black"),
    ("#facc15", "Yellow"),
    ("#ef4444", "Red"),
    ("#3b82f6", "Blue"),
    ("#22c55e", "Green"),
    ("#f97316", "Orange"),
    ("#a855f7", "Purple"),
    ("#ec4899", "Pink"),
];
pub const CURSOR_BORDERS: [(&str, &str); 4] = [
    ("#000000", "Black"),
    ("#ffffff", "White"),
    ("#6b7280", "Gray"),
    ("transparent", "None"),
];
pub const CAMERA_POSITION_GRID: [[&str; 3]; 3] = [
    ["top-left", "top-center", "top-right"],
    ["middle-left", "middle-center", "middle-right"],
    ["bottom-left", "bottom-center", "bottom-right"],
];

pub const FIRST_FRAME_FITS: [(&str, &str); 2] = [("cover", "Cover"), ("stretch", "Stretch")];

#[derive(Clone, Debug, PartialEq)]
pub struct DrawingToolSettings {
    pub active_tool: String,
    pub selected_color: String,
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
}

impl Default for DrawingToolSettings {
    fn default() -> Self {
        Self {
            active_tool: "select".into(),
            selected_color: "#FF3B30".into(),
            stroke_width: 4.0,
            arrow_style: "standard".into(),
            highlight_color: "#FFFF00".into(),
            highlight_opacity: 0.4,
            number_style: "numeric".into(),
            number_size: "medium".into(),
            number_start_value: 1.0,
            text_background: true,
            text_font_size: 24.0,
            text_font_family: "sans".into(),
            redact_style: "pixelate".into(),
            redact_intensity: 5.0,
            shape_fill_mode: "outline".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_serialize_with_the_renderer_key_names() {
        let json = serde_json::to_value(CursorStyle::default()).expect("cursor style");
        assert_eq!(json["showClickHighlight"], true);
        assert_eq!(json["clickHighlightRadius"], 30.0);
        assert_eq!(json["motionBlurStrength"], 0.5);
        assert!(json.get("customCursorImage").is_none());

        let json = serde_json::to_value(AudioStyle::default()).expect("audio style");
        assert_eq!(json["keyboardSoundType"], "cherry-blue");
        assert_eq!(json["systemAudioVolume"], 1.0);

        let json = serde_json::to_value(ExportSettings::default()).expect("export settings");
        assert_eq!(json["qualityPreset"], "studio");
        assert_eq!(json["frameRate"], "30");
        assert_eq!(json["openInFinder"], true);
    }

    #[test]
    fn sidebar_panels_match_electron() {
        assert_eq!(CURSOR_COLORS.len(), 9);
        assert_eq!(EXPORT_QUALITY_PRESETS[1], ("social", "Social Media"));
        assert_eq!(EXPORT_RESOLUTIONS[1], ("4k", "4K (3840x2160)"));
        assert_eq!(EXPORT_FRAME_RATES[0], ("60", "60 FPS"));
        assert!(
            !EXPORT_FRAME_RATES.iter().any(|(value, _)| *value == "40"),
            "ALL_FRAMERATE_OPTIONS has no 40 FPS row"
        );
        assert!(!MP4_FRAME_RATES.contains(&"40"));
        assert_eq!(GIF_RESOLUTIONS, &["1080p", "720p", "480p"]);
        assert_eq!(SIZE_OPTIONS.len(), 3);
        assert_eq!(SUBTITLE_BACKGROUNDS.len(), 3);
        assert_eq!(FIRST_FRAME_FITS.len(), 2);
        assert_eq!(MUSIC_SPEEDS.len(), 8);
        let drawing = DrawingToolSettings::default();
        assert_eq!(drawing.active_tool, "select");
        assert_eq!(drawing.selected_color, "#FF3B30");
        assert_eq!(drawing.stroke_width, 4.0);
        assert_eq!(drawing.highlight_opacity, 0.4);
        assert_eq!(drawing.text_font_size, 24.0);
        assert_eq!(crate::ui::colors::VIDEO_DRAWING_TOOLS.len(), 10);
    }

    #[test]
    fn export_defaults_match_the_electron_format_config() {
        assert_eq!(MP4_DEFAULTS.resolution, "4k");
        assert_eq!(MP4_DEFAULTS.quality_preset, "studio");
        assert_eq!(MP4_DEFAULTS.frame_rate, "30");
        assert_eq!(GIF_DEFAULTS.resolution, "720p");
        assert_eq!(GIF_DEFAULTS.quality_preset, "web");
        assert_eq!(GIF_DEFAULTS.frame_rate, "20");
        let defaults = ExportSettings::default();
        assert_eq!(defaults.resolution, "4k");
        assert_eq!(defaults.quality_preset, "studio");
        assert_eq!(defaults.frame_rate, "30");
    }

    #[test]
    fn switching_to_gif_renormalizes_every_dependent_field() {
        let mut settings = ExportSettings {
            format: "gif".to_string(),
            ..ExportSettings::default()
        };
        apply_format_defaults(&mut settings);
        assert_eq!(settings.resolution, "720p");
        assert_eq!(settings.quality_preset, "web");
        assert_eq!(settings.frame_rate, "20");
        normalize_export_settings(&mut settings);
        assert_eq!(settings.frame_rate, "20");
    }

    #[test]
    fn a_gif_never_keeps_an_mp4_only_value() {
        let mut settings = ExportSettings {
            format: "gif".to_string(),
            resolution: "original".to_string(),
            quality_preset: "studio".to_string(),
            frame_rate: "60".to_string(),
            open_in_finder: true,
        };
        normalize_export_settings(&mut settings);
        assert_eq!(settings.resolution, "720p");
        assert_eq!(settings.frame_rate, "20");
        assert_eq!(settings.quality_preset, "studio");
        assert!(GIF_FRAME_RATES.contains(&settings.frame_rate.as_str()));
    }

    #[test]
    fn an_unknown_format_falls_back_to_mp4() {
        let mut settings = ExportSettings {
            format: "avi".to_string(),
            resolution: "nope".to_string(),
            quality_preset: "nope".to_string(),
            frame_rate: "999".to_string(),
            open_in_finder: false,
        };
        normalize_export_settings(&mut settings);
        assert_eq!(settings.format, "mp4");
        assert_eq!(settings.resolution, "4k");
        assert_eq!(settings.quality_preset, "studio");
        assert_eq!(settings.frame_rate, "30");
    }

    #[test]
    fn webm_and_webp_defaults_and_helpers_match_expected_values() {
        let mut webm = ExportSettings {
            format: "webm".to_string(),
            ..ExportSettings::default()
        };
        apply_format_defaults(&mut webm);
        assert_eq!(webm.resolution, "1080p");
        assert_eq!(webm.quality_preset, "social");
        assert_eq!(webm.frame_rate, "30");
        assert_eq!(format_resolutions("webm"), MP4_RESOLUTIONS);
        assert_eq!(format_frame_rates("webm"), MP4_FRAME_RATES);
        assert_eq!(format_extension("webm"), "webm");
        assert_eq!(format_file_filter("webm"), ("WebM Video", &["webm"][..]));
        assert_eq!(format_button_label("webm"), "Export Video");

        let mut webp = ExportSettings {
            format: "webp".to_string(),
            ..ExportSettings::default()
        };
        apply_format_defaults(&mut webp);
        assert_eq!(webp.resolution, "720p");
        assert_eq!(webp.quality_preset, "web");
        assert_eq!(webp.frame_rate, "20");
        assert_eq!(format_resolutions("webp"), GIF_RESOLUTIONS);
        assert_eq!(format_frame_rates("webp"), GIF_FRAME_RATES);
        assert_eq!(format_extension("webp"), "webp");
        assert_eq!(format_file_filter("webp"), ("Animated WebP", &["webp"][..]));
        assert_eq!(format_button_label("webp"), "Export WebP");
    }

    #[test]
    fn webp_never_keeps_an_mp4_only_value() {
        let mut settings = ExportSettings {
            format: "webp".to_string(),
            resolution: "original".to_string(),
            quality_preset: "studio".to_string(),
            frame_rate: "60".to_string(),
            open_in_finder: true,
        };
        normalize_export_settings(&mut settings);
        assert_eq!(settings.resolution, WEBP_DEFAULTS.resolution);
        assert_eq!(settings.frame_rate, WEBP_DEFAULTS.frame_rate);
        assert_eq!(settings.quality_preset, "studio");
    }

    #[test]
    fn every_slider_step_matches_its_electron_counterpart() {
        for (key, expected) in [
            ("cursor-size", 5.0),
            ("cursor-smoothing", 0.1),
            ("cursor-blur-strength", 0.05),
            ("cursor-idle-timeout", 0.5),
            ("zoom-level", 0.25),
            ("zoom-speed", 0.1),
            ("zoom-follow-smoothness", 0.02),
            ("zoom-look-ahead", 0.02),
            ("music-volume", 0.01),
            ("audio-keyboard-volume", 0.01),
            ("drawing-thickness", 1.0),
            ("camera-padding", 1.0),
            ("wallpaper-padding", 1.0),
        ] {
            assert_eq!(slider_step(key), Some(expected), "{key}");
        }
    }

    #[test]
    fn slider_steps_are_unique_and_positive() {
        for (index, (key, step)) in VIDEO_SLIDER_STEPS.iter().enumerate() {
            assert!(*step > 0.0, "{key} has no step");
            assert!(
                !VIDEO_SLIDER_STEPS[..index]
                    .iter()
                    .any(|(other, _)| other == key),
                "{key} is listed twice"
            );
        }
        assert_eq!(slider_step("not-a-slider"), None);
    }

    #[test]
    fn camera_style_layout_mode_defaults_normalizes_and_deserializes_legacy_json() {
        let default = CameraStyle::default();
        assert_eq!(default.layout_mode, "pip");
        assert_eq!(default.normalized_layout_mode(), "pip");

        let serialized = serde_json::to_value(&default).expect("serialize camera style");
        assert_eq!(serialized["layoutMode"], "pip");

        let legacy: CameraStyle = serde_json::from_value(serde_json::json!({
            "visible": true,
            "position": "top-left",
            "shape": "rectangle",
            "size": "large",
            "borderRadius": 25.0,
            "padding": 4.0,
            "shadow": 50.0,
            "mirrored": false
        }))
        .expect("deserialize legacy camera style");
        assert_eq!(legacy.layout_mode, "pip");
        assert_eq!(legacy.normalized_layout_mode(), "pip");
        assert_eq!(legacy.position, "top-left");

        for (raw, expected) in [
            ("pip", "pip"),
            ("split", "split"),
            ("camera-focus", "camera-focus"),
            ("screen-only", "screen-only"),
            ("", "pip"),
            ("unknown-mode", "pip"),
        ] {
            let style = CameraStyle {
                layout_mode: raw.into(),
                ..CameraStyle::default()
            };
            assert_eq!(style.normalized_layout_mode(), expected, "{raw}");
        }
    }

    #[test]
    fn audio_style_mic_noise_reduction_defaults_false_and_deserializes_legacy_json() {
        let default = AudioStyle::default();
        assert!(!default.mic_noise_reduction);

        let serialized = serde_json::to_value(&default).expect("serialize audio style");
        assert_eq!(serialized["micNoiseReduction"], false);

        let legacy: AudioStyle = serde_json::from_value(serde_json::json!({
            "systemAudioEnabled": true,
            "micAudioEnabled": true,
            "systemAudioVolume": 0.8,
            "micAudioVolume": 0.9
        }))
        .expect("deserialize legacy audio style");
        assert!(!legacy.mic_noise_reduction);
        assert_eq!(legacy.mic_audio_volume, 0.9);

        let enabled: AudioStyle = serde_json::from_value(serde_json::json!({
            "micNoiseReduction": true
        }))
        .expect("deserialize audio style with noise reduction");
        assert!(enabled.mic_noise_reduction);
    }
}
