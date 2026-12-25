pub mod data_editor;
mod drawing_actions;
pub mod drawing_overlay;
pub mod drawing_paint;
mod export_controller;
mod focus_picker;
mod layout;
pub mod looks;
mod media;
pub mod model;
pub mod panel_kit;
pub mod panels;
mod playback;
pub mod preview;
mod preview_controller;
mod preview_stage;
mod project_actions;
mod shortcuts;
pub mod sidebar;
pub mod styles;
mod subtitle_actions;
pub mod subtitle_editor;
pub mod timeline;
mod timeline_actions;
pub mod title_bar;
mod view;

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
const EXPORT_COMPLETION_MS: u64 = 3000;
const COPY_FEEDBACK_MS: u64 = 2000;
const PROGRESS_TWEEN_MS: u64 = 300;
const PREVIEW_INSET: f32 = 16.0;
const UNDO_HISTORY_LIMIT: usize = 100;
const FRAME_STEP: f64 = 1.0 / 30.0;
const LAST_FRAME_EPSILON: f64 = 0.01;
const SIDEBAR_ANIMATION_DURATION: Duration = Duration::from_millis(180);
const VIDEO_EDITOR_DEFAULT_WIDTH: f32 = 1280.0;
const VIDEO_EDITOR_DEFAULT_HEIGHT: f32 = 800.0;
const VIDEO_EDITOR_MIN_WIDTH: f32 = 1200.0;
const VIDEO_EDITOR_MIN_HEIGHT: f32 = 750.0;
const VIDEO_EDITOR_WORK_AREA_GAP: f32 = 20.0;

pub(super) use std::cell::{Cell, RefCell};
pub(super) use std::path::{Path, PathBuf};
pub(super) use std::rc::Rc;
pub(super) use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
pub(super) use std::sync::Arc;
pub(super) use std::time::Duration;

use layout::{should_persist_video_editor_size, video_editor_window_geometry};
use media::{first_frame_duration, materialize_builtin_audio_tracks, subtitle_summary};
use playback::PlaybackClock;
use preview_stage::{InspectorSidebarView, PreviewStageView, PreviewStatus};

pub(super) use gpui::{
    canvas, div, img, prelude::*, px, size, App, Bounds, Context, DispatchPhase, Entity,
    FocusHandle, Focusable, KeyDownEvent, Render, ScrollHandle, SharedString, Styled, Window,
};
pub(super) use herogpui::gpui;

