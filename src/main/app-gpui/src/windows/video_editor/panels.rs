use gpui::{
    div, linear_color_stop, linear_gradient, prelude::*, px, AnyElement, Context, SharedString,
    Styled,
};
use herogpui::gpui;

use crate::editor::annotations::Annotation;
use crate::editor::options::EditorOption;
use crate::theme::vars::ThemeVars;
use crate::ui::icon_button;
use crate::ui::menu::MenuHandle;
use crate::ui::toolbar;
use crate::windows::video_editor::data_editor;
use crate::windows::video_editor::drawing_overlay;
use crate::windows::video_editor::looks::{self, VisualLook};
use crate::windows::video_editor::model::{self, FocusPoint, MusicTrack, VideoEditorState};
use crate::windows::video_editor::panel_kit as kit;
use crate::windows::video_editor::sidebar::SidebarTab;
use crate::windows::video_editor::styles::{
    self, CameraStyle, CursorStyle, KeyboardStyle, SubtitleStyle,
};
use crate::windows::video_editor::VideoEditorWindow;
use herogpui::components::{Button, Size, Variant};

pub fn render(
    tab: SidebarTab,
    // Reading the owning entity back out of the context panics while it is
    // being updated, so the panels that need more than `state` take the view
    // itself.
    view: &VideoEditorWindow,
    state: &VideoEditorState,
    has_cursor_data: bool,
    has_camera: bool,
    has_keyboard: bool,
    has_mic: bool,
    is_exporting: bool,
    export_progress: f32,
    menu: &MenuHandle,
    theme: &ThemeVars,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    match tab {
        SidebarTab::Cursor => cursor_panel(view, state, has_cursor_data, theme, window, cx),
        SidebarTab::Zoom => zoom_panel(view, state, has_cursor_data, theme, window, cx),
        SidebarTab::Drawing => drawing_panel(view, state, theme, window, cx),
        SidebarTab::Camera => camera_panel(view, state, has_camera, theme, window, cx),
        SidebarTab::Audio => {
            audio_panel(view, state, has_keyboard, has_mic, menu, theme, window, cx)
        }
        SidebarTab::Wallpaper => wallpaper_panel(view, state, theme, window, cx),
        SidebarTab::Keyboard => keyboard_panel(view, state, has_keyboard, theme, window, cx),
        SidebarTab::Subtitle => subtitle_panel(view, state, has_mic, theme, window, cx),
        SidebarTab::FirstFrame => first_frame_panel(view, state, theme, window, cx),
        SidebarTab::Export => export_panel(
            view,
            state,
            is_exporting,
            export_progress,
            menu,
            theme,
            window,
            cx,
        ),
    }
}

fn cursor_panel(
    view: &VideoEditorWindow,
    state: &VideoEditorState,
    has_cursor_data: bool,
    theme: &ThemeVars,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let cursor_data_summary = view
        .cursor_summary()
        .unwrap_or_else(|| SharedString::from("Edit or replace cursor movement data"));
    if !has_cursor_data {
        let children = vec![
            kit::header(
                "Cursor Data",
                "No cursor data available for this video",
                None,
                theme,
                cx,
                |_, _, _| {},
            ),
            kit::note(
                "You can add cursor data manually by importing a JSON file or creating it in the editor.",
                theme,
            ),
            kit::tertiary_window_button(
                "cursor-import-data",
                "Import from File",
                "file-up",
                false,
                theme,
                cx,
                |this, window, cx| this.import_cursor_data(window, cx),
            ),
            kit::tertiary_button(
                "cursor-edit-data",
                "Create Manually",
                "edit-3",
                false,
                theme,
                cx,
                |this, cx| this.open_data_editor(data_editor::DataKind::Cursor, cx),
            ),
            format_card(
                "Cursor Data Format",
                "Cursor data is a JSON file containing mouse movement events with normalized coordinates (0-1). Each event has a timestamp, x/y position, and event type (move, down, up, scroll).",
                theme,
            ),
        ];
        return kit::panel(SidebarTab::Cursor, &view.panel_scroll, children, window, cx);
    }

    let style = state.cursor_style.clone();
    let enabled = style.enabled;
    let mut children = vec![kit::header(
        "Cursor Overlay",
        "Show cursor in your video",
        Some(enabled),
        theme,
        cx,
        |this, value, cx| {
            this.update_cursor(cx, move |style| style.enabled = value);
        },
    )];

    if !enabled {
        children.push(kit::note(
            "Cursor overlay is disabled. Enable it to show cursor in your video.",
            theme,
        ));
        return kit::panel(SidebarTab::Cursor, &view.panel_scroll, children, window, cx);
    }

    let has_custom = style.custom_cursor_image.is_some();
    if let Some(path) = style.custom_cursor_image.clone() {
        children.push(kit::field(
            "Custom Cursor",
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    crate::ui::primitives::content_surface(theme)
                        .size(px(40.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .child(
                            gpui::img(std::path::PathBuf::from(path))
                                .size(px(40.0))
                                .object_fit(gpui::ObjectFit::Contain)
                                .when(crate::ui::chrome::is_macos(), |el| el.rounded(px(3.0))),
                        ),
                )
                .child(kit::tertiary_button(
                    "cursor-remove-custom",
                    "Remove",
                    "x",
                    false,
                    theme,
                    cx,
                    |this, cx| this.clear_custom_cursor(cx),
                ))
                .into_any_element(),
            theme,
        ));
    } else {
        children.push(kit::field(
            "Custom Cursor",
            kit::tertiary_window_button(
                "cursor-upload-custom",
                "Upload Custom Cursor",
                "upload",
                false,
                theme,
                cx,
                |this, window, cx| this.pick_custom_cursor(window, cx),
            ),
            theme,
        ));
        children.push(kit::hint(
            "Upload a PNG, SVG, or other image to use as cursor",
            theme,
        ));
    }

    children.push(kit::section_eyebrow("Appearance", theme));
    children.push(kit::slider_row(
        "cursor-size",
        None,
        "Size",
        style.size,
        styles::CURSOR_SIZE_MIN,
        styles::CURSOR_SIZE_MAX,
        format!("{}%", style.size.round() as i32),
        theme,
        cx,
        |this, value, cx| this.update_cursor(cx, move |style| style.size = value.round()),
    ));
    children.push(kit::slider_row(
        "cursor-smoothing",
        None,
        "Smoothing",
        style.smoothing,
        0.0,
        1.0,
        smoothing_label(style.smoothing).to_string(),
        theme,
        cx,
        |this, value, cx| this.update_cursor(cx, move |style| style.smoothing = value),
    ));
    children.push(kit::hint(
        "Reduces cursor shake for smoother movement",
        theme,
    ));

    children.push(kit::switch_row(
        "cursor-motion-blur",
        "Motion Blur",
        Some("Blur the cursor along its movement"),
        style.motion_blur,
        theme,
        cx,
        |this, value, cx| this.update_cursor(cx, move |style| style.motion_blur = value),
    ));
    if style.motion_blur {
        children.push(kit::slider_row(
            "cursor-blur-strength",
            None,
            "Blur Strength",
            style.motion_blur_strength,
            0.0,
            1.0,
            format!("{}%", (style.motion_blur_strength * 100.0).round() as i32),
            theme,
            cx,
            |this, value, cx| {
                this.update_cursor(cx, move |style| style.motion_blur_strength = value)
            },
        ));
    }

    if !has_custom {
        children.push(
            div()
                .flex()
                .flex_row()
                .gap(px(12.0))
                .child(div().flex_1().min_w_0().child(kit::color_select_row(
                    "cursor-color",
                    "Color",
                    &style.color,
                    &styles::CURSOR_COLORS,
                    theme,
                    cx,
                    |this, value, cx| {
                        this.update_cursor(cx, move |style| style.color = value.clone())
                    },
                )))
                .child(div().flex_1().min_w_0().child(kit::color_select_row(
                    "cursor-border",
                    "Border",
                    &style.border_color,
                    &styles::CURSOR_BORDERS,
                    theme,
                    cx,
                    |this, value, cx| {
                        this.update_cursor(cx, move |style| style.border_color = value.clone())
                    },
                )))
                .into_any_element(),
        );
    }

    children.push(kit::switch_row(
        "cursor-hide-on-idle",
        "Hide When Idle",
        Some("Fade out cursor when not moving"),
        style.hide_on_idle,
        theme,
        cx,
        |this, value, cx| this.update_cursor(cx, move |style| style.hide_on_idle = value),
    ));
    if style.hide_on_idle {
        children.push(kit::slider_row(
            "cursor-idle-timeout",
            None,
            "Timeout",
            style.hide_on_idle_timeout,
            0.5,
            5.0,
            format!("{}s", style.hide_on_idle_timeout),
            theme,
            cx,
            |this, value, cx| {
                this.update_cursor(cx, move |style| style.hide_on_idle_timeout = value)
            },
        ));
    }

    children.push(kit::data_editor_section(
        "Cursor Data",
        div()
            .flex()
            .flex_row()
            .gap(px(8.0))
            .child(kit::tertiary_button(
                "cursor-edit-data-panel",
                "Edit",
                "edit-3",
                false,
                theme,
                cx,
                |this, cx| this.open_data_editor(data_editor::DataKind::Cursor, cx),
            ))
            .child(kit::tertiary_window_button(
                "cursor-import-data-panel",
                "Import",
                "file-up",
                false,
                theme,
                cx,
                |this, window, cx| this.import_cursor_data(window, cx),
            ))
            .into_any_element(),
        Some(cursor_data_summary),
        theme,
    ));
    children.push(kit::reset_button("cursor-reset", theme, cx, |this, cx| {
        this.update_cursor(cx, |style| *style = CursorStyle::default());
    }));

    kit::panel(SidebarTab::Cursor, &view.panel_scroll, children, window, cx)
}

fn format_card(title: &'static str, body: &'static str, theme: &ThemeVars) -> AnyElement {
    crate::ui::primitives::content_surface(theme)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(12.0))
        .child(
            div()
                .text_size(px(crate::ui::chrome::TEXT_SM))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(title),
        )
        .child(kit::hint(body, theme))
        .into_any_element()
}

fn smoothing_label(value: f64) -> &'static str {
    if value == 0.0 {
        "Off"
    } else if value <= 0.3 {
        "Low"
    } else if value <= 0.6 {
        "Medium"
    } else {
        "High"
    }
}

