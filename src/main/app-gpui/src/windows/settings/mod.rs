//! Settings window — port of `renderer/windows/settings-window.tsx`: a
//! searchable sidebar over the shared registry, section-grouped category
//! pages, and the About page that carries the AGPL notices.

pub mod about;
pub mod device_cache;
pub mod item_row;
pub mod registry;
pub mod shortcut_items;

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    div, prelude::*, px, AnyElement, Context, Entity, FocusHandle, Focusable, Render, SharedString,
    Styled, Window,
};
use herogpui::gpui;

use crate::config::schema::SettingsConfig;
use crate::config::store::ConfigStore;
use crate::theme::presets::{resolve_theme_mode, ThemeMode};
use crate::theme::vars::{active_mode, active_theme, update_theme, ThemeVars};
use crate::ui::chrome;
use crate::ui::icon::icon_element;
use crate::windows::settings::registry::{Category, Item, PathKind};
use herogpui::components::{Button, InputState, InputType, TextField, Variant};

const SIDEBAR_WIDTH: f32 = chrome::SETTINGS_SIDEBAR_WIDTH;
const CONTENT_MAX_WIDTH: f32 = chrome::SETTINGS_CONTENT_MAX;
const SIDEBAR_ROW_HEIGHT: f32 = 30.0;
const SIDEBAR_SEARCH_HEIGHT: f32 = 32.0;
const CONTENT_PAD_RIGHT: f32 = chrome::SETTINGS_CONTENT_PAD_X * 2.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CloudTest {
    Idle,
    Running,
    Passed,
    Failed,
}

pub struct CloudTestStatus {
    pub icon: Option<&'static str>,
    pub spinning: bool,
    pub disabled: bool,
    pub unconfigured: bool,
    pub message: Option<(String, gpui::Hsla)>,
}

pub struct SettingsWindow {
    store: Arc<ConfigStore>,
    config: SettingsConfig,
    config_revision: u64,
    active: Category,
    search: Entity<InputState>,
    shortcut_search: Entity<InputState>,
    fields: HashMap<String, Entity<InputState>>,
    recording_shortcut: Option<&'static str>,
    pending_shortcut: Option<String>,
    path_pick_pending: bool,
    cloud_test: CloudTest,
    cloud_test_error: Option<String>,
    cloud_test_task: Option<gpui::Task<()>>,
    devices: device_cache::DeviceCache,
    daemon: Option<crate::daemon::DaemonHandle>,
    focus_handle: FocusHandle,
    backdrop_state: Option<(bool, bool)>,
    backdrop_translucent: bool,
    update: crate::update::Shared,
    extras_open: std::collections::HashSet<&'static str>,
    content_scroll: gpui::ScrollHandle,
    nav_scroll: gpui::ScrollHandle,
    release_notes_scroll: gpui::ScrollHandle,
}

impl SettingsWindow {
    pub fn new(store: Arc<ConfigStore>, active: Category, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(cx));
        let shortcut_search = cx.new(|cx| InputState::new(cx));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        cx.observe(&shortcut_search, |_, _, cx| cx.notify())
            .detach();
        if let Some(capabilities) = crate::state::recorder_capabilities_entity(cx) {
            cx.observe(&capabilities, |_, _, cx| cx.notify()).detach();
        }
        crate::state::prefetch_recorder_capabilities(cx);
        let (config_revision, config) = store.snapshot();
        let daemon = crate::state::try_state(cx).map(|state| state.daemon);

