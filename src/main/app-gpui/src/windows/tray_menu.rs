#[cfg(target_os = "macos")]
use std::cell::Cell;
use std::cell::RefCell;
use std::rc::Rc;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use gpui::AnyWindowHandle;
#[cfg(windows)]
use gpui::Global;
use gpui::{
    prelude::*, px, size, App, Bounds, Context, DisplayId, Entity, Pixels, Point, Render, Size,
    Subscription, WeakEntity, Window, WindowHandle,
};
use herogpui::gpui;

use crate::system::native::TrayRect;
use crate::system::tray::TrayMenuState;
use crate::ui::menu::{DismissHandler, MenuEntrance, MenuEntry, MenuView};
#[cfg(target_os = "linux")]
use crate::ui::primitives::overlay_fade_out;
#[cfg(not(windows))]
use crate::ui::primitives::OVERLAY_EXIT_MS;
#[cfg(not(windows))]
use crate::windows::registry::{self, WindowKind as RegistryKind};

const MENU_WIDTH: f32 = 304.0;
const ITEM_HEIGHT: f32 = crate::theme::bridge::TRAY_MENU_ROW_HEIGHT;
const SEPARATOR_HEIGHT: f32 = 9.0;
const MENU_PADDING: f32 = 8.0;
const SCREEN_GAP: f32 = 8.0;
#[cfg(any(windows, test))]
const MAX_LAYOUT_RESIZE_ATTEMPTS: u8 = 2;
/// Clicking the tray icon while the menu is open first deactivates the window
/// (closing it) and only then delivers the tray click; a toggle arriving this
/// soon after such a close is the same physical click and must not reopen.
const TRAY_CLICK_AFTER_CLOSE_MS: u64 = 250;

static CLOSED_ON_DEACTIVATION: parking_lot::Mutex<Option<std::time::Instant>> =
    parking_lot::Mutex::new(None);

fn recently_closed_on_deactivation(cx: &App) -> bool {
    let now = cx.background_executor().now();
    CLOSED_ON_DEACTIVATION.lock().is_some_and(|closed_at| {
        now.saturating_duration_since(closed_at)
            < std::time::Duration::from_millis(TRAY_CLICK_AFTER_CLOSE_MS)
    })
}

struct MenuGeometry {
    bounds: Bounds<Pixels>,
    max_height: Pixels,
    display_id: Option<DisplayId>,
    #[cfg(windows)]
    scale_factor: Option<f32>,
}

pub(crate) struct MenuDisplay {
    pub(crate) work_area: Bounds<Pixels>,
    pub(crate) tray_rect: Option<TrayRect>,
    pub(crate) id: DisplayId,
    #[cfg(windows)]
    pub(crate) scale_factor: Option<f32>,
}

#[cfg(windows)]
#[derive(Default)]
struct TrayMenuCache {
    handle: Option<WindowHandle<TrayMenuWindow>>,
    visible: bool,
}

#[cfg(windows)]
impl Global for TrayMenuCache {}

