use gpui::{
    div, prelude::*, px, AnyElement, App, Context, FontWeight, MouseButton, SharedString, Styled,
    Window,
};
use herogpui::components::{Button, Select, Size, SliderSize, TabItem, Tabs, TabsVariant, Variant};
use herogpui::gpui;
use poratake_daemon_common::contract::{
    estimate_replay_storage, EncoderCapability, ScreenRecorderCapabilities,
    INSTANT_REPLAY_MAX_DURATION_SECS, INSTANT_REPLAY_MIN_DURATION_SECS,
};

use crate::config::schema::{RecordingSettings, SettingsConfig};
use crate::system::capabilities::{is_supported, Feature};
use crate::system::work_area::primary_pixel_size;
use crate::theme::vars::ThemeVars;
use crate::ui::chrome;
use crate::ui::icon::icon_element;
use crate::ui::icon_button;
use crate::ui::rows;
use crate::windows::registry::{self, WindowKind as RegistryKind};

use super::RecordingControl;

pub(crate) const MODAL_WIDTH: f32 = 420.0;
pub(crate) const MODAL_WINDOW_HEIGHT: f32 = 732.0;
pub(crate) const MODAL_GAP: f32 = 8.0;
const MODAL_HEADER_HEIGHT: f32 = 42.0;
const MODAL_TAB_HEADER_HEIGHT: f32 = 50.0;
const MIN_BITRATE_MBPS: u32 = 2;
const MAX_BITRATE_MBPS: u32 = 100;
const MODAL_TABS: &[(&str, &str)] = &[("video", "Video"), ("replay", "Instant Replay")];

pub(crate) const RECORDING_MODES: &[(&str, &str)] = &[("direct", "Direct"), ("studio", "Studio")];

pub(crate) const QUALITY_PRESETS: &[(&str, &str)] = &[
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("custom", "Custom"),
];

pub(crate) const RESOLUTIONS: &[(&str, &str)] = &[
    ("native", "Native"),
    ("2160p", "4K (2160p)"),
    ("1440p", "1440p"),
    ("1080p", "1080p"),
    ("720p", "720p"),
];

pub(crate) const MODAL_FRAME_RATES: &[u32] = &[30, 60, 120, 144, 240];

pub(crate) const POST_STOP_ACTIONS: &[(&str, &str)] = &[
    ("preview", "Show preview"),
    ("copy", "Copy to clipboard"),
    ("editor", "Open in editor"),
    ("reveal", "Show in folder"),
    ("none", "Save quietly"),
];

pub(crate) const REPLAY_DURATION_PRESETS: &[(u32, &str)] = &[
    (15, "15s"),
    (30, "30s"),
    (60, "1m"),
    (120, "2m"),
    (300, "5m"),
    (600, "10m"),
    (1200, "20m"),
];

pub(crate) const REPLAY_RAM_CAPS: &[(&str, &str)] = &[
    ("256", "256 MB"),
    ("512", "512 MB"),
    ("1024", "1 GB"),
    ("2048", "2 GB"),
    ("4096", "4 GB"),
];

pub(crate) const REPLAY_HUD_MODES: &[(&str, &str)] = &[
    ("pill-and-toast", "Pill + Toast"),
    ("toast-only", "Toast only"),
    ("sound-only", "Sound only"),
    ("off", "Off"),
];

pub(crate) const REPLAY_HUD_CORNERS: &[(&str, &str)] = &[
    ("top-right", "Top right"),
    ("top-left", "Top left"),
    ("bottom-right", "Bottom right"),
    ("bottom-left", "Bottom left"),
];

pub(crate) const REPLAY_POST_SAVE_ACTIONS: &[(&str, &str)] = &[
    ("toast", "Show toast"),
    ("preview", "Show preview"),
    ("copy", "Copy to clipboard"),
    ("editor", "Open in editor"),
    ("reveal", "Show in folder"),
    ("none", "Save quietly"),
];

struct VideoSettingsTabState {
    tab: &'static str,
}

impl gpui::Global for VideoSettingsTabState {}

pub(crate) fn active_modal_tab(cx: &App) -> &'static str {
    match cx
        .try_global::<VideoSettingsTabState>()
        .map(|state| state.tab)
    {
        Some("replay") if is_supported(Feature::InstantReplay) => "replay",
        _ => "video",
    }
}

pub(crate) fn set_active_modal_tab(tab: &str, cx: &mut App) {
    let next = if tab == "replay" && is_supported(Feature::InstantReplay) {
        "replay"
    } else {
        "video"
    };
    cx.set_global(VideoSettingsTabState { tab: next });
}

pub(crate) fn format_replay_duration(seconds: u32) -> String {
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    let remainder = seconds % 60;
    if remainder == 0 {
        return format!("{minutes}m");
    }
    format!("{minutes}m {remainder}s")
}

pub(crate) fn format_bytes_short(bytes: u64) -> String {
    if bytes == 0 {
        return "0 MB".into();
    }
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * MIB;
    let size = bytes as f64;
    if size >= GIB {
        return format!("{:.1} GB", size / GIB);
    }
    format!("{} MB", (size / MIB).round().max(1.0) as u64)
}

pub(crate) fn replay_storage_summary(settings: &RecordingSettings) -> String {
    let video_kbps = settings
        .effective_bitrate_mbps(primary_pixel_size())
        .saturating_mul(1_000);
    let audio_kbps = u32::from(settings.system_audio) * 192 + u32::from(settings.mic_enabled) * 128;
    let replay = &settings.instant_replay;
    let estimate = estimate_replay_storage(
        replay.duration_seconds,
        video_kbps,
        audio_kbps,
        replay.max_ram_mb,
        replay.disk_spill_enabled,
    );
    if estimate.disk_spill_bytes > 0 {
        return format!(
            "~{} RAM + ~{} disk spill",
            format_bytes_short(estimate.ram_bytes),
            format_bytes_short(estimate.disk_spill_bytes)
        );
    }
    if estimate.clipped_by_ram_cap {
        return format!("~{} RAM (capped)", format_bytes_short(estimate.ram_bytes));
    }
    format!("~{} RAM", format_bytes_short(estimate.ram_bytes))
}