        Self {
            config,
            config_revision,
            store,
            active,
            search,
            shortcut_search,
            fields: HashMap::new(),
            recording_shortcut: None,
            pending_shortcut: None,
            path_pick_pending: false,
            cloud_test: CloudTest::Idle,
            cloud_test_error: None,
            cloud_test_task: None,
            devices: device_cache::DeviceCache::default(),
            daemon,
            update: crate::state::update_cell(cx),
            extras_open: std::collections::HashSet::new(),
            content_scroll: gpui::ScrollHandle::new(),
            nav_scroll: gpui::ScrollHandle::new(),
            release_notes_scroll: gpui::ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            backdrop_state: None,
            backdrop_translucent: false,
        }
    }

    fn sync_config(&mut self) {
        if let Some((revision, config)) = self.store.snapshot_since(self.config_revision) {
            self.config_revision = revision;
            self.config = config;
        }
    }

    pub fn config(&self) -> &SettingsConfig {
        &self.config
    }

    /// The DOM keeps the label fixed at "Test Connection" and expresses the
    /// outcome through a leading icon plus a coloured message beside it, so the
    /// row needs the whole status rather than a label.
    pub fn cloud_test_status(&self, theme: &ThemeVars) -> CloudTestStatus {
        let complete = crate::cloud::provider_fields_complete(&self.config.cloud);
        let running = matches!(self.cloud_test, CloudTest::Running);
        CloudTestStatus {
            icon: match self.cloud_test {
                CloudTest::Idle => None,
                CloudTest::Running => Some("loader-2"),
                CloudTest::Passed => Some("check-circle"),
                CloudTest::Failed => Some("x-circle"),
            },
            spinning: running,
            disabled: !complete || running,
            unconfigured: !complete,
            message: match self.cloud_test {
                CloudTest::Passed => {
                    Some(("Connection successful!".to_string(), theme.success_text))
                }
                CloudTest::Failed => Some((
                    self.cloud_test_error
                        .clone()
                        .unwrap_or_else(|| "Connection failed".to_string()),
                    theme.danger_text,
                )),
                _ => None,
            },
        }
    }

    pub fn mutate(&mut self, cx: &mut Context<Self>, apply: impl FnOnce(&mut SettingsConfig)) {
        self.sync_config();
        let before_theme = (
            self.config.appearance.mode.clone(),
            self.config.appearance.theme.clone(),
        );
        let before_shortcuts = self.config.shortcuts.clone();
        let before_preview_corner = self.config.preview.corner.clone();
        self.store.update(apply);
        self.sync_config();
        crate::intents::refresh_shell(cx);
        cx.defer(crate::windows::recording_control::video_settings::notify_recording_views);

        if before_preview_corner != self.config.preview.corner {
            crate::windows::capture_preview::CapturePreviewWindow::reposition(cx);
        }

        if editor_keymap_changed(&before_shortcuts, &self.config.shortcuts) {
            cx.clear_key_bindings();
            crate::editor::actions::init_bindings(cx);
            crate::capture::overlay::init_bindings(cx);
        }

        let after_theme = (
            self.config.appearance.mode.clone(),
            self.config.appearance.theme.clone(),
        );
        if before_theme != after_theme {
            update_theme(
                cx,
                resolve_theme_mode(ThemeMode::parse(&after_theme.0)),
                &after_theme.1,
            );
        }
        cx.notify();
    }

    pub fn path_for(&self, kind: PathKind) -> String {
        match kind {
            PathKind::Screenshots => self.config.storage.screenshots_path.clone(),
            PathKind::Recordings => self.config.storage.recordings_path.clone(),
        }
    }

    pub fn pick_path(&mut self, kind: PathKind, window: &Window, cx: &mut Context<Self>) {
        if self.path_pick_pending {
            return;
        }
        let title = match kind {
            PathKind::Screenshots => "Choose screenshots folder",
            PathKind::Recordings => "Choose recordings folder",
        };
        let current = self.path_for(kind);
        self.path_pick_pending = true;
        let dialog = rfd::AsyncFileDialog::new()
            .set_title(title)
            .set_parent(window);
        cx.spawn_in(window, async move |entity, cx| {
            let folder = dialog.pick_folder().await;
            let _ = entity.update_in(cx, |this, _window, cx| {
                this.path_pick_pending = false;
                let Some(folder) = folder else {
                    cx.notify();
                    return;
                };
                if this.path_for(kind) != current {
                    cx.notify();
                    return;
                }
                let path = folder.path().to_string_lossy().to_string();
                this.mutate(cx, move |config| match kind {
                    PathKind::Screenshots => config.storage.screenshots_path = path,
                    PathKind::Recordings => config.storage.recordings_path = path,
                });
            });
        })
        .detach();
    }

    /// `handleReset` writes an empty path, which is what makes the folder fall
    /// back to the default.
    pub fn reset_path(&mut self, kind: PathKind, cx: &mut Context<Self>) {
        self.mutate(cx, move |config| match kind {
            PathKind::Screenshots => config.storage.screenshots_path.clear(),
            PathKind::Recordings => config.storage.recordings_path.clear(),
        });
    }

    /// `handleReset` writes the default pattern back and clears the error.
    pub fn reset_naming_pattern(&mut self, cx: &mut Context<Self>) {
        let default = crate::config::schema::default_naming_pattern();
        let value = default.clone();
        self.mutate(cx, move |config| {
            config.storage.naming_pattern = default;
        });
        if let Some(field) = self.fields.get("storage.namingPattern").cloned() {
            field.update(cx, |field, cx| {
                field.set_value(value.clone());
                cx.notify();
            });
        }
    }

    pub fn toggle_mic_test(&mut self, cx: &mut Context<Self>) {
        let daemon = crate::state::state(cx).daemon.clone();
        if crate::system::device_test::mic_active() {
            crate::system::device_test::stop_mic_test(&daemon);
        } else {
            let id = self.config.recording.selected_mic_id.clone();
            let name = self.config.recording.selected_mic_name.clone();
            crate::system::device_test::start_mic_test(&daemon, id.as_deref(), name.as_deref(), cx);
        }
        cx.notify();
    }

    pub fn toggle_camera_test(&mut self, cx: &mut Context<Self>) {
        let daemon = crate::state::state(cx).daemon.clone();
        if crate::system::device_test::camera_active() {
            crate::system::device_test::stop_camera_test(&daemon);
        } else {
            let camera = &self.config.recording.camera;
            crate::system::device_test::start_camera_test(
                &daemon,
                camera.selected_device_id.as_deref(),
                camera.selected_device_name.as_deref(),
                camera.flipped,
                cx,
            );
        }
        cx.notify();
    }

    pub fn update_status(&self) -> crate::update::Status {
        self.update
            .lock()
            .map(|cell| cell.status())
            .unwrap_or_default()
    }

    /// `handleCheckForUpdates`. The request happens off the UI thread; the
    /// result is published into the shared cell and the window redrawn.
    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        self.check_for_updates_with(cx, || crate::update::check(crate::product::VERSION));
    }

    fn check_for_updates_with(
        &mut self,
        cx: &mut Context<Self>,
        check: impl FnOnce() -> crate::update::Status + Send + 'static,
    ) {
        if let Ok(mut cell) = self.update.lock() {
            if !crate::update::should_auto_check(&cell.status()) {
                return;
            }
            cell.publish(crate::update::Status::Checking);
        }
        cx.notify();

        cx.spawn(async move |_, cx| {
            let result = cx.background_executor().spawn(async move { check() }).await;
            cx.update(|cx| crate::update::publish_check(result, cx));
        })
        .detach();
    }

    pub fn append_naming_token(&mut self, token: &'static str, cx: &mut Context<Self>) {
        self.mutate(cx, |config| {
            config.storage.naming_pattern.push_str(token);
        });
        let value = self.config.storage.naming_pattern.clone();
        if let Some(field) = self.fields.get("storage.namingPattern").cloned() {
            field.update(cx, |field, cx| {
                field.set_value(value.clone());
                cx.notify();
            });
        }
    }

    pub fn test_cloud_connection(&mut self, cx: &mut Context<Self>) {
        let cloud = self.config.cloud.clone();
        self.cloud_test = CloudTest::Running;
        cx.notify();

        self.cloud_test_task = Some(cx.spawn(async move |entity, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { crate::cloud::test_connection(&cloud) })
                .await;
            let failure = match &result {
                Ok(()) => None,
                Err(error) => {
                    eprintln!("[cloud] test connection failed: {error}");
                    Some(error.to_string())
                }
            };
            let _ = entity.update(cx, |this, cx| {
                this.cloud_test = match &failure {
                    None => CloudTest::Passed,
                    Some(_) => CloudTest::Failed,
                };
                this.cloud_test_error = failure;
                cx.notify();
            });
            // The renderer clears the outcome after 3s.
            cx.background_executor()
                .timer(std::time::Duration::from_secs(3))
                .await;
            let _ = entity.update(cx, |this, cx| {
                this.cloud_test = CloudTest::Idle;
                this.cloud_test_error = None;
                cx.notify();
            });
        }));
    }

    /// Whether `id` is the field currently capturing keys. Rows ask through
    /// this rather than reading the entity back out of the context, which
    /// panics mid-render.
    pub fn is_recording_shortcut(&self, id: &'static str) -> bool {
        self.recording_shortcut == Some(id)
    }

    pub fn stop_recording_shortcut(&mut self, cx: &mut Context<Self>) {
        self.recording_shortcut = None;
        self.pending_shortcut = None;
        cx.notify();
    }

    fn write_recorded_shortcut(&mut self, value: String, cx: &mut Context<Self>) {
        let Some(id) = self.recording_shortcut else {
            return;
        };
        let items = registry::items();
        let Some(item) = items.iter().find(|item| item.id == id) else {
            return;
        };
        let registry::Control::Shortcut { set, .. } = item.control else {
            return;
        };
        self.mutate(cx, move |config| set(config, &value));
        self.stop_recording_shortcut(cx);
    }

    fn on_key_up(
        &mut self,
        _event: &gpui::KeyUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recording_shortcut.is_none() {
            return;
        }
        let Some(pending) = self.pending_shortcut.take() else {
            return;
        };
        self.write_recorded_shortcut(pending, cx);
        cx.stop_propagation();
    }

    fn on_key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let control = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;

        if let Some(recording) = self.recording_shortcut {
            let single_key = registry::items()
                .iter()
                .find(|item| item.id == recording)
                .is_some_and(|item| {
                    matches!(
                        item.control,
                        registry::Control::Shortcut {
                            single_key: true,
                            ..
                        }
                    )
                });
            match key {
                "escape" => self.stop_recording_shortcut(cx),
                "backspace" => self.write_recorded_shortcut(String::new(), cx),
                _ => {
                    let Some(combination) =
                        crate::ui::shortcut_input::combination_from(event, single_key)
                    else {
                        cx.stop_propagation();
                        return;
                    };
                    if single_key {
                        self.write_recorded_shortcut(combination, cx);
                    } else {
                        self.pending_shortcut = Some(combination);
                    }
                }
            }
            cx.stop_propagation();
            return;
        }

        if control && key == "f" {
            let focus = self.search.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            cx.stop_propagation();
        }
    }

    /// The daemon enumerates devices lazily: the Devices page asks for them
    /// the first time it renders so opening Settings never triggers a
    /// permission prompt on its own.
    pub(crate) fn device_lists(
        &mut self,
        cx: &mut Context<Self>,
    ) -> crate::system::devices::MediaDeviceLists {
        if !self.devices.is_loaded() {
            self.refresh_device_lists(cx);
        }
        self.devices.lists()
    }

    pub(crate) fn refresh_device_lists(&mut self, cx: &mut Context<Self>) {
        if !self.devices.begin_refresh() {
            return;
        }

        let daemon = crate::state::state(cx).daemon;
        cx.spawn(async move |entity, cx| {
            let listed = cx
                .background_executor()
                .spawn(async move {
                    crate::system::devices::list(
                        &daemon,
                        &[
                            crate::system::devices::DeviceKind::Microphone,
                            crate::system::devices::DeviceKind::Camera,
                        ],
                    )
                })
                .await;
            let _ = entity.update(cx, |this, cx| {
                this.devices.publish(listed);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn stop_active_device_tests(&self) {
        let Some(daemon) = self.daemon.as_ref() else {
            return;
        };
        if crate::system::device_test::mic_active() {
            crate::system::device_test::stop_mic_test(daemon);
        }
        if crate::system::device_test::camera_active() {
            crate::system::device_test::stop_camera_test(daemon);
        }
    }

    pub fn select_category(&mut self, category: Category, cx: &mut Context<Self>) {
        if self.active == Category::Devices && category != Category::Devices {
            self.stop_active_device_tests();
        }
        self.active = category;
        self.recording_shortcut = None;
        self.search.update(cx, |field, cx| {
            field.set_value("");
            cx.notify();
        });
        cx.notify();
    }

    /// Text fields keep their own caret and selection, so they are created
    /// once per key and reused across renders.
    fn text_field(
        &mut self,
        key: String,
        initial: String,
        placeholder: &'static str,
        secret: bool,
        cx: &mut Context<Self>,
        write: impl Fn(&mut SettingsConfig, &str) + 'static,
    ) -> AnyElement {
        let existing = self.fields.get(&key).cloned();
        let field = if let Some(existing) = existing {
            existing.update(cx, |field, cx| {
                if field.value() != initial.as_str() {
                    field.set_value(initial.clone());
                    cx.notify();
                }
            });
            existing
        } else {
            let field = cx.new(|cx| InputState::with_value(cx, initial.clone()));
            self.fields.insert(key, field.clone());
            field
        };
        let owner = cx.entity().downgrade();
        let mut input = TextField::new(field)
            .placeholder(placeholder)
            .full_width()
            .on_change(move |value, _window, app| {
                let value = value.to_string();
                if let Some(owner) = owner.upgrade() {
                    owner.update(app, |this, cx| {
                        this.mutate(cx, |config| write(config, &value));
                    });
                }
            });
        if secret {
            input = input.input_type(InputType::Password);
        }
        input.into_any_element()
    }

    pub(crate) fn text_field_for(&mut self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let registry::Control::Input {
            placeholder,
            secret,
            get,
            set,
            ..
        } = &item.control
        else {
            return self.text_field(item.id.to_string(), String::new(), "", false, cx, |_, _| {});
        };
        let (placeholder, secret, set) = (*placeholder, *secret, *set);
        let initial = get(&self.config);
        self.text_field(item.id.to_string(), initial, placeholder, secret, cx, set)
    }

    pub(crate) fn naming_pattern_field(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let initial = self.config.storage.naming_pattern.clone();
        self.text_field(
            "storage.namingPattern".to_string(),
            initial,
            "%type %Y-%m-%d at %H.%M.%S",
            false,
            cx,
            |config, value| config.storage.naming_pattern = value.to_string(),
        )
    }

    pub(crate) fn rest_header_fields(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> (AnyElement, AnyElement) {
        let header = self
            .config
            .cloud
            .rest
            .headers
            .get(index)
            .cloned()
            .unwrap_or_default();
        let key_field = self.text_field(
            format!("cloud.rest.headers.{index}.key"),
            header.key,
            "Header",
            false,
            cx,
            move |config, value| {
                if let Some(entry) = config.cloud.rest.headers.get_mut(index) {
                    entry.key = value.to_string();
                }
            },
        );
        let value_field = self.text_field(
            format!("cloud.rest.headers.{index}.value"),
            header.value,
            "Value",
            false,
            cx,
            move |config, value| {
                if let Some(entry) = config.cloud.rest.headers.get_mut(index) {
                    entry.value = value.to_string();
                }
            },
        );
        (key_field, value_field)
    }

    pub(crate) fn add_rest_header(&mut self, cx: &mut Context<Self>) {
        self.mutate(cx, |config| {
            config
                .cloud
                .rest
                .headers
                .push(crate::config::schema::RestHeader::default());
        });
    }

    pub(crate) fn remove_rest_header(&mut self, index: usize, cx: &mut Context<Self>) {
        self.fields
            .retain(|key, _| !key.starts_with("cloud.rest.headers."));
        self.mutate(cx, move |config| {
            if index < config.cloud.rest.headers.len() {
                config.cloud.rest.headers.remove(index);
            }
        });
    }

    fn search_query(&self, cx: &Context<Self>) -> String {
        self.search.read(cx).value().trim().to_string()
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_config();
        let theme = active_theme(cx);
        let dark = crate::theme::vars::active_mode(cx) == crate::theme::presets::ThemeMode::Dark;
        let reduced = crate::system::reduced_transparency::enabled();
        let translucent_requested = !reduced;
        if self.backdrop_state != Some((dark, translucent_requested)) {
            let applied = crate::system::window_surface::set_backdrop_mode(
                window,
                dark,
                translucent_requested,
            );
            if applied || !cfg!(windows) {
                self.backdrop_state = Some((dark, translucent_requested));
                self.backdrop_translucent = applied && translucent_requested;
            }
        }
        let translucent = supports_translucent_sidebar(reduced, self.backdrop_translucent);
        let query = self.search_query(cx);
        let searching = !query.is_empty();

        if crate::system::device_test::mic_active()
            && (self.active == Category::Devices || searching)
        {
            crate::ui::primitives::request_animation_frame(window);
        }

        let content: AnyElement = if searching {
            search_results(&query, self, &theme, cx)
        } else if self.active == Category::About {
            about::render(
                &theme,
                self.update_status(),
                &self.release_notes_scroll,
                window,
                cx,
            )
        } else {
            category_page(self.active, self, &theme, cx)
        };

        let content = crate::ui::font::root()
            .id("settings-window")
            .key_context("Settings")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key))
            .on_key_up(cx.listener(Self::on_key_up))
            .flex()
            .flex_row()
            .size_full()
            .text_color(theme.foreground)
            .child(sidebar(self, &theme, translucent, window, cx))
            .child(
                div()
                    .id("settings-content")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(theme.content_background)
                    .child(crate::ui::window_controls::content_drag_strip(
                        theme.content_background,
                        window,
                        cx,
                        &theme,
                    ))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .child(
                                div()
                                    .id("settings-content-body")
                                    .track_scroll(&self.content_scroll)
                                    .size_full()
                                    .overflow_y_scroll()
                                    .px(px(chrome::SETTINGS_CONTENT_PAD_X))
                                    .pr(px(CONTENT_PAD_RIGHT))
                                    .pt(px(chrome::SETTINGS_CONTENT_PAD_TOP))
                                    .pb(px(chrome::SETTINGS_CONTENT_PAD_BOTTOM))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .justify_center()
                                            .w_full()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .w_full()
                                                    .min_w_0()
                                                    .max_w(px(CONTENT_MAX_WIDTH))
                                                    .child(content),
                                            ),
                                    ),
                            )
                            .child(crate::windows::scrollbars::app_vertical(
                                "settings-content-scrollbar",
                                &self.content_scroll,
                            )),
                    ),
            );
        crate::ui::window_root::focus_root(content, window, cx)
    }
}