fn zoom_panel(
    view: &VideoEditorWindow,
    state: &VideoEditorState,
    has_cursor_data: bool,
    theme: &ThemeVars,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let settings = state.zoom_settings.clone();
    let selected = view.selected_zoom_segment().cloned();

    let mut children = vec![
        kit::header(
            "Auto Zoom",
            "Highlight clicks, drags and scrolls with zoom",
            None,
            theme,
            cx,
            |_, _, _| {},
        ),
        kit::tertiary_button(
            "zoom-auto-generate",
            "Generate from Interactions",
            "mouse-pointer-click",
            !has_cursor_data,
            theme,
            cx,
            |this, cx| this.generate_auto_zoom(cx),
        ),
    ];
    if !has_cursor_data {
        children.push(kit::hint("No cursor data recorded for this video", theme));
    }

    match selected {
        None => {
            children.push(kit::empty_state(
                &["Select a zoom segment on the timeline to edit its settings"],
                theme,
            ));
        }
        Some(segment) => {
            children.push(kit::section_eyebrow("Selected Segment", theme));
            children.push(kit::header(
                "Zoom Settings",
                "Configure settings for the selected zoom segment",
                None,
                theme,
                cx,
                |_, _, _| {},
            ));
            children.push(kit::tab_row(
                "zoom-target-mode",
                "Zoom Target",
                segment.target_mode.as_deref().unwrap_or("cursor"),
                &ZOOM_TARGET_MODES,
                theme,
                cx,
                |this, value, cx| this.set_zoom_target_mode(value.to_string(), cx),
            ));

            if segment.target_mode.as_deref() == Some("manual") {
                let focus = segment.focus_point.unwrap_or(FocusPoint { x: 0.5, y: 0.5 });
                children.push(focus_picker(view, focus, theme, cx));
            } else {
                children.push(kit::hint(
                    "Zoom follows cursor position and movement",
                    theme,
                ));
            }

            children.push(kit::slider_row(
                "zoom-level",
                None,
                "Zoom Level",
                segment.zoom_level,
                styles::ZOOM_LEVEL_MIN,
                styles::ZOOM_LEVEL_MAX,
                format!("{}%", (segment.zoom_level * 100.0).round() as i32),
                theme,
                cx,
                |this, value, cx| {
                    this.update_selected_zoom(cx, move |segment| segment.zoom_level = value)
                },
            ));
            children.push(kit::hint(
                "Magnification level (100% = no zoom, 300% = 3x)",
                theme,
            ));

            let speed = segment
                .transition_in_duration
                .or(segment.transition_out_duration)
                .unwrap_or(settings.transition_in_duration);
            children.push(kit::slider_row(
                "zoom-speed",
                None,
                "Zoom Speed",
                speed,
                styles::ZOOM_SPEED_MIN,
                styles::ZOOM_SPEED_MAX,
                zoom_speed_label(speed).to_string(),
                theme,
                cx,
                |this, value, cx| {
                    this.update_selected_zoom(cx, move |segment| {
                        segment.transition_in_duration = Some(value);
                        segment.transition_out_duration = Some(value);
                    })
                },
            ));
            children.push(kit::hint("Duration of zoom in/out transitions", theme));

            children.push(kit::slider_row(
                "zoom-follow-smoothness",
                None,
                "Smooth Follow",
                settings.follow_smoothness,
                0.08,
                0.8,
                zoom_speed_label(settings.follow_smoothness).to_string(),
                theme,
                cx,
                |this, value, cx| {
                    this.update_zoom_settings(cx, move |settings| {
                        settings.follow_smoothness = value
                    })
                },
            ));
            children.push(kit::slider_row(
                "zoom-look-ahead",
                None,
                "Look Ahead",
                settings.look_ahead,
                0.0,
                0.3,
                format!("{}ms", (settings.look_ahead * 1000.0).round() as i64),
                theme,
                cx,
                |this, value, cx| {
                    this.update_zoom_settings(cx, move |settings| settings.look_ahead = value)
                },
            ));
            children.push(kit::reset_named(
                "zoom-reset-level",
                "Reset zoom level",
                theme,
                cx,
                |this, cx| {
                    this.update_selected_zoom(cx, |segment| segment.zoom_level = 1.2);
                },
            ));
            children.push(kit::reset_named(
                "zoom-reset-speed",
                "Reset zoom speed",
                theme,
                cx,
                |this, cx| {
                    this.update_selected_zoom(cx, |segment| {
                        segment.transition_in_duration = None;
                        segment.transition_out_duration = None;
                    });
                },
            ));
        }
    }

    kit::panel(SidebarTab::Zoom, &view.panel_scroll, children, window, cx)
}

fn zoom_speed_label(value: f64) -> &'static str {
    if value <= 0.3 {
        "Very Fast"
    } else if value <= 0.6 {
        "Fast"
    } else if value <= 1.0 {
        "Medium"
    } else if value <= 1.5 {
        "Slow"
    } else {
        "Very Slow"
    }
}

const ZOOM_TARGET_MODES: [(&str, &str); 2] = [("cursor", "Cursor"), ("manual", "Manual")];

