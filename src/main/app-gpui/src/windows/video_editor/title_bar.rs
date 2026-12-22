use gpui::{div, prelude::*, px, AnyElement, Context, SharedString, Styled, Window};
use herogpui::gpui;

use crate::system::accelerator;
use crate::theme::vars::ThemeVars;
use crate::ui::chrome;
use crate::ui::icon::icon_element;
use crate::ui::icon_button;
use crate::windows::video_editor::VideoEditorWindow;
use herogpui::components::{Button, Size, Tooltip, TooltipPlacement, Variant};

pub const TITLE_BAR_HEIGHT: f32 = chrome::EDITOR_TITLE_BAR_HEIGHT;
const RING_SIZE: f32 = 16.0;
const RING_STROKE: f32 = 2.0;
const EXPORT_POPOVER_WIDTH: f32 = 256.0;
const PROJECT_POPOVER_WIDTH: f32 = 320.0;
pub const EXPORT_POPOVER_ID: &str = "video-export-indicator";
pub const PROJECT_POPOVER_ID: &str = "video-project-path";

pub struct TitleBarState {
    pub file_name: SharedString,
    pub project_path: Option<SharedString>,
    pub can_undo: bool,
    pub can_redo: bool,
    pub is_sidebar_open: bool,
    pub is_exporting: bool,
    pub export_progress: f32,
    pub export_completed: bool,
    pub project_content: Option<AnyElement>,
    pub export_content: Option<AnyElement>,
}

fn progress_ring(progress: f32, theme: &ThemeVars) -> AnyElement {
    let track = theme.muted_foreground.opacity(0.3);
    let indicator = theme.foreground;
    let fraction = progress.clamp(0.0, 1.0);
    gpui::canvas(
        |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            let radius = (RING_SIZE - RING_STROKE) / 2.0;
            let center = gpui::point(
                bounds.origin.x + px(RING_SIZE / 2.0),
                bounds.origin.y + px(RING_SIZE / 2.0),
            );
            paint_arc(window, center, radius, 0.0, 1.0, track);
            if fraction > 0.0 {
                paint_arc(window, center, radius, 0.0, fraction, indicator);
            }
        },
    )
    .size(px(RING_SIZE))
    .into_any_element()
}

fn paint_arc(
    window: &mut Window,
    center: gpui::Point<gpui::Pixels>,
    radius: f32,
    from: f32,
    to: f32,
    color: gpui::Hsla,
) {
    const SEGMENTS: usize = 48;
    let steps = ((to - from) * SEGMENTS as f32).ceil().max(1.0) as usize;
    let mut builder = gpui::PathBuilder::stroke(px(RING_STROKE));
    if let gpui::PathStyle::Stroke(options) = &mut builder.style {
        options.line_cap = gpui::LineCap::Round;
        options.line_join = gpui::LineJoin::Round;
    }
    for step in 0..=steps {
        let fraction = from + (to - from) * (step as f32 / steps as f32);
        let angle = fraction * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
        let point = gpui::point(
            center.x + px(radius * angle.cos()),
            center.y + px(radius * angle.sin()),
        );
        match step {
            0 => builder.move_to(point),
            _ => builder.line_to(point),
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn completion_badge(size: f32, theme: &ThemeVars) -> AnyElement {
    div()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme.primary)
        .text_color(theme.primary_foreground)
        .child(icon_element("check", px(size * 0.625)))
        .into_any_element()
}

fn title_popover(
    id: &'static str,
    label: &'static str,
    width: f32,
    trigger: Button,
    body: AnyElement,
    window: &mut Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let state = window.use_keyed_state((gpui::ElementId::from(id), "open"), cx, |_, _| false);
    let open = *state.read(cx);
    let change = std::rc::Rc::new(cx.listener(move |this, value: &bool, _, cx| {
        state.update(cx, |open, cx| {
            *open = *value;
            cx.notify();
        });
        if *value && id == PROJECT_POPOVER_ID {
            this.prepare_project_popover(cx);
        }
    }));
    let press_change = change.clone();
    let trigger = trigger.on_press(move |_, window, cx| {
        press_change(&!open, window, cx);
        cx.stop_propagation();
    });
    let trigger = if id == PROJECT_POPOVER_ID {
        Tooltip::new(label)
            .placement(TooltipPlacement::BottomEnd)
            .child(trigger)
            .into_any_element()
    } else {
        trigger.into_any_element()
    };
    herogpui::components::Popover::new(trigger)
        .id((gpui::ElementId::from(id), "popover"))
        .aria_label(label)
        .panel_width(px(width))
        .padding(px(0.))
        .radius(px(chrome::POPOVER_RADIUS))
        .placement(herogpui::Placement::BottomEnd)
        .is_open(open)
        .on_open_change(move |value, window, cx| change(value, window, cx))
        .child(body)
        .into_any_element()
}

fn export_indicator(
    state: &TitleBarState,
    theme: &ThemeVars,
    body: AnyElement,
    window: &mut Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let complete = state.export_completed;
    let progress = state.export_progress;
    let content: AnyElement = match complete {
        true => completion_badge(RING_SIZE, theme),
        false => progress_ring(progress, theme),
    };
    title_popover(
        EXPORT_POPOVER_ID,
        "Export progress",
        EXPORT_POPOVER_WIDTH,
        Button::new(EXPORT_POPOVER_ID)
            .variant(Variant::Ghost)
            .recipe("ghost")
            .size(Size::Sm)
            .is_icon_only(true)
            .aria_label("Export")
            .sx(|el| el.size(px(28.0)))
            .child(div().size(px(RING_SIZE)).child(content)),
        body,
        window,
        cx,
    )
}

pub fn export_popover(
    complete: bool,
    cancelling: bool,
    progress: f32,
    elapsed: SharedString,
    remaining: SharedString,
    theme: &ThemeVars,
    on_cancel: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> gpui::Div {
    let card = div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .w(px(EXPORT_POPOVER_WIDTH))
        .p(px(12.0));
    if complete {
        return card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(completion_badge(20.0, theme))
                .child(
                    div()
                        .text_size(px(chrome::TEXT_SM))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child("Export Complete"),
                ),
        );
    }
    if cancelling {
        return card.child(
            div()
                .text_size(px(chrome::TEXT_SM))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child("Canceling..."),
        );
    }
    card.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(chrome::TEXT_SM))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child("Exporting..."),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(crate::ui::font::MONO_FONT)
                    .text_size(px(chrome::TEXT_XS))
                    .text_color(theme.muted_foreground)
                    .child(format!("{}%", (progress * 100.0).round() as i32)),
            ),
    )
    .child(herogpui::ProgressBar::new("video-export-popover-progress").value(progress * 100.0))
    .child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .font_family(crate::ui::font::MONO_FONT)
            .text_size(px(chrome::TEXT_XS))
            .text_color(theme.muted_foreground)
            .child(div().flex_none().child(elapsed))
            .child(div().flex_none().child(remaining)),
    )
    .child(
        crate::ui::rows::icon_text_button("video-export-popover-cancel", "Cancel", "x", 14.0, 6.0)
            .variant(Variant::Tertiary)
            .recipe("neutral")
            .recipe("compact")
            .full_width(true)
            .on_press(move |_event, window, cx| on_cancel(window, cx)),
    )
}

