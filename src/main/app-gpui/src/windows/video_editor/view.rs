use super::layout::sidebar_animation_visibility;
use super::*;

impl Render for VideoEditorWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = active_theme(cx);
        let sidebar_shortcuts = crate::state::state(cx)
            .config
            .read(|config| config.shortcuts.video_editor_sidebar.clone());
        let total_duration = self.total_duration();
        let has_project = self.path.is_some();
        let file_name = self
            .path
            .as_deref()
            .map(model::project_display_name)
            .unwrap_or_else(|| "Untitled".to_string());
        let has_camera = self.sidecars.camera;
        let has_mic = self.sidecars.mic;

        let title = title_bar::render(
            title_bar::TitleBarState {
                file_name: file_name.into(),
                project_path: self
                    .path
                    .as_ref()
                    .map(|path| SharedString::from(path.to_string_lossy().to_string())),
                can_undo: !self.history.is_empty(),
                can_redo: !self.future.is_empty(),
                is_sidebar_open: self.state.ui.sidebar_open,
                is_exporting: self.is_exporting,
                export_progress: self.displayed_progress,
                export_completed: self.is_export_complete(cx),
                project_content: has_project.then(|| {
                    self.title_popover_body(title_bar::PROJECT_POPOVER_ID, cx)
                        .into_any_element()
                }),
                export_content: (self.is_exporting || self.is_export_complete(cx)).then(|| {
                    self.title_popover_body(title_bar::EXPORT_POPOVER_ID, cx)
                        .into_any_element()
                }),
            },
            &theme,
            window,
            cx,
        );

        let stage_content: gpui::AnyElement = if self.preview_image.is_some() {
            self.preview_stage
                .clone()
                .cached(gpui::StyleRefinement::default().size_full())
                .into_any_element()
        } else {
            self.preview_stage.clone().into_any_element()
        };

        let scale = window.scale_factor().max(1.0);
        let mut stage_box = div()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(crate::ui::chrome::CONTENT_SURFACE_RADIUS))
            .overflow_hidden();
        if let Some((width, height)) = fitted_stage_size(
            *self.preview_viewport_physical.borrow(),
            self.composition_size,
            scale,
        ) {
            stage_box = stage_box.w(px(width)).h(px(height));
        } else {
            stage_box = stage_box.size_full();
            if let Some((width, height)) = self.composition_size {
                stage_box = stage_box.max_w(px(width as f32)).max_h(px(height as f32));
            }
        }
        let stage_viewport = div()
            .relative()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                stage_box.child(stage_content).children(
                    (self.active_tab() == SidebarTab::Drawing && self.state.ui.sidebar_open)
                        .then(|| drawing_overlay::render(self, cx))
                        .flatten(),
                ),
            );
        let viewport_cell = self.preview_viewport_physical.clone();
        let viewport_owner = cx.entity().downgrade();
        let viewport_measurer = div()
            .size_full()
            .on_children_prepainted(move |bounds, window, cx| {
                let Some(stage) = bounds.first() else {
                    return;
                };
                let scale = window.scale_factor().max(1.0);
                let width = (f32::from(stage.size.width) * scale).round() as u32;
                let height = (f32::from(stage.size.height) * scale).round() as u32;
                if width == 0 || height == 0 {
                    return;
                }
                if viewport_cell
                    .borrow()
                    .is_some_and(|current| current == (width, height))
                {
                    return;
                }
                *viewport_cell.borrow_mut() = Some((width, height));
                let owner = viewport_owner.clone();
                cx.defer(move |cx| {
                    let Some(owner) = owner.upgrade() else {
                        return;
                    };
                    owner.update(cx, |editor, cx| {
                        editor.on_preview_viewport_resized((width, height), cx);
                        cx.notify();
                    });
                });
            })
            .child(stage_viewport);
        let preview = div()
            .id("video-editor-preview")
            .debug_selector(|| "video-editor-preview".into())
            .relative()
            .flex_1()
            .min_h(px(timeline::pane_height(timeline::MIN_PANE_TRACKS)))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .bg(theme.background)
            .p(px(PREVIEW_INSET))
            .child(viewport_measurer);

        let controls = timeline::controls::render(
            &timeline::controls::ControlsState {
                is_playing: self.is_playing,
                is_cut_tool_active: self.is_cut_tool_active,
                has_selected_segment: self.selected_segment_index().is_some(),
                can_delete_segment: self.state.segments.len() > 1,
                timeline_position: self.playhead,
                total_duration,
                segment_count: self.state.segments.len(),
                selected_segment_speed: self
                    .selected_segment_index()
                    .and_then(|index| self.state.segments.get(index))
                    .and_then(|segment| segment.speed)
                    .unwrap_or(1.0),
                pixels_per_second: self.pixels_per_second,
                scrub_audio_enabled: self.state.ui.scrub_audio_enabled,
                is_scrub_audio_available: self.has_system_audio.unwrap_or(has_project) || has_mic,
            },
            &theme,
            window,
            cx,
        );

        self.mirror_timeline_scroll();
        let display_duration = self.display_duration();
        let tracks = self.tracks(has_camera);
        let timeline_body = timeline::tracks::render(
            &timeline::tracks::Timeline {
                tracks: &tracks,
                display_duration,
                total_duration,
                pixels_per_second: self.pixels_per_second,
                playhead: self.preview_playhead.unwrap_or(self.playhead),
                is_cut_tool_active: self.is_cut_tool_active,
                clip_drag: self.clip_drag.as_ref(),
                reorder: self.reorder_drag.as_ref(),
                draw: self.draw_drag.as_ref(),
                menu: &self.menu,
                scroll: &self.tracks_scroll,
            },
            &theme,
            cx,
        );

        let timeline_right_inset = if self.state.ui.sidebar_open {
            (crate::ui::chrome::PANEL_INSET - crate::ui::chrome::VIDEO_SIDEBAR_RESIZE).max(0.0)
        } else {
            crate::ui::chrome::PANEL_INSET
        };

        let mut stage = div().flex().flex_row().flex_1().min_h_0().child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(preview)
                .child(
                    crate::ui::primitives::inset_panel(&theme)
                        .flex()
                        .flex_col()
                        .min_h_0()
                        .flex_shrink_1()
                        .overflow_hidden()
                        .ml(px(crate::ui::chrome::PANEL_INSET))
                        .mr(px(timeline_right_inset))
                        .mb(px(crate::ui::chrome::PANEL_INSET))
                        .child(timeline::pane::resize_handle(
                            self.timeline_resize.is_some(),
                            &theme,
                            window,
                            cx,
                        ))
                        .child(div().flex_none().child(controls))
                        .child(timeline::ruler::render(
                            display_duration,
                            self.pixels_per_second,
                            &self.ruler_scroll,
                            &theme,
                            cx,
                        ))
                        .child(
                            div()
                                .relative()
                                .h(px(self.timeline_height))
                                .min_h_0()
                                .flex_shrink_1()
                                .child(
                                    div()
                                        .id("video-timeline-tracks")
                                        .track_scroll(&self.pane_scroll)
                                        .size_full()
                                        .overflow_y_scroll()
                                        .child(timeline_body),
                                )
                                .child(crate::windows::scrollbars::overlay_vertical(
                                    "video-timeline-tracks-scrollbar",
                                    &self.pane_scroll,
                                    theme.muted_foreground,
                                )),
                        ),
                ),
        );

        use gpui::AnimationExt as _;
        use herogpui::gpui;

        let sidebar_open = self.state.ui.sidebar_open;
        let active_tab = self.active_tab();
        if sidebar_open
            && active_tab == SidebarTab::Wallpaper
            && self.desktop_wallpaper_preview.is_none()
        {
            self.load_desktop_wallpaper(false, cx);
        }
        if self.sidebar_scroll_tab != active_tab {
            self.sidebar_scroll_tab = active_tab;
            self.panel_scroll.set_offset(gpui::point(px(0.), px(0.)));
            self.export_scroll.set_offset(gpui::point(px(0.), px(0.)));
        }
        let sidebar_width = self.sidebar_width;
        let panel_width = (sidebar_width - crate::ui::chrome::VIDEO_SIDEBAR_RESIZE).max(0.0);
        let mut sidebar_panel = crate::ui::primitives::inset_panel(&theme)
            .flex()
            .flex_col()
            .w(px(panel_width))
            .flex_shrink_0()
            .h_full()
            .overflow_hidden();
        if sidebar_open || self.sidebar_closing {
            let panel: gpui::AnyElement = if self.can_cache_inspector_sidebar(window, cx) {
                self.inspector_sidebar
                    .clone()
                    .cached(gpui::StyleRefinement::default().size_full())
                    .into_any_element()
            } else {
                self.inspector_sidebar.clone().into_any_element()
            };
            sidebar_panel = sidebar_panel.child(panel);
        }
        let sidebar = div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .h_full()
            .justify_end()
            .overflow_hidden()
            .child(sidebar::resize_handle(
                self.sidebar_resize.is_some(),
                &theme,
                window,
                cx,
            ))
            .child(sidebar_panel);
        let sidebar = if self.sidebar_animation_generation == 0 {
            sidebar
                .w(px(if sidebar_open { sidebar_width } else { 0.0 }))
                .mr(px(if sidebar_open {
                    crate::ui::chrome::PANEL_INSET
                } else {
                    0.0
                }))
                .opacity(if sidebar_open { 1.0 } else { 0.0 })
                .into_any_element()
        } else {
            sidebar
                .with_animation(
                    ("video-sidebar", self.sidebar_animation_generation),
                    gpui::Animation::new(SIDEBAR_ANIMATION_DURATION)
                        .with_easing(crate::ui::primitives::ease_out()),
                    move |sidebar, delta| {
                        let visible = sidebar_animation_visibility(sidebar_open, delta);
                        sidebar
                            .w(px(sidebar_width * visible))
                            .mr(px(crate::ui::chrome::PANEL_INSET * visible))
                            .opacity(visible)
                    },
                )
                .into_any_element()
        };

        let tab_rail_card = crate::ui::primitives::inset_panel(&theme)
            .flex()
            .flex_col()
            .flex_shrink_0()
            .overflow_hidden()
            .child(sidebar::tab_rail(
                self.state.ui.sidebar_open.then(|| self.active_tab()),
                &sidebar_shortcuts,
                &theme,
                cx,
            ));

        let right_dock = div()
            .flex()
            .flex_row()
            .items_start()
            .flex_shrink_0()
            .h_full()
            .pt(px(crate::ui::chrome::PANEL_INSET))
            .pr(px(crate::ui::chrome::PANEL_INSET))
            .pb(px(crate::ui::chrome::PANEL_INSET))
            .child(sidebar)
            .child(tab_rail_card);
        stage = stage.child(right_dock);

        let release_view = cx.entity().downgrade();
        let release_handler = canvas(
            |_bounds, _window, _cx| (),
            move |_bounds, (), window, _cx| {
                window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _window, cx| {
                    if phase != DispatchPhase::Bubble || event.button != gpui::MouseButton::Left {
                        return;
                    }
                    let _ = release_view.update(cx, |this, cx| {
                        this.end_drawing_stroke(cx);
                        this.end_clip_drag(cx);
                        this.end_sidebar_resize(cx);
                        this.end_timeline_resize(cx);
                        this.end_scrub(cx);
                    });
                });
            },
        )
        .absolute()
        .inset_0();

        let content = div()
            .id("video-editor-window")
            .font_family(crate::ui::font::UI_FONT)
            .key_context("VideoEditor")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, _window, cx| {
                    if event.dragging() && this.is_dragging_clip() {
                        let time = timeline::raw_time_at_position(
                            event.position.x,
                            &this.tracks_scroll,
                            this.pixels_per_second,
                        );
                        this.update_timeline_drag(time, f32::from(event.position.x), cx);
                    }
                    if this.sidebar_resize.is_some() {
                        this.update_sidebar_resize(f32::from(event.position.x), cx);
                    }
                    if this.is_resizing_timeline() {
                        this.update_timeline_resize(f32::from(event.position.y), cx);
                    }
                    this.update_drawing_stroke(event.position, event.modifiers.shift, cx);
                }),
            )
            .child(release_handler)
            .child(title)
            .child(stage)
            .children(self.menu.render(cx))
            .child(data_editor::render(
                self.data_editor.as_ref(),
                &theme,
                window,
                cx,
            ));
        let content = div()
            .relative()
            .size_full()
            .child(content)
            .child(confirmation::render(
                self.confirmation.as_ref(),
                "video-editor-confirmation",
                window,
                cx,
            ));
        if window.focused(cx).is_none() {
            window.focus(&self.focus_handle, cx);
        }
        crate::ui::window_root::focus_root(content, window, cx)
    }
}