fn focus_picker(
    view: &VideoEditorWindow,
    focus: FocusPoint,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let frame = view.preview_image();
    let bounds: std::rc::Rc<std::cell::RefCell<Option<gpui::Bounds<gpui::Pixels>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));

    let mut surface = crate::ui::primitives::content_surface(theme)
        .id("zoom-focus-picker")
        .relative()
        .w_full()
        .h(px(120.0))
        .overflow_hidden()
        .cursor_crosshair();

    if let Some(image) = frame {
        surface = surface.child(
            gpui::img(image)
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(gpui::ObjectFit::Contain),
        );
    } else {
        surface = surface.child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .text_color(theme.muted_foreground)
                .child("No frame yet"),
        );
    }

    let recorder = bounds.clone();
    surface = surface.child(
        gpui::canvas(
            move |laid_out, _window, _cx| {
                *recorder.borrow_mut() = Some(laid_out);
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0(),
    );

    surface = surface.child(
        div()
            .absolute()
            .left(gpui::relative(focus.x as f32))
            .top(gpui::relative(focus.y as f32))
            .child(
                div()
                    .size(px(14.0))
                    .ml(px(-7.0))
                    .mt(px(-7.0))
                    .rounded_full()
                    .border_2()
                    .border_color(crate::ui::colors::white(0.9))
                    .bg(theme.accent.opacity(0.6)),
            ),
    );

    let pick = {
        let bounds = bounds.clone();
        move |this: &mut VideoEditorWindow,
              position: gpui::Point<gpui::Pixels>,
              cx: &mut Context<VideoEditorWindow>| {
            let Some(area) = *bounds.borrow() else {
                return;
            };
            if area.size.width <= px(0.0) || area.size.height <= px(0.0) {
                return;
            }
            let x = f32::from(position.x - area.left()) / f32::from(area.size.width);
            let y = f32::from(position.y - area.top()) / f32::from(area.size.height);
            this.set_zoom_focus_point(x as f64, y as f64, cx);
        }
    };

    surface
        .on_mouse_down(gpui::MouseButton::Left, {
            let pick = pick.clone();
            cx.listener(move |this, event: &gpui::MouseDownEvent, _window, cx| {
                pick(this, event.position, cx);
            })
        })
        .on_mouse_move(
            cx.listener(move |this, event: &gpui::MouseMoveEvent, _window, cx| {
                if event.dragging() {
                    pick(this, event.position, cx);
                }
            }),
        )
        .into_any_element()
}

fn drawing_panel(
    view: &VideoEditorWindow,
    state: &VideoEditorState,
    theme: &ThemeVars,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let tools = view.drawing_tools.clone();
    let selected_id = view.selected_clip.clone().map(|id| id.to_string());
    let selected = selected_id.as_deref().and_then(|id| {
        state
            .drawing_segments
            .iter()
            .find(|segment| segment.id == id)
    });
    let annotation = selected.and_then(|segment| segment.annotations.first());
    let style = drawing_overlay::displayed_style(annotation, &tools);
    let mut children = vec![
        kit::header(
            "Drawing",
            "Draw annotations directly on the video preview",
            None,
            theme,
            cx,
            |_, _, _| {},
        ),
        drawing_tool_grid(&tools.active_tool, theme, cx),
        kit::section_eyebrow("Appearance", theme),
    ];
    children.extend(drawing_style_rows(&tools, &style, theme, window, cx));
    let Some(annotation) = annotation else {
        children.push(kit::note(
            "Select a drawing segment on the timeline to edit it.",
            theme,
        ));
        return kit::panel(
            SidebarTab::Drawing,
            &view.panel_scroll,
            children,
            window,
            cx,
        );
    };
    children.push(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pt(px(
                crate::ui::chrome::SECTION_GAP - crate::ui::chrome::VIDEO_PANEL_GAP
            ))
            .child(crate::ui::primitives::section_eyebrow(
                "Selected Drawing",
                theme,
            ))
            .child(
                icon_button::compact_sm("drawing-delete", "trash-2", "Delete drawing")
                    .recipe("danger-text")
                    .on_press(
                        cx.listener(|this, _event, _window, cx| this.delete_selected_drawing(cx)),
                    ),
            )
            .into_any_element(),
    );
    if matches!(annotation, Annotation::Text { .. }) {
        let owner = cx.entity().downgrade();
        children.push(
            herogpui::components::TextArea::new(view.drawing_text_field.clone())
                .rows(3)
                .on_change(move |value, _window, app| {
                    let value = value.to_string();
                    let _ = owner.update(app, |this, cx| {
                        this.set_selected_annotation_text(value, cx);
                    });
                })
                .into_any_element(),
        );
    }
    kit::panel(
        SidebarTab::Drawing,
        &view.panel_scroll,
        children,
        window,
        cx,
    )
}

fn drawing_tool_grid(
    active: &str,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let _ = theme;
    let rows: Vec<AnyElement> = crate::ui::colors::VIDEO_DRAWING_TOOLS
        .chunks(5)
        .map(|chunk| {
            div()
                .flex()
                .flex_row()
                .gap(px(crate::ui::chrome::DRAWING_TOOL_GRID_GAP))
                .children(chunk.iter().map(|tool| {
                    let selected = tool.id() == active;
                    let id = tool.id();
                    let label = tool.label();
                    let selector = format!("drawing-tool-{id}-cell");
                    div()
                        .flex_1()
                        .min_w_0()
                        .debug_selector(move || selector.clone())
                        .child(
                            herogpui::components::Tooltip::new(label).child(
                                Button::new(SharedString::from(format!("drawing-tool-{id}")))
                                    .child(crate::ui::icon::icon_element(tool.icon(), px(16.0)))
                                    .variant(if selected {
                                        Variant::Tertiary
                                    } else {
                                        Variant::Ghost
                                    })
                                    .size(Size::Sm)
                                    .is_icon_only(true)
                                    .aria_label(label)
                                    .on_press(cx.listener(move |this, _event, _window, cx| {
                                        this.update_drawing_tools(cx, |tools| {
                                            tools.active_tool = id.to_string()
                                        });
                                    })),
                            ),
                        )
                }))
                .into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .gap(px(crate::ui::chrome::DRAWING_TOOL_GRID_GAP))
        .children(rows)
        .into_any_element()
}

const DRAWING_COLOR_PICKER_ID: &str = "video-drawing-color-picker";

fn drawing_color_trigger(
    color: SharedString,
    opacity: f32,
    is_highlight: bool,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let palette: Vec<SharedString> = crate::ui::colors::palette_for_tool(if is_highlight {
        crate::ui::colors::Tool::Highlight
    } else {
        crate::ui::colors::Tool::Pen
    })
    .iter()
    .map(|value| SharedString::from(*value))
    .collect();
    let owner = cx.entity().downgrade();
    crate::ui::color_picker::control(
        DRAWING_COLOR_PICKER_ID,
        color,
        opacity,
        palette,
        std::rc::Rc::new(move |value, _, cx| {
            let _ = owner.update(cx, |this, cx| {
                let value = value.to_string();
                this.update_drawing_tools(cx, |tools| match is_highlight {
                    true => tools.highlight_color = value.clone(),
                    false => tools.selected_color = value.clone(),
                });
                this.update_selected_annotation(
                    if is_highlight {
                        EditorOption::HighlightColor(value.into())
                    } else {
                        EditorOption::Color(value.into())
                    },
                    cx,
                );
            });
        }),
        window,
        cx,
    )
}

fn drawing_style_rows(
    tools: &styles::DrawingToolSettings,
    style: &drawing_overlay::DisplayedStyle,
    theme: &ThemeVars,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> Vec<AnyElement> {
    use crate::editor::options::{
        ARROW_STYLES, FONT_FAMILIES, FONT_SIZES, HIGHLIGHT_OPACITIES, NUMBER_SIZES,
        NUMBER_START_VALUES, NUMBER_STYLES, REDACT_INTENSITIES, REDACT_STYLES, SHAPE_FILL_MODES,
    };
    let tool = style.config_type.as_str();
    let is_highlight = tool == "highlight";
    let mut rows = Vec::new();
    rows.push(kit::setting_row(
        if is_highlight { "Highlight" } else { "Color" },
        drawing_color_trigger(
            SharedString::from(style.color.clone()),
            if is_highlight {
                style.highlight_opacity as f32
            } else {
                1.0
            },
            is_highlight,
            window,
            cx,
        ),
        theme,
    ));
    if matches!(tool, "pen" | "rectangle" | "circle" | "line" | "arrow") {
        rows.push(kit::slider_setting_row(
            "drawing-thickness",
            "Thickness",
            style.stroke_width,
            crate::ui::chrome::DRAWING_STROKE_MIN,
            crate::ui::chrome::DRAWING_STROKE_MAX,
            format!("{}", style.stroke_width.round() as i32),
            theme,
            cx,
            |this, value, cx| {
                this.update_drawing_tools(cx, |tools| tools.stroke_width = value.round());
                this.update_selected_annotation(EditorOption::StrokeWidth(value.round()), cx);
            },
        ));
    }
    if tool == "arrow" {
        rows.push(kit::select_setting_row(
            "drawing-arrow",
            "Arrow",
            &style.arrow_style,
            &ARROW_STYLES,
            theme,
            cx,
            |this, value, cx| {
                this.update_drawing_tools(cx, |tools| tools.arrow_style = value.clone());
                this.update_selected_annotation(EditorOption::ArrowStyle(value.into()), cx);
            },
        ));
    }
    if is_highlight {
        let opacity_options: [(&str, &str); 5] = [
            ("0.2", "20%"),
            ("0.3", "30%"),
            ("0.4", "40%"),
            ("0.5", "50%"),
            ("0.6", "60%"),
        ];
        let current = HIGHLIGHT_OPACITIES
            .iter()
            .find(|value| (**value - style.highlight_opacity).abs() < 0.01)
            .map(|value| format!("{value}"))
            .unwrap_or_else(|| format!("{}", style.highlight_opacity));
        rows.push(kit::select_setting_row(
            "drawing-highlight-opacity",
            "Opacity",
            &current,
            &opacity_options,
            theme,
            cx,
            |this, value, cx| {
                let Ok(parsed) = value.parse::<f64>() else {
                    return;
                };
                this.update_drawing_tools(cx, |tools| tools.highlight_opacity = parsed);
                this.update_selected_annotation(EditorOption::HighlightOpacity(parsed), cx);
            },
        ));
    }
    if matches!(tool, "rectangle" | "circle") {
        rows.push(kit::tabs_setting_row(
            "drawing-fill",
            "Fill",
            &style.shape_fill_mode,
            &SHAPE_FILL_MODES,
            theme,
            cx,
            |this, value, cx| {
                this.update_drawing_tools(cx, |tools| tools.shape_fill_mode = value.clone());
                this.update_selected_annotation(EditorOption::ShapeFillMode(value.into()), cx);
            },
        ));
    }
    if tool == "number" {
        rows.push(kit::select_setting_row(
            "drawing-number-style",
            "Number",
            &tools.number_style,
            &NUMBER_STYLES,
            theme,
            cx,
            |this, value, cx| {
                this.update_drawing_tools(cx, |tools| tools.number_style = value.clone())
            },
        ));
        rows.push(kit::tabs_setting_row(
            "drawing-number-size",
            "Size",
            &style.number_size,
            &NUMBER_SIZES,
            theme,
            cx,
            |this, value, cx| {
                this.update_drawing_tools(cx, |tools| tools.number_size = value.clone());
                this.update_selected_annotation(EditorOption::NumberSize(value.into()), cx);
            },
        ));
        let start = format!("{}", tools.number_start_value as i32);
        let starts: Vec<(&'static str, &'static str)> = NUMBER_START_VALUES
            .iter()
            .map(|value| {
                let label: &'static str = match *value as i32 {
                    1 => "1",
                    2 => "2",
                    3 => "3",
                    4 => "4",
                    5 => "5",
                    6 => "6",
                    7 => "7",
                    8 => "8",
                    9 => "9",
                    10 => "10",
                    _ => "1",
                };
                (label, label)
            })
            .collect();
        rows.push(kit::select_setting_row(
            "drawing-number-start",
            "Start",
            &start,
            &starts,
            theme,
            cx,
            |this, value, cx| {
                if let Ok(parsed) = value.parse::<f64>() {
                    this.update_drawing_tools(cx, |tools| tools.number_start_value = parsed);
                }
            },
        ));
    }
    if tool == "text" {
        let size = format!("{}", style.text_font_size as i32);
        let sizes: Vec<(&'static str, &'static str)> = FONT_SIZES
            .iter()
            .map(|value| {
                let label: &'static str = match *value as i32 {
                    12 => "12",
                    16 => "16",
                    20 => "20",
                    24 => "24",
                    28 => "28",
                    32 => "32",
                    40 => "40",
                    48 => "48",
                    64 => "64",
                    72 => "72",
                    84 => "84",
                    92 => "92",
                    _ => "24",
                };
                (label, label)
            })
            .collect();
        rows.push(kit::select_setting_row(
            "drawing-text-size",
            "Text",
            &size,
            &sizes,
            theme,
            cx,
            |this, value, cx| {
                let Ok(parsed) = value.parse::<f64>() else {
                    return;
                };
                this.update_drawing_tools(cx, |tools| tools.text_font_size = parsed);
                this.update_selected_annotation(EditorOption::TextFontSize(parsed), cx);
            },
        ));
        rows.push(kit::select_setting_row(
            "drawing-text-font",
            "Font",
            &tools.text_font_family,
            &FONT_FAMILIES,
            theme,
            cx,
            |this, value, cx| {
                this.update_drawing_tools(cx, |tools| tools.text_font_family = value.clone());
                this.update_selected_annotation(EditorOption::TextFontFamily(value.into()), cx);
            },
        ));
        rows.push(kit::switch_row(
            "drawing-text-background",
            "Background",
            None,
            style.text_background,
            theme,
            cx,
            |this, value, cx| {
                this.update_drawing_tools(cx, |tools| tools.text_background = value);
                this.update_selected_annotation(EditorOption::TextBackground(value), cx);
            },
        ));
    }
    if tool == "redact" {
        let redact: [(&str, &str); 3] = REDACT_STYLES.map(|(value, label, _)| (value, label));
        rows.push(kit::select_setting_row(
            "drawing-redact-style",
            "Redact",
            &style.redact_style,
            &redact,
            theme,
            cx,
            |this, value, cx| {
                this.update_drawing_tools(cx, |tools| tools.redact_style = value.clone());
                this.update_selected_annotation(EditorOption::RedactStyle(value.into()), cx);
            },
        ));
        rows.push(kit::slider_setting_row(
            "drawing-redact-intensity",
            "Intensity",
            style.redact_intensity,
            *REDACT_INTENSITIES.first().unwrap_or(&1.0),
            *REDACT_INTENSITIES.last().unwrap_or(&10.0),
            format!("{}", style.redact_intensity.round() as i32),
            theme,
            cx,
            |this, value, cx| {
                this.update_drawing_tools(cx, |tools| tools.redact_intensity = value.round());
                this.update_selected_annotation(EditorOption::RedactIntensity(value.round()), cx);
            },
        ));
    }
    rows
}

fn camera_panel(
    view: &VideoEditorWindow,
    state: &VideoEditorState,
    has_camera: bool,
    theme: &ThemeVars,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    if !has_camera {
        return kit::empty_state(
            &[
                "No camera recording available for this video.",
                "Enable camera during recording to use camera overlay.",
            ],
            theme,
        );
    }

    let style = state.camera_style.clone();
    let mut children = vec![
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(crate::ui::primitives::section_eyebrow("Camera", theme))
            .child(kit::header(
                "Camera Overlay",
                "Customize camera appearance in your video",
                None,
                theme,
                cx,
                |_, _, _| {},
            ))
            .into_any_element(),
        kit::switch_row(
            "camera-visible",
            "Show Camera",
            None,
            style.visible,
            theme,
            cx,
            |this, value, cx| this.update_camera(cx, move |style| style.visible = value),
        ),
    ];

    if !style.visible {
        return kit::panel(SidebarTab::Camera, &view.panel_scroll, children, window, cx);
    }

    let layout_mode = style.normalized_layout_mode();
    children.push(kit::section_eyebrow("Layout", theme));
    children.push(
        div()
            .debug_selector(|| "camera-layout-mode".into())
            .child(kit::tab_row(
                "camera-layout-mode",
                "Layout",
                layout_mode,
                &CAMERA_LAYOUT_MODES,
                theme,
                cx,
                |this, value, cx| this.update_camera(cx, move |style| style.layout_mode = value),
            ))
            .into_any_element(),
    );

    if layout_mode == "screen-only" {
        children.push(kit::note(
            "Camera overlay is hidden in Screen layout.",
            theme,
        ));
    } else {
        children.push(kit::switch_row(
            "camera-mirrored",
            "Mirror",
            None,
            style.mirrored,
            theme,
            cx,
            |this, value, cx| this.update_camera(cx, move |style| style.mirrored = value),
        ));
        if layout_mode == "pip" {
            children.extend([
                kit::field(
                    "Position",
                    camera_position_grid(&style.position, theme, cx),
                    theme,
                ),
                kit::tab_row(
                    "camera-size",
                    "Size",
                    &style.size,
                    &styles::SIZE_OPTIONS,
                    theme,
                    cx,
                    |this, value, cx| {
                        this.update_camera(cx, move |style| style.size = value.clone())
                    },
                ),
                kit::tab_row(
                    "camera-shape",
                    "Shape",
                    &style.shape,
                    &styles::CAMERA_SHAPES,
                    theme,
                    cx,
                    |this, value, cx| {
                        this.update_camera(cx, move |style| style.shape = value.clone())
                    },
                ),
            ]);
        }
        children.push(kit::section_eyebrow("Appearance", theme));
        children.extend([
            kit::slider_row(
                "camera-padding",
                None,
                "Edge Padding",
                style.padding,
                0.0,
                styles::CAMERA_PADDING_MAX,
                format!("{}", style.padding.round() as i32),
                theme,
                cx,
                |this, value, cx| {
                    this.update_camera(cx, move |style| style.padding = value.round())
                },
            ),
            kit::slider_row(
                "camera-corners",
                None,
                "Radius",
                style.border_radius,
                0.0,
                styles::CAMERA_RADIUS_MAX,
                format!("{}", style.border_radius.round() as i32),
                theme,
                cx,
                |this, value, cx| {
                    this.update_camera(cx, move |style| style.border_radius = value.round())
                },
            ),
            kit::slider_row(
                "camera-shadow",
                None,
                "Shadow",
                style.shadow,
                0.0,
                styles::CAMERA_SHADOW_MAX,
                format!("{}", style.shadow.round() as i32),
                theme,
                cx,
                |this, value, cx| this.update_camera(cx, move |style| style.shadow = value.round()),
            ),
        ]);
    }

    children.push(kit::reset_button("camera-reset", theme, cx, |this, cx| {
        this.update_camera(cx, |style| *style = CameraStyle::default());
    }));

    kit::panel(SidebarTab::Camera, &view.panel_scroll, children, window, cx)
}

const CAMERA_LAYOUT_MODES: [(&str, &str); 4] = [
    ("pip", "PiP"),
    ("split", "Split"),
    ("camera-focus", "Focus"),
    ("screen-only", "Screen"),
];

fn camera_position_grid(
    value: &str,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let mut rows = Vec::new();
    for (row_index, row) in styles::CAMERA_POSITION_GRID.iter().enumerate() {
        let cells: Vec<AnyElement> = row
            .iter()
            .enumerate()
            .map(|(col_index, position)| {
                let selected = *position == value;
                let label = position.replace('-', " ");
                let position = (*position).to_string();
                let cell = Button::new(SharedString::from(format!(
                    "camera-pos-{row_index}-{col_index}"
                )))
                .aria_label(SharedString::from(label.clone()))
                .variant(Variant::Ghost)
                .height(px(24.0))
                .full_width(true)
                .radius(px(crate::ui::chrome::RADIUS_3XL))
                .bg(if selected {
                    theme.accent
                } else {
                    theme.field_background
                })
                .hover_bg(if selected {
                    theme.accent
                } else {
                    theme.row_hover
                })
                .on_press(cx.listener(move |this, _event, _window, cx| {
                    let value = position.clone();
                    this.update_camera(cx, move |style| style.position = value);
                }));
                div()
                    .flex_1()
                    .child(herogpui::components::Tooltip::new(label).child(cell))
                    .into_any_element()
            })
            .collect();
        rows.push(
            div()
                .flex()
                .flex_row()
                .gap(px(4.0))
                .children(cells)
                .into_any_element(),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .children(rows)
        .into_any_element()
}

fn audio_panel(
    view: &VideoEditorWindow,
    state: &VideoEditorState,
    has_keyboard: bool,
    has_mic: bool,
    menu: &MenuHandle,
    theme: &ThemeVars,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let style = state.audio_style.clone();
    let mut children = vec![div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(crate::ui::primitives::section_eyebrow("Audio", theme))
                .child(
                    div()
                        .text_size(px(crate::ui::chrome::SETTINGS_HEADER_TITLE))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("Audio Tracks"),
                )
                .child(
                    div()
                        .text_size(px(crate::ui::chrome::SETTINGS_HEADER_DESC))
                        .text_color(theme.muted_foreground)
                        .child("Manage audio tracks in your project"),
                ),
        )
        .child({
            let add_music_name = "Add music";
            toolbar::tooltip_button(
                icon_button::compact_sm("audio-add-music", "plus", add_music_name),
                add_music_name,
                cx,
                |this, window, cx| this.add_music_track(window, cx),
            )
        })
        .into_any_element()];

    let groups = model::music_groups(view.available_music_tracks());
    let has_mic_group = groups
        .iter()
        .any(|group| group[0].source == crate::video::audio_tracks::MIC_SOURCE);
    let mut rendered_mic_clarity = false;
    if groups.is_empty() {
        children.push(kit::hint("No audio tracks.", theme));
    }
    for group in groups {
        let enabled = group.iter().any(|track| track.enabled);
        let show_voice_clarity = !rendered_mic_clarity
            && enabled
            && group[0].source == crate::video::audio_tracks::MIC_SOURCE;
        if show_voice_clarity {
            rendered_mic_clarity = true;
        }
        children.push(music_row(
            group[0],
            enabled,
            show_voice_clarity.then_some(style.mic_noise_reduction),
            theme,
            cx,
        ));
    }
    if !has_mic_group && has_mic {
        children.push(voice_clarity_row(style.mic_noise_reduction, theme, cx));
    }

    if has_keyboard {
        children.push(kit::section_eyebrow("Sound Effects", theme));
        children.push(
            div()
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
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child(crate::ui::icon::icon_element("keyboard", px(16.0))),
                        )
                        .child(kit::label("Keyboard Sound", theme)),
                )
                .child(
                    crate::ui::rows::switch(
                        "audio-keyboard-enabled",
                        style.keyboard_sound_enabled,
                        cx,
                        |this, value, cx| {
                            this.update_audio(cx, move |style| style.keyboard_sound_enabled = value)
                        },
                    )
                    .size(Size::Sm),
                )
                .into_any_element(),
        );
        if style.keyboard_sound_enabled {
            let demo = view.is_keyboard_demo_playing();
            let demo_name = if demo { "Stop demo" } else { "Play demo" };
            children.push(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_1().min_w_0().child(kit::select_row(
                        "audio-keyboard-type",
                        None,
                        "Keyboard sound",
                        &style.keyboard_sound_type,
                        &styles::KEYBOARD_SOUND_TYPES,
                        menu,
                        theme,
                        cx,
                        |this, value, cx| {
                            this.update_audio(cx, move |style| {
                                style.keyboard_sound_type = value.clone()
                            })
                        },
                    )))
                    .child(toolbar::tooltip_button(
                        icon_button::compact_sm(
                            "audio-keyboard-demo",
                            if demo { "square" } else { "play" },
                            demo_name,
                        )
                        .variant(Variant::Tertiary),
                        demo_name,
                        cx,
                        move |this, _window, cx| {
                            if this.is_keyboard_demo_playing() {
                                this.stop_keyboard_demo(cx);
                            } else {
                                this.play_keyboard_demo(cx);
                            }
                        },
                    ))
                    .into_any_element(),
            );
            children.push(kit::slider_inline_row(
                "audio-keyboard-volume",
                None,
                None,
                style.keyboard_sound_volume,
                0.0,
                1.0,
                kit::percent(style.keyboard_sound_volume),
                theme,
                cx,
                |this, value, cx| {
                    this.update_audio(cx, move |style| style.keyboard_sound_volume = value)
                },
            ));
        }
    }

    kit::panel(SidebarTab::Audio, &view.panel_scroll, children, window, cx)
}

