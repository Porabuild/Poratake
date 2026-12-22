use super::view::overlay_icon;
use super::*;

impl RecordingControl {
    pub(super) fn input_toggles(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut toggles = Vec::new();
        let starting = matches!(
            recorder::state(),
            recorder::RecorderState::Starting | recorder::RecorderState::Stopping
        );
        #[cfg(target_os = "macos")]
        let starting = starting || self.camera_protection_pending;
        if self.mode == Mode::PreRecording || self.camera_locked {
            toggles.push(self.device_dropdown(
                "camera",
                if self.camera { "video" } else { "video-off" },
                "Select camera",
                DeviceMenuKind::Media(crate::system::devices::DeviceKind::Camera),
                false,
                cx,
            ));
        }
        toggles.extend([
            self.device_dropdown(
                "microphone",
                if self.microphone { "mic" } else { "mic-off" },
                "Select microphone",
                DeviceMenuKind::Media(crate::system::devices::DeviceKind::Microphone),
                false,
                cx,
            ),
            overlay_icon(
                "recording-system-audio",
                if self.system_audio {
                    "volume-2"
                } else {
                    "volume-x"
                },
                if self.system_audio {
                    "Turn system sounds off"
                } else {
                    "Turn system sounds on"
                },
                {
                    let disabled = self.countdown_active || starting;
                    #[cfg(target_os = "macos")]
                    let disabled = disabled || self.system_audio_pending;
                    disabled
                },
                |this, _window, cx| {
                    if this.countdown_active
                        || matches!(
                            recorder::state(),
                            recorder::RecorderState::Starting | recorder::RecorderState::Stopping
                        )
                    {
                        return;
                    }
                    let next = !this.system_audio;
                    this.set_system_audio(next, cx);
                },
                cx,
                &self.tooltip_presenter,
            ),
        ]);
        #[cfg(target_os = "macos")]
        if self.mode == Mode::PreRecording {
            toggles.push(self.device_dropdown(
                "ios-device",
                "smartphone",
                "Select iPhone or iPad",
                DeviceMenuKind::Ios,
                self.selected_ios_id.is_some(),
                cx,
            ));
        }
        toggles
    }

    fn device_dropdown(
        &self,
        id: &'static str,
        icon: &'static str,
        tooltip: &'static str,
        kind: DeviceMenuKind,
        tinted: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let owner = SharedString::from(format!("recording-{id}"));
        let entity = cx.entity().downgrade();
        let menu_id = owner.clone();
        let disabled = self.countdown_active
            || matches!(
                recorder::state(),
                recorder::RecorderState::Starting | recorder::RecorderState::Stopping
            );
        #[cfg(target_os = "macos")]
        let disabled = disabled
            || self.camera_protection_pending
            || (self.microphone_pending
                && kind == DeviceMenuKind::Media(crate::system::devices::DeviceKind::Microphone));
        #[cfg(target_os = "macos")]
        let disabled = disabled
            || (self.camera_pending
                && kind == DeviceMenuKind::Media(crate::system::devices::DeviceKind::Camera));
        let trigger = herogpui::components::Button::new(owner)
            .aria_label(tooltip)
            .variant(herogpui::Variant::Ghost)
            .is_disabled(disabled)
            .recipe("overlay-trigger")
            .when(disabled, |button| button.recipe("overlay-disabled"))
            .when(tinted, |button| button.recipe("overlay-trigger-tinted"))
            .child(icon_element(icon, px(chrome::TOOL_BUTTON_ICON)))
            .child(icon_element("chevron-down", px(12.0)))
            .on_press(move |_, window, cx| {
                if let Some(entity) = entity.upgrade() {
                    entity.update(cx, |this, cx| {
                        this.toggle_device_menu(kind, menu_id.clone(), window, cx)
                    });
                }
                cx.stop_propagation();
            });
        div()
            .relative()
            .flex()
            .child(Self::tooltip(
                id,
                tooltip,
                trigger,
                None,
                &self.tooltip_presenter,
            ))
            .child(self.menu.render_dropdown(&format!("recording-{id}"), cx))
            .into_any_element()
    }