pub(crate) fn replay_status_badge(
    active: bool,
    saving: bool,
    paused: bool,
    duration_seconds: u32,
) -> String {
    if saving {
        return "Saving...".into();
    }
    if paused {
        return "Paused".into();
    }
    if active {
        return format!("Armed · {}", format_replay_duration(duration_seconds));
    }
    "Idle".into()
}

pub(crate) fn replay_shortcuts_summary(toggle: &str, save: &str) -> String {
    let format_key = |value: &str| {
        let display = crate::system::accelerator::display(value);
        if display.is_empty() {
            "Unassigned".to_string()
        } else {
            display
        }
    };
    format!(
        "Toggle: {} · Save: {}",
        format_key(toggle),
        format_key(save)
    )
}

pub(crate) fn replay_uipi_note(is_windows: bool) -> Option<&'static str> {
    is_windows
        .then_some("Elevated/admin games require running Poratake as administrator for hotkeys.")
}

pub(crate) fn estimated_mb_per_min(bitrate_mbps: u32) -> u32 {
    ((f64::from(bitrate_mbps) * 60.0) / 8.0).round() as u32
}

pub(crate) fn mode_subtitle(mode: &str) -> &'static str {
    match mode {
        "studio" => "Multi-track .poratake bundle with separate audio, camera, and cursor layers.",
        _ => "Ready-to-share video file. Camera and device recordings use Studio.",
    }
}

pub(crate) fn frame_rate_options(current_fps: u32) -> Vec<(String, String)> {
    let mut rates = MODAL_FRAME_RATES.to_vec();
    if !rates.contains(&current_fps) && (1..=240).contains(&current_fps) {
        rates.push(current_fps);
        rates.sort_unstable();
    }
    rates
        .into_iter()
        .map(|fps| (fps.to_string(), format!("{fps} FPS")))
        .collect()
}

pub(crate) fn supports_mkv_container(capabilities: Option<&ScreenRecorderCapabilities>) -> bool {
    capabilities.map_or(cfg!(target_os = "linux"), |caps| caps.supports_mkv)
}

pub(crate) fn container_options(
    capabilities: Option<&ScreenRecorderCapabilities>,
) -> Vec<(&'static str, &'static str)> {
    if supports_mkv_container(capabilities) {
        return vec![("mp4", "MP4"), ("mkv", "MKV")];
    }
    vec![("mp4", "MP4")]
}

fn best_encoder_for_codec<'a>(
    capabilities: &'a ScreenRecorderCapabilities,
    codec: &str,
) -> Option<&'a EncoderCapability> {
    capabilities
        .encoders
        .iter()
        .find(|encoder| encoder.codec == codec && encoder.hardware)
        .or_else(|| {
            capabilities
                .encoders
                .iter()
                .find(|encoder| encoder.codec == codec)
        })
}

pub(crate) fn codec_available(
    codec: &str,
    capabilities: Option<&ScreenRecorderCapabilities>,
) -> bool {
    if codec == "auto" {
        return true;
    }
    let Some(capabilities) = capabilities else {
        return true;
    };
    capabilities.encoders.is_empty() || best_encoder_for_codec(capabilities, codec).is_some()
}

pub(crate) fn effective_codec(
    codec: &str,
    capabilities: Option<&ScreenRecorderCapabilities>,
) -> String {
    if codec_available(codec, capabilities) {
        return codec.to_string();
    }
    "auto".to_string()
}

fn best_auto_encoder(capabilities: &ScreenRecorderCapabilities) -> Option<&EncoderCapability> {
    for codec in ["av1", "hevc", "h264"] {
        if let Some(encoder) = capabilities.encoders.iter().find(|encoder| {
            encoder.codec == codec && encoder.hardware && encoder.can_decode_locally
        }) {
            return Some(encoder);
        }
    }
    capabilities
        .encoders
        .iter()
        .find(|encoder| encoder.can_decode_locally)
        .or_else(|| {
            capabilities
                .encoders
                .iter()
                .find(|encoder| encoder.hardware)
        })
        .or_else(|| capabilities.encoders.first())
}

fn backend_label(encoder: &EncoderCapability) -> &'static str {
    if !encoder.hardware {
        return "SW";
    }
    match encoder.backend.as_str() {
        "nvenc" => "NVENC",
        "amf" => "AMF",
        "vaapi" => "VAAPI",
        "vulkan" => "Vulkan",
        "qsv" => "QSV",
        _ => "HW",
    }
}

fn annotated_codec_label(
    base: &str,
    codec: &str,
    capabilities: Option<&ScreenRecorderCapabilities>,
) -> String {
    let Some(capabilities) = capabilities else {
        return base.to_string();
    };
    if capabilities.encoders.is_empty() {
        return base.to_string();
    }
    match best_encoder_for_codec(capabilities, codec) {
        Some(encoder) => format!("{base} · {}", backend_label(encoder)),
        None => base.to_string(),
    }
}

