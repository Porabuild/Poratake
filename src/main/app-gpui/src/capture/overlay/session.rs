#[cfg(not(target_os = "macos"))]
use super::platform::local_recording_rect;
#[cfg(target_os = "macos")]
use super::platform::park_macos_overlay;
use super::platform::set_overlay_hole;
#[cfg(any(windows, target_os = "macos"))]
use super::platform::set_overlay_topmost;
#[cfg(windows)]
use super::platform::{
    cloak_for_park, order_overlay_below_recording_control, park_overlay, schedule_park_hide,
};
#[cfg(all(target_os = "macos", feature = "parity", not(test)))]
use super::window::track_overlay;
use super::*;

#[derive(Default)]
pub(super) struct OverlaySession {
    pub(super) handles: Vec<TrackedOverlay>,
    #[cfg(target_os = "macos")]
    pub(super) scroll_selectors: std::collections::HashMap<u64, Vec<TrackedOverlay>>,
    pub(super) capture_hide: Option<std::sync::Arc<crate::capture::desktop_icons::CaptureHide>>,
    pub(super) revision: u64,
    pub(super) pending_freeze: Option<u64>,
    pub(super) timer_cancel: Option<smol::channel::Sender<bool>>,
    #[cfg(target_os = "macos")]
    pub(super) timer_release_owner: Option<u64>,
    #[cfg(any(windows, target_os = "macos"))]
    pub(super) pooled: Vec<PooledOverlay>,
    pub(super) outlined_window_id: Option<i64>,
    #[cfg(target_os = "macos")]
    pub(super) native_recording_overlay_requested: bool,
    #[cfg(target_os = "macos")]
    pub(super) pending_recording_preparation: Option<smol::channel::Receiver<()>>,
}