fn voice_clarity_row(
    checked: bool,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    div()
        .debug_selector(|| "audio-mic-noise-reduction".into())
        .child(kit::switch_row(
            "audio-mic-noise-reduction",
            "Voice clarity",
            Some("Reduces background hum and fan noise"),
            checked,
            theme,
            cx,
            |this, value, cx| this.update_audio(cx, move |style| style.mic_noise_reduction = value),
        ))
        .into_any_element()
}

fn music_row(
    track: &MusicTrack,
    enabled: bool,
    voice_clarity: Option<bool>,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let id = SharedString::from(track.id.clone());
    let group_id = SharedString::from(model::group_key(track).to_owned());
    let switch_id = SharedString::from(format!("music-enabled-{group_id}"));
    let volume = track.volume;
    let speed = track.speed;
    let removable = track.source == "music";
    let mut body = crate::ui::primitives::content_surface(theme)
        .flex()
        .flex_col()
        .gap(px(10.0))
        .p(px(12.0))
        .child(
            div()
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
                        .min_w_0()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child(crate::ui::icon::icon_element(
                                    music_source_icon(&track.source),
                                    px(16.0),
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(crate::ui::chrome::TEXT_SM))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(SharedString::from(track.name.clone())),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .debug_selector({
                                    let switch_id = switch_id.clone();
                                    move || switch_id.to_string()
                                })
                                .child(
                                    crate::ui::rows::switch(
                                        switch_id,
                                        enabled,
                                        cx,
                                        move |this, enabled, cx| {
                                            this.set_music_group_enabled(
                                                group_id.clone(),
                                                enabled,
                                                cx,
                                            )
                                        },
                                    )
                                    .aria_label(SharedString::from(format!(
                                        "Enable {}",
                                        track.name
                                    )))
                                    .size(herogpui::components::Size::Sm),
                                ),
                        )
                        .when(removable, |el| {
                            el.child(
                                icon_button::compact_sm(
                                    SharedString::from(format!("music-remove-{id}")),
                                    "trash-2",
                                    "Remove music track",
                                )
                                .on_press(cx.listener({
                                    let id = id.clone();
                                    move |this, _event, _window, cx| {
                                        this.remove_music_track(id.clone(), cx)
                                    }
                                })),
                            )
                        }),
                ),
        );

    if track.enabled {
        let speed_value = format_music_speed(speed);
        body = body
            .child(kit::slider_inline_row(
                "music-volume",
                Some(id.as_ref()),
                Some("Volume"),
                volume,
                0.0,
                1.0,
                kit::percent(volume),
                theme,
                cx,
                {
                    let id = id.clone();
                    move |this, value, cx| this.set_music_volume(id.clone(), value, cx)
                },
            ))
            .child(kit::select_inline_row(
                "music-speed",
                Some(id.as_ref()),
                "Speed",
                &speed_value,
                &styles::MUSIC_SPEEDS,
                theme,
                cx,
                {
                    let id = id.clone();
                    move |this, value, cx| {
                        if let Ok(speed) = value.parse::<f64>() {
                            this.set_music_speed(id.clone(), speed, cx);
                        }
                    }
                },
            ));
    }

    if let Some(mic_noise_reduction) = voice_clarity {
        body = body.child(div().pt(px(4.0)).child(voice_clarity_row(
            mic_noise_reduction,
            theme,
            cx,
        )));
    }

    body.into_any_element()
}

