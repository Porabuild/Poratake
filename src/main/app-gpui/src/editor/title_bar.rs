use gpui::{div, prelude::*, px, AnyElement, ElementId, RenderOnce, SharedString, Styled};
use herogpui::gpui;

use crate::config::shortcuts::EditorShortcuts;
use crate::editor::options::{EditorAction, EditorHandlers, EditorOption, ExtraTool};
use crate::editor::tool_options::{self, ToolOptionsState};
use crate::system::accelerator;
use crate::theme::vars::active_theme;
use crate::ui::chrome;
use crate::ui::color_picker;
use crate::ui::colors::Tool;
use crate::ui::icon::{icon_element, spinner_element};
use crate::ui::icon_button;
use herogpui::components::{Button, Size, Variant};

pub const TITLE_BAR_HEIGHT: f32 = chrome::EDITOR_TITLE_BAR_HEIGHT;

const TOOLS: [Tool; 10] = [
    Tool::Pen,
    Tool::Highlight,
    Tool::Rectangle,
    Tool::Circle,
    Tool::Line,
    Tool::Arrow,
    Tool::Text,
    Tool::Number,
    Tool::Redact,
    Tool::Select,
];

fn tool_shortcut(shortcuts: &EditorShortcuts, tool: Tool) -> &str {
    match tool {
        Tool::Pen => &shortcuts.pen,
        Tool::Highlight => &shortcuts.highlight,
        Tool::Rectangle => &shortcuts.rectangle,
        Tool::Circle => &shortcuts.circle,
        Tool::Line => &shortcuts.line,
        Tool::Arrow => &shortcuts.arrow,
        Tool::Text => &shortcuts.text,
        Tool::Number => &shortcuts.number,
        Tool::Redact => &shortcuts.redact,
        Tool::Select => &shortcuts.select,
        Tool::Crop => &shortcuts.crop,
        Tool::Wallpaper => &shortcuts.wallpaper,
    }
}

