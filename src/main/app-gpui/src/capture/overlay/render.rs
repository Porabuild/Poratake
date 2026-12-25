#[cfg(windows)]
use super::platform::order_overlay_below_recording_control;
use super::*;

impl Render for AreaOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(any(windows, target_os = "macos"))]
        if self.parked {
            return div().size_full().into_any_element();
        }
        #[cfg(all(feature = "parity", target_os = "macos"))]
        {
            self.rendered_active = true;
        }
        #[cfg(windows)]
        if self.surface_state == PooledSurfaceState::Clean {
            self.surface_state = PooledSurfaceState::Live;
        }
        #[cfg(target_os = "macos")]
        let window_hovered = self.pointer_inside;
        #[cfg(not(target_os = "macos"))]
        let window_hovered = window.is_window_hovered();
        if window.focused(cx).is_none() {
            window.focus(&self.focus_handle, cx);
        }
        let content = self.surface(window_hovered, window, cx);
        crate::ui::window_root::focus_root(content, window, cx)
            .key_context("AreaOverlay")
            .on_action(cx.listener(Self::on_cancel))
            .into_any_element()
    }
}

impl AreaOverlay {
    fn on_cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.handed_off {
            return;
        }
        if self.capture_settings_open {
            self.close_capture_settings(cx);
            cx.stop_propagation();
            return;
        }
        if self.menu.is_open(cx) {
            self.menu.close(window, cx);
            self.focus_all_in_one_menu_trigger(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.picking_color {
            self.stop_color_picker(cx);
            return;
        }
        if self.intent == crate::capture::intent::CaptureIntent::Recording {
            crate::windows::recording_control::RecordingControl::cancel_pre_recording(cx);
        }
        if self.intent == crate::capture::intent::CaptureIntent::EditorAttach {
            let coordinator = crate::state::coordinator(cx);
            coordinator.update(cx, |coordinator, cx| {
                coordinator.cancel_editor_attach(cx);
            });
        }
        dismiss(window, cx);
    }

    pub(crate) fn surface(
        &mut self,
        window_hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = crate::theme::vars::active_theme(cx);
        // The overlay's frame, handles and crosshairs are `border-primary` /
        // `bg-primary` / `bg-primary/70`, and `--primary` is the operating
        // system's accent rather than the theme's -- see `theme::vars`.
        let accent = theme.primary;

        let selection = self.selection();
        let dim = crate::ui::colors::black(crate::ui::chrome::OVERLAY_DIM);

        const ROOT_ID: &str = "area-overlay";
        let root = crate::ui::font::root()
            .id(ROOT_ID)
            .size_full()
            .key_context("AreaOverlay")
            .track_focus(&self.focus_handle);

        if self.handed_off {
            let viewport = window.viewport_size();
            return match selection {
                Some((origin, bounds)) => {
                    let left = (origin.x - px(1.0)).max(px(0.0));
                    let top = (origin.y - px(1.0)).max(px(0.0));
                    let right = (origin.x + bounds.width + px(1.0)).min(viewport.width);
                    let bottom = (origin.y + bounds.height + px(1.0)).min(viewport.height);
                    root.children(scrim_around(
                        point(left, top),
                        size(right - left, bottom - top),
                        window,
                        dim,
                    ))
                }
                None => root.child(div().absolute().inset_0().bg(dim)),
            };
        }

        let root = root
            .cursor(self.cursor)
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                if this.menu.is_open(cx) {
                    let menu = this.menu.clone();
                    let focus = this.focus_handle.clone();
                    let previous = window.focused(cx);
                    window.defer(cx, move |window, cx| {
                        if !menu.is_open(cx) && window.focused(cx) == previous {
                            window.focus(&focus, cx);
                        }
                    });
                    return;
                }
                this.menu_activation_key = None;
                this.menu_return_focus = false;
            }))
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if this.picking_color
                    && event.keystroke.key == "tab"
                    && !event.keystroke.modifiers.modified()
                {
                    this.cycle_color_format(cx);
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "escape" {
                    if this.capture_settings_open {
                        return;
                    }
                    if this.menu.is_open(cx) {
                        this.menu.close(window, cx);
                        this.focus_all_in_one_menu_trigger(window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    this.on_cancel(&Cancel, window, cx);
                    cx.stop_propagation();
                    return;
                }
                if this.menu.is_open(cx) && !event.keystroke.modifiers.modified() {
                    this.menu_activation_key = match event.keystroke.key.as_str() {
                        "enter" => Some("enter"),
                        "space" => Some("space"),
                        _ => None,
                    };
                    this.menu_return_focus = false;
                } else if !event.is_held {
                    this.menu_activation_key = None;
                    this.menu_return_focus = false;
                }
            }))
            .on_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, window, cx| {
                if this.menu_activation_key != Some(event.keystroke.key.as_str()) {
                    return;
                }
                this.menu_activation_key = None;
                let restore = std::mem::take(&mut this.menu_return_focus);
                if restore
                    && this.focus_handle.is_focused(window)
                    && this.all_in_one.is_some_and(|choices| {
                        choices.mode != crate::capture::all_in_one::Mode::Ocr
                    })
                {
                    this.focus_all_in_one_menu_trigger(window, cx);
                }
            }))
            .on_key_down(
                cx.listener(|this, event: &gpui::KeyDownEvent, _window, cx| {
                    if this.capture_settings_open && event.keystroke.key == "escape" {
                        this.close_capture_settings(cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_down))
            .on_mouse_move(cx.listener(Self::on_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_up));

        #[cfg(target_os = "macos")]
        let root = root.on_mouse_exit(cx.listener(|this, _, _, cx| {
            if this.pointer_inside {
                this.pointer_inside = false;
                this.pointer = None;
                this.hovered_window = None;
                cx.notify();
            }
        }));

        if self.picking_color {
            let entity = cx.entity().downgrade();
            let on_cycle = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                let _ = entity.update(cx, |this, cx| {
                    this.cycle_color_format(cx);
                });
            });
            return root.children(self.pointer.and_then(|pointer| {
                self.color_frame.as_ref().map(|frame| {
                    crate::capture::color_picker::render_interactive(
                        frame,
                        pointer,
                        self.color_format,
                        Some(on_cycle.clone()),
                        window,
                        &theme,
                    )
                })
            }));
        }

        let active_settings_mode = self
            .capture_settings_open
            .then_some(self.all_in_one)
            .flatten()
            .map(|choices| choices.mode)
            .filter(|mode| *mode != crate::capture::all_in_one::Mode::Ocr);
        let show_settings = active_settings_mode.is_some();
        let tooltip = self.all_in_one.is_some()
            && selection.is_none()
            && !show_settings
            && window.with_id(ROOT_ID, |window| {
                crate::capture::all_in_one_toolbar::tooltip_visible(window, cx)
            });
        let prompt_top = crate::ui::chrome::overlay_prompt_top(tooltip);
        let toolbar = self.all_in_one.map(|choices| {
            crate::capture::all_in_one_toolbar::render(
                choices,
                &self.menu,
                show_settings,
                &theme,
                cx,
            )
        });
        let settings_modal = active_settings_mode.and_then(|mode| {
            let top = crate::ui::chrome::OVERLAY_TOOLBAR_TOP
                + crate::ui::chrome::OVERLAY_BAR_HEIGHT
                + crate::windows::recording_control::video_settings::MODAL_GAP;
            let max_height = (f32::from(window.viewport_size().height) - top - 16.0).max(200.0);
            let modal = match mode {
                crate::capture::all_in_one::Mode::Record => {
                    crate::windows::recording_control::video_settings::render_modal(
                        "all-in-one-video-settings",
                        &theme,
                        max_height,
                        |this, _window, cx| this.close_capture_settings(cx),
                        cx,
                    )
                }
                crate::capture::all_in_one::Mode::Screenshot => {
                    crate::capture::screenshot_settings::render_modal(
                        "all-in-one-screenshot-settings",
                        &theme,
                        max_height,
                        |this, _window, cx| this.close_capture_settings(cx),
                        cx,
                    )
                }
                crate::capture::all_in_one::Mode::Ocr => return None,
            };
            Some(crate::ui::toolbar::overlay_row(top).child(modal))
        });

        if self.is_picking_windows() {
            let mut picking = root;
            let hovered_frame = if window_hovered && !show_settings {
                self.hovered_frame()
            } else {
                None
            };
            picking = match hovered_frame {
                Some((origin, frame)) => picking.children(scrim_around(origin, frame, window, dim)),
                None => picking.child(
                    div()
                        .debug_selector(|| "window-picker-dim".to_string())
                        .absolute()
                        .inset_0()
                        .bg(dim),
                ),
            };
            return picking
                .children(toolbar)
                .children((!show_settings).then(|| {
                    prompt(
                        crate::capture::intent::WINDOW_PICK_PROMPT,
                        prompt_top,
                        &theme,
                    )
                }))
                .children(settings_modal);
        }

        if let Some(dimmed) = self.screen_picker_dimmed(window_hovered) {
            let picking = if dimmed || show_settings {
                root.child(
                    div()
                        .debug_selector(|| "display-picker-dim".to_string())
                        .absolute()
                        .inset_0()
                        .bg(dim),
                )
            } else {
                root
            };
            return picking
                .children(toolbar)
                .children((!show_settings).then(|| {
                    prompt(
                        crate::capture::intent::DISPLAY_PICK_PROMPT,
                        prompt_top,
                        &theme,
                    )
                }))
                .children(settings_modal);
        }

        let element = match selection {
            None => root
                .child(div().absolute().inset_0().bg(dim))
                .children(
                    (!show_settings)
                        .then_some(self.pointer)
                        .flatten()
                        .map(|pointer| crosshair_guides(pointer, accent)),
                )
                .children(
                    (self.intent.shows_prompt() && !show_settings)
                        .then(|| prompt(self.intent.prompt(), prompt_top, &theme)),
                ),
            Some((origin, bounds_size)) => {
                let left_w = window.pixel_snap(origin.x);
                let top_h = window.pixel_snap(origin.y);
                let selection_width = window.pixel_snap(bounds_size.width);
                let selection_height = window.pixel_snap(bounds_size.height);
                let outline_width = window.pixel_snap(px(1.0));
                let right_x = left_w + selection_width;
                let bottom_y = top_h + selection_height;

                root.child(div().absolute().left_0().top_0().w(left_w).h_full().bg(dim))
                    .child(
                        div()
                            .absolute()
                            .left(right_x)
                            .right_0()
                            .top_0()
                            .h_full()
                            .bg(dim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(left_w)
                            .top_0()
                            .w(selection_width)
                            .h(top_h)
                            .bg(dim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(left_w)
                            .top(bottom_y)
                            .bottom_0()
                            .w(selection_width)
                            .bg(dim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(left_w - outline_width)
                            .top(top_h - outline_width)
                            .w(selection_width + outline_width * 2.0)
                            .h(selection_height + outline_width * 2.0)
                            .border_1()
                            .border_color(crate::ui::colors::black(0.35)),
                    )
                    .child({
                        let mut frame = div()
                            .absolute()
                            .left(origin.x)
                            .top(origin.y)
                            .w(bounds_size.width)
                            .h(bounds_size.height)
                            .border_1()
                            .border_color(accent);
                        for (handle_x, handle_y, handle_w, handle_h) in
                            crate::ui::chrome::overlay_handle_rects(
                                f32::from(bounds_size.width),
                                f32::from(bounds_size.height),
                            )
                        {
                            frame = frame.child(
                                div()
                                    .absolute()
                                    .left(px(handle_x))
                                    .top(px(handle_y))
                                    .w(px(handle_w))
                                    .h(px(handle_h))
                                    .bg(accent)
                                    .shadow(vec![gpui::BoxShadow {
                                        color: crate::ui::colors::black(0.2),
                                        offset: point(px(0.0), px(0.0)),
                                        blur_radius: px(0.0),
                                        spread_radius: px(1.0),
                                        inset: false,
                                    }]),
                            );
                        }
                        frame
                    })
                    .child({
                        let viewport_h = f32::from(window.viewport_size().height);
                        let top = f32::from(origin.y);
                        let height = f32::from(bounds_size.height);
                        let above = height < crate::ui::chrome::OVERLAY_LABEL_CLEARANCE
                            && top >= crate::ui::chrome::OVERLAY_LABEL_CLEARANCE
                            && !crate::ui::chrome::overlay_label_below(top, height, viewport_h);
                        let (anchor, label_y) = if above {
                            (gpui::Anchor::BottomCenter, top - 8.)
                        } else {
                            (
                                gpui::Anchor::TopCenter,
                                crate::ui::chrome::overlay_label_top(top, height, viewport_h),
                            )
                        };
                        gpui::anchored()
                            .anchor(anchor)
                            .position(point(origin.x + bounds_size.width / 2., px(label_y)))
                            .snap_to_window_with_margin(px(1.))
                            .child(
                                div()
                                    .debug_selector(|| "overlay-size-label".to_string())
                                    .rounded(px(crate::ui::chrome::OVERLAY_LABEL_RADIUS))
                                    .bg(theme.content_surface_fill.opacity(0.92))
                                    .px(px(crate::ui::chrome::OVERLAY_LABEL_PX))
                                    .py(px(crate::ui::chrome::OVERLAY_LABEL_PY))
                                    .text_size(px(crate::ui::chrome::OVERLAY_LABEL_SIZE))
                                    .text_color(theme.foreground)
                                    .font_family(crate::ui::font::MONO_FONT)
                                    .child(format!(
                                        "{} × {}",
                                        f32::from(bounds_size.width).round() as i32,
                                        f32::from(bounds_size.height).round() as i32
                                    )),
                            )
                    })
            }
        };

        element.children(toolbar).children(settings_modal)
    }
}

impl AreaOverlay {
    /// `startDrag`: a press on a handle resizes, inside the box moves, and
    /// anywhere else starts a new box.
    pub(super) fn on_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "macos")]
        if pending_recording_preparation(cx).is_some() || session(cx).timer_release_owner.is_some()
        {
            return;
        }
        if self.handed_off {
            return;
        }
        #[cfg(windows)]
        if self.intent == crate::capture::intent::CaptureIntent::Recording {
            order_overlay_below_recording_control(window);
        }
        if self.picking_color {
            if self.pick_color(event.position, cx) {
                dismiss(window, cx);
            }
            return;
        }
        if self.capture_settings_open {
            self.close_capture_settings(cx);
            return;
        }
        if self.menu.is_present(cx) {
            return;
        }
        if self.is_picking_windows() {
            self.hovered_window = self.window_at(event.position);
            cx.notify();
            self.confirm_window(window, cx);
            return;
        }
        if self.is_picking_screen() {
            self.confirm_screen(window, cx);
            return;
        }

        let bounds = self.viewport();
        let point = selection::clamp_point(self.to_selection_point(event.position), bounds);

        match selection::gesture_at(self.rect, point) {
            selection::Gesture::Resize { handle } => {
                self.interaction = Some(Interaction::Resizing { handle });
                self.cursor = handle.cursor();
            }
            selection::Gesture::Move { offset } => {
                self.interaction = Some(Interaction::Moving { offset });
                self.cursor = gpui::CursorStyle::ClosedHand;
            }
            selection::Gesture::Create => {
                self.interaction = Some(Interaction::Creating { start: point });
                self.rect = None;
                self.cursor = gpui::CursorStyle::Crosshair;
            }
        }
        cx.notify();
    }

    fn confirm_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        if self.release_before_timer(window, cx, Self::confirm_screen) {
            return;
        }
        let scale = self.scale;
        let capture = display_capture(self.display_bounds, scale, self.display_id);
        let rect = capture.rect;
        let intent = self.intent;
        if intent == crate::capture::intent::CaptureIntent::Recording {
            let all_in_one = self.all_in_one.is_some();
            if all_in_one {
                self.handed_off = true;
            }
            if self.screen_picker {
                conceal_screen_recording_pick(window, cx);
            } else {
                self.rect = Some(selection::Rect {
                    x: 0.0,
                    y: 0.0,
                    width: self.viewport().width,
                    height: self.viewport().height,
                });
            }
            begin_recording_after_icon_restore(
                cx,
                all_in_one,
                crate::video::recorder::RecordingTarget::Screen,
                rect,
                self.display_id,
                None,
                None,
                self.recording_preference_scope,
                |_| {},
            );
            cx.notify();
            return;
        }
        let capture = capture.with_full_display();
        let hide = take_capture_hide(cx);
        let Some(excluded_window_ids) = capture_overlay_window_ids(window, cx) else {
            dismiss(window, cx);
            crate::capture::desktop_icons::release_for_capture(hide, cx);
            crate::windows::toast::Toast::show(
                cx,
                "Capture Failed",
                "Could not exclude the capture selector",
            );
            return;
        };
        let owner = selection_owner(intent, cx);
        let coordinator = crate::state::coordinator(cx);
        let retained = retains_overlay_after_selection(intent);
        let reservation = (!retained && self.service.config.get().screenshot.freeze_screen)
            .then(|| self.service.reserve_cached_capture());
        let release_after = if !retained {
            conceal_for_intent(window, intent, owner, cx)
        } else if !hand_off_for_timer(cx) {
            crate::windows::toast::Toast::show(
                cx,
                "Timer Capture Failed",
                "Could not release the frozen screen",
            );
            dismiss(window, cx);
            crate::capture::desktop_icons::release_for_capture(hide, cx);
            return;
        } else {
            None
        };
        cx.defer(move |cx| {
            coordinator.update(cx, |coordinator, cx| {
                coordinator.capture_area_reserved(
                    capture,
                    intent,
                    excluded_window_ids,
                    reservation,
                    release_after,
                    hide,
                    owner,
                    cx,
                );
            });
        });
    }

    pub(super) fn on_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "macos")]
        if !self.pointer_inside {
            self.pointer_inside = true;
            cx.notify();
        }
        if self.pointer != Some(event.position) {
            self.pointer = Some(event.position);
            if self.picking_color
                || (!self.is_picking_windows()
                    && !self.is_picking_screen()
                    && self.rect.is_none()
                    && self.interaction.is_none())
            {
                cx.notify();
            }
        }
        if self.picking_color {
            if self.cursor != gpui::CursorStyle::Crosshair {
                self.cursor = gpui::CursorStyle::Crosshair;
                cx.notify();
            }
            return;
        }
        if self.is_picking_screen() {
            return;
        }
        if self.is_picking_windows() {
            let hovered = self.window_at(event.position);
            if hovered != self.hovered_window {
                self.hovered_window = hovered;
                cx.notify();
            }
            return;
        }
        if self.interaction.is_some() {
            self.drag_to(event.position, cx);
            return;
        }

        // With no gesture in flight the cursor still tracks the box, so the
        // move and resize affordances are discoverable.
        let bounds = self.viewport();
        let point = selection::clamp_point(self.to_selection_point(event.position), bounds);
        let cursor = selection::cursor_for(self.rect, point);
        if cursor != self.cursor {
            self.cursor = cursor;
            cx.notify();
        }
    }

    /// `endDrag`: a freshly drawn box is committed (or discarded when it is too
    /// small); an adjusted one stays put.
    fn on_up(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.handed_off {
            return;
        }
        #[cfg(windows)]
        if self.intent == crate::capture::intent::CaptureIntent::Recording {
            order_overlay_below_recording_control(window);
        }
        if self.is_picking_windows() {
            return;
        }
        self.drag_to(event.position, cx);
        let Some(interaction) = self.interaction.take() else {
            return;
        };

        let bounds = self.viewport();
        let point = selection::clamp_point(self.to_selection_point(event.position), bounds);
        self.cursor = selection::cursor_for(self.rect, point);

        if !matches!(interaction, Interaction::Creating { .. }) {
            if self.intent == crate::capture::intent::CaptureIntent::Recording {
                self.confirm(window, cx);
                return;
            }
            cx.notify();
            return;
        }

        match self.rect {
            Some(rect) if selection::is_usable_selection(rect) => self.confirm(window, cx),
            _ => {
                self.rect = None;
                cx.notify();
            }
        }
    }
}
