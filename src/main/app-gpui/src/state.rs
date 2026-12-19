//! Application-wide services exposed as a GPUI global: capture pipeline,
//! config store, daemon handle and the native shell bridge.

use std::sync::Arc;

use gpui::{prelude::*, Entity};
use herogpui::gpui;

use poratake_daemon_common::contract::ScreenRecorderCapabilities;

use crate::capture::coordinator::{Coordinator, CoordinatorHandle};
use crate::capture::CaptureService;
use crate::config::store::ConfigStore;
use crate::daemon::DaemonHandle;
use crate::system::native::NativeBridge;

#[derive(Default)]
pub struct RecorderCapabilitiesState {
    capabilities: Option<ScreenRecorderCapabilities>,
    fetching: bool,
}

impl RecorderCapabilitiesState {
    pub fn capabilities(&self) -> Option<&ScreenRecorderCapabilities> {
        self.capabilities.as_ref()
    }
}

pub struct AppState {
    pub service: CaptureService,
    recorder_capabilities: Entity<RecorderCapabilitiesState>,
    #[cfg(target_os = "macos")]
    _recording_target_close: crate::daemon::EventSubscription,
    #[cfg(all(target_os = "macos", not(test)))]
    _tooltip_window_close: gpui::Subscription,
}

impl gpui::Global for AppState {}

pub struct UpdateState(pub crate::update::Shared);

impl Default for UpdateState {
    fn default() -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(
            crate::update::UpdateCell::default(),
        )))
    }
}

impl gpui::Global for UpdateState {}

struct NativeShell(std::rc::Rc<NativeBridge>);

impl gpui::Global for NativeShell {}

fn start_native_daemon(daemon: &DaemonHandle) -> bool {
    match daemon.start() {
        Ok(()) => true,
        Err(error) => {
            eprintln!("[daemon] failed to start: {error}");
            false
        }
    }
}

pub fn init(cx: &mut gpui::App, defer_daemon: bool) -> Arc<ConfigStore> {
    let config = match ConfigStore::load() {
        Ok(store) => Arc::new(store),
        Err(error) => {
            eprintln!("[settings] failed to load config: {error}");
            std::process::exit(1);
        }
    };

    let service = CaptureService::new(DaemonHandle::new(), config.clone());
    let recorder_capabilities = cx.new(|_| RecorderCapabilitiesState::default());

    if crate::system::capabilities::has_native_daemon() {
        if defer_daemon || cfg!(windows) {
            let daemon = service.daemon.clone();
            cx.spawn(async move |cx| {
                let started = cx
                    .background_executor()
                    .spawn(async move { start_native_daemon(&daemon) })
                    .await;
                if started {
                    cx.update(|cx| {
                        crate::capture::prewarm_freeze_screen(cx);
                        prefetch_recorder_capabilities(cx);
                    });
                }
            })
            .detach();
        } else if start_native_daemon(&service.daemon) {
            cx.defer(prefetch_recorder_capabilities);
        }
    }

    let coordinator = cx.new(|_| Coordinator::new(service.clone()));
    cx.set_global(CoordinatorHandle(coordinator));
    #[cfg(all(target_os = "macos", not(test)))]
    let tooltip_window_close =
        crate::system::macos_tooltip::init(cx, service.daemon.clone(), config.clone());
    #[cfg(target_os = "macos")]
    let recording_target_close =
        crate::windows::recording_control::RecordingControl::watch_window_target_closure(
            &service.daemon,
            cx,
        );
    cx.set_global(AppState {
        service,
        recorder_capabilities,
        #[cfg(target_os = "macos")]
        _recording_target_close: recording_target_close,
        #[cfg(all(target_os = "macos", not(test)))]
        _tooltip_window_close: tooltip_window_close,
    });
    cx.set_global(UpdateState::default());
    config
}

