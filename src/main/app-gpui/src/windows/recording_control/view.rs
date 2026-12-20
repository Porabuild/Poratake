use super::*;

pub(super) fn overlay_icon(
    id: &'static str,
    icon: &'static str,
    tooltip: &'static str,
    disabled: bool,
    on_click: impl Fn(&mut RecordingControl, &mut Window, &mut Context<RecordingControl>) + 'static,
    cx: &mut Context<RecordingControl>,
    presenter: &Arc<crate::ui::tooltip::NativeTooltipPresenter>,
) -> AnyElement {
    RecordingControl::tooltip(
        id,
        tooltip,
        toolbar::icon(id, icon, tooltip)
            .is_disabled(disabled)
            .on_press(cx.listener(move |this, _, window, cx| {
                on_click(this, window, cx);
            })),
        None,
        presenter,
    )
}

fn width_probe(cx: &mut Context<RecordingControl>) -> AnyElement {
    let owner = cx.entity().downgrade();
    gpui::canvas(
        move |bounds: Bounds<Pixels>, _window: &mut Window, app: &mut App| {
            let width = f32::from(bounds.size.width);
            if width <= 0.0 {
                return;
            }
            let _ = owner.update(app, |this, cx| {
                if this.measured_width == Some(width) {
                    return;
                }
                this.measured_width = Some(width);
                cx.notify();
            });
        },
        |_bounds, _state: (), _window, _app| {},
    )
    .absolute()
    .size_full()
    .into_any_element()
}

impl Render for RecordingControl {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.pending_device_menu.is_none() && !self.menu.is_present(cx) {
            let panel = if self.video_settings_open && self.mode == Mode::PreRecording {
                ExpandedPanel::VideoSettings
            } else {
                ExpandedPanel::None
            };
            self.sync_window_bounds(window, cx, panel);
        }
        let theme = active_theme(cx);
        let paused = recorder::state() == recorder::RecorderState::Paused;
        let starting = recorder::state() == recorder::RecorderState::Starting;
        let stopping = recorder::state() == recorder::RecorderState::Stopping;
        let toggles = self.input_toggles(cx);
        let countdown = self.countdown_remaining;
        let top_padding = geometry::bar_top_padding(f32::from(window.viewport_size().height));

        let mut bar = toolbar::capture_bar(&theme);

        if let Some(name) = &self.target_name {
            use herogpui::a11y::{A11y as _, Name, Role};

            let bar_width = self
                .measured_width
                .unwrap_or_else(|| recording_control_width(self.mode == Mode::Recording, true));
            let window_width = f32::from(window.bounds().size.width);
            let bar_offset = ((window_width - bar_width) / 2.0).max(0.0);
            let tooltip_body_width = (window_width
                - bar_offset
                - chrome::OVERLAY_BORDER_WIDTH
                - chrome::OVERLAY_SURFACE_PADDING
                - chrome::RECORDING_TARGET_CHIP_MAX_W
                - 8.0
                - 12.0
                - 22.0)
                .max(1.0);
            let target_label = div()
                .id("recording-target-label")
                .tab_index(0)
                .a11y_named(Role::Label, &Name::labelled(name.clone()))
                .debug_selector(|| "recording-target-label".into())
                .max_w(px(chrome::RECORDING_TARGET_CHIP_MAX_W))
                .truncate()
                .rounded(px(chrome::RADIUS_3XL))
                .bg(theme.field_background)
                .px(px(8.0))
                .py(px(3.0))
                .text_size(px(12.0))
                .child(name.clone())
                .map(|label| crate::ui::primitives::keyboard_focus_ring(label, &theme, cx));
            bar = bar
                .child(Self::tooltip(
                    "recording-target-tip",
                    name.clone(),
                    target_label,
                    Some(tooltip_body_width),
                    &self.tooltip_presenter,
                ))
                .child(toolbar::group_divider(&theme));
        }

        #[cfg(feature = "parity")]
        let bar = bar.on_children_prepainted(|bounds, _, _| {
            crate::ui::parity::record("recording-controls", bounds);
        });
        let bar = bar.id("recording-control-bar");

        if self.mode == Mode::PreRecording {
            let start_name = "Start recording";
            return recording_shell(
                self,
                bar.child(Self::tooltip(
                    "recording-start",
                    start_name,
                    toolbar::button("recording-start", start_name)
                        .is_disabled(!self.start_enabled(cx))
                        .child(toolbar::filled_glyph(theme.accent, true))
                        .on_press(cx.listener(|this, _, window, cx| this.start(window, cx))),
                    None,
                    &self.tooltip_presenter,
                ))
                .child(toolbar::group_divider(&theme))
                .children(toggles)
                .child(toolbar::group_divider(&theme))
                .child(Self::tooltip(
                    "recording-video-settings",
                    "Video settings",
                    toolbar::selected_icon(
                        "recording-video-settings",
                        "sliders-horizontal",
                        self.video_settings_open,
                        &theme,
                        "Video settings",
                    )
                    .is_disabled(self.countdown_active)
                    .on_press(cx.listener(|this, _, window, cx| {
                        this.toggle_video_settings(window, cx);
                    })),
                    None,
                    &self.tooltip_presenter,
                ))
                .child(overlay_icon(
                    "recording-cancel",
                    "x",
                    "Close",
                    self.countdown_active,
                    |this, window, cx| this.cancel(window, cx),
                    cx,
                    &self.tooltip_presenter,
                )),
                &self.menu,
                &self.tooltip_presenter,
                countdown,
                top_padding,
                window,
                cx,
            );
        }