pub fn project_popover(
    path: SharedString,
    rename_field: gpui::Entity<herogpui::components::InputState>,
    rename_error: Option<SharedString>,
    copied: bool,
    theme: &ThemeVars,
    on_rename: impl Fn(&str, &mut Window, &mut gpui::App) + 'static,
    on_copy: impl Fn(&mut Window, &mut gpui::App) + 'static,
    on_reveal: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> gpui::Div {
    let submit_field = rename_field.clone();
    let submit = std::rc::Rc::new(on_rename);
    let pressed = submit.clone();
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .w(px(PROJECT_POPOVER_WIDTH))
        .p(px(12.0))
        .child(
            div()
                .text_size(px(chrome::TEXT_SM))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child("Project Name"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(
                    div().flex_1().min_w_0().child(
                        herogpui::components::TextField::new(rename_field)
                            .recipe("compact")
                            .on_submit({
                                let submit = submit.clone();
                                move |value, window, cx| submit(value, window, cx)
                            }),
                    ),
                )
                .child(
                    Button::new("video-project-rename-save")
                        .variant(Variant::Primary)
                        .recipe("compact")
                        .label("Save")
                        .on_press(move |_event, window, cx| {
                            let value = submit_field.read(cx).value().to_string();
                            pressed(&value, window, cx);
                        }),
                ),
        )
        .children(rename_error.map(|error| crate::ui::rows::error(error, theme)))
        .child(
            div()
                .text_size(px(chrome::TEXT_SM))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child("Project Path"),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .truncate()
                .rounded(px(chrome::RADIUS_3XL))
                .border_1()
                .border_color(theme.hairline_soft)
                .bg(theme.field_background)
                .px(px(8.0))
                .py(px(6.0))
                .font_family(crate::ui::font::MONO_FONT)
                .text_size(px(chrome::TEXT_XS))
                .text_color(theme.muted_foreground)
                .child(path),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(
                    div().flex_1().min_w_0().child(
                        crate::ui::rows::icon_text_button(
                            "video-project-copy-path",
                            "Copy Path",
                            if copied { "check" } else { "copy" },
                            14.0,
                            6.0,
                        )
                        .variant(Variant::Tertiary)
                        .recipe("neutral")
                        .recipe("compact")
                        .full_width(true)
                        .on_press(move |_event, window, cx| on_copy(window, cx)),
                    ),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        crate::ui::rows::icon_text_button(
                            "video-project-show-original",
                            "Show Original",
                            "folder-open",
                            14.0,
                            6.0,
                        )
                        .variant(Variant::Tertiary)
                        .recipe("neutral")
                        .recipe("compact")
                        .full_width(true)
                        .on_press(move |_event, window, cx| on_reveal(window, cx)),
                    ),
                ),
        )
}

pub fn render(
    mut state: TitleBarState,
    theme: &ThemeVars,
    window: &mut Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let mut primary_pill = crate::ui::primitives::inset_panel(theme)
        .h(px(chrome::TITLE_BAR_PILL_HEIGHT))
        .px(px(3.0))
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap(px(chrome::TITLE_BAR_GAP));

    if state.project_path.is_some() {
        let project_name = "Project Info";
        let body = state
            .project_content
            .take()
            .unwrap_or_else(|| div().into_any_element());
        let trigger = icon_button::compact_muted(PROJECT_POPOVER_ID, "folder-open", project_name);
        primary_pill = primary_pill.child(title_popover(
            PROJECT_POPOVER_ID,
            project_name,
            PROJECT_POPOVER_WIDTH,
            trigger,
            body,
            window,
            cx,
        ));
    }

    if state.is_exporting || state.export_completed {
        let body = state
            .export_content
            .take()
            .unwrap_or_else(|| div().into_any_element());
        primary_pill = primary_pill.child(export_indicator(&state, theme, body, window, cx));
    }

    let undo_name = "Undo";
    let redo_name = "Redo";
    let reset_name = "Reset to Defaults";
    let delete_name = "Delete Video";
    let sidebar_name = if state.is_sidebar_open {
        "Hide Sidebar"
    } else {
        "Show Sidebar"
    };
    primary_pill = primary_pill
        .child(crate::ui::toolbar::tooltip_button_at(
            icon_button::compact("video-undo", "rotate-ccw", undo_name)
                .is_disabled(!state.can_undo),
            TooltipPlacement::Bottom,
            icon_button::hinted(undo_name, &accelerator::display("CommandOrControl+Z")),
            cx,
            |this, _window, cx| this.undo(cx),
        ))
        .child(crate::ui::toolbar::tooltip_button_at(
            icon_button::compact("video-redo", "rotate-cw", redo_name).is_disabled(!state.can_redo),
            TooltipPlacement::Bottom,
            icon_button::hinted(redo_name, &accelerator::display("CommandOrControl+Shift+Z")),
            cx,
            |this, _window, cx| this.redo(cx),
        ))
        .child(crate::ui::toolbar::tooltip_button_at(
            icon_button::compact("video-reset", "refresh-ccw", reset_name),
            TooltipPlacement::Bottom,
            reset_name,
            cx,
            |this, window, cx| this.confirm_reset(window, cx),
        ))
        .child(crate::ui::toolbar::tooltip_button_at(
            icon_button::compact("video-delete", "trash-2", delete_name),
            TooltipPlacement::Bottom,
            icon_button::hinted(
                delete_name,
                &accelerator::display("CommandOrControl+Backspace"),
            ),
            cx,
            |this, window, cx| this.delete_recording(window, cx),
        ));

    let sidebar_pill = crate::ui::primitives::inset_panel(theme)
        .h(px(chrome::TITLE_BAR_PILL_HEIGHT))
        .px(px(3.0))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .child(crate::ui::toolbar::tooltip_button_at(
            icon_button::compact(
                "video-toggle-sidebar",
                if state.is_sidebar_open {
                    "panel-right-close"
                } else {
                    "panel-right-open"
                },
                sidebar_name,
            ),
            TooltipPlacement::BottomEnd,
            sidebar_name,
            cx,
            |this, _window, cx| this.toggle_sidebar(cx),
        ));

    let actions = div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_end()
        .gap(px(10.0))
        .mr(px(chrome::PANEL_INSET))
        .pt(px(chrome::PANEL_INSET))
        .child(primary_pill)
        .child(sidebar_pill);

    let mut name = crate::ui::window_controls::drag_area("video-title-drag")
        .flex()
        .flex_row()
        .items_center()
        .flex_1()
        .min_w_0()
        .h_full()
        .pt(px(chrome::PANEL_INSET))
        .pl(px(chrome::PANEL_INSET + 2.0))
        .text_color(theme.muted_foreground);
    if chrome::is_macos() {
        name = name.pl(px(chrome::MACOS_TITLE_LEADING_INSET + chrome::PANEL_INSET));
    }
    name = name.child(
        div()
            .id("video-title")
            .w(px(0.0))
            .h_full()
            .flex_none()
            .debug_selector(|| "video-title".to_string()),
    );

    let name_content = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .flex_1()
        .min_w_0()
        .child(
            div()
                .flex_shrink_0()
                .text_color(theme.muted_foreground.opacity(0.75))
                .child(icon_element("film", px(14.0))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(chrome::VIDEO_FILENAME_SIZE))
                .child(state.file_name.clone()),
        );

    let mut bar = div()
        .flex()
        .flex_row()
        .items_start()
        .h(px(TITLE_BAR_HEIGHT))
        .w_full()
        .flex_none()
        .bg(theme.background)
        .child(name.child(name_content))
        .child(actions);
    if !chrome::is_macos() {
        bar = bar.child(crate::ui::window_controls::render_editor(window, cx, theme));
    }
    bar.into_any_element()
}