    pub(super) fn toggle_device_menu(
        &mut self,
        kind: DeviceMenuKind,
        owner: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending_for_owner = self
            .pending_device_menu
            .as_ref()
            .is_some_and(|(_, pending_owner)| pending_owner == &owner);
        if pending_for_owner || self.menu.is_open_for(owner.as_ref(), cx) {
            self.pending_device_menu = None;
            self.menu.close(window, cx);
            self.sync_window_bounds(window, cx, ExpandedPanel::None);
            cx.notify();
            return;
        }

        self.video_settings_open = false;
        let expanded = window.bounds().size.height >= px(DEVICE_MENU_WINDOW_HEIGHT);
        self.pending_device_menu = Some((kind, owner));
        self.sync_window_bounds(window, cx, ExpandedPanel::DeviceMenu);
        if expanded {
            self.open_pending_device_menu(window, cx);
        }
        cx.notify();
    }

    pub(super) fn open_pending_device_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((kind, owner)) =
            take_ready_device_menu(&mut self.pending_device_menu, window.bounds().size.height)
        else {
            return;
        };
        let entries = match kind {
            DeviceMenuKind::Media(kind) => self.device_menu_entries(kind, cx.entity().downgrade()),
            DeviceMenuKind::Ios => self.ios_menu_entries(cx.entity().downgrade()),
        };
        self.menu
            .toggle(device_menu_placement(owner.clone()), entries, window, cx);
        if self.menu.is_open_for(owner.as_ref(), cx) {
            match kind {
                DeviceMenuKind::Media(kind) => self.refresh_devices(kind, owner, window, cx),
                DeviceMenuKind::Ios => self.refresh_ios_devices(owner, window, cx),
            }
        }
    }

    pub(super) fn device_menu_entries(
        &self,
        kind: crate::system::devices::DeviceKind,
        entity: WeakEntity<Self>,
    ) -> Vec<MenuEntry> {
        use crate::system::devices::DeviceKind;

        let (label, enabled, selected, devices, default_id) = match kind {
            DeviceKind::Microphone => (
                "Microphone",
                self.microphone,
                self.selected_mic_id.as_deref(),
                &self.devices.microphones,
                self.devices.default_microphone_id.as_deref(),
            ),
            DeviceKind::Camera => (
                "Camera",
                self.camera,
                self.selected_camera_id.as_deref(),
                &self.devices.cameras,
                self.devices.default_camera_id.as_deref(),
            ),
        };
        let options = crate::system::devices::options(devices);
        let default_label = default_id
            .and_then(|id| {
                options
                    .iter()
                    .find(|(device_id, _)| device_id == id)
                    .map(|(_, label)| format!("System Default ({label})"))
            })
            .unwrap_or_else(|| "System Default".to_string());
        let device_locked = kind == DeviceKind::Camera && self.mode == Mode::Recording;
        let locked_device_id = selected.or(default_id);
        let default_locked = device_locked && selected.is_some() && selected != default_id;
        let toggle_entity = entity.clone();
        let default_entity = entity.clone();
        let mut builder = MenuBuilder::new()
            .item(
                MenuItem::new(label)
                    .trailing_check(enabled)
                    .on_select(move |_window, cx| {
                        if let Some(entity) = toggle_entity.upgrade() {
                            entity.update(cx, |this, cx| match kind {
                                DeviceKind::Microphone => {
                                    this.set_microphone(
                                        !this.microphone,
                                        this.selected_mic_id.clone(),
                                        cx,
                                    );
                                }
                                DeviceKind::Camera => {
                                    this.set_camera(!this.camera, cx);
                                }
                            });
                        }
                    }),
            )
            .separator()
            .item(
                MenuItem::new(default_label)
                    .trailing_check(selected.is_none())
                    .disabled(default_locked)
                    .on_select(move |_window, cx| {
                        if let Some(entity) = default_entity.upgrade() {
                            entity.update(cx, |this, cx| this.select_device(kind, None, cx));
                        }
                    }),
            );

        for (device_id, label) in options {
            let disabled = device_locked && locked_device_id != Some(device_id.as_str());
            let selected = selected == Some(device_id.as_str());
            let device_entity = entity.clone();
            builder = builder.item(
                MenuItem::new(label.clone())
                    .trailing_check(selected)
                    .disabled(disabled)
                    .on_select(move |_window, cx| {
                        if let Some(entity) = device_entity.upgrade() {
                            entity.update(cx, |this, cx| {
                                this.select_device(
                                    kind,
                                    Some((device_id.clone(), label.clone())),
                                    cx,
                                );
                            });
                        }
                    }),
            );
        }
        builder.build()
    }

    fn ios_menu_entries(&self, entity: WeakEntity<Self>) -> Vec<MenuEntry> {
        let none_entity = entity.clone();
        let mut builder = MenuBuilder::new()
            .item(
                MenuItem::new("None")
                    .trailing_check(self.selected_ios_id.is_none())
                    .on_select(move |_window, cx| {
                        if let Some(entity) = none_entity.upgrade() {
                            entity.update(cx, |this, cx| this.select_ios_device(None, cx));
                        }
                    }),
            )
            .separator();
        for device in &self.ios_devices {
            let device = device.clone();
            let selected = self.selected_ios_id.as_deref() == Some(device.id.as_str());
            let device_entity = entity.clone();
            builder = builder.item(
                MenuItem::new(device.label.clone())
                    .trailing_check(selected)
                    .on_select(move |_window, cx| {
                        if let Some(entity) = device_entity.upgrade() {
                            let device = device.clone();
                            entity.update(cx, |this, cx| {
                                this.select_ios_device(Some((device.id, device.label)), cx);
                            });
                        }
                    }),
            );
        }
        builder.build()
    }

    fn refresh_devices(
        &mut self,
        kind: crate::system::devices::DeviceKind,
        owner: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.device_request = self.device_request.wrapping_add(1);
        let request = self.device_request;
        let daemon = crate::state::state(cx).daemon;
        cx.spawn_in(window, async move |entity, cx| {
            let listed = cx
                .background_executor()
                .spawn(async move { daemon.media_devices().list(&[kind]) })
                .await;
            let _ = entity.update_in(cx, |this, window, cx| {
                if !merge_device_refresh(
                    &mut this.devices,
                    this.device_request,
                    request,
                    kind,
                    listed,
                ) {
                    return;
                }
                if this.menu.is_open_for(owner.as_ref(), cx) {
                    let entries = this.device_menu_entries(kind, cx.entity().downgrade());
                    this.menu
                        .open(device_menu_placement(owner.clone()), entries, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_ios_devices(
        &mut self,
        owner: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.device_request = self.device_request.wrapping_add(1);
        let request = self.device_request;
        let daemon = crate::state::state(cx).daemon;
        cx.spawn_in(window, async move |entity, cx| {
            let reply = cx
                .background_executor()
                .spawn(async move { daemon.recording_control().list_ios_devices() })
                .await;
            let listed = match reply {
                Ok(listed) => listed,
                Err(error) => {
                    eprintln!("[devices] iOS device list failed: {error}");
                    return;
                }
            };
            let _ = entity.update_in(cx, |this, window, cx| {
                if this.device_request != request {
                    return;
                }
                let disconnected = this
                    .selected_ios_id
                    .as_deref()
                    .is_some_and(|id| !listed.iter().any(|device| device.id == id));
                if this.ios_devices == listed && !disconnected {
                    return;
                }
                this.ios_devices = listed;
                if disconnected {
                    this.select_ios_device(None, cx);
                }
                if this.menu.is_open_for(owner.as_ref(), cx) {
                    let entries = this.ios_menu_entries(cx.entity().downgrade());
                    this.menu
                        .open(device_menu_placement(owner.clone()), entries, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_ios_device(&mut self, selection: Option<(String, String)>, cx: &mut Context<Self>) {
        self.selected_ios_id = selection.as_ref().map(|(id, _)| id.clone());
        self.selected_ios_name = selection.as_ref().map(|(_, name)| name.clone());
        crate::state::state(cx).config.update(move |config| {
            config.recording.ios_device =
                selection.map(|(id, name)| crate::config::schema::IosDeviceSettings {
                    id,
                    name: Some(name),
                });
        });
        cx.notify();
    }

    pub(crate) fn select_device(
        &mut self,
        kind: crate::system::devices::DeviceKind,
        selection: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let id = selection.as_ref().map(|(id, _)| id.clone());
        let name = selection.as_ref().map(|(_, name)| name.clone());
        match kind {
            crate::system::devices::DeviceKind::Microphone => {
                if !self.set_microphone(true, id.clone(), cx) {
                    return;
                }
                if self.mode == Mode::PreRecording {
                    crate::state::state(cx).config.update(move |config| {
                        config.recording.selected_mic_id = id;
                        config.recording.selected_mic_name = name;
                    });
                    cx.defer(crate::video::instant_replay::sync_config);
                }
            }
            crate::system::devices::DeviceKind::Camera => {
                if self.mode == Mode::Recording {
                    // The camera device is locked to the one the recording
                    // started with, so a mid-recording pick only re-enables
                    // it instead of switching devices.
                    self.set_camera(true, cx);
                    cx.notify();
                    return;
                }
                #[cfg(target_os = "macos")]
                if crate::system::permissions::ensure_access(
                    crate::system::permissions::Device::Camera,
                    cx,
                ) {
                    self.request_pre_recording_camera(Some((id, name)), cx);
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let previous = self.selected_camera_id.clone();
                    self.selected_camera_id = id.clone();
                    if !self.set_camera(true, cx) {
                        self.selected_camera_id = previous;
                        cx.notify();
                        return;
                    }
                    crate::state::state(cx).config.update(move |config| {
                        config.recording.camera.selected_device_id = id;
                        config.recording.camera.selected_device_name = name;
                    });
                }
            }
        }
    }
}

pub(super) fn device_menu_placement(owner: impl Into<SharedString>) -> MenuPlacement {
    MenuPlacement::below(owner)
        .min_width(px(DEVICE_DROPDOWN_MIN_WIDTH))
        .max_width(px(DEVICE_DROPDOWN_WIDTH))
        .max_height(px(DEVICE_DROPDOWN_HEIGHT))
        .offset(point(
            px((chrome::OVERLAY_TARGET_TRIGGER_WIDTH - DEVICE_DROPDOWN_WIDTH) / 2.0),
            px(8.0),
        ))
}

pub(super) fn merge_device_refresh(
    devices: &mut crate::system::devices::MediaDeviceLists,
    current_request: u64,
    request: u64,
    kind: crate::system::devices::DeviceKind,
    listed: anyhow::Result<crate::system::devices::MediaDeviceLists>,
) -> bool {
    if current_request != request {
        return false;
    }
    let listed = match listed {
        Ok(listed) => listed,
        Err(error) => {
            eprintln!("[devices] list failed: {error}");
            return false;
        }
    };
    let (current_devices, current_default, reported_devices, reported_default) = match kind {
        crate::system::devices::DeviceKind::Microphone => (
            &mut devices.microphones,
            &mut devices.default_microphone_id,
            listed.microphones,
            listed.default_microphone_id,
        ),
        crate::system::devices::DeviceKind::Camera => (
            &mut devices.cameras,
            &mut devices.default_camera_id,
            listed.cameras,
            listed.default_camera_id,
        ),
    };
    if *current_devices == reported_devices && *current_default == reported_default {
        return false;
    }
    *current_devices = reported_devices;
    *current_default = reported_default;
    true
}

pub(super) fn take_ready_device_menu(
    pending: &mut Option<(DeviceMenuKind, SharedString)>,
    window_height: gpui::Pixels,
) -> Option<(DeviceMenuKind, SharedString)> {
    if window_height < px(DEVICE_MENU_WINDOW_HEIGHT) {
        return None;
    }
    pending.take()
}