fn group_divider(theme: &crate::theme::vars::ThemeVars) -> gpui::Div {
    div()
        .w(px(9.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(div().w(px(1.0)).h(px(16.0)).bg(theme.hairline_strong))
}

fn toolbar_pill(theme: &crate::theme::vars::ThemeVars) -> gpui::Div {
    crate::ui::primitives::inset_panel(theme)
        .h(px(chrome::TITLE_BAR_PILL_HEIGHT))
        .px(px(4.0))
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap(px(chrome::TITLE_BAR_GAP))
}

fn style_toggle_button(
    button: Button,
    active: bool,
    theme: &crate::theme::vars::ThemeVars,
) -> Button {
    if active {
        return button
            .variant(Variant::Tertiary)
            .bg(theme.row_active)
            .hover_bg(theme.row_active)
            .text_color(theme.foreground);
    }
    button.variant(Variant::Ghost).recipe("muted-action")
}

fn tool_button(
    tool: Tool,
    shortcut: &str,
    active: bool,
    handlers: &EditorHandlers,
    theme: &crate::theme::vars::ThemeVars,
) -> AnyElement {
    let name = tool.label();
    let select = handlers.option(EditorOption::Tool(tool));
    let tooltip = icon_button::hinted(name, &shortcut.to_uppercase());
    herogpui::components::Tooltip::new(tooltip)
        .placement(if tool == Tool::Pen && !chrome::is_macos() {
            herogpui::components::TooltipPlacement::BottomStart
        } else {
            herogpui::components::TooltipPlacement::Bottom
        })
        .sx(|el| el.flex_shrink_0())
        .child(
            style_toggle_button(
                icon_button::compact(tool.id(), tool.icon(), name),
                active,
                theme,
            )
            .on_press(move |_event, window, cx| select(window, cx)),
        )
        .into_any_element()
}

fn extra_tool_button(
    tool: ExtraTool,
    icon_name: &'static str,
    shortcut: &str,
    active: bool,
    handlers: &EditorHandlers,
    theme: &crate::theme::vars::ThemeVars,
) -> AnyElement {
    let label = tool.label();
    let select = handlers.option(EditorOption::ExtraTool(tool));
    herogpui::components::Tooltip::new(icon_button::hinted(label, shortcut))
        .placement(herogpui::components::TooltipPlacement::Bottom)
        .sx(|el| el.flex_shrink_0())
        .child(
            style_toggle_button(
                icon_button::compact(tool.id(), icon_name, label),
                active,
                theme,
            )
            .on_press(move |_event, window, cx| select(window, cx)),
        )
        .into_any_element()
}

fn compact_action(
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    hint: String,
    action: EditorAction,
    handlers: &EditorHandlers,
    disabled: bool,
) -> AnyElement {
    let run = handlers.action(action);
    icon_button::with_tooltip_below(
        icon_button::hinted(label, &hint),
        icon_button::compact(id, icon, label)
            .recipe("muted-action")
            .is_disabled(disabled)
            .on_press(move |_event, window, cx| run(window, cx)),
    )
}

fn action_button(
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    hint: String,
    action: EditorAction,
    handlers: &EditorHandlers,
    disabled: bool,
) -> AnyElement {
    action_button_spinning(id, icon, label, hint, action, handlers, disabled, false)
}

fn action_button_spinning(
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    hint: String,
    action: EditorAction,
    handlers: &EditorHandlers,
    disabled: bool,
    spinning: bool,
) -> AnyElement {
    let run = handlers.action(action);
    let glyph = if spinning {
        spinner_element(
            ElementId::Name(format!("{icon}-spinner").into()),
            px(chrome::TOOL_BUTTON_ICON),
        )
    } else {
        icon_element(icon, px(chrome::TOOL_BUTTON_ICON))
    };
    let recipe = if icon == "check" {
        "ghost"
    } else {
        "muted-action"
    };
    herogpui::components::Tooltip::new(icon_button::hinted(label, &hint))
        .placement(if action == EditorAction::Pin {
            herogpui::components::TooltipPlacement::BottomEnd
        } else {
            herogpui::components::TooltipPlacement::Bottom
        })
        .sx(|el| el.flex_shrink_0())
        .child(
            Button::new(id)
                .size(Size::Sm)
                .width(px(chrome::TOOL_OPTION_HEIGHT))
                .height(px(chrome::TOOL_OPTION_HEIGHT))
                .is_icon_only(true)
                .aria_label(label)
                .variant(Variant::Ghost)
                .recipe(recipe)
                .child(glyph)
                .is_disabled(disabled)
                .on_press(move |_event, window, cx| run(window, cx)),
        )
        .into_any_element()
}

#[derive(IntoElement)]
pub struct TitleBar {
    pub options: ToolOptionsState,
    pub highlight_color: SharedString,
    pub shortcuts: EditorShortcuts,
    pub cloud_upload_shortcut: SharedString,
    pub can_undo: bool,
    pub can_redo: bool,
    pub is_copied: bool,
    pub is_copying: bool,
    pub is_pinning: bool,
    pub is_uploading: bool,
    pub is_upload_done: bool,
    pub is_capture_mode: bool,
    pub is_auto_redacting: bool,
    pub handlers: EditorHandlers,
}

impl RenderOnce for TitleBar {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        let theme = active_theme(cx);
        let handlers = self.handlers.clone();
        let state = self.options.clone();

        let mut tool_items = Vec::new();

        for tool in TOOLS {
            tool_items.push(tool_button(
                tool,
                tool_shortcut(&self.shortcuts, tool),
                state.extra_tool.is_none() && state.tool == tool,
                &handlers,
                &theme,
            ));
        }

        tool_items.push(group_divider(&theme).into_any_element());
        tool_items.push(tool_button(
            Tool::Crop,
            &self.shortcuts.crop,
            state.extra_tool.is_none() && state.tool == Tool::Crop,
            &handlers,
            &theme,
        ));
        tool_items.push(tool_button(
            Tool::Wallpaper,
            &self.shortcuts.wallpaper,
            state.extra_tool.is_none() && state.tool == Tool::Wallpaper,
            &handlers,
            &theme,
        ));

        {
            let capture = handlers.action(EditorAction::CaptureToggle);
            let name = "Capture & Attach";
            tool_items.push(icon_button::with_tooltip_below(
                icon_button::hinted(
                    name,
                    &format!(
                        "hold {} for edge picker",
                        accelerator::primary_modifier_label()
                    ),
                ),
                style_toggle_button(
                    icon_button::compact("tool-capture", "camera", name),
                    self.is_capture_mode,
                    &theme,
                )
                .on_press(move |_event, window, cx| capture(window, cx)),
            ));
        }

        tool_items.push(group_divider(&theme).into_any_element());
        tool_items.push(compact_action(
            "undo",
            "rotate-ccw",
            "Undo",
            accelerator::display("CommandOrControl+Z"),
            EditorAction::Undo,
            &handlers,
            !self.can_undo,
        ));
        tool_items.push(compact_action(
            "redo",
            "rotate-cw",
            "Redo",
            accelerator::display("CommandOrControl+Shift+Z"),
            EditorAction::Redo,
            &handlers,
            !self.can_redo,
        ));
        tool_items.push(action_button_spinning(
            "action-copy",
            if self.is_copied { "check" } else { "copy" },
            if self.is_copying {
                "Copying…"
            } else {
                "Copy"
            },
            accelerator::display("CommandOrControl+C"),
            EditorAction::Copy,
            &handlers,
            self.is_copying,
            self.is_copying,
        ));
        tool_items.push(action_button(
            "action-save",
            "save",
            "Save",
            accelerator::display("CommandOrControl+S"),
            EditorAction::Save,
            &handlers,
            false,
        ));
        tool_items.push(action_button_spinning(
            "action-cloud",
            if self.is_uploading {
                "loader-2"
            } else if self.is_upload_done {
                "check"
            } else {
                "cloud-upload"
            },
            "Upload to Cloud",
            accelerator::display(&self.cloud_upload_shortcut),
            EditorAction::CloudUpload,
            &handlers,
            self.is_uploading,
            self.is_uploading,
        ));
        tool_items.push(action_button_spinning(
            "action-pin",
            "pin",
            if self.is_pinning {
                "Pinning…"
            } else {
                "Pin Screenshot"
            },
            String::new(),
            EditorAction::Pin,
            &handlers,
            self.is_pinning,
            self.is_pinning,
        ));

        let macos = chrome::is_macos();
        let reveal = crate::ui::focus_reveal::FocusReveal::new("editor-toolbar-scroll", window, cx);
        let tool_items = tool_items.into_iter().enumerate().map(|(index, item)| {
            reveal.wrap(format!("editor-toolbar-tool-{index}"), item, window, cx)
        });
        let tools = toolbar_pill(&theme).children(tool_items);

        #[cfg(feature = "parity")]
        let tools = tools.on_children_prepainted(|bounds, _, _| {
            crate::ui::parity::record("editor-tools", bounds);
        });

        let mut option_items = tool_options::render(&state, &handlers, window, cx);
        let is_highlight = state.tool == Tool::Highlight;
        let picker_color = if is_highlight {
            self.highlight_color.clone()
        } else {
            state.color_hex.clone()
        };
        let picker_opacity = if is_highlight {
            state.highlight_opacity as f32
        } else {
            1.0
        };
        option_items.push(color_trigger(
            picker_color,
            picker_opacity,
            is_highlight,
            &handlers,
            window,
            cx,
        ));
        let option_items = option_items.into_iter().enumerate().map(|(index, item)| {
            reveal.wrap(format!("editor-toolbar-option-{index}"), item, window, cx)
        });
        let options = toolbar_pill(&theme).children(option_items);

        #[cfg(feature = "parity")]
        let options = options.on_children_prepainted(|bounds, _, _| {
            crate::ui::parity::record("editor-options", bounds);
        });

        let extra_raw_items = vec![
            extra_tool_button(
                ExtraTool::Spotlight,
                "aperture",
                &accelerator::display("Shift+S"),
                state.extra_tool == Some(ExtraTool::Spotlight),
                &handlers,
                &theme,
            ),
            extra_tool_button(
                ExtraTool::Callout,
                "subtitles",
                &accelerator::display("Shift+C"),
                state.extra_tool == Some(ExtraTool::Callout),
                &handlers,
                &theme,
            ),
            extra_tool_button(
                ExtraTool::Magnifier,
                "zoom-in",
                &accelerator::display("Shift+M"),
                state.extra_tool == Some(ExtraTool::Magnifier),
                &handlers,
                &theme,
            ),
            group_divider(&theme).into_any_element(),
            action_button_spinning(
                "action-auto-redact",
                if self.is_auto_redacting {
                    "loader-2"
                } else {
                    "scan-text"
                },
                if self.is_auto_redacting {
                    "Scanning…"
                } else {
                    "Auto-redact PII & Secrets"
                },
                accelerator::display("CommandOrControl+Shift+R"),
                EditorAction::AutoRedact,
                &handlers,
                self.is_auto_redacting,
                self.is_auto_redacting,
            ),
        ];
        let extra_items = extra_raw_items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                reveal.wrap(format!("editor-toolbar-extra-{index}"), item, window, cx)
            });
        let extra_tools = toolbar_pill(&theme).children(extra_items);

        let cluster = if macos {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .flex_shrink_0()
                .child(options)
                .child(tools)
                .child(extra_tools)
        } else {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .flex_shrink_0()
                .child(tools)
                .child(options)
                .child(extra_tools)
        };
        let cluster = cluster
            .id("editor-title-cluster")
            .min_w_0()
            .flex_shrink_1()
            .pt(px(chrome::PANEL_INSET))
            .overflow_x_scroll()
            .track_scroll(&reveal.scroll);

        let drag = crate::ui::window_controls::drag_area("editor-title-drag")
            .debug_selector(|| "editor-title-drag".into())
            .flex_1()
            .min_w_0()
            .h_full();

        let mut bar = div()
            .flex()
            .flex_row()
            .items_start()
            .h(px(TITLE_BAR_HEIGHT))
            .w_full()
            .flex_none()
            .overflow_x_hidden()
            .bg(theme.background)
            .pl(px(chrome::PANEL_INSET))
            .when(macos, |bar| bar.pr(px(chrome::PANEL_INSET)));
        if macos {
            bar = bar
                .child(crate::ui::window_controls::leading_inset())
                .child(drag)
                .child(cluster);
        } else {
            bar = bar
                .child(cluster)
                .child(drag)
                .child(crate::ui::window_controls::render_editor(
                    window, cx, &theme,
                ));
        }
        #[cfg(feature = "parity")]
        let bar = bar.on_children_prepainted(|bounds, _, _| {
            crate::ui::parity::record("editor-chrome", bounds);
        });
        bar.id("editor-title-bar")
    }
}

