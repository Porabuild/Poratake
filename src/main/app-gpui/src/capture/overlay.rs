use gpui::{
    div, prelude::*, px, AnyWindowHandle, App, Bounds, Context, DisplayId, Global, KeyBinding,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, Styled,
    Window, WindowOptions,
};
use herogpui::actions;
use herogpui::gpui;
#[cfg(not(test))]
use poratake_daemon_common::contract::RecordingOverlayShowWindowRequest;
use poratake_daemon_common::geometry::{CaptureRect, DisplayOrigin};

use crate::capture::selection;
use crate::capture::CaptureService;

mod geometry;
mod render_helpers;

pub(crate) use geometry::capture_coordinate_scale;
use geometry::physical_selection_rect;
pub use geometry::{display_capture, display_scale_factor, physical_rect};
use render_helpers::{crosshair_guides, point, prompt, scrim_around, size};

actions!(overlay, [Cancel]);

pub fn init_bindings(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Cancel, Some("AreaOverlay"))]);
}

#[derive(Clone, Copy, Debug)]
enum Interaction {
    Creating { start: selection::Point },
    Moving { offset: selection::Point },
    Resizing { handle: selection::Handle },
}

/// A confirmed selection in global *physical* pixels.
pub type ScreenRect = CaptureRect;

#[derive(Clone, Copy)]
pub struct OverlayLaunch {
    pub focus: bool,
    pub deferred_show: bool,
    pub generation: u64,
}

mod platform;
mod render;
mod session;
mod window;

use platform::capture_overlay_window_ids;
#[cfg(test)]
use platform::local_recording_rect;
#[cfg(feature = "parity")]
pub(crate) use platform::PARITY_OVERLAY_WINDOW_IDS;
#[cfg(windows)]
use platform::{after_next_present, park_overlay, set_overlay_cloaked, set_overlay_topmost};
#[cfg(all(windows, test))]
pub(crate) use platform::{place_hwnd_below_toolbar, windows_build};
#[cfg(any(all(test, windows), feature = "parity"))]
pub(crate) use session::active_intents_for_test;
#[cfg(not(target_os = "macos"))]
pub use session::begin_recording_handoff;
#[cfg(target_os = "macos")]
pub(crate) use session::begin_recording_preparation;
use session::conceal_for_capture;
use session::conceal_for_intent;
#[cfg(all(target_os = "macos", test))]
use session::conceal_for_scroll;
#[cfg(any(all(target_os = "macos", not(test)), all(windows, test)))]
pub(crate) use session::evict_pooled;
#[cfg(all(target_os = "macos", feature = "parity", not(test)))]
pub(crate) use session::native_scroll_selector_probe;
#[cfg(all(windows, feature = "parity"))]
pub(crate) use session::parity_active_overlays;
#[cfg(all(target_os = "macos", feature = "parity", not(test)))]
pub(crate) use session::parity_has_pending_freeze;
#[cfg(feature = "parity")]
pub(crate) use session::parity_selection;
#[cfg(any(windows, target_os = "macos"))]
pub use session::raise_all;
#[cfg(all(target_os = "macos", feature = "parity"))]
pub(crate) use session::retained_scroll_selector_count;
use session::selection_owner;
use session::session;
use session::take_capture_hide;
#[cfg(windows)]
use session::PooledSurfaceState;
pub(crate) use session::{
    capture_hide, clear_pending_freeze, close_timer, dismiss, finish_pending_freeze_release,
    has_active_or_pending, is_active, pooled_count, release_capture_hide, release_frozen_screen,
    release_scroll_selectors, retry_pending_freeze_release, revision, set_capture_hide,
    set_pending_freeze, show_window_recording_outline, watch_timer,
};
#[cfg(target_os = "macos")]
pub(crate) use session::{
    clear_recording_handoff, finish_recording_preparation, frozen_selection_generation,
    mark_frozen_selection_released, mark_recording_overlay_hidden, pending_recording_preparation,
    prepare_recording_overlay, recording_overlay_needs_hide,
};
pub use session::{
    close_all, end_recording_handoff, release_frozen_screen_in_place, replace_all,
    rollback_recording_handoff,
};
#[cfg(any(all(test, windows), feature = "parity"))]
pub(crate) use session::{parity_active_overlay, parity_is_active};
use window::begin_recording_after_icon_restore;
use window::open_overlay_window;
#[cfg(any(windows, target_os = "macos"))]
pub use window::prewarm;
#[cfg(any(windows, test))]
use window::reveal_overlay_window;
#[cfg(test)]
use window::{sync_overlay_viewport, track_overlay};

pub struct AreaOverlay {
    pub focus_handle: gpui::FocusHandle,
    display_id: Option<u32>,
    display_bounds: Bounds<Pixels>,
    scale: f32,
    intent: crate::capture::intent::CaptureIntent,
    windows: Vec<crate::capture::windows_list::WindowListItem>,
    picking_windows: bool,
    window_list_generation: u64,
    hovered_window: Option<usize>,
    /// Last pointer position in client coordinates, for `CrosshairGuides`.
    pointer: Option<Point<Pixels>>,
    #[cfg(target_os = "macos")]
    pointer_inside: bool,
    rect: Option<selection::Rect>,
    interaction: Option<Interaction>,
    cursor: gpui::CursorStyle,
    screen_picker: bool,
    recording_preference_scope: crate::windows::recording_control::PreferenceScope,
    /// Set in all-in-one mode: the toolbar's current mode and target.
    all_in_one: Option<crate::capture::all_in_one::Choices>,
    all_in_one_targets: [crate::capture::all_in_one::Target; 2],
    picking_color: bool,
    color_format: crate::capture::color_picker::ColorFormat,
    color_frame: Option<std::sync::Arc<image::RgbaImage>>,
    color_frame_generation: u64,
    handed_off: bool,
    menu: crate::ui::menu::MenuHandle,
    menu_trigger_focus: Option<gpui::FocusHandle>,
    menu_activation_key: Option<&'static str>,
    menu_return_focus: bool,
    capture_settings_open: bool,
    capabilities_subscription: Option<gpui::Subscription>,
    #[cfg(any(windows, target_os = "macos"))]
    parked: bool,
    #[cfg(any(windows, target_os = "macos"))]
    park_generation: u64,
    #[cfg(windows)]
    surface_state: PooledSurfaceState,
    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) rendered_active: bool,
    service: CaptureService,
}

