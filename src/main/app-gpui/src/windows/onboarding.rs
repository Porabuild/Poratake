use std::time::Duration;

use gpui::{
    div, prelude::*, px, size, Animation, AnimationExt, App, Bounds, Context, ElementId,
    FocusHandle, KeyDownEvent, Render, ScrollHandle, SharedString, Styled, Window,
};
use herogpui::gpui;

use crate::config::store::ConfigStore;
use crate::theme::vars::{active_theme, ThemeVars};
use crate::ui::chrome;
use crate::ui::icon::icon_element;
use crate::ui::shortcut_input::{self, ShortcutRecorder};
use crate::windows::registry::{self, WindowKind};
use herogpui::components::{Button, Variant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Welcome,
    DisableMacShortcuts,
    Shortcuts,
    Permissions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OnboardingProfile {
    is_macos: bool,
    is_wayland: bool,
}

fn is_wayland_session() -> bool {
    #[cfg(target_os = "linux")]
    {
        crate::system::linux_session::current()
            == crate::system::linux_session::LinuxSession::Wayland
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

impl OnboardingProfile {
    fn current() -> Self {
        Self {
            is_macos: cfg!(target_os = "macos"),
            is_wayland: is_wayland_session(),
        }
    }

    #[cfg(test)]
    fn wayland() -> Self {
        Self {
            is_macos: false,
            is_wayland: true,
        }
    }
}

const WINDOWS_STEPS: [Step; 2] = [Step::Welcome, Step::Shortcuts];
const WAYLAND_STEPS: [Step; 3] = [Step::Welcome, Step::Shortcuts, Step::Permissions];
const MAC_STEPS: [Step; 4] = [
    Step::Welcome,
    Step::DisableMacShortcuts,
    Step::Shortcuts,
    Step::Permissions,
];

fn steps_for(profile: OnboardingProfile) -> &'static [Step] {
    if profile.is_macos {
        &MAC_STEPS
    } else if profile.is_wayland {
        &WAYLAND_STEPS
    } else {
        &WINDOWS_STEPS
    }
}

const SHORTCUT_FIELDS: [(&str, &str); 3] = [
    ("onboarding-shortcut-area", "Capture Area"),
    ("onboarding-shortcut-window", "Capture Window"),
    ("onboarding-shortcut-screen", "Capture Full Screen"),
];

const WAYLAND_SHORTCUT_INTENTS: [(&str, &str, &str); 4] = [
    (
        "onboarding-wayland-area",
        "Capture Area",
        "poratake-gpui --intent capture-area",
    ),
    (
        "onboarding-wayland-screen",
        "Capture Full Screen",
        "poratake-gpui --intent capture-screen",
    ),
    (
        "onboarding-wayland-all-in-one",
        "All-in-One",
        "poratake-gpui --intent all-in-one",
    ),
    (
        "onboarding-wayland-history",
        "History",
        "poratake-gpui --intent history",
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WelcomeCopy {
    surface_title: &'static str,
    surface_description: &'static str,
    capture_icon: &'static str,
    capture_title: &'static str,
    capture_description: &'static str,
}

fn welcome_copy(profile: OnboardingProfile) -> WelcomeCopy {
    if profile.is_macos {
        return WelcomeCopy {
            surface_title: "Lives in Your Menu Bar",
            surface_description: "Poratake runs quietly in your menu bar. Click the icon to access all features or use keyboard shortcuts for quick captures.",
            capture_icon: "keyboard",
            capture_title: "Powerful Shortcuts",
            capture_description: "Capture screenshots instantly with customizable keyboard shortcuts for area, window, and full screen captures.",
        };
    }
    if profile.is_wayland {
        return WelcomeCopy {
            surface_title: "Lives in Your System Tray",
            surface_description: "Poratake runs quietly in your system tray. Click the icon to access features or trigger captures through compositor CLI intents.",
            capture_icon: "monitor",
            capture_title: "Wayland Portal & Compositor",
            capture_description: "Captures screens, areas, and recordings via xdg-desktop-portal ScreenCast. Configure global shortcuts directly in your Wayland compositor.",
        };
    }
    WelcomeCopy {
        surface_title: "Lives in Your System Tray",
        surface_description: "Poratake runs quietly in your system tray. Click the icon to access all features or use keyboard shortcuts for quick captures.",
        capture_icon: "keyboard",
        capture_title: "Powerful Shortcuts",
        capture_description: "Capture screenshots instantly with customizable keyboard shortcuts for area, window, and full screen captures.",
    }
}

pub struct OnboardingWindow {
    store: std::sync::Arc<ConfigStore>,
    profile: OnboardingProfile,
    step: usize,
    recording_shortcut: Option<&'static str>,
    scroll: ScrollHandle,
    permission_polling: bool,
    focus_handle: FocusHandle,
}

/// One row of the macOS shortcut-conflict `<ol>`: a primary number badge with
/// the step text beside it, `<strong>` segments in bold.
fn shortcut_conflict_step(
    number: &'static str,
    segments: &[(&'static str, bool)],
    theme: &ThemeVars,
) -> gpui::AnyElement {
    let mut text = div().flex().flex_row().flex_wrap().flex_1();
    for (segment, strong) in segments {
        text = text.child(
            div()
                .when(*strong, |el| el.font_weight(gpui::FontWeight::BOLD))
                .child(*segment),
        );
    }
    div()
        .flex()
        .flex_row()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .size(px(16.0))
                .rounded_full()
                .bg(theme.primary)
                .text_color(theme.primary_foreground)
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(number),
        )
        .child(text)
        .into_any_element()
}

impl OnboardingWindow {
    pub fn should_show(store: &ConfigStore) -> bool {
        let config = store.get();
        !config.onboarding.completed && !config.onboarding.skipped
    }

    pub fn open(cx: &mut App, store: std::sync::Arc<ConfigStore>) {
        registry::open_or_activate(WindowKind::Onboarding, cx, |cx| {
            let bounds = Bounds::centered(
                None,
                size(
                    px(crate::ui::chrome::ONBOARDING_WINDOW_WIDTH),
                    px(crate::ui::chrome::ONBOARDING_WINDOW_HEIGHT),
                ),
                cx,
            );
            cx.open_window_sync(
                crate::windows::app_window_options_with_lights(
                    bounds,
                    Some(size(
                        px(crate::ui::chrome::ONBOARDING_WINDOW_WIDTH),
                        px(crate::ui::chrome::ONBOARDING_WINDOW_HEIGHT),
                    )),
                    gpui::point(px(16.0), px(18.0)),
                ),
                |window, cx| {
                    let view = cx.new(|cx| Self {
                        store: store.clone(),
                        profile: OnboardingProfile::current(),
                        step: 0,
                        recording_shortcut: None,
                        scroll: ScrollHandle::new(),
                        permission_polling: false,
                        focus_handle: cx.focus_handle(),
                    });
                    let focus = view.read(cx).focus_handle.clone();
                    window.focus(&focus, cx);
                    crate::system::native::register_dock_window(
                        window.window_handle().window_id(),
                        cx,
                    );
                    view
                },
            )
            .ok()
            .map(|handle| handle.into())
        });
    }

    fn steps(&self) -> &'static [Step] {
        steps_for(self.profile)
    }

    fn current(&self) -> Step {
        let steps = self.steps();
        steps[self.step.min(steps.len() - 1)]
    }

    fn is_last_step(&self) -> bool {
        self.step + 1 >= self.steps().len()
    }

    #[cfg(all(feature = "parity", target_os = "macos", not(test)))]
    pub(crate) fn parity_step_index(&self) -> usize {
        self.step
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn parity_set_step(&mut self, step: usize, cx: &mut Context<Self>) {
        self.step = step.min(self.steps().len() - 1);
        cx.notify();
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn new_for_parity(
        store: std::sync::Arc<ConfigStore>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            store,
            profile: OnboardingProfile::current(),
            step: 0,
            recording_shortcut: None,
            scroll: ScrollHandle::new(),
            permission_polling: false,
            focus_handle: cx.focus_handle(),
        }
    }

    fn next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_last_step() {
            self.step += 1;
            if self.current() == Step::Permissions {
                self.start_permission_polling(window, cx);
            }
            cx.notify();
        }
    }

    fn start_permission_polling(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.permission_polling {
            return;
        }
        self.permission_polling = true;
        cx.spawn_in(window, async move |entity, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let Ok(keep_polling) = entity.update_in(cx, |this, _window, cx| {
                let keep_polling = this.current() == Step::Permissions;
                this.permission_polling = keep_polling;
                if keep_polling {
                    cx.notify();
                }
                keep_polling
            }) else {
                break;
            };
            if !keep_polling {
                break;
            }
        })
        .detach();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if self.step > 0 {
            self.step -= 1;
            cx.notify();
        }
    }

    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.store
            .update(|config| config.onboarding.completed = true);
        window.remove_window();
        registry::close(WindowKind::Onboarding, cx);
        cx.notify();
    }

    fn skip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.store.update(|config| config.onboarding.skipped = true);
        window.remove_window();
        registry::close(WindowKind::Onboarding, cx);
        cx.notify();
    }

    fn shortcut_value(&self, id: &str) -> String {
        let shortcuts = self.store.get().shortcuts.screenshot;
        match id {
            "onboarding-shortcut-window" => shortcuts.window,
            "onboarding-shortcut-screen" => shortcuts.screen,
            _ => shortcuts.area,
        }
    }

    fn set_shortcut(&mut self, id: &'static str, value: String, cx: &mut Context<Self>) {
        self.store.update(|config| match id {
            "onboarding-shortcut-window" => config.shortcuts.screenshot.window = value.clone(),
            "onboarding-shortcut-screen" => config.shortcuts.screenshot.screen = value.clone(),
            _ => config.shortcuts.screenshot.area = value.clone(),
        });
        self.recording_shortcut = None;
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.recording_shortcut else {
            return;
        };
        match event.keystroke.key.as_str() {
            "escape" => {
                self.recording_shortcut = None;
                cx.notify();
            }
            "backspace" => self.set_shortcut(id, String::new(), cx),
            _ => {
                // The onboarding fields are global accelerators, so a bare key is refused.
                if let Some(combination) = shortcut_input::combination_from(event, false) {
                    self.set_shortcut(id, combination, cx);
                }
            }
        }
    }

    fn welcome_step(&self, theme: &ThemeVars) -> gpui::AnyElement {
        let copy = welcome_copy(self.profile);
        div()
            .flex()
            .flex_col()
            .items_center()
            .text_center()
            .child(
                div().mb(px(16.0)).child(
                    crate::ui::app_icon::element(
                        px(chrome::ONBOARDING_ICON),
                        px(chrome::ONBOARDING_ICON_RADIUS),
                    )
                    .unwrap_or_else(|| {
                        div()
                            .size(px(chrome::ONBOARDING_ICON))
                            .rounded(px(chrome::ONBOARDING_ICON_RADIUS))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(theme.accent)
                            .text_color(theme.accent_foreground)
                            .child(icon_element("aperture", px(32.0)))
                            .into_any_element()
                    }),
                ),
            )
            .child(
                div()
                    .text_size(px(chrome::ONBOARDING_TITLE_SIZE))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Welcome to Poratake"),
            )
            .child(
                div()
                    .mt(px(8.0))
                    .text_size(px(chrome::ONBOARDING_BODY_SIZE))
                    .text_color(theme.muted_foreground)
                    .child("Your new screenshot tool"),
            )
            .child(
                div()
                    .mt(px(24.0))
                    .flex()
                    .flex_col()
                    .gap(px(chrome::ONBOARDING_CARD_GAP))
                    .w_full()
                    .child(feature_card(
                        "monitor",
                        copy.surface_title,
                        copy.surface_description,
                        crate::ui::colors::blue_500(1.0),
                        theme,
                    ))
                    .child(feature_card(
                        copy.capture_icon,
                        copy.capture_title,
                        copy.capture_description,
                        crate::ui::colors::purple_500(1.0),
                        theme,
                    )),
            )
            .into_any_element()
    }

    fn wayland_shortcuts_step(&self, theme: &ThemeVars) -> gpui::AnyElement {
        let mut fields = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .rounded(px(chrome::ONBOARDING_CARD_RADIUS))
            .bg(theme.muted_background)
            .p(px(chrome::ONBOARDING_CARD_PAD));

        for (index, (id, label, command)) in WAYLAND_SHORTCUT_INTENTS.into_iter().enumerate() {
            if index > 0 {
                fields = fields.child(div().h(px(1.0)).w_full().bg(theme.border));
            }
            fields = fields.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(chrome::ONBOARDING_BODY_SIZE))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(label),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .font_family(crate::ui::font::MONO_FONT)
                                    .text_size(px(chrome::ONBOARDING_HINT_SIZE))
                                    .text_color(theme.muted_foreground)
                                    .child(command),
                            ),
                    )
                    .child(
                        Button::new(id)
                            .variant(Variant::Secondary)
                            .recipe("neutral")
                            .recipe("compact")
                            .is_icon_only(true)
                            .aria_label(format!("Copy {label} command"))
                            .child(icon_element("copy", px(14.0)))
                            .on_press(move |_event, _window, cx| {
                                crate::system::clipboard::ClipboardService::write_text(
                                    cx,
                                    command.to_string(),
                                );
                            }),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .mb(px(16.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .child(
                        div()
                            .mb(px(16.0))
                            .size(px(chrome::ONBOARDING_ICON))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(theme.success_text.opacity(0.1))
                            .text_color(theme.success_text)
                            .child(icon_element("keyboard", px(32.0))),
                    )
                    .child(
                        div()
                            .text_size(px(chrome::ONBOARDING_TITLE_SIZE))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Compositor Shortcuts"),
                    )
                    .child(
                        div()
                            .mt(px(4.0))
                            .text_size(px(chrome::ONBOARDING_BODY_SIZE))
                            .text_color(theme.muted_foreground)
                            .child(
                                "Wayland does not expose global shortcuts to apps. Bind these CLI commands in your compositor:",
                            ),
                    ),
            )
            .child(fields)
            .child(
                div()
                    .mt(px(12.0))
                    .text_center()
                    .text_size(px(chrome::ONBOARDING_HINT_SIZE))
                    .text_color(theme.muted_foreground)
                    .child("Window capture, scroll capture, and desktop icon hiding are unavailable on Wayland."),
            )
            .into_any_element()
    }

    fn shortcuts_step(&self, theme: &ThemeVars, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.profile.is_wayland {
            return self.wayland_shortcuts_step(theme);
        }
        let mut fields = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .rounded(px(chrome::ONBOARDING_CARD_RADIUS))
            .bg(theme.muted_background)
            .p(px(chrome::ONBOARDING_CARD_PAD));

        for (index, (id, label)) in SHORTCUT_FIELDS.into_iter().enumerate() {
            if index > 0 {
                // A bare `border-t` divider inside the `space-y-1` flow, so the
                // surrounding gap already spaces it.
                fields = fields.child(div().h(px(1.0)).w_full().bg(theme.border));
            }
            let value = self.shortcut_value(id);
            fields = fields.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(px(chrome::ONBOARDING_BODY_SIZE))
                            .child(label),
                    )
                    .child(shortcut_input::render(
                        id,
                        &value,
                        false,
                        self.recording_shortcut == Some(id),
                        cx,
                        move |this, next, cx| this.set_shortcut(id, next, cx),
                    )),
            );
        }

        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .mb(px(16.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .child(
                        div()
                            .mb(px(16.0))
                            .size(px(chrome::ONBOARDING_ICON))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(theme.success_text.opacity(0.1))
                            .text_color(theme.success_text)
                            .child(icon_element("keyboard", px(32.0))),
                    )
                    .child(
                        div()
                            .text_size(px(chrome::ONBOARDING_TITLE_SIZE))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Set Your Shortcuts"),
                    )
                    .child(
                        div()
                            .mt(px(4.0))
                            .text_size(px(chrome::ONBOARDING_BODY_SIZE))
                            .text_color(theme.muted_foreground)
                            .child(
                                "Customize keyboard shortcuts for quick captures. Click to record a new shortcut.",
                            ),
                    ),
            )
            .child(fields)
            .child(
                div()
                    .mt(px(12.0))
                    .text_center()
                    .text_size(px(chrome::ONBOARDING_HINT_SIZE))
                    .text_color(theme.muted_foreground)
                    .child("You can change these anytime in Settings \u{2192} Shortcuts"),
            )
            .into_any_element()
    }

    fn disable_mac_shortcuts_step(&self, theme: &ThemeVars) -> gpui::AnyElement {
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .mb(px(16.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .child(
                        div()
                            .mb(px(16.0))
                            .size(px(chrome::ONBOARDING_ICON))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(crate::ui::colors::orange_500(0.1))
                            .text_color(crate::ui::colors::orange_500(1.0))
                            .child(icon_element("keyboard", px(32.0))),
                    )
                    .child(
                        div()
                            .text_size(px(chrome::ONBOARDING_TITLE_SIZE))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Disable macOS Screenshot Shortcuts"),
                    )
                    .child(
                        div()
                            .mt(px(4.0))
                            .text_size(px(chrome::ONBOARDING_BODY_SIZE))
                            .text_color(theme.muted_foreground)
                            .child("To use Poratake's shortcuts, disable the default macOS screenshot shortcuts first."),
                    ),
            )
            .child(
                div()
                    .rounded(px(chrome::ONBOARDING_CARD_RADIUS))
                    .bg(theme.muted_background)
                    .p(px(chrome::ONBOARDING_CARD_PAD))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .text_size(px(chrome::ONBOARDING_HINT_SIZE))
                    .text_color(theme.muted_foreground)
                    .child(shortcut_conflict_step(
                        "1",
                        &[("Click the button below to open Keyboard Settings", false)],
                        theme,
                    ))
                    .child(shortcut_conflict_step(
                        "2",
                        &[
                            ("Select ", false),
                            ("Screenshots", true),
                            (" in the left sidebar", false),
                        ],
                        theme,
                    ))
                    .child(shortcut_conflict_step(
                        "3",
                        &[
                            ("Uncheck ", false),
                            ("all screenshot shortcuts", true),
                            (" (⌘⇧3, ⌘⇧4, ⌘⇧5)", false),
                        ],
                        theme,
                    )),
            )
            .child(
                div().mt(px(12.0)).child(
                    crate::ui::rows::icon_text_button(
                        "onboarding-open-keyboard-settings",
                        "Open Keyboard Settings",
                        "external-link",
                        16.0,
                        8.0,
                    )
                    .variant(Variant::Secondary)
                    .recipe("neutral")
                    .full_width(true)
                        .on_press(|_event, _window, _cx| {
                            crate::system::permissions::open_keyboard_shortcut_preferences();
                        }),
                ),
            )
            .child(
                div()
                    .mt(px(12.0))
                    .text_center()
                    .text_size(px(chrome::ONBOARDING_HINT_SIZE))
                    .text_color(theme.muted_foreground)
                    .child("You can skip this step, but Poratake's shortcuts may conflict with macOS defaults."),
            )
            .into_any_element()
    }

    fn wayland_permissions_step(
        &self,
        screen_cast_ready: bool,
        theme: &ThemeVars,
    ) -> gpui::AnyElement {
        let portal_description = if screen_cast_ready {
            "xdg-desktop-portal ScreenCast is ready. Your desktop will show a screen-sharing prompt on first capture and reuse your selection afterward."
        } else {
            "Waiting for xdg-desktop-portal ScreenCast. Make sure a portal backend is active for screen and area capture on Wayland."
        };
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .mb(px(16.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .child(
                        div()
                            .mb(px(16.0))
                            .size(px(chrome::ONBOARDING_ICON))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(theme.accent.opacity(0.1))
                            .text_color(theme.accent)
                            .child(icon_element("shield", px(32.0))),
                    )
                    .child(
                        div()
                            .text_size(px(chrome::ONBOARDING_TITLE_SIZE))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Wayland Permissions"),
                    )
                    .child(
                        div()
                            .mt(px(4.0))
                            .text_size(px(chrome::ONBOARDING_BODY_SIZE))
                            .text_color(theme.muted_foreground)
                            .child("Wayland manages capture access through xdg-desktop-portal"),
                    ),
            )
            .child(status_card(
                "monitor",
                "ScreenCast Portal",
                portal_description,
                screen_cast_ready,
                theme,
            ))
            .child(div().h(px(12.0)))
            .child(feature_card(
                "info",
                "Supported Wayland Features",
                "Screen and area captures, recordings, OCR, QR scanning, timer capture, freeze screen, and editors run via Wayland portals; window capture, scroll capture, and desktop icon hiding stay disabled.",
                crate::ui::colors::blue_500(1.0),
                theme,
            ))
            .into_any_element()
    }

    fn permissions_step(&self, theme: &ThemeVars) -> gpui::AnyElement {
        if self.profile.is_wayland {
            return self.wayland_permissions_step(wayland_screen_cast_ready(), theme);
        }
        let screen = crate::system::permissions::screen_recording_granted();
        let accessibility = crate::system::permissions::accessibility_granted();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .mb(px(16.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .child(
                        div()
                            .mb(px(16.0))
                            .size(px(chrome::ONBOARDING_ICON))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(theme.accent.opacity(0.1))
                            .text_color(theme.accent)
                            .child(icon_element("shield", px(32.0))),
                    )
                    .child(
                        div()
                            .text_size(px(chrome::ONBOARDING_TITLE_SIZE))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Setup Permissions"),
                    )
                    .child(
                        div()
                            .mt(px(4.0))
                            .text_size(px(chrome::ONBOARDING_BODY_SIZE))
                            .text_color(theme.muted_foreground)
                            .child("Poratake needs these permissions to work properly"),
                    ),
            )
            .child(permission_card(
                "monitor",
                "Screen Recording",
                "Required to capture screenshots of your screen",
                screen,
                "onboarding-screen-recording",
                crate::system::permissions::open_screen_recording_preferences,
                theme,
            ))
            .child(div().h(px(12.0)))
            .child(permission_card(
                "accessibility",
                "Accessibility",
                "Required to hide desktop icons when capturing",
                accessibility,
                "onboarding-accessibility",
                crate::system::permissions::open_accessibility_preferences,
                theme,
            ))
            .into_any_element()
    }
}

fn wayland_screen_cast_ready() -> bool {
    #[cfg(target_os = "linux")]
    {
        crate::system::linux_session::capabilities().screen_cast
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

fn status_card(
    icon: &'static str,
    title: &'static str,
    description: &'static str,
    ready: bool,
    theme: &ThemeVars,
) -> gpui::AnyElement {
    let status = if ready { "check" } else { "clock" };
    let status_color = if ready {
        theme.success_text
    } else {
        theme.muted_foreground
    };
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(12.0))
        .rounded(px(chrome::ONBOARDING_CARD_RADIUS))
        .bg(theme.muted_background)
        .p(px(chrome::ONBOARDING_CARD_PAD))
        .child(
            div()
                .size(px(32.0))
                .flex_shrink_0()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.accent.opacity(0.1))
                .text_color(theme.accent)
                .child(icon_element(icon, px(16.0))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(chrome::ONBOARDING_BODY_SIZE))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(
                            div()
                                .size(px(20.0))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(status_color.opacity(0.2))
                                .text_color(status_color)
                                .child(icon_element(status, px(12.0))),
                        ),
                )
                .child(
                    div()
                        .mt(px(2.0))
                        .text_size(px(chrome::ONBOARDING_HINT_SIZE))
                        .text_color(theme.muted_foreground)
                        .child(description),
                ),
        )
        .into_any_element()
}

fn feature_card(
    icon: &'static str,
    title: &'static str,
    description: &'static str,
    tint: gpui::Hsla,
    theme: &ThemeVars,
) -> gpui::AnyElement {
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(12.0))
        .rounded(px(chrome::ONBOARDING_CARD_RADIUS))
        .bg(theme.muted_background)
        .p(px(chrome::ONBOARDING_CARD_PAD))
        .text_left()
        .child(
            div()
                .size(px(32.0))
                .flex_shrink_0()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(tint.opacity(0.1))
                .text_color(tint)
                .child(icon_element(icon, px(16.0))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(chrome::ONBOARDING_BODY_SIZE))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(title),
                )
                .child(
                    div()
                        .mt(px(2.0))
                        .text_size(px(chrome::ONBOARDING_HINT_SIZE))
                        .text_color(theme.muted_foreground)
                        .child(description),
                ),
        )
        .into_any_element()
}