impl VideoEditorWindow {
    fn can_cache_inspector_sidebar(&self, window: &Window, cx: &App) -> bool {
        self.is_playing
            && !self.is_exporting
            && !self.is_transcribing()
            && !self.is_keyboard_demo_playing()
            && !self.sidebar_closing
            && self.sidebar_resize.is_none()
            && window
                .focused(cx)
                .is_none_or(|focused| focused == self.focus_handle)
    }

    pub(super) fn render_sidebar_panel_contents(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = active_theme(cx);
        let active_tab = self.active_tab();
        panels::render(
            active_tab,
            self,
            &self.state,
            self.sidecars.cursor,
            self.sidecars.camera,
            self.sidecars.keyboard,
            self.sidecars.mic,
            self.is_exporting,
            self.displayed_progress,
            &self.menu,
            &theme,
            window,
            cx,
        )
    }

    pub(super) fn title_popover_body(&self, owner: &'static str, cx: &Context<Self>) -> gpui::Div {
        let editor = cx.entity();
        let theme = active_theme(cx);
        let body = match owner {
            title_bar::EXPORT_POPOVER_ID => title_bar::export_popover(
                self.is_export_complete(cx),
                self.export_cancelled.load(Ordering::Relaxed),
                self.displayed_progress,
                SharedString::from(format!(
                    "{} elapsed",
                    panels::format_export_time(self.export_elapsed_secs(cx))
                )),
                SharedString::from(match self.export_remaining_secs() {
                    Some(remaining) => {
                        format!("{} remaining", panels::format_export_time(remaining))
                    }
                    None => "Calculating...".to_string(),
                }),
                &theme,
                {
                    let editor = editor.clone();
                    move |_window, cx| {
                        editor.update(cx, |this, cx| this.cancel_export(cx));
                    }
                },
            ),
            _ => title_bar::project_popover(
                SharedString::from(
                    self.path
                        .as_deref()
                        .map(|path| path.to_string_lossy().to_string())
                        .unwrap_or_default(),
                ),
                self.rename_field.clone(),
                self.rename_error.clone(),
                self.path_recently_copied(cx),
                &theme,
                {
                    let editor = editor.clone();
                    move |value, window, cx| {
                        let value = value.to_string();
                        editor.update(cx, |this, cx| this.rename_project(&value, window, cx));
                    }
                },
                {
                    let editor = editor.clone();
                    move |_window, cx| {
                        editor.update(cx, |this, cx| this.copy_project_path(cx));
                    }
                },
                {
                    let editor = editor.clone();
                    move |_window, cx| {
                        editor.update(cx, |this, cx| this.reveal_project(cx));
                    }
                },
            ),
        };
        body
    }
}