impl AreaOverlay {
    pub fn with_focus(
        display_bounds: Bounds<Pixels>,
        scale: f32,
        service: CaptureService,
        intent: crate::capture::intent::CaptureIntent,
        focus_handle: gpui::FocusHandle,
    ) -> Self {
        let color_format = crate::capture::color_picker::ColorFormat::from_config(
            &service.config.get().editor.color_picker_format,
        );
        Self {
            focus_handle,
            display_id: None,
            display_bounds,
            scale,
            pointer: None,
            #[cfg(target_os = "macos")]
            pointer_inside: false,
            rect: None,
            interaction: None,
            cursor: gpui::CursorStyle::Crosshair,
            intent,
            windows: Vec::new(),
            picking_windows: false,
            window_list_generation: 0,
            hovered_window: None,
            screen_picker: false,
            recording_preference_scope: crate::windows::recording_control::PreferenceScope::Global,
            all_in_one: None,
            all_in_one_targets: [crate::capture::all_in_one::Target::Area; 2],
            picking_color: false,
            color_format,
            color_frame: None,
            color_frame_generation: 0,
            handed_off: false,
            menu: crate::ui::menu::MenuHandle::new(),
            menu_trigger_focus: None,
            menu_activation_key: None,
            menu_return_focus: false,
            capture_settings_open: false,
            capabilities_subscription: None,
            #[cfg(any(windows, target_os = "macos"))]
            parked: false,
            #[cfg(any(windows, target_os = "macos"))]
            park_generation: 0,
            #[cfg(windows)]
            surface_state: PooledSurfaceState::Clean,
            #[cfg(all(feature = "parity", target_os = "macos"))]
            rendered_active: false,
            service,
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn reset_for_park(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::system::click_through::disable(window);
        self.window_list_generation = self.window_list_generation.wrapping_add(1);
        self.picking_windows = false;
        self.windows.clear();
        self.hovered_window = None;
        self.color_frame_generation = self.color_frame_generation.wrapping_add(1);
        self.picking_color = false;
        self.color_frame = None;
        self.screen_picker = false;
        self.all_in_one = None;
        self.menu.close(window, cx);
        self.menu_trigger_focus = None;
        self.menu_activation_key = None;
        self.menu_return_focus = false;
        self.capture_settings_open = false;
        self.capabilities_subscription = None;
        self.rect = None;
        self.handed_off = false;
        self.interaction = None;
        self.pointer = None;
        #[cfg(target_os = "macos")]
        {
            self.pointer_inside = false;
        }
        #[cfg(all(feature = "parity", target_os = "macos"))]
        {
            self.rendered_active = false;
        }
        self.cursor = gpui::CursorStyle::Crosshair;
        self.parked = true;
        self.park_generation = self.park_generation.wrapping_add(1);
    }

    #[cfg(windows)]
    fn reveal_for_session(
        &mut self,
        window: &mut Window,
        launch: OverlayLaunch,
        cx: &mut Context<Self>,
    ) {
        if launch.deferred_show {
            return;
        }
        let clean = self.surface_state == PooledSurfaceState::Clean;
        let cloaked = !clean && set_overlay_cloaked(window, true);
        if !cloaked {
            set_overlay_cloaked(window, false);
        }
        let shown = reveal_overlay_window(window, launch, true);
        if !shown {
            self.surface_state = if clean {
                PooledSurfaceState::Clean
            } else {
                PooledSurfaceState::Dirty
            };
            return;
        }
        if clean || !cloaked {
            self.surface_state = PooledSurfaceState::Live;
            if launch.focus {
                window.activate_window();
            }
            return;
        }
        self.surface_state = PooledSurfaceState::AwaitingFirstPaint;
        self.schedule_uncloak_after_paint(window, launch.focus, cx);
    }

    #[cfg(windows)]
    fn raise_for_session(&mut self, window: &mut Window, focus: bool, cx: &mut Context<Self>) {
        if self.parked {
            return;
        }
        match self.surface_state {
            PooledSurfaceState::Clean => {
                set_overlay_cloaked(window, false);
                set_overlay_topmost(window);
                self.surface_state = PooledSurfaceState::Live;
                if focus {
                    window.activate_window();
                }
            }
            PooledSurfaceState::Dirty => {
                let cloaked = set_overlay_cloaked(window, true);
                set_overlay_topmost(window);
                if cloaked {
                    self.surface_state = PooledSurfaceState::AwaitingFirstPaint;
                    window.refresh();
                    self.schedule_uncloak_after_paint(window, focus, cx);
                } else {
                    self.surface_state = PooledSurfaceState::Live;
                    if focus {
                        window.activate_window();
                    }
                }
            }
            PooledSurfaceState::AwaitingFirstPaint => {
                set_overlay_topmost(window);
            }
            PooledSurfaceState::Live => {
                set_overlay_cloaked(window, false);
                set_overlay_topmost(window);
                if focus {
                    window.activate_window();
                }
            }
        }
    }

    #[cfg(windows)]
    fn schedule_uncloak_after_paint(
        &mut self,
        window: &mut Window,
        focus: bool,
        cx: &mut Context<Self>,
    ) {
        let park_generation = self.park_generation;
        let view = cx.entity().downgrade();
        after_next_present(window, move |window, cx| {
            let Some(view) = view.upgrade() else {
                return;
            };
            view.update(cx, |overlay, _| {
                if overlay.parked
                    || overlay.park_generation != park_generation
                    || overlay.surface_state != PooledSurfaceState::AwaitingFirstPaint
                {
                    return;
                }
                overlay.surface_state = PooledSurfaceState::Live;
                set_overlay_cloaked(window, false);
                if focus {
                    window.activate_window();
                }
            });
        });
    }

    pub fn with_windows(
        mut self,
        windows: Vec<crate::capture::windows_list::WindowListItem>,
    ) -> Self {
        self.windows = windows;
        self.picking_windows = true;
        self
    }

    pub(crate) fn apply_window_list(
        &mut self,
        request_generation: u64,
        windows: Vec<crate::capture::windows_list::WindowListItem>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.window_list_generation != request_generation
            || !self.picking_windows
            || self.all_in_one.is_some()
        {
            return false;
        }
        self.replace_window_list(windows, cx);
        true
    }

    fn replace_window_list(
        &mut self,
        windows: Vec<crate::capture::windows_list::WindowListItem>,
        cx: &mut Context<Self>,
    ) {
        self.windows = windows;
        if !self.picking_windows {
            return;
        }
        self.hovered_window = self.pointer.and_then(|pointer| self.window_at(pointer));
        cx.notify();
    }

    pub(crate) fn window_list_generation(&self) -> u64 {
        self.window_list_generation
    }

    #[cfg(any(not(test), windows))]
    fn accepts_color_frame(&self, generation: u64) -> bool {
        self.picking_color && self.color_frame_generation == generation
    }

    #[cfg(feature = "parity")]
    pub(crate) fn parity_picking_color(&self) -> bool {
        self.picking_color
    }

    #[cfg(feature = "parity")]
    pub(crate) fn parity_all_in_one_state(
        &self,
        cx: &App,
    ) -> (Option<crate::capture::all_in_one::Choices>, bool) {
        (self.all_in_one, self.menu.is_open(cx))
    }

    pub fn with_all_in_one(mut self, choices: crate::capture::all_in_one::Choices) -> Self {
        use crate::capture::all_in_one::{Mode, Target};

        self.recording_preference_scope =
            crate::windows::recording_control::PreferenceScope::AllInOne;
        let config = self.service.config.get();
        if config.all_in_one.remember_choices {
            self.all_in_one_targets = [
                Target::parse(&config.all_in_one.last_targets.screenshot),
                Target::parse(&config.all_in_one.last_targets.record),
            ];
        }
        match choices.mode {
            Mode::Screenshot => self.all_in_one_targets[0] = choices.target,
            Mode::Record => self.all_in_one_targets[1] = choices.target,
            Mode::Ocr => {}
        }
        self.intent = match choices.mode {
            Mode::Screenshot => crate::capture::intent::CaptureIntent::Screenshot,
            Mode::Record => crate::capture::intent::CaptureIntent::Recording,
            Mode::Ocr => crate::capture::intent::CaptureIntent::Ocr,
        };
        self.all_in_one = Some(choices);
        self
    }

    pub fn with_screen_picker(mut self) -> Self {
        self.screen_picker = true;
        self.cursor = gpui::CursorStyle::default();
        self
    }

    #[cfg(all(feature = "parity", target_os = "macos", not(test)))]
    pub(crate) fn parity_pointer_inside(&self) -> bool {
        self.pointer_inside
    }

    #[cfg(all(test, not(target_os = "macos")))]
    pub(crate) fn is_handed_off(&self) -> bool {
        self.handed_off
    }

    fn is_picking_windows(&self) -> bool {
        self.picking_windows
    }

    fn is_picking_screen(&self) -> bool {
        self.screen_picker
            || self
                .all_in_one
                .is_some_and(|choices| choices.target == crate::capture::all_in_one::Target::Screen)
    }

    fn screen_picker_dimmed(&self, window_hovered: bool) -> Option<bool> {
        self.is_picking_screen().then_some(!window_hovered)
    }

    /// The hovered window's frame, converted from physical screen pixels into
    /// this overlay's logical client coordinates.
    fn hovered_frame(&self) -> Option<(Point<Pixels>, gpui::Size<Pixels>)> {
        let window = self.windows.get(self.hovered_window?)?;
        let scale = capture_coordinate_scale(self.scale);
        let left = px(window.bounds.x as f32 / scale) - self.display_bounds.left();
        let top = px(window.bounds.y as f32 / scale) - self.display_bounds.top();
        Some((
            point(left, top),
            size(
                px(window.bounds.width as f32 / scale),
                px(window.bounds.height as f32 / scale),
            ),
        ))
    }

    fn window_at(&self, position: Point<Pixels>) -> Option<usize> {
        let scale = capture_coordinate_scale(self.scale);
        let x = f32::from(self.display_bounds.left() + position.x) * scale;
        let y = f32::from(self.display_bounds.top() + position.y) * scale;
        crate::capture::windows_list::hit_test(&self.windows, x as f64, y as f64)
    }

    fn confirm_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.hovered_window else {
            return;
        };
        let Some(picked) = self.windows.get(index).cloned() else {
            return;
        };
        if self.intent == crate::capture::intent::CaptureIntent::Recording {
            #[cfg(target_os = "macos")]
            {
                let frozen = frozen_selection_generation(cx);
                if frozen != 0 {
                    self.release_before_window_recording(frozen, picked, window, cx);
                    return;
                }
            }
            #[cfg(not(target_os = "macos"))]
            if !release_frozen_screen_in_place(cx) {
                crate::windows::toast::Toast::show(
                    cx,
                    "Recording failed",
                    "Could not release the frozen screen",
                );
                return;
            }
            self.handoff_window_recording(picked, window, cx);
            return;
        }
        let mut capture = display_capture(self.display_bounds, self.scale, self.display_id);
        capture.rect = CaptureRect {
            x: picked.bounds.x as i32,
            y: picked.bounds.y as i32,
            width: picked.bounds.width as i32,
            height: picked.bounds.height as i32,
        };
        let reservation = self
            .service
            .config
            .get()
            .screenshot
            .freeze_screen
            .then(|| self.service.reserve_cached_capture());
        let hide = take_capture_hide(cx);
        let release_after = conceal_for_capture(window, cx);
        let coordinator = crate::state::coordinator(cx);
        coordinator.update(cx, |coordinator, cx| {
            coordinator.capture_window(
                picked.window_id,
                capture,
                reservation,
                release_after,
                hide,
                cx,
            );
        });
    }

    #[cfg(target_os = "macos")]
    fn release_before_window_recording(
        &self,
        frozen: u64,
        picked: crate::capture::windows_list::WindowListItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = revision(cx);
        let list_generation = self.window_list_generation;
        let handle = window
            .window_handle()
            .downcast::<Self>()
            .expect("area overlay");
        let finished = begin_recording_preparation(cx);
        let service = self.service.clone();
        cx.spawn(async move |_, cx| {
            #[cfg(not(test))]
            let released = smol::unblock(move || service.release_screen(frozen)).await;
            #[cfg(test)]
            let released = cx
                .background_executor()
                .spawn(async move { service.release_screen(frozen) })
                .await;
            cx.update(|cx| {
                finish_recording_preparation(cx);
                if revision(cx) != owner {
                    crate::windows::recording_control::RecordingControl::refresh_after_outline_cleanup(cx);
                    return;
                }
                if released {
                    mark_frozen_selection_released(frozen, cx);
                }
                let _ = handle.update(cx, |overlay, window, cx| {
                    if overlay.window_list_generation != list_generation
                        || overlay.intent != crate::capture::intent::CaptureIntent::Recording
                        || !overlay.is_picking_windows()
                    {
                        return;
                    }
                    if released {
                        overlay.handoff_window_recording(picked, window, cx);
                    } else {
                        crate::windows::toast::Toast::show(
                            cx,
                            "Recording failed",
                            "Could not release the frozen screen",
                        );
                    }
                });
            });
            drop(finished);
        })
        .detach();
    }

    fn handoff_window_recording(
        &mut self,
        picked: crate::capture::windows_list::WindowListItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let all_in_one = self.all_in_one.is_some();
        let rect = ScreenRect {
            x: picked.bounds.x as i32,
            y: picked.bounds.y as i32,
            width: picked.bounds.width as i32,
            height: picked.bounds.height as i32,
        };
        let label = picked.label();
        let window_id = picked.window_id;
        self.all_in_one = None;
        self.capture_settings_open = false;
        self.picking_windows = false;
        self.hovered_window = None;
        self.interaction = None;
        self.pointer = None;
        self.handed_off = true;
        conceal_recording_selector(window);
        sync_window_recording_handoff(cx);
        begin_recording_after_icon_restore(
            cx,
            all_in_one,
            crate::video::recorder::RecordingTarget::Window,
            rect,
            self.display_id,
            Some(window_id),
            Some(label),
            self.recording_preference_scope,
            move |cx| {
                for window_handle in cx.windows() {
                    let Some(handle) = window_handle
                        .downcast::<crate::windows::recording_control::RecordingControl>(
                    ) else {
                        continue;
                    };
                    let _ = handle.update(cx, |_, window, _| window.activate_window());
                    break;
                }
                if !show_window_recording_outline(window_id, cx) {
                    eprintln!("[recording-overlay] failed to outline window {window_id}");
                }
            },
        );
        cx.notify();
    }

    /// Opens the overlay covering one display.
    pub fn open(
        service: CaptureService,
        display_id: DisplayId,
        display_bounds: Bounds<Pixels>,
        intent: crate::capture::intent::CaptureIntent,
        launch: OverlayLaunch,
        cx: &mut App,
    ) -> Option<gpui::WindowHandle<AreaOverlay>> {
        open_overlay_window(
            display_id,
            display_bounds,
            launch,
            |scale, focus_handle| {
                AreaOverlay::with_focus(display_bounds, scale, service, intent, focus_handle)
            },
            |_, _| {},
            true,
            "the area overlay",
            cx,
        )
    }

    /// All-in-one variant of `open`: the overlay carries the toolbar and
    /// routes the confirmed selection through the picked mode.
    pub fn open_all_in_one(
        service: CaptureService,
        display_id: DisplayId,
        display_bounds: Bounds<Pixels>,
        choices: crate::capture::all_in_one::Choices,
        launch: OverlayLaunch,
        cx: &mut App,
    ) -> Option<gpui::WindowHandle<AreaOverlay>> {
        let prefetch_window_list = launch.focus;
        open_overlay_window(
            display_id,
            display_bounds,
            launch,
            |scale, focus_handle| {
                AreaOverlay::with_focus(
                    display_bounds,
                    scale,
                    service,
                    crate::capture::intent::CaptureIntent::Screenshot,
                    focus_handle,
                )
                .with_all_in_one(choices)
            },
            move |this, cx| {
                this.apply_all_in_one_target(cx);
                if prefetch_window_list
                    && !this.picking_windows
                    && this.all_in_one.is_some_and(|choices| {
                        choices.mode != crate::capture::all_in_one::Mode::Ocr
                    })
                {
                    this.request_window_list(cx);
                }
            },
            true,
            "the all-in-one overlay",
            cx,
        )
    }

    pub fn open_screen_picker(
        service: CaptureService,
        display_id: DisplayId,
        display_bounds: Bounds<Pixels>,
        intent: crate::capture::intent::CaptureIntent,
        launch: OverlayLaunch,
        cx: &mut App,
    ) -> Option<gpui::WindowHandle<AreaOverlay>> {
        open_overlay_window(
            display_id,
            display_bounds,
            launch,
            |scale, focus_handle| {
                AreaOverlay::with_focus(display_bounds, scale, service, intent, focus_handle)
                    .with_screen_picker()
            },
            |_, _| {},
            true,
            "the display picker",
            cx,
        )
    }

    pub fn toggle_capture_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mode) = self
            .all_in_one
            .map(|choices| choices.mode)
            .filter(|mode| *mode != crate::capture::all_in_one::Mode::Ocr)
        else {
            return;
        };
        if self.capture_settings_open {
            self.close_capture_settings(cx);
            return;
        }
        self.menu.close(window, cx);
        self.capture_settings_open = true;
        if mode == crate::capture::all_in_one::Mode::Record {
            if self.capabilities_subscription.is_none() {
                if let Some(capabilities) = crate::state::recorder_capabilities_entity(cx) {
                    self.capabilities_subscription =
                        Some(cx.observe(&capabilities, |_, _, cx| cx.notify()));
                }
            }
            crate::state::prefetch_recorder_capabilities(cx);
        }
        cx.notify();
    }

    pub fn close_capture_settings(&mut self, cx: &mut Context<Self>) {
        if !self.capture_settings_open {
            return;
        }
        self.capture_settings_open = false;
        cx.notify();
    }

    pub fn set_all_in_one_mode(
        &mut self,
        mode: crate::capture::all_in_one::Mode,
        cx: &mut Context<Self>,
    ) {
        use crate::capture::all_in_one::Mode as AioMode;
        self.stop_color_picker(cx);
        let Some(choices) = &mut self.all_in_one else {
            return;
        };
        if choices.mode != mode {
            self.capture_settings_open = false;
        }
        choices.mode = mode;
        choices.target = match mode {
            AioMode::Screenshot => self.all_in_one_targets[0],
            AioMode::Record => self.all_in_one_targets[1],
            AioMode::Ocr => crate::capture::all_in_one::Target::Area,
        };
        let choices = *choices;
        self.intent = capture_intent(mode);
        crate::capture::all_in_one::remember(&self.service.config, choices);
        self.apply_all_in_one_target(cx);
        sync_all_in_one(choices, self.all_in_one_targets, cx);
        cx.notify();
    }

    pub fn close_all_in_one_menu(&self, window: &mut Window, cx: &App) {
        self.menu.close(window, cx);
    }

    pub fn set_all_in_one_menu_focus(&mut self, focus: Option<gpui::FocusHandle>) {
        self.menu_trigger_focus = focus;
    }

    pub fn finish_all_in_one_target_selection(&mut self, window: &mut Window, cx: &mut App) {
        if self.menu_activation_key.is_some() {
            self.menu_return_focus = true;
            window.focus(&self.focus_handle, cx);
            return;
        }
        self.focus_all_in_one_menu_trigger(window, cx);
    }

    fn focus_all_in_one_menu_trigger(&self, window: &mut Window, cx: &mut App) {
        let handle = self
            .menu_trigger_focus
            .clone()
            .unwrap_or_else(|| self.focus_handle.clone());
        window.defer(cx, move |window, cx| {
            window.focus(&handle, cx);
        });
    }

    pub fn set_all_in_one_target(
        &mut self,
        target: crate::capture::all_in_one::Target,
        cx: &mut Context<Self>,
    ) {
        self.stop_color_picker(cx);
        let Some(choices) = &mut self.all_in_one else {
            return;
        };
        if choices.mode == crate::capture::all_in_one::Mode::Ocr {
            return;
        }
        choices.target = target;
        match choices.mode {
            crate::capture::all_in_one::Mode::Screenshot => self.all_in_one_targets[0] = target,
            crate::capture::all_in_one::Mode::Record => self.all_in_one_targets[1] = target,
            crate::capture::all_in_one::Mode::Ocr => {}
        }
        let choices = *choices;
        crate::capture::all_in_one::remember(&self.service.config, choices);
        self.apply_all_in_one_target(cx);
        sync_all_in_one(choices, self.all_in_one_targets, cx);
        cx.notify();
    }

    fn apply_all_in_one_target(&mut self, cx: &mut Context<Self>) {
        use crate::capture::all_in_one::Target;

        let Some(choices) = self.all_in_one else {
            return;
        };
        self.rect = None;
        self.interaction = None;
        self.cursor = if choices.target == Target::Screen {
            gpui::CursorStyle::default()
        } else {
            gpui::CursorStyle::Crosshair
        };
        self.hovered_window = None;
        self.picking_windows = choices.target == Target::Window;
        if self.picking_windows {
            self.hovered_window = self.pointer.and_then(|pointer| self.window_at(pointer));
            self.request_window_list(cx);
        }
        cx.notify();
    }

    fn request_window_list(&mut self, cx: &mut Context<Self>) {
        self.window_list_generation = self.window_list_generation.wrapping_add(1);
        let request_generation = self.window_list_generation;
        let daemon = self.service.daemon.clone();
        cx.spawn(async move |entity, cx| {
            let windows = cx
                .background_executor()
                .spawn(async move { crate::capture::windows_list::list(&daemon) })
                .await;
            let _ = entity.update(cx, |this, cx| {
                if !accepts_window_list(
                    this.all_in_one,
                    this.window_list_generation,
                    request_generation,
                ) {
                    return;
                }
                this.replace_window_list(windows, cx);
            });
        })
        .detach();
    }

    pub fn start_color_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.capture_settings_open = false;
        self.menu.close(window, cx);
        window.focus(&self.focus_handle, cx);
        let Some(excluded_window_ids) = capture_overlay_window_ids(window, cx) else {
            crate::windows::toast::Toast::show(
                cx,
                "Pick failed",
                "Could not exclude the capture selector",
            );
            return;
        };
        self.activate_color_picker(excluded_window_ids.clone(), cx);
        sync_color_picker(true, excluded_window_ids, cx);
    }

    fn stop_color_picker(&mut self, cx: &mut Context<Self>) {
        if !self.picking_color {
            return;
        }
        self.picking_color = false;
        self.color_frame = None;
        sync_color_picker(false, Vec::new(), cx);
        cx.notify();
    }

    fn activate_color_picker(&mut self, excluded_window_ids: Vec<i64>, cx: &mut Context<Self>) {
        self.picking_color = true;
        self.color_format = crate::capture::color_picker::ColorFormat::from_config(
            &self.service.config.get().editor.color_picker_format,
        );
        self.color_frame = None;
        self.color_frame_generation = self.color_frame_generation.wrapping_add(1);
        self.cursor = gpui::CursorStyle::Crosshair;
        #[cfg(not(test))]
        {
            let generation = self.color_frame_generation;
            let service = self.service.clone();
            let freeze = service.config.get().screenshot.freeze_screen;
            let reservation = freeze.then(|| service.reserve_cached_capture());
            let scale = self.scale;
            let capture = display_capture(self.display_bounds, scale, self.display_id);
            let rect = capture.rect;
            cx.spawn(async move |entity, cx| {
                let frame = cx
                    .background_executor()
                    .spawn(async move {
                        let path = std::env::temp_dir().join(format!(
                            "poratake-color-frame-{}-{}-{}-{}.png",
                            std::process::id(),
                            rect.x,
                            rect.y,
                            generation
                        ));
                        let frame = service
                            .capture_area_cached(
                                capture,
                                &path,
                                reservation,
                                None,
                                excluded_window_ids,
                            )
                            .ok()
                            .and_then(|_| crate::render::images::open(&path).ok())
                            .map(|image| std::sync::Arc::new(image.into_rgba8()));
                        let _ = std::fs::remove_file(&path);
                        frame
                    })
                    .await;
                let _ = entity.update(cx, |this, cx| {
                    if !this.accepts_color_frame(generation) {
                        return;
                    }
                    let Some(frame) = frame else {
                        this.stop_color_picker(cx);
                        crate::windows::toast::Toast::show(
                            cx,
                            "Pick failed",
                            "Could not read the display pixels",
                        );
                        return;
                    };
                    this.color_frame = Some(frame);
                    cx.notify();
                });
            })
            .detach();
        }
        #[cfg(test)]
        let _ = excluded_window_ids;
        cx.notify();
    }

    fn cycle_color_format(&mut self, cx: &mut Context<Self>) {
        let next = self.color_format.next();
        self.color_format = next;
        let persisted = next.as_config_str().to_string();
        self.service
            .config
            .update(|config| config.editor.color_picker_format = persisted);
        sync_color_picker_format(next, cx);
        cx.notify();
    }

    fn pick_color(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some(frame) = &self.color_frame else {
            return false;
        };
        let (x, y) = crate::capture::color_picker::frame_point(frame, position, self.viewport());
        let pixel = frame.get_pixel(x, y).0;
        let rgb = [pixel[0], pixel[1], pixel[2]];
        let clipboard = self.color_format.format_clipboard(rgb);
        let display = self.color_format.format_display(rgb);
        crate::system::clipboard::ClipboardService::write_text(cx, clipboard);
        crate::windows::toast::Toast::show_transient(
            cx,
            "Color copied",
            format!("{display} copied to the clipboard"),
        );
        true
    }

    /// Window-pick variant of `open`.
    pub fn open_with_windows(
        service: CaptureService,
        display_id: DisplayId,
        display_bounds: Bounds<Pixels>,
        intent: crate::capture::intent::CaptureIntent,
        windows: Vec<crate::capture::windows_list::WindowListItem>,
        launch: OverlayLaunch,
        cx: &mut App,
    ) -> Option<gpui::WindowHandle<AreaOverlay>> {
        open_overlay_window(
            display_id,
            display_bounds,
            launch,
            |scale, focus_handle| {
                AreaOverlay::with_focus(display_bounds, scale, service, intent, focus_handle)
                    .with_windows(windows)
            },
            |_, _| {},
            true,
            "the window picker",
            cx,
        )
    }

    fn selection(&self) -> Option<(Point<Pixels>, gpui::Size<Pixels>)> {
        let rect = self.rect?;
        Some((
            point(px(rect.x), px(rect.y)),
            size(px(rect.width), px(rect.height)),
        ))
    }

    /// The display in the units `selection` works in.
    fn viewport(&self) -> selection::Size {
        selection::Size {
            width: f32::from(self.display_bounds.size.width),
            height: f32::from(self.display_bounds.size.height),
        }
    }

    fn to_selection_point(&self, position: Point<Pixels>) -> selection::Point {
        let viewport = self.viewport();
        let edge = 1.0 / self.scale.max(0.01);
        selection::Point {
            x: if f32::from(position.x) >= viewport.width - edge {
                viewport.width
            } else {
                f32::from(position.x)
            },
            y: if f32::from(position.y) >= viewport.height - edge {
                viewport.height
            } else {
                f32::from(position.y)
            },
        }
    }

    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(interaction) = self.interaction else {
            return;
        };
        let bounds = self.viewport();
        let point = selection::clamp_point(self.to_selection_point(position), bounds);
        // The renderer constrains the box when a caller sets an aspect-ratio
        // preset over IPC (`setAreaSelectorAspectRatio`). No GPUI flow supplies
        // one yet, so the geometry runs unconstrained; `selection::resize_rect`
        // takes the ratio the day one does.
        let ratio: Option<f32> = None;

        let next = match interaction {
            Interaction::Creating { start } => {
                let created = selection::normalize_rect(start, point);
                match ratio {
                    Some(ratio) => selection::fit_rect(
                        selection::adjust_rect_to_ratio(created, ratio, None),
                        bounds,
                    ),
                    None => created,
                }
            }
            Interaction::Moving { offset } => {
                let Some(current) = self.rect else { return };
                selection::move_rect(current, point, offset, bounds)
            }
            Interaction::Resizing { handle } => {
                let Some(current) = self.rect else { return };
                selection::fit_rect(
                    selection::resize_rect(current, point, handle, ratio),
                    bounds,
                )
            }
        };

        let cursor = selection::cursor_for(Some(next), point);
        if self.rect != Some(next) || self.cursor != cursor {
            self.rect = Some(next);
            self.cursor = cursor;
            cx.notify();
        }
    }

    #[cfg(target_os = "macos")]
    fn release_before_timer(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        confirm: fn(&mut Self, &mut Window, &mut Context<Self>),
    ) -> bool {
        use crate::capture::intent::CaptureIntent;

        if self.intent != CaptureIntent::Timer {
            return false;
        }
        let owner = revision(cx);
        if session(cx).timer_release_owner == Some(owner) {
            return true;
        }
        let frozen = frozen_selection_generation(cx);
        if frozen == 0 {
            return false;
        }

        session(cx).timer_release_owner = Some(owner);
        let service = self.service.clone();
        let handle = window
            .window_handle()
            .downcast::<Self>()
            .expect("area overlay");
        cx.spawn(async move |_, cx| {
            #[cfg(not(test))]
            let released = smol::unblock(move || service.release_screen(frozen)).await;
            #[cfg(test)]
            let released = cx
                .background_executor()
                .spawn(async move { service.release_screen(frozen) })
                .await;
            cx.update(|cx| {
                if revision(cx) != owner || session(cx).timer_release_owner != Some(owner) {
                    return;
                }
                session(cx).timer_release_owner = None;
                if released {
                    mark_frozen_selection_released(frozen, cx);
                }
                let _ = handle.update(cx, |overlay, window, cx| {
                    if overlay.intent != CaptureIntent::Timer {
                        return;
                    }
                    if released {
                        confirm(overlay, window, cx);
                    } else {
                        crate::windows::toast::Toast::show(
                            cx,
                            "Timer Capture Failed",
                            "Could not release the frozen screen",
                        );
                        dismiss(window, cx);
                    }
                });
            });
        })
        .detach();
        true
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((origin, size)) = self.selection() else {
            return;
        };
        if size.width < px(4.0) || size.height < px(4.0) {
            return;
        }
        #[cfg(target_os = "macos")]
        if self.release_before_timer(window, cx, Self::confirm) {
            return;
        }

        let coordinate_scale = capture_coordinate_scale(self.scale);
        let rect = physical_selection_rect(
            Bounds {
                origin: self.display_bounds.origin + origin,
                size,
            },
            self.scale,
        );
        let ScreenRect {
            x,
            y,
            width,
            height,
        } = rect;

        let intent = self.intent;
        let scale = self.scale;
        if intent == crate::capture::intent::CaptureIntent::Recording {
            let all_in_one = self.all_in_one.is_some();
            if all_in_one {
                self.all_in_one = None;
                self.handed_off = true;
            }
            begin_recording_after_icon_restore(
                cx,
                all_in_one,
                crate::video::recorder::RecordingTarget::Area,
                ScreenRect {
                    x,
                    y,
                    width,
                    height,
                },
                self.display_id,
                None,
                None,
                self.recording_preference_scope,
                |_| {},
            );
            cx.notify();
            return;
        }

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
        let display_origin = (
            (f32::from(self.display_bounds.left()) * coordinate_scale).round() as i32,
            (f32::from(self.display_bounds.top()) * coordinate_scale).round() as i32,
        );
        let display_id = self.display_id;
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
                    crate::capture::DisplayCapture::new(
                        ScreenRect {
                            x,
                            y,
                            width,
                            height,
                        },
                        f64::from(scale),
                        DisplayOrigin {
                            x: display_origin.0,
                            y: display_origin.1,
                        },
                        display_id,
                    ),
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
}

