use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(test)]
use gpui::size;
use gpui::{
    div, point, prelude::*, px, AnyElement, App, Bounds, Context, FocusHandle, Pixels, Render,
    SharedString, Styled, Subscription, WeakEntity, Window,
};
use herogpui::gpui;
use poratake_daemon_common::contract::{CameraPreviewRequest, CameraPreviewUpdateRequest};
use poratake_daemon_common::contract::{
    RECORDING_START_CANCELLED, RECORDING_TARGET_CLOSED, SCREEN_RECORDER_ERROR_EVENT,
    SYSTEM_EXIT_EVENT,
};

use crate::capture::overlay::ScreenRect;
use crate::theme::vars::active_theme;
use crate::ui::chrome;
use crate::ui::icon::icon_element;
use crate::ui::menu::{MenuBuilder, MenuEntry, MenuHandle, MenuItem, MenuPlacement};
use crate::ui::toolbar;
use crate::video::recorder::{self, RecordingConfig, RecordingTarget};
use crate::windows::registry::{self, WindowKind as RegistryKind};

mod camera;
mod devices;
mod geometry;
mod platform;
pub(crate) mod video_settings;
mod view;
#[cfg(test)]
use devices::{merge_device_refresh, take_ready_device_menu};
use geometry::camera_preview_position;
pub(crate) use geometry::display_for_rect;
use geometry::{bar_bounds, recording_control_width, ExpandedPanel};
#[cfg(test)]
use geometry::{capture_display_geometry, control_window_metrics, display_matching_rect};
#[cfg(all(windows, not(test)))]
use platform::ensure_toolbar_on_top_if_occluded;
#[cfg(windows)]
pub(crate) use platform::raise_toolbar_hwnd_topmost;
#[cfg(windows)]
use platform::raise_toolbar_topmost;
#[cfg(any(target_os = "macos", test))]
use platform::recording_control_exclusion_ids;
use platform::{close_toolbar, configure_toolbar_window};
#[cfg(all(windows, not(test)))]
pub(crate) use platform::{ensure_toolbar_on_top, toolbar_hwnd};
#[cfg(all(windows, test))]
use platform::{exclude_toolbar_from_capture, is_occluded_by_other_topmost};

const DEVICE_MENU_WINDOW_HEIGHT: f32 = 300.0;
const DEVICE_DROPDOWN_WIDTH: f32 = 256.0;
const DEVICE_DROPDOWN_MIN_WIDTH: f32 = 224.0;
const DEVICE_DROPDOWN_HEIGHT: f32 = 224.0;
const COUNTDOWN_WINDOW_HEIGHT: f32 = 148.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    PreRecording,
    Recording,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PreferenceScope {
    Global,
    AllInOne,
}

#[derive(Clone, Copy)]
enum RecordingPreference {
    SystemAudio(bool),
    Microphone(bool),
    Camera(bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeviceMenuKind {
    Media(crate::system::devices::DeviceKind),
    #[cfg_attr(
        not(target_os = "macos"),
        expect(dead_code, reason = "iPhone and iPad capture exists only on macOS")
    )]
    Ios,
}

fn can_cancel_with_escape(mode: Mode) -> bool {
    mode == Mode::PreRecording
}

fn is_cancelled_start(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<crate::daemon::DaemonRpcError>()
        .is_some_and(|rpc| rpc.code == RECORDING_START_CANCELLED)
}

fn is_terminal_stop_error(error: &anyhow::Error, state: recorder::RecorderState) -> bool {
    let Some(rpc) = error.downcast_ref::<crate::daemon::DaemonRpcError>() else {
        return false;
    };
    match rpc.code.as_str() {
        "CAPTURE_ERROR" | "DAEMON_UNAVAILABLE" => true,
        "INVALID_STATE" => state != recorder::RecorderState::Starting,
        _ => false,
    }
}

pub(crate) fn set_pre_recording_escape(enabled: bool, cx: &App) {
    let Some(native) = crate::state::try_native(cx) else {
        return;
    };
    native.send(crate::system::native::NativeCommand::SetPreRecordingEscape(
        enabled,
    ));
}

pub struct RecordingControl {
    mode: Mode,
    preference_scope: PreferenceScope,
    target: RecordingTarget,
    target_name: Option<SharedString>,
    rect: ScreenRect,
    display_id: Option<u32>,
    window_id: Option<i64>,
    project: Option<PathBuf>,
    system_audio: bool,
    #[cfg(target_os = "macos")]
    system_audio_pending: bool,
    #[cfg(target_os = "macos")]
    microphone_pending: bool,
    #[cfg(target_os = "macos")]
    camera_pending: bool,
    #[cfg(target_os = "macos")]
    pause_pending: bool,
    #[cfg(target_os = "macos")]
    camera_protection_pending: bool,
    microphone: bool,
    camera: bool,
    camera_locked: bool,
    camera_preview_visible: bool,
    camera_preview_position: Arc<parking_lot::Mutex<Option<(i32, i32)>>>,
    camera_preview_subscription: Option<crate::daemon::EventSubscription>,
    selected_mic_id: Option<String>,
    selected_camera_id: Option<String>,
    selected_ios_id: Option<String>,
    selected_ios_name: Option<String>,
    ios_devices: Vec<crate::system::devices::MediaDevice>,
    devices: crate::system::devices::MediaDeviceLists,
    device_request: u64,
    pending_device_menu: Option<(DeviceMenuKind, SharedString)>,
    video_settings_open: bool,
    capabilities_subscription: Option<Subscription>,
    menu: MenuHandle,
    bounds_subscription: Option<Subscription>,
    #[cfg(any(target_os = "macos", windows))]
    activation_subscription: Option<Subscription>,
    #[cfg(all(windows, not(test)))]
    native_hwnd: isize,
    started_at: Option<Instant>,
    paused_at: Option<Instant>,
    paused_total: Duration,
    elapsed: u64,
    countdown_generation: u64,
    countdown_active: bool,
    countdown_remaining: Option<u32>,
    measured_width: Option<f32>,
    #[cfg(all(target_os = "macos", not(test)))]
    pending_native_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    focus_handle: FocusHandle,
    recorder_error_subscription: Option<crate::daemon::EventSubscription>,
    recorder_terminal_error: Option<Arc<parking_lot::Mutex<Option<String>>>>,
    stop_previous_state: Option<recorder::RecorderState>,
    stop_target_closed: bool,
    start_target_closed: bool,
    start_stop_requested: Option<bool>,
    recording_error_generation: u64,
    #[cfg(target_os = "macos")]
    pointer_inside: bool,
    tooltip_presenter: Arc<crate::ui::tooltip::NativeTooltipPresenter>,
}

impl RecordingControl {
    #[cfg(feature = "parity")]
    pub(crate) fn parity_rect(&self) -> ScreenRect {
        self.rect
    }

