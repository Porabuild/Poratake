include!("generated_methods.rs");

pub const INSTANT_REPLAY_SAVED_EVENT: &str = "instant-replay:saved";
pub const INSTANT_REPLAY_ERROR_EVENT: &str = "instant-replay:error";
pub const INSTANT_REPLAY_STATE_EVENT: &str = "instant-replay:state";
pub const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
pub const RECORDING_TARGET_CLOSED: &str = "TARGET_CLOSED";
pub const RECORDING_START_CANCELLED: &str = "START_CANCELLED";
pub const SCREEN_RECORDER_ERROR_EVENT: &str = "screen-recorder:error";
pub const RECORDING_OVERLAY_TARGET_CLOSED_EVENT: &str = "recording-overlay:target-closed";
pub const SCROLL_CAPTURE_CANCELLED_EVENT: &str = "scroll-capture:cancelled";
pub const SCROLL_CAPTURE_DONE_EVENT: &str = "scroll-capture:done";
pub const SCROLL_CAPTURE_FRAME_EVENT: &str = "scroll-capture:frame-captured";
pub const SCROLL_CAPTURE_FRAME_PREVIEW_EVENT: &str = "scroll-capture:frame";
pub const SCROLL_CAPTURE_AUTO_SCROLL_EVENT: &str = "scroll-capture:auto-scroll";
pub const SCROLL_CAPTURE_CURSOR_EVENT: &str = "scroll-capture:cursor";
pub const SCROLL_CAPTURE_SCROLL_ENDED_EVENT: &str = "scroll-capture:scroll-ended";
pub const SYSTEM_EXIT_EVENT: &str = "system:exit";
pub const SYSTEM_READY_EVENT: &str = "system:ready";
pub const TIMER_CONTROL_CANCEL_EVENT: &str = "timer-control:cancel";
pub const TIMER_CONTROL_COMPLETED_EVENT: &str = "timer-control:completed";
pub const TIMER_CONTROL_HEIGHT: i32 = 52;
pub const TIMER_CONTROL_TOP_MARGIN: i32 = 20;
pub const TIMER_CONTROL_WIDTH: i32 = 140;