fn accepts_window_list(
    all_in_one: Option<crate::capture::all_in_one::Choices>,
    current_generation: u64,
    request_generation: u64,
) -> bool {
    current_generation == request_generation
        && all_in_one.is_some_and(|choices| choices.mode != crate::capture::all_in_one::Mode::Ocr)
}

fn capture_intent(mode: crate::capture::all_in_one::Mode) -> crate::capture::intent::CaptureIntent {
    match mode {
        crate::capture::all_in_one::Mode::Ocr => crate::capture::intent::CaptureIntent::Ocr,
        crate::capture::all_in_one::Mode::Record => {
            crate::capture::intent::CaptureIntent::Recording
        }
        crate::capture::all_in_one::Mode::Screenshot => {
            crate::capture::intent::CaptureIntent::Screenshot
        }
    }
}

fn hand_off_for_timer(cx: &mut Context<AreaOverlay>) -> bool {
    if !release_frozen_screen_in_place(cx) {
        return false;
    }
    for_each_area_overlay(cx, |overlay, window, cx| {
        if overlay.intent != crate::capture::intent::CaptureIntent::Timer {
            return;
        }
        overlay.all_in_one = None;
        overlay.interaction = None;
        overlay.pointer = None;
        overlay.handed_off = true;
        crate::system::click_through::enable(window);
        cx.notify();
    });
    true
}