#[derive(Clone)]
pub(super) struct TrackedOverlay {
    pub(super) handle: AnyWindowHandle,
    #[cfg(any(windows, target_os = "macos"))]
    pub(super) display_id: Option<DisplayId>,
    pub(super) generation: u64,
    #[cfg(any(windows, target_os = "macos"))]
    pub(super) focus: bool,
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PooledSurfaceState {
    Clean,
    Dirty,
    AwaitingFirstPaint,
    Live,
}

#[cfg(any(windows, target_os = "macos"))]
pub(super) struct PooledOverlay {
    pub(super) handle: gpui::WindowHandle<AreaOverlay>,
    pub(super) display_id: DisplayId,
}

impl Global for OverlaySession {}

pub(super) fn session(cx: &mut App) -> &mut OverlaySession {
    cx.default_global::<OverlaySession>()
}

pub(crate) fn revision(cx: &mut App) -> u64 {
    session(cx).revision
}

pub(crate) fn set_pending_freeze(generation: u64, cx: &mut App) {
    if generation == 0 {
        return;
    }
    let pending = session(cx).pending_freeze;
    session(cx).pending_freeze =
        Some(pending.map_or(generation, |pending| pending.max(generation)));
}

pub(crate) fn finish_pending_freeze_release(generation: u64, released: bool, cx: &mut App) {
    if generation != 0 && released && session(cx).pending_freeze == Some(generation) {
        session(cx).pending_freeze = None;
        crate::system::memory::schedule_idle_reclaim(cx);
    }
}

pub(crate) fn retry_pending_freeze_release(generation: u64, cx: &mut App) {
    if generation == 0 || session(cx).pending_freeze != Some(generation) {
        return;
    }
    let service = crate::state::state(cx);
    cx.spawn(async move |cx| {
        let released = cx
            .background_executor()
            .spawn(async move { service.release_screen(generation) })
            .await;
        cx.update(|cx| {
            if session(cx).pending_freeze != Some(generation) {
                return;
            }
            if released {
                finish_pending_freeze_release(generation, true, cx);
                return;
            }
            crate::windows::toast::Toast::show(
                cx,
                "Screen still frozen",
                "The frozen screen could not be released. The next capture will retry before opening.",
            );
        });
    })
    .detach();
}

pub(crate) fn clear_pending_freeze(generation: u64, owner: u64, cx: &mut App) {
    if session(cx).revision == owner && session(cx).pending_freeze == Some(generation) {
        session(cx).pending_freeze = None;
        crate::system::memory::schedule_idle_reclaim(cx);
    }
}

pub(crate) fn watch_timer(
    revision: u64,
    cancel: smol::channel::Sender<bool>,
    cx: &mut App,
) -> bool {
    if session(cx).revision != revision {
        return false;
    }
    session(cx).timer_cancel = Some(cancel);
    true
}

pub(crate) fn close_timer(revision: u64, cx: &mut App) -> bool {
    if session(cx).revision != revision {
        return false;
    }
    session(cx).timer_cancel = None;
    close_all(cx);
    true
}

pub(crate) fn set_capture_hide(
    hide: Option<std::sync::Arc<crate::capture::desktop_icons::CaptureHide>>,
    cx: &mut App,
) {
    session(cx).capture_hide = hide;
}

pub(super) fn take_capture_hide(
    cx: &mut App,
) -> Option<std::sync::Arc<crate::capture::desktop_icons::CaptureHide>> {
    session(cx).capture_hide.take()
}

pub(crate) fn capture_hide(
    cx: &mut App,
) -> Option<std::sync::Weak<crate::capture::desktop_icons::CaptureHide>> {
    session(cx)
        .capture_hide
        .as_ref()
        .map(std::sync::Arc::downgrade)
}

pub(crate) fn release_capture_hide(
    expected: Option<std::sync::Weak<crate::capture::desktop_icons::CaptureHide>>,
    cx: &mut App,
) {
    let Some(expected) = expected else { return };
    if session(cx)
        .capture_hide
        .as_ref()
        .is_some_and(|current| expected.ptr_eq(&std::sync::Arc::downgrade(current)))
    {
        let hide = session(cx).capture_hide.take();
        crate::capture::desktop_icons::release_for_capture(hide, cx);
    }
}

pub(crate) fn is_active(cx: &App) -> bool {
    cx.try_global::<OverlaySession>()
        .is_some_and(|session| !session.handles.is_empty())
}

#[cfg(any(all(test, windows), feature = "parity"))]
pub(crate) fn parity_is_active(cx: &mut App) -> bool {
    is_active(cx)
}

#[cfg(any(all(test, windows), feature = "parity"))]
pub(crate) fn parity_active_overlay(cx: &mut App) -> Option<AnyWindowHandle> {
    session(cx).handles.first().map(|overlay| overlay.handle)
}

#[cfg(all(target_os = "macos", feature = "parity", not(test)))]
pub(crate) fn parity_has_pending_freeze(cx: &mut App) -> bool {
    session(cx).pending_freeze.is_some()
}

#[cfg(feature = "parity")]
pub(crate) fn parity_selection(cx: &mut App) -> Option<selection::Rect> {
    let handle = parity_active_overlay(cx)?.downcast::<AreaOverlay>()?;
    handle.update(cx, |overlay, _, _| overlay.rect).ok()?
}

#[cfg(all(windows, feature = "parity"))]
pub(crate) fn parity_active_overlays(cx: &mut App) -> Vec<AnyWindowHandle> {
    session(cx)
        .handles
        .iter()
        .map(|overlay| overlay.handle)
        .collect()
}

#[cfg(any(all(test, windows), feature = "parity"))]
pub(crate) fn active_intents_for_test(cx: &mut App) -> Vec<crate::capture::intent::CaptureIntent> {
    session(cx)
        .handles
        .clone()
        .into_iter()
        .filter_map(|tracked| {
            tracked
                .handle
                .downcast::<AreaOverlay>()?
                .update(cx, |overlay, _, _| overlay.intent)
                .ok()
        })
        .collect()
}

pub fn close_all(cx: &mut App) {
    if let Some(generation) = remove_all(cx, true) {
        if generation != 0 {
            set_pending_freeze(generation, cx);
        }
        release_frozen_screen(generation, cx);
    }
}

pub(crate) fn frozen_selection_generation(cx: &mut App) -> u64 {
    session(cx)
        .handles
        .iter()
        .map(|tracked| tracked.generation)
        .max()
        .unwrap_or(0)
}

pub(crate) fn mark_frozen_selection_released(generation: u64, cx: &mut App) {
    for tracked in &mut session(cx).handles {
        if tracked.generation <= generation {
            tracked.generation = 0;
        }
    }
    finish_pending_freeze_release(generation, true, cx);
}

pub fn release_frozen_screen_in_place(cx: &mut App) -> bool {
    let generation = frozen_selection_generation(cx);
    if !crate::state::state(cx).release_screen(generation) {
        return false;
    }
    mark_frozen_selection_released(generation, cx);
    true
}

#[cfg(not(target_os = "macos"))]
pub fn begin_recording_handoff(rect: ScreenRect, cx: &mut App) {
    if session(cx).outlined_window_id.is_some() {
        return;
    }
    #[cfg(all(windows, not(test)))]
    crate::windows::recording_control::ensure_toolbar_on_top();
    let handles = session(cx).handles.clone();
    for tracked in handles {
        let Some(handle) = tracked.handle.downcast::<AreaOverlay>() else {
            continue;
        };
        let _ = handle.update(cx, |overlay, window, cx| {
            if overlay.intent != crate::capture::intent::CaptureIntent::Recording {
                return;
            }
            overlay.rect = local_recording_rect(rect, overlay.display_bounds, overlay.scale);
            overlay.handed_off = true;
            overlay.interaction = None;
            overlay.pointer = None;
            set_overlay_hole(window, overlay.rect);
            crate::system::click_through::enable(window);
            #[cfg(windows)]
            order_overlay_below_recording_control(window);
            cx.notify();
        });
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn prepare_recording_overlay(cx: &mut App) -> Option<smol::channel::Sender<()>> {
    let session = session(cx);
    if session.outlined_window_id.is_some() {
        return None;
    }
    session.native_recording_overlay_requested = true;
    Some(begin_recording_preparation(cx))
}

#[cfg(target_os = "macos")]
pub(crate) fn begin_recording_preparation(cx: &mut App) -> smol::channel::Sender<()> {
    let (finished, pending) = smol::channel::bounded(1);
    session(cx).pending_recording_preparation = Some(pending);
    finished
}

#[cfg(target_os = "macos")]
pub(crate) fn pending_recording_preparation(cx: &App) -> Option<smol::channel::Receiver<()>> {
    cx.try_global::<OverlaySession>()?
        .pending_recording_preparation
        .clone()
}

#[cfg(target_os = "macos")]
pub(crate) fn finish_recording_preparation(cx: &mut App) {
    session(cx).pending_recording_preparation = None;
}

#[cfg(target_os = "macos")]
pub(crate) fn recording_overlay_needs_hide(cx: &mut App) -> bool {
    session(cx).native_recording_overlay_requested
}

pub(crate) fn clear_recording_handoff(cx: &mut App) {
    session(cx).outlined_window_id = None;
    close_all(cx);
}

#[cfg(target_os = "macos")]
pub(crate) fn mark_recording_overlay_hidden(cx: &mut App) {
    session(cx).native_recording_overlay_requested = false;
}

pub fn end_recording_handoff(cx: &mut App) {
    #[cfg(all(not(target_os = "macos"), not(test)))]
    {
        let daemon = crate::state::state(cx).daemon;
        let _ = daemon.recording_overlay().hide();
    }
    clear_recording_handoff(cx);
    #[cfg(target_os = "macos")]
    crate::intents::hide_recording_outline(None, cx);
}

#[cfg(not(target_os = "macos"))]
pub fn rollback_recording_handoff(cx: &mut App) {
    if session(cx).outlined_window_id.is_some() {
        return;
    }
    let handles = session(cx).handles.clone();
    for tracked in handles {
        let Some(handle) = tracked.handle.downcast::<AreaOverlay>() else {
            continue;
        };
        let _ = handle.update(cx, |overlay, window, cx| {
            if overlay.intent != crate::capture::intent::CaptureIntent::Recording
                || !overlay.handed_off
            {
                return;
            }
            overlay.handed_off = false;
            crate::system::click_through::disable(window);
            set_overlay_hole(window, None);
            #[cfg(windows)]
            order_overlay_below_recording_control(window);
            cx.notify();
        });
    }
}

#[cfg(target_os = "macos")]
pub fn rollback_recording_handoff(cx: &mut App) {
    if session(cx).outlined_window_id.is_none() {
        end_recording_handoff(cx);
    }
}

pub(crate) fn show_window_recording_outline(window_id: i64, cx: &mut App) -> bool {
    if session(cx).outlined_window_id == Some(window_id) {
        return true;
    }

    #[cfg(target_os = "macos")]
    {
        if pending_recording_preparation(cx).is_some()
            || crate::intents::recording_cleanup_is_pending(cx)
        {
            return false;
        }
        session(cx).native_recording_overlay_requested = true;
    }
    #[cfg(test)]
    {
        session(cx).outlined_window_id = Some(window_id);
        true
    }
    #[cfg(not(test))]
    {
        let service = crate::state::state(cx);
        let appearance = service.config.get().appearance;
        let preset = crate::theme::presets::get_theme_preset(&appearance.theme);
        let color = match crate::theme::vars::active_mode(cx) {
            crate::theme::presets::ThemeMode::Light => preset.light.accent,
            _ => preset.dark.accent,
        };
        let request = RecordingOverlayShowWindowRequest {
            window_id,
            color: Some(color.to_string()),
            below_window_id: recording_control_window_id(cx),
        };
        #[cfg(target_os = "macos")]
        {
            let owner = revision(cx);
            let finished = begin_recording_preparation(cx);
            cx.spawn(async move |cx| {
                let visible = smol::unblock(move || service.daemon.recording_overlay().show_window(request))
                    .await
                    .unwrap_or(false);
                cx.update(|cx| {
                    finish_recording_preparation(cx);
                    if revision(cx) != owner {
                        crate::intents::hide_recording_outline(None, cx);
                    } else if visible {
                        session(cx).outlined_window_id = Some(window_id);
                    } else {
                        eprintln!("[recording-overlay] failed to outline window {window_id}");
                    }
                    crate::windows::recording_control::RecordingControl::refresh_after_outline_cleanup(cx);
                });
                drop(finished);
            })
            .detach();
            true
        }
        #[cfg(not(target_os = "macos"))]
        {
            let visible = service
                .daemon
                .recording_overlay()
                .show_window(request)
                .unwrap_or(false);
            if visible {
                session(cx).outlined_window_id = Some(window_id);
            }
            visible
        }
    }
}

#[cfg(all(windows, not(test)))]
pub(super) fn recording_control_window_id(cx: &mut App) -> Option<i64> {
    if let Some(hwnd) = crate::windows::recording_control::toolbar_hwnd() {
        return Some(hwnd.0 as isize as i64);
    }
    for window_handle in cx.windows() {
        let Some(handle) =
            window_handle.downcast::<crate::windows::recording_control::RecordingControl>()
        else {
            continue;
        };
        let window_id = handle
            .update(cx, |_, window, _| {
                crate::windows::window_hwnd(window).map(|hwnd| hwnd.0 as isize as i64)
            })
            .ok()
            .flatten();
        if window_id.is_some() {
            return window_id;
        }
    }
    None
}

#[cfg(all(not(windows), not(test)))]
pub(super) fn recording_control_window_id(_cx: &mut App) -> Option<i64> {
    None
}

pub fn replace_all(cx: &mut App) -> Option<u64> {
    remove_all(cx, false)
}

pub(super) fn remove_all(cx: &mut App, deferred: bool) -> Option<u64> {
    let (handles, generation) = take_all(cx);
    if deferred {
        App::defer(cx, move |cx| dispose_overlays(handles, cx));
    } else {
        dispose_overlays(handles, cx);
    }
    generation
}

pub(super) fn take_all(cx: &mut App) -> (Vec<TrackedOverlay>, Option<u64>) {
    session(cx).revision = session(cx).revision.wrapping_add(1);
    #[cfg(target_os = "macos")]
    {
        session(cx).timer_release_owner = None;
    }
    if let Some(cancel) = session(cx).timer_cancel.take() {
        let _ = cancel.try_send(false);
    }
    let handles = std::mem::take(&mut session(cx).handles);
    let hide = take_capture_hide(cx);
    crate::capture::desktop_icons::release_for_capture(hide, cx);
    let pending = session(cx).pending_freeze;
    let generation = handles
        .iter()
        .map(|tracked| tracked.generation)
        .chain(pending)
        .max();
    if let Some(generation) = generation {
        set_pending_freeze(generation, cx);
    }
    (handles, generation)
}

pub(super) fn dispose_overlays(handles: Vec<TrackedOverlay>, cx: &mut App) {
    #[cfg(any(windows, target_os = "macos"))]
    let mut parked = false;
    for tracked in handles {
        #[cfg(windows)]
        if let (Some(display_id), Some(handle)) =
            (tracked.display_id, tracked.handle.downcast::<AreaOverlay>())
        {
            if !session(cx)
                .pooled
                .iter()
                .any(|entry| entry.display_id == display_id)
                && handle
                    .update(cx, |overlay, window, cx| {
                        let needs_clear = overlay.surface_state != PooledSurfaceState::Clean;
                        overlay.reset_for_park(window, cx);
                        cx.notify();
                        if !needs_clear {
                            park_overlay(window);
                            return;
                        }
                        overlay.surface_state = PooledSurfaceState::Dirty;
                        window.refresh();
                        if cloak_for_park(window) {
                            schedule_park_hide(
                                cx.entity().downgrade(),
                                overlay.park_generation,
                                window,
                            );
                        } else {
                            park_overlay(window);
                        }
                    })
                    .is_ok()
            {
                session(cx)
                    .pooled
                    .push(PooledOverlay { handle, display_id });
                parked = true;
                continue;
            }
        }
        #[cfg(target_os = "macos")]
        if let (Some(display_id), Some(handle)) =
            (tracked.display_id, tracked.handle.downcast::<AreaOverlay>())
        {
            if !session(cx)
                .pooled
                .iter()
                .any(|entry| entry.display_id == display_id)
                && handle
                    .update(cx, |overlay, window, cx| {
                        let origin = overlay.display_bounds.origin;
                        overlay.reset_for_park(window, cx);
                        cx.notify();
                        park_macos_overlay(window, origin, cx);
                    })
                    .is_ok()
            {
                session(cx)
                    .pooled
                    .push(PooledOverlay { handle, display_id });
                parked = true;
                continue;
            }
        }
        let _ = tracked.handle.update(cx, |_, window, _| {
            #[cfg(target_os = "macos")]
            crate::system::window_visibility::hide(window);
            window.remove_window();
        });
    }
    #[cfg(any(windows, target_os = "macos"))]
    if parked {
        crate::system::memory::schedule_idle_reclaim(cx);
    }
}

pub(crate) fn has_active_or_pending(cx: &App) -> bool {
    cx.try_global::<OverlaySession>()
        .is_some_and(|session| !session.handles.is_empty() || session.pending_freeze.is_some())
}

pub(crate) fn pooled_count(cx: &App) -> usize {
    #[cfg(any(windows, target_os = "macos"))]
    {
        let windows = cx.windows();
        cx.try_global::<OverlaySession>().map_or(0, |session| {
            session
                .pooled
                .iter()
                .filter(|entry| windows.contains(&entry.handle.into()))
                .count()
        })
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = cx;
        0
    }
}

#[cfg_attr(
    not(any(all(target_os = "macos", not(test)), all(windows, test))),
    expect(
        dead_code,
        reason = "idle reclaim calls it on macOS; Windows exercises it only in tests"
    )
)]
pub(crate) fn evict_pooled(cx: &mut App) {
    #[cfg(any(windows, target_os = "macos"))]
    {
        if cx.try_global::<OverlaySession>().is_none() {
            return;
        }
        let pooled = std::mem::take(&mut cx.global_mut::<OverlaySession>().pooled);
        for entry in pooled {
            let _ = entry
                .handle
                .update(cx, |_, window, _| window.remove_window());
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = cx;
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub fn raise_all(generation: u64, cx: &mut App) {
    let handles = session(cx).handles.clone();
    for tracked in handles {
        if tracked.generation != generation {
            continue;
        }
        #[cfg(windows)]
        {
            if let Some(handle) = tracked.handle.downcast::<AreaOverlay>() {
                let _ = handle.update(cx, |overlay, window, cx| {
                    overlay.raise_for_session(window, tracked.focus, cx);
                });
                continue;
            }
            let _ = tracked.handle.update(cx, |_, window, _| {
                set_overlay_topmost(window);
                if tracked.focus {
                    window.activate_window();
                }
            });
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(handle) = tracked.handle.downcast::<AreaOverlay>() {
                let _ = handle.update(cx, |overlay, window, cx| {
                    if overlay.parked {
                        return;
                    }
                    crate::system::window_visibility::show_overlay(window, tracked.focus);
                    let position = window.mouse_position();
                    overlay.pointer_inside =
                        Bounds::new(gpui::point(px(0.), px(0.)), window.viewport_size())
                            .contains(&position);
                    if overlay.pointer_inside {
                        overlay.pointer = Some(position);
                        overlay.hovered_window = overlay.window_at(position);
                    }
                    cx.notify();
                });
                continue;
            }
            let _ = tracked.handle.update(cx, |_, window, _| {
                crate::system::window_visibility::show_overlay(window, tracked.focus);
            });
        }
    }
}

/// Drops the daemon's frozen snapshot. Cheap and idempotent when the screen was
/// never frozen, which is why the callers do not track whether it was.
pub(crate) fn release_frozen_screen(generation: u64, cx: &mut App) {
    if generation == 0 {
        return;
    }
    let service = crate::state::state(cx);
    cx.spawn(async move |cx| {
        let released = cx
            .background_executor()
            .spawn(async move { service.release_screen(generation) })
            .await;
        cx.update(|cx| finish_pending_freeze_release(generation, released, cx));
    })
    .detach();
}

pub(crate) fn dismiss(window: &mut Window, cx: &mut App) {
    if let Some(generation) = conceal_for_capture(window, cx) {
        if generation != 0 {
            set_pending_freeze(generation, cx);
        }
        release_frozen_screen(generation, cx);
    }
}

pub(super) fn conceal_for_capture(window: &mut Window, cx: &mut App) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        crate::system::window_visibility::hide(window);
        let current = window.window_handle();
        let others: Vec<_> = session(cx)
            .handles
            .iter()
            .map(|tracked| tracked.handle)
            .filter(|handle| *handle != current)
            .collect();
        for handle in others {
            let _ = handle.update(cx, |_, window, _| {
                crate::system::window_visibility::hide(window);
            });
        }
    }
    let generation = remove_all(cx, true);
    if !cfg!(any(windows, target_os = "macos")) || generation.is_none() {
        window.remove_window();
    }
    generation
}

#[cfg(target_os = "macos")]
pub(super) fn conceal_for_scroll(window: &mut Window, owner: u64, cx: &mut App) -> Option<u64> {
    let (mut handles, generation) = take_all(cx);
    let current = window.window_handle();
    if !handles.iter().any(|tracked| tracked.handle == current) {
        handles.push(TrackedOverlay {
            handle: current,
            display_id: window.display(cx).map(|display| display.id()),
            generation: 0,
            focus: false,
        });
    }
    let park = |window: &mut Window, cx: &mut App| {
        park_macos_overlay(
            window,
            crate::windows::desktop_window_bounds(window).origin,
            cx,
        );
    };
    park(window, cx);
    for tracked in &handles {
        if tracked.handle != current {
            let _ = tracked.handle.update(cx, |_, window, cx| park(window, cx));
        }
    }
    session(cx).scroll_selectors.insert(owner, handles);
    generation
}

pub(crate) fn release_scroll_selectors(owner: Option<u64>, cx: &mut App) {
    #[cfg(target_os = "macos")]
    if let Some(handles) = owner.and_then(|owner| session(cx).scroll_selectors.remove(&owner)) {
        for tracked in handles {
            let _ = tracked.handle.update(cx, |_, window, _| {
                crate::system::window_visibility::hide(window);
                window.remove_window();
            });
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (owner, cx);
}

#[cfg(all(target_os = "macos", feature = "parity"))]
pub(crate) fn retained_scroll_selector_count(cx: &mut App) -> usize {
    session(cx).scroll_selectors.values().map(Vec::len).sum()
}

pub(super) fn conceal_for_intent(
    window: &mut Window,
    intent: crate::capture::intent::CaptureIntent,
    owner: Option<u64>,
    cx: &mut App,
) -> Option<u64> {
    #[cfg(target_os = "macos")]
    if intent == crate::capture::intent::CaptureIntent::ScrollCapture {
        return conceal_for_scroll(window, owner.expect("scroll selector owner"), cx);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (intent, owner);
    conceal_for_capture(window, cx)
}

pub(super) fn selection_owner(
    intent: crate::capture::intent::CaptureIntent,
    cx: &mut App,
) -> Option<u64> {
    (intent == crate::capture::intent::CaptureIntent::Timer
        || (cfg!(target_os = "macos")
            && intent == crate::capture::intent::CaptureIntent::ScrollCapture))
        .then(|| revision(cx))
}

#[cfg(all(target_os = "macos", feature = "parity", not(test)))]
pub(crate) fn native_scroll_selector_probe(cx: &mut App) {
    use cocoa::base::{id, BOOL, YES};
    use cocoa::foundation::NSPoint;
    use gpui::AppContext;
    use objc::{msg_send, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    struct Probe;
    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    let display_id = cx.primary_display().expect("primary display").id();
    let open = |cx: &mut App| {
        let bounds = Bounds::new(
            gpui::point(px(100.), px(100.)),
            gpui::size(px(32.), px(32.)),
        );
        let options = crate::windows::popup_window_options(
            bounds,
            crate::windows::PopupWindowConfig {
                show: false,
                focus: false,
                ..Default::default()
            },
        );
        let handle = cx
            .open_window_sync(options, |_, cx| cx.new(|_| Probe))
            .unwrap();
        track_overlay(handle.into(), display_id, 0, false, cx);
        handle
    };
    let first = open(cx);
    let owner = revision(cx);
    let first_id = first
        .update(cx, |_, window, _| {
            crate::windows::macos_window_id(window).unwrap()
        })
        .unwrap();
    first
        .update(cx, |_, window, cx| {
            let RawWindowHandle::AppKit(handle) =
                HasWindowHandle::window_handle(window).unwrap().as_raw()
            else {
                panic!("expected AppKit handle");
            };
            let view = handle.ns_view.as_ptr() as id;
            let native: id = unsafe { msg_send![view, window] };
            unsafe {
                let _: () = msg_send![native, setFrameOrigin: NSPoint::new(-50000., -50000.)];
                let _: () = msg_send![native, orderFrontRegardless];
            }
            let visible_before: BOOL = unsafe { msg_send![native, isVisible] };
            let key: BOOL = unsafe { msg_send![native, isKeyWindow] };
            assert_eq!(visible_before, YES);
            assert_ne!(key, YES);
            conceal_for_scroll(window, owner, cx);
            assert_eq!(
                crate::windows::desktop_window_bounds(window).size,
                gpui::size(px(1.), px(1.))
            );
            assert_eq!(crate::windows::macos_window_id(window), Some(first_id));
            let visible: BOOL = unsafe { msg_send![native, isVisible] };
            assert_ne!(visible, YES);
        })
        .unwrap();
    crate::windows::scroll_capture::native_window_probe(cx, Some(first_id));
    assert_eq!(
        first
            .update(cx, |_, window, _| crate::windows::macos_window_id(window))
            .unwrap(),
        Some(first_id)
    );
    let second = open(cx);
    let second_id = second
        .update(cx, |_, window, _| {
            crate::windows::macos_window_id(window).unwrap()
        })
        .unwrap();
    assert_ne!(first_id, second_id);
    release_scroll_selectors(Some(owner), cx);
    assert!(!session(cx).scroll_selectors.contains_key(&owner));
    assert_eq!(
        second
            .update(cx, |_, window, _| crate::windows::macos_window_id(window))
            .unwrap(),
        Some(second_id)
    );
    remove_all(cx, false);
    println!("scroll selector lease: off-screen ordered window hidden without changing ID; releasing lease leaves newer selector intact");
}