pub(crate) fn codec_options(
    mode: &str,
    capabilities: Option<&ScreenRecorderCapabilities>,
    is_macos: bool,
) -> Vec<(String, String)> {
    let mut options = vec![
        ("auto".to_string(), "Auto (Best HW)".to_string()),
        (
            "av1".to_string(),
            annotated_codec_label("AV1", "av1", capabilities),
        ),
        (
            "hevc".to_string(),
            annotated_codec_label("HEVC (H.265)", "hevc", capabilities),
        ),
        (
            "h264".to_string(),
            annotated_codec_label("H.264 (Compatible)", "h264", capabilities),
        ),
    ];
    if is_macos && mode == "studio" {
        options.push((
            "prores".to_string(),
            annotated_codec_label("ProRes", "prores", capabilities),
        ));
    }
    options.retain(|(codec, _)| codec_available(codec, capabilities));
    options
}

fn codec_name(codec: &str) -> &'static str {
    match codec {
        "av1" => "AV1",
        "hevc" => "HEVC",
        "prores" => "ProRes",
        _ => "H.264",
    }
}

pub(crate) fn codec_hint(
    codec: &str,
    capabilities: Option<&ScreenRecorderCapabilities>,
) -> Option<String> {
    if !codec_available(codec, capabilities) {
        return Some(format!(
            "No {} encoder was detected on this system, so recordings use Auto.",
            codec_name(codec)
        ));
    }
    let encoder = capabilities.and_then(|caps| best_encoder_for_codec(caps, codec));
    match codec {
        "av1" => {
            if encoder.is_some_and(|enc| !enc.can_decode_locally) {
                return Some(
                    "AV1 cannot be decoded locally on this system; install an AV1 decoder or choose H.264 for universal playback."
                        .into(),
                );
            }
            Some(
                "AV1 produces the smallest files, though older players and web apps may not support it."
                    .into(),
            )
        }
        "hevc" => {
            if encoder.is_some_and(|enc| !enc.can_decode_locally) {
                return Some(
                    "HEVC cannot be decoded locally on this system; install the HEVC codec or choose H.264 for universal playback."
                        .into(),
                );
            }
            Some(
                "HEVC saves space at high quality; choose H.264 for the widest app and browser compatibility."
                    .into(),
            )
        }
        "prores" => {
            Some("ProRes creates large, edit-ready files inside macOS Studio bundles.".into())
        }
        "auto" => {
            let preferred = capabilities.and_then(best_auto_encoder)?;
            if !preferred.can_decode_locally {
                return Some(
                    "Local playback decoder for the detected encoder is missing; H.264 offers universal playback."
                        .into(),
                );
            }
            None
        }
        _ => {
            if encoder.is_some_and(|enc| !enc.can_decode_locally) {
                return Some("Local playback decoder for this codec was not detected.".into());
            }
            None
        }
    }
}

pub(crate) fn update_recording_settings(cx: &mut App, apply: impl FnOnce(&mut RecordingSettings)) {
    let store = crate::state::state(cx).config;
    store.update(|config| {
        apply(&mut config.recording);
        config.recording.normalize();
    });
    cx.defer(notify_recording_views);
}

pub(crate) fn notify_recording_views_only(cx: &mut App) {
    if let Some(handle) = registry::handle(RegistryKind::Settings, cx)
        .and_then(|handle| handle.downcast::<crate::windows::settings::SettingsWindow>())
    {
        let _ = handle.update(cx, |_, _, cx| cx.notify());
    }
    if let Some(handle) = registry::handle(RegistryKind::RecordingControl, cx)
        .and_then(|handle| handle.downcast::<RecordingControl>())
    {
        let _ = handle.update(cx, |_, _, cx| cx.notify());
    }
    for window in cx.windows() {
        if let Some(handle) = window.downcast::<crate::capture::overlay::AreaOverlay>() {
            let _ = handle.update(cx, |_, _, cx| cx.notify());
        }
    }
}

pub(crate) fn notify_recording_views(cx: &mut App) {
    notify_recording_views_only(cx);
    crate::video::instant_replay::sync_config(cx);
}

fn field_column(label: &'static str, control: AnyElement, theme: &ThemeVars) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(6.0))
        .child(rows::label(label, theme))
        .child(control)
}