fn permission_card(
    icon: &'static str,
    title: &'static str,
    description: &'static str,
    granted: bool,
    id: &'static str,
    open: fn(),
    theme: &ThemeVars,
) -> gpui::AnyElement {
    let status = if granted { "check" } else { "x" };
    let status_color = if granted {
        theme.success_text
    } else {
        theme.destructive
    };
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(12.0))
        .rounded(px(chrome::ONBOARDING_CARD_RADIUS))
        .bg(theme.muted_background)
        .p(px(chrome::ONBOARDING_CARD_PAD))
        .child(
            div()
                .size(px(32.0))
                .flex_shrink_0()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.accent.opacity(0.1))
                .text_color(theme.accent)
                .child(icon_element(icon, px(16.0))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(chrome::ONBOARDING_BODY_SIZE))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(
                            div()
                                .size(px(20.0))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(status_color.opacity(0.2))
                                .text_color(status_color)
                                .child(icon_element(status, px(12.0))),
                        ),
                )
                .child(
                    div()
                        .mt(px(2.0))
                        .text_size(px(chrome::ONBOARDING_HINT_SIZE))
                        .text_color(theme.muted_foreground)
                        .child(description),
                )
                .when(!granted, |el| {
                    el.child(
                        div().mt(px(12.0)).child(
                            Button::new(id)
                                .variant(Variant::Secondary)
                                .recipe("neutral")
                                .height(px(36.0))
                                .label("Open System Preferences")
                                .on_press(move |_event, _window, _cx| open()),
                        ),
                    )
                }),
        )
        .into_any_element()
}