#[cfg(windows)]
fn tray_menu_cache(cx: &mut App) -> &mut TrayMenuCache {
    if cx.try_global::<TrayMenuCache>().is_none() {
        cx.set_global(TrayMenuCache::default());
    }
    cx.global_mut::<TrayMenuCache>()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrayMenuVisibility {
    Hidden,
    Revealing,
    Visible,
    Closing,
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrepaintAction {
    None,
    Resize { height: Pixels },
    RecordHeight { height: Pixels },
    Reveal { height: Pixels },
}

#[cfg(any(windows, test))]
fn prepaint_action(
    visibility: TrayMenuVisibility,
    height_matches: bool,
    reveal_scheduled: bool,
    resize_attempts: u8,
    height: Pixels,
) -> PrepaintAction {
    if !height_matches
        && (visibility != TrayMenuVisibility::Revealing
            || resize_attempts < MAX_LAYOUT_RESIZE_ATTEMPTS)
    {
        return PrepaintAction::Resize { height };
    }
    match visibility {
        TrayMenuVisibility::Hidden => PrepaintAction::RecordHeight { height },
        TrayMenuVisibility::Revealing if !reveal_scheduled => PrepaintAction::Reveal { height },
        _ => PrepaintAction::None,
    }
}

#[cfg(any(windows, test))]
fn entry_signature(entries: &[MenuEntry]) -> (usize, usize) {
    let separators = entries
        .iter()
        .filter(|entry| matches!(entry, MenuEntry::Separator))
        .count();
    (entries.len() - separators, separators)
}

#[cfg(any(windows, test))]
fn reveal_is_current(
    visibility: TrayMenuVisibility,
    current_generation: u64,
    candidate_generation: u64,
) -> bool {
    visibility == TrayMenuVisibility::Revealing && current_generation == candidate_generation
}

impl TrayMenuVisibility {
    fn new(visible: bool) -> Self {
        if visible && cfg!(windows) {
            return Self::Revealing;
        }
        if visible {
            return Self::Visible;
        }
        Self::Hidden
    }

    fn is_shown(self) -> bool {
        matches!(self, Self::Revealing | Self::Visible)
    }

    fn begin_close(&mut self) -> bool {
        if !self.is_shown() {
            return false;
        }
        *self = Self::Closing;
        true
    }
}

pub struct TrayMenuWindow {
    menu: Entity<MenuView>,
    #[cfg(windows)]
    dismiss: DismissHandler,
    activation: Option<Subscription>,
    visibility: TrayMenuVisibility,
    #[cfg(target_os = "macos")]
    exit_flag: Rc<Cell<bool>>,
    #[cfg(windows)]
    reveal_generation: u64,
    #[cfg(windows)]
    reveal_scheduled: bool,
    #[cfg(windows)]
    resize_attempts: u8,
    #[cfg(windows)]
    pending_resize: Option<Pixels>,
    #[cfg(windows)]
    entry_signature: (usize, usize),
    #[cfg(windows)]
    measured_height: Option<((usize, usize), Pixels)>,
    #[cfg(windows)]
    tray_rect: Option<TrayRect>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    window_handle: AnyWindowHandle,
}

#[cfg(target_os = "macos")]
pub(crate) fn dismiss_open_for_capture(cx: &mut App) {
    if let Some(handle) = registry::handle(RegistryKind::TrayMenu, cx) {
        let _ = handle.update(cx, |_, window, cx| dismiss_immediately(window, cx));
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn dismiss_immediately(window: &mut Window, cx: &mut App) {
    #[cfg(not(test))]
    crate::system::window_visibility::disable_macos_transitions(window);
    crate::system::window_visibility::hide(window);
    window.remove_window();
    registry::forget(RegistryKind::TrayMenu, cx);
}

#[cfg(target_os = "macos")]
fn complete_exit_after(handle: AnyWindowHandle, delay_ms: u64, cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_millis(delay_ms))
            .await;
        cx.update(|cx| {
            if registry::handle(RegistryKind::TrayMenu, cx) != Some(handle) {
                return;
            }
            let Some(handle) = handle.downcast::<TrayMenuWindow>() else {
                return;
            };
            let _ = handle.update(cx, |this, window, cx| {
                if this.visibility != TrayMenuVisibility::Closing {
                    return;
                }
                this.visibility = TrayMenuVisibility::Hidden;
                dismiss_immediately(window, cx);
            });
        });
    })
    .detach();
}

impl TrayMenuWindow {
    fn new(
        menu: Entity<MenuView>,
        dismiss: DismissHandler,
        visible: bool,
        tray_rect: Option<TrayRect>,
        #[cfg(windows)] entry_signature: (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        #[cfg(not(windows))]
        let _ = (&dismiss, tray_rect);
        #[cfg(target_os = "macos")]
        let exit_flag = menu.read(cx).exit_handle();
        let mut view = Self {
            menu,
            #[cfg(windows)]
            dismiss,
            activation: None,
            visibility: TrayMenuVisibility::new(visible),
            #[cfg(target_os = "macos")]
            exit_flag,
            #[cfg(windows)]
            reveal_generation: u64::from(visible),
            #[cfg(windows)]
            reveal_scheduled: false,
            #[cfg(windows)]
            resize_attempts: 0,
            #[cfg(windows)]
            pending_resize: None,
            #[cfg(windows)]
            entry_signature,
            #[cfg(windows)]
            measured_height: None,
            #[cfg(windows)]
            tray_rect,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            window_handle: window.window_handle(),
        };
        view.activation = Some(cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() && this.visibility == TrayMenuVisibility::Visible {
                *CLOSED_ON_DEACTIVATION.lock() = Some(cx.background_executor().now());
                this.begin_close(window, cx);
            }
        }));
        view
    }

    fn begin_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visibility.begin_close() {
            return;
        }
        #[cfg(windows)]
        {
            self.reveal_generation = self.reveal_generation.wrapping_add(1);
            self.reveal_scheduled = false;
            self.resize_attempts = 0;
            self.pending_resize = None;
        }
        self.finish_close(window, cx);
    }

    #[cfg(windows)]
    fn finish_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::system::window_surface::hide(window);
        self.visibility = TrayMenuVisibility::Hidden;
        tray_menu_cache(cx).visible = false;
        cx.defer(crate::system::memory::schedule_idle_reclaim);
    }

    #[cfg(target_os = "macos")]
    fn finish_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            self.visibility = TrayMenuVisibility::Hidden;
            dismiss_immediately(window, cx);
            return;
        }
        self.exit_flag.set(true);
        let handle = self.window_handle;
        cx.notify();
        window.refresh();
        window.on_next_frame(move |_, cx| {
            complete_exit_after(handle, OVERLAY_EXIT_MS, cx);
        });
        complete_exit_after(handle, OVERLAY_EXIT_MS * 2, cx);
    }

    #[cfg(target_os = "linux")]
    fn finish_close(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let handle = self.window_handle;
        cx.spawn(async move |_this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(OVERLAY_EXIT_MS))
                .await;
            cx.update(|cx| {
                let _ = handle.update(cx, |_, window, _| {
                    window.remove_window();
                });
                if registry::handle(RegistryKind::TrayMenu, cx) == Some(handle) {
                    registry::forget(RegistryKind::TrayMenu, cx);
                }
                crate::system::memory::schedule_idle_reclaim(cx);
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(all(windows, any(test, feature = "parity")))]
    pub fn prewarm(cx: &mut App) {
        if let Some(handle) = tray_menu_cache(cx).handle {
            if handle.update(cx, |_, _, _| ()).is_ok() {
                return;
            }
        }
        let opened = Self::open(None, false, cx);
        let cache = tray_menu_cache(cx);
        cache.handle = opened;
        cache.visible = false;
    }

    pub(crate) fn is_visible(cx: &App) -> bool {
        #[cfg(windows)]
        {
            cx.try_global::<TrayMenuCache>().is_some_and(|cache| {
                cache.visible
                    && cache
                        .handle
                        .is_some_and(|handle| cx.windows().contains(&handle.into()))
            })
        }
        #[cfg(not(windows))]
        {
            registry::has_open(RegistryKind::TrayMenu, cx)
        }
    }

    pub(crate) fn cached_hidden_count(cx: &App) -> usize {
        #[cfg(windows)]
        {
            usize::from(cx.try_global::<TrayMenuCache>().is_some_and(|cache| {
                !cache.visible
                    && cache
                        .handle
                        .is_some_and(|handle| cx.windows().contains(&handle.into()))
            }))
        }
        #[cfg(not(windows))]
        {
            let _ = cx;
            0
        }
    }

    #[cfg(all(windows, test))]
    pub(crate) fn evict_cached(cx: &mut App) {
        let Some(handle) = cx
            .try_global::<TrayMenuCache>()
            .filter(|cache| !cache.visible)
            .and_then(|cache| cache.handle)
        else {
            return;
        };
        let cache = tray_menu_cache(cx);
        cache.handle = None;
        cache.visible = false;
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }

    #[cfg(all(windows, feature = "parity"))]
    pub(crate) fn cached_handle_for_parity(cx: &mut App) -> Option<WindowHandle<Self>> {
        tray_menu_cache(cx).handle
    }

    #[cfg(all(windows, feature = "parity"))]
    pub(crate) fn is_shown_for_parity(handle: WindowHandle<Self>, cx: &mut App) -> bool {
        handle
            .update(cx, |this, _, _| this.visibility.is_shown())
            .unwrap_or(false)
    }

    #[cfg(all(windows, feature = "parity"))]
    pub(crate) fn remove_cached_for_parity(cx: &mut App) {
        let cache = tray_menu_cache(cx);
        cache.visible = false;
        if let Some(handle) = cache.handle.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    pub fn toggle(tray_rect: Option<TrayRect>, cx: &mut App) {
        if recently_closed_on_deactivation(cx) {
            return;
        }

        if crate::video::recorder::is_recording() {
            crate::intents::dispatch(crate::system::tray::Intent::StopRecording, tray_rect, cx);
            return;
        }

        #[cfg(windows)]
        {
            if let Some(handle) = tray_menu_cache(cx).handle {
                let updated = handle.update(cx, |this, window, cx| {
                    if this.visibility.is_shown() {
                        this.begin_close(window, cx);
                        return;
                    }
                    this.show(tray_rect, window, cx);
                });
                if updated.is_ok() {
                    return;
                }
                let cache = tray_menu_cache(cx);
                cache.handle = None;
                cache.visible = false;
            }
            let opened = Self::open(tray_rect, true, cx);
            let cache = tray_menu_cache(cx);
            cache.handle = opened;
            cache.visible = opened.is_some();
        }

        #[cfg(target_os = "macos")]
        {
            if let Some(handle) = registry::handle(RegistryKind::TrayMenu, cx) {
                let _ = handle.downcast::<TrayMenuWindow>().map(|handle| {
                    handle.update(cx, |this, window, cx| this.begin_close(window, cx))
                });
                return;
            }
            registry::toggle(RegistryKind::TrayMenu, cx, |cx| {
                Self::open(tray_rect, true, cx).map(Into::into)
            });
        }
        #[cfg(target_os = "linux")]
        registry::toggle(RegistryKind::TrayMenu, cx, |cx| {
            Self::open(tray_rect, true, cx).map(Into::into)
        });
    }

    pub(crate) fn open(
        tray_rect: Option<TrayRect>,
        visible: bool,
        cx: &mut App,
    ) -> Option<WindowHandle<Self>> {
        let config = crate::state::state(cx).config.get();
        let state = TrayMenuState::from_config(&config, &crate::update::current_status(cx))
            .with_click_through_pin(crate::windows::pin::any_click_through(cx));
        let entries = crate::system::tray::entries(&state, tray_rect);
        #[cfg(windows)]
        let signature = entry_signature(&entries);
        let geometry = menu_geometry(tray_rect, estimated_menu_height(&entries), cx);
        let max_height = geometry.max_height;
        let window_bounds = geometry
            .display_id
            .and_then(|id| cx.find_display(id))
            .map(|display| {
                crate::system::work_area::local_window_bounds(geometry.bounds, display.as_ref())
            })
            .unwrap_or(geometry.bounds);
        let initial_bounds = if cfg!(windows) && !visible {
            Bounds {
                origin: gpui::point(px(-32000.0), px(-32000.0)),
                size: geometry.bounds.size,
            }
        } else {
            window_bounds
        };
        let make_options = || {
            let mut options = super::popup_window_options(
                initial_bounds,
                super::PopupWindowConfig {
                    focus: visible,
                    show: !cfg!(any(target_os = "macos", windows)),
                    display_id: geometry.display_id,
                    ..Default::default()
                },
            );
            if cfg!(target_os = "macos") {
                options.inactive_frame_interval = None;
            }
            options
        };
        let build_tray = |window: &mut Window, cx: &mut App| {
            window.set_window_title("Poratake tray menu");
            super::remove_popup_frame(window);
            configure_tray_menu_window(window);
            #[cfg(windows)]
            stage_tray_window(window, initial_bounds, geometry.scale_factor, cx);
            #[cfg(not(windows))]
            crate::system::window_surface::stage(window, initial_bounds, None, false);
            let owner: Rc<RefCell<Option<WeakEntity<TrayMenuWindow>>>> =
                Rc::new(RefCell::new(None));
            let dismiss: DismissHandler = {
                let owner = owner.clone();
                Rc::new(move |window, cx| {
                    let _ = owner
                        .borrow()
                        .clone()
                        .map(|owner| owner.update(cx, |this, cx| this.begin_close(window, cx)));
                })
            };
            let menu = cx.new(|cx| build_menu(entries, dismiss.clone(), max_height, cx));
            if visible {
                window.focus(&menu.read(cx).focus_handle(), cx);
            }
            let view = cx.new(|cx| {
                Self::new(
                    menu,
                    dismiss,
                    visible,
                    tray_rect,
                    #[cfg(windows)]
                    signature,
                    window,
                    cx,
                )
            });
            *owner.borrow_mut() = Some(view.downgrade());
            #[cfg(target_os = "macos")]
            if visible {
                window.activate_window();
            }
            #[cfg(windows)]
            if visible {
                window.refresh();
                window.activate_window();
            }
            view
        };
        #[cfg(target_os = "linux")]
        let (anchor, margin) = {
            let work = geometry
                .display_id
                .and_then(|id| cx.find_display(id))
                .map(|display| crate::system::work_area::work_area(display.as_ref()))
                .unwrap_or(geometry.bounds);
            let (corner, gaps) = super::window_corner_gaps(
                f32::from(geometry.bounds.origin.x),
                f32::from(geometry.bounds.origin.y),
                f32::from(geometry.bounds.size.width),
                f32::from(geometry.bounds.size.height),
                f32::from(work.origin.x),
                f32::from(work.origin.y),
                f32::from(work.size.width),
                f32::from(work.size.height),
            );
            (super::layer_anchor(corner), Some(super::layer_margin(gaps)))
        };
        #[cfg(target_os = "linux")]
        let opened = super::open_wayland_layer_or_fallback(
            cx,
            gpui::layer_shell::LayerShellOptions {
                namespace: "poratake-tray-menu".to_string(),
                layer: gpui::layer_shell::Layer::Overlay,
                anchor,
                margin,
                keyboard_interactivity: gpui::layer_shell::KeyboardInteractivity::Exclusive,
                ..Default::default()
            },
            make_options,
            build_tray,
        );
        #[cfg(not(target_os = "linux"))]
        let opened = cx
            .open_window_sync(make_options(), build_tray)
            .map(|handle| (handle, false));
        opened.ok().map(|(handle, _)| handle)
    }

    #[cfg(windows)]
    fn show(&mut self, tray_rect: Option<TrayRect>, window: &mut Window, cx: &mut Context<Self>) {
        let config = crate::state::state(cx).config.get();
        let state = TrayMenuState::from_config(&config, &crate::update::current_status(cx))
            .with_click_through_pin(crate::windows::pin::any_click_through(cx));
        let entries = crate::system::tray::entries(&state, tray_rect);
        let signature = entry_signature(&entries);
        let initial_height = self
            .cached_height(signature)
            .unwrap_or_else(|| estimated_menu_height(&entries));
        let geometry = menu_geometry(tray_rect, initial_height, cx);
        stage_tray_window(window, geometry.bounds, geometry.scale_factor, cx);
        self.menu = cx.new(|cx| build_menu(entries, self.dismiss.clone(), geometry.max_height, cx));
        self.tray_rect = tray_rect;
        self.entry_signature = signature;
        self.visibility = TrayMenuVisibility::Revealing;
        tray_menu_cache(cx).visible = true;
        self.reveal_generation = self.reveal_generation.wrapping_add(1);
        self.reveal_scheduled = false;
        self.resize_attempts = 0;
        self.pending_resize = None;
        window.focus(&self.menu.read(cx).focus_handle(), cx);
        cx.notify();
        window.refresh();
        window.activate_window();
    }

    #[cfg(windows)]
    fn cached_height(&self, signature: (usize, usize)) -> Option<f32> {
        self.measured_height
            .filter(|(saved, _)| *saved == signature)
            .map(|(_, height)| f32::from(height))
    }

    #[cfg(windows)]
    fn record_measured_height(&mut self, height: Pixels) {
        self.measured_height = Some((self.entry_signature, height));
    }

    #[cfg(windows)]
    fn schedule_reveal(view: Entity<Self>, window: &mut Window, generation: u64) {
        window.on_next_frame(move |window, cx| {
            if !view.read(cx).is_current_reveal(generation) {
                return;
            }
            configure_tray_menu_window(window);
            crate::system::window_surface::reveal(window, true);
            window.activate_window();
            let settle_view = view.clone();
            window.on_next_frame(move |window, cx| {
                let active = window.is_window_active();
                settle_view.update(cx, |this, cx| {
                    if !this.is_current_reveal(generation) {
                        return;
                    }
                    this.visibility = TrayMenuVisibility::Visible;
                    if !active {
                        this.begin_close(window, cx);
                    }
                });
            });
        });
    }

    #[cfg(windows)]
    fn is_current_reveal(&self, generation: u64) -> bool {
        reveal_is_current(self.visibility, self.reveal_generation, generation)
    }
}

fn build_menu(
    entries: Vec<MenuEntry>,
    dismiss: DismissHandler,
    max_height: Pixels,
    cx: &mut Context<MenuView>,
) -> MenuView {
    MenuView::new(entries, dismiss, cx)
        .compact(true)
        .neutral_highlight(true)
        .entrance(if cfg!(windows) {
            MenuEntrance::Instant
        } else {
            MenuEntrance::Overlay
        })
        .min_width(px(MENU_WIDTH))
        .max_height(max_height)
}

impl Render for TrayMenuWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = crate::theme::vars::active_theme(cx);
        let content = crate::ui::font::root().w_full().child(
            crate::ui::primitives::popover_surface(&theme)
                .w_full()
                .overflow_hidden()
                .child(self.menu.clone()),
        );
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let content = {
            let closing = self.visibility == TrayMenuVisibility::Closing;
            content.on_children_prepainted(move |bounds, window, _| {
                if closing {
                    return;
                }
                let height = bounds[0].size.height;
                if height_matches_viewport(height, window) {
                    return;
                }
                window.on_next_frame(move |window, _| {
                    window.resize(size(window.viewport_size().width, height));
                });
            })
        };
        #[cfg(windows)]
        let content = {
            let weak = cx.entity().downgrade();
            let generation = self.reveal_generation;
            content.on_children_prepainted(move |bounds, window, cx| {
                handle_windows_prepaint(&weak, generation, bounds[0].size.height, window, cx);
            })
        };
        let surface = crate::ui::window_root::focus_root(content, window, cx);

        #[cfg(any(windows, target_os = "macos"))]
        return surface.into_any_element();

        #[cfg(target_os = "linux")]
        match self.visibility {
            TrayMenuVisibility::Closing => {
                overlay_fade_out("tray-menu-exit", surface).into_any_element()
            }
            _ => surface.into_any_element(),
        }
    }
}

