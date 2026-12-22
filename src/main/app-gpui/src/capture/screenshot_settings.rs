use gpui::{
    div, prelude::*, px, AnyElement, App, Context, FontWeight, MouseButton, SharedString, Styled,
    Window,
};
use herogpui::components::{Size, TabItem, Tabs, TabsVariant};
use herogpui::gpui;

use crate::config::schema::SettingsConfig;
use crate::config::shortcuts::ScreenshotConfig;
use crate::system::capabilities::{is_supported, Feature};
use crate::theme::vars::ThemeVars;
use crate::ui::chrome;
use crate::ui::icon::icon_element;
use crate::ui::icon_button;
use crate::ui::rows;
use crate::windows::recording_control::video_settings::MODAL_WIDTH;
use crate::windows::registry::{self, WindowKind as RegistryKind};

const MODAL_HEADER_HEIGHT: f32 = 42.0;

pub(crate) const AFTER_CAPTURE_ACTIONS: &[(&str, &str)] = &[
    ("preview", "Preview"),
    ("editor", "Editor"),
    ("clipboard", "Clipboard"),
];

pub(crate) const SCREENSHOT_FORMATS: &[(&str, &str)] =
    &[("png", "PNG"), ("jpeg", "JPEG"), ("webp", "WebP")];

pub(crate) fn after_capture_action(config: &ScreenshotConfig) -> &'static str {
    if config.capture_to_clipboard {
        return "clipboard";
    }
    if config.show_preview {
        return "preview";
    }
    "editor"
}

pub(crate) fn apply_after_capture_action(config: &mut ScreenshotConfig, action: &str) {
    match action {
        "clipboard" => {
            config.capture_to_clipboard = true;
            config.show_preview = false;
        }
        "preview" => {
            config.capture_to_clipboard = false;
            config.show_preview = true;
        }
        _ => {
            config.capture_to_clipboard = false;
            config.show_preview = false;
        }
    }
}

pub(crate) fn after_capture_hint(action: &str) -> &'static str {
    match action {
        "clipboard" => "Keep screenshots in the clipboard without opening the editor or preview.",
        "preview" => "Show a floating preview thumbnail after capturing.",
        _ => "Open each screenshot directly in the annotation editor.",
    }
}

pub(crate) fn update_screenshot_settings(cx: &mut App, apply: impl FnOnce(&mut SettingsConfig)) {
    let store = crate::state::state(cx).config;
    store.update(apply);
    cx.defer(notify_screenshot_views);
}

pub(crate) fn notify_screenshot_views(cx: &mut App) {
    if let Some(handle) = registry::handle(RegistryKind::Settings, cx)
        .and_then(|handle| handle.downcast::<crate::windows::settings::SettingsWindow>())
    {
        let _ = handle.update(cx, |_, _, cx| cx.notify());
    }
    for window in cx.windows() {
        if let Some(handle) = window.downcast::<crate::capture::overlay::AreaOverlay>() {
            let _ = handle.update(cx, |_, _, cx| cx.notify());
        }
    }
}

fn switch_row<V: 'static>(
    id: SharedString,
    title: &'static str,
    description: &'static str,
    checked: bool,
    theme: &ThemeVars,
    on_change: impl Fn(&mut V, bool, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(rows::title_desc_stack(
            title,
            description,
            FontWeight::MEDIUM,
            theme,
        ))
        .child(
            rows::switch(id, checked, cx, on_change)
                .size(Size::Sm)
                .aria_label(title),
        )
        .into_any_element()
}