const COLOR_PICKER_ID: &str = "editor-color-picker";

fn color_trigger(
    color: SharedString,
    opacity: f32,
    is_highlight: bool,
    handlers: &EditorHandlers,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> AnyElement {
    let palette: Vec<SharedString> = crate::ui::colors::palette_for_tool(if is_highlight {
        Tool::Highlight
    } else {
        Tool::Pen
    })
    .iter()
    .map(|value| SharedString::from(*value))
    .collect();
    let on_option = handlers.on_option.clone();
    color_picker::control(
        COLOR_PICKER_ID,
        color,
        opacity,
        palette,
        std::rc::Rc::new(move |value, window, cx| {
            on_option(
                if is_highlight {
                    EditorOption::HighlightColor(value)
                } else {
                    EditorOption::Color(value)
                },
                window,
                cx,
            );
        }),
        window,
        cx,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::vars::ThemeVars;

    #[test]
    fn toolbar_pill_uses_inset_panel_surface_and_compact_height() {
        let theme = ThemeVars::default();
        let mut pill = toolbar_pill(&theme);
        assert_eq!(
            pill.style().corner_radii.top_left,
            Some(px(chrome::CONTENT_SURFACE_RADIUS).into())
        );
        assert_eq!(pill.style().border_color, Some(theme.hairline_soft));
        assert_eq!(
            pill.style().size.height,
            Some(px(chrome::TITLE_BAR_PILL_HEIGHT).into())
        );
        assert_eq!(
            chrome::EDITOR_TRAFFIC_LIGHTS.y + px(chrome::TRAFFIC_LIGHT_SIZE / 2.0),
            px(chrome::PANEL_INSET + chrome::TITLE_BAR_PILL_HEIGHT / 2.0)
        );
    }

    #[test]
    fn group_divider_reserves_compact_non_shrinking_slot() {
        let theme = ThemeVars::default();
        let mut divider = group_divider(&theme);
        assert_eq!(divider.style().size.width, Some(px(9.0).into()));
        assert_eq!(divider.style().flex_shrink, Some(0.0));
    }

    #[herogpui::test]
    fn all_toolbar_buttons_share_uniform_compact_footprint(cx: &mut gpui::TestAppContext) {
        use herogpui::test::TestWindowExt;

        struct Row;

        impl gpui::Render for Row {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let theme = ThemeVars::default();
                let handlers = EditorHandlers {
                    on_option: std::rc::Rc::new(|_, _, _| {}),
                    on_action: std::rc::Rc::new(|_, _, _| {}),
                };
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(div().debug_selector(|| "tb-tool".into()).child(tool_button(
                        Tool::Pen,
                        "p",
                        true,
                        &handlers,
                        &theme,
                    )))
                    .child(
                        div()
                            .debug_selector(|| "tb-extra".into())
                            .child(extra_tool_button(
                                ExtraTool::Spotlight,
                                "aperture",
                                "Shift+S",
                                false,
                                &handlers,
                                &theme,
                            )),
                    )
                    .child(
                        div()
                            .debug_selector(|| "tb-compact".into())
                            .child(compact_action(
                                "tb-undo",
                                "rotate-ccw",
                                "Undo",
                                "Ctrl+Z".into(),
                                EditorAction::Undo,
                                &handlers,
                                false,
                            )),
                    )
                    .child(
                        div()
                            .debug_selector(|| "tb-action".into())
                            .child(action_button(
                                "tb-save",
                                "save",
                                "Save",
                                "Ctrl+S".into(),
                                EditorAction::Save,
                                &handlers,
                                false,
                            )),
                    )
                    .child(div().debug_selector(|| "tb-spinning".into()).child(
                        action_button_spinning(
                            "tb-copy",
                            "copy",
                            "Copy",
                            "Ctrl+C".into(),
                            EditorAction::Copy,
                            &handlers,
                            false,
                            false,
                        ),
                    ))
            }
        }

        let (_view, cx) = herogpui::test::open_window(cx, |_, _| Row);
        cx.update(|_, cx| {
            herogpui::theme::set_theme(
                crate::theme::bridge::to_herogpui(&ThemeVars::default(), true),
                cx,
            );
        });
        cx.settle();
        let expected = gpui::size(
            px(chrome::TOOL_OPTION_HEIGHT),
            px(chrome::TOOL_OPTION_HEIGHT),
        );
        for selector in [
            "tb-tool",
            "tb-extra",
            "tb-compact",
            "tb-action",
            "tb-spinning",
        ] {
            assert_eq!(cx.expect(selector).size, expected, "{selector}");
        }
    }
}