fn height_matches_viewport(height: Pixels, window: &Window) -> bool {
    ((height - window.viewport_size().height) * window.scale_factor()).abs() < px(0.01)
}

#[cfg(windows)]
fn stage_tray_window(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    scale: Option<f32>,
    cx: &mut App,
) {
    crate::system::window_surface::stage(window, bounds, scale, false);
    if crate::windows::window_hwnd(window).is_some() {
        window.bounds_changed(cx);
    }
}

#[cfg(windows)]
fn apply_tray_bounds(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    scale: Option<f32>,
    cx: &mut App,
) {
    if crate::windows::window_hwnd(window).is_some() {
        crate::system::window_surface::apply_bounds(window, bounds, scale);
        window.bounds_changed(cx);
    } else {
        window.resize(bounds.size);
    }
}

#[cfg(windows)]
fn handle_windows_prepaint(
    weak: &WeakEntity<TrayMenuWindow>,
    generation: u64,
    height: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(view) = weak.upgrade() else {
        return;
    };
    let (visibility, current_generation, reveal_scheduled, resize_attempts, signature, recorded) = {
        let this = view.read(cx);
        (
            this.visibility,
            this.reveal_generation,
            this.reveal_scheduled,
            this.resize_attempts,
            this.entry_signature,
            this.measured_height,
        )
    };
    if current_generation != generation {
        return;
    }
    let height_matches = height_matches_viewport(height, window);
    match prepaint_action(
        visibility,
        height_matches,
        reveal_scheduled,
        resize_attempts,
        height,
    ) {
        PrepaintAction::None => {}
        PrepaintAction::Resize { height } => {
            let should_schedule = view.update(cx, |this, _| {
                let was_pending = this.pending_resize.is_some();
                this.pending_resize = Some(height);
                !was_pending
            });
            if !should_schedule {
                return;
            }
            let view = view.clone();
            window.on_next_frame(move |window, cx| {
                view.update(cx, |this, cx| {
                    if this.reveal_generation != generation {
                        return;
                    }
                    let Some(target_height) = this.pending_resize.take() else {
                        return;
                    };
                    if height_matches_viewport(target_height, window) {
                        if this.visibility == TrayMenuVisibility::Revealing {
                            window.refresh();
                        }
                        return;
                    }
                    this.record_measured_height(target_height);
                    if this.visibility == TrayMenuVisibility::Revealing {
                        this.resize_attempts = this.resize_attempts.saturating_add(1);
                    }
                    let geometry = menu_geometry(this.tray_rect, f32::from(target_height), cx);
                    let mut bounds = geometry.bounds;
                    if this.visibility == TrayMenuVisibility::Hidden {
                        bounds.origin = gpui::point(px(-32000.), px(-32000.));
                    }
                    apply_tray_bounds(window, bounds, geometry.scale_factor, cx);
                    configure_tray_menu_window(window);
                    window.refresh();
                });
            });
        }
        PrepaintAction::RecordHeight { height } => {
            if recorded != Some((signature, height)) {
                view.update(cx, |this, _| {
                    if this.reveal_generation == generation {
                        this.record_measured_height(height);
                    }
                });
            }
        }
        PrepaintAction::Reveal { height } => {
            view.update(cx, |this, _| {
                this.record_measured_height(height);
                this.resize_attempts = 0;
                this.pending_resize = None;
                this.reveal_scheduled = true;
            });
            TrayMenuWindow::schedule_reveal(view, window, generation);
        }
    }
}