pub(crate) fn render_modal<V: 'static>(
    id_prefix: &'static str,
    theme: &ThemeVars,
    max_height: f32,
    on_close: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> AnyElement {
    let config = crate::state::state(cx).config.get();
    let action = after_capture_action(&config.screenshot);
    let format = config.screenshot.format.as_str();

    let after_tabs = Tabs::new(
        SharedString::from(format!("{id_prefix}-after-capture")),
        AFTER_CAPTURE_ACTIONS
            .iter()
            .map(|(value, label)| TabItem::new(*value, *label))
            .collect(),
        "preview",
    )
    .variant(TabsVariant::Primary)
    .recipe("segmented")
    .selected_key(action)
    .full_width(true)
    .aria_label("After capture")
    .on_selection_change(cx.listener(|_, key: &SharedString, _, cx| {
        let next = key.to_string();
        update_screenshot_settings(cx, move |config| {
            apply_after_capture_action(&mut config.screenshot, &next);
        });
        cx.notify();
    }));

    let format_tabs = Tabs::new(
        SharedString::from(format!("{id_prefix}-format")),
        SCREENSHOT_FORMATS
            .iter()
            .map(|(value, label)| TabItem::new(*value, *label))
            .collect(),
        "png",
    )
    .variant(TabsVariant::Primary)
    .recipe("segmented")
    .selected_key(format.to_string())
    .full_width(true)
    .aria_label("File format")
    .on_selection_change(cx.listener(|_, key: &SharedString, _, cx| {
        let next = key.to_string();
        update_screenshot_settings(cx, move |config| {
            config.screenshot.format = next;
        });
        cx.notify();
    }));

    let mut capture_section = div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .pt(px(2.0))
        .child(crate::ui::primitives::section_eyebrow("Capture", theme))
        .child(switch_row(
            SharedString::from(format!("{id_prefix}-auto-copy")),
            "Copy to clipboard automatically",
            "Copy every screenshot to the clipboard as soon as it is captured",
            config.screenshot.auto_copy_to_clipboard,
            theme,
            |_, checked, cx| {
                update_screenshot_settings(cx, move |config| {
                    config.screenshot.auto_copy_to_clipboard = checked;
                });
                cx.notify();
            },
            cx,
        ));

    if is_supported(Feature::FreezeScreen) {
        capture_section = capture_section.child(switch_row(
            SharedString::from(format!("{id_prefix}-freeze-screen")),
            "Freeze screen",
            "Capture areas and windows from a static desktop snapshot",
            config.screenshot.freeze_screen,
            theme,
            |_, checked, cx| {
                update_screenshot_settings(cx, move |config| {
                    config.screenshot.freeze_screen = checked;
                });
                cx.notify();
            },
            cx,
        ));
    }

    if is_supported(Feature::DesktopIcons) {
        capture_section = capture_section.child(switch_row(
            SharedString::from(format!("{id_prefix}-hide-desktop-icons")),
            "Hide desktop icons",
            "Temporarily hide desktop icons when capturing screenshots",
            config.screenshot.hide_desktop_icons,
            theme,
            |_, checked, cx| {
                if checked && !crate::system::permissions::accessibility_granted() {
                    crate::system::permissions::accessibility_request();
                    return;
                }
                update_screenshot_settings(cx, move |config| {
                    config.screenshot.hide_desktop_icons = checked;
                });
                cx.notify();
            },
            cx,
        ));
    }

    if is_supported(Feature::CaptureSound) {
        capture_section = capture_section.child(switch_row(
            SharedString::from(format!("{id_prefix}-play-sound")),
            "Play sound",
            "Play a sound effect when taking screenshots",
            config.general.play_sound_on_screenshot,
            theme,
            |_, checked, cx| {
                update_screenshot_settings(cx, move |config| {
                    config.general.play_sound_on_screenshot = checked;
                });
                cx.notify();
            },
            cx,
        ));
    }

    let body_max_h = (max_height - MODAL_HEADER_HEIGHT - 2.0).max(160.0);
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
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(rows::label("After capture", theme))
                .child(after_tabs)
                .child(rows::hint(after_capture_hint(action), theme)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(rows::label("File format", theme))
                .child(format_tabs),
        )
        .child(capture_section);

    let header = div()
        .h(px(MODAL_HEADER_HEIGHT))
        .px(px(16.0))
        .pt(px(4.0))
        .border_b_1()
        .border_color(theme.hairline)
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
                        .child("Screenshot settings"),
                ),
        )
        .child(
            icon_button::compact_sm_muted(
                SharedString::from(format!("{id_prefix}-close")),
                "x",
                "Close screenshot settings",
            )
            .on_press(cx.listener(move |this, _, window, cx| {
                on_close(this, window, cx);
            })),
        );

    crate::ui::primitives::modal_surface(theme)
        .id(SharedString::from(format!("{id_prefix}-modal")))
        .debug_selector(|| "screenshot-settings-modal".into())
        .w(px(MODAL_WIDTH))
        .text_color(theme.popover_foreground)
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(header)
        .child(body)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_capture_actions_round_trip_mutually_exclusively() {
        let mut config = ScreenshotConfig::default();

        for (action, _) in AFTER_CAPTURE_ACTIONS {
            apply_after_capture_action(&mut config, action);
            assert_eq!(after_capture_action(&config), *action);
            assert!(!(config.capture_to_clipboard && config.show_preview));
        }

        config.capture_to_clipboard = true;
        config.show_preview = true;
        assert_eq!(after_capture_action(&config), "clipboard");

        apply_after_capture_action(&mut config, "editor");
        assert!(!config.capture_to_clipboard);
        assert!(!config.show_preview);
        assert_eq!(after_capture_action(&config), "editor");
    }

    #[test]
    fn after_capture_hints_are_distinct_and_non_empty() {
        let hints: Vec<&str> = AFTER_CAPTURE_ACTIONS
            .iter()
            .map(|(action, _)| after_capture_hint(action))
            .collect();
        assert_eq!(hints.len(), 3);
        assert!(hints.iter().all(|hint| !hint.is_empty()));
        assert_ne!(hints[0], hints[1]);
        assert_ne!(hints[1], hints[2]);
        assert_ne!(hints[0], hints[2]);
    }
}