    #[cfg(feature = "parity")]
    pub(crate) fn parity_restart_elapsed(&mut self, cx: &mut Context<Self>) {
        self.started_at = Some(cx.background_executor().now());
        self.elapsed = 0;
        cx.notify();
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn parity_system_audio(&self) -> bool {
        self.system_audio
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn parity_microphone(&self) -> bool {
        self.microphone
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn parity_microphone_selected(&self, device: &str) -> bool {
        self.microphone && self.selected_mic_id.as_deref() == Some(device)
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn parity_camera_status(&self) -> (bool, bool) {
        (self.camera, self.camera_pending)
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn parity_camera_position(&self) -> Option<(i32, i32)> {
        *self.camera_preview_position.lock()
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn parity_pause_pending(&self) -> bool {
        self.pause_pending
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn parity_protection_pending(&self) -> bool {
        self.camera_protection_pending
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn parity_bar_width(&self) -> Option<f32> {
        self.measured_width
    }

    #[cfg(all(feature = "parity", target_os = "macos", not(test)))]
    pub(crate) fn parity_menu_open(&self, cx: &App) -> bool {
        self.menu.is_present(cx)
    }

    #[cfg(all(feature = "parity", target_os = "macos", not(test)))]
    pub(crate) fn parity_countdown_remaining(&self) -> Option<u32> {
        self.countdown_remaining
    }

    #[cfg(all(feature = "parity", any(windows, target_os = "macos")))]
    pub(crate) fn parity_hovered_tooltip(&self) -> Option<SharedString> {
        self.tooltip_presenter.active_content()
    }

    pub(crate) fn open(
        cx: &mut App,
        target: RecordingTarget,
        rect: ScreenRect,
        display_id: Option<u32>,
        window_id: Option<i64>,
        target_name: Option<String>,
        preference_scope: PreferenceScope,
    ) {
        if recorder::is_recording() {
            return;
        }
        if Self::update_pre_recording(
            cx,
            target,
            rect,
            display_id,
            window_id,
            target_name.as_deref(),
            preference_scope,
        ) {
            set_pre_recording_escape(true, cx);
            return;
        }
        let config = crate::state::state(cx).config.get();
        let toggles = match preference_scope {
            PreferenceScope::Global => crate::config::schema::AllInOneRecordingChoices {
                system_audio: config.recording.system_audio,
                mic_enabled: config.recording.mic_enabled,
                camera_enabled: config.recording.camera.enabled,
            },
            PreferenceScope::AllInOne if config.all_in_one.remember_choices => {
                config.all_in_one.recording
            }
            PreferenceScope::AllInOne => Default::default(),
        };
        let config = config.recording;
        let width = recording_control_width(false, target_name.is_some());
        let display = display_for_rect(cx, rect);
        let bounds = bar_bounds(display.as_deref(), width, ExpandedPanel::None, false, false);
        let platform_display_id = display.as_ref().map(|display| display.id());
        let window_bounds = display
            .as_ref()
            .map(|display| crate::system::work_area::local_window_bounds(bounds, display.as_ref()))
            .unwrap_or(bounds);

        registry::open_or_activate(RegistryKind::RecordingControl, cx, move |cx| {
            let make_options = || {
                super::popup_window_options(
                    window_bounds,
                    super::PopupWindowConfig {
                        display_id: platform_display_id,
                        ..Default::default()
                    },
                )
            };
            let build_toolbar = |window: &mut Window, cx: &mut App| {
                window.set_window_title("Poratake recording controls");
                configure_toolbar_window(window);
                let view = cx.new(|cx| Self {
                    mode: Mode::PreRecording,
                    preference_scope,
                    target,
                    target_name: target_name.map(SharedString::from),
                    rect,
                    display_id,
                    window_id,
                    project: None,
                    system_audio: toggles.system_audio,
                    #[cfg(target_os = "macos")]
                    system_audio_pending: false,
                    #[cfg(target_os = "macos")]
                    microphone_pending: false,
                    #[cfg(target_os = "macos")]
                    camera_pending: false,
                    #[cfg(target_os = "macos")]
                    pause_pending: false,
                    #[cfg(target_os = "macos")]
                    camera_protection_pending: false,
                    microphone: toggles.mic_enabled,
                    camera: toggles.camera_enabled,
                    camera_locked: false,
                    camera_preview_visible: false,
                    camera_preview_position: Arc::default(),
                    camera_preview_subscription: None,
                    selected_mic_id: config.selected_mic_id.clone(),
                    selected_camera_id: config.camera.selected_device_id.clone(),
                    selected_ios_id: config.ios_device.as_ref().map(|device| device.id.clone()),
                    selected_ios_name: config
                        .ios_device
                        .as_ref()
                        .and_then(|device| device.name.clone()),
                    ios_devices: Vec::new(),
                    devices: crate::system::devices::MediaDeviceLists::default(),
                    device_request: 0,
                    pending_device_menu: None,
                    video_settings_open: false,
                    capabilities_subscription: None,
                    menu: MenuHandle::new(),
                    bounds_subscription: None,
                    #[cfg(any(target_os = "macos", windows))]
                    activation_subscription: None,
                    #[cfg(all(windows, not(test)))]
                    native_hwnd: crate::windows::window_hwnd(window)
                        .map_or(0, |hwnd| hwnd.0 as isize),
                    started_at: None,
                    paused_at: None,
                    paused_total: Duration::ZERO,
                    elapsed: 0,
                    measured_width: None,
                    #[cfg(all(target_os = "macos", not(test)))]
                    pending_native_bounds: Default::default(),
                    countdown_generation: 0,
                    countdown_active: false,
                    countdown_remaining: None,
                    focus_handle: cx.focus_handle(),
                    recorder_error_subscription: None,
                    recorder_terminal_error: None,
                    stop_previous_state: None,
                    stop_target_closed: false,
                    start_target_closed: false,
                    start_stop_requested: None,
                    recording_error_generation: 0,
                    #[cfg(target_os = "macos")]
                    pointer_inside: false,
                    tooltip_presenter: crate::ui::tooltip::NativeTooltipPresenter::new(
                        "recording-control",
                    ),
                });
                view.update(cx, |this, cx| {
                    this.bounds_subscription =
                        Some(cx.observe_window_bounds(window, |this, window, cx| {
                            this.open_pending_device_menu(window, cx);
                        }));
                    if let Some(capabilities) = crate::state::recorder_capabilities_entity(cx) {
                        this.capabilities_subscription =
                            Some(cx.observe(&capabilities, |_, _, cx| cx.notify()));
                    }
                    crate::state::prefetch_recorder_capabilities(cx);
                    #[cfg(target_os = "macos")]
                    {
                        this.activation_subscription =
                            Some(cx.observe_window_activation(window, |_, _, cx| cx.notify()));
                    }
                    #[cfg(windows)]
                    {
                        this.activation_subscription =
                            Some(cx.observe_window_activation(window, |_, window, _| {
                                if !window.is_window_active() {
                                    raise_toolbar_topmost(window);
                                }
                            }));
                    }
                    #[cfg(target_os = "macos")]
                    if this.camera && !this.request_pre_recording_camera(None, cx) {
                        this.camera = false;
                        this.persist_pre_recording_preference(
                            RecordingPreference::Camera(false),
                            cx,
                        );
                    }
                    #[cfg(not(target_os = "macos"))]
                    if this.camera {
                        if let Err(error) = this.show_camera_preview(cx) {
                            this.camera = false;
                            this.persist_pre_recording_preference(
                                RecordingPreference::Camera(false),
                                cx,
                            );
                            crate::windows::toast::Toast::show(
                                cx,
                                "Camera preview failed",
                                error.to_string(),
                            );
                        }
                    }
                    #[cfg(windows)]
                    raise_toolbar_topmost(window);
                });
                let focus = view.read(cx).focus_handle.clone();
                window.focus(&focus, cx);
                view
            };
            #[cfg(target_os = "linux")]
            let opened = super::open_wayland_layer_or_fallback(
                cx,
                gpui::layer_shell::LayerShellOptions {
                    namespace: "poratake-recording-control".to_string(),
                    layer: gpui::layer_shell::Layer::Overlay,
                    anchor: gpui::layer_shell::Anchor::TOP,
                    exclusive_zone: Some(px(-1.0)),
                    margin: Some((
                        px(chrome::OVERLAY_TOOLBAR_TOP - chrome::RECORDING_BAR_PAD_TOP),
                        px(0.0),
                        px(0.0),
                        px(0.0),
                    )),
                    keyboard_interactivity: gpui::layer_shell::KeyboardInteractivity::OnDemand,
                    ..Default::default()
                },
                make_options,
                build_toolbar,
            );
            #[cfg(not(target_os = "linux"))]
            let opened = cx
                .open_window_sync(make_options(), build_toolbar)
                .map(|handle| (handle, false));
            opened.ok().map(|(handle, _)| handle).map(Into::into)
        });
        if registry::is_open(RegistryKind::RecordingControl, cx) {
            set_pre_recording_escape(true, cx);
        }
    }

    pub fn cancel_pre_recording(cx: &mut App) -> bool {
        if !Self::dismiss_pre_recording(false, cx) {
            return false;
        }
        Self::finish_closed_handoff(cx);
        true
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn watch_window_target_closure(
        daemon: &crate::daemon::DaemonHandle,
        cx: &mut App,
    ) -> crate::daemon::EventSubscription {
        use poratake_daemon_common::contract::RECORDING_OVERLAY_TARGET_CLOSED_EVENT;

        let (sender, receiver) = smol::channel::unbounded();
        let subscription = daemon.subscribe(Arc::new(move |event, data| {
            if event != RECORDING_OVERLAY_TARGET_CLOSED_EVENT {
                return;
            }
            if let Some(window_id) = data.get("windowId").and_then(serde_json::Value::as_i64) {
                let _ = sender.try_send(window_id);
            }
        }));
        cx.spawn(async move |cx| {
            while let Ok(window_id) = receiver.recv().await {
                cx.update(|cx| Self::window_target_closed(window_id, cx));
            }
        })
        .detach();
        subscription
    }

    #[cfg(target_os = "macos")]
    fn window_target_closed(window_id: i64, cx: &mut App) -> bool {
        let Some(toolbar) = registry::handle(RegistryKind::RecordingControl, cx)
            .and_then(|handle| handle.downcast::<Self>())
        else {
            return false;
        };
        toolbar
            .update(cx, |toolbar, window, cx| {
                if toolbar.mode != Mode::PreRecording
                    || toolbar.target != RecordingTarget::Window
                    || toolbar.window_id != Some(window_id)
                {
                    return false;
                }
                toolbar.cancel(window, cx);
                crate::windows::toast::Toast::show(
                    cx,
                    "Window closed",
                    "The selected window closed before recording started.",
                );
                crate::intents::refresh_shell(cx);
                true
            })
            .unwrap_or(false)
    }

    fn finish_closed_handoff(cx: &mut App) {
        #[cfg(target_os = "macos")]
        {
            crate::capture::overlay::clear_recording_handoff(cx);
            if !crate::intents::hide_recording_outline(None, cx) {
                set_pre_recording_escape(false, cx);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            set_pre_recording_escape(false, cx);
            crate::capture::overlay::end_recording_handoff(cx);
        }
    }

    pub(crate) fn dismiss_pre_recording(switching_capture: bool, cx: &mut App) -> bool {
        for window_handle in cx.windows() {
            let Some(handle) = window_handle.downcast::<Self>() else {
                continue;
            };
            let cancelled = handle
                .update(cx, |this, window, cx| {
                    if this.dismiss_expanded_panel(window, cx) && !switching_capture {
                        return false;
                    }
                    if !can_cancel_with_escape(this.mode) {
                        return false;
                    }
                    this.close_pre_recording_toolbar(window, cx);
                    true
                })
                .unwrap_or(false);
            if cancelled {
                registry::forget(RegistryKind::RecordingControl, cx);
                return true;
            }
        }
        false
    }

    fn dismiss_expanded_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.video_settings_open {
            self.close_video_settings(window, cx);
            return true;
        }
        self.dismiss_device_menu(window, cx)
    }

    fn expanded_panel(&self, cx: &App) -> ExpandedPanel {
        if self.video_settings_open && self.mode == Mode::PreRecording {
            return ExpandedPanel::VideoSettings;
        }
        if self.pending_device_menu.is_some() || self.menu.is_present(cx) {
            return ExpandedPanel::DeviceMenu;
        }
        ExpandedPanel::None
    }

    pub(crate) fn toggle_video_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != Mode::PreRecording || self.countdown_active {
            return;
        }
        if self.video_settings_open {
            self.close_video_settings(window, cx);
            return;
        }
        self.pending_device_menu = None;
        self.menu.close(window, cx);
        self.video_settings_open = true;
        crate::state::prefetch_recorder_capabilities(cx);
        self.sync_window_bounds(window, cx, ExpandedPanel::VideoSettings);
        cx.notify();
    }

    pub(crate) fn close_video_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.video_settings_open {
            return;
        }
        self.video_settings_open = false;
        self.sync_window_bounds(window, cx, ExpandedPanel::None);
        cx.notify();
    }

    fn dismiss_device_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.pending_device_menu.take().is_some() {
            self.sync_window_bounds(window, cx, ExpandedPanel::None);
            cx.notify();
            return true;
        }
        if !self.menu.is_present(cx) {
            return false;
        }
        self.menu.close(window, cx);
        self.sync_window_bounds(window, cx, ExpandedPanel::None);
        true
    }

    fn tooltip(
        id: &'static str,
        tooltip: impl Into<SharedString>,
        child: impl IntoElement,
        max_body_width: Option<f32>,
        presenter: &Arc<crate::ui::tooltip::NativeTooltipPresenter>,
    ) -> AnyElement {
        let tooltip = tooltip.into();
        let component = match max_body_width {
            Some(width) => {
                let body = tooltip.clone();
                herogpui::components::Tooltip::new(tooltip.clone()).body(move |_, _| {
                    div()
                        .max_w(px(width))
                        .line_clamp(2)
                        .text_ellipsis()
                        .child(body.clone())
                        .into_any_element()
                })
            }
            None => herogpui::components::Tooltip::new(tooltip.clone()),
        }
        .id((gpui::ElementId::from("recording-focus-tooltip"), id));
        let placement = match id {
            "recording-target-tip"
            | "recording-start"
            | "recording-pause"
            | "recording-stop"
            | "camera" => herogpui::components::TooltipPlacement::Right,
            _ => herogpui::components::TooltipPlacement::Left,
        };
        presenter.wrap(
            id.into(),
            tooltip,
            herogpui::components::TooltipPlacement::Bottom,
            component.placement(placement),
            div()
                .id((gpui::ElementId::from("recording-native-tooltip"), id))
                .debug_selector(move || format!("{id}-tooltip-trigger"))
                .flex()
                .flex_shrink_0()
                .child(child),
        )
    }

    fn update_pre_recording(
        cx: &mut App,
        target: RecordingTarget,
        rect: ScreenRect,
        display_id: Option<u32>,
        window_id: Option<i64>,
        target_name: Option<&str>,
        preference_scope: PreferenceScope,
    ) -> bool {
        #[cfg(not(any(windows, target_os = "macos")))]
        let bounds = bar_bounds(
            display_for_rect(cx, rect).as_deref(),
            recording_control_width(false, target_name.is_some()),
            ExpandedPanel::None,
            false,
            false,
        );
        let target_name = target_name.map(str::to_owned);
        for window_handle in cx.windows() {
            let Some(handle) = window_handle.downcast::<Self>() else {
                continue;
            };
            let updated = handle
                .update(cx, |this, window, cx| {
                    if this.mode != Mode::PreRecording {
                        return false;
                    }
                    if this.preference_scope != preference_scope {
                        this.hide_camera_preview(cx);
                        #[cfg(target_os = "macos")]
                        crate::intents::forget_recording_camera_hide(cx);
                        this.close_pre_recording_toolbar(window, cx);
                        return false;
                    }
                    #[cfg(not(any(windows, target_os = "macos")))]
                    if super::desktop_window_bounds(window).origin != bounds.origin {
                        close_toolbar(window);
                        return false;
                    }
                    let moved = this.rect != rect || this.display_id != display_id;
                    #[cfg(target_os = "macos")]
                    {
                        if this.target_name.is_some() != target_name.is_some() {
                            this.measured_width = None;
                        }
                        if moved || this.target != target || this.window_id != window_id {
                            this.cancel_camera_protection(cx);
                            this.video_settings_open = false;
                            this.pending_device_menu = None;
                            this.menu.close(window, cx);
                            this.device_request = this.device_request.wrapping_add(1);
                            this.tooltip_presenter.dismiss_active(Some(window));
                            this.pointer_inside = false;
                            this.countdown_generation = this.countdown_generation.wrapping_add(1);
                            this.countdown_active = false;
                            this.countdown_remaining = None;
                        }
                    }
                    this.target = target;
                    this.rect = rect;
                    this.display_id = display_id;
                    this.window_id = window_id;
                    this.target_name = target_name.clone().map(SharedString::from);
                    if moved || !cfg!(target_os = "macos") {
                        this.reposition_camera_preview(cx);
                    }
                    let panel = if cfg!(target_os = "macos") {
                        if this.video_settings_open {
                            ExpandedPanel::VideoSettings
                        } else if this.pending_device_menu.is_some() || this.menu.is_open(cx) {
                            ExpandedPanel::DeviceMenu
                        } else {
                            ExpandedPanel::None
                        }
                    } else if this.video_settings_open {
                        ExpandedPanel::VideoSettings
                    } else {
                        ExpandedPanel::None
                    };
                    this.sync_window_bounds(window, cx, panel);
                    #[cfg(windows)]
                    raise_toolbar_topmost(window);
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if updated {
                return true;
            }
            registry::forget(RegistryKind::RecordingControl, cx);
            return false;
        }
        false
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn refresh_after_outline_cleanup(cx: &mut App) -> bool {
        let Some(handle) = registry::handle(RegistryKind::RecordingControl, cx)
            .and_then(|handle| handle.downcast::<Self>())
        else {
            return false;
        };
        handle
            .update(cx, |this, _, cx| {
                if this.mode != Mode::PreRecording {
                    return false;
                }
                cx.notify();
                true
            })
            .unwrap_or(false)
    }

    pub(crate) fn start_enabled(&self, cx: &App) -> bool {
        #[cfg(target_os = "macos")]
        if self.camera_pending
            || self.camera_protection_pending
            || crate::intents::recording_cleanup_is_pending(cx)
            || crate::capture::overlay::pending_recording_preparation(cx).is_some()
        {
            return false;
        }
        let _ = cx;
        self.mode == Mode::PreRecording && !self.countdown_active
    }

    pub(crate) fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.start_enabled(cx) {
            return;
        }
        self.video_settings_open = false;
        self.pending_device_menu = None;
        self.menu.close(window, cx);
        self.device_request = self.device_request.wrapping_add(1);
        let delay = crate::state::state(cx)
            .config
            .get()
            .recording
            .start_delay
            .round()
            .clamp(0.0, 10.0) as u32;
        if delay == 0 {
            self.begin_recording(window, cx);
            return;
        }
        #[cfg(not(target_os = "macos"))]
        {
            if !crate::capture::overlay::release_frozen_screen_in_place(cx) {
                crate::windows::toast::Toast::show(
                    cx,
                    "Recording failed",
                    "Could not release the frozen screen",
                );
                return;
            }
            crate::capture::overlay::begin_recording_handoff(self.rect, cx);
            #[cfg(windows)]
            raise_toolbar_topmost(window);
        }
        self.countdown_generation += 1;
        let generation = self.countdown_generation;
        let deadline = cx.background_executor().now() + Duration::from_secs(u64::from(delay));
        self.countdown_active = true;
        self.countdown_remaining = Some(delay);
        window.focus(&self.focus_handle, cx);
        self.sync_window_bounds(window, cx, ExpandedPanel::None);
        cx.notify();
        cx.spawn_in(window, async move |entity, cx| loop {
            let Ok(Some(remaining)) = entity.update_in(cx, |this, window, cx| {
                if !this.countdown_active || this.countdown_generation != generation {
                    return None;
                }
                let remaining = deadline.saturating_duration_since(cx.background_executor().now());
                if remaining.is_zero() {
                    this.countdown_active = false;
                    this.countdown_remaining = None;
                    this.begin_recording(window, cx);
                    return None;
                }
                let seconds = remaining.as_secs_f64().ceil() as u32;
                if this.countdown_remaining != Some(seconds) {
                    this.countdown_remaining = Some(seconds);
                    cx.notify();
                }
                Some(remaining)
            }) else {
                break;
            };
            let fraction = remaining.subsec_nanos();
            let until_tick = if fraction == 0 {
                Duration::from_secs(1)
            } else {
                Duration::from_nanos(u64::from(fraction))
            };
            cx.background_executor().timer(until_tick).await;
        })
        .detach();
    }

    fn start_failed(
        &mut self,
        project: &std::path::Path,
        error: anyhow::Error,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        eprintln!("[recorder] {error}");
        self.recording_error_generation = self.recording_error_generation.wrapping_add(1);
        self.recorder_error_subscription = None;
        self.recorder_terminal_error = None;
        self.start_target_closed = false;
        self.start_stop_requested = None;
        let removed = remove_empty_failed_start_project(project, &error);
        let message = if removed {
            error.to_string()
        } else {
            format!(
                "{error} Partial recording files may be available at {}.",
                project.display()
            )
        };
        self.project = None;
        self.mode = Mode::PreRecording;
        self.started_at = None;
        self.paused_at = None;
        self.paused_total = Duration::ZERO;
        #[cfg(target_os = "macos")]
        {
            if self.target == RecordingTarget::Window
                && error
                    .downcast_ref::<crate::daemon::DaemonRpcError>()
                    .is_some_and(|error| error.code == RECORDING_TARGET_CLOSED)
            {
                self.cancel(window, cx);
                crate::windows::toast::Toast::show(cx, "Window closed", message);
                crate::intents::refresh_shell(cx);
                return;
            }
            self.rollback_start_handoff(cx);
        }
        #[cfg(not(target_os = "macos"))]
        if self.target == RecordingTarget::Area {
            crate::capture::overlay::rollback_recording_handoff(cx);
        }
        set_pre_recording_escape(true, cx);
        let panel = self.expanded_panel(cx);
        self.sync_window_bounds(window, cx, panel);
        crate::windows::toast::Toast::show(cx, "Recording failed", message);
        crate::intents::refresh_shell(cx);
        cx.notify();
    }

    fn begin_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            let frozen = crate::capture::overlay::frozen_selection_generation(cx);
            if frozen != 0 {
                self.release_before_recording(frozen, window, cx);
                return;
            }
        }
        #[cfg(not(target_os = "macos"))]
        if !crate::capture::overlay::release_frozen_screen_in_place(cx) {
            crate::windows::toast::Toast::show(
                cx,
                "Recording failed",
                "Could not release the frozen screen",
            );
            return;
        }
        self.prepare_recording(window, cx);
    }

    #[cfg(target_os = "macos")]
    fn release_before_recording(&self, frozen: u64, window: &mut Window, cx: &mut Context<Self>) {
        use crate::capture::overlay;

        let owner = overlay::revision(cx);
        let generation = self.countdown_generation;
        let control = window
            .window_handle()
            .downcast::<Self>()
            .expect("recording control");
        let finished = overlay::begin_recording_preparation(cx);
        let service = crate::state::state(cx);
        cx.notify();
        cx.spawn(async move |_, cx| {
            let released = smol::unblock(move || service.release_screen(frozen)).await;
            cx.update(|cx| {
                overlay::finish_recording_preparation(cx);
                let owns_selection = overlay::revision(cx) == owner;
                if released && owns_selection {
                    overlay::mark_frozen_selection_released(frozen, cx);
                }
                let current = control.update(cx, |this, window, cx| {
                    cx.notify();
                    if !owns_selection
                        || this.mode != Mode::PreRecording
                        || this.countdown_generation != generation
                    {
                        return;
                    }
                    if released {
                        this.prepare_recording(window, cx);
                    } else {
                        crate::windows::toast::Toast::show(
                            cx,
                            "Recording failed",
                            "Could not release the frozen screen",
                        );
                    }
                });
                if current.is_err() {
                    Self::refresh_after_outline_cleanup(cx);
                }
            });
            drop(finished);
        })
        .detach();
    }

    fn prepare_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ios_recording = self.selected_ios_id.is_some();
        #[cfg(all(target_os = "macos", not(test)))]
        let native_window_id = super::macos_window_id(window);
        #[cfg(all(target_os = "macos", not(test), feature = "parity"))]
        let native_window_id =
            if std::env::var_os(crate::ui::parity::daemon_fixture::PROCESS_ENV).is_some() {
                Some(PARITY_RECORDING_CONTROL_WINDOW_ID)
            } else {
                native_window_id
            };
        #[cfg(all(target_os = "macos", not(test)))]
        let excluded_window_ids = match recording_control_exclusion_ids(
            native_window_id,
            self.window_id.is_some() || ios_recording,
        ) {
            Ok(window_ids) => window_ids,
            Err(message) => {
                crate::windows::toast::Toast::show(cx, "Recording failed", message);
                return;
            }
        };
        #[cfg(any(not(target_os = "macos"), test))]
        let excluded_window_ids = Vec::new();
        if ios_recording {
            crate::capture::overlay::close_all(cx);
        }
        #[cfg(target_os = "macos")]
        if !ios_recording {
            if let Some(finished) = crate::capture::overlay::prepare_recording_overlay(cx) {
                let rect = self.rect;
                let generation = self.countdown_generation;
                let control = window
                    .window_handle()
                    .downcast::<Self>()
                    .expect("recording control");
                let daemon = crate::state::state(cx).daemon;
                cx.notify();
                cx.spawn(async move |_, cx| {
                    let shown = smol::unblock(move || daemon.recording_overlay().show(rect))
                        .await
                        .ok()
                        == Some(true);
                    cx.update(|cx| {
                        crate::capture::overlay::finish_recording_preparation(cx);
                        let continue_start = control
                            .update(cx, |this, window, cx| {
                                if this.mode != Mode::PreRecording
                                    || this.countdown_generation != generation
                                {
                                    return false;
                                }
                                cx.notify();
                                if shown {
                                    crate::capture::overlay::close_all(cx);
                                    this.request_recording_start(excluded_window_ids, window, cx);
                                } else {
                                    crate::intents::hide_recording_outline(None, cx);
                                    set_pre_recording_escape(true, cx);
                                    crate::windows::toast::Toast::show(
                                        cx,
                                        "Recording failed",
                                        "Could not show the recording overlay",
                                    );
                                }
                                true
                            })
                            .unwrap_or(false);
                        if !continue_start {
                            crate::intents::hide_recording_outline(None, cx);
                        }
                    });
                    drop(finished);
                })
                .detach();
                return;
            }
        }
        self.request_recording_start(excluded_window_ids, window, cx);
    }

    fn request_recording_start(
        &mut self,
        excluded_window_ids: Vec<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let supports_mkv = video_settings::supports_mkv_container(
            crate::state::cached_recorder_capabilities(cx).as_ref(),
        );
        let needs_project = self.camera || self.selected_ios_id.is_some();
        #[cfg(not(target_os = "macos"))]
        match recorder::create_recording_output(
            &crate::state::state(cx).config,
            supports_mkv,
            needs_project,
        ) {
            Ok(project) => self.start_after_handoff(project, excluded_window_ids, window, cx),
            Err(error) => self.project_creation_failed(error, cx),
        }

        #[cfg(target_os = "macos")]
        {
            let service = crate::state::state(cx);
            let wait = match service
                .daemon
                .camera_preview()
                .begin_content_protection(true)
            {
                Ok(wait) => wait,
                Err(error) => {
                    self.camera_protection_failed(error, cx);
                    return;
                }
            };
            self.camera_protection_pending = true;
            let generation = self.countdown_generation;
            cx.spawn_in(window, async move |entity, cx| {
                let protection = smol::unblock(wait).await;
                let current = entity
                    .update_in(cx, |this, _, _| {
                        this.camera_protection_pending && this.countdown_generation == generation
                    })
                    .unwrap_or(false);
                if !current {
                    return;
                }
                let mut prepared = Some(match protection {
                    Ok(_) => Ok(smol::unblock(move || {
                        crate::video::instant_replay::pause_for_recording(&service.daemon);
                        recorder::create_recording_output(
                            &service.config,
                            supports_mkv,
                            needs_project,
                        )
                    })
                    .await),
                    Err(error) => Err(error),
                });
                let _ = entity.update_in(cx, |this, window, cx| {
                    if !this.camera_protection_pending || this.countdown_generation != generation {
                        return;
                    }
                    this.camera_protection_pending = false;
                    match prepared.take().expect("recording preparation result") {
                        Ok(Ok(project)) => {
                            this.start_after_handoff(project, excluded_window_ids, window, cx);
                        }
                        Ok(Err(error)) => this.project_creation_failed(error, cx),
                        Err(error) => this.camera_protection_failed(error, cx),
                    }
                    cx.notify();
                });
                let Some(abandoned) = prepared else {
                    return;
                };
                crate::video::instant_replay::resume_after_recording();
                if let Ok(Ok(project)) = abandoned {
                    smol::unblock(move || {
                        remove_recording_output_if_empty(&project);
                    })
                    .await;
                }
            })
            .detach();
            cx.notify();
        }
    }

    #[cfg(target_os = "macos")]
    fn camera_protection_failed(&self, error: anyhow::Error, cx: &mut Context<Self>) {
        recorder::release_camera_protection(&crate::state::state(cx).daemon);
        self.rollback_start_handoff(cx);
        set_pre_recording_escape(true, cx);
        crate::windows::toast::Toast::show(
            cx,
            "Recording failed",
            format!("Camera preview protection failed: {error}"),
        );
    }

    #[cfg(target_os = "macos")]
    fn rollback_start_handoff(&self, cx: &mut App) {
        if self.selected_ios_id.is_some() {
            crate::capture::overlay::end_recording_handoff(cx);
        } else {
            crate::capture::overlay::rollback_recording_handoff(cx);
        }
    }

    #[cfg(target_os = "macos")]
    fn cancel_camera_protection(&mut self, cx: &mut App) {
        if std::mem::take(&mut self.camera_protection_pending) {
            recorder::release_camera_protection(&crate::state::state(cx).daemon);
        }
    }

    fn project_creation_failed(&self, error: std::io::Error, cx: &mut Context<Self>) {
        eprintln!("[recorder] {error}");
        crate::video::instant_replay::resume_after_recording();
        #[cfg(target_os = "macos")]
        {
            recorder::release_camera_protection(&crate::state::state(cx).daemon);
            crate::capture::overlay::rollback_recording_handoff(cx);
        }
        #[cfg(not(target_os = "macos"))]
        if self.target == RecordingTarget::Area {
            crate::capture::overlay::rollback_recording_handoff(cx);
        }
        set_pre_recording_escape(true, cx);
        crate::windows::toast::Toast::show(cx, "Recording failed", error.to_string());
    }

    fn capture_pixel_size(&self, cx: &mut App) -> (u32, u32) {
        if self.selected_ios_id.is_some() {
            return crate::system::work_area::FALLBACK_PIXEL_SIZE;
        }
        #[cfg(target_os = "macos")]
        let scale = display_for_rect(cx, self.rect)
            .map(|display| crate::system::work_area::capture_scale_factor(display.as_ref(), cx))
            .unwrap_or(1.0);
        #[cfg(not(target_os = "macos"))]
        let scale = {
            let _ = cx;
            1.0
        };
        crate::system::work_area::scaled_pixel_size(
            self.rect.width as f32,
            self.rect.height as f32,
            scale,
        )
    }

    fn start_after_handoff(
        &mut self,
        project: std::path::PathBuf,
        excluded_window_ids: Vec<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let service = crate::state::state(cx);
        let supports_mkv = video_settings::supports_mkv_container(
            crate::state::cached_recorder_capabilities(cx).as_ref(),
        );
        let mut recording = service.config.get().recording;
        recording.normalize();
        let is_direct = !crate::video::project::is_project(&project);
        recording.mode = if is_direct {
            "direct".into()
        } else {
            "studio".into()
        };
        if is_direct {
            recording.container =
                recorder::resolved_direct_container(&recording.container, supports_mkv);
        }
        recording.codec = video_settings::effective_codec(
            &recording.codec,
            crate::state::cached_recorder_capabilities(cx).as_ref(),
        );
        let config = RecordingConfig {
            x: self.rect.x,
            y: self.rect.y,
            width: self.rect.width,
            height: self.rect.height,
            display_id: self.display_id,
            window_id: self.window_id,
            excluded_window_ids,
            include_audio: self.system_audio,
            mic_enabled: self.microphone,
            mic_device_id: recording.selected_mic_id.clone(),
            camera_enabled: self.camera,
            camera_device_id: recording.camera.selected_device_id.clone(),
            ios_device_id: self.selected_ios_id.clone(),
            ios_device_name: self.selected_ios_name.clone(),
            keyboard_enabled: !is_direct,
            track_cursor: !is_direct,
            frame_rate: recording.frame_rate,
            output_path: project.clone(),
            pixel_size: self.capture_pixel_size(cx),
            settings: recording,
        };

        self.recording_error_generation = self.recording_error_generation.wrapping_add(1);
        let error_generation = self.recording_error_generation;
        self.watch_recorder_errors(window, cx, error_generation);
        let start = match recorder::start(&service.daemon, &config) {
            Ok(start) => start,
            Err(error) => {
                self.start_failed(&project, error, window, cx);
                return;
            }
        };
        let started = matches!(&start, crate::daemon::ScreenRecordingStart::Started);
        if started && self.camera && !self.camera_preview_visible {
            if let Err(error) = self.show_camera_preview(cx) {
                eprintln!("[recorder] camera-preview show failed: {error}");
            }
        }
        if self.target == RecordingTarget::Window {
            if let Some(window_id) = self.window_id {
                if !crate::capture::overlay::show_window_recording_outline(window_id, cx) {
                    eprintln!("[recording-overlay] failed to outline window {window_id}");
                }
            }
        }
        set_pre_recording_escape(false, cx);
        #[cfg(not(target_os = "macos"))]
        crate::capture::overlay::begin_recording_handoff(self.rect, cx);
        #[cfg(windows)]
        raise_toolbar_topmost(window);

        self.video_settings_open = false;
        self.project = Some(project);
        self.mode = Mode::Recording;
        self.camera_locked = self.camera;
        self.started_at = started.then(|| cx.background_executor().now());
        self.paused_at = None;
        self.paused_total = Duration::ZERO;
        self.elapsed = 0;
        let panel = self.expanded_panel(cx);
        self.sync_window_bounds(window, cx, panel);
        crate::intents::refresh_shell(cx);
        if started {
            self.tick(cx);
        }
        if let crate::daemon::ScreenRecordingStart::Pending(response) = start {
            let (sender, receiver) = smol::channel::bounded(1);
            std::thread::spawn(move || {
                let result = match response.recv() {
                    Ok(Ok(_)) => Ok(()),
                    Ok(Err(error)) => Err(error),
                    Err(_) => Err(crate::daemon::DaemonRpcError {
                        code: "DAEMON_UNAVAILABLE".into(),
                        message: "The recorder disconnected while starting".into(),
                    }),
                };
                let _ = sender.try_send(result);
            });
            cx.spawn_in(window, async move |entity, cx| {
                let Ok(result) = receiver.recv().await else {
                    return;
                };
                let _ = entity.update_in(cx, |this, window, cx| {
                    if this.recording_error_generation != error_generation
                        || this.mode != Mode::Recording
                    {
                        return;
                    }
                    match result {
                        Ok(()) => {
                            let requested_stop = this.start_stop_requested.take();
                            if this.stop_previous_state.is_none() {
                                let terminal_error = this
                                    .recorder_terminal_error
                                    .as_ref()
                                    .and_then(|pending| pending.lock().take());
                                if let Some(error) = terminal_error {
                                    this.fail_recording(error, window, cx);
                                    return;
                                }
                            }
                            if this.stop_previous_state == Some(recorder::RecorderState::Starting) {
                                this.stop_previous_state = Some(recorder::RecorderState::Recording);
                            } else {
                                recorder::confirm_started();
                            }
                            this.started_at = Some(cx.background_executor().now());
                            if this.camera
                                && !this.camera_preview_visible
                                && this.stop_previous_state.is_none()
                            {
                                if let Err(error) = this.show_camera_preview(cx) {
                                    eprintln!("[recorder] camera-preview show failed: {error}");
                                }
                            }
                            this.tick(cx);
                            cx.notify();
                            if std::mem::take(&mut this.start_target_closed) {
                                if recorder::state() == recorder::RecorderState::Stopping {
                                    this.stop_target_closed = true;
                                } else {
                                    this.finish(requested_stop.unwrap_or(false), window, cx);
                                }
                            }
                        }
                        Err(error) => {
                            if error.code != "DAEMON_UNAVAILABLE" {
                                recorder::release_camera_protection(
                                    &crate::state::state(cx).daemon,
                                );
                            }
                            if error.code != "DAEMON_UNAVAILABLE"
                                && this.stop_previous_state.is_none()
                                && this.start_stop_requested.is_none()
                            {
                                if let Some(project) = this.project.take() {
                                    recorder::force_idle();
                                    this.start_failed(
                                        &project,
                                        anyhow::Error::new(error),
                                        window,
                                        cx,
                                    );
                                    return;
                                }
                            }
                            this.fail_recording(error.to_string(), window, cx);
                        }
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |entity, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let running = entity.update(cx, |this, cx| {
                if this.started_at.is_none() {
                    return false;
                }
                if recorder::state() == recorder::RecorderState::Recording {
                    this.elapsed = this.recording_duration(cx).as_secs();
                    cx.notify();
                }
                #[cfg(all(windows, not(test)))]
                ensure_toolbar_on_top_if_occluded();
                true
            });
            if !matches!(running, Ok(true)) {
                break;
            }
        })
        .detach();
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn request_pause_change(&mut self, cx: &mut Context<Self>) -> bool {
        use recorder::RecorderState::{Paused, Recording, Stopping};

        if self.pause_pending {
            return false;
        }
        let paused = match recorder::state() {
            Recording => true,
            Paused => false,
            _ => return false,
        };
        let daemon = crate::state::state(cx).daemon;
        let wait = match daemon.screen_recorder().begin_pause_change(paused) {
            Ok(wait) => wait,
            Err(error) => {
                report_toggle_failure(cx, &error);
                return false;
            }
        };
        self.pause_pending = true;
        self.await_recording_setting(
            wait,
            move |this, accepted, cx| {
                this.pause_pending = false;
                if !accepted {
                    return;
                }
                let confirmed = if paused { Paused } else { Recording };
                if recorder::state() == Stopping {
                    this.stop_previous_state = Some(confirmed);
                } else {
                    recorder::confirm_pause_change(confirmed);
                }
                let now = cx.background_executor().now();
                if paused {
                    this.paused_at = Some(now);
                } else if let Some(paused_at) = this.paused_at.take() {
                    this.paused_total += now.saturating_duration_since(paused_at);
                }
            },
            cx,
        );
        true
    }

    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        self.request_pause_change(cx);
        #[cfg(not(target_os = "macos"))]
        self.toggle_pause_sync(cx);
    }

    #[cfg(not(target_os = "macos"))]
    fn toggle_pause_sync(&mut self, cx: &mut Context<Self>) {
        let daemon = crate::state::state(cx).daemon;
        match recorder::state() {
            recorder::RecorderState::Recording => {
                recorder::pause(&daemon);
                if recorder::state() == recorder::RecorderState::Paused {
                    self.paused_at = Some(cx.background_executor().now());
                }
            }
            recorder::RecorderState::Paused => {
                recorder::resume(&daemon);
                if recorder::state() == recorder::RecorderState::Recording {
                    if let Some(paused_at) = self.paused_at.take() {
                        self.paused_total += cx
                            .background_executor()
                            .now()
                            .saturating_duration_since(paused_at);
                    }
                }
            }
            recorder::RecorderState::Idle
            | recorder::RecorderState::Starting
            | recorder::RecorderState::Stopping => {}
        }
        cx.notify();
    }

    fn recording_duration(&self, cx: &App) -> Duration {
        let Some(started_at) = self.started_at else {
            return Duration::from_secs(self.elapsed);
        };
        let now = cx.background_executor().now();
        let current_pause = self
            .paused_at
            .map(|paused_at| now.saturating_duration_since(paused_at))
            .unwrap_or_default();
        now.saturating_duration_since(started_at)
            .saturating_sub(self.paused_total + current_pause)
    }

    fn watch_recorder_errors(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        generation: u64,
    ) {
        let service = crate::state::state(cx);
        let (error_tx, error_rx) = smol::channel::unbounded::<(String, String)>();
        let terminal_error = Arc::new(parking_lot::Mutex::new(None));
        self.recorder_terminal_error = Some(terminal_error.clone());
        self.recorder_error_subscription =
            Some(service.daemon.subscribe(Arc::new(move |event, data| {
                let (code, message) = match event {
                    SCREEN_RECORDER_ERROR_EVENT => {
                        let code = data
                            .get("code")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let message = data
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("Recording failed")
                            .to_string();
                        (code, message)
                    }
                    SYSTEM_EXIT_EVENT => (
                        "DAEMON_UNAVAILABLE".to_string(),
                        "The recorder stopped unexpectedly".to_string(),
                    ),
                    _ => return,
                };
                if code != RECORDING_TARGET_CLOSED {
                    let mut pending = terminal_error.lock();
                    if pending.is_none() {
                        *pending = Some(message.clone());
                    }
                }
                let _ = error_tx.try_send((code, message));
            })));

        let handle = window.window_handle();
        cx.spawn(async move |_, cx| loop {
            let Ok((mut code, mut message)) = error_rx.recv().await else {
                break;
            };
            while let Ok((next_code, next_message)) = error_rx.try_recv() {
                if code == RECORDING_TARGET_CLOSED && next_code != RECORDING_TARGET_CLOSED {
                    code = next_code;
                    message = next_message;
                }
            }
            let continue_listening = cx.update(|cx| {
                let Some(handle) = handle.downcast::<Self>() else {
                    return false;
                };
                handle
                    .update(cx, |this, window, cx| {
                        if this.recording_error_generation != generation
                            || this.mode != Mode::Recording
                        {
                            return false;
                        }
                        if recorder::state() == recorder::RecorderState::Starting {
                            if code == RECORDING_TARGET_CLOSED {
                                this.start_target_closed = true;
                            }
                            return true;
                        }
                        if code == RECORDING_TARGET_CLOSED {
                            if recorder::state() == recorder::RecorderState::Stopping {
                                this.stop_target_closed = true;
                                return true;
                            }
                            !this.finish(false, window, cx)
                        } else if recorder::state() == recorder::RecorderState::Stopping {
                            true
                        } else {
                            this.fail_recording(message, window, cx);
                            false
                        }
                    })
                    .unwrap_or(false)
            });
            if !continue_listening {
                break;
            }
        })
        .detach();
    }

    fn fail_recording(&mut self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        let message = match self.abandon_recording(window, cx) {
            Some(project) => format!(
                "{message} Partial recording files may be available at {}.",
                project.display()
            ),
            None => message,
        };
        crate::windows::toast::Toast::show(cx, "Recording failed", message);
    }

    fn start_cancelled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.abandon_recording(window, cx) else {
            return;
        };
        discard_recording_output(project, cx);
    }

    fn abandon_recording(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PathBuf> {
        self.recording_error_generation = self.recording_error_generation.wrapping_add(1);
        self.recorder_error_subscription = None;
        self.recorder_terminal_error = None;
        self.stop_previous_state = None;
        self.stop_target_closed = false;
        self.start_target_closed = false;
        self.start_stop_requested = None;
        self.hide_camera_preview(cx);
        let daemon = crate::state::state(cx).daemon;
        if daemon.is_running() {
            recorder::complete_stop(&daemon);
        } else {
            recorder::force_idle();
        }
        let project = self.project.take();
        self.started_at = None;
        self.paused_at = None;
        self.paused_total = Duration::ZERO;

        close_toolbar(window);
        registry::close(RegistryKind::RecordingControl, cx);
        Self::finish_closed_handoff(cx);
        crate::intents::refresh_shell(cx);
        project
    }

    pub(crate) fn finish(
        &mut self,
        discard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if recorder::state() == recorder::RecorderState::Stopping {
            return false;
        }
        if recorder::state() == recorder::RecorderState::Starting {
            self.start_stop_requested = Some(discard);
        }
        let fallback_duration = self.recording_duration(cx).as_secs_f64();
        let service = crate::state::state(cx);
        let result = match recorder::stop(&service.daemon) {
            Ok(recorder::RecordingStop::Stopped(result)) => result,
            #[cfg(target_os = "macos")]
            Ok(recorder::RecordingStop::Pending(response, previous)) => {
                self.stop_previous_state = Some(previous);
                self.stop_target_closed = false;
                let generation = self.recording_error_generation;
                let (sender, receiver) = smol::channel::bounded(1);
                std::thread::spawn(move || {
                    let result = match response.recv() {
                        Ok(result) => result,
                        Err(_) => Err(crate::daemon::DaemonRpcError {
                            code: "DAEMON_UNAVAILABLE".into(),
                            message: "The recorder disconnected while stopping".into(),
                        }),
                    };
                    let _ = sender.try_send(result);
                });
                cx.spawn_in(window, async move |entity, cx| {
                    let Ok(result) = receiver.recv().await else {
                        return;
                    };
                    let _ = entity.update_in(cx, |this, window, cx| {
                        if this.recording_error_generation != generation
                            || this.mode != Mode::Recording
                        {
                            return;
                        }
                        let initiated_state = previous;
                        let previous = this.stop_previous_state.take().unwrap_or(previous);
                        match result {
                            Ok(value) => {
                                recorder::complete_stop(&crate::state::state(cx).daemon);
                                let result = crate::daemon::recording_stop_info(&value);
                                this.finish_stopped(discard, result, fallback_duration, window, cx);
                            }
                            Err(error) => {
                                recorder::restore_after_failed_stop(previous);
                                let target_closed = std::mem::take(&mut this.stop_target_closed);
                                if !this.stop_failed(
                                    anyhow::Error::new(error),
                                    initiated_state,
                                    target_closed,
                                    window,
                                    cx,
                                ) && target_closed
                                {
                                    this.finish(discard, window, cx);
                                }
                            }
                        }
                    });
                })
                .detach();
                cx.notify();
                return false;
            }
            Err(error) => return self.stop_failed(error, recorder::state(), false, window, cx),
        };
        self.finish_stopped(discard, result, fallback_duration, window, cx)
    }

    fn stop_failed(
        &mut self,
        error: anyhow::Error,
        initiated_state: recorder::RecorderState,
        retry_queued: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        eprintln!("[recorder] stop failed: {error}");
        let terminal_error = self
            .recorder_terminal_error
            .as_ref()
            .and_then(|pending| pending.lock().take());
        if let Some(message) = terminal_error {
            self.fail_recording(message, window, cx);
            return true;
        }
        if is_cancelled_start(&error) {
            self.start_cancelled(window, cx);
            return true;
        }
        if is_terminal_stop_error(&error, initiated_state) {
            self.fail_recording(error.to_string(), window, cx);
            return true;
        }
        if retry_queued {
            return false;
        }
        crate::windows::toast::Toast::show(
            cx,
            "Recording not finalized",
            "Stop failed. The recording controls remain available so you can retry.",
        );
        cx.notify();
        false
    }

    fn finish_stopped(
        &mut self,
        discard: bool,
        result: crate::daemon::ScreenRecordingStopInfo,
        fallback_duration: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let duration = result.duration.unwrap_or(fallback_duration);
        let service = crate::state::state(cx);
        let terminal_error = self
            .recorder_terminal_error
            .as_ref()
            .and_then(|pending| pending.lock().take());
        if let Some(error) = terminal_error {
            self.fail_recording(error, window, cx);
            return true;
        }
        self.hide_camera_preview(cx);
        self.recording_error_generation = self.recording_error_generation.wrapping_add(1);
        self.recorder_error_subscription = None;
        self.recorder_terminal_error = None;
        self.stop_previous_state = None;
        self.stop_target_closed = false;
        self.start_target_closed = false;
        self.start_stop_requested = None;

        let project = self.project.take();
        self.started_at = None;
        self.paused_at = None;
        self.paused_total = Duration::ZERO;

        close_toolbar(window);
        registry::close(RegistryKind::RecordingControl, cx);
        Self::finish_closed_handoff(cx);
        crate::intents::refresh_shell(cx);

        let Some(project) = project else {
            return true;
        };
        if discard {
            discard_recording_output(project, cx);
            return true;
        }

        if result.camera_track_missing {
            cx.spawn(async move |_, _| {
                crate::system::dialog::alert(
                    rfd::MessageLevel::Warning,
                    "Camera recording unavailable",
                    "The recording was saved, but the camera video could not be saved.",
                )
                .await;
            })
            .detach();
        }

        let (history_enabled, max_items, recording) = {
            let config = service.config.get();
            (
                config.history.enabled,
                config.history.max_items as usize,
                config.recording.clone(),
            )
        };
        let is_project = crate::video::project::is_project(&project);
        let post_stop_action = recording.effective_post_stop_action().to_string();
        let opens_preview =
            post_stop_action == "preview" || (post_stop_action == "copy" && is_project);
        let mut state = crate::windows::video_editor::model::VideoEditorState {
            saved_at: chrono::Utc::now().to_rfc3339(),
            recording_type: self
                .selected_ios_id
                .as_ref()
                .map(|_| "ios-device".to_string()),
            source_duration: (duration > 0.0).then_some(duration),
            ..Default::default()
        };
        state.camera_style.mirrored = recording.camera.flipped;
        if duration > 0.0 {
            state.segments = vec![crate::windows::video_editor::model::Segment::spanning(
                duration,
            )];
        }
        let history = history_enabled.then(|| {
            let write = crate::capture::coordinator::CaptureHistoryWrite::reserve(max_items, cx);
            let item = crate::history_store::HistoryItem {
                id: format!(
                    "{}",
                    chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
                ),
                timestamp: chrono::Local::now().timestamp_millis(),
                original_path: project.to_string_lossy().to_string(),
                r#type: crate::history_store::HistoryItemType::Video,
                editor_state: None,
                duration: Some(duration),
                pinned: false,
            };
            (write, item)
        });
        let finalization = opens_preview.then(|| {
            let (sender, receiver) = smol::channel::bounded(1);
            crate::windows::capture_preview::CapturePreviewWindow::open_video(
                cx,
                project.clone(),
                Some(receiver),
            );
            sender
        });
        cx.spawn(async move |_, cx| {
            if is_project {
                let state_project = project.clone();
                cx.background_executor()
                    .spawn(async move {
                        if recording.auto_zoom {
                            if let Some(cursor_data) =
                                crate::video::sidecars::load_cursor(&state_project)
                            {
                                state.zoom_segments = crate::video::auto_zoom::generate(
                                    &cursor_data,
                                    chrono::Utc::now().timestamp_millis(),
                                );
                                if !state.zoom_segments.is_empty() {
                                    state.ui.sidebar_open = true;
                                    state.ui.sidebar_tab = "zoom".to_string();
                                }
                            }
                        }
                        save_initial_recording_state(&state_project, &state);
                    })
                    .await;
            }

            if let Some((write, item)) = history {
                if let Some((title, message)) = write.persist(item, cx).await.warning("recording") {
                    cx.update(|cx| crate::windows::toast::Toast::show(cx, title, message));
                }
            }
            drop(finalization);
            if !opens_preview {
                cx.update(|cx| {
                    execute_post_stop_action(&post_stop_action, &project, cx);
                });
            }
        })
        .detach();
        true
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == Mode::Recording {
            self.finish(true, window, cx);
            return;
        }
        self.close_pre_recording_toolbar(window, cx);
        registry::forget(RegistryKind::RecordingControl, cx);
        Self::finish_closed_handoff(cx);
    }

    fn close_pre_recording_toolbar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.video_settings_open = false;
        self.recording_error_generation = self.recording_error_generation.wrapping_add(1);
        self.countdown_generation += 1;
        self.countdown_active = false;
        self.countdown_remaining = None;
        #[cfg(target_os = "macos")]
        self.cancel_camera_protection(cx);
        #[cfg(target_os = "macos")]
        if self.detach_camera_preview() && !crate::intents::recording_camera_hide_queued(cx) {
            let _ = crate::intents::begin_recording_camera_hide(cx);
        }
        #[cfg(not(target_os = "macos"))]
        self.hide_camera_preview(cx);
        close_toolbar(window);
    }

    fn sync_window_bounds(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        panel: ExpandedPanel,
    ) {
        let width = self.measured_width.unwrap_or_else(|| {
            let mut estimate =
                recording_control_width(self.mode == Mode::Recording, self.target_name.is_some());
            if self.mode == Mode::Recording && !self.camera_locked {
                estimate -= 48.0;
            }
            estimate
        });
        let keyboard_tooltip = self.keyboard_tooltip_visible(window, cx);
        let bounds = bar_bounds(
            display_for_rect(cx, self.rect).as_deref(),
            width,
            panel,
            self.countdown_active,
            keyboard_tooltip,
        );
        if super::desktop_window_bounds(window) == bounds {
            #[cfg(all(target_os = "macos", not(test)))]
            self.pending_native_bounds.set(None);
            return;
        }
        #[cfg(all(target_os = "macos", not(test)))]
        {
            if self.pending_native_bounds.replace(Some(bounds)).is_some() {
                return;
            }
            let pending = self.pending_native_bounds.clone();
            let handle = window.window_handle();
            cx.spawn(async move |_, cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    let Some(bounds) = pending.take() else {
                        return;
                    };
                    if super::set_macos_window_bounds(window, bounds) {
                        window.bounds_changed(cx);
                    } else {
                        window.resize(bounds.size);
                    }
                });
            })
            .detach();
        }
        #[cfg(any(not(target_os = "macos"), test))]
        {
            #[cfg(all(windows, not(test)))]
            let reposition = window.bounds().origin != bounds.origin;
            window.resize(bounds.size);
            #[cfg(all(windows, not(test)))]
            if reposition {
                if let Some(hwnd) = crate::windows::window_hwnd(window) {
                    let scale = window.scale_factor();
                    cx.spawn(async move |_, _| {
                        crate::system::window_composition::apply_window_origin(
                            hwnd,
                            bounds.origin,
                            scale,
                        );
                        raise_toolbar_hwnd_topmost(hwnd);
                    })
                    .detach();
                }
            }
        }
    }

    fn keyboard_tooltip_visible(&self, window: &Window, cx: &App) -> bool {
        let active = window.is_window_active();
        #[cfg(feature = "parity")]
        let active =
            active || std::env::var_os(crate::ui::parity::daemon_fixture::PROCESS_ENV).is_some();
        cfg!(target_os = "macos")
            && active
            && herogpui::extend::focus_visible(cx)
            && self.focus_handle.contains_focused(window, cx)
    }
}

#[cfg(all(target_os = "macos", feature = "parity"))]
pub(crate) const PARITY_RECORDING_CONTROL_WINDOW_ID: i64 = 7103;

fn saved_recording_label(path: &std::path::Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path.display().to_string())
}

fn execute_post_stop_action(action: &str, output_path: &std::path::Path, cx: &mut App) {
    match action {
        "copy" => {
            if crate::system::clipboard::ClipboardService::write_file(output_path) {
                crate::windows::toast::Toast::show_transient(
                    cx,
                    "Recording copied",
                    format!("{} copied to clipboard", saved_recording_label(output_path)),
                );
            } else {
                crate::windows::toast::Toast::show(
                    cx,
                    "Recording saved",
                    format!(
                        "Saved {}, but could not copy it to the clipboard.",
                        saved_recording_label(output_path)
                    ),
                );
            }
        }
        "editor" => {
            let path = output_path.to_string_lossy().into_owned();
            let focus = !crate::capture::overlay::is_active(cx);
            crate::windows::video_editor::VideoEditorWindow::open_with_focus(cx, Some(path), focus);
        }
        "reveal" => {
            crate::system::desktop::show_capture_in_folder(cx, output_path);
            crate::windows::toast::Toast::show_transient(
                cx,
                "Recording saved",
                saved_recording_label(output_path),
            );
        }
        "none" => {
            crate::windows::toast::Toast::show_transient(
                cx,
                "Recording saved",
                saved_recording_label(output_path),
            );
        }
        _ => {}
    }
}

fn discard_recording_output(project: PathBuf, cx: &mut Context<RecordingControl>) {
    cx.spawn(async move |_, cx| {
        let result = cx
            .background_executor()
            .spawn(
                async move { remove_recording_output(&project).map_err(|error| (project, error)) },
            )
            .await;
        let Err((project, error)) = result else {
            return;
        };
        if error.kind() != std::io::ErrorKind::NotFound {
            cx.update(|cx| {
                crate::windows::toast::Toast::show(
                    cx,
                    "Recording could not be discarded",
                    format!("Check the recording at {}. {error}", project.display()),
                );
            });
        }
    })
    .detach();
}

fn remove_recording_output(path: &std::path::Path) -> std::io::Result<()> {
    if path.is_dir() {
        return std::fs::remove_dir_all(path);
    }
    std::fs::remove_file(path)
}

fn remove_recording_output_if_empty(path: &std::path::Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Ok(metadata) if metadata.is_dir() => std::fs::remove_dir(path).is_ok(),
        Ok(metadata) if metadata.is_file() => {
            metadata.len() == 0 && std::fs::remove_file(path).is_ok()
        }
        _ => false,
    }
}

fn remove_empty_failed_start_project(project: &std::path::Path, error: &anyhow::Error) -> bool {
    let definite_failure = error
        .downcast_ref::<crate::daemon::DaemonRpcError>()
        .is_some_and(|error| error.code != "DAEMON_UNAVAILABLE");
    definite_failure && remove_recording_output_if_empty(project)
}

fn save_initial_recording_state(
    project: &std::path::Path,
    state: &crate::windows::video_editor::model::VideoEditorState,
) {
    crate::windows::video_editor::model::save_state_with_camera_segments_presence(
        project, state, false,
    );
}

fn report_toggle_failure(cx: &mut Context<RecordingControl>, error: &anyhow::Error) {
    crate::windows::toast::Toast::show(cx, "Recording control failed", error.to_string());
}

const CAMERA_PREVIEW_SIZE: i32 = 270;
const CAMERA_PREVIEW_MARGIN: i32 = 32;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod toolbar_tests;
