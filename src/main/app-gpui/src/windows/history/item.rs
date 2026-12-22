use std::path::PathBuf;

use gpui::{
    div, img, prelude::*, px, AnyElement, App, Context, ElementId, ObjectFit, SharedString, Styled,
    WeakEntity, Window,
};
use herogpui::gpui;

use crate::history_store::{HistoryItem, HistoryItemType};
use crate::theme::vars::ThemeVars;
use crate::ui::chrome;
use crate::ui::colors::{black, transparent, white};
use crate::ui::icon::icon_element;
use crate::ui::icon_button;
use crate::ui::menu::{MenuBuilder, MenuEntry, MenuItem};
use crate::video::project::RecordingFeatures;
use crate::windows::history::model::format_relative_time;
use crate::windows::history::HistoryWindow;
use herogpui::components::{Button, TooltipPlacement, Variant};

const LIST_THUMB_WIDTH: f32 = 80.0;
const LIST_THUMB_HEIGHT: f32 = 48.0;
const LIST_COMPACT_WIDTH: f32 = 320.0;
const LIST_META_MIN_WIDTH: f32 = 90.0;
const LIST_ROW_PADDING: f32 = 8.0;
const LIST_ROW_GAP: f32 = 12.0;
const LIST_ACTION_WIDTH: f32 = 28.0;
/// `h-4 w-4` in the grid card, `h-3 w-3` in the list row.
const GRID_SPINNER: f32 = 16.0;
const LIST_SPINNER: f32 = 12.0;

pub struct ItemView<'a> {
    pub item: &'a HistoryItem,
    pub index: usize,
    pub selected: bool,
    pub hovered: bool,
    pub loading: bool,
    pub thumbnail: Option<PathBuf>,
    pub features: RecordingFeatures,
    pub now_ms: i64,
    pub polish_available: bool,
    pub theme: &'a ThemeVars,
}

impl ItemView<'_> {
    fn is_video(&self) -> bool {
        self.item.r#type == HistoryItemType::Video
    }

    fn element_id(&self, prefix: &str) -> ElementId {
        ElementId::Name(SharedString::from(format!("{prefix}-{}", self.item.id)))
    }

    fn feature_icons(&self) -> Vec<&'static str> {
        let mut icons = Vec::new();
        if self.features.has_mic {
            icons.push("mic");
        }
        if self.features.has_system_audio {
            icons.push("volume-2");
        }
        if self.features.has_camera {
            icons.push("video");
        }
        if self.features.has_cursor {
            icons.push("mouse-pointer-2");
        }
        icons
    }

    fn thumbnail_element(
        &self,
        width: f32,
        height: f32,
        radius: f32,
        top_only: bool,
    ) -> AnyElement {
        let apply_radius = |el: gpui::Div| {
            if top_only {
                el.rounded_tl(px(radius)).rounded_tr(px(radius))
            } else {
                el.rounded(px(radius))
            }
        };
        if self.loading {
            let spinner = if width > LIST_THUMB_WIDTH {
                GRID_SPINNER
            } else {
                LIST_SPINNER
            };
            return apply_radius(
                div()
                    .w(px(width))
                    .h(px(height))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(self.theme.muted_background)
                    .text_color(self.theme.muted_foreground)
                    .child(crate::ui::icon::spinner_element(
                        ElementId::Name(SharedString::from(format!(
                            "history-spinner-{}",
                            self.item.id
                        ))),
                        px(spinner),
                    )),
            )
            .into_any_element();
        }
        match &self.thumbnail {
            Some(path) => {
                let image = img(path.clone())
                    .w(px(width))
                    .h(px(height))
                    .object_fit(ObjectFit::Cover);
                let image = if top_only {
                    image.rounded_tl(px(radius)).rounded_tr(px(radius))
                } else {
                    image.rounded(px(radius))
                };
                image.into_any_element()
            }
            None => apply_radius(
                div()
                    .w(px(width))
                    .h(px(height))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(self.theme.muted_background)
                    .text_size(px(chrome::HISTORY_ITEM_TEXT))
                    .text_color(self.theme.muted_foreground)
                    .child("No preview"),
            )
            .into_any_element(),
        }
    }
}

fn selection_shadow(color: gpui::Hsla) -> Vec<gpui::BoxShadow> {
    let ring = |color: gpui::Hsla, spread: f32| gpui::BoxShadow {
        color,
        offset: gpui::point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(spread),
        inset: false,
    };
    vec![
        ring(transparent(), RING_OFFSET),
        ring(color, RING_OFFSET + RING_WIDTH),
    ]
}