fn retains_overlay_after_selection(intent: crate::capture::intent::CaptureIntent) -> bool {
    matches!(
        intent,
        crate::capture::intent::CaptureIntent::Recording
            | crate::capture::intent::CaptureIntent::Timer
    )
}

fn for_each_area_overlay(
    cx: &mut Context<AreaOverlay>,
    apply: impl Fn(&mut AreaOverlay, &mut Window, &mut Context<AreaOverlay>) + 'static,
) {
    let handles = session(cx).handles.clone();
    App::defer(cx, move |cx| {
        for tracked in handles {
            let Some(handle) = tracked.handle.downcast::<AreaOverlay>() else {
                continue;
            };
            let _ = handle.update(cx, |overlay, window, cx| apply(overlay, window, cx));
        }
    });
}

fn sync_all_in_one(
    choices: crate::capture::all_in_one::Choices,
    targets: [crate::capture::all_in_one::Target; 2],
    cx: &mut Context<AreaOverlay>,
) {
    for_each_area_overlay(cx, move |overlay, _window, cx| {
        if overlay.all_in_one.is_none()
            || (overlay.all_in_one == Some(choices) && overlay.all_in_one_targets == targets)
        {
            return;
        }
        overlay.all_in_one = Some(choices);
        overlay.all_in_one_targets = targets;
        overlay.intent = capture_intent(choices.mode);
        overlay.apply_all_in_one_target(cx);
        cx.notify();
    });
}