fn step_indicator(current: usize, total: usize, theme: &ThemeVars) -> gpui::AnyElement {
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(8.0));
    for position in 0..total {
        let color = if position == current {
            theme.accent
        } else if position < current {
            theme.accent.opacity(0.5)
        } else {
            theme.default
        };
        let phase = if position == current {
            "current"
        } else if position < current {
            "past"
        } else {
            "upcoming"
        };
        row = row.child(
            div()
                .id(SharedString::from(format!(
                    "onboarding-dot-{position}-{phase}"
                )))
                .size(px(chrome::ONBOARDING_DOT))
                .rounded_full()
                .bg(color)
                .with_animation(
                    ElementId::Name(format!("onboarding-dot-fade-{position}-{phase}").into()),
                    Animation::new(std::time::Duration::from_millis(
                        crate::ui::primitives::OVERLAY_ENTER_MS,
                    ))
                    .with_easing(crate::ui::primitives::ease_out()),
                    |dot, delta| dot.opacity(delta.max(0.01)),
                ),
        );
    }
    row.into_any_element()
}

impl Render for OnboardingWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = active_theme(cx);
        let step = self.current();
        let content = match step {
            Step::Welcome => self.welcome_step(&theme),
            Step::DisableMacShortcuts => self.disable_mac_shortcuts_step(&theme),
            Step::Shortcuts => self.shortcuts_step(&theme, cx),
            Step::Permissions => self.permissions_step(&theme),
        };
        let permissions_blocked = self.profile.is_macos
            && step == Step::Permissions
            && !(crate::system::permissions::screen_recording_granted()
                && crate::system::permissions::accessibility_granted());

        let mut actions = div().flex().flex_row().w_full().gap(px(8.0));
        if self.step > 0 {
            actions = actions.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(|| "onboarding-back".into())
                    .child(
                        crate::ui::rows::icon_text_button(
                            "onboarding-back",
                            "Back",
                            "chevron-left",
                            chrome::TOOL_BUTTON_ICON,
                            4.0,
                        )
                        .variant(Variant::Ghost)
                        .recipe("ghost")
                        .height(px(36.0))
                        .full_width(true)
                        .on_press(cx.listener(|this, _event, _window, cx| this.back(cx))),
                    ),
            );
        }
        actions = actions.child(if self.is_last_step() {
            div()
                .flex_1()
                .min_w_0()
                .debug_selector(|| "onboarding-continue".into())
                .child(
                    Button::new("onboarding-continue")
                        .variant(Variant::Primary)
                        .height(px(36.0))
                        .label("Get Started")
                        .is_disabled(permissions_blocked)
                        .full_width(true)
                        .on_press(cx.listener(|this, _event, window, cx| this.finish(window, cx))),
                )
        } else {
            div()
                .flex_1()
                .min_w_0()
                .debug_selector(|| "onboarding-next".into())
                .child(
                    Button::new("onboarding-next")
                        .variant(Variant::Tertiary)
                        .recipe("neutral")
                        .height(px(36.0))
                        .label("Next")
                        .content(|_| {
                            crate::ui::primitives::icon_label(
                                "chevron-right",
                                "Next".into(),
                                px(chrome::TOOL_BUTTON_ICON),
                                px(4.0),
                                true,
                            )
                        })
                        .full_width(true)
                        .on_press(cx.listener(|this, _event, window, cx| this.next(window, cx))),
                )
        });

        let content = crate::ui::font::root()
            .id("onboarding-window")
            .key_context("Onboarding")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key))
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(crate::ui::window_controls::drag_strip(
                theme.background,
                window,
                cx,
                &theme,
            ))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("onboarding-body")
                            .track_scroll(&self.scroll)
                            .flex()
                            .flex_col()
                            .size_full()
                            .overflow_y_scroll()
                            .p(px(24.0))
                            .child(div().flex_1().child(content))
                            .child(
                                div()
                                    .mt(px(24.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(16.0))
                                    .child(step_indicator(self.step, self.steps().len(), &theme))
                                    .child(actions)
                                    .child(
                                        Button::new("onboarding-skip")
                                            .variant(Variant::Ghost)
                                            .height(px(36.0))
                                            .label("Skip for now")
                                            .full_width(true)
                                            .recipe("muted")
                                            .on_press(cx.listener(|this, _event, window, cx| {
                                                this.skip(window, cx)
                                            })),
                                    ),
                            ),
                    )
                    .child(crate::windows::scrollbars::app_vertical(
                        "onboarding-body-scrollbar",
                        &self.scroll,
                    )),
            );
        crate::ui::window_root::focus_root(content, window, cx)
    }
}