fn music_source_icon(source: &str) -> &'static str {
    match source {
        "mic" => "mic",
        "music" => "music",
        _ => "volume-2",
    }
}

fn format_music_speed(speed: f64) -> String {
    if (speed - speed.round()).abs() < 0.001 {
        format!("{}", speed.round() as i32)
    } else {
        format!("{speed}")
    }
}

fn wallpaper_panel(
    view: &VideoEditorWindow,
    state: &VideoEditorState,
    theme: &ThemeVars,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let wallpaper = state.wallpaper.clone();
    let enabled = wallpaper.enabled;
    let is_ios = state.recording_type.as_deref() == Some("ios-device");
    let mut children = vec![
        kit::header(
            "Wallpaper",
            "Add background and styling to your video",
            None,
            theme,
            cx,
            |_, _, _| {},
        ),
        looks_grid(&wallpaper, theme, cx),
        video_backgrounds(view, &wallpaper, theme, cx),
    ];

    if is_ios && enabled {
        children.push(kit::switch_row(
            "wallpaper-device-frame",
            "Device Frame",
            None,
            wallpaper.device_frame,
            theme,
            cx,
            |this, value, cx| {
                this.update_wallpaper(cx, move |wallpaper| wallpaper.device_frame = value)
            },
        ));
    }

    if enabled {
        let selected = crate::video::composition::wallpaper::aspect_ratio(&wallpaper)
            .map(|ratio| (ratio.width, ratio.height));
        children.push(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .pt(px(
                    crate::ui::chrome::SECTION_GAP - crate::ui::chrome::VIDEO_PANEL_GAP
                ))
                .child(crate::ui::primitives::section_eyebrow("Layout", theme))
                .child(crate::editor::wallpaper_sheet::video_aspect_grid(
                    selected,
                    theme,
                    {
                        let entity = cx.entity().downgrade();
                        move |value, _window, cx| {
                            if let Some(entity) = entity.upgrade() {
                                entity.update(cx, |this, cx| {
                                    this.update_wallpaper(cx, |wallpaper| {
                                        wallpaper.aspect_ratio = value.map(|(width, height)| {
                                            let name = if width == 0.0 && height == 0.0 {
                                                "Free".to_string()
                                            } else {
                                                format!("{}:{}", width as i32, height as i32)
                                            };
                                            serde_json::json!({
                                                "name": name,
                                                "width": width,
                                                "height": height,
                                            })
                                        });
                                    });
                                });
                            }
                        }
                    },
                ))
                .into_any_element(),
        );
        children.push(kit::section_eyebrow("Appearance", theme));
        children.push(kit::slider_row(
            "wallpaper-padding",
            None,
            "Padding",
            wallpaper.padding,
            0.0,
            crate::editor::wallpaper::VIDEO_PADDING_MAX,
            format!("{}", wallpaper.padding.round() as i32),
            theme,
            cx,
            |this, value, cx| {
                this.update_wallpaper(cx, move |wallpaper| wallpaper.padding = value.round())
            },
        ));
        if !wallpaper.device_frame {
            children.push(kit::slider_row(
                "wallpaper-corners",
                None,
                "Corners",
                wallpaper.corners,
                0.0,
                crate::editor::wallpaper::VIDEO_CORNERS_MAX,
                format!("{}", wallpaper.corners.round() as i32),
                theme,
                cx,
                |this, value, cx| {
                    this.update_wallpaper(cx, move |wallpaper| wallpaper.corners = value.round())
                },
            ));
        }
        children.push(kit::slider_row(
            "wallpaper-shadow",
            None,
            "Shadow",
            wallpaper.shadow,
            0.0,
            crate::editor::wallpaper::VIDEO_SHADOW_MAX,
            format!("{}", wallpaper.shadow.round() as i32),
            theme,
            cx,
            |this, value, cx| {
                this.update_wallpaper(cx, move |wallpaper| wallpaper.shadow = value.round())
            },
        ));
    }

    kit::panel(
        SidebarTab::Wallpaper,
        &view.panel_scroll,
        children,
        window,
        cx,
    )
}

