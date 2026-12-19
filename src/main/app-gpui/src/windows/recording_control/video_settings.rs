use gpui::{
    div, prelude::*, px, AnyElement, App, Context, FontWeight, MouseButton, SharedString, Styled,
    Window,
};
use herogpui::components::{Select, Size, SliderSize, TabItem, Tabs, TabsVariant};
use herogpui::gpui;
use poratake_daemon_common::contract::{EncoderCapability, ScreenRecorderCapabilities};

use crate::config::schema::RecordingSettings;
use crate::theme::vars::ThemeVars;
use crate::ui::chrome;
use crate::ui::icon::icon_element;
use crate::ui::icon_button;
use crate::ui::rows;
use crate::windows::registry::{self, WindowKind as RegistryKind};

use super::RecordingControl;

pub(crate) const MODAL_WIDTH: f32 = 420.0;
pub(crate) const MODAL_WINDOW_HEIGHT: f32 = 580.0;
pub(crate) const MODAL_GAP: f32 = 8.0;
const MODAL_HEADER_HEIGHT: f32 = 44.0;
const MIN_BITRATE_MBPS: u32 = 2;
const MAX_BITRATE_MBPS: u32 = 100;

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

pub(crate) fn estimated_mb_per_min(bitrate_mbps: u32) -> u32 {
    ((f64::from(bitrate_mbps) * 60.0) / 8.0).round() as u32
}

pub(crate) fn mode_subtitle(mode: &str) -> &'static str {
    match mode {
        "studio" => "Multi-track .poratake bundle with separate audio, camera, and cursor layers.",
        _ => "Ready-to-share video file with muxed audio and zero post-processing.",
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
        None => format!("{base} · Unavailable"),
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
    options
}

pub(crate) fn codec_hint(
    codec: &str,
    capabilities: Option<&ScreenRecorderCapabilities>,
) -> Option<String> {
    let has_probe = capabilities.is_some_and(|caps| !caps.encoders.is_empty());
    let encoder = capabilities.and_then(|caps| best_encoder_for_codec(caps, codec));
    match codec {
        "av1" => {
            if has_probe && encoder.is_none() {
                return Some(
                    "No AV1 encoder detected on this system; recording will fall back to H.264."
                        .into(),
                );
            }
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
            if has_probe && encoder.is_none() {
                return Some(
                    "No HEVC encoder detected on this system; recording will fall back to H.264."
                        .into(),
                );
            }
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

pub(crate) fn notify_recording_views(cx: &mut App) {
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

pub(crate) fn render_modal<V: 'static>(
    id_prefix: &'static str,
    theme: &ThemeVars,
    max_height: f32,
    on_close: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> AnyElement {
    let mut settings = crate::state::state(cx).config.get().recording;
    settings.normalize();
    let capabilities = crate::state::cached_recorder_capabilities(cx);
    let is_direct = settings.mode == "direct";
    let effective_bitrate = settings.effective_bitrate_mbps();
    let bitrate_summary = format!(
        "{effective_bitrate} Mbps · ~{} MB/min",
        estimated_mb_per_min(effective_bitrate)
    );
    let effective_post_stop = settings.effective_post_stop_action().to_string();
    let effective_container = if supports_mkv_container(capabilities.as_ref()) {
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
    .variant(TabsVariant::Secondary)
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
    .variant(TabsVariant::Secondary)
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
        capabilities.as_ref(),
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

    let container_items = rows::picker_items(container_options(capabilities.as_ref()));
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

    let codec_hint_text = codec_hint(&settings.codec, capabilities.as_ref());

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

    let body_max_h = (max_height - MODAL_HEADER_HEIGHT - 2.0).max(160.0);

    let mut body = div()
        .id(SharedString::from(format!("{id_prefix}-body")))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .p(px(14.0))
        .max_h(px(body_max_h))
        .overflow_y_scroll()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(rows::label("Recording mode", theme))
                .child(mode_tabs)
                .child(rows::hint(mode_subtitle(&settings.mode), theme)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(rows::label("Quality", theme))
                .child(quality_tabs),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field_column("Resolution", resolution_select, theme))
                .child(field_column("Frame rate", fps_select, theme)),
        )
        .child(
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
                }),
        )
        .child(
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
                                .font_family(crate::ui::colors::MONO_FONT)
                                .text_size(px(chrome::TEXT_XS))
                                .text_color(theme.muted_foreground)
                                .child(bitrate_summary),
                        ),
                )
                .child(bitrate_slider),
        )
        .child(herogpui::Separator::new());

    if is_direct {
        body = body.child(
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

    body = body.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(rows::label("After stop", theme))
            .child(post_stop_select),
    );

    let header = div()
        .h(px(MODAL_HEADER_HEIGHT))
        .px(px(14.0))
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

    div()
        .id(SharedString::from(format!("{id_prefix}-modal")))
        .debug_selector(|| "video-settings-modal".into())
        .w(px(MODAL_WIDTH))
        .rounded(px(chrome::OVERLAY_SURFACE_RADIUS))
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .shadow_2xl()
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(header)
        .child(herogpui::Separator::new())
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
        assert!(hevc_hint.contains("fall back to H.264"), "{hevc_hint}");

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
}