fn render_video_tab<V: 'static>(
    id_prefix: &'static str,
    settings: &RecordingSettings,
    saved_codec: &str,
    capabilities: Option<&ScreenRecorderCapabilities>,
    theme: &ThemeVars,
    cx: &mut Context<V>,
) -> Vec<AnyElement> {
    let is_direct = settings.mode == "direct";
    let effective_bitrate = settings.effective_bitrate_mbps(primary_pixel_size());
    let bitrate_summary = format!(
        "{effective_bitrate} Mbps · ~{} MB/min",
        estimated_mb_per_min(effective_bitrate)
    );
    let effective_post_stop = settings.effective_post_stop_action().to_string();
    let effective_container = if supports_mkv_container(capabilities) {
        settings.container.clone()
    } else {
        "mp4".to_string()
    };

    let mode_tabs = Tabs::new(
        SharedString::from(format!("{id_prefix}-mode")),
        RECORDING_MODES
            .iter()
            .map(|(value, label)| TabItem::new(*value, *label))
            .collect(),
        "direct",
    )
    .variant(TabsVariant::Primary)
    .recipe("segmented")
    .selected_key(settings.mode.clone())
    .full_width(true)
    .aria_label("Recording mode")
    .on_selection_change(cx.listener(|_, key: &SharedString, _, cx| {
        let mode = key.to_string();
        update_recording_settings(cx, move |recording| {
            recording.mode = mode.clone();
            if mode == "direct" && recording.codec == "prores" {
                recording.codec = "auto".into();
            }
            recording.sync_preset_bitrate();
        });
        cx.notify();
    }));

    let quality_tabs = Tabs::new(
        SharedString::from(format!("{id_prefix}-quality")),
        QUALITY_PRESETS
            .iter()
            .map(|(value, label)| TabItem::new(*value, *label))
            .collect(),
        "medium",
    )
    .variant(TabsVariant::Primary)
    .recipe("segmented")
    .selected_key(settings.quality_preset.clone())
    .full_width(true)
    .aria_label("Quality")
    .on_selection_change(cx.listener(|_, key: &SharedString, _, cx| {
        let preset = key.to_string();
        update_recording_settings(cx, move |recording| {
            recording.quality_preset = preset;
            recording.sync_preset_bitrate();
        });
        cx.notify();
    }));

    let resolution_items = rows::picker_items(RESOLUTIONS.iter().copied());
    let resolution_value = rows::selected_value(&resolution_items, &settings.resolution);
    let resolution_select = Select::new(
        SharedString::from(format!("{id_prefix}-resolution")),
        resolution_items,
    )
    .recipe("compact")
    .fit_panel_width(true)
    .full_width(true)
    .aria_label("Resolution")
    .value(resolution_value)
    .on_selection_change(cx.listener(|_, value: &Option<SharedString>, _, cx| {
        let Some(value) = value else {
            return;
        };
        let resolution = value.to_string();
        update_recording_settings(cx, move |recording| {
            recording.resolution = resolution;
            recording.sync_preset_bitrate();
        });
        cx.notify();
    }))
    .into_any_element();

    let fps_items = rows::picker_items(frame_rate_options(settings.frame_rate));
    let fps_current = settings.frame_rate.to_string();
    let fps_value = rows::selected_value(&fps_items, &fps_current);
    let fps_select = Select::new(SharedString::from(format!("{id_prefix}-fps")), fps_items)
        .recipe("compact")
        .fit_panel_width(true)
        .full_width(true)
        .aria_label("Frame rate")
        .value(fps_value)
        .on_selection_change(cx.listener(|_, value: &Option<SharedString>, _, cx| {
            let Some(fps) = value.as_ref().and_then(|v| v.parse::<u32>().ok()) else {
                return;
            };
            update_recording_settings(cx, move |recording| {
                recording.frame_rate = fps;
                recording.sync_preset_bitrate();
            });
            cx.notify();
        }))
        .into_any_element();

    let codec_items = rows::picker_items(codec_options(
        &settings.mode,
        capabilities,
        chrome::is_macos(),
    ));
    let codec_value = rows::selected_value(&codec_items, &settings.codec);
    let codec_select = Select::new(
        SharedString::from(format!("{id_prefix}-codec")),
        codec_items,
    )
    .recipe("compact")
    .fit_panel_width(true)
    .full_width(true)
    .aria_label("Codec")
    .value(codec_value)
    .on_selection_change(cx.listener(|_, value: &Option<SharedString>, _, cx| {
        let Some(value) = value else {
            return;
        };
        let codec = value.to_string();
        update_recording_settings(cx, move |recording| {
            recording.codec = codec;
            recording.sync_preset_bitrate();
        });
        cx.notify();
    }))
    .into_any_element();

    let container_items = rows::picker_items(container_options(capabilities));
    let container_value = rows::selected_value(&container_items, &effective_container);
    let container_select = Select::new(
        SharedString::from(format!("{id_prefix}-container")),
        container_items,
    )
    .recipe("compact")
    .fit_panel_width(true)
    .full_width(true)
    .aria_label("Container")
    .value(container_value)
    .on_selection_change(cx.listener(|_, value: &Option<SharedString>, _, cx| {
        let Some(value) = value else {
            return;
        };
        let container = value.to_string();
        update_recording_settings(cx, move |recording| {
            recording.container = container;
        });
        cx.notify();
    }))
    .into_any_element();

    let codec_hint_text = codec_hint(saved_codec, capabilities);

    let bitrate_slider = rows::slider_control(
        SharedString::from(format!("{id_prefix}-bitrate")),
        f64::from(effective_bitrate),
        f64::from(MIN_BITRATE_MBPS),
        f64::from(MAX_BITRATE_MBPS),
        1.0,
        cx,
        |_, next, cx| {
            let mbps = next
                .round()
                .clamp(f64::from(MIN_BITRATE_MBPS), f64::from(MAX_BITRATE_MBPS))
                as u32;
            update_recording_settings(cx, move |recording| {
                recording.bitrate_mbps = mbps;
                recording.quality_preset = "custom".into();
            });
            cx.notify();
        },
    )
    .size(SliderSize::Sm)
    .step(1.0)
    .aria_label("Bitrate");

    let post_stop_items = rows::picker_items(POST_STOP_ACTIONS.iter().copied());
    let post_stop_value = rows::selected_value(&post_stop_items, &effective_post_stop);
    let post_stop_select = Select::new(
        SharedString::from(format!("{id_prefix}-post-stop")),
        post_stop_items,
    )
    .recipe("compact")
    .fit_panel_width(true)
    .w(px(172.0))
    .aria_label("After stop")
    .value(post_stop_value)
    .on_selection_change(cx.listener(|_, value: &Option<SharedString>, _, cx| {
        let Some(value) = value else {
            return;
        };
        let action = value.to_string();
        update_recording_settings(cx, move |recording| {
            recording.show_preview = action == "preview";
            recording.post_stop_action = action;
        });
        cx.notify();
    }));

    let mut behavior_section = div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .pt(px(2.0))
        .child(crate::ui::primitives::section_eyebrow("Behavior", theme));

    if is_direct {
        behavior_section = behavior_section.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(rows::title_desc_stack(
                    "Capture cursor",
                    "Include the mouse pointer in the saved video",
                    FontWeight::MEDIUM,
                    theme,
                ))
                .child(
                    rows::switch(
                        SharedString::from(format!("{id_prefix}-capture-cursor")),
                        settings.capture_cursor,
                        cx,
                        |_, checked, cx| {
                            update_recording_settings(cx, move |recording| {
                                recording.capture_cursor = checked;
                            });
                            cx.notify();
                        },
                    )
                    .size(Size::Sm)
                    .aria_label("Capture cursor"),
                ),
        );
    }

    behavior_section = behavior_section.child(
        div()
            .debug_selector(|| "video-settings-post-stop".into())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(rows::label("After stop", theme))
            .child(post_stop_select),
    );

    vec![
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(rows::label("Recording mode", theme))
            .child(mode_tabs)
            .child(rows::hint(mode_subtitle(&settings.mode), theme))
            .into_any_element(),
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(rows::label("Quality", theme))
            .child(quality_tabs)
            .into_any_element(),
        div()
            .flex()
            .flex_row()
            .gap(px(10.0))
            .child(field_column("Resolution", resolution_select, theme))
            .child(field_column("Frame rate", fps_select, theme))
            .into_any_element(),
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(10.0))
                    .child(field_column("Codec", codec_select, theme))
                    .when(is_direct, |el| {
                        el.child(field_column("Container", container_select, theme))
                    }),
            )
            .when_some(codec_hint_text, |el, hint| {
                el.child(
                    div()
                        .debug_selector(|| "video-settings-codec-hint".into())
                        .child(rows::hint(hint, theme)),
                )
            })
            .into_any_element(),
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(rows::label("Bitrate", theme))
                    .child(
                        div()
                            .debug_selector(|| "video-settings-bitrate-readout".into())
                            .font_family(crate::ui::font::MONO_FONT)
                            .text_size(px(chrome::TEXT_XS))
                            .text_color(theme.muted_foreground)
                            .child(bitrate_summary),
                    ),
            )
            .child(bitrate_slider)
            .into_any_element(),
        behavior_section.into_any_element(),
    ]
}