fn hovered_card_fill(theme: &ThemeVars) -> gpui::Hsla {
    crate::theme::color::mix_hsla(theme.content_surface_fill, 94.0, theme.foreground)
}

const RING_OFFSET: f32 = 1.0;
const RING_WIDTH: f32 = 2.0;

fn overlay_action(
    id: ElementId,
    icon: &'static str,
    tooltip: &'static str,
    danger: bool,
    placement: TooltipPlacement,
    theme: &ThemeVars,
    on_click: impl Fn(&mut HistoryWindow, &mut Window, &mut Context<HistoryWindow>) + 'static,
    cx: &mut Context<HistoryWindow>,
) -> AnyElement {
    let resting = theme.content_surface_fill.opacity(0.92);
    let surface_hover = if danger {
        crate::theme::color::mix_hsla(theme.content_surface_fill, 82.0, theme.danger).opacity(0.96)
    } else {
        hovered_card_fill(theme)
    };
    let foreground = if danger {
        theme.danger_text
    } else {
        theme.foreground
    };
    let border_color = theme.hairline;
    herogpui::components::Tooltip::new(tooltip)
        .placement(placement)
        .child(
            Button::new(id)
                .variant(Variant::Ghost)
                .is_icon_only(true)
                .aria_label(tooltip)
                .height(px(chrome::HISTORY_ITEM_ACTION_SIZE))
                .width(px(chrome::HISTORY_ITEM_ACTION_SIZE))
                .radius(px(chrome::RADIUS_3XL))
                .bg(resting)
                .text_color(foreground)
                .hover_bg(surface_hover)
                .sx(move |el| el.border_1().border_color(border_color))
                .child(icon_element(icon, px(chrome::HISTORY_ITEM_ACTION_ICON)))
                .on_press(cx.listener(move |this, _event, window, cx| {
                    cx.stop_propagation();
                    on_click(this, window, cx);
                })),
        )
        .into_any_element()
}

const POLISH_ICON: &str = "wallpaper";

fn polish_overlay_action(
    view: &ItemView,
    index: usize,
    placement: TooltipPlacement,
    cx: &mut Context<HistoryWindow>,
) -> AnyElement {
    let selector = format!("history-polish-action-{}", view.item.id);
    div()
        .debug_selector(move || selector.clone())
        .child(overlay_action(
            view.element_id("history-polish"),
            POLISH_ICON,
            "Polish",
            false,
            placement,
            view.theme,
            move |this, window, cx| {
                this.polish_index(index, window, cx);
            },
            cx,
        ))
        .into_any_element()
}