fn configure_tray_menu_window(window: &Window) {
    crate::system::window_surface::prepare_transparent_surface(window);
    crate::system::window_surface::set_rounded_clip(window, crate::ui::chrome::POPOVER_RADIUS);
}

fn menu_geometry(tray_rect: Option<TrayRect>, height: f32, cx: &mut App) -> MenuGeometry {
    let Some(display) = menu_display(tray_rect, cx) else {
        let window_size = size(px(MENU_WIDTH), px(height));
        return MenuGeometry {
            bounds: Bounds::centered(None, window_size, cx),
            max_height: px(height.max(768.0)),
            display_id: None,
            #[cfg(windows)]
            scale_factor: None,
        };
    };
    let max_content_height = (f32::from(display.work_area.size.height) - SCREEN_GAP * 2.0).max(0.0);
    let content_height = height.min(max_content_height);
    let window_width = MENU_WIDTH;
    let window_height = content_height;
    let window_size = size(px(window_width), px(window_height));
    let Some(rect) = display.tray_rect else {
        return MenuGeometry {
            bounds: Bounds::centered(Some(display.id), window_size, cx),
            max_height: px(max_content_height),
            display_id: Some(display.id),
            #[cfg(windows)]
            scale_factor: display.scale_factor,
        };
    };
    MenuGeometry {
        bounds: Bounds {
            origin: tray_menu_origin(display.work_area, rect, window_size),
            size: window_size,
        },
        max_height: px(max_content_height),
        display_id: Some(display.id),
        #[cfg(windows)]
        scale_factor: display.scale_factor,
    }
}

