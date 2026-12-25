#[cfg(windows)]
use super::platform::{
    hide_overlay_without_shrinking, order_overlay_below_recording_control, set_overlay_hole,
};
use super::platform::{overlay_options, set_overlay_topmost};
#[cfg(any(windows, target_os = "macos"))]
use super::session::PooledOverlay;
use super::session::TrackedOverlay;
use super::*;

pub(super) fn track_overlay(
    handle: AnyWindowHandle,
    display_id: DisplayId,
    generation: u64,
    focus: bool,
    cx: &mut App,
) {
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (display_id, focus);
    session(cx).handles.push(TrackedOverlay {
        handle,
        #[cfg(any(windows, target_os = "macos"))]
        display_id: Some(display_id),
        generation,
        #[cfg(any(windows, target_os = "macos"))]
        focus,
    });
}

#[cfg(any(windows, target_os = "macos"))]
pub(super) fn take_pooled_overlay(
    display_id: DisplayId,
    cx: &mut App,
) -> Option<gpui::WindowHandle<AreaOverlay>> {
    let pooled = &mut session(cx).pooled;
    let index = pooled
        .iter()
        .position(|overlay| overlay.display_id == display_id)?;
    Some(pooled.swap_remove(index).handle)
}

pub(super) fn prepare_overlay_window(window: &mut Window, display_bounds: Bounds<Pixels>) {
    window.set_window_title("Poratake capture overlay");
    crate::windows::remove_popup_frame(window);
    #[cfg(all(target_os = "macos", not(test)))]
    crate::system::window_visibility::disable_macos_transitions(window);
    #[cfg(all(windows, not(test)))]
    if let Some(hwnd) = crate::windows::window_hwnd(window) {
        crate::system::window_composition::configure_transparent_surface(hwnd);
        crate::system::window_composition::apply_window_bounds(
            hwnd,
            display_bounds,
            window.scale_factor(),
        );
    }
    #[cfg(any(not(windows), test))]
    let _ = (window, display_bounds);
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn sync_overlay_viewport(
    display_bounds: &mut Bounds<Pixels>,
    scale: &mut f32,
    viewport: gpui::Size<Pixels>,
    window_scale: f32,
) -> bool {
    if f32::from(viewport.width) <= 0.0 || f32::from(viewport.height) <= 0.0 {
        return false;
    }
    let size = gpui::size(viewport.width, viewport.height);
    if display_bounds.size == size && *scale == window_scale {
        return false;
    }
    let origin = display_bounds.origin;
    *display_bounds = Bounds::new(origin, size);
    *scale = window_scale;
    true
}

#[cfg(all(target_os = "linux", not(test)))]
pub(super) fn sync_wayland_overlay_viewport(
    overlay: &mut AreaOverlay,
    window: &Window,
    cx: &mut Context<AreaOverlay>,
) {
    if crate::system::linux_session::current()
        != crate::system::linux_session::LinuxSession::Wayland
    {
        return;
    }
    if sync_overlay_viewport(
        &mut overlay.display_bounds,
        &mut overlay.scale,
        window.viewport_size(),
        window.scale_factor(),
    ) {
        cx.notify();
    }
}

pub(super) fn reveal_overlay_window(window: &Window, launch: OverlayLaunch, active: bool) -> bool {
    if !active || launch.deferred_show {
        return false;
    }
    #[cfg(target_os = "macos")]
    crate::system::window_visibility::show_overlay(window, launch.focus);
    set_overlay_topmost(window);
    true
}

pub(super) fn open_overlay_window(
    display_id: DisplayId,
    display_bounds: Bounds<Pixels>,
    launch: OverlayLaunch,
    build: impl FnOnce(f32, gpui::FocusHandle) -> AreaOverlay,
    after_new: impl FnOnce(&mut AreaOverlay, &mut Context<AreaOverlay>),
    active: bool,
    error: &'static str,
    cx: &mut App,
) -> Option<gpui::WindowHandle<AreaOverlay>> {
    #[cfg(any(windows, target_os = "macos"))]
    if active {
        if let Some(handle) = take_pooled_overlay(display_id, cx) {
            let updated = handle.update(cx, |overlay, window, cx| {
                crate::system::click_through::disable(window);
                #[cfg(windows)]
                {
                    if launch.deferred_show {
                        hide_overlay_without_shrinking(window);
                    }
                    prepare_overlay_window(window, display_bounds);
                    window.bounds_changed(cx);
                    if !launch.deferred_show {
                        set_overlay_hole(window, None);
                    }
                }
                #[cfg(target_os = "macos")]
                {
                    prepare_overlay_window(window, display_bounds);
                    #[cfg(not(test))]
                    if crate::windows::set_macos_window_bounds(window, display_bounds) {
                        window.bounds_changed(cx);
                    } else {
                        #[cfg(feature = "parity")]
                        if std::env::var_os(crate::ui::parity::daemon_fixture::PROCESS_ENV)
                            .is_some()
                        {
                            let scale = window.scale_factor();
                            window.resize(display_bounds.size);
                            window.bounds_changed(cx);
                            window.set_scale_factor(scale);
                        }
                    }
                }
                let scale = window.scale_factor();
                let focus_handle = overlay.focus_handle.clone();
                let window_list_generation = overlay.window_list_generation.wrapping_add(1);
                let color_frame_generation = overlay.color_frame_generation.wrapping_add(1);
                let park_generation = overlay.park_generation.wrapping_add(1);
                #[cfg(windows)]
                let surface_state = overlay.surface_state;
                let mut replacement = build(scale, focus_handle);
                replacement.display_id = Some(u64::from(display_id) as u32);
                replacement.window_list_generation = window_list_generation;
                replacement.color_frame_generation = color_frame_generation;
                replacement.park_generation = park_generation;
                #[cfg(windows)]
                {
                    replacement.surface_state = surface_state;
                }
                *overlay = replacement;
                #[cfg(all(target_os = "macos", not(test)))]
                {
                    let position = window.mouse_position();
                    overlay.pointer_inside =
                        Bounds::new(gpui::point(px(0.), px(0.)), window.viewport_size())
                            .contains(&position);
                    if overlay.pointer_inside {
                        overlay.pointer = Some(position);
                        overlay.hovered_window = overlay.window_at(position);
                    }
                }
                after_new(overlay, cx);
                cx.notify();
                window.refresh();
                #[cfg(windows)]
                overlay.reveal_for_session(window, launch, cx);
                #[cfg(target_os = "macos")]
                if !launch.deferred_show {
                    crate::system::window_visibility::show_overlay(window, launch.focus);
                }
                window.focus(&overlay.focus_handle, cx);
            });
            if let Err(failure) = updated {
                eprintln!("[overlay] failed to reuse {error}: {failure}");
                return None;
            }
            track_overlay(
                handle.into(),
                display_id,
                launch.generation,
                launch.focus,
                cx,
            );
            return Some(handle);
        }
    }

    #[cfg(target_os = "linux")]
    let wayland_bounds = if active
        && crate::system::linux_session::current()
            == crate::system::linux_session::LinuxSession::Wayland
    {
        crate::system::wayland_output::single_output_bounds()
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    let wayland_layer = wayland_bounds.is_some();
    #[cfg(target_os = "linux")]
    let seeded_bounds = wayland_bounds.unwrap_or(display_bounds);
    #[cfg(not(target_os = "linux"))]
    let seeded_bounds = display_bounds;
    let initial_bounds = if active {
        seeded_bounds
    } else {
        Bounds::new(display_bounds.origin, gpui::size(px(1.0), px(1.0)))
    };
    #[cfg(target_os = "macos")]
    let show_immediately = false;
    #[cfg(not(target_os = "macos"))]
    let show_immediately = active && !launch.deferred_show;
    let make_options =
        || overlay_options(initial_bounds, display_id, launch.focus, show_immediately);
    let build_overlay = |window: &mut Window, cx: &mut App| {
        prepare_overlay_window(window, initial_bounds);
        let scale = window.scale_factor();
        let focus_handle = cx.focus_handle();
        let view = cx.new(|_| {
            let mut view = build(scale, focus_handle);
            view.display_id = Some(u64::from(display_id) as u32);
            #[cfg(target_os = "linux")]
            if wayland_layer {
                view.display_bounds = seeded_bounds;
            }
            #[cfg(any(windows, target_os = "macos"))]
            {
                view.parked = !active;
            }
            view
        });
        view.update(cx, |overlay, cx| {
            #[cfg(all(target_os = "linux", not(test)))]
            {
                sync_wayland_overlay_viewport(overlay, window, cx);
                cx.observe_window_bounds(window, |overlay, window, cx| {
                    sync_wayland_overlay_viewport(overlay, window, cx);
                })
                .detach();
            }
            cx.observe_window_activation(window, |overlay, window, _| {
                let active = window.is_window_active();
                if !active {
                    overlay.menu_activation_key = None;
                    overlay.menu_return_focus = false;
                }
                #[cfg(all(windows, not(test)))]
                if active && !overlay.parked {
                    prepare_overlay_window(window, overlay.display_bounds);
                    order_overlay_below_recording_control(window);
                }
            })
            .detach();
            after_new(overlay, cx);
        });
        let shown = reveal_overlay_window(window, launch, active);
        #[cfg(target_os = "macos")]
        let _ = shown;
        #[cfg(windows)]
        if shown {
            view.update(cx, |overlay, _| {
                overlay.surface_state = PooledSurfaceState::Live;
            });
        }
        #[cfg(not(target_os = "macos"))]
        if launch.focus && shown {
            window.activate_window();
        }
        let focus = view.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        view
    };
    #[cfg(target_os = "linux")]
    let opened = if wayland_layer {
        crate::windows::open_wayland_layer_or_fallback(
            cx,
            gpui::layer_shell::LayerShellOptions {
                namespace: "poratake-overlay".to_string(),
                layer: gpui::layer_shell::Layer::Overlay,
                anchor: gpui::layer_shell::Anchor::TOP
                    | gpui::layer_shell::Anchor::BOTTOM
                    | gpui::layer_shell::Anchor::LEFT
                    | gpui::layer_shell::Anchor::RIGHT,
                exclusive_zone: Some(px(-1.0)),
                keyboard_interactivity: if launch.focus {
                    gpui::layer_shell::KeyboardInteractivity::Exclusive
                } else {
                    gpui::layer_shell::KeyboardInteractivity::OnDemand
                },
                ..Default::default()
            },
            make_options,
            build_overlay,
        )
    } else {
        cx.open_window_sync(make_options(), build_overlay)
            .map(|handle| (handle, false))
    };
    #[cfg(not(target_os = "linux"))]
    let opened = cx
        .open_window_sync(make_options(), build_overlay)
        .map(|handle| (handle, false));
    match opened {
        Ok((handle, layer_shell)) => {
            let _ = layer_shell;
            #[cfg(all(target_os = "macos", not(test)))]
            let positioned = handle
                .update(cx, |overlay, window, cx| {
                    crate::windows::remove_popup_frame(window);
                    if crate::windows::set_macos_window_bounds(window, initial_bounds) {
                        window.bounds_changed(cx);
                        if active {
                            let position = window.mouse_position();
                            overlay.pointer_inside =
                                Bounds::new(gpui::point(px(0.), px(0.)), window.viewport_size())
                                    .contains(&position);
                            if overlay.pointer_inside {
                                overlay.pointer = Some(position);
                                overlay.hovered_window = overlay.window_at(position);
                            }
                            cx.notify();
                        }
                        return true;
                    }
                    #[cfg(feature = "parity")]
                    if std::env::var_os(crate::ui::parity::daemon_fixture::PROCESS_ENV).is_some() {
                        let scale = window.scale_factor();
                        window.resize(initial_bounds.size);
                        window.bounds_changed(cx);
                        window.set_scale_factor(scale);
                        return true;
                    }
                    false
                })
                .unwrap_or(false);
            #[cfg(all(target_os = "macos", not(test)))]
            if !positioned {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
                eprintln!("[overlay] failed to position {error}");
                return None;
            }
            if active {
                track_overlay(
                    handle.into(),
                    display_id,
                    launch.generation,
                    launch.focus,
                    cx,
                );
            }
            Some(handle)
        }
        Err(failure) => {
            eprintln!("[overlay] failed to open {error}: {failure}");
            None
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub fn prewarm(cx: &mut App) {
    if has_active_or_pending(cx) {
        return;
    }
    let Some(service) = crate::state::try_state(cx) else {
        return;
    };
    for display in cx.displays() {
        let display_id = display.id();
        if session(cx)
            .pooled
            .iter()
            .any(|entry| entry.display_id == display_id)
        {
            continue;
        }
        let display_bounds = crate::system::work_area::display_bounds(display.as_ref());
        let Some(handle) = open_overlay_window(
            display_id,
            display_bounds,
            OverlayLaunch {
                focus: false,
                deferred_show: true,
                generation: 0,
            },
            {
                let service = service.clone();
                move |scale, focus_handle| {
                    AreaOverlay::with_focus(
                        display_bounds,
                        scale,
                        service,
                        crate::capture::intent::CaptureIntent::Screenshot,
                        focus_handle,
                    )
                }
            },
            |_, _| {},
            false,
            "the prewarmed area overlay",
            cx,
        ) else {
            continue;
        };
        session(cx)
            .pooled
            .push(PooledOverlay { handle, display_id });
    }
}

pub(super) fn begin_recording(
    cx: &mut App,
    target: crate::video::recorder::RecordingTarget,
    rect: ScreenRect,
    display_id: Option<u32>,
    window_id: Option<i64>,
    target_name: Option<String>,
    preference_scope: crate::windows::recording_control::PreferenceScope,
) {
    crate::windows::recording_control::RecordingControl::open(
        cx,
        target,
        rect,
        display_id,
        window_id,
        target_name,
        preference_scope,
    );
}

pub(super) fn begin_recording_after_icon_restore(
    cx: &mut Context<AreaOverlay>,
    all_in_one: bool,
    target: crate::video::recorder::RecordingTarget,
    rect: ScreenRect,
    display_id: Option<u32>,
    window_id: Option<i64>,
    target_name: Option<String>,
    preference_scope: crate::windows::recording_control::PreferenceScope,
    after_open: impl FnOnce(&mut App) + 'static,
) {
    if !all_in_one {
        begin_recording(
            cx,
            target,
            rect,
            display_id,
            window_id,
            target_name,
            preference_scope,
        );
        after_open(cx);
        return;
    }
    let owner = revision(cx);
    let selected_overlay = cx.entity().downgrade();
    let restore_area = matches!(&target, crate::video::recorder::RecordingTarget::Area);
    App::defer(cx, move |cx| {
        if revision(cx) != owner || crate::capture::desktop_icons::is_shutting_down() {
            return;
        }
        for tracked in session(cx).handles.clone() {
            let Some(handle) = tracked.handle.downcast::<AreaOverlay>() else {
                continue;
            };
            let _ = handle.update(cx, |overlay, window, cx| {
                if overlay.intent != crate::capture::intent::CaptureIntent::Recording
                    || overlay.all_in_one.is_none()
                {
                    return;
                }
                overlay.all_in_one = None;
                overlay.handed_off = true;
                overlay.interaction = None;
                overlay.pointer = None;
                crate::system::click_through::enable(window);
                cx.notify();
            });
        }
        let restore_selected_area = move |cx: &mut App| {
            let mut restored = false;
            for tracked in session(cx).handles.clone() {
                let Some(handle) = tracked.handle.downcast::<AreaOverlay>() else {
                    continue;
                };
                let matches = restore_area
                    && selected_overlay
                        .upgrade()
                        .is_some_and(|entity| handle.entity(cx).ok() == Some(entity));
                let _ = handle.update(cx, |overlay, window, cx| {
                    if matches {
                        overlay.handed_off = false;
                        crate::system::click_through::disable(window);
                        restored = true;
                        cx.notify();
                    }
                    #[cfg(windows)]
                    order_overlay_below_recording_control(window);
                });
            }
            if restore_area && !restored {
                let _ = selected_overlay.update(cx, |overlay, cx| {
                    overlay.handed_off = false;
                    cx.notify();
                });
            }
        };
        let Some(hide) = take_capture_hide(cx) else {
            begin_recording(
                cx,
                target,
                rect,
                display_id,
                window_id,
                target_name,
                preference_scope,
            );
            after_open(cx);
            restore_selected_area(cx);
            return;
        };
        let transition = crate::capture::desktop_icons::track_transition();
        cx.spawn(async move |cx| {
            let worker_transition = transition.clone();
            let restored = smol::unblock(move || {
                let restored = crate::capture::desktop_icons::restore_after_capture_hide(hide);
                drop(worker_transition);
                restored
            })
            .await;
            cx.update(|cx| {
                if revision(cx) != owner || crate::capture::desktop_icons::is_shutting_down() {
                    return;
                }
                if !restored {
                    close_all(cx);
                    crate::windows::toast::Toast::show(
                        cx,
                        "Recording failed",
                        "Could not restore desktop icons",
                    );
                    return;
                }
                begin_recording(
                    cx,
                    target,
                    rect,
                    display_id,
                    window_id,
                    target_name,
                    preference_scope,
                );
                after_open(cx);
                restore_selected_area(cx);
            });
            drop(transition);
        })
        .detach();
    });
}
