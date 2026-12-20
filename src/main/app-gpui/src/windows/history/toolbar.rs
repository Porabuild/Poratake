use gpui::{div, prelude::*, px, AnyElement, Context, ElementId, SharedString, Styled};
use herogpui::gpui;

use crate::theme::vars::ThemeVars;
use crate::ui::chrome;
use crate::ui::icon::icon_element;
use crate::ui::icon_button;
use crate::ui::toolbar;
use crate::windows::history::model::{HistoryFilter, HistoryLayout, HistorySortOrder};
use crate::windows::history::HistoryWindow;
use herogpui::components::{InputState, SearchField, Variant};

const TAB_HEIGHT: f32 = chrome::HISTORY_CHIP_HEIGHT;
const TAB_PAD_X: f32 = 6.0;
const HEADER_ACTION_PAD_X: f32 = 8.0;
const HEADER_PAD_X: f32 = 14.0;
const HEADER_PAD_TOP: f32 = 12.0;
const HEADER_PAD_BOTTOM: f32 = 8.0;
const TOOLBAR_PAD_BOTTOM: f32 = 8.0;
const TOOLBAR_GAP: f32 = 10.0;

pub fn header(
    has_items: bool,
    compact: bool,
    theme: &ThemeVars,
    cx: &mut Context<HistoryWindow>,
) -> AnyElement {
    let mut actions = div()
        .debug_selector(|| "history-header-actions".to_string())
        .flex()
        .items_center()
        .gap(px(4.0))
        .h(px(chrome::HISTORY_ACTION_SIZE));

    if has_items {
        actions = actions.child(
            crate::ui::rows::icon_text_button(
                "history-clear-all",
                "Clear All",
                "trash-2",
                chrome::HISTORY_CHIP_ICON,
                chrome::HISTORY_CHIP_ICON_GAP,
            )
            .variant(Variant::Ghost)
            .recipe("compact")
            .recipe("muted-action")
            .padding_x(px(HEADER_ACTION_PAD_X))
            .on_press(cx.listener(|this, _event, _window, cx| this.clear_all(cx))),
        );
    }

    let settings_name = "Settings";
    actions = actions.child(toolbar::tooltip_button_at(
        icon_button::compact_muted("history-open-settings", "settings", settings_name),
        herogpui::components::TooltipPlacement::BottomEnd,
        settings_name,
        cx,
        |this, window, cx| this.open_settings(window, cx),
    ));

    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .px(px(if compact { 4.0 } else { HEADER_PAD_X }))
        .pt(px(HEADER_PAD_TOP))
        .pb(px(HEADER_PAD_BOTTOM))
        .child(
            div()
                .debug_selector(|| "history-title".to_string())
                .text_size(px(chrome::HISTORY_TITLE_SIZE))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child("History"),
        )
        .child(actions)
        .into_any_element()
}

pub fn toolbar(
    filter: HistoryFilter,
    order: HistorySortOrder,
    layout: HistoryLayout,
    search: gpui::Entity<InputState>,
    compact: bool,
    theme: &ThemeVars,
    cx: &mut Context<HistoryWindow>,
) -> AnyElement {
    let mut filters = div()
        .debug_selector(|| "history-filters".to_string())
        .flex()
        .flex_wrap()
        .max_w_full()
        .items_center()
        .gap(px(2.0));

    for option in HistoryFilter::ALL {
        let active = filter == option;
        let mut button = icon_button::chip(
            ElementId::Name(SharedString::from(format!(
                "history-filter-{}",
                option.as_str()
            ))),
            active,
        )
        .variant(Variant::Ghost)
        .label(option.label())
        .height(px(TAB_HEIGHT))
        .padding_x(px(TAB_PAD_X))
        .radius(px(chrome::RADIUS_3XL))
        .font_weight(if active {
            gpui::FontWeight::MEDIUM
        } else {
            gpui::FontWeight::NORMAL
        })
        .when(active, |el| {
            el.bg(theme.sidebar_row_active)
                .hover_bg(theme.sidebar_row_active)
                .text_color(theme.foreground)
        })
        .when(!active, |el| {
            el.recipe("muted-action").hover_bg(theme.sidebar_row_hover)
        })
        .on_press(cx.listener(move |this, _event, _window, cx| {
            this.set_filter(option, cx);
        }));
        if let Some(icon) = option.icon() {
            let label = SharedString::from(option.label());
            button = button.content(move |_| {
                crate::ui::primitives::icon_label(
                    icon,
                    label.clone(),
                    px(chrome::HISTORY_CHIP_ICON),
                    px(chrome::HISTORY_CHIP_ICON_GAP),
                    false,
                )
            });
        }
        filters = filters.child(
            div()
                .debug_selector(move || format!("history-filter-{}", option.as_str()))
                .child(button),
        );
    }

    let sort_tooltip = order.tooltip();
    let layout_tooltip = layout.toggle_tooltip();
    let actions = div()
        .debug_selector(|| "history-toolbar-actions".to_string())
        .flex()
        .items_center()
        .gap(px(2.0))
        .child(toolbar::tooltip_button(
            icon_button::chip_icon("history-sort", "arrow-up-down", sort_tooltip),
            sort_tooltip,
            cx,
            |this, _window, cx| this.toggle_sort_order(cx),
        ))
        .child(toolbar::tooltip_button(
            icon_button::chip_icon("history-layout", layout.toggle_icon(), layout_tooltip),
            layout_tooltip,
            cx,
            |this, _window, cx| this.toggle_layout(cx),
        ));
    #[cfg(feature = "parity")]
    let actions = actions.on_children_prepainted(|bounds, _, _| {
        crate::ui::parity::record("history-actions", bounds);
    });
    let search_field = SearchField::new(search)
        .placeholder("Search captures…")
        .search_icon(icon_element("search", px(14.0)))
        .clear_icon(icon_element("x", px(12.0)))
        .full_width()
        .recipe("compact");

    div()
        .flex()
        .flex_col()
        .gap(px(if compact { 4.0 } else { TOOLBAR_GAP }))
        .px(px(if compact { 4.0 } else { HEADER_PAD_X }))
        .pb(px(if compact { 4.0 } else { TOOLBAR_PAD_BOTTOM }))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(chrome::TITLE_BAR_GAP))
                .child(filters)
                .child(actions),
        )
        .child(
            div()
                .debug_selector(|| "history-search".to_string())
                .w_full()
                .child(search_field),
        )
        .into_any_element()
}

pub fn empty_state(
    icon_size: f32,
    title: impl Into<SharedString>,
    subtitle: Option<&'static str>,
    theme: &ThemeVars,
) -> AnyElement {
    let mut column = div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .size_full()
        .text_color(theme.muted_foreground)
        .child(crate::ui::icon::icon_element("image-off", px(icon_size)))
        .child(
            div()
                .text_size(px(chrome::HISTORY_TITLE_SIZE))
                .child(title.into()),
        );

    if let Some(subtitle) = subtitle {
        column = column.child(
            div()
                .text_size(px(chrome::ONBOARDING_HINT_SIZE))
                .child(subtitle),
        );
    }

    column.into_any_element()
}