impl ShortcutRecorder for OnboardingWindow {
    fn start_recording_shortcut(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.recording_shortcut = Some(id);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_windows_flow_is_welcome_then_shortcuts() {
        assert_eq!(WINDOWS_STEPS, [Step::Welcome, Step::Shortcuts]);
    }

    #[test]
    fn the_macos_flow_includes_shortcut_and_permission_setup() {
        assert_eq!(
            MAC_STEPS,
            [
                Step::Welcome,
                Step::DisableMacShortcuts,
                Step::Shortcuts,
                Step::Permissions
            ]
        );
    }

    #[test]
    fn every_shortcut_field_has_a_distinct_id() {
        let ids: Vec<&str> = SHORTCUT_FIELDS.iter().map(|(id, _)| *id).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len());
    }

    #[test]
    fn the_wayland_flow_omits_macos_steps_and_includes_portal_permissions() {
        let profile = OnboardingProfile::wayland();
        assert_eq!(
            steps_for(profile),
            [Step::Welcome, Step::Shortcuts, Step::Permissions]
        );
        let copy = welcome_copy(profile);
        assert!(copy.surface_title.contains("System Tray"));
        assert!(!copy.surface_description.contains("Menu Bar"));
        assert!(copy.capture_description.contains("xdg-desktop-portal"));
        assert!(copy.capture_description.contains("Wayland compositor"));
        assert!(!copy.capture_description.contains("window"));
    }