fn looks_grid(
    wallpaper: &styles::VideoWallpaperSettings,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let active = looks::active_look_id(wallpaper);
    let rows: Vec<AnyElement> = looks::VISUAL_LOOKS
        .chunks(3)
        .map(|chunk| {
            div()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .children(
                    chunk
                        .iter()
                        .map(|look| look_card(look, active == Some(look.id), theme, cx)),
                )
                .into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(crate::ui::primitives::section_eyebrow("Looks", theme))
        .child(div().flex().flex_col().gap(px(6.0)).children(rows))
        .into_any_element()
}

fn look_card(
    look: &'static VisualLook,
    selected: bool,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let selector = format!("video-look-{}", look.id);
    let swatch = if look.enabled {
        let from =
            crate::theme::color::Srgba::parse(look.colors.first().copied().unwrap_or("#1e293b"))
                .to_hsla();
        let to =
            crate::theme::color::Srgba::parse(look.colors.last().copied().unwrap_or("#0f172a"))
                .to_hsla();
        let inset = if look.padding >= 110.0 { 5.0 } else { 4.0 };
        let frame_radius = if look.corners >= 16.0 { 3.0 } else { 2.0 };
        div()
            .w_full()
            .h(px(26.0))
            .rounded(px(5.0))
            .overflow_hidden()
            .p(px(inset))
            .bg(linear_gradient(
                look.angle as f32,
                linear_color_stop(from, 0.0),
                linear_color_stop(to, 1.0),
            ))
            .child(
                div()
                    .size_full()
                    .rounded(px(frame_radius))
                    .border_1()
                    .border_color(crate::ui::colors::white(0.35))
                    .bg(crate::ui::colors::black(0.28)),
            )
    } else {
        div()
            .w_full()
            .h(px(26.0))
            .rounded(px(5.0))
            .overflow_hidden()
            .border_1()
            .border_color(theme.hairline)
            .bg(theme.content_background)
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme.muted_foreground)
            .child(crate::ui::icon::icon_element("maximize-2", px(12.0)))
    };

    let card_content = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .p(px(5.0))
        .rounded(px(crate::ui::chrome::RADIUS_3XL))
        .border_1()
        .border_color(if selected {
            theme.accent
        } else {
            theme.hairline_soft
        })
        .bg(if selected {
            theme.accent.opacity(0.14)
        } else {
            theme.content_surface_fill
        })
        .child(swatch)
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(4.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.0))
                        .font_weight(if selected {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::MEDIUM
                        })
                        .text_color(if selected {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(look.name),
                )
                .when(selected, |el| {
                    el.child(
                        div()
                            .size(px(6.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(theme.accent),
                    )
                }),
        );

    div()
        .flex_1()
        .min_w_0()
        .debug_selector(move || selector.clone())
        .child(
            Button::new(SharedString::from(format!("video-look-{}", look.id)))
                .aria_label(SharedString::from(format!("{} look", look.name)))
                .variant(Variant::Ghost)
                .full_width(true)
                .radius(px(crate::ui::chrome::RADIUS_3XL))
                .sx(|el| el.h_auto().p(px(0.0)))
                .on_press(cx.listener(move |this, _event, _window, cx| {
                    this.update_wallpaper(cx, |wallpaper| look.apply(wallpaper));
                }))
                .child(card_content),
        )
        .into_any_element()
}

fn video_backgrounds(
    view: &VideoEditorWindow,
    wallpaper: &crate::windows::video_editor::styles::VideoWallpaperSettings,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    use crate::config::schema::CustomBackgroundData;
    use crate::editor::background::PreviewState;
    use crate::editor::wallpaper_sheet::{gradient_tile, icon_tile, image_tile, loading_tile};
    use crate::ui::chrome;

    let tile = chrome::wallpaper_tile_size(chrome::VIDEO_SIDEBAR_WIDTH, chrome::VIDEO_PANEL_PAD);
    let config = crate::state::state(cx).config.get();
    let customs = config.wallpaper.custom_backgrounds;
    let current_gradient_id = wallpaper
        .gradient
        .as_ref()
        .and_then(|value| value.get("id"))
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let no_wallpaper = !wallpaper.enabled;
    let entity = cx.entity().downgrade();
    let disable = entity.clone();
    let mut tiles = vec![icon_tile(
        "video-wallpaper-none",
        "No Wallpaper",
        "ban",
        tile,
        no_wallpaper,
        theme,
        move |_, cx| {
            if let Some(entity) = disable.upgrade() {
                entity.update(cx, |this, cx| {
                    this.update_wallpaper(cx, |wallpaper| wallpaper.enabled = false);
                });
            }
        },
    )];

    if crate::system::capabilities::is_supported(
        crate::system::capabilities::Feature::DesktopWallpaper,
    ) {
        let desktop = entity.clone();
        let is_desktop = wallpaper.enabled
            && wallpaper.background_image.is_some()
            && wallpaper.gradient.is_none()
            && !customs.iter().any(|background| match &background.data {
                CustomBackgroundData::Image { data } => {
                    wallpaper.background_image.as_deref() == Some(data.image_url.as_str())
                }
                CustomBackgroundData::Gradient { .. } => false,
            });
        let select_desktop = move |_: &mut gpui::Window, cx: &mut gpui::App| {
            if let Some(entity) = desktop.upgrade() {
                entity.update(cx, |this, cx| {
                    if this.desktop_wallpaper_source.is_some() {
                        this.select_desktop_wallpaper(cx);
                    } else if matches!(this.desktop_wallpaper_preview, Some(PreviewState::Failed)) {
                        this.load_desktop_wallpaper(true, cx);
                        cx.notify();
                    }
                });
            }
        };
        tiles.push(match view.desktop_wallpaper_preview.as_ref() {
            Some(PreviewState::Ready(image)) => image_tile(
                "video-wallpaper-desktop",
                image.clone(),
                tile,
                is_desktop,
                theme,
                select_desktop,
            ),
            Some(PreviewState::Failed) => icon_tile(
                "video-wallpaper-desktop",
                "Use Desktop Wallpaper",
                "monitor",
                tile,
                is_desktop,
                theme,
                select_desktop,
            ),
            _ => loading_tile("video-wallpaper-desktop", tile, theme),
        });
    }

    for (index, (id, name, _)) in crate::editor::wallpaper_svg::PRESETS.iter().enumerate() {
        let selected = wallpaper.enabled && current_gradient_id.as_deref() == Some(*id);
        let entity = entity.clone();
        let preset_id = (*id).to_string();
        let element_id = gpui::ElementId::Integer(2000 + index as u64);
        let select = move |_: &mut gpui::Window, cx: &mut gpui::App| {
            if let Some(entity) = entity.upgrade() {
                entity.update(cx, |this, cx| {
                    this.update_wallpaper(cx, |wallpaper| {
                        wallpaper.enabled = true;
                        wallpaper.gradient = Some(serde_json::json!({
                            "id": preset_id,
                            "colors": Vec::<String>::new(),
                            "angle": 0.0,
                        }));
                        wallpaper.background_image = None;
                        if wallpaper.padding == 0.0 {
                            wallpaper.padding = 50.0;
                        }
                    });
                });
            }
        };
        tiles.push(match crate::editor::wallpaper_svg::render_image(id, tile) {
            Some(image) => image_tile(element_id, image, tile, selected, theme, select),
            None => icon_tile(element_id, name, "image", tile, selected, theme, select),
        });
    }

    for (index, background) in customs.iter().enumerate() {
        let entity = entity.clone();
        let background = background.clone();
        match &background.data {
            CustomBackgroundData::Gradient { data } => {
                let selected = wallpaper.enabled
                    && current_gradient_id.as_deref() == Some(data.gradient.id.as_str());
                let colors: Vec<&str> = data.gradient.colors.iter().map(String::as_str).collect();
                let pair = [
                    colors.first().copied().unwrap_or("#000000"),
                    colors.last().copied().unwrap_or("#ffffff"),
                ];
                let gradient = data.gradient.clone();
                tiles.push(gradient_tile(
                    gpui::ElementId::Name(gpui::SharedString::from(format!(
                        "video-custom-{index}"
                    ))),
                    background.id.as_str(),
                    &pair,
                    gradient.angle,
                    tile,
                    selected,
                    theme,
                    move |_, cx| {
                        if let Some(entity) = entity.upgrade() {
                            entity.update(cx, |this, cx| {
                                this.update_wallpaper(cx, |wallpaper| {
                                    wallpaper.enabled = true;
                                    wallpaper.gradient = serde_json::to_value(&gradient).ok();
                                    wallpaper.background_image = None;
                                    if wallpaper.padding == 0.0 {
                                        wallpaper.padding = 50.0;
                                    }
                                });
                            });
                        }
                    },
                ));
            }
            CustomBackgroundData::Image { data } => {
                let selected = wallpaper.enabled
                    && wallpaper.background_image.as_deref() == Some(data.image_url.as_str());
                let path = data.image_url.clone();
                tiles.push(icon_tile(
                    gpui::ElementId::Name(gpui::SharedString::from(format!(
                        "video-custom-image-{index}"
                    ))),
                    "Custom image",
                    "image",
                    tile,
                    selected,
                    theme,
                    move |_, cx| {
                        if let Some(entity) = entity.upgrade() {
                            entity.update(cx, |this, cx| {
                                this.update_wallpaper(cx, |wallpaper| {
                                    wallpaper.enabled = true;
                                    wallpaper.background_image = Some(path.clone());
                                    wallpaper.gradient = None;
                                    if wallpaper.padding == 0.0 {
                                        wallpaper.padding = 50.0;
                                    }
                                });
                            });
                        }
                    },
                ));
            }
        }
    }

    let add = entity.clone();
    let add_name = "Add Background";
    div()
        .flex()
        .flex_col()
        .gap(px(chrome::WALLPAPER_SECTION_GAP))
        .pt(px(chrome::SECTION_GAP - chrome::VIDEO_PANEL_GAP))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(crate::ui::primitives::section_eyebrow("Backgrounds", theme))
                .child(icon_button::with_tooltip(
                    add_name,
                    icon_button::compact_sm_muted("video-wallpaper-add", "plus", add_name)
                        .on_press(move |_event, window, cx| {
                            let Some(entity) = add.upgrade() else {
                                return;
                            };
                            let dialog = crate::editor::background::image_picker(window);
                            entity.update(cx, move |this, cx| {
                                this.choose_file(dialog, cx, |this, path, cx| {
                                    let path = path.to_string_lossy().to_string();
                                    this.update_wallpaper(cx, move |wallpaper| {
                                        wallpaper.enabled = true;
                                        wallpaper.background_image = Some(path);
                                        wallpaper.gradient = None;
                                        if wallpaper.padding == 0.0 {
                                            wallpaper.padding = 50.0;
                                        }
                                    });
                                });
                            });
                        }),
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(chrome::WALLPAPER_GRID_GAP))
                .children(tiles),
        )
        .into_any_element()
}

fn keyboard_panel(
    view: &VideoEditorWindow,
    state: &VideoEditorState,
    has_keyboard: bool,
    theme: &ThemeVars,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    if !has_keyboard {
        return kit::empty_state(&["No keyboard data available for this video."], theme);
    }

    let style = state.keyboard_style.clone();
    let mut children = vec![
        kit::header(
            "Keyboard Overlay",
            "Display key presses during playback",
            None,
            theme,
            cx,
            |_, _, _| {},
        ),
        kit::switch_row(
            "keyboard-visible",
            "Show Keys",
            None,
            style.visible,
            theme,
            cx,
            |this, value, cx| this.update_keyboard(cx, move |style| style.visible = value),
        ),
    ];

    if style.visible {
        children.push(kit::tab_row(
            "keyboard-font-size",
            "Size",
            &style.font_size,
            &styles::SIZE_OPTIONS,
            theme,
            cx,
            |this, value, cx| {
                this.update_keyboard(cx, move |style| style.font_size = value.clone())
            },
        ));
        children.push(kit::reset_button(
            "keyboard-reset",
            theme,
            cx,
            |this, cx| {
                this.update_keyboard(cx, |style| *style = KeyboardStyle::default());
            },
        ));
    }

    kit::panel(
        SidebarTab::Keyboard,
        &view.panel_scroll,
        children,
        window,
        cx,
    )
}

fn subtitle_panel(
    view: &VideoEditorWindow,
    state: &VideoEditorState,
    has_mic: bool,
    theme: &ThemeVars,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let (has_subtitles, count, is_transcribing, model) = {
        let editor = view;
        (
            editor.has_subtitles(),
            editor.subtitle_count(),
            editor.is_transcribing(),
            editor.transcription_model().to_string(),
        )
    };

    if !has_subtitles {
        let description = if has_mic {
            "Generate subtitles from microphone audio or import manually"
        } else {
            "No microphone audio available. Import subtitles manually."
        };
        let mut children = vec![kit::header(
            "Subtitles",
            description,
            None,
            theme,
            cx,
            |_, _, _| {},
        )];
        if has_mic {
            children.push(kit::section_eyebrow("Subtitles", theme));
            children.push(kit::tab_row(
                "subtitle-model",
                "Model",
                &model,
                &WHISPER_MODELS,
                theme,
                cx,
                |this, value, cx| this.set_transcription_model(value.to_string(), cx),
            ));
            if let Some((_, description, download, memory)) =
                WHISPER_MODEL_META.iter().find(|meta| meta.0 == model)
            {
                children.push(kit::hint(*description, theme));
                children.push(kit::hint(
                    format!("Download: {download} (first time only) · Memory: {memory}"),
                    theme,
                ));
            }
            children.push(kit::field(
                "Custom Prompt (optional)",
                herogpui::components::TextArea::new(view.prompt_field.clone())
                    .rows(4)
                    .placeholder("Add context to improve accuracy...")
                    .into_any_element(),
                theme,
            ));
            children.push(kit::hint(
                "Add context like speaker names, technical terms, or topics",
                theme,
            ));
            children.push(match is_transcribing {
                true => kit::tertiary_spinner_button(
                    "subtitle-generate",
                    view.transcription_label(),
                    cx,
                    |this, cx| this.generate_subtitles(cx),
                ),
                false => kit::tertiary_button(
                    "subtitle-generate",
                    view.transcription_label(),
                    "subtitles",
                    false,
                    theme,
                    cx,
                    |this, cx| this.generate_subtitles(cx),
                ),
            });
            if let Some(error) = view.transcription_error() {
                children.push(kit::error(error.to_string(), theme));
            }
            children.push(kit::labelled_separator("or", theme));
        }
        children.push(kit::note(
            if has_mic {
                "You can also add subtitles manually by importing a JSON/SRT file or creating them in the editor."
            } else {
                "You can add subtitles manually by importing a JSON/SRT file or creating them in the editor."
            },
            theme,
        ));
        children.push(kit::tertiary_window_button(
            "subtitle-import",
            "Import from File",
            "file-up",
            false,
            theme,
            cx,
            |this, window, cx| this.import_subtitles(window, cx),
        ));
        children.push(kit::tertiary_button(
            "subtitle-add-first-cue",
            "Add Cue",
            "plus",
            false,
            theme,
            cx,
            |this, cx| this.add_subtitle_cue(cx),
        ));
        children.push(kit::tertiary_button(
            "subtitle-create",
            "Create Manually",
            "edit-3",
            false,
            theme,
            cx,
            |this, cx| this.open_data_editor(data_editor::DataKind::Subtitle, cx),
        ));
        children.push(format_card(
            "Subtitle Data Format",
            "Subtitle data is a JSON file containing segments with start/end times (in seconds) and text content. You can also import standard SRT files.",
            theme,
        ));
        return kit::panel(
            SidebarTab::Subtitle,
            &view.panel_scroll,
            children,
            window,
            cx,
        );
    }

    let style = state.subtitle_style.clone();
    let mut children = vec![kit::header(
        "Subtitles",
        "Show subtitles in your video",
        Some(style.visible),
        theme,
        cx,
        |this, value, cx| this.update_subtitle(cx, move |style| style.visible = value),
    )];

    if !style.visible {
        children.push(kit::note(
            "Subtitles are disabled. Enable them to show subtitles in your video.",
            theme,
        ));
        return kit::panel(
            SidebarTab::Subtitle,
            &view.panel_scroll,
            children,
            window,
            cx,
        );
    }

    children.extend([
        kit::tab_row(
            "subtitle-font-size",
            "Size",
            &style.font_size,
            &styles::SIZE_OPTIONS,
            theme,
            cx,
            |this, value, cx| {
                this.update_subtitle(cx, move |style| style.font_size = value.clone())
            },
        ),
        kit::tab_row(
            "subtitle-position",
            "Position",
            &style.position,
            &styles::SUBTITLE_POSITIONS,
            theme,
            cx,
            |this, value, cx| this.update_subtitle(cx, move |style| style.position = value.clone()),
        ),
        kit::tab_row(
            "subtitle-background",
            "Background",
            &style.background_color,
            &styles::SUBTITLE_BACKGROUNDS,
            theme,
            cx,
            |this, value, cx| {
                this.update_subtitle(cx, move |style| style.background_color = value.clone())
            },
        ),
    ]);
    children.extend(
        crate::windows::video_editor::subtitle_editor::render_cue_editor(
            view, state, theme, window, cx,
        ),
    );
    children.push(kit::data_editor_section(
        "Subtitle Data",
        div()
            .flex()
            .flex_row()
            .gap(px(8.0))
            .child(kit::tertiary_button(
                "subtitle-edit-data",
                "Edit",
                "edit-3",
                false,
                theme,
                cx,
                |this, cx| this.open_data_editor(data_editor::DataKind::Subtitle, cx),
            ))
            .child(kit::tertiary_window_button(
                "subtitle-import-data",
                "Import",
                "file-up",
                false,
                theme,
                cx,
                |this, window, cx| this.import_subtitles(window, cx),
            ))
            .into_any_element(),
        Some(
            view.subtitle_summary()
                .unwrap_or_else(|| SharedString::from(format!("{count} segments"))),
        ),
        theme,
    ));
    if has_mic {
        children.push(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(kit::tertiary_text_button(
                    "subtitle-regenerate",
                    "Regenerate",
                    is_transcribing,
                    false,
                    cx,
                    |this, cx| this.generate_subtitles(cx),
                ))
                .child(kit::tertiary_text_button(
                    "subtitle-delete",
                    "Delete",
                    is_transcribing,
                    true,
                    cx,
                    |this, cx| this.delete_subtitles(cx),
                ))
                .into_any_element(),
        );
    } else {
        children.push(kit::tertiary_text_button(
            "subtitle-delete",
            "Delete Subtitles",
            false,
            true,
            cx,
            |this, cx| this.delete_subtitles(cx),
        ));
    }
    children.push(kit::reset_button(
        "subtitle-reset",
        theme,
        cx,
        |this, cx| {
            this.update_subtitle(cx, |style| *style = SubtitleStyle::default());
        },
    ));

    kit::panel(
        SidebarTab::Subtitle,
        &view.panel_scroll,
        children,
        window,
        cx,
    )
}

const WHISPER_MODELS: [(&str, &str); 3] =
    [("base", "Base"), ("small", "Small"), ("medium", "Medium")];

const WHISPER_MODEL_META: [(&str, &str, &str, &str); 3] = [
    ("base", "Fast, basic accuracy", "~142 MB", "~500 MB"),
    ("small", "Balanced speed and accuracy", "~466 MB", "~1 GB"),
    ("medium", "Slower, higher accuracy", "~1.5 GB", "~2.6 GB"),
];

fn first_frame_panel(
    view: &VideoEditorWindow,
    state: &VideoEditorState,
    theme: &ThemeVars,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let settings = state.first_frame.clone();
    let mut children = vec![kit::header(
        "First Frame",
        "Add a thumbnail image shown as the first frame of your video",
        None,
        theme,
        cx,
        |_, _, _| {},
    )];

    match settings.image_data.as_deref() {
        None => {
            children.push(kit::tertiary_window_button(
                "first-frame-upload",
                "Upload Image",
                "frame",
                false,
                theme,
                cx,
                |this, window, cx| this.pick_first_frame(window, cx),
            ));
        }
        Some(path) => {
            children.push(
                crate::ui::primitives::content_surface(theme)
                    .w_full()
                    .aspect_ratio(16.0 / 9.0)
                    .overflow_hidden()
                    .child(
                        gpui::img(std::path::PathBuf::from(path))
                            .w_full()
                            .h_full()
                            .object_fit(gpui::ObjectFit::Cover)
                            .when(crate::ui::chrome::is_macos(), |el| el.rounded(px(7.0))),
                    )
                    .into_any_element(),
            );
            children.push(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.0))
                    .child(kit::tertiary_window_button(
                        "first-frame-replace",
                        "Replace",
                        "frame",
                        false,
                        theme,
                        cx,
                        |this, window, cx| this.pick_first_frame(window, cx),
                    ))
                    .child(
                        icon_button::compact_sm(
                            "first-frame-remove",
                            "trash-2",
                            "Remove first frame",
                        )
                        .variant(Variant::Tertiary)
                        .on_press(
                            cx.listener(|this, _event, _window, cx| this.clear_first_frame(cx)),
                        ),
                    )
                    .into_any_element(),
            );
            children.push(kit::tab_row(
                "first-frame-fit",
                "Fit Mode",
                &settings.fit,
                &styles::FIRST_FRAME_FITS,
                theme,
                cx,
                |this, value, cx| {
                    this.update_first_frame(cx, move |settings| settings.fit = value.clone())
                },
            ));
        }
    }

    kit::panel(
        SidebarTab::FirstFrame,
        &view.panel_scroll,
        children,
        window,
        cx,
    )
}