pub fn grid_card(
    view: &ItemView,
    width: f32,
    columns: usize,
    cx: &mut Context<HistoryWindow>,
) -> AnyElement {
    let theme = view.theme;
    let index = view.index;
    let id = view.item.id.clone();
    let show_actions = view.hovered || view.selected;
    let actions_selector = format!("history-grid-actions-{id}");
    let tooltip_placement = if columns == 1 {
        TooltipPlacement::Top
    } else if index.is_multiple_of(columns) {
        TooltipPlacement::TopStart
    } else {
        TooltipPlacement::TopEnd
    };

    let thumb_width = (width - 2.0).max(0.0);
    let height = thumb_width * 9.0 / 16.0;
    let mut media = div()
        .relative()
        .w_full()
        .h(px(height))
        .overflow_hidden()
        .child(view.thumbnail_element(thumb_width, height, chrome::CONTENT_SURFACE_RADIUS, true));

    if view.is_video() {
        media = media.child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(36.0))
                        .rounded_full()
                        .bg(theme.background.opacity(0.64))
                        .border_1()
                        .border_color(white(0.16))
                        .shadow_md()
                        .pl(px(2.0))
                        .text_color(theme.foreground)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon_element("play", px(16.0))),
                ),
        );

        let features = view.feature_icons();
        if !features.is_empty() {
            let mut badges = div()
                .absolute()
                .bottom(px(6.0))
                .left(px(6.0))
                .flex()
                .gap(px(4.0));
            for icon in features {
                badges = badges.child(
                    div()
                        .size(px(20.0))
                        .rounded(px(chrome::RADIUS_3XL))
                        .bg(theme.background.opacity(0.68))
                        .border_1()
                        .border_color(white(0.14))
                        .text_color(theme.foreground)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon_element(icon, px(11.0))),
                );
            }
            media = media.child(badges);
        }
    }

    let card = crate::ui::primitives::content_surface(theme)
        .id(view.element_id("history-card"))
        .debug_selector({
            let id = id.clone();
            move || format!("history-card-{id}")
        })
        .relative()
        .when(view.selected, |el| {
            el.border_color(theme.accent)
                .shadow(selection_shadow(theme.accent))
        })
        .when(view.hovered && !view.selected, |el| {
            el.bg(hovered_card_fill(theme))
                .border_color(theme.hairline_strong)
        })
        .w(px(width))
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_hover(cx.listener({
            let id = id.clone();
            move |this, hovered: &bool, _window, cx| this.set_hovered(&id, *hovered, cx)
        }))
        .on_click(cx.listener(move |this, _event, window, cx| this.open_index(index, window, cx)))
        .child(media)
        .child(
            div()
                .px(px(10.0))
                .py(px(7.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(4.0))
                .text_size(px(chrome::TEXT_XS))
                .text_color(theme.muted_foreground)
                .child(format_relative_time(view.item.timestamp, view.now_ms))
                .when(view.item.pinned, |el| el.child(pin_badge(&id, theme))),
        )
        .when(show_actions, |el| {
            let inset = if columns == 1 { 8.0 } else { 4.0 };
            let gap = 4.0;
            let polish_strip_width = 3.0 * chrome::HISTORY_ITEM_ACTION_SIZE + 2.0 * gap + inset;
            let mut actions = div()
                .debug_selector(move || actions_selector.clone())
                .absolute()
                .top(px(4.0))
                .right(px(inset))
                .flex()
                .gap(px(gap));
            if view.polish_available && width >= polish_strip_width {
                actions = actions.child(polish_overlay_action(view, index, tooltip_placement, cx));
            }
            let actions = actions
                .child(overlay_action(
                    view.element_id("history-reveal"),
                    "folder-open",
                    "Show in folder",
                    false,
                    tooltip_placement,
                    theme,
                    move |this, _window, cx| {
                        this.reveal_index(index, cx);
                    },
                    cx,
                ))
                .child(overlay_action(
                    view.element_id("history-delete"),
                    "trash-2",
                    "Delete",
                    true,
                    tooltip_placement,
                    theme,
                    move |this, _window, cx| {
                        this.delete_index(index, cx);
                    },
                    cx,
                ));
            #[cfg(feature = "parity")]
            let actions = actions.on_children_prepainted(|bounds, _, _| {
                crate::ui::parity::record("history-grid-actions", bounds);
            });
            el.child(actions)
        });

    with_item_menu(view, card, cx)
}