fn sync_color_picker(active: bool, excluded_window_ids: Vec<i64>, cx: &mut Context<AreaOverlay>) {
    for_each_area_overlay(cx, move |overlay, _window, cx| {
        if overlay.all_in_one.is_none() || overlay.picking_color == active {
            return;
        }
        if active {
            overlay.activate_color_picker(excluded_window_ids.clone(), cx);
            return;
        }
        overlay.picking_color = false;
        overlay.color_frame = None;
        cx.notify();
    });
}

fn sync_color_picker_format(
    format: crate::capture::color_picker::ColorFormat,
    cx: &mut Context<AreaOverlay>,
) {
    for_each_area_overlay(cx, move |overlay, _window, cx| {
        if overlay.color_format == format {
            return;
        }
        overlay.color_format = format;
        cx.notify();
    });
}

fn sync_window_recording_handoff(cx: &mut Context<AreaOverlay>) {
    let handles = session(cx).handles.clone();
    App::defer(cx, move |cx| {
        for tracked in handles {
            let Some(handle) = tracked.handle.downcast::<AreaOverlay>() else {
                continue;
            };
            let _ = handle.update(cx, |overlay, window, cx| {
                if overlay.intent != crate::capture::intent::CaptureIntent::Recording {
                    return;
                }
                overlay.all_in_one = None;
                overlay.picking_windows = false;
                overlay.hovered_window = None;
                overlay.interaction = None;
                overlay.pointer = None;
                overlay.handed_off = true;
                conceal_recording_selector(window);
                cx.notify();
            });
        }
        for window_handle in cx.windows() {
            let Some(handle) =
                window_handle.downcast::<crate::windows::recording_control::RecordingControl>()
            else {
                continue;
            };
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            break;
        }
    });
}

fn conceal_screen_recording_pick(window: &mut Window, cx: &mut Context<AreaOverlay>) {
    conceal_recording_selector(window);
    let handles = session(cx).handles.clone();
    App::defer(cx, move |cx| {
        for tracked in handles {
            let Some(handle) = tracked.handle.downcast::<AreaOverlay>() else {
                continue;
            };
            let _ = handle.update(cx, |overlay, window, cx| {
                if overlay.intent != crate::capture::intent::CaptureIntent::Recording
                    || !overlay.screen_picker
                {
                    return;
                }
                overlay.screen_picker = false;
                overlay.interaction = None;
                overlay.pointer = None;
                conceal_recording_selector(window);
                cx.notify();
            });
        }
    });
}

fn conceal_recording_selector(window: &mut Window) {
    #[cfg(windows)]
    park_overlay(window);
    window.remove_window();
}

#[cfg(test)]
mod tests;
