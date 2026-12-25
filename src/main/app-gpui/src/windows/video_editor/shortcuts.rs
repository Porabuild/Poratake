use super::*;

impl VideoEditorWindow {
    pub(super) fn seek(&mut self, delta: f64, cx: &mut Context<Self>) {
        self.set_playhead(self.playhead + delta, cx);
    }

    pub(super) fn clear_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_text(window, cx) {
            window.blur(cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
        self.selected_clip = None;
        self.clip_drag = None;
        self.reorder_drag = None;
        self.draw_drag = None;
        self.sync_drawing_text_field(cx);
        cx.notify();
    }

    pub(super) fn editing_text(&self, window: &Window, cx: &App) -> bool {
        [
            &self.rename_field,
            &self.prompt_field,
            &self.drawing_text_field,
        ]
        .into_iter()
        .chain(self.subtitle_editor.fields())
        .chain(self.data_editor.as_ref().map(|editor| &editor.field))
        .any(|field| field.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(super) fn on_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.data_editor.is_some() {
            return;
        }
        let context_stack = window.context_stack();
        let has_context = |names: &[&str]| {
            context_stack
                .iter()
                .any(|ctx| names.iter().any(|name| ctx.contains(name)))
        };
        let overlay_focused = has_context(&["Select", "Menu", "Popover", "ListBox", "Input"]);
        if self.editing_text(window, cx) || overlay_focused {
            return;
        }
        if event.keystroke.key.as_str() == "escape" {
            if self.menu.is_present(cx) {
                cx.stop_propagation();
                return;
            }
            self.clear_selection(window, cx);
            cx.stop_propagation();
            return;
        }
        let editor_focused = self.focus_handle.is_focused(window);
        let activatable_control_focused =
            has_context(&["Button", "Switch", "Checkbox", "Radio", "Toggle"]);
        let arrow_control_focused = has_context(&["Slider", "Tabs"]);
        if !editor_focused && !activatable_control_focused && !arrow_control_focused {
            return;
        }

        let modifiers = event.keystroke.modifiers;
        let primary = modifiers.control || modifiers.platform;
        let shortcuts = crate::state::state(cx).config.get().shortcuts;
        let key = event.keystroke.key.as_str();
        if activatable_control_focused && !editor_focused && matches!(key, "space" | "enter") {
            return;
        }
        if arrow_control_focused && !primary && matches!(key, "left" | "right" | "home" | "end") {
            return;
        }

        if primary {
            match key {
                "backspace" => self.delete_recording(window, cx),
                "s" => self.activate_tab(SidebarTab::Export, cx),
                "z" if modifiers.shift => self.redo(cx),
                "z" => self.undo(cx),
                "=" | "+" => self.zoom_timeline_in(cx),
                "-" => self.zoom_timeline_out(cx),
                "0" => self.set_timeline_zoom(timeline::DEFAULT_PIXELS_PER_SECOND, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }

        if modifiers.alt {
            match key {
                "left" => self.reorder_selected_segment(-1, cx),
                "right" => self.reorder_selected_segment(1, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }

        let handled = match key {
            "space" => {
                self.toggle_playback(cx);
                true
            }
            "c" => {
                self.toggle_cut_tool(cx);
                true
            }
            "f" => {
                self.fit_timeline_to_view(cx);
                true
            }
            "left" => {
                self.seek(if modifiers.shift { -5.0 } else { -1.0 }, cx);
                true
            }
            "right" => {
                self.seek(if modifiers.shift { 5.0 } else { 1.0 }, cx);
                true
            }
            "home" => {
                self.set_playhead(0.0, cx);
                true
            }
            "end" => {
                self.set_playhead((self.total_duration() - LAST_FRAME_EPSILON).max(0.0), cx);
                true
            }
            "backspace" | "delete" => {
                self.delete_selection(cx);
                true
            }
            "," => {
                self.seek(-FRAME_STEP, cx);
                true
            }
            "." => {
                self.seek(FRAME_STEP, cx);
                true
            }
            _ => false,
        };

        let tab = if modifiers.shift {
            None
        } else {
            SidebarTab::ALL.into_iter().find(|tab| {
                let shortcut = tab.shortcut(&shortcuts.video_editor_sidebar);
                !shortcut.is_empty() && shortcut.eq_ignore_ascii_case(key)
            })
        };
        if let Some(tab) = tab {
            self.activate_tab(tab, cx);
        }
        if handled || tab.is_some() {
            cx.stop_propagation();
        }
    }
}