pub fn list_row(view: &ItemView, width: f32, cx: &mut Context<HistoryWindow>) -> AnyElement {
    let theme = view.theme;
    let index = view.index;
    let id = view.item.id.clone();
    let show_actions = view.hovered || view.selected;
    let is_video = view.is_video();
    let label_selector = format!("history-row-label-{id}");
    let thumb_selector = format!("history-row-thumb-{id}");
    let actions_selector = format!("history-row-actions-{id}");
    let features_selector = format!("history-row-features-{id}");
    let compact = width < LIST_COMPACT_WIDTH;
    let content_width =
        (width - chrome::HISTORY_CONTENT_PAD * 2.0 - LIST_ROW_PADDING * 2.0 - 2.0).max(0.0);
    let min_thumb = chrome::HISTORY_ITEM_ACTION_SIZE * 2.0 + 8.0;
    let stacked = compact && content_width < min_thumb + LIST_ROW_GAP + LIST_META_MIN_WIDTH;
    let thumb_width = if stacked {
        content_width.min(LIST_THUMB_WIDTH)
    } else if compact {
        (content_width - LIST_ROW_GAP - LIST_META_MIN_WIDTH).clamp(0.0, LIST_THUMB_WIDTH)
    } else {
        LIST_THUMB_WIDTH
    };
    let thumb_height = LIST_THUMB_HEIGHT * thumb_width / LIST_THUMB_WIDTH;

    let mut thumb = div()
        .debug_selector(move || thumb_selector.clone())
        .relative()
        .w(px(thumb_width))
        .h(px(thumb_height))
        .flex_shrink_0()
        .overflow_hidden()
        .rounded(px(chrome::RADIUS_3XL))
        .child(view.thumbnail_element(thumb_width, thumb_height, chrome::RADIUS_3XL, false));

    if is_video {
        thumb = thumb.child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(24.0))
                        .rounded_full()
                        .bg(black(0.6))
                        .text_color(white(1.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon_element("play", px(12.0))),
                ),
        );
    }

    if compact && show_actions {
        let actions = div()
            .debug_selector(move || actions_selector.clone())
            .absolute()
            .top(px(2.0))
            .left(px(2.0))
            .flex()
            .gap(px(4.0))
            .child(overlay_action(
                view.element_id("history-row-reveal"),
                "folder-open",
                "Show in folder",
                false,
                TooltipPlacement::TopStart,
                theme,
                move |this, _window, cx| this.reveal_index(index, cx),
                cx,
            ))
            .child(overlay_action(
                view.element_id("history-row-delete"),
                "trash-2",
                "Delete",
                true,
                TooltipPlacement::TopStart,
                theme,
                move |this, _window, cx| this.delete_index(index, cx),
                cx,
            ));
        #[cfg(feature = "parity")]
        let actions = actions.on_children_prepainted(|bounds, _, _| {
            crate::ui::parity::record("history-row-actions", bounds);
        });
        thumb = thumb.child(actions);
    }

    let mut meta = div()
        .flex()
        .flex_wrap()
        .max_w_full()
        .items_center()
        .gap(px(6.0))
        .text_size(px(chrome::HISTORY_ITEM_TEXT))
        .text_color(theme.muted_foreground)
        .child(format_relative_time(view.item.timestamp, view.now_ms));

    if view.item.pinned {
        meta = meta.child(pin_badge(&id, theme));
    }

    if is_video {
        let features = view.feature_icons();
        if !features.is_empty() {
            let mut icons = div()
                .debug_selector(move || features_selector.clone())
                .flex()
                .gap(px(2.0));
            for icon in features {
                icons = icons.child(icon_element(icon, px(10.0)));
            }
            meta = meta.child(icons);
        }
    }

    let mut row = crate::ui::primitives::content_surface(theme)
        .id(view.element_id("history-row"))
        .debug_selector({
            let id = id.clone();
            move || format!("history-row-{id}")
        })
        .overflow_hidden()
        .when(view.selected, |el| {
            el.border_color(theme.accent)
                .shadow(selection_shadow(theme.accent))
        })
        .when(view.hovered && !view.selected, |el| {
            el.bg(hovered_card_fill(theme))
                .border_color(theme.hairline_strong)
        })
        .w_full()
        .flex()
        .when(stacked, |el| el.flex_col().items_start())
        .when(!stacked, |el| {
            el.flex_row()
                .items_center()
                .min_h(px(LIST_THUMB_HEIGHT + LIST_ROW_PADDING * 2.0 + 4.0))
        })
        .gap(px(LIST_ROW_GAP))
        .p(px(LIST_ROW_PADDING))
        .on_hover(cx.listener({
            let id = id.clone();
            move |this, hovered: &bool, _window, cx| this.set_hovered(&id, *hovered, cx)
        }))
        .on_click(cx.listener(move |this, _event, window, cx| this.open_index(index, window, cx)))
        .child(thumb)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .when(stacked, |el| el.w_full())
                .gap(px(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child(icon_element(
                                    if is_video { "video" } else { "camera" },
                                    px(12.0),
                                )),
                        )
                        .child(
                            div()
                                .debug_selector(move || label_selector.clone())
                                .truncate()
                                .text_size(px(chrome::HISTORY_ITEM_TEXT))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(if is_video { "Video" } else { "Screenshot" }),
                        ),
                )
                .child(meta),
        );

    if show_actions && !compact {
        if view.polish_available && width >= LIST_COMPACT_WIDTH + LIST_ROW_GAP + LIST_ACTION_WIDTH {
            let selector = format!("history-polish-action-{}", view.item.id);
            row = row.child(
                div().debug_selector(move || selector.clone()).child(
                    herogpui::components::Tooltip::new("Polish")
                        .placement(TooltipPlacement::TopEnd)
                        .child(
                            Button::new(view.element_id("history-row-polish"))
                                .variant(Variant::Ghost)
                                .is_icon_only(true)
                                .aria_label("Polish")
                                .child(icon_element(
                                    POLISH_ICON,
                                    px(chrome::HISTORY_ITEM_ACTION_ICON),
                                ))
                                .recipe("muted")
                                .height(px(chrome::HISTORY_ITEM_ACTION_SIZE))
                                .width(px(LIST_ACTION_WIDTH))
                                .on_press(cx.listener(move |this, _event, window, cx| {
                                    cx.stop_propagation();
                                    this.polish_index(index, window, cx);
                                })),
                        ),
                ),
            );
        }
        row = row
            .child(icon_button::with_tooltip(
                "Show in folder",
                Button::new(view.element_id("history-row-reveal"))
                    .variant(Variant::Ghost)
                    .is_icon_only(true)
                    .aria_label("Show in folder")
                    .child(icon_element(
                        "folder-open",
                        px(chrome::HISTORY_ITEM_ACTION_ICON),
                    ))
                    .recipe("muted")
                    .height(px(chrome::HISTORY_ITEM_ACTION_SIZE))
                    .width(px(LIST_ACTION_WIDTH))
                    .on_press(cx.listener(move |this, _event, _window, cx| {
                        cx.stop_propagation();
                        this.reveal_index(index, cx);
                    })),
            ))
            .child(icon_button::with_tooltip(
                "Delete",
                Button::new(view.element_id("history-row-delete"))
                    .variant(Variant::Ghost)
                    .recipe("ghost")
                    .is_icon_only(true)
                    .aria_label("Delete")
                    .height(px(chrome::HISTORY_ITEM_ACTION_SIZE))
                    .text_color(theme.danger_text)
                    .hover_bg(theme.danger_text.opacity(0.2))
                    .child(icon_element(
                        "trash-2",
                        px(chrome::HISTORY_ITEM_ACTION_ICON),
                    ))
                    .on_press(cx.listener(move |this, _event, _window, cx| {
                        cx.stop_propagation();
                        this.delete_index(index, cx);
                    })),
            ));
    }

    with_item_menu(view, row, cx)
}