fn fitted_stage_size(
    viewport_physical: Option<(u32, u32)>,
    composition_size: Option<(f64, f64)>,
    scale: f32,
) -> Option<(f32, f32)> {
    let (vw, vh) = viewport_physical?;
    let composition = composition_size?;
    let scale = scale.max(1.0);
    let container = drawing_overlay::Rect {
        x: 0.0,
        y: 0.0,
        width: (vw as f32 / scale).min(composition.0 as f32),
        height: (vh as f32 / scale).min(composition.1 as f32),
    };
    let fitted = drawing_overlay::contain_rect(container, composition)?;
    Some((fitted.width, fitted.height))
}

#[cfg(test)]
mod stage_size_tests {
    use super::fitted_stage_size;

    #[test]
    fn fits_video_aspect_and_caps_to_composition_dimensions() {
        let (w, h) = fitted_stage_size(Some((894, 494)), Some((1280.0, 720.0)), 1.0).unwrap();
        assert!((w - 494.0 * 16.0 / 9.0).abs() < 0.01);
        assert!((h - 494.0).abs() < 0.01);

        let (pw, ph) = fitted_stage_size(Some((1600, 1000)), Some((1080.0, 1920.0)), 2.0).unwrap();
        assert!((pw - 500.0 * 9.0 / 16.0).abs() < 0.01);
        assert!((ph - 500.0).abs() < 0.01);

        let (sw, sh) = fitted_stage_size(Some((900, 500)), Some((320.0, 180.0)), 1.0).unwrap();
        assert_eq!((sw, sh), (320.0, 180.0));

        assert_eq!(fitted_stage_size(None, Some((1280.0, 720.0)), 1.0), None);
        assert_eq!(fitted_stage_size(Some((900, 500)), None, 1.0), None);
    }
}