fn tray_menu_origin(
    work_area: Bounds<Pixels>,
    rect: TrayRect,
    window_size: Size<Pixels>,
) -> Point<Pixels> {
    let window_width = f32::from(window_size.width);
    let window_height = f32::from(window_size.height);
    let min_x = f32::from(work_area.left()) + SCREEN_GAP;
    let max_x = f32::from(work_area.right()) - window_width - SCREEN_GAP;
    let x = (rect.x + rect.width / 2.0 - window_width / 2.0).clamp(min_x, max_x);
    let space_above = rect.y - f32::from(work_area.top());
    let y = if space_above >= window_height + SCREEN_GAP {
        rect.y - window_height - SCREEN_GAP
    } else {
        rect.y + rect.height + SCREEN_GAP
    }
    .clamp(
        f32::from(work_area.top()) + SCREEN_GAP,
        f32::from(work_area.bottom()) - window_height - SCREEN_GAP,
    );
    gpui::point(px(x), px(y))
}

#[cfg(windows)]
pub(crate) fn menu_display(tray_rect: Option<TrayRect>, cx: &mut App) -> Option<MenuDisplay> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

    let displays = cx.displays();
    let Some(rect) = tray_rect else {
        let display = displays.first()?;
        return Some(MenuDisplay {
            work_area: crate::system::work_area::work_area(display.as_ref()),
            tray_rect: None,
            id: display.id(),
            #[cfg(windows)]
            scale_factor: None,
        });
    };
    let point = POINT {
        x: (rect.x + rect.width / 2.0).round() as i32,
        y: (rect.y + rect.height / 2.0).round() as i32,
    };
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return None;
    }
    let physical_width = (info.rcMonitor.right - info.rcMonitor.left) as f32;
    let physical_height = (info.rcMonitor.bottom - info.rcMonitor.top) as f32;
    if physical_width <= 0.0 || physical_height <= 0.0 {
        return None;
    }
    let mut dpi_x = 0;
    let mut dpi_y = 0;
    unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.ok()?;
    if dpi_x == 0 || dpi_y == 0 {
        return None;
    }
    let expected_x = info.rcMonitor.left as f32 * 96.0 / dpi_x as f32;
    let expected_y = info.rcMonitor.top as f32 * 96.0 / dpi_y as f32;
    let expected_width = physical_width * 96.0 / dpi_x as f32;
    let expected_height = physical_height * 96.0 / dpi_y as f32;
    let display = displays.iter().find(|display| {
        let bounds = display.bounds();
        (f32::from(bounds.origin.x) - expected_x).abs() < 0.5
            && (f32::from(bounds.origin.y) - expected_y).abs() < 0.5
            && (f32::from(bounds.size.width) - expected_width).abs() < 0.5
            && (f32::from(bounds.size.height) - expected_height).abs() < 0.5
    })?;
    let logical_bounds = display.bounds();
    let scale_x = f32::from(logical_bounds.size.width) / physical_width;
    let scale_y = f32::from(logical_bounds.size.height) / physical_height;
    let to_logical_x = |value: f32| {
        f32::from(logical_bounds.origin.x) + (value - info.rcMonitor.left as f32) * scale_x
    };
    let to_logical_y = |value: f32| {
        f32::from(logical_bounds.origin.y) + (value - info.rcMonitor.top as f32) * scale_y
    };
    let tray_rect = physical_to_logical_rect(
        rect,
        info.rcMonitor.left as f32,
        info.rcMonitor.top as f32,
        f32::from(logical_bounds.origin.x),
        f32::from(logical_bounds.origin.y),
        scale_x,
        scale_y,
    );
    Some(MenuDisplay {
        work_area: Bounds {
            origin: gpui::point(
                px(to_logical_x(info.rcWork.left as f32)),
                px(to_logical_y(info.rcWork.top as f32)),
            ),
            size: size(
                px((info.rcWork.right - info.rcWork.left) as f32 * scale_x),
                px((info.rcWork.bottom - info.rcWork.top) as f32 * scale_y),
            ),
        },
        tray_rect: Some(tray_rect),
        id: display.id(),
        #[cfg(windows)]
        scale_factor: Some(dpi_x as f32 / 96.0),
    })
}