fn supports_translucent_sidebar(reduced_transparency: bool, backdrop_applied: bool) -> bool {
    if reduced_transparency {
        return false;
    }
    if cfg!(target_os = "macos") {
        return true;
    }
    cfg!(windows) && backdrop_applied
}

fn sidebar_surface_background(theme: &ThemeVars, mode: ThemeMode, translucent: bool) -> gpui::Hsla {
    if !translucent {
        return theme.sidebar_background;
    }
    let percentage = if cfg!(target_os = "macos") {
        90.0
    } else if mode == ThemeMode::Dark {
        85.0
    } else {
        65.0
    };
    let base = if cfg!(target_os = "macos") {
        theme.sidebar_background
    } else {
        theme.content_background
    };
    crate::theme::color::mix_hsla(base, percentage, base.opacity(0.0))
}

fn sidebar(
    window: &mut SettingsWindow,
    theme: &ThemeVars,
    translucent: bool,
    ui_window: &mut Window,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let searching = !window.search_query(cx).is_empty();
    let search_focused = window
        .search
        .read(cx)
        .focus_handle(cx)
        .is_focused(ui_window);
    let active = window.active;
    let categories = Category::supported();

    let entry = |category: Category, cx: &mut Context<SettingsWindow>| {
        let selected = !searching && active == category;
        let key = format!("settings-nav-{}", category.id());
        Button::new(SharedString::from(key))
            .aria_label(category.label())
            .variant(Variant::Ghost)
            .full_width(true)
            .height(px(SIDEBAR_ROW_HEIGHT))
            .radius(px(chrome::SETTINGS_NAV_RADIUS))
            .text_size(px(13.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .when(selected, |el| {
                el.bg(theme.sidebar_row_active)
                    .hover_bg(theme.sidebar_row_active)
                    .text_color(theme.foreground)
            })
            .when(!selected, |el| {
                el.recipe("muted-action").hover_bg(theme.sidebar_row_hover)
            })
            .sx(|el| {
                el.justify_start()
                    .gap(px(chrome::SETTINGS_NAV_GAP))
                    .px(px(chrome::SETTINGS_NAV_PX))
                    .py(px(chrome::SETTINGS_NAV_PY))
            })
            .on_press(
                cx.listener(move |this, _event, _window, cx| this.select_category(category, cx)),
            )
            .child(icon_element(category.icon(), px(16.0)))
            .child(category.label())
    };

    let mut nav = div()
        .id("settings-nav")
        .track_scroll(&window.nav_scroll)
        .flex()
        .flex_col()
        .gap(px(2.0))
        .size_full()
        .overflow_y_scroll()
        .px(px(8.0));
    let mut rendered_groups = 0usize;
    for group in registry::CategoryGroup::ALL {
        let group_categories: Vec<Category> = categories
            .iter()
            .copied()
            .filter(|category| category.searchable() && category.group() == Some(group))
            .collect();
        if group_categories.is_empty() {
            continue;
        }
        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .when(rendered_groups > 0, |el| el.pt(px(12.0)))
            .child(
                crate::ui::primitives::section_eyebrow(group.label(), theme)
                    .px(px(chrome::SETTINGS_NAV_PX))
                    .pb(px(4.0)),
            );
        for category in group_categories {
            section = section.child(entry(category, cx));
        }
        nav = nav.child(section);
        rendered_groups += 1;
    }

    let mut footer = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .border_t_1()
        .border_color(theme.hairline)
        .pt(px(8.0));
    for category in categories.iter().copied().filter(|c| !c.searchable()) {
        footer = footer.child(entry(category, cx));
    }

    let sidebar_bg = sidebar_surface_background(theme, active_mode(cx), translucent);

    div()
        .flex()
        .flex_col()
        .w(px(SIDEBAR_WIDTH))
        .flex_shrink_0()
        .h_full()
        .bg(sidebar_bg)
        .child(
            crate::ui::window_controls::drag_area("settings-title-drag")
                .flex()
                .items_center()
                .h(px(40.0))
                .flex_shrink_0()
                .px(px(16.0))
                .when(chrome::is_macos(), |el| {
                    el.pl(px(chrome::MACOS_TITLE_LEADING_INSET))
                })
                .text_size(px(chrome::TEXT_XS))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(
                    crate::ui::primitives::tracked_text(
                        "SETTINGS",
                        px(chrome::SETTINGS_TITLE_TRACKING),
                    )
                    .debug_selector(|| "settings-title".to_string()),
                ),
        )
        .child({
            let (search_hover, search_hovered) =
                crate::ui::primitives::hover_flag("settings-search-shell", ui_window, cx);
            let search_bg = if search_focused {
                theme.sidebar_row_active
            } else if search_hovered {
                theme.foreground.opacity(0.09)
            } else {
                theme.field_background
            };
            div().px(px(8.0)).pb(px(10.0)).child(
                div()
                    .id("settings-search-shell")
                    .flex()
                    .flex_row()
                    .items_center()
                    .rounded(px(chrome::RADIUS_3XL))
                    .h(px(SIDEBAR_SEARCH_HEIGHT))
                    .bg(search_bg)
                    .text_color(theme.muted_foreground)
                    .when(searching, |el| el.pr(px(6.0)))
                    .on_hover({
                        let search_hover = search_hover.clone();
                        move |over: &bool, _window, cx| {
                            crate::ui::primitives::track_hover(&search_hover, *over, cx);
                        }
                    })
                    .child(
                        TextField::new(window.search.clone())
                            .placeholder("Search settings")
                            .start_content(icon_element("search", px(15.0)))
                            .full_width()
                            .recipe("search")
                            .is_bare(true),
                    )
                    .when(searching, |el| {
                        el.child(crate::ui::icon_button::with_tooltip_below(
                            "Clear search",
                            Button::new("settings-search-clear")
                                .aria_label("Clear settings search")
                                .variant(Variant::Ghost)
                                .is_icon_only(true)
                                .width(px(20.0))
                                .height(px(20.0))
                                .recipe("muted-action")
                                .on_press(cx.listener(|this, _event, _window, cx| {
                                    this.search.update(cx, |field, cx| {
                                        field.set_value("");
                                        cx.notify();
                                    });
                                    cx.notify();
                                }))
                                .child(icon_element("x", px(14.0))),
                        ))
                    }),
            )
        })
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(nav)
                .child(crate::windows::scrollbars::app_vertical(
                    "settings-nav-scrollbar",
                    &window.nav_scroll,
                )),
        )
        .child(div().px(px(8.0)).pt(px(8.0)).pb(px(8.0)).child(footer))
        .into_any_element()
}

fn section_heading(title: &str, theme: &ThemeVars) -> AnyElement {
    crate::ui::primitives::section_eyebrow(title.to_string(), theme).into_any_element()
}

const SHORTCUT_SEARCH_WIDTH: f32 = 256.0;

const SECTION_GAP: f32 = 24.0;
const SECTION_GAP_COMPACT: f32 = chrome::SECTION_GAP;
fn group_by_section(
    items: &[registry::Item],
    visible: Vec<usize>,
) -> Vec<(&'static str, Vec<usize>)> {
    let mut sections: Vec<(&'static str, Vec<usize>)> = Vec::new();
    for index in visible {
        let section = items[index].section;
        match sections.iter_mut().find(|(name, _)| *name == section) {
            Some((_, group)) => group.push(index),
            None => sections.push((section, vec![index])),
        }
    }
    sections
}

const ITEM_GAP: f32 = 18.0;
const ITEM_GAP_COMPACT: f32 = 4.0;

fn category_page(
    category: Category,
    window: &mut SettingsWindow,
    theme: &ThemeVars,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let is_shortcuts = category == Category::Shortcuts;
    let filter = if is_shortcuts {
        window.shortcut_search.read(cx).value().trim().to_string()
    } else {
        String::new()
    };

    let mut header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(chrome::SETTINGS_HEADING_GAP))
        .pb(px(chrome::SETTINGS_HEADING_GAP))
        .child(
            div()
                .text_size(px(chrome::SETTINGS_HEADING_SIZE))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(category.label()),
        );
    if is_shortcuts {
        header = header.child(
            div().w(px(SHORTCUT_SEARCH_WIDTH)).child(
                TextField::new(window.shortcut_search.clone())
                    .placeholder("Search shortcuts")
                    .start_content(icon_element("search", px(16.0)))
                    .full_width()
                    .recipe("search"),
            ),
        );
    }

    let mut page = div().flex().flex_col().child(header);

    let items = registry::items();
    let visible: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.category == category)
        .filter(|(_, item)| item.is_visible(window.config()))
        .filter(|(_, item)| filter.is_empty() || item.matches(&filter))
        .map(|(index, _)| index)
        .collect();

    let rendered = visible.len();
    let sections = group_by_section(&items, visible);
    let show_sections = sections.len() > 1 || is_shortcuts;

    let mut stack = div().flex().flex_col().gap(px(if is_shortcuts {
        SECTION_GAP_COMPACT
    } else {
        SECTION_GAP
    }));
    for (section, group) in sections {
        let redundant_single = !is_shortcuts
            && group.len() == 1
            && items[group[0]].label.eq_ignore_ascii_case(section);
        let mut rows = div().flex().flex_col().gap(px(if is_shortcuts {
            ITEM_GAP_COMPACT
        } else {
            ITEM_GAP
        }));
        for index in group {
            let item = &items[index];
            rows = rows.child(window.render_setting(item, theme, is_shortcuts, cx));
        }
        let mut block = div()
            .flex()
            .flex_col()
            .gap(px(if is_shortcuts { 8.0 } else { 12.0 }));
        if show_sections && !redundant_single {
            block = block.child(section_heading(section, theme));
        }
        block = block.child(rows);
        stack = stack.child(block);
    }
    page = page.child(stack);

    if rendered == 0 && is_shortcuts && !filter.is_empty() {
        page = page.child(
            div()
                .py(px(48.0))
                .w_full()
                .text_align(gpui::TextAlign::Center)
                .text_size(px(13.0))
                .text_color(theme.muted_foreground)
                .child(format!("No shortcuts found for \"{filter}\"")),
        );
    }

    page.into_any_element()
}