pub(crate) fn format_export_time(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn export_panel(
    view: &VideoEditorWindow,
    state: &VideoEditorState,
    is_exporting: bool,
    export_progress: f32,
    menu: &MenuHandle,
    theme: &ThemeVars,
    window: &mut gpui::Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let settings = state.export_settings.clone();
    let allowed_resolutions = styles::format_resolutions(&settings.format);
    let allowed_frame_rates = styles::format_frame_rates(&settings.format);
    let resolutions: Vec<(&'static str, &'static str)> = styles::EXPORT_RESOLUTIONS
        .iter()
        .copied()
        .filter(|(value, _)| allowed_resolutions.contains(value))
        .collect();
    let frame_rates: Vec<(&'static str, &'static str)> = styles::EXPORT_FRAME_RATES
        .iter()
        .copied()
        .filter(|(value, _)| allowed_frame_rates.contains(value))
        .collect();

    let settings_children = vec![
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(crate::ui::primitives::section_eyebrow("Export", theme))
            .child(kit::header(
                "Export Settings",
                "Configure video export options",
                None,
                theme,
                cx,
                |_, _, _| {},
            ))
            .into_any_element(),
        kit::select_row(
            "export-format",
            None,
            "Format",
            &settings.format,
            &styles::EXPORT_FORMATS,
            menu,
            theme,
            cx,
            |this, value, cx| {
                this.update_export(cx, move |settings| settings.format = value.clone())
            },
        ),
        kit::select_row(
            "export-resolution",
            None,
            "Resolution",
            &settings.resolution,
            &resolutions,
            menu,
            theme,
            cx,
            |this, value, cx| {
                this.update_export(cx, move |settings| settings.resolution = value.clone())
            },
        ),
        kit::select_row(
            "export-quality",
            None,
            "Compression",
            &settings.quality_preset,
            &styles::EXPORT_QUALITY_PRESETS,
            menu,
            theme,
            cx,
            |this, value, cx| {
                this.update_export(cx, move |settings| settings.quality_preset = value.clone())
            },
        ),
        kit::select_row(
            "export-frame-rate",
            None,
            "Frame Rate",
            &settings.frame_rate,
            &frame_rates,
            menu,
            theme,
            cx,
            |this, value, cx| {
                this.update_export(cx, move |settings| settings.frame_rate = value.clone())
            },
        ),
    ];

    let (upload_to_cloud, cloud_upload, uploaded_url) = {
        let editor = view;
        (
            editor.upload_to_cloud,
            editor.cloud_upload,
            editor.uploaded_url.clone(),
        )
    };
    let cloud_configured = crate::cloud::is_configured(&crate::state::state(cx).config.get().cloud);
    let mut footer = vec![kit::switch_row(
        "export-open-in-finder",
        "Show in folder after export",
        None,
        settings.open_in_finder,
        theme,
        cx,
        |this, value, cx| this.update_export(cx, move |settings| settings.open_in_finder = value),
    )];
    footer.push(kit::switch_row(
        "export-upload-cloud",
        "Upload to cloud after export",
        None,
        cloud_configured && upload_to_cloud,
        theme,
        cx,
        |this, value, cx| this.set_upload_to_cloud(value, cx),
    ));
    if !cloud_configured {
        footer.push(kit::hint(
            "Configure cloud storage in Settings to enable.",
            theme,
        ));
    }
    match cloud_upload {
        crate::cloud::UploadState::Uploading => {
            footer.push(kit::hint("Uploading to cloud...", theme));
            footer.push(
                herogpui::ProgressBar::new("export-cloud-progress")
                    .is_indeterminate(true)
                    .into_any_element(),
            );
            footer.push(kit::tertiary_text_button(
                "export-cloud-cancel",
                "Cancel",
                false,
                false,
                cx,
                |this, cx| this.cancel_cloud_upload(cx),
            ));
        }
        crate::cloud::UploadState::Error => {
            footer.push(kit::hint("Cloud upload failed. Please try again.", theme));
        }
        crate::cloud::UploadState::Success => {
            if let Some(url) = uploaded_url {
                let copied = view.url_recently_copied(cx);
                footer.push(
                    crate::ui::primitives::content_surface(theme)
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .p(px(12.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(theme.primary)
                                        .child(crate::ui::icon::icon_element("check", px(14.0))),
                                )
                                .child(
                                    div()
                                        .text_size(px(crate::ui::chrome::TEXT_XS))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child("Uploaded to cloud"),
                                ),
                        )
                        .child(
                            herogpui::components::Tooltip::new(url.clone()).child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(crate::ui::font::MONO_FONT)
                                    .text_size(px(crate::ui::chrome::TEXT_XS))
                                    .text_color(theme.muted_foreground)
                                    .child(SharedString::from(url)),
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap(px(8.0))
                                .child(div().flex_1().min_w_0().child(kit::tertiary_button(
                                    "export-cloud-copy",
                                    if copied { "Copied" } else { "Copy" },
                                    if copied { "check" } else { "copy" },
                                    false,
                                    theme,
                                    cx,
                                    |this, cx| this.copy_uploaded_url(cx),
                                )))
                                .child(div().flex_1().min_w_0().child(kit::tertiary_button(
                                    "export-cloud-open",
                                    "Open",
                                    "external-link",
                                    false,
                                    theme,
                                    cx,
                                    |this, cx| this.open_uploaded_url(cx),
                                ))),
                        )
                        .into_any_element(),
                );
            }
        }
        crate::cloud::UploadState::Idle => {}
    }

    if is_exporting
        && view
            .export_cancelled
            .load(std::sync::atomic::Ordering::Relaxed)
    {
        let status = div().child(kit::progress_label("Canceling...", theme));
        #[cfg(feature = "parity")]
        let status = status.on_children_prepainted(|bounds, _, _| {
            crate::ui::parity::record("video-export-canceling", bounds);
        });
        footer.push(
            status
                .debug_selector(|| "video-export-canceling".to_string())
                .into_any_element(),
        );
    } else if is_exporting {
        footer.push(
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
                        .child(kit::progress_label("Exporting...", theme))
                        .child(kit::hint_inline(
                            format!("{}%", (export_progress * 100.0).round() as i32),
                            theme,
                        )),
                )
                .child(
                    herogpui::ProgressBar::new("video-export-panel-progress")
                        .value(export_progress * 100.0),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(kit::hint_inline(
                            format!(
                                "{} elapsed",
                                format_export_time(view.export_elapsed_secs(cx))
                            ),
                            theme,
                        ))
                        .child(kit::hint_inline(
                            match view.export_remaining_secs() {
                                Some(remaining) => {
                                    format!("{} remaining", format_export_time(remaining))
                                }
                                None => "Calculating...".to_string(),
                            },
                            theme,
                        )),
                )
                .into_any_element(),
        );
        footer.push(kit::tertiary_button(
            "export-cancel",
            "Cancel",
            "x",
            false,
            theme,
            cx,
            |this, cx| this.cancel_export(cx),
        ));
    } else {
        let start = div()
            .w_full()
            .debug_selector(|| "video-export-start".to_string())
            .child(
                Button::new("export-start")
                    .variant(Variant::Tertiary)
                    .recipe("compact")
                    .label(styles::format_button_label(&settings.format))
                    .full_width(true)
                    .on_press(
                        cx.listener(|this, _event, window, cx| this.start_export(window, cx)),
                    ),
            );
        #[cfg(feature = "parity")]
        let start = start.on_children_prepainted(|bounds, _, _| {
            crate::ui::parity::record("video-export-start", bounds);
        });
        footer.push(start.into_any_element());
    }
    if let Some(error) = view.export_error() {
        footer.push(kit::error(error, theme));
    }

    let footer = div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .border_t_1()
        .border_color(theme.hairline_soft)
        .p(px(crate::ui::chrome::VIDEO_PANEL_PAD))
        .children(footer);
    let reveal = crate::ui::chrome::is_macos().then(|| {
        crate::ui::focus_reveal::FocusReveal::vertical(
            "video-export-field-scroll",
            &view.export_scroll,
            window,
            cx,
        )
    });
    let settings_children = settings_children
        .into_iter()
        .enumerate()
        .map(|(index, field)| match &reveal {
            Some(reveal) => reveal.wrap(format!("video-export-field-{index}"), field, window, cx),
            None => field,
        });
    let panel = div()
        .flex()
        .flex_col()
        .size_full()
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .id("video-export-settings")
                        .track_scroll(&view.export_scroll)
                        .flex()
                        .flex_col()
                        .size_full()
                        .gap(px(crate::ui::chrome::VIDEO_PANEL_GAP))
                        .overflow_y_scroll()
                        .p(px(crate::ui::chrome::VIDEO_PANEL_PAD))
                        .children(settings_children),
                )
                .child(crate::windows::scrollbars::app_vertical(
                    "video-export-settings-scrollbar",
                    &view.export_scroll,
                )),
        )
        .child(footer);
    #[cfg(feature = "parity")]
    let panel = panel.on_children_prepainted(|bounds, _, _| {
        crate::ui::parity::record("video-export-panel", bounds);
    });
    panel
        .id("video-export-panel")
        .debug_selector(|| "video-export-panel".to_string())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use gpui::{px, size};
    use herogpui::gpui;
    use herogpui::test::TestWindowExt;

    use crate::video::audio_tracks::MIC_SOURCE;
    use crate::video::project;
    use crate::windows::video_editor::looks;
    use crate::windows::video_editor::model::{self, MusicTrack, Segment, VideoEditorState};
    use crate::windows::video_editor::sidebar::SidebarTab;
    use crate::windows::video_editor::VideoEditorWindow;

    fn test_state(cx: &mut gpui::TestAppContext, dir: &Path) {
        let config = Arc::new(
            crate::config::store::ConfigStore::load_at(dir.join("config.json"))
                .expect("load config"),
        );
        cx.update(|cx| crate::state::set_test_state(cx, config));
    }

    #[herogpui::test]
    fn wallpaper_looks_apply_with_single_step_undo_and_redo(cx: &mut gpui::TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        test_state(cx, directory.path());
        let (editor, cx) = cx.add_window_view(|_, cx| {
            let mut editor = VideoEditorWindow::new_for_test(None, cx);
            editor.open_tab_for_test(SidebarTab::Wallpaper, cx);
            editor
        });
        cx.simulate_resize(size(px(1200.0), px(900.0)));
        cx.settle();

        for look in &looks::VISUAL_LOOKS {
            cx.expect(&format!("video-look-{}", look.id));
        }
        cx.read(|cx| {
            assert_eq!(
                looks::active_look_id(&editor.read(cx).state.wallpaper),
                Some("minimal")
            );
        });

        let studio = cx.expect("video-look-studio-dark").center();
        cx.simulate_click(studio, gpui::Modifiers::none());
        cx.settle();
        cx.read(|cx| {
            let wallpaper = &editor.read(cx).state.wallpaper;
            assert_eq!(looks::active_look_id(wallpaper), Some("studio-dark"));
            assert!(wallpaper.enabled);
            assert_eq!(wallpaper.padding, 100.0);
            assert_eq!(wallpaper.corners, 16.0);
            assert_eq!(wallpaper.shadow, 150.0);
        });

        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.undo(cx)));
        cx.settle();
        cx.read(|cx| {
            assert_eq!(
                looks::active_look_id(&editor.read(cx).state.wallpaper),
                Some("minimal")
            );
        });

        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.redo(cx)));
        cx.settle();
        cx.read(|cx| {
            assert_eq!(
                looks::active_look_id(&editor.read(cx).state.wallpaper),
                Some("studio-dark")
            );
        });
    }

    #[herogpui::test]
    fn camera_panel_renders_layout_selector_and_updates_layout_mode_with_undo(
        cx: &mut gpui::TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        test_state(cx, directory.path());
        let project_dir = directory.path().join("CameraLayout.poratake");
        std::fs::create_dir(&project_dir).unwrap();
        std::fs::write(project::camera_video_path(&project_dir), b"camera").unwrap();
        let mut state = VideoEditorState {
            source_duration: Some(4.0),
            segments: vec![Segment::spanning(4.0)],
            ..Default::default()
        };
        state.ui.sidebar_open = true;
        state.ui.sidebar_tab = SidebarTab::Camera.id().into();
        model::save_state(&project_dir, &state);

        let (editor, cx) =
            cx.add_window_view(|_, cx| VideoEditorWindow::new_for_test(Some(project_dir), cx));
        cx.simulate_resize(size(px(1200.0), px(900.0)));
        cx.settle();

        cx.expect("camera-layout-mode");
        cx.read(|cx| {
            assert_eq!(
                editor.read(cx).state.camera_style.normalized_layout_mode(),
                "pip"
            );
        });

        for mode in ["split", "camera-focus", "screen-only", "pip"] {
            cx.update(|_, cx| {
                editor.update(cx, |editor, cx| {
                    editor.update_camera(cx, |style| style.layout_mode = mode.into());
                });
            });
            cx.settle();
            cx.expect("camera-layout-mode");
            cx.read(|cx| {
                assert_eq!(
                    editor.read(cx).state.camera_style.normalized_layout_mode(),
                    mode
                );
            });
        }

        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.undo(cx)));
        cx.settle();
        cx.read(|cx| {
            assert_eq!(
                editor.read(cx).state.camera_style.normalized_layout_mode(),
                "screen-only"
            );
        });
    }

    #[herogpui::test]
    fn audio_panel_voice_clarity_switch_toggles_mic_noise_reduction_with_undo(
        cx: &mut gpui::TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        test_state(cx, directory.path());
        let project_dir = directory.path().join("VoiceClarity.poratake");
        std::fs::create_dir(&project_dir).unwrap();
        let mut state = VideoEditorState {
            source_duration: Some(4.0),
            segments: vec![Segment::spanning(4.0)],
            music_tracks: vec![MusicTrack {
                id: "mic".into(),
                name: "Microphone".into(),
                source: MIC_SOURCE.into(),
                end_time: 4.0,
                ..Default::default()
            }],
            ..Default::default()
        };
        state.ui.sidebar_open = true;
        state.ui.sidebar_tab = SidebarTab::Audio.id().into();
        model::save_state(&project_dir, &state);

        let (editor, cx) =
            cx.add_window_view(|_, cx| VideoEditorWindow::new_for_test(Some(project_dir), cx));
        cx.simulate_resize(size(px(1200.0), px(900.0)));
        cx.settle();

        let row = cx.expect("audio-mic-noise-reduction");
        cx.read(|cx| assert!(!editor.read(cx).state.audio_style.mic_noise_reduction));

        let switch_target = gpui::point(row.right() - px(14.0), row.center().y);
        cx.simulate_click(switch_target, gpui::Modifiers::none());
        cx.settle();
        cx.read(|cx| assert!(editor.read(cx).state.audio_style.mic_noise_reduction));

        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.undo(cx)));
        cx.settle();
        cx.read(|cx| assert!(!editor.read(cx).state.audio_style.mic_noise_reduction));

        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.redo(cx)));
        cx.settle();
        cx.read(|cx| assert!(editor.read(cx).state.audio_style.mic_noise_reduction));
    }
}