fn pin_badge(id: &str, theme: &ThemeVars) -> gpui::Div {
    let selector = format!("history-pinned-{id}");
    div()
        .debug_selector(move || selector.clone())
        .flex()
        .items_center()
        .text_color(theme.primary)
        .child(icon_element("pin", px(10.0)))
}

fn with_item_menu(
    view: &ItemView,
    content: impl IntoElement,
    cx: &mut Context<HistoryWindow>,
) -> AnyElement {
    let entity = cx.entity().downgrade();
    let open_state = entity.clone();
    crate::ui::menu::context_menu(
        view.element_id("history-item-menu"),
        content,
        &item_menu_entries(
            view.index,
            view.is_video(),
            view.polish_available,
            view.item.pinned,
            entity,
        ),
    )
    .on_open_change(move |open, _window, cx| {
        if let Some(entity) = open_state.upgrade() {
            entity.update(cx, |this, cx| this.set_item_menu_open(*open, cx));
        }
    })
    .into_any_element()
}

fn item_menu_entries(
    index: usize,
    is_video: bool,
    polish_available: bool,
    pinned: bool,
    entity: WeakEntity<HistoryWindow>,
) -> Vec<MenuEntry> {
    let action = |run: fn(&mut HistoryWindow, usize, &mut Window, &mut Context<HistoryWindow>)| {
        let entity = entity.clone();
        move |window: &mut Window, cx: &mut App| {
            if let Some(entity) = entity.upgrade() {
                entity.update(cx, |this, cx| run(this, index, window, cx));
            }
        }
    };
    MenuBuilder::new()
        .item_when(
            !is_video,
            MenuItem::new("Copy Image").icon("copy").on_select(action(
                |this, index, window, cx| this.copy_image_index(index, window, cx),
            )),
        )
        .item(MenuItem::new("Copy Path").icon("copy").on_select(action(
            |this, index, _window, cx| this.copy_path_index(index, cx),
        )))
        .item(
            MenuItem::new(if is_video {
                "Open in Video Editor"
            } else {
                "Open in Editor"
            })
            .icon(if is_video { "film" } else { "pencil" })
            .on_select(action(|this, index, window, cx| {
                this.open_index(index, window, cx)
            })),
        )
        .item_when(
            polish_available,
            MenuItem::new("Polish").icon(POLISH_ICON).on_select(action(
                |this, index, window, cx| this.polish_index(index, window, cx),
            )),
        )
        .item(
            MenuItem::new(if pinned { "Unpin" } else { "Pin" })
                .icon("pin")
                .on_select(action(|this, index, _window, cx| {
                    this.toggle_pin_index(index, cx)
                })),
        )
        .item(
            MenuItem::new("Show in Folder")
                .icon("folder-open")
                .on_select(action(|this, index, _window, cx| {
                    this.reveal_index(index, cx)
                })),
        )
        .separator()
        .item(
            MenuItem::new("Delete")
                .icon("trash-2")
                .danger()
                .on_select(action(|this, index, _window, cx| {
                    this.delete_index(index, cx)
                })),
        )
        .build()
}