#[cfg(not(windows))]
pub(crate) fn menu_display(tray_rect: Option<TrayRect>, cx: &mut App) -> Option<MenuDisplay> {
    let displays = cx.displays();
    let display = tray_rect
        .and_then(|rect| {
            let x = rect.x + rect.width / 2.0;
            let y = rect.y + rect.height / 2.0;
            displays.iter().find(|display| {
                let bounds = crate::system::work_area::display_bounds(display.as_ref());
                x >= f32::from(bounds.left())
                    && x < f32::from(bounds.right())
                    && y >= f32::from(bounds.top())
                    && y < f32::from(bounds.bottom())
            })
        })
        .or_else(|| displays.first())?;
    Some(MenuDisplay {
        work_area: crate::system::work_area::work_area(display.as_ref()),
        tray_rect,
        id: display.id(),
    })
}

fn estimated_menu_height(entries: &[MenuEntry]) -> f32 {
    entries
        .iter()
        .map(|entry| match entry {
            MenuEntry::Separator => SEPARATOR_HEIGHT,
            MenuEntry::Item(_) => ITEM_HEIGHT,
        })
        .sum::<f32>()
        + MENU_PADDING
}

#[cfg(any(windows, test))]
fn physical_to_logical_rect(
    rect: TrayRect,
    physical_x: f32,
    physical_y: f32,
    logical_x: f32,
    logical_y: f32,
    scale_x: f32,
    scale_y: f32,
) -> TrayRect {
    TrayRect {
        x: logical_x + (rect.x - physical_x) * scale_x,
        y: logical_y + (rect.y - physical_y) * scale_y,
        width: rect.width * scale_x,
        height: rect.height * scale_y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shown_menu_enters_closing_state() {
        let mut visibility = TrayMenuVisibility::Visible;
        let started = visibility.begin_close();
        assert_eq!((started, visibility), (true, TrayMenuVisibility::Closing));
    }

    #[test]
    fn hidden_menu_ignores_duplicate_close() {
        let mut visibility = TrayMenuVisibility::Hidden;
        let started = visibility.begin_close();
        assert_eq!((started, visibility), (false, TrayMenuVisibility::Hidden));
    }

    #[test]
    fn stale_reveal_generation_is_rejected() {
        assert!(!reveal_is_current(TrayMenuVisibility::Revealing, 2, 1));
        assert!(!reveal_is_current(TrayMenuVisibility::Hidden, 2, 2));
        assert!(reveal_is_current(TrayMenuVisibility::Revealing, 2, 2));
    }

    #[test]
    fn estimated_menu_height_counts_items_and_separators() {
        let entries = vec![
            MenuEntry::Item(crate::ui::menu::MenuItem::new("One")),
            MenuEntry::Separator,
            MenuEntry::Item(crate::ui::menu::MenuItem::new("Two")),
        ];
        assert_eq!(estimated_menu_height(&entries), 65.0);
        assert_eq!(entry_signature(&entries), (2, 1));
    }

    #[test]
    fn prepaint_waits_for_measured_height_before_revealing() {
        let measured = px(564.0);
        assert_eq!(
            prepaint_action(TrayMenuVisibility::Revealing, false, false, 0, measured),
            PrepaintAction::Resize { height: measured }
        );
        assert_eq!(
            prepaint_action(TrayMenuVisibility::Revealing, true, false, 1, measured),
            PrepaintAction::Reveal { height: measured }
        );
        assert_eq!(
            prepaint_action(TrayMenuVisibility::Revealing, true, true, 1, measured),
            PrepaintAction::None
        );
        assert_eq!(
            prepaint_action(
                TrayMenuVisibility::Revealing,
                false,
                false,
                MAX_LAYOUT_RESIZE_ATTEMPTS,
                measured,
            ),
            PrepaintAction::Reveal { height: measured }
        );
        assert_eq!(
            prepaint_action(TrayMenuVisibility::Hidden, true, false, 0, measured),
            PrepaintAction::RecordHeight { height: measured }
        );
        assert_eq!(
            prepaint_action(TrayMenuVisibility::Hidden, false, false, 0, measured),
            PrepaintAction::Resize { height: measured }
        );
        assert_eq!(
            prepaint_action(
                TrayMenuVisibility::Hidden,
                false,
                false,
                MAX_LAYOUT_RESIZE_ATTEMPTS,
                measured,
            ),
            PrepaintAction::Resize { height: measured }
        );
        assert_eq!(
            prepaint_action(TrayMenuVisibility::Visible, true, true, 0, measured),
            PrepaintAction::None
        );
    }

    #[test]
    fn measured_height_keeps_the_tray_menu_anchored_to_the_taskbar() {
        let work_area = Bounds {
            origin: gpui::point(px(0.), px(0.)),
            size: size(px(3440.), px(1392.)),
        };
        let tray = TrayRect {
            x: 3000.,
            y: 1404.,
            width: 24.,
            height: 24.,
        };
        let estimated = tray_menu_origin(work_area, tray, size(px(MENU_WIDTH), px(632.)));
        let measured = tray_menu_origin(work_area, tray, size(px(MENU_WIDTH), px(564.)));
        assert_eq!(estimated.x, px(2860.));
        assert_eq!(measured.x, estimated.x);
        assert_eq!(estimated.y, px(752.));
        assert_eq!(measured.y, px(820.));
        assert_eq!(estimated.y + px(632.), work_area.bottom() - px(SCREEN_GAP));
        assert_eq!(measured.y + px(564.), work_area.bottom() - px(SCREEN_GAP));
    }

    #[test]
    fn tray_menu_stays_within_the_work_area_at_top_and_side_edges() {
        let work_area = Bounds {
            origin: gpui::point(px(-1920.), px(48.)),
            size: size(px(1920.), px(1032.)),
        };
        let tray = TrayRect {
            x: -1910.,
            y: 8.,
            width: 24.,
            height: 24.,
        };
        let origin = tray_menu_origin(work_area, tray, size(px(MENU_WIDTH), px(564.)));
        assert_eq!(origin.x, work_area.left() + px(SCREEN_GAP));
        assert_eq!(origin.y, work_area.top() + px(SCREEN_GAP));
    }

    #[herogpui::test]
    fn tray_window_fits_the_painted_menu_at_each_scale(cx: &mut gpui::TestAppContext) {
        let scratch = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            crate::config::store::ConfigStore::load_at(scratch.path().join("config.json")).unwrap(),
        );
        store.update(|config| config.appearance.mode = "dark".into());
        cx.update(|cx| crate::state::set_test_state(cx, store));
        cx.update(|cx| herogpui::theme::set_reduce_motion(true, cx));
        let handle = cx.update(|cx| TrayMenuWindow::open(None, false, cx).unwrap());
        let handle: gpui::AnyWindowHandle = handle.into();
        for scale in [1., 1.25, 1.5, 2.] {
            handle
                .update(cx, |_, window, _| window.set_scale_factor(scale))
                .unwrap();
            for _ in 0..4 {
                handle
                    .update(cx, |_, window, cx| {
                        window.simulate_next_frame(cx);
                        window.bounds_changed(cx);
                        window.set_scale_factor(scale);
                        window.refresh();
                        window.draw(cx).clear(cx);
                    })
                    .unwrap();
                cx.run_until_parked();
            }
            handle.update(cx, |_, window, _| {
                let panel = window.painted_quads().into_iter().filter(|quad| {
                    (quad.bounds.size.width.0 / scale - MENU_WIDTH).abs() < 0.01
                }).max_by(|left, right| left.bounds.size.height.partial_cmp(&right.bounds.size.height).unwrap()).unwrap();
                let reserved = f32::from(window.viewport_size().height) * scale;
                assert!((reserved - panel.bounds.size.height.0).abs() < 0.01,
                    "tray window reserved {reserved}px but its menu paints {:?} at scale {scale}", panel.bounds.size.height);
            }).unwrap();
        }
    }

    #[cfg(windows)]
    #[herogpui::test]
    fn prewarmed_tray_menu_reuses_measured_geometry_at_each_scale(cx: &mut gpui::TestAppContext) {
        let scratch = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            crate::config::store::ConfigStore::load_at(scratch.path().join("config.json")).unwrap(),
        );
        store.update(|config| config.appearance.mode = "dark".into());
        cx.update(|cx| crate::state::set_test_state(cx, store));

        for scale in [1., 1.25, 1.5, 2.] {
            cx.update(TrayMenuWindow::prewarm);
            let handle = cx
                .update(|cx| tray_menu_cache(cx).handle)
                .expect("the tray menu must be prewarmed");
            let window: gpui::AnyWindowHandle = handle.into();
            handle
                .update(cx, |_, window, _| window.set_scale_factor(scale))
                .unwrap();

            for reopen in 0..2 {
                cx.update(|cx| TrayMenuWindow::toggle(None, cx));
                for _ in 0..8 {
                    window
                        .update(cx, |_, window, cx| {
                            window.simulate_next_frame(cx);
                            window.bounds_changed(cx);
                            window.set_scale_factor(scale);
                            window.refresh();
                            window.draw(cx).clear(cx);
                        })
                        .unwrap();
                    cx.run_until_parked();
                }

                window
                    .update(cx, |_, window, _| {
                        let viewport = window.viewport_size();
                        let bounds = window.bounds();
                        let quads = window.painted_quads();
                        let panel = quads
                            .iter()
                            .filter(|quad| {
                                (quad.bounds.size.width.0 / scale - MENU_WIDTH).abs() < 0.01
                            })
                            .max_by(|left, right| {
                                left.bounds
                                    .size
                                    .height
                                    .partial_cmp(&right.bounds.size.height)
                                    .unwrap()
                            })
                            .unwrap_or_else(|| {
                                panic!(
                                    "prewarmed tray panel missing at scale {scale} on reopen {reopen}: viewport={viewport:?}, bounds={bounds:?}, painted quads={:?}",
                                    quads.iter().map(|quad| quad.bounds).collect::<Vec<_>>()
                                )
                            });
                        assert!(
                            (f32::from(viewport.width) * scale - panel.bounds.size.width.0).abs()
                                < 0.01
                                && (f32::from(viewport.height) * scale
                                    - panel.bounds.size.height.0)
                                    .abs()
                                    < 0.01,
                            "prewarmed tray viewport differs from its painted menu at scale {scale} on reopen {reopen}: viewport={viewport:?}, panel={:?}",
                            panel.bounds
                        );
                        assert!(
                            (f32::from(bounds.size.width) * scale - panel.bounds.size.width.0)
                                .abs()
                                < 0.01
                                && (f32::from(bounds.size.height) * scale
                                    - panel.bounds.size.height.0)
                                    .abs()
                                    < 0.01,
                            "prewarmed tray bounds differ from its painted menu at scale {scale} on reopen {reopen}: bounds={bounds:?}, panel={:?}",
                            panel.bounds
                        );
                    })
                    .unwrap();
                assert!(handle
                    .update(cx, |this, _, _| this.visibility.is_shown())
                    .unwrap());
                cx.update(|cx| TrayMenuWindow::toggle(None, cx));
                assert!(!handle
                    .update(cx, |this, _, _| this.visibility.is_shown())
                    .unwrap());
            }

            window
                .update(cx, |_, window, _| window.remove_window())
                .unwrap();
            cx.run_until_parked();
        }
    }

    #[cfg(windows)]
    #[herogpui::test]
    fn windows_tray_menu_defers_reveal_until_height_matches(cx: &mut gpui::TestAppContext) {
        let scratch = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            crate::config::store::ConfigStore::load_at(scratch.path().join("config.json")).unwrap(),
        );
        store.update(|config| config.appearance.mode = "dark".into());
        cx.update(|cx| crate::state::set_test_state(cx, store));

        cx.update(TrayMenuWindow::prewarm);
        let handle = cx
            .update(|cx| tray_menu_cache(cx).handle)
            .expect("the tray menu must be prewarmed");
        let window: gpui::AnyWindowHandle = handle.into();
        window
            .update(cx, |_, window, cx| {
                window.resize(size(px(MENU_WIDTH), px(720.0)));
                window.bounds_changed(cx);
            })
            .unwrap();

        cx.update(|cx| TrayMenuWindow::toggle(None, cx));
        window
            .update(cx, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .unwrap();
        cx.run_until_parked();

        assert!(handle
            .update(cx, |this, _, _| {
                this.visibility == TrayMenuVisibility::Revealing
                    && !this.reveal_scheduled
                    && this.pending_resize.is_some()
            })
            .unwrap());

        for _ in 0..4 {
            window
                .update(cx, |_, window, cx| {
                    window.simulate_next_frame(cx);
                    window.bounds_changed(cx);
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
            cx.run_until_parked();
        }

        handle
            .update(cx, |this, window, _| {
                assert_eq!(this.visibility, TrayMenuVisibility::Visible);
                assert!(this.reveal_scheduled);
                let cached = this
                    .cached_height(this.entry_signature)
                    .expect("measured height must be cached");
                assert!((cached - f32::from(window.viewport_size().height)).abs() < 0.01);
            })
            .unwrap();

        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
    }

    fn open_settled_tray_menu(
        cx: &mut gpui::TestAppContext,
    ) -> (
        tempfile::TempDir,
        WindowHandle<TrayMenuWindow>,
        gpui::AnyWindowHandle,
    ) {
        let scratch = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            crate::config::store::ConfigStore::load_at(scratch.path().join("config.json")).unwrap(),
        );
        store.update(|config| config.appearance.mode = "dark".into());
        cx.update(|cx| crate::state::set_test_state(cx, store));

        let handle = cx.update(|cx| TrayMenuWindow::open(None, true, cx).unwrap());
        let window: gpui::AnyWindowHandle = handle.into();
        window
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
        for _ in 0..8 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(150));
            window
                .update(cx, |_, window, cx| {
                    window.simulate_next_frame(cx);
                    window.bounds_changed(cx);
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
            cx.run_until_parked();
        }
        (scratch, handle, window)
    }

    #[herogpui::test]
    fn hovering_a_tray_menu_item_paints_the_hover_background(cx: &mut gpui::TestAppContext) {
        use herogpui::test::TestWindowExt;

        let (_scratch, _handle, window) = open_settled_tray_menu(cx);

        let hover_bg = cx.update(|cx| crate::theme::vars::active_theme(cx).row_hover);
        let has_hover_quad = |cx: &mut gpui::TestAppContext| {
            window
                .update(cx, |_, window, _| {
                    window.painted_quads().into_iter().any(|quad| {
                        let Some(color) = quad.background.as_solid() else {
                            return false;
                        };
                        (color.h - hover_bg.h).abs() < 0.01
                            && (color.s - hover_bg.s).abs() < 0.01
                            && (color.l - hover_bg.l).abs() < 0.01
                            && (color.a - hover_bg.a).abs() < 0.01
                            && quad.bounds.size.width.0 > 100.0
                            && quad.bounds.size.height.0 > 10.0
                    })
                })
                .unwrap()
        };

        assert!(
            !has_hover_quad(cx),
            "no row should be hovered before mouse movement"
        );

        let mut visual = gpui::VisualTestContext::from_window(window, cx);
        visual.simulate_mouse_move(
            gpui::point(px(MENU_WIDTH / 2.0), px(MENU_PADDING + ITEM_HEIGHT / 2.0)),
            None,
            gpui::Modifiers::none(),
        );
        visual.settle();
        drop(visual);
        assert!(
            has_hover_quad(cx),
            "hovering a tray menu row must paint its hover background"
        );

        let mut visual = gpui::VisualTestContext::from_window(window, cx);
        visual.simulate_mouse_move(
            gpui::point(px(-10.0), px(-10.0)),
            None,
            gpui::Modifiers::none(),
        );
        visual.settle();
        drop(visual);
        assert!(
            !has_hover_quad(cx),
            "moving the pointer off the menu must clear hover"
        );

        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
    }

    #[herogpui::test]
    fn deactivating_a_visible_tray_menu_closes_it(cx: &mut gpui::TestAppContext) {
        *CLOSED_ON_DEACTIVATION.lock() = None;
        let (_scratch, handle, window) = open_settled_tray_menu(cx);
        assert_eq!(
            handle.update(cx, |this, _, _| this.visibility).unwrap(),
            TrayMenuVisibility::Visible
        );

        #[cfg(target_os = "macos")]
        cx.update(|cx| registry::remember(RegistryKind::TrayMenu, window, cx));
        let other = cx.add_window(|window, _| {
            window.activate_window();
            gpui::Empty
        });
        cx.run_until_parked();

        #[cfg(not(target_os = "macos"))]
        assert!(
            !handle
                .update(cx, |this, _, _| this.visibility.is_shown())
                .unwrap(),
            "deactivating the tray menu must close it"
        );
        #[cfg(target_os = "macos")]
        {
            assert!(
                handle
                    .update(cx, |this, _, _| this.visibility
                        == TrayMenuVisibility::Closing
                        && this.exit_flag.get())
                    .unwrap(),
                "deactivating the tray menu must begin its exit transition"
            );
            assert!(
                cx.update(|cx| cx.windows().contains(&window)),
                "the menu must stay mounted while its exit transition paints"
            );
            window
                .update(cx, |_, window, cx| {
                    window.simulate_next_frame(cx);
                })
                .unwrap();
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(OVERLAY_EXIT_MS + 1));
            cx.run_until_parked();
            assert!(
                !cx.update(|cx| cx.windows().contains(&window)),
                "the completed tray exit must remove the window"
            );
            assert!(
                cx.update(|cx| registry::handle(RegistryKind::TrayMenu, cx))
                    .is_none(),
                "the completed tray exit must forget the window"
            );
        }

        #[cfg(not(target_os = "macos"))]
        let _ = window.update(cx, |_, window, _| window.remove_window());
        let _ = other.update(cx, |_, window, _| window.remove_window());
        cx.run_until_parked();
        *CLOSED_ON_DEACTIVATION.lock() = None;
    }

    #[test]
    fn physical_tray_rect_scales_into_the_target_display() {
        let logical = physical_to_logical_rect(
            TrayRect {
                x: 2850.0,
                y: 1416.0,
                width: 24.0,
                height: 24.0,
            },
            1920.0,
            0.0,
            1280.0,
            0.0,
            2.0 / 3.0,
            2.0 / 3.0,
        );
        assert_eq!(logical.x, 1900.0);
        assert_eq!(logical.y, 944.0);
        assert_eq!(logical.width, 16.0);
        assert_eq!(logical.height, 16.0);
    }
}