pub fn scroll_capture_start_error_payload(
    code: &str,
    message: &str,
    frame_count: usize,
) -> Option<serde_json::Value> {
    let reason = match code {
        "SCROLL_ENDED" => return None,
        "NO_OVERLAP" => "no-overlap",
        "INPUT_ERROR" | "UI_ERROR" | "INTERNAL_ERROR" => "input-error",
        _ => "capture-error",
    };
    Some(serde_json::json!({
        "reason": reason,
        "message": message,
        "frameCount": frame_count,
    }))
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TimerShowRequest {
    pub x: i32,
    pub y: i32,
    pub duration: i32,
    pub color: String,
    pub foreground_color: String,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PrintImageRequest {
    pub image_base64: String,
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct MediaDevice {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MediaDeviceLists {
    #[serde(default)]
    pub microphones: Vec<MediaDevice>,
    #[serde(default)]
    pub cameras: Vec<MediaDevice>,
    #[serde(default)]
    pub default_microphone_id: Option<String>,
    #[serde(default)]
    pub default_camera_id: Option<String>,
}

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MediaDeviceKind {
    Microphone,
    Camera,
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct MediaDeviceListRequest {
    #[serde(default)]
    pub kinds: Vec<MediaDeviceKind>,
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MicrophoneTestRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CameraPreviewRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flipped: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateField<T> {
    #[default]
    Missing,
    Value(Option<T>),
}

impl<T> UpdateField<T> {
    pub fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }
}

impl<'de, T: serde::Deserialize<'de>> serde::Deserialize<'de> for UpdateField<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        <Option<T> as serde::Deserialize>::deserialize(deserializer).map(Self::Value)
    }
}

impl<T: serde::Serialize> serde::Serialize for UpdateField<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Missing => serializer.serialize_unit(),
            Self::Value(value) => serde::Serialize::serialize(value, serializer),
        }
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CameraPreviewUpdateRequest {
    #[serde(default, skip_serializing_if = "UpdateField::is_missing")]
    pub device_id: UpdateField<String>,
    #[serde(default, skip_serializing_if = "UpdateField::is_missing")]
    pub device_name: UpdateField<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flipped: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
}

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct ContentProtectionRequest {
    pub enabled: bool,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(tag = "type", content = "value", rename_all = "lowercase")]
pub enum DesktopWallpaperResult {
    Path(String),
    Data(String),
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct IosDeviceList {
    #[serde(default)]
    pub devices: Vec<MediaDevice>,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OcrRecognizeRequest {
    pub image_path: std::path::PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OcrBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq)]
pub struct OcrRecognizeResult {
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub boxes: Vec<OcrBox>,
}

pub fn normalize_ocr_box(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    image_width: u32,
    image_height: u32,
    text: String,
    confidence: Option<f64>,
) -> Option<OcrBox> {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || image_width == 0
        || image_height == 0
        || !x.is_finite()
        || !y.is_finite()
        || !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
    {
        return None;
    }
    let width_f = f64::from(image_width);
    let height_f = f64::from(image_height);
    let left = (x / width_f).clamp(0.0, 1.0);
    let top = (y / height_f).clamp(0.0, 1.0);
    let right = ((x + width) / width_f).clamp(0.0, 1.0);
    let bottom = ((y + height) / height_f).clamp(0.0, 1.0);
    let norm_width = right - left;
    let norm_height = bottom - top;
    if norm_width <= 0.0 || norm_height <= 0.0 {
        return None;
    }
    let clamped_confidence = confidence
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(0.0, 1.0));
    Some(OcrBox {
        x: left,
        y: top,
        width: norm_width,
        height: norm_height,
        text: trimmed.to_string(),
        confidence: clamped_confidence,
    })
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecordingOverlayShowWindowRequest {
    pub window_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub below_window_id: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct RecordingOverlayVisibilityResult {
    #[serde(default)]
    pub visible: bool,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScreenRecorderStartRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_window_ids: Vec<i64>,
    #[serde(default = "default_true")]
    pub include_audio: bool,
    #[serde(default)]
    pub mic_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_device_name: Option<String>,
    #[serde(default)]
    pub camera_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_device_name: Option<String>,
    #[serde(default)]
    pub keyboard_enabled: bool,
    #[serde(default = "default_frame_rate")]
    pub frame_rate: u32,
    pub output_path: std::path::PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ios_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ios_device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_control: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_level: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mux_audio: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_cursor: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_cursor: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fragmented: Option<bool>,
}

impl Default for ScreenRecorderStartRequest {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            width: None,
            height: None,
            display_id: None,
            window_id: None,
            excluded_window_ids: Vec::new(),
            include_audio: default_true(),
            mic_enabled: false,
            mic_device_id: None,
            mic_device_name: None,
            camera_enabled: false,
            camera_device_id: None,
            camera_device_name: None,
            keyboard_enabled: false,
            frame_rate: default_frame_rate(),
            output_path: std::path::PathBuf::new(),
            ios_device_id: None,
            ios_device_name: None,
            mode: None,
            container: None,
            codec: None,
            rate_control: None,
            bitrate_kbps: None,
            quality_level: None,
            quality_preset: None,
            output_width: None,
            output_height: None,
            mux_audio: None,
            capture_cursor: None,
            track_cursor: None,
            fragmented: None,
        }
    }
}

impl ScreenRecorderStartRequest {
    pub fn validate(&self) -> Result<(), &'static str> {
        let coordinates = [self.x, self.y, self.width, self.height];
        let provided = coordinates.iter().filter(|value| value.is_some()).count();
        if provided != 0 && provided != coordinates.len() {
            return Err("x, y, width, and height must be provided together");
        }
        if matches!(self.width, Some(width) if width <= 0)
            || matches!(self.height, Some(height) if height <= 0)
        {
            return Err("width and height must be positive");
        }
        if !(1..=240).contains(&self.frame_rate) {
            return Err("frameRate must be between 1 and 240");
        }
        if let Some(mode) = self.mode.as_deref()
            && !matches!(mode, "direct" | "studio")
        {
            return Err("mode must be direct or studio");
        }
        if let Some(container) = self.container.as_deref()
            && !matches!(container, "mp4" | "mkv" | "mov")
        {
            return Err("container must be mp4, mkv, or mov");
        }
        if let Some(codec) = self.codec.as_deref()
            && !matches!(codec, "auto" | "h264" | "hevc" | "av1" | "prores")
        {
            return Err("codec must be auto, h264, hevc, av1, or prores");
        }
        if let Some(rate_control) = self.rate_control.as_deref()
            && !matches!(rate_control, "vbr" | "cbr" | "cq")
        {
            return Err("rateControl must be vbr, cbr, or cq");
        }
        if let Some(bitrate_kbps) = self.bitrate_kbps
            && !(500..=200_000).contains(&bitrate_kbps)
        {
            return Err("bitrateKbps must be between 500 and 200000");
        }
        if let Some(quality_level) = self.quality_level
            && quality_level > 51
        {
            return Err("qualityLevel must be between 0 and 51");
        }
        if let Some(preset) = self.quality_preset.as_deref()
            && !matches!(preset, "low" | "medium" | "high")
        {
            return Err("qualityPreset must be low, medium, or high");
        }
        match (self.output_width, self.output_height) {
            (Some(_), None) | (None, Some(_)) => {
                return Err("outputWidth and outputHeight must be provided together");
            }
            (Some(0), _) | (_, Some(0)) => {
                return Err("outputWidth and outputHeight must be positive");
            }
            (Some(_), Some(_)) | (None, None) => {}
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EncoderCapability {
    pub codec: String,
    pub backend: String,
    pub hardware: bool,
    #[serde(default)]
    pub can_decode_locally: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fps: Option<u32>,
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScreenRecorderCapabilities {
    #[serde(default)]
    pub encoders: Vec<EncoderCapability>,
    #[serde(default)]
    pub supports_muxed_audio: bool,
    #[serde(default)]
    pub supports_output_scaling: bool,
    #[serde(default)]
    pub supports_cursor_capture: bool,
    #[serde(default)]
    pub supports_fragmented_mp4: bool,
    #[serde(default)]
    pub supports_mkv: bool,
}

fn round_even_at_least_two(value: u32) -> u32 {
    (value & !1).max(2)
}

pub fn resolve_scaled_dimensions(
    src_w: u32,
    src_h: u32,
    max_w: Option<u32>,
    max_h: Option<u32>,
) -> (u32, u32) {
    if src_w == 0 || src_h == 0 {
        return (2, 2);
    }
    let even_src_w = round_even_at_least_two(src_w);
    let even_src_h = round_even_at_least_two(src_h);
    let limit_w = max_w.filter(|&value| value > 0);
    let limit_h = max_h.filter(|&value| value > 0);
    let mut scale = 1.0_f64;
    if let Some(width) = limit_w {
        scale = scale.min(f64::from(width) / f64::from(src_w));
    }
    if let Some(height) = limit_h {
        scale = scale.min(f64::from(height) / f64::from(src_h));
    }
    if scale >= 1.0 {
        return (even_src_w, even_src_h);
    }
    let scale_axis = |src: u32, even_src: u32, limit: Option<u32>| -> u32 {
        let scaled = f64::from(src) * scale;
        let rounded = ((scaled / 2.0).round() as u32).saturating_mul(2).max(2);
        let capped = match limit {
            Some(max) => rounded.min(round_even_at_least_two(max)),
            None => rounded,
        };
        capped.min(even_src)
    };
    (
        scale_axis(src_w, even_src_w, limit_w),
        scale_axis(src_h, even_src_h, limit_h),
    )
}

pub fn resolution_bounds(resolution: &str) -> Option<(u32, u32)> {
    match resolution {
        "2160p" => Some((3840, 2160)),
        "1440p" => Some((2560, 1440)),
        "1080p" => Some((1920, 1080)),
        "720p" => Some((1280, 720)),
        _ => None,
    }
}

pub fn recording_bitrate_kbps(
    width: u32,
    height: u32,
    fps: u32,
    quality_preset: &str,
    codec: &str,
) -> u32 {
    let pixels = (f64::from(width) * f64::from(height)).max(1.0);
    let pixel_factor = (pixels / 2_073_600.0).powf(0.85);
    let fps_factor = (f64::from(fps.clamp(1, 240)) / 60.0).powf(0.65);
    let base_kbps = 12_000.0 * pixel_factor * fps_factor;
    let preset_multiplier = match quality_preset {
        "low" => 0.60,
        "high" => 1.50,
        _ => 1.0,
    };
    let codec_multiplier = match codec {
        "av1" => 0.58,
        "hevc" => 0.70,
        "prores" => 4.0,
        _ => 1.0,
    };
    let kbps = (base_kbps * preset_multiplier * codec_multiplier).round();
    (kbps as u64).clamp(2_000, 100_000) as u32
}

pub const INSTANT_REPLAY_DEFAULT_CAPTURE_MODE: &str = "display";
pub const INSTANT_REPLAY_CAPTURE_MODE_ACTIVE_WINDOW: &str = "active-window";

pub fn normalize_replay_capture_mode(mode: &str) -> &'static str {
    match mode {
        INSTANT_REPLAY_CAPTURE_MODE_ACTIVE_WINDOW => INSTANT_REPLAY_CAPTURE_MODE_ACTIVE_WINDOW,
        _ => INSTANT_REPLAY_DEFAULT_CAPTURE_MODE,
    }
}

pub fn effective_video_bitrate_kbps(
    width: u32,
    height: u32,
    fps: u32,
    requested_codec: &str,
    active_codec: &str,
    quality_preset: Option<&str>,
    explicit_bitrate_kbps: Option<u32>,
) -> u32 {
    if requested_codec == "auto"
        && let Some(preset) = quality_preset
    {
        return recording_bitrate_kbps(width, height, fps, preset, active_codec);
    }
    explicit_bitrate_kbps.unwrap_or_else(|| {
        recording_bitrate_kbps(
            width,
            height,
            fps,
            quality_preset.unwrap_or("medium"),
            active_codec,
        )
    })
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScreenRecorderMicrophoneRequest {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
}

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct ScreenRecorderToggleRequest {
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

fn default_frame_rate() -> u32 {
    60
}

#[derive(Clone, Copy, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ScrollSpeed {
    Slow,
    Fast,
    #[default]
    #[serde(other)]
    Medium,
}

impl ScrollSpeed {
    pub fn parse(value: &str) -> Self {
        match value {
            "slow" => Self::Slow,
            "fast" => Self::Fast,
            _ => Self::Medium,
        }
    }
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScrollCaptureStartRequest {
    #[serde(flatten)]
    pub capture: crate::geometry::DisplayCaptureContext,
    #[serde(default)]
    pub auto_scroll_speed: ScrollSpeed,
    #[serde(default = "default_scroll_max_height")]
    pub max_height: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_controls: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary_only: Option<bool>,
}

fn default_scroll_max_height() -> i32 {
    20_000
}

impl ScrollCaptureStartRequest {
    pub fn validate(&self) -> Result<(), String> {
        self.capture.validate()
    }

    pub fn normalized_max_height(&self) -> usize {
        let logical_height =
            (self.capture.rect.height as f64 / self.capture.scale_factor).ceil() as usize;
        (self.max_height.max(1) as usize).max(logical_height)
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct ScrollCaptureAutoScrollRequest {
    #[serde(default)]
    pub speed: Option<ScrollSpeed>,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScrollCaptureFinishRequest {
    pub output_path: std::path::PathBuf,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScrollCaptureFinishResult {
    pub success: bool,
    pub output_path: std::path::PathBuf,
    pub width: usize,
    pub height: usize,
    pub frame_count: usize,
}

impl TimerShowRequest {
    pub fn normalized_duration(&self) -> i32 {
        self.duration.max(1)
    }

    pub fn normalized_theme_colors(&self) -> Result<(String, String), String> {
        fn normalize(value: &str) -> Option<String> {
            let hex = value.trim_start_matches('#');
            (hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .then(|| format!("#{hex}"))
        }

        match (normalize(&self.color), normalize(&self.foreground_color)) {
            (Some(color), Some(foreground)) => Ok((color, foreground)),
            _ => Err("show requires theme colors".into()),
        }
    }
}

pub const INSTANT_REPLAY_MIN_DURATION_SECS: u32 = 15;
pub const INSTANT_REPLAY_MAX_DURATION_SECS: u32 = 1200;
pub const INSTANT_REPLAY_DEFAULT_DURATION_SECS: u32 = 30;
pub const INSTANT_REPLAY_MIN_RAM_MB: u32 = 128;
pub const INSTANT_REPLAY_MAX_RAM_MB: u32 = 8192;
pub const INSTANT_REPLAY_DEFAULT_RAM_MB: u32 = 1024;
const INSTANT_REPLAY_GOP_MARGIN_SECS: u64 = 2;

pub fn normalize_replay_duration_seconds(seconds: u32) -> u32 {
    seconds.clamp(
        INSTANT_REPLAY_MIN_DURATION_SECS,
        INSTANT_REPLAY_MAX_DURATION_SECS,
    )
}

pub fn normalize_replay_max_ram_mb(max_ram_mb: u32) -> u32 {
    max_ram_mb.clamp(INSTANT_REPLAY_MIN_RAM_MB, INSTANT_REPLAY_MAX_RAM_MB)
}

pub fn normalize_replay_hud_mode(mode: &str) -> &'static str {
    match mode {
        "pill-and-toast" => "pill-and-toast",
        "toast-only" => "toast-only",
        "sound-only" => "sound-only",
        "off" => "off",
        _ => "pill-and-toast",
    }
}

pub fn normalize_replay_hud_corner(corner: &str) -> &'static str {
    match corner {
        "top-left" => "top-left",
        "top-right" => "top-right",
        "bottom-left" => "bottom-left",
        "bottom-right" => "bottom-right",
        _ => "top-right",
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReplayStorageEstimate {
    pub total_bytes: u64,
    pub ram_bytes: u64,
    pub disk_spill_bytes: u64,
    pub clipped_by_ram_cap: bool,
}

pub fn estimate_replay_storage(
    duration_seconds: u32,
    video_bitrate_kbps: u32,
    audio_bitrate_kbps: u32,
    max_ram_mb: u32,
    disk_spill_enabled: bool,
) -> ReplayStorageEstimate {
    let effective_seconds = u64::from(normalize_replay_duration_seconds(duration_seconds))
        .saturating_add(INSTANT_REPLAY_GOP_MARGIN_SECS);
    let combined_kbps = u64::from(video_bitrate_kbps).saturating_add(u64::from(audio_bitrate_kbps));
    let raw_bytes = combined_kbps
        .saturating_mul(125)
        .saturating_mul(effective_seconds);
    let total_bytes = raw_bytes.saturating_mul(11) / 10;
    let ram_cap_bytes = u64::from(normalize_replay_max_ram_mb(max_ram_mb))
        .saturating_mul(1024)
        .saturating_mul(1024);
    let ram_bytes = total_bytes.min(ram_cap_bytes);
    let excess_bytes = total_bytes.saturating_sub(ram_cap_bytes);
    let disk_spill_bytes = if disk_spill_enabled { excess_bytes } else { 0 };
    let clipped_by_ram_cap = !disk_spill_enabled && excess_bytes > 0;
    ReplayStorageEstimate {
        total_bytes,
        ram_bytes,
        disk_spill_bytes,
        clipped_by_ram_cap,
    }
}

fn is_valid_six_digit_hex(value: &str) -> bool {
    let hex = value.strip_prefix('#').unwrap_or(value);
    hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn validate_replay_buffer_and_hud(
    buffer_duration_seconds: Option<u32>,
    max_ram_mb: Option<u32>,
    hud_mode: Option<&str>,
    hud_corner: Option<&str>,
    accent_color: Option<&str>,
) -> Result<(), &'static str> {
    if let Some(seconds) = buffer_duration_seconds
        && !(INSTANT_REPLAY_MIN_DURATION_SECS..=INSTANT_REPLAY_MAX_DURATION_SECS).contains(&seconds)
    {
        return Err("bufferDurationSeconds must be between 15 and 1200");
    }
    if let Some(mb) = max_ram_mb
        && !(INSTANT_REPLAY_MIN_RAM_MB..=INSTANT_REPLAY_MAX_RAM_MB).contains(&mb)
    {
        return Err("maxRamMb must be between 128 and 8192");
    }
    if let Some(mode) = hud_mode
        && !matches!(mode, "pill-and-toast" | "toast-only" | "sound-only" | "off")
    {
        return Err("hudMode must be pill-and-toast, toast-only, sound-only, or off");
    }
    if let Some(corner) = hud_corner
        && !matches!(
            corner,
            "top-left" | "top-right" | "bottom-left" | "bottom-right"
        )
    {
        return Err("hudCorner must be top-left, top-right, bottom-left, or bottom-right");
    }
    if let Some(color) = accent_color
        && !is_valid_six_digit_hex(color)
    {
        return Err("accentColor must be a six-digit hex color");
    }
    Ok(())
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstantReplayStartRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excluded_pids: Option<Vec<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_level: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_audio: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_cursor: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffer_duration_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ram_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_spill_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud_corner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dark: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
}

impl InstantReplayStartRequest {
    pub fn validate(&self) -> Result<(), &'static str> {
        if let Some(frame_rate) = self.frame_rate
            && !(1..=240).contains(&frame_rate)
        {
            return Err("frameRate must be between 1 and 240");
        }
        if let Some(codec) = self.codec.as_deref()
            && !matches!(codec, "auto" | "h264" | "hevc" | "av1")
        {
            return Err("codec must be auto, h264, hevc, or av1");
        }
        if let Some(container) = self.container.as_deref()
            && !matches!(container, "mp4" | "mkv" | "mov")
        {
            return Err("container must be mp4, mkv, or mov");
        }
        if let Some(bitrate_kbps) = self.bitrate_kbps
            && !(500..=200_000).contains(&bitrate_kbps)
        {
            return Err("bitrateKbps must be between 500 and 200000");
        }
        if let Some(quality_level) = self.quality_level
            && quality_level > 51
        {
            return Err("qualityLevel must be between 0 and 51");
        }
        if let Some(mode) = self.capture_mode.as_deref()
            && !matches!(mode, "display" | "active-window")
        {
            return Err("captureMode must be display or active-window");
        }
        if let Some(preset) = self.quality_preset.as_deref()
            && !matches!(preset, "low" | "medium" | "high")
        {
            return Err("qualityPreset must be low, medium, or high");
        }
        match (self.output_width, self.output_height) {
            (Some(_), None) | (None, Some(_)) => {
                return Err("outputWidth and outputHeight must be provided together");
            }
            (Some(0), _) | (_, Some(0)) => {
                return Err("outputWidth and outputHeight must be positive");
            }
            (Some(_), Some(_)) | (None, None) => {}
        }
        validate_replay_buffer_and_hud(
            self.buffer_duration_seconds,
            self.max_ram_mb,
            self.hud_mode.as_deref(),
            self.hud_corner.as_deref(),
            self.accent_color.as_deref(),
        )
    }

    pub fn resolved_buffer_duration_seconds(&self) -> u32 {
        normalize_replay_duration_seconds(
            self.buffer_duration_seconds
                .unwrap_or(INSTANT_REPLAY_DEFAULT_DURATION_SECS),
        )
    }

    pub fn resolved_max_ram_mb(&self) -> u32 {
        normalize_replay_max_ram_mb(self.max_ram_mb.unwrap_or(INSTANT_REPLAY_DEFAULT_RAM_MB))
    }

    pub fn resolved_hud_mode(&self) -> &'static str {
        self.hud_mode
            .as_deref()
            .map_or("pill-and-toast", normalize_replay_hud_mode)
    }

    pub fn resolved_hud_corner(&self) -> &'static str {
        self.hud_corner
            .as_deref()
            .map_or("top-right", normalize_replay_hud_corner)
    }

    pub fn resolved_capture_mode(&self) -> &'static str {
        self.capture_mode.as_deref().map_or(
            INSTANT_REPLAY_DEFAULT_CAPTURE_MODE,
            normalize_replay_capture_mode,
        )
    }

    pub fn resolved_frame_rate(&self) -> u32 {
        self.frame_rate
            .unwrap_or(default_frame_rate())
            .clamp(1, 240)
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstantReplaySaveRequest {
    pub output_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<u32>,
}

impl InstantReplaySaveRequest {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.output_path.trim().is_empty() {
            return Err("outputPath must not be empty");
        }
        if let Some(seconds) = self.duration_seconds
            && !(1..=INSTANT_REPLAY_MAX_DURATION_SECS).contains(&seconds)
        {
            return Err("durationSeconds must be between 1 and 1200");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstantReplayConfigureRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffer_duration_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ram_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_spill_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud_corner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dark: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_audio: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_enabled: Option<bool>,
    #[serde(default)]
    pub mic_device_id: Option<String>,
    #[serde(default)]
    pub mic_device_name: Option<String>,
}

impl InstantReplayConfigureRequest {
    pub fn validate(&self) -> Result<(), &'static str> {
        validate_replay_buffer_and_hud(
            self.buffer_duration_seconds,
            self.max_ram_mb,
            self.hud_mode.as_deref(),
            self.hud_corner.as_deref(),
            self.accent_color.as_deref(),
        )
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstantReplayHudRequest {
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud_corner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_flash: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dark: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
}

impl InstantReplayHudRequest {
    pub fn validate(&self) -> Result<(), &'static str> {
        validate_replay_buffer_and_hud(
            None,
            None,
            self.hud_mode.as_deref(),
            self.hud_corner.as_deref(),
            self.accent_color.as_deref(),
        )
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InstantReplayStatus {
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub buffered_seconds: f64,
    #[serde(default)]
    pub target_duration_seconds: u32,
    #[serde(default)]
    pub ram_bytes: u64,
    #[serde(default)]
    pub disk_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default)]
    pub hardware: bool,
    #[serde(default)]
    pub saving: bool,
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstantReplaySaveResult {
    pub output_path: String,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub bytes_written: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn native_scroll_start_failures_use_shared_stop_events() {
        assert_eq!(
            scroll_capture_start_error_payload("NO_OVERLAP", "Could not align", 3),
            Some(serde_json::json!({
                "reason": "no-overlap",
                "message": "Could not align",
                "frameCount": 3,
            }))
        );
        assert_eq!(
            scroll_capture_start_error_payload("CAPTURE_FAILED", "Capture failed", 2),
            Some(serde_json::json!({
                "reason": "capture-error",
                "message": "Capture failed",
                "frameCount": 2,
            }))
        );
        assert_eq!(
            scroll_capture_start_error_payload("INPUT_ERROR", "Could not move pointer", 2),
            Some(serde_json::json!({
                "reason": "input-error",
                "message": "Could not move pointer",
                "frameCount": 2,
            }))
        );
        assert_eq!(
            scroll_capture_start_error_payload("UI_ERROR", "Timer failed", 1),
            Some(serde_json::json!({
                "reason": "input-error",
                "message": "Timer failed",
                "frameCount": 1,
            }))
        );
        assert_eq!(
            scroll_capture_start_error_payload("SCROLL_ENDED", "At end of content", 4),
            None
        );
    }

    fn shared_methods(module: &str) -> Vec<String> {
        let contract: Value =
            serde_json::from_str(include_str!("../../../types/daemon-contract.json"))
                .expect("daemon contract");
        contract["modules"][module]["shared"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn screenshot_methods_round_trip() {
        for method in ScreenshotMethod::ALL {
            assert_eq!(ScreenshotMethod::parse(method.id()), Some(method));
        }

        let contract: Value =
            serde_json::from_str(include_str!("../../../types/daemon-contract.json"))
                .expect("daemon contract");
        let screenshot = &contract["modules"]["screenshot"];
        let shared: Vec<&str> = screenshot["shared"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            ScreenshotMethod::ALL.map(ScreenshotMethod::id).as_slice(),
            shared.as_slice()
        );

        let linux: Vec<&str> = screenshot["linux"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            ScreenshotLinuxMethod::ALL
                .map(ScreenshotLinuxMethod::id)
                .as_slice(),
            linux.as_slice()
        );
    }

    #[test]
    fn freeze_screen_methods_match_the_neutral_contract() {
        let contract: Value =
            serde_json::from_str(include_str!("../../../types/daemon-contract.json"))
                .expect("daemon contract");
        let expected: Vec<&str> = contract["modules"][FREEZE_SCREEN_MODULE]["shared"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();

        assert_eq!(
            FreezeScreenMethod::ALL
                .map(FreezeScreenMethod::id)
                .as_slice(),
            expected.as_slice()
        );
    }

    #[test]
    fn window_selector_methods_match_the_neutral_contract() {
        let contract: Value =
            serde_json::from_str(include_str!("../../../types/daemon-contract.json"))
                .expect("daemon contract");
        let expected: Vec<&str> = contract["modules"]["window-selector"]["shared"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();

        assert_eq!(
            WindowSelectorMethod::parse("list"),
            Some(WindowSelectorMethod::List)
        );
        assert_eq!(
            WindowSelectorMethod::ALL
                .map(WindowSelectorMethod::id)
                .as_slice(),
            expected.as_slice()
        );
    }

    #[test]
    fn qrcode_methods_match_the_neutral_contract() {
        let contract: Value =
            serde_json::from_str(include_str!("../../../types/daemon-contract.json"))
                .expect("daemon contract");
        let expected: Vec<&str> = contract["modules"][QRCODE_MODULE]["shared"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();

        assert_eq!(QrCodeMethod::parse("detect"), Some(QrCodeMethod::Detect));
        assert_eq!(
            QrCodeMethod::ALL.map(QrCodeMethod::id).as_slice(),
            expected.as_slice()
        );
    }

    #[test]
    fn print_methods_match_the_neutral_contract() {
        let contract: Value =
            serde_json::from_str(include_str!("../../../types/daemon-contract.json"))
                .expect("daemon contract");
        let expected: Vec<&str> = contract["modules"][PRINT_MODULE]["shared"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();

        assert_eq!(
            PrintMethod::ALL.map(PrintMethod::id).as_slice(),
            expected.as_slice()
        );
        assert_eq!(
            serde_json::to_value(PrintImageRequest {
                image_base64: "image-data".into(),
            })
            .expect("serialize print request"),
            serde_json::json!({ "imageBase64": "image-data" })
        );
    }

    #[test]
    fn desktop_and_media_methods_match_the_neutral_contract() {
        assert_eq!(
            CameraPreviewMethod::ALL
                .map(CameraPreviewMethod::id)
                .as_slice(),
            shared_methods(CAMERA_PREVIEW_MODULE)
        );
        assert_eq!(
            DesktopHelperMethod::ALL
                .map(DesktopHelperMethod::id)
                .as_slice(),
            shared_methods(DESKTOP_HELPER_MODULE)
        );
        assert_eq!(
            DesktopWallpaperMethod::ALL
                .map(DesktopWallpaperMethod::id)
                .as_slice(),
            shared_methods(DESKTOP_WALLPAPER_MODULE)
        );
        assert_eq!(
            MediaDevicesMethod::ALL
                .map(MediaDevicesMethod::id)
                .as_slice(),
            shared_methods(MEDIA_DEVICES_MODULE)
        );
        assert_eq!(
            RecordingControlMethod::ALL
                .map(RecordingControlMethod::id)
                .as_slice(),
            shared_methods(RECORDING_CONTROL_MODULE)
        );
    }

    #[test]
    fn desktop_and_media_records_use_the_native_wire_shape() {
        let camera = serde_json::to_value(CameraPreviewRequest {
            device_id: Some("camera-id".into()),
            device_name: Some("Camera".into()),
            flipped: Some(true),
            ..CameraPreviewRequest::default()
        })
        .expect("camera request");
        assert_eq!(
            camera,
            serde_json::json!({
                "deviceId": "camera-id",
                "deviceName": "Camera",
                "flipped": true
            })
        );
        assert!(camera.get("selectedDeviceId").is_none());
        assert_eq!(
            serde_json::to_value(ContentProtectionRequest { enabled: true })
                .expect("content protection request"),
            serde_json::json!({ "enabled": true })
        );

        assert_eq!(
            serde_json::to_value(MediaDeviceListRequest {
                kinds: vec![MediaDeviceKind::Microphone, MediaDeviceKind::Camera],
            })
            .expect("device list request"),
            serde_json::json!({ "kinds": ["microphone", "camera"] })
        );
        assert_eq!(
            serde_json::to_value(DesktopWallpaperResult::Path("wallpaper.png".into()))
                .expect("wallpaper result"),
            serde_json::json!({ "type": "path", "value": "wallpaper.png" })
        );
    }

    #[test]
    fn camera_update_distinguishes_missing_from_null_devices() {
        let missing: CameraPreviewUpdateRequest =
            serde_json::from_value(serde_json::json!({ "flipped": true }))
                .expect("missing device update");
        let cleared: CameraPreviewUpdateRequest = serde_json::from_value(serde_json::json!({
            "deviceId": null,
            "deviceName": null
        }))
        .expect("cleared device update");

        assert_eq!(missing.device_id, UpdateField::Missing);
        assert_eq!(cleared.device_id, UpdateField::Value(None));
        assert_eq!(cleared.device_name, UpdateField::Value(None));
        assert_eq!(
            serde_json::to_value(cleared).expect("serialize cleared update"),
            serde_json::json!({ "deviceId": null, "deviceName": null })
        );
    }

    #[test]
    fn recorder_and_analysis_methods_match_the_neutral_contract() {
        assert_eq!(
            OcrMethod::ALL.map(OcrMethod::id).as_slice(),
            shared_methods(OCR_MODULE)
        );
        assert_eq!(
            RecordingOverlayMethod::ALL
                .map(RecordingOverlayMethod::id)
                .as_slice(),
            shared_methods(RECORDING_OVERLAY_MODULE)
        );
        assert_eq!(
            ScreenRecorderMethod::ALL
                .map(ScreenRecorderMethod::id)
                .as_slice(),
            shared_methods(SCREEN_RECORDER_MODULE)
        );
    }

    #[test]
    fn recorder_and_analysis_records_use_the_native_wire_shape() {
        assert_eq!(
            serde_json::to_value(OcrRecognizeRequest {
                image_path: "capture.png".into(),
                languages: Vec::new(),
            })
            .expect("ocr request"),
            serde_json::json!({ "imagePath": "capture.png" })
        );
        assert_eq!(
            serde_json::to_value(OcrRecognizeRequest {
                image_path: "capture.png".into(),
                languages: vec!["rus".into(), "eng".into()],
            })
            .expect("ocr request with languages"),
            serde_json::json!({ "imagePath": "capture.png", "languages": ["rus", "eng"] })
        );
        assert_eq!(
            serde_json::from_value::<OcrRecognizeRequest>(
                serde_json::json!({ "imagePath": "capture.png" })
            )
            .expect("ocr request without languages")
            .languages,
            Vec::<String>::new()
        );
        assert_eq!(
            serde_json::to_value(RecordingOverlayShowWindowRequest {
                window_id: 42,
                color: Some("#8892ef".into()),
                below_window_id: Some(84),
            })
            .expect("recording overlay request"),
            serde_json::json!({
                "windowId": 42,
                "color": "#8892ef",
                "belowWindowId": 84,
            })
        );
        let start = ScreenRecorderStartRequest {
            x: Some(10),
            y: Some(20),
            width: Some(800),
            height: Some(600),
            display_id: Some(73),
            window_id: None,
            excluded_window_ids: vec![91, 92],
            include_audio: true,
            mic_enabled: false,
            mic_device_id: None,
            mic_device_name: None,
            camera_enabled: true,
            camera_device_id: Some("camera-id".into()),
            camera_device_name: None,
            keyboard_enabled: false,
            frame_rate: 60,
            output_path: "recording.mp4".into(),
            ios_device_id: None,
            ios_device_name: None,
            ..ScreenRecorderStartRequest::default()
        };
        assert_eq!(
            serde_json::to_value(start).expect("screen recorder request"),
            serde_json::json!({
                "x": 10,
                "y": 20,
                "width": 800,
                "height": 600,
                "displayId": 73,
                "excludedWindowIds": [91, 92],
                "includeAudio": true,
                "micEnabled": false,
                "cameraEnabled": true,
                "cameraDeviceId": "camera-id",
                "keyboardEnabled": false,
                "frameRate": 60,
                "outputPath": "recording.mp4",
            })
        );
        let defaults: ScreenRecorderStartRequest =
            serde_json::from_value(serde_json::json!({ "outputPath": "recording.mp4" }))
                .expect("screen recorder defaults");
        assert!(defaults.include_audio);
        assert_eq!(defaults.frame_rate, 60);
        assert_eq!(defaults.x, None);
        assert_eq!(defaults.validate(), Ok(()));

        let mut partial = defaults.clone();
        partial.x = Some(10);
        assert_eq!(
            partial.validate(),
            Err("x, y, width, and height must be provided together")
        );

        let mut invalid_size = defaults;
        invalid_size.x = Some(10);
        invalid_size.y = Some(20);
        invalid_size.width = Some(0);
        invalid_size.height = Some(600);
        assert_eq!(
            invalid_size.validate(),
            Err("width and height must be positive")
        );

        let mut invalid_frame_rate = invalid_size;
        invalid_frame_rate.width = Some(800);
        invalid_frame_rate.frame_rate = 0;
        assert_eq!(
            invalid_frame_rate.validate(),
            Err("frameRate must be between 1 and 240")
        );

        for malformed in [
            serde_json::json!({ "outputPath": "recording.mp4", "x": "10" }),
            serde_json::json!({ "outputPath": "recording.mp4", "frameRate": 60.5 }),
            serde_json::json!({ "outputPath": "recording.mp4", "includeAudio": "false" }),
        ] {
            assert!(serde_json::from_value::<ScreenRecorderStartRequest>(malformed).is_err());
        }
        assert!(
            serde_json::from_value::<ScreenRecorderMicrophoneRequest>(serde_json::json!({
                "enabled": true,
                "deviceId": 42
            }))
            .is_err()
        );
        invalid_frame_rate.frame_rate = 241;
        assert_eq!(
            invalid_frame_rate.validate(),
            Err("frameRate must be between 1 and 240")
        );
    }

    #[test]
    fn scroll_capture_matches_the_neutral_contract() {
        assert_eq!(
            ScrollCaptureMethod::ALL
                .map(ScrollCaptureMethod::id)
                .as_slice(),
            shared_methods(SCROLL_CAPTURE_MODULE)
        );
        let request = ScrollCaptureStartRequest {
            capture: crate::geometry::DisplayCaptureContext::new(
                crate::geometry::CaptureRect {
                    x: 10,
                    y: 20,
                    width: 300,
                    height: 400,
                },
                2.0,
                crate::geometry::DisplayOrigin { x: 1_920, y: 0 },
                Some(42),
            ),
            auto_scroll_speed: ScrollSpeed::Fast,
            max_height: 20_000,
            native_controls: Some(true),
            boundary_only: None,
        };
        assert_eq!(request.normalized_max_height(), 20_000);
        assert_eq!(
            serde_json::to_value(request).expect("scroll start request"),
            serde_json::json!({
                "x": 10,
                "y": 20,
                "width": 300,
                "height": 400,
                "scaleFactor": 2.0,
                "autoScrollSpeed": "fast",
                "maxHeight": 20_000,
                "displayOriginX": 1_920,
                "displayOriginY": 0,
                "displayId": 42,
                "nativeControls": true
            })
        );
        let defaults: ScrollCaptureStartRequest = serde_json::from_value(serde_json::json!({
            "x": 10,
            "y": 20,
            "width": 300,
            "height": 400
        }))
        .expect("scroll defaults");
        assert_eq!(defaults.capture.scale_factor, 1.0);
        assert_eq!(defaults.auto_scroll_speed, ScrollSpeed::Medium);
        assert_eq!(defaults.max_height, 20_000);
        assert_eq!(defaults.native_controls, None);
        assert_eq!(defaults.boundary_only, None);
    }

    #[test]
    fn timer_control_matches_the_neutral_contract() {
        let contract: Value =
            serde_json::from_str(include_str!("../../../types/daemon-contract.json"))
                .expect("daemon contract");
        let expected: Vec<&str> = contract["modules"][TIMER_CONTROL_MODULE]["shared"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();

        assert_eq!(
            TimerControlMethod::ALL
                .map(TimerControlMethod::id)
                .as_slice(),
            expected.as_slice()
        );

        let request = TimerShowRequest {
            x: 10,
            y: 20,
            duration: 5,
            color: "#112233".into(),
            foreground_color: "#ffffff".into(),
        };
        assert_eq!(
            serde_json::to_value(request).expect("serialize timer request"),
            serde_json::json!({
                "x": 10,
                "y": 20,
                "duration": 5,
                "color": "#112233",
                "foregroundColor": "#ffffff"
            })
        );
        assert_eq!(
            contract["geometry"]["timerControl"],
            serde_json::json!({ "width": 140, "height": 52, "topMargin": 20 })
        );
        let negative_duration = serde_json::from_value::<TimerShowRequest>(serde_json::json!({
            "x": 10,
            "y": 20,
            "duration": -5,
            "color": "#112233",
            "foregroundColor": "#ffffff"
        }))
        .expect("negative timer duration");
        assert_eq!(negative_duration.duration, -5);
        assert_eq!(negative_duration.normalized_duration(), 1);
    }

    #[test]
    fn timer_colors_share_the_native_hex_contract() {
        let request = |color: &str, foreground_color: &str| TimerShowRequest {
            x: 0,
            y: 0,
            duration: 5,
            color: color.into(),
            foreground_color: foreground_color.into(),
        };

        assert_eq!(
            request("8892ef", "#FFFFFF").normalized_theme_colors(),
            Ok(("#8892ef".into(), "#FFFFFF".into()))
        );
        for color in ["red", "rgb(1,2,3)", "#12345", "##1234567"] {
            assert!(request(color, "#ffffff").normalized_theme_colors().is_err());
        }
    }

    #[test]
    fn normalize_ocr_box_clamps_edges_and_rejects_empty_or_zero_inputs() {
        let centered =
            normalize_ocr_box(25.0, 50.0, 50.0, 25.0, 100, 100, " Hi ".into(), Some(0.95))
                .expect("centered box");
        assert_eq!(centered.text, "Hi");
        assert!((centered.x - 0.25).abs() < 1e-12);
        assert!((centered.y - 0.5).abs() < 1e-12);
        assert!((centered.width - 0.5).abs() < 1e-12);
        assert!((centered.height - 0.25).abs() < 1e-12);
        assert_eq!(centered.confidence, Some(0.95));

        let clipped =
            normalize_ocr_box(-10.0, 90.0, 150.0, 30.0, 100, 100, "Edge".into(), Some(1.4))
                .expect("clipped box");
        assert_eq!(clipped.text, "Edge");
        assert!((clipped.x - 0.0).abs() < 1e-12);
        assert!((clipped.y - 0.9).abs() < 1e-12);
        assert!((clipped.width - 1.0).abs() < 1e-12);
        assert!((clipped.height - 0.1).abs() < 1e-12);
        assert_eq!(clipped.confidence, Some(1.0));
        assert_eq!(
            normalize_ocr_box(0.0, 0.0, 10.0, 10.0, 0, 100, "Zero".into(), None),
            None
        );
        assert_eq!(
            normalize_ocr_box(0.0, 0.0, 10.0, 10.0, 100, 100, "   ".into(), None),
            None
        );
    }

    #[test]
    fn screen_recorder_start_request_validates_direct_and_codec_fields() {
        assert_eq!(
            ScreenRecorderMethod::parse("capabilities"),
            Some(ScreenRecorderMethod::Capabilities)
        );
        assert_eq!(ScreenRecorderMethod::Capabilities.id(), "capabilities");

        let full = ScreenRecorderStartRequest {
            output_path: "direct.mp4".into(),
            mode: Some("direct".into()),
            container: Some("mp4".into()),
            codec: Some("hevc".into()),
            rate_control: Some("vbr".into()),
            bitrate_kbps: Some(15_000),
            quality_level: Some(23),
            output_width: Some(1920),
            output_height: Some(1080),
            mux_audio: Some(true),
            capture_cursor: Some(true),
            track_cursor: Some(false),
            fragmented: Some(true),
            ..ScreenRecorderStartRequest::default()
        };
        assert_eq!(full.validate(), Ok(()));
        let wire = serde_json::to_value(&full).expect("serialize full request");
        assert_eq!(wire["mode"], "direct");
        assert_eq!(wire["container"], "mp4");
        assert_eq!(wire["codec"], "hevc");
        assert_eq!(wire["rateControl"], "vbr");
        assert_eq!(wire["bitrateKbps"], 15_000);
        assert_eq!(wire["qualityLevel"], 23);
        assert_eq!(wire["outputWidth"], 1920);
        assert_eq!(wire["outputHeight"], 1080);
        assert_eq!(wire["muxAudio"], true);
        assert_eq!(wire["captureCursor"], true);
        assert_eq!(wire["trackCursor"], false);
        assert_eq!(wire["fragmented"], true);
        let round_tripped: ScreenRecorderStartRequest =
            serde_json::from_value(wire).expect("deserialize full request");
        assert_eq!(round_tripped, full);

        let mut bad_mode = full.clone();
        bad_mode.mode = Some("fast".into());
        assert_eq!(bad_mode.validate(), Err("mode must be direct or studio"));

        let mut bad_container = full.clone();
        bad_container.container = Some("avi".into());
        assert_eq!(
            bad_container.validate(),
            Err("container must be mp4, mkv, or mov")
        );

        let mut bad_codec = full.clone();
        bad_codec.codec = Some("vp9".into());
        assert_eq!(
            bad_codec.validate(),
            Err("codec must be auto, h264, hevc, av1, or prores")
        );

        let mut bad_rc = full.clone();
        bad_rc.rate_control = Some("abr".into());
        assert_eq!(
            bad_rc.validate(),
            Err("rateControl must be vbr, cbr, or cq")
        );

        let mut low_bitrate = full.clone();
        low_bitrate.bitrate_kbps = Some(499);
        assert_eq!(
            low_bitrate.validate(),
            Err("bitrateKbps must be between 500 and 200000")
        );

        let mut high_bitrate = full.clone();
        high_bitrate.bitrate_kbps = Some(200_001);
        assert_eq!(
            high_bitrate.validate(),
            Err("bitrateKbps must be between 500 and 200000")
        );

        let mut high_quality = full.clone();
        high_quality.quality_level = Some(52);
        assert_eq!(
            high_quality.validate(),
            Err("qualityLevel must be between 0 and 51")
        );

        let mut width_only = full.clone();
        width_only.output_height = None;
        assert_eq!(
            width_only.validate(),
            Err("outputWidth and outputHeight must be provided together")
        );

        let mut height_only = full.clone();
        height_only.output_width = None;
        assert_eq!(
            height_only.validate(),
            Err("outputWidth and outputHeight must be provided together")
        );

        let mut zero_output = full;
        zero_output.output_width = Some(0);
        assert_eq!(
            zero_output.validate(),
            Err("outputWidth and outputHeight must be positive")
        );

        assert!(
            serde_json::from_value::<ScreenRecorderStartRequest>(serde_json::json!({})).is_err()
        );
    }

    #[test]
    fn screen_recorder_capabilities_round_trip_camel_case() {
        let capabilities = ScreenRecorderCapabilities {
            encoders: vec![EncoderCapability {
                codec: "hevc".into(),
                backend: "nvenc".into(),
                hardware: true,
                can_decode_locally: true,
                max_width: Some(4096),
                max_height: Some(2160),
                max_fps: Some(120),
            }],
            supports_muxed_audio: true,
            supports_output_scaling: true,
            supports_cursor_capture: true,
            supports_fragmented_mp4: true,
            supports_mkv: true,
        };
        let encoded = serde_json::to_value(&capabilities).expect("serialize capabilities");
        assert_eq!(
            encoded,
            serde_json::json!({
                "encoders": [
                    {
                        "codec": "hevc",
                        "backend": "nvenc",
                        "hardware": true,
                        "canDecodeLocally": true,
                        "maxWidth": 4096,
                        "maxHeight": 2160,
                        "maxFps": 120
                    }
                ],
                "supportsMuxedAudio": true,
                "supportsOutputScaling": true,
                "supportsCursorCapture": true,
                "supportsFragmentedMp4": true,
                "supportsMkv": true
            })
        );
        let decoded: ScreenRecorderCapabilities =
            serde_json::from_value(encoded).expect("deserialize capabilities");
        assert_eq!(decoded, capabilities);

        let minimal: EncoderCapability = serde_json::from_value(serde_json::json!({
            "codec": "h264",
            "backend": "libx264",
            "hardware": false
        }))
        .expect("minimal encoder capability");
        assert!(!minimal.can_decode_locally);
        assert_eq!(minimal.max_width, None);
        assert_eq!(minimal.max_height, None);
        assert_eq!(minimal.max_fps, None);
    }

    #[test]
    fn resolve_scaled_dimensions_preserves_aspect_never_upscales_and_rounds_even() {
        assert_eq!(
            resolve_scaled_dimensions(3840, 2160, Some(1920), Some(1080)),
            (1920, 1080)
        );
        assert_eq!(
            resolve_scaled_dimensions(2560, 1600, Some(1920), Some(1080)),
            (1728, 1080)
        );
        assert_eq!(
            resolve_scaled_dimensions(3440, 1440, Some(1920), Some(1080)),
            (1920, 804)
        );
        assert_eq!(
            resolve_scaled_dimensions(1280, 720, Some(1920), Some(1080)),
            (1280, 720)
        );
        assert_eq!(
            resolve_scaled_dimensions(1920, 1080, None, None),
            (1920, 1080)
        );
        assert_eq!(
            resolve_scaled_dimensions(1920, 1080, Some(1280), None),
            (1280, 720)
        );
        assert_eq!(
            resolve_scaled_dimensions(1001, 501, None, None),
            (1000, 500)
        );
        assert_eq!(resolve_scaled_dimensions(1, 1, None, None), (2, 2));
        assert_eq!(
            resolve_scaled_dimensions(0, 1080, Some(1920), Some(1080)),
            (2, 2)
        );
        let (w, h) = resolve_scaled_dimensions(1080, 1920, Some(1920), Some(1080));
        assert_eq!(w % 2, 0);
        assert_eq!(h % 2, 0);
        assert_eq!((w, h), (608, 1080));
    }

    #[test]
    fn resolution_bounds_maps_named_presets() {
        assert_eq!(resolution_bounds("2160p"), Some((3840, 2160)));
        assert_eq!(resolution_bounds("1440p"), Some((2560, 1440)));
        assert_eq!(resolution_bounds("1080p"), Some((1920, 1080)));
        assert_eq!(resolution_bounds("720p"), Some((1280, 720)));
        assert_eq!(resolution_bounds("native"), None);
        assert_eq!(resolution_bounds("unknown"), None);
    }

    #[test]
    fn recording_bitrate_scales_with_preset_codec_and_clamps() {
        let low = recording_bitrate_kbps(1920, 1080, 60, "low", "h264");
        let medium = recording_bitrate_kbps(1920, 1080, 60, "medium", "h264");
        let high = recording_bitrate_kbps(1920, 1080, 60, "high", "h264");
        assert!(low < medium && medium < high);
        assert!((11_500..=12_500).contains(&medium));

        let uhd = recording_bitrate_kbps(3840, 2160, 60, "medium", "h264");
        assert!((35_000..=42_000).contains(&uhd));

        let hevc = recording_bitrate_kbps(1920, 1080, 60, "medium", "hevc");
        let av1 = recording_bitrate_kbps(1920, 1080, 60, "medium", "av1");
        assert!(av1 < hevc && hevc < medium);
        assert!(((hevc as f64 / medium as f64) - 0.70).abs() < 0.02);
        assert!(((av1 as f64 / medium as f64) - 0.58).abs() < 0.02);

        assert_eq!(recording_bitrate_kbps(160, 90, 15, "low", "av1"), 2_000);
        assert_eq!(
            recording_bitrate_kbps(7680, 4320, 120, "high", "h264"),
            100_000
        );
    }

    #[test]
    fn instant_replay_methods_and_events_match_the_neutral_contract() {
        assert_eq!(
            InstantReplayMethod::ALL
                .map(InstantReplayMethod::id)
                .as_slice(),
            shared_methods(INSTANT_REPLAY_MODULE)
        );
        for method in InstantReplayMethod::ALL {
            assert_eq!(InstantReplayMethod::parse(method.id()), Some(method));
        }

        let contract: Value =
            serde_json::from_str(include_str!("../../../types/daemon-contract.json"))
                .expect("daemon contract");
        let events: Vec<&str> = contract["modules"][INSTANT_REPLAY_MODULE]["events"]["shared"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            events,
            vec![
                INSTANT_REPLAY_SAVED_EVENT,
                INSTANT_REPLAY_ERROR_EVENT,
                INSTANT_REPLAY_STATE_EVENT,
            ]
        );
    }

    #[test]
    fn instant_replay_records_validate_and_round_trip_camel_case() {
        let defaults: InstantReplayStartRequest =
            serde_json::from_value(serde_json::json!({})).expect("empty start request");
        assert_eq!(defaults.validate(), Ok(()));
        assert_eq!(defaults.resolved_buffer_duration_seconds(), 30);
        assert_eq!(defaults.resolved_max_ram_mb(), 1024);
        assert_eq!(defaults.resolved_hud_mode(), "pill-and-toast");
        assert_eq!(defaults.resolved_hud_corner(), "top-right");
        assert_eq!(defaults.resolved_capture_mode(), "display");
        assert_eq!(defaults.resolved_frame_rate(), 60);

        let full = InstantReplayStartRequest {
            display_id: Some(2),
            capture_mode: Some("active-window".into()),
            excluded_pids: Some(vec![1234, 5678]),
            frame_rate: Some(120),
            codec: Some("hevc".into()),
            container: Some("mp4".into()),
            bitrate_kbps: Some(18_000),
            quality_level: Some(20),
            quality_preset: Some("medium".into()),
            output_width: Some(1920),
            output_height: Some(1080),
            include_audio: Some(true),
            mic_enabled: Some(true),
            mic_device_id: Some("mic-1".into()),
            mic_device_name: Some("USB Mic".into()),
            capture_cursor: Some(true),
            buffer_duration_seconds: Some(120),
            max_ram_mb: Some(2048),
            disk_spill_enabled: Some(true),
            hud_mode: Some("toast-only".into()),
            hud_corner: Some("bottom-left".into()),
            dark: Some(true),
            accent_color: Some("#8892ef".into()),
        };
        assert_eq!(full.validate(), Ok(()));
        assert_eq!(full.resolved_buffer_duration_seconds(), 120);
        assert_eq!(full.resolved_max_ram_mb(), 2048);
        assert_eq!(full.resolved_hud_mode(), "toast-only");
        assert_eq!(full.resolved_hud_corner(), "bottom-left");
        assert_eq!(full.resolved_frame_rate(), 120);

        let encoded = serde_json::to_value(&full).expect("serialize replay start");
        assert_eq!(encoded["displayId"], 2);
        assert_eq!(encoded["bufferDurationSeconds"], 120);
        assert_eq!(encoded["maxRamMb"], 2048);
        assert_eq!(encoded["diskSpillEnabled"], true);
        assert_eq!(encoded["hudMode"], "toast-only");
        assert_eq!(encoded["hudCorner"], "bottom-left");
        assert_eq!(encoded["accentColor"], "#8892ef");
        assert_eq!(
            serde_json::from_value::<InstantReplayStartRequest>(encoded)
                .expect("deserialize replay start"),
            full
        );

        let mut bad_width_only = full.clone();
        bad_width_only.output_height = None;
        assert_eq!(
            bad_width_only.validate(),
            Err("outputWidth and outputHeight must be provided together")
        );

        let mut bad_zero_height = full.clone();
        bad_zero_height.output_height = Some(0);
        assert_eq!(
            bad_zero_height.validate(),
            Err("outputWidth and outputHeight must be positive")
        );

        let mut bad_duration = full.clone();
        bad_duration.buffer_duration_seconds = Some(14);
        assert_eq!(
            bad_duration.validate(),
            Err("bufferDurationSeconds must be between 15 and 1200")
        );
        assert_eq!(bad_duration.resolved_buffer_duration_seconds(), 15);

        let mut bad_ram = full.clone();
        bad_ram.max_ram_mb = Some(9000);
        assert_eq!(
            bad_ram.validate(),
            Err("maxRamMb must be between 128 and 8192")
        );
        assert_eq!(bad_ram.resolved_max_ram_mb(), 8192);

        let mut bad_hud = full.clone();
        bad_hud.hud_mode = Some("banner".into());
        assert_eq!(
            bad_hud.validate(),
            Err("hudMode must be pill-and-toast, toast-only, sound-only, or off")
        );
        assert_eq!(bad_hud.resolved_hud_mode(), "pill-and-toast");

        let mut bad_corner = full.clone();
        bad_corner.hud_corner = Some("center".into());
        assert_eq!(
            bad_corner.validate(),
            Err("hudCorner must be top-left, top-right, bottom-left, or bottom-right")
        );
        assert_eq!(bad_corner.resolved_hud_corner(), "top-right");

        let mut bad_color = full;
        bad_color.accent_color = Some("##112233".into());
        assert_eq!(
            bad_color.validate(),
            Err("accentColor must be a six-digit hex color")
        );

        let save = InstantReplaySaveRequest {
            output_path: "/tmp/clip.mp4".into(),
            duration_seconds: Some(30),
        };
        assert_eq!(save.validate(), Ok(()));
        assert_eq!(
            serde_json::to_value(&save).expect("serialize save"),
            serde_json::json!({ "outputPath": "/tmp/clip.mp4", "durationSeconds": 30 })
        );
        assert_eq!(
            InstantReplaySaveRequest {
                output_path: "   ".into(),
                duration_seconds: None,
            }
            .validate(),
            Err("outputPath must not be empty")
        );
        assert_eq!(
            InstantReplaySaveRequest {
                output_path: "/tmp/clip.mp4".into(),
                duration_seconds: Some(0),
            }
            .validate(),
            Err("durationSeconds must be between 1 and 1200")
        );

        let configure = InstantReplayConfigureRequest {
            buffer_duration_seconds: Some(60),
            max_ram_mb: Some(512),
            disk_spill_enabled: Some(true),
            hud_mode: Some("sound-only".into()),
            hud_corner: Some("bottom-right".into()),
            dark: Some(false),
            accent_color: Some("aabbcc".into()),
            include_audio: Some(true),
            mic_enabled: Some(false),
            mic_device_id: Some("mic-2".into()),
            mic_device_name: Some("Desk Mic".into()),
        };
        assert_eq!(configure.validate(), Ok(()));
        let configure_wire = serde_json::to_value(&configure).expect("serialize configure");
        assert_eq!(
            serde_json::from_value::<InstantReplayConfigureRequest>(configure_wire)
                .expect("deserialize configure"),
            configure
        );
        let system_default_mic = serde_json::to_value(InstantReplayConfigureRequest {
            mic_enabled: Some(true),
            ..InstantReplayConfigureRequest::default()
        })
        .expect("serialize system default microphone");
        assert_eq!(
            system_default_mic,
            serde_json::json!({
                "micEnabled": true,
                "micDeviceId": null,
                "micDeviceName": null
            })
        );

        let hud = InstantReplayHudRequest {
            visible: true,
            hud_mode: Some("off".into()),
            hud_corner: Some("top-left".into()),
            label: Some("Saved 30s".into()),
            saved_flash: Some(true),
            dark: Some(true),
            accent_color: Some("#00ffaa".into()),
        };
        assert_eq!(hud.validate(), Ok(()));
        let hud_wire = serde_json::to_value(&hud).expect("serialize hud");
        assert_eq!(hud_wire["savedFlash"], true);
        assert_eq!(
            serde_json::from_value::<InstantReplayHudRequest>(hud_wire).expect("deserialize hud"),
            hud
        );

        let status = InstantReplayStatus {
            active: true,
            buffered_seconds: 28.5,
            target_duration_seconds: 30,
            ram_bytes: 12_000_000,
            disk_bytes: 4_000_000,
            codec: Some("h264".into()),
            hardware: true,
            saving: false,
        };
        let status_wire = serde_json::to_value(&status).expect("serialize status");
        assert_eq!(status_wire["bufferedSeconds"], 28.5);
        assert_eq!(status_wire["targetDurationSeconds"], 30);
        assert_eq!(
            serde_json::from_value::<InstantReplayStatus>(status_wire).expect("deserialize status"),
            status
        );

        let result = InstantReplaySaveResult {
            output_path: "/tmp/clip.mp4".into(),
            duration_ms: 30_000,
            bytes_written: 15_000_000,
            codec: Some("hevc".into()),
        };
        let result_wire = serde_json::to_value(&result).expect("serialize save result");
        assert_eq!(result_wire["durationMs"], 30_000);
        assert_eq!(result_wire["bytesWritten"], 15_000_000);
        assert_eq!(
            serde_json::from_value::<InstantReplaySaveResult>(result_wire)
                .expect("deserialize save result"),
            result
        );
    }

    #[test]
    fn instant_replay_normalization_and_storage_estimate_handle_caps_and_spill() {
        assert_eq!(normalize_replay_duration_seconds(1), 15);
        assert_eq!(normalize_replay_duration_seconds(90), 90);
        assert_eq!(normalize_replay_duration_seconds(5000), 1200);
        assert_eq!(normalize_replay_max_ram_mb(32), 128);
        assert_eq!(normalize_replay_max_ram_mb(1024), 1024);
        assert_eq!(normalize_replay_max_ram_mb(16_384), 8192);
        assert_eq!(normalize_replay_hud_mode("off"), "off");
        assert_eq!(normalize_replay_hud_mode("invalid"), "pill-and-toast");
        assert_eq!(normalize_replay_hud_corner("bottom-left"), "bottom-left");
        assert_eq!(normalize_replay_hud_corner("invalid"), "top-right");

        let in_ram = estimate_replay_storage(30, 15_000, 192, 1024, false);
        let expected_30s = (15_192_u64 * 125 * 32) * 11 / 10;
        assert_eq!(in_ram.total_bytes, expected_30s);
        assert_eq!(in_ram.ram_bytes, expected_30s);
        assert_eq!(in_ram.disk_spill_bytes, 0);
        assert!(!in_ram.clipped_by_ram_cap);

        let clipped = estimate_replay_storage(600, 20_000, 192, 256, false);
        let ram_256_mb = 256_u64 * 1024 * 1024;
        assert!(clipped.total_bytes > ram_256_mb);
        assert_eq!(clipped.ram_bytes, ram_256_mb);
        assert_eq!(clipped.disk_spill_bytes, 0);
        assert!(clipped.clipped_by_ram_cap);

        let spilled = estimate_replay_storage(600, 20_000, 192, 256, true);
        assert_eq!(spilled.total_bytes, clipped.total_bytes);
        assert_eq!(spilled.ram_bytes, ram_256_mb);
        assert_eq!(spilled.disk_spill_bytes, spilled.total_bytes - ram_256_mb);
        assert!(!spilled.clipped_by_ram_cap);
    }

    #[test]
    fn effective_video_bitrate_scales_auto_preset_for_active_codec() {
        let h264 = effective_video_bitrate_kbps(
            1920,
            1080,
            60,
            "auto",
            "h264",
            Some("medium"),
            Some(12_000),
        );
        let hevc = effective_video_bitrate_kbps(
            1920,
            1080,
            60,
            "auto",
            "hevc",
            Some("medium"),
            Some(12_000),
        );
        let av1 = effective_video_bitrate_kbps(
            1920,
            1080,
            60,
            "auto",
            "av1",
            Some("medium"),
            Some(12_000),
        );
        assert_eq!(h264, 12_000);
        assert!(av1 < hevc && hevc < h264);

        let custom =
            effective_video_bitrate_kbps(1920, 1080, 60, "auto", "hevc", None, Some(25_000));
        assert_eq!(custom, 25_000);
        let explicit_codec = effective_video_bitrate_kbps(
            1920,
            1080,
            60,
            "hevc",
            "hevc",
            Some("medium"),
            Some(25_000),
        );
        assert_eq!(explicit_codec, 25_000);
    }
}