fn search_results(
    query: &str,
    window: &mut SettingsWindow,
    theme: &ThemeVars,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    const RESULT_SECTION_GAP: f32 = 28.0;

    let items = registry::items();
    let matches: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.is_visible(window.config()))
        .filter(|(_, item)| item.matches(query))
        .map(|(index, _)| index)
        .collect();

    let header = div()
        .flex()
        .flex_col()
        .child(
            div()
                .pb(px(8.0))
                .text_size(px(chrome::SETTINGS_HEADING_SIZE))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child("Search results"),
        )
        .child(
            div()
                .pb(px(24.0))
                .text_size(px(chrome::TEXT_XS))
                .text_color(theme.muted_foreground)
                .child(if matches.len() == 1 {
                    "1 result".to_string()
                } else {
                    format!("{} results", matches.len())
                }),
        );

    if matches.is_empty() {
        return div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .py(px(64.0))
            .w_full()
            .child(
                div()
                    .text_size(px(chrome::TEXT_SM))
                    .text_color(theme.muted_foreground)
                    .child(format!("No settings found for \"{query}\"")),
            )
            .into_any_element();
    }

    let mut grouped: Vec<(Category, Vec<usize>)> = Vec::new();
    for category in Category::supported() {
        let group: Vec<usize> = matches
            .iter()
            .copied()
            .filter(|index| items[*index].category == category)
            .collect();
        if !group.is_empty() {
            grouped.push((category, group));
        }
    }

    let mut stack = div().flex().flex_col().gap(px(RESULT_SECTION_GAP));
    for (category, group) in grouped {
        let mut rows = div().flex().flex_col().gap(px(ITEM_GAP));
        for index in group {
            let item = &items[index];
            rows = rows.child(window.render_setting(item, theme, false, cx));
        }
        let block = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .text_color(theme.muted_foreground)
                    .child(icon_element(category.icon(), px(14.0)))
                    .child(crate::ui::primitives::section_eyebrow(
                        category.label(),
                        theme,
                    )),
            )
            .child(rows);
        stack = stack.child(block);
    }

    div()
        .flex()
        .flex_col()
        .child(header)
        .child(stack)
        .into_any_element()
}

