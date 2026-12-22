use gpui::{div, prelude::*, px, AnyElement, Context, SharedString, Styled, Window};
use herogpui::components::{TabItem, Tabs};
use herogpui::gpui;

use crate::capture::all_in_one::{Choices, Mode, Target};
use crate::capture::overlay::AreaOverlay;
use crate::system::capabilities::{is_supported, Feature};
use crate::theme::vars::ThemeVars;
use crate::ui::chrome;
use crate::ui::icon::icon_element;
use crate::ui::menu::{MenuBuilder, MenuHandle, MenuItem, MenuPlacement};
use crate::ui::toolbar;

const COLOR_LABEL: &str = "Pick color";
const SCREENSHOT_SETTINGS_LABEL: &str = "Screenshot settings";
const VIDEO_SETTINGS_LABEL: &str = "Video settings";
const CLOSE_LABEL: &str = "Close";
const MODE_TABS_ID: &str = "all-in-one-mode";
const TARGET_MENU_ID: &str = "all-in-one-target";
const TARGET_MENU_MIN_WIDTH: f32 = 160.0;
const TARGET_ICON_GAP: f32 = 4.0;
const TARGET_ICON_GROUP_WIDTH: f32 =
    chrome::TOOL_BUTTON_ICON + TARGET_ICON_GAP + chrome::OVERLAY_TARGET_CHEVRON;

pub fn render(
    choices: Choices,
    menu: &MenuHandle,
    settings_open: bool,
    theme: &ThemeVars,
    cx: &mut Context<AreaOverlay>,
) -> AnyElement {
    let recording_enabled = is_supported(Feature::Recording);
    let ocr_enabled = is_supported(Feature::Ocr);
    let color_picker_enabled = is_supported(Feature::ColorPicker);

    let mut items = Vec::new();
    for mode in [Mode::Screenshot, Mode::Record] {
        if mode == Mode::Record && !recording_enabled {
            continue;
        }
        items.push(
            TabItem::new(mode.id(), mode.label())
                .trigger(mode_trigger(mode, choices.mode == mode, theme))
                .width(px(chrome::OVERLAY_BUTTON_SIZE))
                .height(px(chrome::OVERLAY_BUTTON_SIZE))
                .padding_x(px(0.0)),
        );
    }
    let group_width = px(mode_group_width(items.len()));
    let selected = match choices.mode {
        Mode::Ocr => "",
        mode => mode.id(),
    };
    let modes = Tabs::new(MODE_TABS_ID, items, Mode::Screenshot.id())
        .selected_key(selected)
        .radius(px(chrome::OVERLAY_BUTTON_RADIUS))
        .list_bg(theme.field_background)
        .indicator_bg(theme.row_active)
        .indicator_shadow(false)
        .list_padding(px(0.0))
        .hover_fill(false)
        .w(group_width)
        .flex_none()
        .on_selection_change(cx.listener(move |this, key: &SharedString, window, cx| {
            this.close_all_in_one_menu(window, cx);
            this.set_all_in_one_mode(Mode::parse(key), cx);
        }));

    let surface = toolbar::capture_bar(theme);
    #[cfg(feature = "parity")]
    let surface = surface.on_children_prepainted(|bounds, _, _| {
        crate::ui::parity::record("all-in-one-controls", bounds);
    });
    let bar = toolbar::overlay_row(chrome::OVERLAY_TOOLBAR_TOP).child(
        surface
            .on_mouse_down(gpui::MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            })
            .child(modes)
            .when(choices.mode != Mode::Ocr, |el| {
                el.child(target_menu(choices, menu, cx))
            })
            .child(toolbar::group_divider(theme))
            .when(ocr_enabled, |el| {
                el.child(toolbar_button(
                    "all-in-one-ocr",
                    Mode::Ocr.icon(),
                    Mode::Ocr.label(),
                    choices.mode == Mode::Ocr,
                    theme,
                    |this, window, cx| {
                        this.close_all_in_one_menu(window, cx);
                        this.set_all_in_one_mode(Mode::Ocr, cx);
                    },
                    cx,
                ))
            })
            .when(color_picker_enabled, |el| {
                el.child(toolbar_button(
                    "all-in-one-pick-color",
                    "pipette",
                    COLOR_LABEL,
                    false,
                    theme,
                    |this, window, cx| {
                        this.start_color_picker(window, cx);
                    },
                    cx,
                ))
            })
            .when(choices.mode != Mode::Ocr, |el| {
                let (id, label) = match choices.mode {
                    Mode::Record => ("all-in-one-video-settings", VIDEO_SETTINGS_LABEL),
                    _ => ("all-in-one-screenshot-settings", SCREENSHOT_SETTINGS_LABEL),
                };
                el.child(toolbar_button(
                    id,
                    "sliders-horizontal",
                    label,
                    settings_open,
                    theme,
                    |this, window, cx| {
                        this.toggle_capture_settings(window, cx);
                    },
                    cx,
                ))
            })
            .child(toolbar::group_divider(theme))
            .child(toolbar_button(
                "all-in-one-close",
                "x",
                CLOSE_LABEL,
                false,
                theme,
                |_this, window, cx| {
                    crate::capture::overlay::dismiss(window, cx);
                },
                cx,
            )),
    );
    bar.into_any_element()
}