/// Installs the globals the windows read, without starting a daemon or
/// touching the real configuration. Used by the headless render tests.
#[cfg(any(test, feature = "parity"))]
pub fn set_test_state(cx: &mut gpui::App, config: Arc<ConfigStore>) {
    // HeroGPUI components read their tokens from the `ThemeProvider` global and
    // panic without it, so the harness installs the same provider `main` does
    // and publishes the app's resolved tokens into it.
    herogpui::init(cx);
    let settings = config.get();
    let mode = crate::theme::presets::resolve_theme_mode(crate::theme::presets::ThemeMode::parse(
        &settings.appearance.mode,
    ));
    crate::theme::vars::init_theme(cx, mode, &settings.appearance.theme);
    #[cfg(test)]
    let daemon = DaemonHandle::with_binary(std::path::PathBuf::new());
    #[cfg(not(test))]
    let daemon = DaemonHandle::new();
    let service = CaptureService::new(daemon, config.clone());
    let recorder_capabilities = cx.new(|_| RecorderCapabilitiesState::default());
    let coordinator = cx.new(|_| Coordinator::new(service.clone()));
    cx.set_global(CoordinatorHandle(coordinator));
    #[cfg(all(target_os = "macos", not(test)))]
    let tooltip_window_close =
        crate::system::macos_tooltip::init(cx, service.daemon.clone(), config);
    #[cfg(target_os = "macos")]
    let recording_target_close =
        crate::windows::recording_control::RecordingControl::watch_window_target_closure(
            &service.daemon,
            cx,
        );
    cx.set_global(AppState {
        service,
        recorder_capabilities,
        #[cfg(target_os = "macos")]
        _recording_target_close: recording_target_close,
        #[cfg(all(target_os = "macos", not(test)))]
        _tooltip_window_close: tooltip_window_close,
    });
    cx.set_global(UpdateState::default());
}

pub fn set_native(cx: &mut gpui::App, bridge: NativeBridge) {
    cx.set_global(NativeShell(std::rc::Rc::new(bridge)));
}

pub fn native(cx: &gpui::App) -> std::rc::Rc<NativeBridge> {
    cx.global::<NativeShell>().0.clone()
}

pub fn try_native(cx: &gpui::App) -> Option<std::rc::Rc<NativeBridge>> {
    cx.try_global::<NativeShell>().map(|shell| shell.0.clone())
}

pub fn state(cx: &gpui::App) -> CaptureService {
    cx.global::<AppState>().service.clone()
}

pub fn recorder_capabilities_entity(cx: &gpui::App) -> Option<Entity<RecorderCapabilitiesState>> {
    cx.try_global::<AppState>()
        .map(|state| state.recorder_capabilities.clone())
}

pub fn cached_recorder_capabilities(cx: &gpui::App) -> Option<ScreenRecorderCapabilities> {
    recorder_capabilities_entity(cx).and_then(|entity| entity.read(cx).capabilities().cloned())
}

pub fn prefetch_recorder_capabilities(cx: &mut gpui::App) {
    if !crate::system::capabilities::has_native_daemon() {
        return;
    }
    let Some(entity) = recorder_capabilities_entity(cx) else {
        return;
    };
    let daemon = state(cx).daemon;
    if cfg!(test) && !daemon.is_running() {
        return;
    }
    let should_fetch = entity.update(cx, |state, _| {
        if state.capabilities.is_some() || state.fetching {
            return false;
        }
        state.fetching = true;
        true
    });
    if !should_fetch {
        return;
    }
    cx.spawn(async move |cx| {
        let fetched = cx
            .background_executor()
            .spawn(async move { daemon.screen_recorder_capabilities() })
            .await;
        cx.update(|cx| {
            entity.update(cx, |state, cx| {
                state.fetching = false;
                match fetched {
                    Ok(capabilities) => {
                        state.capabilities = Some(capabilities);
                        cx.notify();
                    }
                    Err(error) => {
                        eprintln!("[recorder] capabilities probe failed: {error}");
                    }
                }
            });
        });
    })
    .detach();
}

#[cfg(test)]
pub fn set_recorder_capabilities_for_test(
    cx: &mut gpui::App,
    capabilities: Option<ScreenRecorderCapabilities>,
) {
    if let Some(entity) = recorder_capabilities_entity(cx) {
        entity.update(cx, |state, cx| {
            state.capabilities = capabilities;
            state.fetching = false;
            cx.notify();
        });
    }
}

pub fn update_cell(cx: &gpui::App) -> crate::update::Shared {
    cx.global::<UpdateState>().0.clone()
}
pub fn try_state(cx: &gpui::App) -> Option<CaptureService> {
    cx.try_global::<AppState>()
        .map(|state| state.service.clone())
}

pub fn coordinator(cx: &gpui::App) -> Entity<Coordinator> {
    cx.global::<CoordinatorHandle>().0.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[herogpui::test]
    fn render_state_never_starts_the_ambient_daemon(cx: &mut gpui::TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let config = Arc::new(ConfigStore::load_at(directory.path().join("config.json")).unwrap());
        cx.update(|cx| set_test_state(cx, config));
        let daemon = cx.read(|cx| state(cx).daemon);
        let result = daemon.window_selector().list();
        let running = daemon.is_running();
        daemon.stop();
        assert!(
            result.is_err(),
            "render fixtures must not connect to the ambient daemon"
        );
        assert!(!running);
    }
}
