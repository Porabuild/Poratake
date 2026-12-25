use gpui::{prelude::*, px, size, App, Bounds, WindowBackgroundAppearance};
use herogpui::gpui;

use crate::capture::intent::CaptureIntent;
use crate::product;
use crate::system::capabilities::{is_supported, Feature};
use crate::system::desktop;
use crate::system::native::TrayRect;
use crate::system::tray::Intent;
use crate::windows::history::HistoryWindow;
use crate::windows::registry::{self, WindowKind};
use crate::windows::settings::registry::Category;
use crate::windows::settings::SettingsWindow;
use crate::windows::video_editor::VideoEditorWindow;

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];
const VIDEO_EXTENSIONS: &[&str] = &["poratake", "mp4", "mov", "webm"];

#[derive(Default)]
struct TrayFilePickerState {
    open: bool,
}

impl gpui::Global for TrayFilePickerState {}

#[derive(Default)]
struct TrayHidePrompt(bool);

impl gpui::Global for TrayHidePrompt {}

pub fn dispatch(intent: Intent, tray_rect: Option<TrayRect>, cx: &mut App) {
    if !intent.is_supported() {
        crate::windows::toast::Toast::show(
            cx,
            "Not available",
            "This action is not supported in the current desktop session",
        );
        return;
    }
    #[cfg(target_os = "macos")]
    {
        if intent.starts_capture() {
            crate::windows::tray_menu::dismiss_open_for_capture(cx);
        }
        if switch_pre_recording_capture(intent, cx) {
            return;
        }
    }
    match intent {
        Intent::AllInOne => {
            if is_supported(Feature::AllInOne) {
                crate::capture::start_all_in_one(cx);
            }
        }
        Intent::CaptureArea => crate::capture::start_area_capture(cx),
        Intent::CaptureScreen => crate::capture::start_screen_capture(cx),
        Intent::CaptureWindow => {
            if is_supported(Feature::ScreenshotWindow) {
                crate::capture::start_window_capture(cx);
            }
        }
        Intent::CaptureText => start_selection(CaptureIntent::Ocr, Feature::Ocr, cx),
        Intent::ScanQrCode => start_selection(CaptureIntent::QrCode, Feature::QrCode, cx),
        Intent::TimerCapture => {
            if !crate::capture::timer::is_active() {
                start_selection(CaptureIntent::Timer, Feature::TimerCapture, cx);
            }
        }
        Intent::ScrollCapture => {
            if crate::capture::scroll::is_active() {
                return;
            }
            start_selection(CaptureIntent::ScrollCapture, Feature::ScrollCapture, cx)
        }
        Intent::History => HistoryWindow::toggle(tray_rect, cx),
        Intent::OpenSettings => open_settings(Category::General, cx),
        Intent::OpenAbout => open_settings(Category::About, cx),
        Intent::OpenInEditor => open_picked_image(cx),
        Intent::OpenClipboardInEditor => crate::editor::open_clipboard(cx),
        Intent::Pin => pin_picked_image(cx),
        Intent::UnlockAllPins => crate::windows::pin::PinWindow::unlock_all(cx),
        Intent::OpenInVideoEditor => open_picked_video(cx),
        Intent::OpenIssues => desktop::open_url(product::ISSUES_URL),
        Intent::HideTrayIcon => hide_tray_icon(cx),
        Intent::RecordScreen => start_recording(Recording::Screen, cx),
        Intent::RecordArea => start_recording(Recording::Area, cx),
        Intent::RecordWindow => start_recording(Recording::Window, cx),
        Intent::ToggleInstantReplay => crate::video::instant_replay::toggle(cx),
        Intent::SaveInstantReplay => crate::video::instant_replay::save_clip(cx),
        Intent::StopRecording => stop_recording_from_tray(cx),
        Intent::ToggleDesktopIcons => toggle_desktop_icons(cx),
        Intent::Quit => quit(cx),
    }
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct RecordingCaptureSwitch {
    cleaning_up: bool,
    camera_hide: Option<smol::Task<anyhow::Result<()>>>,
    next: Option<Intent>,
}

#[cfg(target_os = "macos")]
impl gpui::Global for RecordingCaptureSwitch {}

#[cfg(target_os = "macos")]
fn switch_pre_recording_capture(intent: Intent, cx: &mut App) -> bool {
    use crate::capture::overlay;
    use crate::windows::recording_control::{set_pre_recording_escape, RecordingControl};

    if !intent.starts_capture() {
        return false;
    }
    let switch = cx.default_global::<RecordingCaptureSwitch>();
    if switch.cleaning_up {
        switch.next = Some(intent);
        set_pre_recording_escape(true, cx);
        return true;
    }
    if crate::video::recorder::is_recording() {
        return false;
    }
    let dismissed = RecordingControl::dismiss_pre_recording(true, cx);
    if dismissed {
        overlay::clear_recording_handoff(cx);
    }
    let waiting = hide_recording_outline(Some(intent), cx);
    if dismissed && !waiting {
        set_pre_recording_escape(false, cx);
    }
    waiting
}

#[cfg(target_os = "macos")]
pub(crate) fn recording_cleanup_is_pending(cx: &App) -> bool {
    cx.try_global::<RecordingCaptureSwitch>()
        .is_some_and(|switch| switch.cleaning_up)
}

#[cfg(target_os = "macos")]
pub(crate) fn begin_recording_camera_hide(
    cx: &mut App,
) -> smol::channel::Receiver<Result<(), String>> {
    let daemon = crate::state::state(cx).daemon;
    let wait = daemon.camera_preview().begin_hide();
    let (reply, response) = smol::channel::bounded(1);
    let hide = smol::spawn(async move {
        let result = match wait {
            Ok(wait) => smol::unblock(wait).await,
            Err(error) => Err(error),
        };
        let _ = reply.try_send(result.as_ref().map(|_| ()).map_err(ToString::to_string));
        result
    });
    cx.default_global::<RecordingCaptureSwitch>().camera_hide = Some(hide);
    response
}

#[cfg(target_os = "macos")]
pub(crate) fn recording_camera_hide_queued(cx: &App) -> bool {
    cx.try_global::<RecordingCaptureSwitch>()
        .is_some_and(|switch| switch.camera_hide.is_some())
}

#[cfg(target_os = "macos")]
pub(crate) fn forget_recording_camera_hide(cx: &mut App) {
    cx.default_global::<RecordingCaptureSwitch>().camera_hide = None;
}

#[cfg(target_os = "macos")]
pub(crate) fn hide_recording_outline(next: Option<Intent>, cx: &mut App) -> bool {
    use crate::capture::overlay;
    use crate::windows::recording_control::{set_pre_recording_escape, RecordingControl};

    let switch = cx.default_global::<RecordingCaptureSwitch>();
    if switch.cleaning_up {
        return true;
    }
    let camera_hide = switch.camera_hide.take();
    let hide_outline = overlay::recording_overlay_needs_hide(cx);
    if !hide_outline && camera_hide.is_none() {
        return false;
    }
    let daemon = crate::state::state(cx).daemon;
    if hide_outline && !daemon.is_running() {
        overlay::mark_recording_overlay_hidden(cx);
    }
    let hide_outline = hide_outline && daemon.is_running();
    if !hide_outline && camera_hide.is_none() {
        return false;
    }
    let switch = cx.global_mut::<RecordingCaptureSwitch>();
    switch.cleaning_up = true;
    switch.next = next;
    set_pre_recording_escape(next.is_some(), cx);
    let preparing = overlay::pending_recording_preparation(cx);
    cx.spawn(async move |cx| {
        let outline = if hide_outline {
            if let Some(preparing) = preparing {
                let _ = preparing.recv().await;
            }
            smol::unblock(move || daemon.recording_overlay().hide()).await
        } else {
            Ok(())
        };
        let camera = match camera_hide {
            Some(camera) => camera.await,
            None => Ok(()),
        };
        cx.update(|cx| {
            let switch = cx.global_mut::<RecordingCaptureSwitch>();
            switch.cleaning_up = false;
            let next = switch.next.take();
            let pre_recording = RecordingControl::refresh_after_outline_cleanup(cx);
            set_pre_recording_escape(pre_recording, cx);
            if hide_outline && outline.is_ok() {
                overlay::mark_recording_overlay_hidden(cx);
            }
            let result = outline
                .map_err(|error| format!("Could not close the recording outline: {error}"))
                .and(
                    camera.map_err(|error| format!("Could not close the camera preview: {error}")),
                );
            match (result, next) {
                (Ok(()), Some(intent)) => dispatch(intent, None, cx),
                (Err(error), Some(_)) => {
                    crate::windows::toast::Toast::show(cx, "Capture failed", error)
                }
                (Err(error), None) => eprintln!("[recorder] {error}"),
                (Ok(()), None) => {}
            }
        });
    })
    .detach();
    true
}

#[cfg(target_os = "macos")]
pub(crate) fn cancel_recording_capture_switch(cx: &mut App) -> bool {
    let cancelled = cx
        .default_global::<RecordingCaptureSwitch>()
        .next
        .take()
        .is_some();
    if cancelled {
        crate::windows::recording_control::set_pre_recording_escape(false, cx);
    }
    cancelled
}

use crate::video::recorder::RecordingTarget as Recording;

fn start_recording(target: Recording, cx: &mut App) {
    if !is_supported(Feature::Recording) || crate::video::recorder::is_recording() {
        return;
    }
    match target {
        Recording::Screen => crate::capture::start_screen_recording(cx),
        Recording::Area => crate::capture::start_area_selection(CaptureIntent::Recording, cx),
        Recording::Window => crate::capture::start_window_recording(cx),
    }
}

fn stop_recording_from_tray(cx: &mut App) {
    if !crate::video::recorder::is_recording() {
        return;
    }
    if let Some(handle) = registry::handle(WindowKind::RecordingControl, cx) {
        if let Some(control) =
            handle.downcast::<crate::windows::recording_control::RecordingControl>()
        {
            let _ = control.update(cx, |view, window, cx| view.finish(false, window, cx));
        }
    }
}

fn start_selection(intent: CaptureIntent, feature: Feature, cx: &mut App) {
    if !is_supported(feature) {
        crate::windows::toast::Toast::show(
            cx,
            "Not available",
            "This capture mode is not supported on this platform",
        );
        return;
    }
    crate::capture::start_area_selection(intent, cx);
}

fn toggle_desktop_icons(cx: &mut App) {
    use crate::capture::desktop_icons;

    let daemon = crate::state::state(cx).daemon;
    let pending = desktop_icons::pending_transitions();
    let transition = desktop_icons::track_transition();
    cx.spawn(async move |cx| {
        for previous in pending {
            let _ = previous.recv().await;
        }
        cx.background_executor()
            .spawn(async move {
                desktop_icons::toggle_menu(&daemon);
                drop(transition);
            })
            .await;
        cx.update(refresh_shell);
    })
    .detach();
}

fn quit(cx: &mut App) {
    use crate::capture::desktop_icons::{self, HideSource};

    let service = crate::state::state(cx);
    if !desktop_icons::begin_shutdown() {
        return;
    }
    #[cfg(target_os = "macos")]
    cancel_recording_capture_switch(cx);
    crate::capture::overlay::close_all(cx);
    cx.spawn(async move |cx| {
        cx.background_executor()
            .spawn(async move {
                crate::video::instant_replay::shutdown(&service.daemon);
                desktop_icons::show(&service.daemon, HideSource::System);
                service.config.flush();
                crate::config::window_state::flush();
                crate::history_store::flush_pending();
                service.daemon.stop();
            })
            .await;
        cx.update(|cx| cx.quit());
    })
    .detach();
}

pub fn refresh_shell(cx: &mut App) {
    let config = crate::state::state(cx).config.get();
    let Some(bridge) = crate::state::try_native(cx) else {
        return;
    };
    bridge.send(crate::system::native::NativeCommand::RebuildMenu(
        crate::system::tray::TrayMenuState::from_config(
            &config,
            &crate::update::current_status(cx),
        )
        .with_click_through_pin(crate::windows::pin::any_click_through(cx))
        .into(),
    ));
    bridge.send(crate::system::native::NativeCommand::SetHotkeys(
        crate::system::hotkeys::bindings(&config),
    ));
}

pub fn open_settings(category: Category, cx: &mut App) {
    if let Some(handle) = registry::handle(WindowKind::Settings, cx) {
        if let Some(settings) = handle.downcast::<SettingsWindow>() {
            let _ = settings.update(cx, |view, _, cx| view.select_category(category, cx));
        }
    }
    registry::open_or_activate(WindowKind::Settings, cx, |cx| {
        let store = crate::state::state(cx).config;
        #[cfg(windows)]
        let dark = crate::theme::vars::active_mode(cx) == crate::theme::presets::ThemeMode::Dark;
        let bounds = Bounds::centered(
            None,
            size(
                px(crate::ui::chrome::SETTINGS_WINDOW_WIDTH),
                px(crate::ui::chrome::SETTINGS_WINDOW_HEIGHT),
            ),
            cx,
        );
        let mut options = crate::windows::app_window_options(
            bounds,
            Some(size(
                px(crate::ui::chrome::SETTINGS_WINDOW_WIDTH),
                px(crate::ui::chrome::SETTINGS_WINDOW_HEIGHT),
            )),
        );
        let translucent = !crate::system::reduced_transparency::enabled();
        options.window_background = crate::system::reduced_transparency::window_background(
            WindowBackgroundAppearance::Blurred,
        );
        cx.open_window_sync(options, move |window, cx| {
            crate::system::native::register_dock_window(window.window_handle().window_id(), cx);
            #[cfg(not(windows))]
            let _ = translucent;
            #[cfg(windows)]
            if translucent {
                if let Some(hwnd) = crate::windows::window_hwnd(window) {
                    crate::system::window_composition::configure_acrylic_surface(hwnd, dark);
                }
            }
            window.on_window_should_close(cx, |_, cx| {
                if let Some(state) = crate::state::try_state(cx) {
                    if crate::system::device_test::mic_active() {
                        crate::system::device_test::stop_mic_test(&state.daemon);
                    }
                    if crate::system::device_test::camera_active() {
                        crate::system::device_test::stop_camera_test(&state.daemon);
                    }
                }
                true
            });
            cx.new(|cx| SettingsWindow::new(store, category, cx))
        })
        .ok()
        .map(|handle| handle.into())
    });
}

fn open_picked_image(cx: &mut App) {
    pick_file("Open in Editor", IMAGE_EXTENSIONS, cx, |path, cx| {
        crate::open_editor_async(cx, path.to_string_lossy().into_owned(), false);
    });
}

fn pin_picked_image(cx: &mut App) {
    pick_file("Pin Image", IMAGE_EXTENSIONS, cx, |path, cx| {
        crate::windows::pin::PinWindow::open_file(cx, path);
    });
}

fn open_picked_video(cx: &mut App) {
    pick_file("Open in Video Editor", VIDEO_EXTENSIONS, cx, |path, cx| {
        VideoEditorWindow::open(cx, Some(path.to_string_lossy().to_string()));
    });
}

fn pick_file(
    title: &'static str,
    extensions: &'static [&'static str],
    cx: &mut App,
    on_selected: impl FnOnce(std::path::PathBuf, &mut App) + Send + 'static,
) {
    if cx.try_global::<TrayFilePickerState>().is_none() {
        cx.set_global(TrayFilePickerState::default());
    }
    let picker_state = cx.global_mut::<TrayFilePickerState>();
    if picker_state.open {
        return;
    }
    picker_state.open = true;

    let dialog = rfd::AsyncFileDialog::new()
        .set_title(title)
        .add_filter("Supported files", extensions);
    cx.spawn(async move |cx| {
        let path = dialog
            .pick_file()
            .await
            .map(|file| file.path().to_path_buf());
        cx.update(move |cx| {
            cx.global_mut::<TrayFilePickerState>().open = false;
            if let Some(path) = path {
                on_selected(path, cx);
            }
        });
    })
    .detach();
}