impl crate::ui::shortcut_input::ShortcutRecorder for SettingsWindow {
    fn start_recording_shortcut(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.recording_shortcut = Some(id);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }
}

fn editor_keymap_changed(
    before: &crate::config::shortcuts::ShortcutsConfig,
    after: &crate::config::shortcuts::ShortcutsConfig,
) -> bool {
    before.editor != after.editor || before.editor_actions != after.editor_actions
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        self.stop_active_device_tests();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `groupBySection` keys a `Map` by section name, so a row whose section
    /// already appeared joins that earlier group rather than starting a new one.
    /// The General page depends on it: `Remember All-in-One choices` is declared
    /// between two `Preview` rows and has to render after all of them.
    #[test]
    fn rebinding_an_editor_action_reinstalls_the_keymap() {
        let before = crate::config::shortcuts::ShortcutsConfig::default();

        let mut tool = before.clone();
        tool.editor.pen = "q".into();
        assert!(editor_keymap_changed(&before, &tool));

        let mut action = before.clone();
        action.editor_actions.upload_to_cloud = "CommandOrControl+Shift+K".into();
        assert!(editor_keymap_changed(&before, &action));

        let mut unrelated = before.clone();
        unrelated.history = "CommandOrControl+Shift+J".into();
        assert!(!editor_keymap_changed(&before, &unrelated));
    }

    #[test]
    fn a_section_is_one_group_no_matter_where_its_rows_are_declared() {
        let items = registry::items();
        let visible: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.category == registry::Category::General)
            .map(|(index, _)| index)
            .collect();

        let sections = group_by_section(&items, visible);
        let names: Vec<&str> = sections.iter().map(|(name, _)| *name).collect();
        let mut expected = vec!["Application", "Preview"];
        if crate::system::capabilities::is_supported(crate::system::capabilities::Feature::AllInOne)
        {
            expected.push("All-in-One");
        }
        expected.push("History");
        assert_eq!(names, expected);

        if !crate::system::capabilities::is_supported(
            crate::system::capabilities::Feature::AllInOne,
        ) {
            return;
        }

        let order: Vec<&str> = sections
            .iter()
            .flat_map(|(_, group)| group.iter())
            .map(|index| items[*index].label)
            .collect();
        let all_in_one = order
            .iter()
            .position(|label| *label == "Remember All-in-One choices")
            .expect("the All-in-One row");
        let dismiss_after = order
            .iter()
            .position(|label| *label == "Dismiss after")
            .expect("the last Preview row");
        assert!(
            dismiss_after < all_in_one,
            "the whole Preview section renders before All-in-One, got {order:?}"
        );
    }

    #[test]
    fn non_translucent_sidebar_uses_opaque_sidebar_background_in_light_and_dark() {
        let preset =
            crate::theme::presets::get_theme_preset(crate::theme::presets::DEFAULT_THEME_ID);
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let theme = ThemeVars::for_preset(preset, mode, false);
            let color = sidebar_surface_background(&theme, mode, false);
            assert_eq!(color, theme.sidebar_background);
            assert_eq!(color.a, 1.0);
        }
        assert!(!supports_translucent_sidebar(true, true));
        assert!(!supports_translucent_sidebar(true, false));
        if cfg!(target_os = "linux") {
            assert!(!supports_translucent_sidebar(false, true));
            assert!(!supports_translucent_sidebar(false, false));
        }
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use crate::windows::registry::{is_open, remember, WindowKind};
    use gpui::InputEvent;

    #[herogpui::test]
    fn settings_mutation_preserves_preferences_changed_by_another_window(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
        cx.update(|cx| crate::state::set_test_state(cx, store.clone()));
        let settings =
            cx.add_window(|_, cx| SettingsWindow::new(store.clone(), Category::General, cx));
        store.update(|config| config.history.layout = "list".into());
        settings
            .update(cx, |settings, _, cx| {
                settings.mutate(cx, |config| config.general.start_on_login = true)
            })
            .unwrap();
        let config = store.get();
        assert_eq!(config.history.layout, "list");
        assert!(config.general.start_on_login);
    }

    #[herogpui::test]
    fn a_rerun_cloud_test_keeps_its_outcome_for_the_full_display_time(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
        cx.update(|cx| crate::state::set_test_state(cx, store.clone()));
        let settings =
            cx.add_window(|_, cx| SettingsWindow::new(store.clone(), Category::Cloud, cx));
        let outcome = |cx: &mut gpui::TestAppContext| {
            settings
                .update(cx, |settings, _, _| settings.cloud_test)
                .unwrap()
        };
        let run = |cx: &mut gpui::TestAppContext| {
            settings
                .update(cx, |settings, _, cx| settings.test_cloud_connection(cx))
                .unwrap();
            cx.run_until_parked();
        };

        run(cx);
        assert_eq!(outcome(cx), CloudTest::Failed);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        run(cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(1500));
        assert_eq!(outcome(cx), CloudTest::Failed);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(1600));
        assert_eq!(outcome(cx), CloudTest::Idle);
    }

    #[herogpui::test]
    fn every_category_page_draws(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = std::sync::Arc::new(
            ConfigStore::load_at(dir.path().join("config.json")).expect("load config"),
        );
        cx.update(|cx| crate::state::set_test_state(cx, store.clone()));

        for category in Category::supported() {
            let _window =
                cx.add_window(|_window, cx| SettingsWindow::new(store.clone(), category, cx));
            cx.refresh().expect("schedule a redraw");
            cx.run_until_parked();
        }
    }

    #[herogpui::test]
    fn history_limit_slider_moves_by_one_setting_step(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
        store.update(|config| {
            config.history.enabled = true;
            config.history.max_items = 100.;
        });
        cx.update(|cx| crate::state::set_test_state(cx, store.clone()));
        let (settings, cx) =
            cx.add_window_view(|_, cx| SettingsWindow::new(store.clone(), Category::General, cx));
        cx.update(|_, cx| {
            settings.update(cx, |settings, cx| {
                settings.search.update(cx, |search, cx| {
                    search.set_value("Maximum items");
                    cx.notify();
                });
            });
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        let track = cx.debug_bounds("general.historyMaxItems").unwrap();
        cx.simulate_click(track.center(), gpui::Modifiers::none());
        let start = store.get().history.max_items;

        cx.simulate_keystrokes("right");
        assert_eq!(store.get().history.max_items, start + 10.);
        cx.simulate_keystrokes("left");
        assert_eq!(store.get().history.max_items, start);
    }

    #[herogpui::test]
    fn storage_path_tooltips_keep_distinct_accessibility_ids(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
        store.update(|config| {
            config.storage.screenshots_path = "/tmp/screenshots".into();
            config.storage.recordings_path = "/tmp/recordings".into();
        });
        cx.update(|cx| crate::state::set_test_state(cx, store.clone()));
        let (_, cx) = herogpui::test::open_window(cx, |_, cx| {
            SettingsWindow::new(store, Category::Storage, cx)
        });
        cx.activate_test_a11y();
        cx.refresh().unwrap();
        cx.run_until_parked();

        let tree = cx.test_a11y_tree().expect("accessibility tree");
        let bounds = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Choose folder"))
            .and_then(|(_, node)| node.bounds())
            .expect("Choose folder bounds");
        let scale = cx.update(|window, _| window.scale_factor());
        let center = gpui::point(
            px(((bounds.x0 + bounds.x1) / 2.0 / f64::from(scale)) as f32),
            px(((bounds.y0 + bounds.y1) / 2.0 / f64::from(scale)) as f32),
        );
        cx.simulate_mouse_move(center, None, gpui::Modifiers::none());
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(1700));
        cx.refresh().unwrap();
        cx.run_until_parked();

        let tree = cx.test_a11y_tree().expect("accessibility tree");
        let tooltips = tree
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == gpui::accesskit::Role::Tooltip)
            .count();
        assert_eq!(
            tooltips, 1,
            "one trigger must open exactly one tooltip, got {tooltips}"
        );
    }

    #[herogpui::test]
    fn settings_heading_reserves_native_window_controls(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let store =
            std::sync::Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
        cx.update(|cx| crate::state::set_test_state(cx, store.clone()));
        let (_, cx) = cx.add_window_view(|_, cx| SettingsWindow::new(store, Category::General, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let title = cx.debug_bounds("settings-title").unwrap();
        let expected = if cfg!(target_os = "macos") {
            80.0
        } else {
            16.0 + crate::ui::window_controls::drag_area_leading_inset()
        };
        assert_eq!(title.left(), px(expected));
        assert!(title.bottom() <= px(chrome::TITLE_BAR_HEIGHT));
        let content_drag = cx.debug_bounds("content-title-drag-strip").unwrap();
        assert_eq!(content_drag.left(), px(SIDEBAR_WIDTH));
        assert_eq!(content_drag.top(), px(0.0));
    }

    fn open_about(
        cx: &mut gpui::TestAppContext,
    ) -> (tempfile::TempDir, gpui::WindowHandle<SettingsWindow>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let store =
            Arc::new(ConfigStore::load_at(dir.path().join("config.json")).expect("load config"));
        cx.update(|cx| crate::state::set_test_state(cx, store.clone()));
        let window = cx.add_window(|_, cx| SettingsWindow::new(store, Category::About, cx));
        cx.update(|cx| remember(WindowKind::Settings, window.into(), cx));
        (dir, window)
    }

    #[herogpui::test]
    fn checking_for_updates_from_about_survives_a_found_update(cx: &mut gpui::TestAppContext) {
        let (_dir, window) = open_about(cx);

        window
            .update(cx, |settings, _, cx| {
                settings.check_for_updates_with(cx, || crate::update::available("9.9.9"))
            })
            .unwrap();
        cx.run_until_parked();

        let status = cx.update(|cx| crate::update::current_status(cx));
        assert!(
            !matches!(
                status,
                crate::update::Status::Checking | crate::update::Status::Available { .. }
            ),
            "a found update must move on to the download, got {status:?}"
        );
        assert!(
            cx.update(|cx| is_open(WindowKind::Settings, cx)),
            "the settings window must stay registered"
        );
    }

    #[herogpui::test]
    fn the_download_button_starts_the_download_from_inside_the_window(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_dir, window) = open_about(cx);
        cx.update(|cx| {
            crate::state::update_cell(cx)
                .lock()
                .expect("update cell")
                .publish(crate::update::available("9.9.9"))
        });

        window
            .update(cx, |settings, _, cx| settings.download_update(cx))
            .unwrap();

        let status = cx.update(|cx| crate::update::current_status(cx));
        assert!(
            matches!(
                status,
                crate::update::Status::Downloading { progress: 0.0, .. }
            ),
            "the button must start the download, got {status:?}"
        );
        assert!(
            cx.update(|cx| is_open(WindowKind::Settings, cx)),
            "the settings window must stay registered"
        );
        cx.run_until_parked();
    }

    #[herogpui::test]
    fn settings_about_release_notes_scrolls_before_settings_page(cx: &mut gpui::TestAppContext) {
        let (_dir, window) = open_about(cx);
        let notes = (0..40)
            .map(|i| format!("Line {i}: release note detail"))
            .collect::<Vec<_>>()
            .join("\n");
        let any_window: gpui::AnyWindowHandle = window.into();
        window
            .update(cx, |settings, _, cx| {
                settings
                    .update
                    .lock()
                    .unwrap()
                    .publish(crate::update::Status::Available {
                        version: "9.9.9".into(),
                        artifact: crate::update::Artifact {
                            name: "a".into(),
                            url: "not a url".into(),
                            size: 0,
                        },
                        sha512: "s".into(),
                        notes: Some(notes),
                    });
                cx.notify();
            })
            .unwrap();
        cx.simulate_window_resize(any_window, gpui::size(px(800.0), px(420.0)));
        cx.update_window(any_window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.run_until_parked();
        cx.update_window(any_window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();

        let (notes_scroll, content_scroll) = window
            .read_with(cx, |settings, _| {
                (
                    settings.release_notes_scroll.clone(),
                    settings.content_scroll.clone(),
                )
            })
            .unwrap();
        assert!(notes_scroll.max_offset().y > px(0.0));
        assert!(content_scroll.max_offset().y > px(0.0));
        let visible = notes_scroll.bounds().intersect(&content_scroll.bounds());
        assert!(!visible.is_empty());
        let target = visible.center();

        let dispatch = |cx: &mut gpui::TestAppContext, dy: f32| {
            cx.update_window(any_window, |_, window, cx| {
                window.dispatch_event(
                    gpui::ScrollEvent {
                        position: target,
                        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(dy))),
                        touch_phase: gpui::TouchPhase::Moved,
                        source: gpui::ScrollSource::Pointer,
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
                window.draw(cx).clear(cx);
            })
            .unwrap();
        };

        dispatch(cx, -60.0);
        assert_eq!(notes_scroll.offset().y, px(-60.0));
        assert_eq!(content_scroll.offset().y, px(0.0));

        let remaining = notes_scroll.max_offset().y + notes_scroll.offset().y;
        dispatch(cx, -(f32::from(remaining) + 40.0));
        assert_eq!(notes_scroll.offset().y, -notes_scroll.max_offset().y);
        assert_eq!(content_scroll.offset().y, px(0.0));

        dispatch(cx, -40.0);
        assert_eq!(notes_scroll.offset().y, -notes_scroll.max_offset().y);
        assert_eq!(content_scroll.offset().y, px(-40.0));
    }

    #[herogpui::test]
    fn removing_rest_header_clears_cached_fields_and_shifts_remaining(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
        store.update(|config| {
            config.cloud.rest.headers = vec![
                crate::config::schema::RestHeader {
                    key: "X-First".into(),
                    value: "1".into(),
                },
                crate::config::schema::RestHeader {
                    key: "X-Second".into(),
                    value: "2".into(),
                },
            ];
        });
        cx.update(|cx| crate::state::set_test_state(cx, store.clone()));
        let (settings, cx) =
            cx.add_window_view(|_, cx| SettingsWindow::new(store.clone(), Category::Cloud, cx));
        cx.update(|_, cx| {
            settings.update(cx, |settings, cx| {
                let _ = settings.rest_header_fields(0, cx);
                let _ = settings.rest_header_fields(1, cx);
                assert!(settings.fields.contains_key("cloud.rest.headers.0.key"));
                assert!(settings.fields.contains_key("cloud.rest.headers.1.key"));
                settings.remove_rest_header(0, cx);
                assert!(settings
                    .fields
                    .keys()
                    .all(|key| !key.starts_with("cloud.rest.headers.")));
                assert_eq!(settings.config.cloud.rest.headers.len(), 1);
                assert_eq!(settings.config.cloud.rest.headers[0].key, "X-Second");
                assert_eq!(settings.config.cloud.rest.headers[0].value, "2");
            });
        });
    }

    #[herogpui::test]
    fn leaving_devices_category_stops_active_device_tests(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ConfigStore::load_at(dir.path().join("config.json")).unwrap());
        cx.update(|cx| crate::state::set_test_state(cx, store.clone()));
        let (settings, cx) =
            cx.add_window_view(|_, cx| SettingsWindow::new(store, Category::Devices, cx));
        cx.update(|_, cx| {
            crate::system::device_test::set_active_for_test(true, true);
            settings.update(cx, |settings, cx| {
                settings.select_category(Category::General, cx);
                assert_eq!(settings.active, Category::General);
                assert!(!crate::system::device_test::mic_active());
                assert!(!crate::system::device_test::camera_active());
            });
        });
    }
}

impl SettingsWindow {
    /// `handleDownloadUpdate`: the About button's fallback if auto-download
    /// has not already moved the cell off `Available`.
    pub fn download_update(&mut self, cx: &mut Context<Self>) {
        crate::update::start_download(cx);
        cx.notify();
    }

    /// `quitAndInstall`: hand over to the installer, then leave -- NSIS cannot
    /// replace a binary that is still running.
    pub fn install_update(&mut self, cx: &mut Context<Self>) {
        let crate::update::Status::Ready { installer, .. } = self.update_status() else {
            return;
        };
        match crate::update::launch_installer(&installer) {
            Ok(()) => crate::intents::dispatch(crate::system::tray::Intent::Quit, None, cx),
            Err(message) => {
                if let Ok(mut cell) = self.update.lock() {
                    cell.publish(crate::update::Status::Error { message });
                }
                cx.notify();
            }
        }
    }
}