    #[herogpui::test]
    fn wayland_onboarding_renders_without_macos_or_x11_shortcut_copy(
        cx: &mut gpui::TestAppContext,
    ) {
        use herogpui::test::TestWindowExt;

        let path = crate::util::test_paths::unique_temp("poratake-onboarding-wayland-test.json");
        let _ = std::fs::remove_file(&path);
        let store = std::sync::Arc::new(ConfigStore::load_at(path.clone()).expect("store"));
        let (view, visual) = herogpui::test::open_window(cx, |_, cx| {
            crate::theme::vars::init_theme(
                cx,
                crate::theme::presets::ThemeMode::Dark,
                crate::theme::presets::DEFAULT_THEME_ID,
            );
            OnboardingWindow {
                store: store.clone(),
                profile: OnboardingProfile::wayland(),
                step: 0,
                recording_shortcut: None,
                scroll: ScrollHandle::new(),
                permission_polling: false,
                focus_handle: cx.focus_handle(),
            }
        });
        visual.simulate_resize(gpui::size(px(520.0), px(680.0)));
        visual.settle();
        assert_eq!(view.read_with(visual, |v, _| v.current()), Step::Welcome);
        assert!(!view.read_with(visual, |v, _| v.is_last_step()));

        visual.click("onboarding-next");
        assert_eq!(view.read_with(visual, |v, _| v.current()), Step::Shortcuts);

        visual.click("onboarding-next");
        assert_eq!(
            view.read_with(visual, |v, _| v.current()),
            Step::Permissions
        );
        assert!(view.read_with(visual, |v, _| v.is_last_step()));

        let finish_center = visual.expect("onboarding-continue").center();
        visual.simulate_mouse_move(finish_center, None, gpui::Modifiers::none());
        visual.simulate_mouse_down(
            finish_center,
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        visual.simulate_mouse_up(
            finish_center,
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        assert!(store.get().onboarding.completed);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn onboarding_is_hidden_once_it_is_completed_or_skipped() {
        let path = crate::util::test_paths::unique_temp("poratake-onboarding-test.json");
        let _ = std::fs::remove_file(&path);
        let store = ConfigStore::load_at(path.clone()).expect("store");
        assert!(OnboardingWindow::should_show(&store));

        store.update(|config| config.onboarding.skipped = true);
        assert!(!OnboardingWindow::should_show(&store));

        store.update(|config| {
            config.onboarding.skipped = false;
            config.onboarding.completed = true;
        });
        assert!(!OnboardingWindow::should_show(&store));
        let _ = std::fs::remove_file(&path);
    }
}
