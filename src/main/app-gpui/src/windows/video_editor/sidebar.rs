use gpui::{div, prelude::*, px, AnyElement, Context, SharedString, Styled, Window};
use herogpui::gpui;

use crate::config::shortcuts::VideoEditorSidebarShortcuts;
use crate::theme::vars::ThemeVars;
use crate::ui::chrome;
use crate::ui::icon::icon_element;
use crate::ui::icon_button;
use crate::windows::video_editor::VideoEditorWindow;
use herogpui::components::{Button, Size, Tooltip, TooltipPlacement, Variant};

pub const TAB_RAIL_WIDTH: f32 = chrome::VIDEO_TAB_RAIL_WIDTH;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SidebarTab {
    Cursor,
    Zoom,
    Drawing,
    Camera,
    Audio,
    Wallpaper,
    Keyboard,
    Subtitle,
    FirstFrame,
    Export,
}

impl SidebarTab {
    pub const ALL: [SidebarTab; 10] = [
        Self::Cursor,
        Self::Zoom,
        Self::Drawing,
        Self::Camera,
        Self::Audio,
        Self::Wallpaper,
        Self::Keyboard,
        Self::Subtitle,
        Self::FirstFrame,
        Self::Export,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Cursor => "cursor",
            Self::Zoom => "zoom",
            Self::Drawing => "drawing",
            Self::Camera => "camera",
            Self::Audio => "audio",
            Self::Wallpaper => "wallpaper",
            Self::Keyboard => "keyboard",
            Self::Subtitle => "subtitle",
            Self::FirstFrame => "first-frame",
            Self::Export => "export",
        }
    }

    pub fn parse(value: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|tab| tab.id() == value)
            .unwrap_or(Self::Cursor)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Cursor => "Cursor",
            Self::Zoom => "Zoom",
            Self::Drawing => "Drawing",
            Self::Camera => "Camera",
            Self::Audio => "Audio",
            Self::Wallpaper => "Wallpaper",
            Self::Keyboard => "Keyboard",
            Self::Subtitle => "Subtitles",
            Self::FirstFrame => "First Frame",
            Self::Export => "Export",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Cursor => "mouse-pointer-2",
            Self::Zoom => "zoom-in",
            Self::Drawing => "pen-line",
            Self::Camera => "camera",
            Self::Audio => "volume-2",
            Self::Wallpaper => "wallpaper",
            Self::Keyboard => "keyboard",
            Self::Subtitle => "subtitles",
            Self::FirstFrame => "frame",
            Self::Export => "download",
        }
    }

    pub fn shortcut(self, shortcuts: &VideoEditorSidebarShortcuts) -> &str {
        match self {
            Self::Cursor => &shortcuts.cursor,
            Self::Zoom => &shortcuts.zoom,
            Self::Drawing => &shortcuts.drawing,
            Self::Camera => &shortcuts.camera,
            Self::Audio => &shortcuts.audio,
            Self::Wallpaper => &shortcuts.wallpaper,
            Self::Keyboard => &shortcuts.keyboard,
            Self::Subtitle => &shortcuts.subtitle,
            Self::FirstFrame => &shortcuts.first_frame,
            Self::Export => &shortcuts.export,
        }
    }
}

pub fn resize_handle(
    resizing: bool,
    theme: &ThemeVars,
    window: &mut Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let (hover, hovered) = crate::ui::primitives::hover_flag("video-sidebar-resize", window, cx);
    div()
        .id("video-sidebar-resize")
        .w(px(chrome::VIDEO_SIDEBAR_RESIZE))
        .h_full()
        .flex_shrink_0()
        .flex()
        .justify_center()
        .cursor_ew_resize()
        .bg(if resizing {
            theme.accent.opacity(0.25)
        } else if hovered {
            theme.accent.opacity(0.12)
        } else {
            gpui::transparent_black()
        })
        .child(
            div()
                .my_auto()
                .h(px(32.0))
                .w(px(2.0))
                .rounded_full()
                .bg(if resizing {
                    theme.accent
                } else if hovered {
                    theme.muted_foreground.opacity(0.5)
                } else {
                    gpui::transparent_black()
                }),
        )
        .on_hover(move |over: &bool, _window, cx| {
            crate::ui::primitives::track_hover(&hover, *over, cx);
        })
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|this, event: &gpui::MouseDownEvent, _window, cx| {
                this.begin_sidebar_resize(f32::from(event.position.x), cx);
                cx.stop_propagation();
            }),
        )
        .into_any_element()
}

pub fn tab_rail(
    active: Option<SidebarTab>,
    shortcuts: &VideoEditorSidebarShortcuts,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let mut rail = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(chrome::TITLE_BAR_GAP))
        .w(px(TAB_RAIL_WIDTH))
        .flex_shrink_0()
        .py(px(4.0));

    for tab in SidebarTab::ALL {
        let shortcut = tab.shortcut(shortcuts);
        let label = tab.label();
        let tooltip = icon_button::hinted(label, &shortcut.to_uppercase());
        let is_active = active == Some(tab);
        rail = rail.child(
            Tooltip::new(tooltip)
                .placement(TooltipPlacement::Left)
                .offset(px(8.0))
                .child(
                    Button::new(SharedString::from(format!("video-tab-{}", tab.id())))
                        .variant(Variant::Ghost)
                        .when(is_active, |button| {
                            button
                                .bg(theme.sidebar_row_active)
                                .hover_bg(theme.sidebar_row_active)
                                .text_color(theme.foreground)
                        })
                        .when(!is_active, |button| {
                            button
                                .recipe("muted-action")
                                .hover_bg(theme.sidebar_row_hover)
                        })
                        .size(Size::Sm)
                        .is_icon_only(true)
                        .aria_label(label)
                        .child(icon_element(tab.icon(), px(16.0)))
                        .on_press(cx.listener(move |this, _event, _window, cx| {
                            this.activate_tab(tab, cx);
                        })),
                ),
        );
    }

    rail.into_any_element()
}