fn render_replay_tab<V: 'static>(
    id_prefix: &'static str,
    config: &SettingsConfig,
    settings: &RecordingSettings,
    theme: &ThemeVars,
    cx: &mut Context<V>,
) -> Vec<AnyElement> {
    let replay = &settings.instant_replay;
    let live_status = crate::video::instant_replay::last_status();
    let is_active = crate::video::instant_replay::is_active();
    let is_saving = crate::video::instant_replay::is_saving();
    let is_paused = replay.enabled && crate::video::instant_replay::is_paused();
    let badge_duration = if is_active && live_status.target_duration_seconds > 0 {
        live_status.target_duration_seconds
    } else {
        replay.duration_seconds
    };
    let status_text = replay_status_badge(is_active, is_saving, is_paused, badge_duration);
    let storage_text = if is_active && (live_status.ram_bytes > 0 || live_status.disk_bytes > 0) {
        if live_status.disk_bytes > 0 {
            format!(
                "{} RAM + {} disk",
                format_bytes_short(live_status.ram_bytes),
                format_bytes_short(live_status.disk_bytes)
            )
        } else {
            format!("{} RAM", format_bytes_short(live_status.ram_bytes))
        }
    } else {
        replay_storage_summary(settings)
    };
    let hud_uses_corner = !matches!(replay.hud_mode.as_str(), "sound-only" | "off");

    let status_pill = div()
        .debug_selector(|| "video-settings-replay-status".into())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .rounded_full()
        .px(px(8.0))
        .py(px(2.0))
        .bg(if is_active || is_saving {
            theme.ring
        } else {
            theme.surface_tertiary
        })
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if is_active || is_saving {
            theme.foreground
        } else {
            theme.muted_foreground
        })
        .when(is_active && !is_saving, |el| {
            el.child(div().size(px(6.0)).rounded_full().bg(theme.accent))
        })
        .child(status_text);

    let header_card = crate::ui::primitives::content_surface(theme)
        .debug_selector(|| "video-settings-replay-panel".into())
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(12.0))
        .py(px(10.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    rows::switch(
                        SharedString::from(format!("{id_prefix}-replay-enabled")),
                        replay.enabled || is_active,
                        cx,
                        |_, checked, cx| {
                            update_recording_settings(cx, move |recording| {
                                recording.instant_replay.enabled = checked;
                            });
                            cx.notify();
                        },
                    )
                    .size(Size::Sm)
                    .aria_label("Instant Replay"),
                )
                .child(rows::label("Instant Replay", theme))
                .child(status_pill),
        )
        .child(
            Button::new(SharedString::from(format!("{id_prefix}-replay-save")))
                .label(if is_saving { "Saving..." } else { "Save Clip" })
                .variant(Variant::Primary)
                .recipe("compact")
                .is_disabled(!is_active || is_saving)
                .on_press(cx.listener(|_, _, _, cx| {
                    crate::video::instant_replay::save_clip(cx);
                    cx.notify();
                })),
        );

    let preset_pills = div().flex().flex_row().flex_wrap().gap(px(4.0)).children(
        REPLAY_DURATION_PRESETS.iter().map(|&(seconds, label)| {
            let selected = replay.duration_seconds == seconds;
            Button::new(SharedString::from(format!(
                "{id_prefix}-replay-preset-{seconds}"
            )))
            .label(label)
            .variant(if selected {
                Variant::Primary
            } else {
                Variant::Ghost
            })
            .when(!selected, |button| button.recipe("neutral"))
            .height(px(24.0))
            .padding_x(px(8.0))
            .text_size(px(11.0))
            .on_press(cx.listener(move |_, _, _, cx| {
                update_recording_settings(cx, move |recording| {
                    recording.instant_replay.duration_seconds = seconds;
                });
                cx.notify();
            }))
        }),
    );

    let duration_slider = rows::slider_control(
        SharedString::from(format!("{id_prefix}-replay-duration")),
        f64::from(replay.duration_seconds),
        f64::from(INSTANT_REPLAY_MIN_DURATION_SECS),
        f64::from(INSTANT_REPLAY_MAX_DURATION_SECS),
        15.0,
        cx,
        |_, next, cx| {
            let seconds = next.round().clamp(
                f64::from(INSTANT_REPLAY_MIN_DURATION_SECS),
                f64::from(INSTANT_REPLAY_MAX_DURATION_SECS),
            ) as u32;
            update_recording_settings(cx, move |recording| {
                recording.instant_replay.duration_seconds = seconds;
            });
            cx.notify();
        },
    )
    .size(SliderSize::Sm)
    .step(15.0)
    .aria_label("Replay length");

    let ram_items = rows::picker_items(REPLAY_RAM_CAPS.iter().copied());
    let ram_current = replay.max_ram_mb.to_string();
    let ram_value = rows::selected_value(&ram_items, &ram_current);
    let ram_select = Select::new(
        SharedString::from(format!("{id_prefix}-replay-ram-cap")),
        ram_items,
    )
    .recipe("compact")
    .fit_panel_width(true)
    .w(px(140.0))
    .aria_label("RAM Cap")
    .value(ram_value)
    .on_selection_change(cx.listener(|_, value: &Option<SharedString>, _, cx| {
        let Some(mb) = value.as_ref().and_then(|v| v.parse::<u32>().ok()) else {
            return;
        };
        update_recording_settings(cx, move |recording| {
            recording.instant_replay.max_ram_mb = mb;
        });
        cx.notify();
    }));

    let hud_mode_items = rows::picker_items(REPLAY_HUD_MODES.iter().copied());
    let hud_mode_value = rows::selected_value(&hud_mode_items, &replay.hud_mode);
    let hud_mode_select = Select::new(
        SharedString::from(format!("{id_prefix}-replay-hud-mode")),
        hud_mode_items,
    )
    .recipe("compact")
    .fit_panel_width(true)
    .full_width(true)
    .aria_label("Indicator")
    .value(hud_mode_value)
    .on_selection_change(cx.listener(|_, value: &Option<SharedString>, _, cx| {
        let Some(value) = value else {
            return;
        };
        let mode = value.to_string();
        update_recording_settings(cx, move |recording| {
            recording.instant_replay.hud_mode = mode;
        });
        cx.notify();
    }))
    .into_any_element();

    let hud_corner_items = rows::picker_items(REPLAY_HUD_CORNERS.iter().copied());
    let hud_corner_value = rows::selected_value(&hud_corner_items, &replay.hud_corner);
    let hud_corner_select = Select::new(
        SharedString::from(format!("{id_prefix}-replay-hud-corner")),
        hud_corner_items,
    )
    .recipe("compact")
    .fit_panel_width(true)
    .full_width(true)
    .is_disabled(!hud_uses_corner)
    .aria_label("Corner")
    .value(hud_corner_value)
    .on_selection_change(cx.listener(|_, value: &Option<SharedString>, _, cx| {
        let Some(value) = value else {
            return;
        };
        let corner = value.to_string();
        update_recording_settings(cx, move |recording| {
            recording.instant_replay.hud_corner = corner;
        });
        cx.notify();
    }))
    .into_any_element();

    let post_save_items = rows::picker_items(REPLAY_POST_SAVE_ACTIONS.iter().copied());
    let post_save_value = rows::selected_value(&post_save_items, &replay.post_save_action);
    let post_save_select = Select::new(
        SharedString::from(format!("{id_prefix}-replay-post-save")),
        post_save_items,
    )
    .recipe("compact")
    .fit_panel_width(true)
    .w(px(172.0))
    .aria_label("After saving clip")
    .value(post_save_value)
    .on_selection_change(cx.listener(|_, value: &Option<SharedString>, _, cx| {
        let Some(value) = value else {
            return;
        };
        let action = value.to_string();
        update_recording_settings(cx, move |recording| {
            recording.instant_replay.post_save_action = action;
        });
        cx.notify();
    }));

    let shortcuts_text = replay_shortcuts_summary(
        &config.shortcuts.recording.toggle_instant_replay,
        &config.shortcuts.recording.save_instant_replay,
    );
    let uipi_note = replay_uipi_note(cfg!(windows));

    vec![
        header_card.into_any_element(),
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(rows::label(
                        format!(
                            "Replay length ({})",
                            format_replay_duration(replay.duration_seconds)
                        ),
                        theme,
                    ))
                    .child(
                        div()
                            .debug_selector(|| "video-settings-replay-storage".into())
                            .font_family(crate::ui::font::MONO_FONT)
                            .text_size(px(chrome::TEXT_XS))
                            .text_color(theme.muted_foreground)
                            .child(storage_text),
                    ),
            )
            .child(preset_pills)
            .child(duration_slider)
            .into_any_element(),
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .pt(px(2.0))
            .child(crate::ui::primitives::section_eyebrow("Buffer", theme))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(rows::label("RAM Cap", theme))
                    .child(ram_select),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(rows::title_desc_stack(
                        "Spill overflow to disk",
                        "Store older chunks temporarily on disk when RAM cap is reached",
                        FontWeight::MEDIUM,
                        theme,
                    ))
                    .child(
                        rows::switch(
                            SharedString::from(format!("{id_prefix}-replay-disk-spill")),
                            replay.disk_spill_enabled,
                            cx,
                            |_, checked, cx| {
                                update_recording_settings(cx, move |recording| {
                                    recording.instant_replay.disk_spill_enabled = checked;
                                });
                                cx.notify();
                            },
                        )
                        .size(Size::Sm)
                        .aria_label("Spill overflow to disk"),
                    ),
            )
            .into_any_element(),
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .pt(px(2.0))
            .child(crate::ui::primitives::section_eyebrow(
                "Overlay & Save",
                theme,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(10.0))
                    .child(field_column("Indicator", hud_mode_select, theme))
                    .child(field_column("Corner", hud_corner_select, theme)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(rows::label("Save sound", theme))
                    .child(
                        rows::switch(
                            SharedString::from(format!("{id_prefix}-replay-save-sound")),
                            replay.play_save_sound,
                            cx,
                            |_, checked, cx| {
                                update_recording_settings(cx, move |recording| {
                                    recording.instant_replay.play_save_sound = checked;
                                });
                                cx.notify();
                            },
                        )
                        .size(Size::Sm)
                        .aria_label("Save sound"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(rows::label("After saving clip", theme))
                    .child(post_save_select),
            )
            .into_any_element(),
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .pt(px(2.0))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .font_family(crate::ui::font::MONO_FONT)
                    .text_size(px(chrome::TEXT_XS))
                    .text_color(theme.muted_foreground)
                    .child(shortcuts_text),
            )
            .when_some(uipi_note, |el, note| el.child(rows::hint(note, theme)))
            .into_any_element(),
    ]
}