fn hide_tray_icon(cx: &mut App) {
    let pending = cx.default_global::<TrayHidePrompt>();
    if pending.0 {
        return;
    }
    pending.0 = true;
    let title = if cfg!(target_os = "macos") {
        "Hide Menu Bar Icon"
    } else {
        "Hide Tray Icon"
    };
    let detail = if cfg!(target_os = "macos") {
        "The app will continue running in the background. To restore the menu bar icon, launch the app again (double-click Poratake in Applications)."
    } else {
        "The app will continue running in the background. To restore the tray icon, launch Poratake again from the Start menu."
    };
    crate::ui::confirmation::present(
        cx,
        "tray-hide-confirmation",
        title,
        detail,
        "Hide Icon",
        crate::ui::confirmation::ConfirmationTone::Primary,
        move |confirmed, cx| {
            cx.global_mut::<TrayHidePrompt>().0 = false;
            if !confirmed {
                return;
            }
            let config = crate::state::state(cx).config;
            config.update(|settings| settings.general.hide_menu_bar_icon = true);
            crate::state::native(cx)
                .send(crate::system::native::NativeCommand::SetTrayVisible(false));
        },
    );
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[gpui::test]
    fn capture_switch_keeps_only_the_latest_intent_and_escape_clears_it(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            cx.default_global::<RecordingCaptureSwitch>().cleaning_up = true;
            assert!(switch_pre_recording_capture(Intent::CaptureArea, cx));
            assert!(switch_pre_recording_capture(Intent::TimerCapture, cx));
            assert_eq!(
                cx.global::<RecordingCaptureSwitch>().next,
                Some(Intent::TimerCapture)
            );
            assert!(!switch_pre_recording_capture(Intent::History, cx));
            assert!(cancel_recording_capture_switch(cx));
            assert!(!cancel_recording_capture_switch(cx));
            assert!(recording_cleanup_is_pending(cx));
            assert!(switch_pre_recording_capture(Intent::CaptureWindow, cx));
            assert_eq!(
                cx.global_mut::<RecordingCaptureSwitch>().next.take(),
                Some(Intent::CaptureWindow)
            );
        });
    }
}