pub(super) fn tooltip_visible(window: &mut Window, cx: &mut gpui::App) -> bool {
    window.with_id(
        std::any::type_name::<herogpui::components::Tooltip>(),
        |window| {
            [
                Mode::Ocr.label(),
                COLOR_LABEL,
                SCREENSHOT_SETTINGS_LABEL,
                VIDEO_SETTINGS_LABEL,
                CLOSE_LABEL,
            ]
            .into_iter()
            .any(|key| {
                let state = window
                    .use_keyed_state(key, cx, |_, _| herogpui::components::TooltipHover::closed());
                let state = state.read(cx);
                state.is_open() || state.is_focus_open()
            })
        },
    )
}

fn mode_group_width(count: usize) -> f32 {
    count as f32 * chrome::OVERLAY_BUTTON_SIZE
}

fn mode_trigger(mode: Mode, active: bool, theme: &ThemeVars) -> AnyElement {
    let resting = if active {
        theme.foreground
    } else {
        theme.muted_foreground
    };
    let hovered = theme.foreground;
    div()
        .size(px(chrome::OVERLAY_BUTTON_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .text_color(resting)
        .when(!active, |el| {
            el.hover(move |style| style.text_color(hovered))
        })
        .child(icon_element(mode.icon(), px(chrome::TOOL_BUTTON_ICON)))
        .into_any_element()
}

fn toolbar_button(
    id: &'static str,
    icon: &'static str,
    tooltip: &'static str,
    selected: bool,
    theme: &ThemeVars,
    on_click: impl Fn(&mut AreaOverlay, &mut Window, &mut Context<AreaOverlay>) + 'static,
    cx: &mut Context<AreaOverlay>,
) -> AnyElement {
    div()
        .flex_shrink_0()
        .debug_selector(move || id.to_string())
        .child(toolbar::tooltip_button_at(
            toolbar::selected_icon(id, icon, selected, theme, tooltip),
            herogpui::components::TooltipPlacement::Bottom,
            tooltip,
            cx,
            on_click,
        ))
        .into_any_element()
}

fn target_menu_placement() -> MenuPlacement {
    MenuPlacement::below(TARGET_MENU_ID).min_width(px(TARGET_MENU_MIN_WIDTH))
}

fn target_menu(choices: Choices, menu: &MenuHandle, cx: &mut Context<AreaOverlay>) -> AnyElement {
    let handle = menu.clone();
    let owner = cx.entity().downgrade();
    let entries = {
        let mut builder = MenuBuilder::new();
        for target in Target::ALL {
            if !target.is_supported() {
                continue;
            }
            builder = builder.item(
                MenuItem::new(target.label())
                    .icon(target.icon())
                    .trailing_check(choices.target == target)
                    .on_select({
                        let owner = cx.entity().downgrade();
                        move |window, app| {
                            if let Some(owner) = owner.upgrade() {
                                owner.update(app, |this, cx| {
                                    this.set_all_in_one_target(target, cx);
                                    this.finish_all_in_one_target_selection(window, cx);
                                });
                            }
                        }
                    }),
            );
        }
        builder.build()
    };

    div()
        .relative()
        .flex()
        .child(
            herogpui::components::Button::new(TARGET_MENU_ID)
                .aria_label("Capture target")
                .variant(herogpui::Variant::Ghost)
                .recipe("overlay-trigger")
                .child(
                    div()
                        .flex()
                        .items_center()
                        .w(px(TARGET_ICON_GROUP_WIDTH))
                        .gap(px(TARGET_ICON_GAP))
                        .child(icon_element(
                            choices.target.icon(),
                            px(chrome::TOOL_BUTTON_ICON),
                        ))
                        .child(icon_element(
                            "chevron-down",
                            px(chrome::OVERLAY_TARGET_CHEVRON),
                        )),
                )
                .on_press(move |event, window, cx| {
                    let focus = window.focused(cx);
                    if let Some(owner) = owner.upgrade() {
                        owner.update(cx, |this, cx| {
                            this.close_capture_settings(cx);
                            this.set_all_in_one_menu_focus(focus);
                        });
                    }
                    if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                        let handle = handle.clone();
                        let entries = entries.clone();
                        let placement = target_menu_placement();
                        window.defer(cx, move |window, cx| {
                            handle.toggle(placement, entries, window, cx);
                        });
                    } else {
                        handle.toggle(target_menu_placement(), entries.clone(), window, cx);
                    }
                    cx.stop_propagation();
                }),
        )
        .child(menu.render_dropdown(TARGET_MENU_ID, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mode_tabs_tile_the_tray_edge_to_edge() {
        assert_eq!(mode_group_width(1), chrome::OVERLAY_BUTTON_SIZE);
        assert_eq!(mode_group_width(2), 64.0);
        assert_eq!(
            chrome::OVERLAY_BAR_HEIGHT,
            chrome::OVERLAY_BUTTON_SIZE
                + chrome::OVERLAY_SURFACE_PADDING * 2.0
                + chrome::OVERLAY_BORDER_WIDTH * 2.0
        );
    }

    #[test]
    fn target_icon_group_has_a_fixed_centered_footprint() {
        assert_eq!(
            chrome::OVERLAY_TARGET_TRIGGER_WIDTH
                - chrome::OVERLAY_TARGET_TRIGGER_PAD_X * 2.0
                - TARGET_ICON_GROUP_WIDTH,
            4.0
        );
    }
}