pub(crate) fn render_modal<V: 'static>(
    id_prefix: &'static str,
    theme: &ThemeVars,
    max_height: f32,
    on_close: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> AnyElement {
    let config = crate::state::state(cx).config.get();
    let mut settings = config.recording.clone();
    settings.normalize();
    let capabilities = crate::state::cached_recorder_capabilities(cx);
    let saved_codec = settings.codec.clone();
    settings.codec = effective_codec(&saved_codec, capabilities.as_ref());
    let replay_supported = is_supported(Feature::InstantReplay);
    let active_tab = active_modal_tab(cx);

    let tab_bar = replay_supported.then(|| {
        Tabs::new(
            SharedString::from(format!("{id_prefix}-tab")),
            MODAL_TABS
                .iter()
                .map(|(value, label)| TabItem::new(*value, *label))
                .collect(),
            "video",
        )
        .variant(TabsVariant::Primary)
        .recipe("segmented")
        .selected_key(active_tab)
        .full_width(true)
        .aria_label("Video settings section")
        .on_selection_change(cx.listener(|_, key: &SharedString, _, cx| {
            let next = key.as_str();
            set_active_modal_tab(next, cx);
            if next == "replay" {
                crate::video::instant_replay::refresh_status(cx);
            }
            cx.notify();
        }))
    });

    let sections = match active_tab {
        "replay" => render_replay_tab(id_prefix, &config, &settings, theme, cx),
        _ => render_video_tab(
            id_prefix,
            &settings,
            &saved_codec,
            capabilities.as_ref(),
            theme,
            cx,
        ),
    };

    let tab_header = tab_bar.map(|tabs| {
        div()
            .px(px(16.0))
            .pb(px(12.0))
            .border_b_1()
            .border_color(theme.hairline)
            .child(tabs)
    });

    let tab_header_height = if replay_supported {
        MODAL_TAB_HEADER_HEIGHT
    } else {
        0.0
    };
    let body_max_h = (max_height - MODAL_HEADER_HEIGHT - tab_header_height - 2.0).max(160.0);

    let body = div()
        .id(SharedString::from(format!("{id_prefix}-body")))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .px(px(16.0))
        .pt(px(14.0))
        .pb(px(16.0))
        .bg(theme.content_background)
        .rounded_b(px(chrome::MODAL_RADIUS - 1.0))
        .max_h(px(body_max_h))
        .overflow_y_scroll()
        .children(sections);

    let header = div()
        .h(px(MODAL_HEADER_HEIGHT))
        .px(px(16.0))
        .pt(px(4.0))
        .when(!replay_supported, |el| {
            el.border_b_1().border_color(theme.hairline)
        })
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(div().text_color(theme.muted_foreground).child(icon_element(
                    "sliders-horizontal",
                    px(chrome::BUTTON_XS_ICON),
                )))
                .child(
                    div()
                        .text_size(px(chrome::TEXT_SM))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("Video settings"),
                ),
        )
        .child(
            icon_button::compact_sm_muted(
                SharedString::from(format!("{id_prefix}-close")),
                "x",
                "Close video settings",
            )
            .on_press(cx.listener(move |this, _, window, cx| {
                on_close(this, window, cx);
            })),
        );

    crate::ui::primitives::modal_surface(theme)
        .id(SharedString::from(format!("{id_prefix}-modal")))
        .debug_selector(|| "video-settings-modal".into())
        .w(px(MODAL_WIDTH))
        .text_color(theme.popover_foreground)
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(header)
        .when_some(tab_header, |el, tabs| el.child(tabs))
        .child(body)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capability(
        codec: &str,
        backend: &str,
        hardware: bool,
        can_decode_locally: bool,
    ) -> EncoderCapability {
        EncoderCapability {
            codec: codec.into(),
            backend: backend.into(),
            hardware,
            can_decode_locally,
            max_width: None,
            max_height: None,
            max_fps: None,
        }
    }

    #[test]
    fn estimated_file_size_matches_bitrate_math() {
        assert_eq!(estimated_mb_per_min(8), 60);
        assert_eq!(estimated_mb_per_min(15), 113);
        assert_eq!(estimated_mb_per_min(20), 150);
        assert_eq!(estimated_mb_per_min(100), 750);
    }

    #[test]
    fn container_options_filter_mkv_from_capabilities() {
        let with_mkv = ScreenRecorderCapabilities {
            supports_mkv: true,
            ..Default::default()
        };
        let without_mkv = ScreenRecorderCapabilities {
            supports_mkv: false,
            ..Default::default()
        };
        assert_eq!(
            container_options(Some(&with_mkv)),
            vec![("mp4", "MP4"), ("mkv", "MKV")]
        );
        assert_eq!(container_options(Some(&without_mkv)), vec![("mp4", "MP4")]);
    }

    #[test]
    fn codec_options_annotate_backends_and_gate_prores_to_macos_studio() {
        let caps = ScreenRecorderCapabilities {
            encoders: vec![
                capability("av1", "nvenc", true, false),
                capability("hevc", "nvenc", true, true),
                capability("h264", "nvenc", true, true),
                capability("prores", "videotoolbox", true, true),
            ],
            ..Default::default()
        };

        let direct_macos = codec_options("direct", Some(&caps), true);
        assert!(!direct_macos.iter().any(|(key, _)| key == "prores"));
        assert!(direct_macos
            .iter()
            .any(|(k, l)| k == "av1" && l.contains("NVENC")));
        assert!(direct_macos
            .iter()
            .any(|(k, l)| k == "hevc" && l.contains("NVENC")));

        let studio_macos = codec_options("studio", Some(&caps), true);
        assert!(studio_macos
            .iter()
            .any(|(k, l)| k == "prores" && l.contains("HW")));

        let studio_linux = codec_options("studio", Some(&caps), false);
        assert!(!studio_linux.iter().any(|(key, _)| key == "prores"));
    }

    #[test]
    fn codec_hint_warns_when_codec_cannot_be_decoded_locally_or_is_unavailable() {
        let caps = ScreenRecorderCapabilities {
            encoders: vec![
                capability("av1", "nvenc", true, false),
                capability("h264", "libx264", false, true),
            ],
            ..Default::default()
        };

        let av1_hint = codec_hint("av1", Some(&caps)).expect("av1 warning");
        assert!(av1_hint.contains("cannot be decoded locally"), "{av1_hint}");

        let hevc_hint = codec_hint("hevc", Some(&caps)).expect("hevc fallback warning");
        assert!(hevc_hint.contains("recordings use Auto"), "{hevc_hint}");
        assert_eq!(effective_codec("hevc", Some(&caps)), "auto");
        assert_eq!(effective_codec("av1", Some(&caps)), "av1");
        assert_eq!(effective_codec("av1", None), "av1");
        let options = codec_options("direct", Some(&caps), true);
        assert!(!options.iter().any(|(codec, _)| codec == "hevc"));
        assert!(options.iter().any(|(codec, _)| codec == "auto"));

        assert_eq!(codec_hint("h264", Some(&caps)), None);
        assert_eq!(codec_hint("auto", Some(&caps)), None);

        let decodable_av1 = ScreenRecorderCapabilities {
            encoders: vec![capability("av1", "vaapi", true, true)],
            ..Default::default()
        };
        let compat_hint = codec_hint("av1", Some(&decodable_av1)).expect("av1 compat hint");
        assert!(compat_hint.contains("smallest files"), "{compat_hint}");
    }

    #[test]
    fn frame_rate_options_keep_non_modal_configured_fps_selectable() {
        let standard = frame_rate_options(60);
        assert_eq!(standard.len(), MODAL_FRAME_RATES.len());
        let with_90 = frame_rate_options(90);
        assert!(with_90.iter().any(|(k, l)| k == "90" && l == "90 FPS"));
    }

    #[test]
    fn backend_label_handles_software_fallbacks_and_amd_amf() {
        assert_eq!(
            backend_label(&capability("h264", "videotoolbox", false, true)),
            "SW"
        );
        assert_eq!(backend_label(&capability("h264", "mf", false, true)), "SW");
        assert_eq!(backend_label(&capability("hevc", "amf", true, true)), "AMF");
        assert_eq!(
            backend_label(&capability("hevc", "videotoolbox", true, true)),
            "HW"
        );
        assert_eq!(backend_label(&capability("av1", "mf", true, true)), "HW");
    }

    #[test]
    fn replay_duration_and_storage_summary_format_ram_and_spill() {
        assert_eq!(format_replay_duration(15), "15s");
        assert_eq!(format_replay_duration(60), "1m");
        assert_eq!(format_replay_duration(90), "1m 30s");
        assert_eq!(format_replay_duration(1200), "20m");

        assert_eq!(replay_status_badge(false, false, false, 30), "Idle");
        assert_eq!(replay_status_badge(true, false, false, 30), "Armed · 30s");
        assert_eq!(replay_status_badge(true, true, false, 30), "Saving...");
        assert_eq!(replay_status_badge(false, false, true, 30), "Paused");

        let mut settings = RecordingSettings::default();
        settings.instant_replay.duration_seconds = 30;
        settings.instant_replay.max_ram_mb = 1024;
        settings.instant_replay.disk_spill_enabled = true;
        let ram_only = replay_storage_summary(&settings);
        assert!(
            ram_only.contains("RAM") && !ram_only.contains("spill"),
            "{ram_only}"
        );

        settings.quality_preset = "custom".into();
        settings.bitrate_mbps = 40;
        settings.instant_replay.duration_seconds = 600;
        settings.instant_replay.max_ram_mb = 256;
        let spilled = replay_storage_summary(&settings);
        assert!(
            spilled.contains("RAM") && spilled.contains("disk spill"),
            "{spilled}"
        );

        settings.instant_replay.disk_spill_enabled = false;
        let capped = replay_storage_summary(&settings);
        assert!(capped.contains("(capped)"), "{capped}");

        let shortcuts = replay_shortcuts_summary("Alt+Shift+R", "");
        assert!(shortcuts.contains("Unassigned"), "{shortcuts}");
        assert!(replay_uipi_note(true).is_some());
        assert!(replay_uipi_note(false).is_none());
    }
}