pub(super) use crate::editor::annotations::Annotation;
pub(super) use crate::editor::background::{self, PreviewState};
pub(super) use crate::editor::options::EditorOption;
pub(super) use crate::theme::vars::active_theme;
pub(super) use crate::ui::confirmation::{self, Confirmation, ConfirmationTone};
pub(super) use crate::ui::icon::icon_element;
pub(super) use crate::ui::menu::MenuHandle;
pub(super) use crate::video::composition::segments as timeline_segments;
#[cfg(test)]
pub(super) use crate::video::preview_budget::PREVIEW_QUALITY_RAISE_FRAMES;
pub(super) use crate::video::preview_budget::{
    active_preview_budget, adjust_preview_quality, playback_tick, preview_max_dimensions,
    INITIAL_PREVIEW_QUALITY,
};
pub(super) use crate::video::project;
pub(super) use crate::windows::registry::{self, WindowKind as RegistryKind};
pub(super) use crate::windows::video_editor::model::VideoEditorState;
pub(super) use crate::windows::video_editor::sidebar::SidebarTab;
pub(super) use crate::windows::video_editor::timeline::edit;
pub(super) use crate::windows::video_editor::timeline::tracks::{Track, TrackKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragMode {
    Move,
    ResizeStart,
    ResizeEnd,
}

#[derive(Clone, Debug)]
pub struct ClipDrag {
    pub kind: TrackKind,
    pub id: SharedString,
    pub mode: DragMode,
    pub grab_offset: f64,
}

#[derive(Clone, Debug)]
pub struct ReorderDrag {
    pub id: SharedString,
    pub drop_index: usize,
    pub origin_x: f32,
    pub dragging: bool,
}

#[derive(Clone, Debug)]
pub struct DrawDrag {
    pub kind: TrackKind,
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TranscriptionStatus {
    #[default]
    Idle,
    Downloading(u8),
    Generating(u8),
    Failed(String),
}

enum TranscriptionEvent {
    Download(u8),
    Generate(u8),
    Finished(Result<usize, String>),
}

#[derive(Clone, PartialEq)]
struct UndoEntry {
    state: VideoEditorState,
    subtitles: Option<crate::video::sidecars::SubtitleData>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SidecarPresence {
    cursor: bool,
    camera: bool,
    keyboard: bool,
    mic: bool,
}

impl SidecarPresence {
    fn probe(path: Option<&Path>) -> Self {
        let Some(path) = path else {
            return Self::default();
        };
        Self {
            cursor: project::cursor_path(path).is_file(),
            camera: project::camera_video_path(path).is_file(),
            keyboard: project::keys_path(path).is_file(),
            mic: project::mic_audio_path(path).is_file(),
        }
    }
}

pub struct VideoEditorWindow {
    path: Option<PathBuf>,
    sidecars: SidecarPresence,
    state: VideoEditorState,
    subtitles: Option<crate::video::sidecars::SubtitleData>,
    camera_segments_initialized: bool,
    history: Vec<UndoEntry>,
    future: Vec<UndoEntry>,
    pixels_per_second: f32,
    playhead: f64,
    is_playing: bool,
    is_scrubbing: bool,
    is_cut_tool_active: bool,
    is_exporting: bool,
    is_file_dialog_open: bool,
    confirmation: Option<Confirmation>,
    export_progress: f32,
    selected_clip: Option<SharedString>,
    menu: MenuHandle,
    save_generation: u64,
    saved_generation: u64,
    subtitle_save_generation: u64,
    subtitle_saved_generation: u64,
    ruler_scroll: ScrollHandle,
    tracks_scroll: ScrollHandle,
    pane_scroll: ScrollHandle,
    sidebar_scroll_tab: SidebarTab,
    panel_scroll: ScrollHandle,
    export_scroll: ScrollHandle,
    timeline_height: f32,
    timeline_resize: Option<(f32, f32)>,
    focus_handle: FocusHandle,
    source: Option<preview::Handle>,
    source_frame_rate: f64,
    has_system_audio: Option<bool>,
    preview_status: PreviewStatus,
    preview_image: Option<Arc<gpui::RenderImage>>,
    preview_surface_id: gpui::ImageId,
    preview_surface_revision: Arc<std::sync::atomic::AtomicU64>,
    preview_stage: Entity<PreviewStageView>,
    inspector_sidebar: Entity<InspectorSidebarView>,
    skip_next_sidebar_notify: Cell<bool>,
    compose_in_flight: bool,
    preview_frame_cancellation: Option<smol::channel::Sender<()>>,
    preview_camera_wait: Option<smol::channel::Sender<()>>,
    queued_frame: Option<f64>,
    preview_frame_generation: u64,
    preview_quality: usize,
    preview_fast_frames: u16,
    preview_state_in_flight: bool,
    preview_state_queued: bool,
    preview_commit_pending: bool,
    playback_clock: Option<PlaybackClock>,
    playback_task: Option<gpui::Task<()>>,
    desired_playback_active: Arc<AtomicBool>,
    preview_audio: crate::video::preview_audio::PreviewAudio,
    audio_generation: u64,
    scrub_audio_generation: u64,
    export_progress_permille: Arc<AtomicU32>,
    export_cancelled: Arc<AtomicBool>,
    export_started_at: Option<std::time::Instant>,
    export_remaining: Option<f64>,
    clip_drag: Option<ClipDrag>,
    reorder_drag: Option<ReorderDrag>,
    draw_drag: Option<DrawDrag>,
    preview_playhead: Option<f64>,
    subtitle_count: usize,
    cursor_summary: Option<SharedString>,
    subtitle_summary: Option<SharedString>,
    subtitle_editor: subtitle_editor::SubtitleEditorState,
    data_editor: Option<data_editor::DataEditor>,
    transcription: TranscriptionStatus,
    transcription_model: String,
    transcription_prompt: String,
    transcription_cancel: Option<Arc<crate::video::transcription::CancelSignal>>,
    prompt_field: Entity<herogpui::components::InputState>,
    rename_field: Entity<herogpui::components::InputState>,
    rename_error: Option<SharedString>,
    path_copied_at: Option<std::time::Instant>,
    url_copied_at: Option<std::time::Instant>,
    export_error: Option<SharedString>,
    export_completed_at: Option<std::time::Instant>,
    displayed_progress: f32,
    upload_to_cloud: bool,
    cloud_upload: crate::cloud::UploadState,
    uploaded_url: Option<String>,
    drawing_tools: styles::DrawingToolSettings,
    drawing_stroke: Option<drawing_overlay::Stroke>,
    draft_redact_preview: Option<drawing_paint::RedactPreview>,
    timeline_id_seed: u64,
    drawing_text_field: Entity<herogpui::components::InputState>,
    preview_bounds: drawing_overlay::BoundsCell,
    preview_viewport_physical: Rc<RefCell<Option<(u32, u32)>>>,
    composition_size: Option<(f64, f64)>,
    sidebar_width: f32,
    sidebar_resize: Option<(f32, f32)>,
    sidebar_animation_generation: u64,
    sidebar_closing: bool,
    bounds_sub: Option<gpui::Subscription>,
    preview_visibility_sub: Option<gpui::Subscription>,
    preview_activation_sub: Option<gpui::Subscription>,
    preview_window_active: bool,
    preview_window_hidden: bool,
    refresh_preview_on_show: bool,
    desktop_wallpaper_source: Option<String>,
    desktop_wallpaper_preview: Option<PreviewState>,
    keyboard_demo: Option<std::sync::Arc<AtomicBool>>,
    gesture_snapshot: Option<VideoEditorState>,
    music_session: Option<crate::video::music_retention::MusicRetentionSession>,
}

impl VideoEditorWindow {
    pub fn open(cx: &mut App, path: Option<String>) {
        Self::open_with_focus(cx, path, true);
    }

    pub fn open_with_focus(cx: &mut App, path: Option<String>, focus: bool) {
        if let Some(existing) = registry::handle(RegistryKind::VideoEditor, cx) {
            if !focus {
                return;
            }
            let Some(requested) = path.as_deref() else {
                let _ = existing.update(cx, |_, window, _| window.activate_window());
                return;
            };
            let requested_path = PathBuf::from(requested);
            let Some(existing_editor) = existing.downcast::<Self>() else {
                let _ = existing.update(cx, |_, window, _| window.activate_window());
                return;
            };
            let action = existing_editor
                .update(cx, |editor, window, _| {
                    if editor.path.as_ref() == Some(&requested_path) {
                        window.activate_window();
                        return Ok(false);
                    }
                    if editor.is_file_dialog_open {
                        window.activate_window();
                        return Err("dialog_open");
                    }
                    if editor.is_exporting {
                        window.activate_window();
                        return Err("exporting");
                    }
                    if !editor.flush_pending_state() {
                        window.activate_window();
                        return Err("save_failed");
                    }
                    editor.teardown_for_close(window);
                    window.remove_window();
                    Ok(true)
                })
                .unwrap_or(Ok(true));
            match action {
                Ok(false) => return,
                Err("dialog_open") => {
                    crate::windows::toast::Toast::show(
                        cx,
                        "Dialog open",
                        "Close the open file dialog before opening another recording",
                    );
                    return;
                }
                Err("exporting") => {
                    crate::windows::toast::Toast::show(
                        cx,
                        "Export in progress",
                        "Finish or cancel the active export before opening another recording",
                    );
                    return;
                }
                Err(_) => {
                    crate::windows::toast::Toast::show(
                        cx,
                        "Could not switch recordings",
                        "Could not save changes to the open recording",
                    );
                    return;
                }
                Ok(true) => {
                    registry::forget(RegistryKind::VideoEditor, cx);
                }
            }
        }
        registry::open_or_activate(RegistryKind::VideoEditor, cx, move |cx| {
            let music_session = match path.as_deref() {
                Some(path) => match crate::video::music_retention::MusicRetentionSession::open(
                    PathBuf::from(path).as_path(),
                ) {
                    Ok(session) => session,
                    Err(error) => {
                        crate::windows::toast::Toast::show(
                            cx,
                            "Could not open recording",
                            format!("The recording's music files are in use: {error}"),
                        );
                        return None;
                    }
                },
                None => None,
            };
            let display = cx
                .primary_display()
                .or_else(|| cx.displays().into_iter().next());
            let work_area = display
                .as_ref()
                .map(|display| crate::system::work_area::work_area(display.as_ref()))
                .unwrap_or(Bounds {
                    origin: gpui::point(px(0.0), px(0.0)),
                    size: size(
                        px(VIDEO_EDITOR_DEFAULT_WIDTH),
                        px(VIDEO_EDITOR_DEFAULT_HEIGHT),
                    ),
                });
            let (bounds, min_size) = video_editor_window_geometry(
                work_area,
                crate::config::window_state::get(crate::config::window_state::VIDEO_EDITOR),
            );
            let bounds = display
                .as_ref()
                .map(|display| {
                    crate::system::work_area::local_window_bounds(bounds, display.as_ref())
                })
                .unwrap_or(bounds);
            let mut options = crate::windows::app_window_options_with_lights(
                bounds,
                Some(min_size),
                crate::ui::chrome::EDITOR_TRAFFIC_LIGHTS,
            );
            options.focus = focus;
            options.display_id = display.map(|display| display.id());
            cx.open_window_sync(options, |window, cx| {
                let view = cx.new(|cx| {
                    let mut editor = Self::new(path.map(PathBuf::from), music_session, cx);
                    editor.load_preview(cx);
                    editor.request_audio_sync(cx);
                    editor
                });
                let close_warning = Rc::new(Cell::new(false));
                Self::guard_close(window, cx, view.downgrade(), move |cx| {
                    if close_warning.replace(true) {
                        return;
                    }
                    let close_warning = close_warning.clone();
                    cx.spawn(async move |_| {
                        crate::system::dialog::alert(
                            rfd::MessageLevel::Error,
                            "Could not close video editor",
                            "Finish the open file dialog and check that the recording folder is writable, then try closing again.",
                        )
                        .await;
                        close_warning.set(false);
                    })
                    .detach();
                });
                view.update(cx, |editor, cx| {
                    editor.preview_window_hidden = !window.is_visible();
                    editor.preview_window_active = window.is_window_active();
                    editor.preview_activation_sub = Some(cx.observe_window_activation(
                        window,
                        |editor, window, _| {
                            editor.preview_window_active = window.is_window_active();
                            editor.release_inactive_preview_buffers();
                        },
                    ));
                    editor.preview_visibility_sub = Some(cx.observe_window_visibility(
                        window,
                        |editor, visibility, _, cx| {
                            editor.set_preview_window_hidden(!visibility.is_visible(), cx);
                        },
                    ));
                    let mut last_size = window.bounds().size;
                    editor.bounds_sub =
                        Some(cx.observe_window_bounds(window, move |_, window, _| {
                            if !should_persist_video_editor_size(
                                &mut last_size,
                                window.bounds().size,
                                window.is_maximized(),
                            ) {
                                return;
                            }
                            let size = window.bounds().size;
                            crate::config::window_state::set(
                                crate::config::window_state::VIDEO_EDITOR,
                                f32::from(size.width),
                                f32::from(size.height),
                            );
                        }));
                });
                let focus = view.read(cx).focus_handle.clone();
                window.focus(&focus, cx);
                crate::system::native::register_dock_window(window.window_handle().window_id(), cx);
                view
            })
            .ok()
            .map(Into::into)
        });
    }

    pub(super) fn new(
        path: Option<PathBuf>,
        music_session: Option<crate::video::music_retention::MusicRetentionSession>,
        cx: &mut Context<Self>,
    ) -> Self {
        let has_saved_state = path
            .as_deref()
            .is_some_and(|path| crate::video::project::editor_state_path(path).is_file());
        let (mut state, camera_segments_initialized) = path
            .as_deref()
            .map(model::load_state_with_camera_segments_presence)
            .unwrap_or_default();
        if !has_saved_state {
            let recording = crate::state::state(cx).config.get().recording;
            state.camera_style.mirrored = recording.camera.flipped;
            if recording.auto_zoom {
                if let Some(cursor_data) = path
                    .as_deref()
                    .and_then(crate::video::sidecars::load_cursor)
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
        }
        styles::normalize_export_settings(&mut state.export_settings);
        let pixels_per_second = state
            .timeline_zoom
            .map(|value| timeline::clamp_zoom(value as f32))
            .unwrap_or(timeline::DEFAULT_PIXELS_PER_SECOND);
        let timeline_height = state
            .ui
            .timeline_height
            .map(|value| timeline::clamp_pane_height(value as f32))
            .unwrap_or_else(timeline::default_pane_height);
        if let Some(project) = path.as_deref() {
            materialize_builtin_audio_tracks(
                &mut state,
                project,
                !cfg!(any(target_os = "macos", target_os = "linux")),
            );
        }
        let initial_name = path
            .as_deref()
            .map(model::project_display_name)
            .unwrap_or_else(|| "Untitled".to_string());
        let rename_field =
            cx.new(|cx| herogpui::components::InputState::with_value(cx, initial_name));
        let sidebar_scroll_tab = SidebarTab::parse(&state.ui.sidebar_tab);
        let subtitles = path
            .as_deref()
            .and_then(crate::video::sidecars::load_subtitle);
        let subtitle_count = subtitles
            .as_ref()
            .map(|data| data.segments.len())
            .unwrap_or(0);
        let subtitle_summary = subtitles
            .as_ref()
            .map(|data| SharedString::from(subtitle_summary(data)));
        let mut subtitle_editor = subtitle_editor::SubtitleEditorState::default();
        subtitle_editor.sync(subtitles.as_ref(), true, cx);
        let sidecars = SidecarPresence::probe(path.as_deref());
        let preview_stage = cx.new(|_| PreviewStageView::new(path.clone()));
        let editor = cx.entity();
        let inspector_sidebar = cx.new(|cx| InspectorSidebarView::new(editor, cx));
        Self {
            path,
            sidecars,
            state,
            subtitles,
            camera_segments_initialized,
            history: Vec::new(),
            future: Vec::new(),
            pixels_per_second,
            playhead: 0.0,
            is_playing: false,
            is_scrubbing: false,
            is_cut_tool_active: false,
            is_exporting: false,
            is_file_dialog_open: false,
            confirmation: None,
            export_progress: 0.0,
            selected_clip: None,
            menu: MenuHandle::new(),
            save_generation: 0,
            saved_generation: 0,
            subtitle_save_generation: 0,
            subtitle_saved_generation: 0,
            ruler_scroll: ScrollHandle::new(),
            tracks_scroll: ScrollHandle::new(),
            pane_scroll: ScrollHandle::new(),
            sidebar_scroll_tab,
            panel_scroll: ScrollHandle::new(),
            export_scroll: ScrollHandle::new(),
            timeline_height,
            timeline_resize: None,
            focus_handle: cx.focus_handle(),
            source: None,
            source_frame_rate: 60.0,
            has_system_audio: None,
            preview_status: PreviewStatus::Idle,
            preview_image: None,
            preview_surface_id: gpui::RenderImage::allocate_id(),
            preview_surface_revision: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            preview_stage,
            inspector_sidebar,
            skip_next_sidebar_notify: Cell::new(false),
            compose_in_flight: false,
            preview_frame_cancellation: None,
            preview_camera_wait: None,
            queued_frame: None,
            preview_frame_generation: 0,
            preview_quality: INITIAL_PREVIEW_QUALITY,
            preview_fast_frames: 0,
            preview_state_in_flight: false,
            preview_state_queued: false,
            preview_commit_pending: false,
            playback_clock: None,
            playback_task: None,
            desired_playback_active: Arc::new(AtomicBool::new(false)),
            preview_audio: crate::video::preview_audio::PreviewAudio::new(),
            audio_generation: 0,
            scrub_audio_generation: 0,
            export_progress_permille: Arc::new(AtomicU32::new(0)),
            export_cancelled: Arc::new(AtomicBool::new(false)),
            export_started_at: None,
            export_remaining: None,
            clip_drag: None,
            reorder_drag: None,
            draw_drag: None,
            preview_playhead: None,
            gesture_snapshot: None,
            subtitle_count,
            cursor_summary: None,
            subtitle_summary,
            subtitle_editor,
            data_editor: None,
            transcription: TranscriptionStatus::Idle,
            transcription_model: "base".to_string(),
            transcription_prompt: String::new(),
            transcription_cancel: None,
            prompt_field: cx.new(|cx| herogpui::components::InputState::new(cx)),
            rename_field,
            rename_error: None,
            path_copied_at: None,
            url_copied_at: None,
            export_error: None,
            export_completed_at: None,
            displayed_progress: 0.0,
            upload_to_cloud: false,
            cloud_upload: crate::cloud::UploadState::Idle,
            uploaded_url: None,
            drawing_tools: styles::DrawingToolSettings::default(),
            drawing_stroke: None,
            draft_redact_preview: None,
            timeline_id_seed: 0,
            drawing_text_field: cx.new(|cx| herogpui::components::InputState::new(cx)),
            preview_bounds: Rc::new(RefCell::new(None)),
            preview_viewport_physical: Rc::new(RefCell::new(None)),
            composition_size: None,
            sidebar_width: crate::ui::chrome::VIDEO_SIDEBAR_WIDTH,
            sidebar_resize: None,
            sidebar_animation_generation: 0,
            sidebar_closing: false,
            bounds_sub: None,
            preview_visibility_sub: None,
            preview_activation_sub: None,
            preview_window_active: true,
            preview_window_hidden: false,
            refresh_preview_on_show: false,
            desktop_wallpaper_source: None,
            desktop_wallpaper_preview: None,
            keyboard_demo: None,
            music_session,
        }
    }

    #[cfg(any(test, feature = "parity"))]
    pub fn new_for_test(path: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let session = path.as_deref().and_then(|path| {
            crate::video::music_retention::MusicRetentionSession::open(path)
                .ok()
                .flatten()
        });
        Self::new(path, session, cx)
    }

    #[cfg(test)]
    pub fn open_tab_for_test(&mut self, tab: SidebarTab, cx: &mut Context<Self>) {
        self.state.ui.sidebar_open = true;
        self.state.ui.sidebar_tab = tab.id().to_string();
        cx.notify();
    }
    pub(super) fn teardown_for_close(&mut self, window: &mut Window) {
        if self.is_exporting {
            self.export_cancelled.store(true, Ordering::Relaxed);
        }
        if let Some(cancel) = self.transcription_cancel.take() {
            cancel.cancel();
        }
        if let Some(flag) = self.keyboard_demo.take() {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(image) = self.preview_image.take() {
            let _ = window.drop_image(image);
        }
        if let Some(preview) = self.draft_redact_preview.take() {
            let _ = window.drop_image(preview.image);
        }
        self.source = None;
        self.preview_audio = crate::video::preview_audio::PreviewAudio::new();
    }
}

impl Drop for VideoEditorWindow {
    fn drop(&mut self) {
        self.export_cancelled.store(true, Ordering::Relaxed);
        if let Some(cancel) = self.transcription_cancel.take() {
            cancel.cancel();
        }
        if let Some(flag) = self.keyboard_demo.take() {
            flag.store(true, Ordering::Relaxed);
        }
        let saved = self.flush_pending_state();
        self.source = None;
        self.preview_image = None;
        self.draft_redact_preview = None;
        if let Some(session) = self.music_session.take() {
            if saved {
                let _ = session.close();
            } else {
                drop(session);
            }
        }
        crate::system::memory::reclaim_idle_memory();
    }
}

#[cfg(test)]
mod window_geometry_tests;

#[cfg(test)]
mod keyboard_demo_tests;