        let pause_disabled = starting || stopping;
        #[cfg(target_os = "macos")]
        let pause_disabled = pause_disabled || self.pause_pending;
        let stop_name = "Stop recording";
        recording_shell(
            self,
            bar.child(overlay_icon(
                "recording-pause",
                if paused { "play" } else { "pause" },
                if paused {
                    "Resume recording"
                } else {
                    "Pause recording"
                },
                pause_disabled,
                |this, _window, cx| this.toggle_pause(cx),
                cx,
                &self.tooltip_presenter,
            ))
            .child(Self::tooltip(
                "recording-stop",
                stop_name,
                toolbar::button("recording-stop", stop_name)
                    .is_disabled(stopping)
                    .child(toolbar::filled_glyph(theme.destructive, false))
                    .on_press(cx.listener(|this, _, window, cx| {
                        this.finish(false, window, cx);
                    })),
                None,
                &self.tooltip_presenter,
            ))
            .child(
                div()
                    .min_w(px(64.0))
                    .font_family(crate::ui::font::MONO_FONT)
                    .text_size(px(12.0))
                    .text_center()
                    .child(if stopping {
                        "Stopping".to_string()
                    } else if starting {
                        "Starting".to_string()
                    } else {
                        crate::util::format::format_elapsed(self.elapsed)
                    }),
            )
            .child(toolbar::group_divider(&theme))
            .children(toggles)
            .child(toolbar::group_divider(&theme))
            .child(overlay_icon(
                "recording-discard",
                "trash-2",
                "Discard recording",
                stopping,
                |this, window, cx| {
                    this.finish(true, window, cx);
                },
                cx,
                &self.tooltip_presenter,
            )),
            &self.menu,
            &self.tooltip_presenter,
            None,
            top_padding,
            window,
            cx,
        )
    }
}

fn recording_shell(
    control: &RecordingControl,
    bar: impl IntoElement,
    menu: &MenuHandle,
    presenter: &Arc<crate::ui::tooltip::NativeTooltipPresenter>,
    countdown: Option<u32>,
    top_padding: f32,
    window: &mut Window,
    cx: &mut Context<RecordingControl>,
) -> impl IntoElement {
    let show_video_settings = control.video_settings_open && control.mode == Mode::PreRecording;
    let modal_max_height = (f32::from(window.viewport_size().height)
        - top_padding
        - chrome::OVERLAY_BAR_HEIGHT
        - video_settings::MODAL_GAP
        - 12.0)
        .max(200.0);
    let theme = active_theme(cx);
    let content =
        crate::ui::font::root()
            .id("recording-control")
            .track_focus(&control.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .on_key_down(
                cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                    this.tooltip_presenter.dismiss_active(Some(window));
                    if event.keystroke.key != "escape" {
                        return;
                    }
                    if this.dismiss_expanded_panel(window, cx) {
                        cx.stop_propagation();
                        return;
                    }
                    if can_cancel_with_escape(this.mode) {
                        this.cancel(window, cx);
                    }
                }),
            )
            .when(cfg!(target_os = "macos"), |content| {
                content.capture_any_mouse_down(cx.listener(|_, _, _, cx| cx.notify()))
            })
            .pt(px(top_padding))
            .child(div().relative().child(bar).child(width_probe(cx)))
            .when(show_video_settings, |el| {
                el.child(div().mt(px(video_settings::MODAL_GAP)).child(
                    video_settings::render_modal(
                        "recording-video-settings",
                        &theme,
                        modal_max_height,
                        |this, window, cx| this.close_video_settings(window, cx),
                        cx,
                    ),
                ))
            })
            .when_some(countdown, |el, seconds| {
                el.child(
                    toolbar::surface(&theme)
                        .mt(px(8.0))
                        .gap(px(12.0))
                        .px(px(16.0))
                        .py(px(10.0))
                        .child(
                            div()
                                .font_family(crate::ui::font::MONO_FONT)
                                .text_size(px(30.0))
                                .line_height(px(30.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(seconds.to_string()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child("Recording starts soon"),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(theme.muted_foreground)
                                        .child("Press Escape to cancel"),
                                ),
                        )
                        .child(overlay_icon(
                            "recording-countdown-cancel",
                            "x",
                            "Cancel countdown",
                            false,
                            |this, window, cx| this.cancel(window, cx),
                            cx,
                            presenter,
                        )),
                )
            })
            .children(menu.render(cx));
    #[cfg(target_os = "macos")]
    let content = {
        let control = cx.entity().downgrade();
        let pointer_listener = gpui::canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let entering = control.clone();
                window.on_mouse_event(move |_: &gpui::MouseMoveEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        let _ = entering.update(cx, |this, _| {
                            this.pointer_inside = true;
                            this.tooltip_presenter.set_hover_suppressed(false);
                        });
                    }
                });
                let exiting = control.clone();
                window.on_mouse_event(move |_: &gpui::MouseExitEvent, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        let _ = exiting.update(cx, |this, _| {
                            this.pointer_inside = false;
                            this.tooltip_presenter.set_hover_suppressed(true);
                            this.tooltip_presenter.dismiss_active(Some(window));
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0();
        content.relative().child(pointer_listener)
    };
    crate::ui::window_root::focus_root(content, window, cx)
}
