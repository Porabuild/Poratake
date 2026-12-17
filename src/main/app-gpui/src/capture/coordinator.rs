//! Capture coordinator — a long-lived entity that owns the capture pipeline
//! so work started by short-lived windows (the area overlay) survives their
//! removal and can still open follow-up UI on the main thread.

use gpui::{AnyWindowHandle, Context, Entity, WeakEntity};
use herogpui::gpui;
use poratake_daemon_common::contract::{ScrollCaptureStartRequest, ScrollSpeed};
use std::sync::Arc;

use crate::capture::desktop_icons::CaptureHide;
use crate::capture::intent::CaptureIntent;
use crate::capture::{
    capture_screenshot_to_file, prepare_screenshot, publish_captured_screenshot, uuid_simple,
    CachedCaptureReservation, CaptureService, DisplayCapture,
};
use crate::config::shortcuts::ScreenshotConfig;

pub struct Coordinator {
    pub service: CaptureService,
    pending_attach: Option<PendingEditorAttach>,
    analysis_generation: u64,
    clipboard_generation: u64,
    pending_capture_history: Option<smol::channel::Receiver<()>>,
    #[cfg(feature = "parity")]
    pending_analyses: usize,
}

pub(crate) struct CaptureHistoryWrite {
    previous: Option<smol::channel::Receiver<()>>,
    finished: smol::channel::Sender<()>,
    max_items: usize,
}

impl CaptureHistoryWrite {
    pub(crate) fn reserve(max_items: usize, cx: &mut gpui::App) -> Self {
        let (finished, receiver) = smol::channel::bounded(1);
        let previous = crate::state::coordinator(cx).update(cx, |coordinator, _| {
            coordinator.pending_capture_history.replace(receiver)
        });
        Self {
            previous,
            finished,
            max_items,
        }
    }

    pub(crate) async fn persist(
        self,
        item: crate::history_store::HistoryItem,
        cx: &mut gpui::AsyncApp,
    ) -> crate::history_store::AddOutcome {
        let Self {
            previous,
            finished,
            max_items,
        } = self;
        if let Some(previous) = previous {
            let _ = previous.recv().await;
        }
        let outcome = cx
            .background_executor()
            .spawn(async move { crate::history_store::add_item(item, max_items, true) })
            .await;
        drop(finished);
        outcome
    }
}

struct PendingEditorAttach {
    window: AnyWindowHandle,
    editor: WeakEntity<crate::editor::window::EditorWindow>,
    edge: crate::editor::layers::Edge,
}

enum ScrollFinishEvent {
    Prepared(std::path::PathBuf),
    RequestSent,
    Completed(anyhow::Result<()>),
    Cancelled(Result<(), String>),
}

#[cfg(feature = "parity")]
static SCROLL_RETRYABLE_FINISH_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(feature = "parity")]
static FAIL_NEXT_SCROLL_CANCEL_THREAD_SPAWN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(feature = "parity")]
static FAIL_NEXT_SCROLL_FINISH_THREAD_SPAWN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(feature = "parity")]
pub(crate) fn scroll_retryable_finish_count() -> usize {
    SCROLL_RETRYABLE_FINISH_COUNT.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(feature = "parity")]
pub(crate) fn fail_next_scroll_cancel_thread_spawn(enabled: bool) {
    FAIL_NEXT_SCROLL_CANCEL_THREAD_SPAWN.store(enabled, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(feature = "parity")]
pub(crate) fn fail_next_scroll_finish_thread_spawn(enabled: bool) {
    FAIL_NEXT_SCROLL_FINISH_THREAD_SPAWN.store(enabled, std::sync::atomic::Ordering::SeqCst);
}

fn is_retryable_scroll_finish_error(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<crate::daemon::DaemonRpcError>()
        .is_some_and(|error| error.code == "STITCH_RETRYABLE")
}

impl Coordinator {
    pub fn new(service: CaptureService) -> Self {
        Self {
            service,
            pending_attach: None,
            analysis_generation: 0,
            clipboard_generation: 0,
            pending_capture_history: None,
            #[cfg(feature = "parity")]
            pending_analyses: 0,
        }
    }

    /// Captures a display-bound region and routes the pixels according to `intent`: the
    /// screenshot flows go to the library, the analysis flows hand a temp file
    /// to the daemon and delete it again.
    pub(crate) fn capture_area_reserved(
        &mut self,
        capture: DisplayCapture,
        intent: CaptureIntent,
        excluded_window_ids: Vec<i64>,
        reservation: Option<CachedCaptureReservation>,
        release_after: Option<u64>,
        hide: Option<Arc<CaptureHide>>,
        owner: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let should_hide = hide.is_none()
            && !matches!(intent, CaptureIntent::Timer | CaptureIntent::ScrollCapture)
            && crate::capture::desktop_icons::should_hide_for_capture(&self.service.config);
        let pending = crate::capture::desktop_icons::pending_transitions();
        let needs_restoration =
            hide.is_none() && crate::capture::desktop_icons::needs_restoration();
        if should_hide || !pending.is_empty() || needs_restoration {
            let transition = crate::capture::desktop_icons::track_transition();
            let service = self.service.clone();
            cx.spawn(async move |entity, cx| {
                for transition in pending {
                    let _ = transition.recv().await;
                }
                let stale = cx.update(|cx| {
                    crate::capture::desktop_icons::is_shutting_down()
                        || (intent == CaptureIntent::Screenshot
                            && owner.is_some_and(|owner| {
                                crate::capture::overlay::revision(cx) != owner
                            }))
                });
                if stale {
                    drop(transition);
                    let _ = entity.update(cx, |coordinator, cx| {
                        coordinator.capture_area_ready(
                            capture,
                            intent,
                            excluded_window_ids,
                            reservation,
                            release_after,
                            hide,
                            owner,
                            cx,
                        );
                    });
                    return;
                }
                let hide = if should_hide {
                    let capture_service = service.clone();
                    cx.background_executor()
                        .spawn(async move {
                            crate::capture::desktop_icons::hide_for_capture(
                                &capture_service.daemon,
                                &capture_service.config,
                            )
                        })
                        .await
                } else {
                    Ok(hide)
                };
                let (hide, mut failure) = match hide {
                    Ok(hide) => (hide, None),
                    Err(error) => (None, Some(error)),
                };
                if failure.is_none()
                    && hide.is_none()
                    && crate::capture::desktop_icons::needs_restoration()
                {
                    let daemon = service.daemon.clone();
                    let restored =
                        cx.background_executor()
                            .spawn(async move {
                                crate::capture::desktop_icons::restore_if_unowned(&daemon)
                            })
                            .await;
                    if !restored {
                        failure = Some("Could not restore desktop icons");
                    }
                }
                if let Some(error) = failure {
                    drop(transition);
                    let _ = entity.update(cx, |coordinator, cx| {
                        drop(reservation);
                        if intent == CaptureIntent::ScrollCapture {
                            crate::capture::overlay::release_scroll_selectors(owner, cx);
                        }
                        if let Some(generation) = release_after {
                            crate::capture::overlay::release_frozen_screen(generation, cx);
                        }
                        let stale = crate::capture::desktop_icons::is_shutting_down()
                            || (intent == CaptureIntent::Screenshot
                                && owner.is_some_and(|owner| {
                                    crate::capture::overlay::revision(cx) != owner
                                }));
                        if !stale {
                            if intent == CaptureIntent::EditorAttach {
                                coordinator.cancel_editor_attach(cx);
                            }
                            let title = match intent {
                                CaptureIntent::Ocr => "OCR Failed",
                                CaptureIntent::QrCode => "Scan Failed",
                                _ => "Capture Failed",
                            };
                            crate::windows::toast::Toast::show(cx, title, error);
                        }
                    });
                    return;
                }
                drop(transition);
                let _ = entity.update(cx, |coordinator, cx| {
                    coordinator.capture_area_ready(
                        capture,
                        intent,
                        excluded_window_ids,
                        reservation,
                        release_after,
                        hide,
                        owner,
                        cx,
                    );
                });
            })
            .detach();
            return;
        }
        self.capture_area_ready(
            capture,
            intent,
            excluded_window_ids,
            reservation,
            release_after,
            hide,
            owner,
            cx,
        );
    }

    fn capture_area_ready(
        &mut self,
        capture: DisplayCapture,
        intent: CaptureIntent,
        excluded_window_ids: Vec<i64>,
        reservation: Option<CachedCaptureReservation>,
        release_after: Option<u64>,
        hide: Option<Arc<CaptureHide>>,
        owner: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if crate::capture::desktop_icons::is_shutting_down()
            || (intent == CaptureIntent::Screenshot
                && owner.is_some_and(|owner| crate::capture::overlay::revision(cx) != owner))
        {
            drop(reservation);
            if intent == CaptureIntent::ScrollCapture {
                crate::capture::overlay::release_scroll_selectors(owner, cx);
            }
            if let Some(generation) = release_after {
                crate::capture::overlay::release_frozen_screen(generation, cx);
            }
            crate::capture::desktop_icons::release_for_capture(hide, cx);
            return;
        }
        if intent == CaptureIntent::EditorAttach {
            return self.attach_area(
                capture,
                excluded_window_ids,
                reservation,
                release_after,
                hide,
                cx,
            );
        }
        if !intent.saves_to_library() {
            return self.analyze_area(
                capture,
                intent,
                excluded_window_ids,
                reservation,
                release_after,
                hide,
                cx,
            );
        }
        if intent == CaptureIntent::Timer {
            return self.run_countdown(
                capture,
                excluded_window_ids,
                hide,
                owner.expect("timer selection owner"),
                cx,
            );
        }
        if intent == CaptureIntent::ScrollCapture {
            return self.run_scroll_capture(capture, excluded_window_ids, owner, hide, cx);
        }
        let service = self.service.clone();
        let resolve_destination = service.screenshot_destination();
        if preview_will_open(&service.config.get().screenshot) {
            crate::windows::capture_preview::CapturePreviewWindow::prewarm(cx);
        }
        let transition = hide
            .as_ref()
            .map(|_| crate::capture::desktop_icons::track_transition());

        let task = cx.background_executor().spawn(async move {
            let path = resolve_destination();
            let (result, released) =
                crate::capture::capture_then_release(&service, release_after, || {
                    capture_screenshot_to_file(&path, |temporary| {
                        service.capture_area_cached(
                            capture,
                            temporary,
                            reservation,
                            None,
                            excluded_window_ids,
                        )
                    })
                });
            drop(hide);
            drop(transition);
            (result, released)
        });

        cx.spawn(async move |_entity, cx| {
            let (result, released) = task.await;
            let result = cx.update(|cx| {
                crate::capture::complete_capture_release(result, release_after, released, cx)
            });
            match result {
                Ok(path) => finalize_capture(path, false, cx).await,
                Err(error) => show_capture_error(cx, "Capture Failed", &error.to_string()),
            }
        })
        .detach();
    }
}

fn read_png_bytes_for_clipboard(path: &std::path::Path) -> anyhow::Result<Vec<u8>> {
    let format = crate::render::images::ImageOutputFormat::from_path(path);
    if format == crate::render::images::ImageOutputFormat::Png {
        return Ok(std::fs::read(path)?);
    }
    let rgba = crate::render::images::open_rgba8(path)?;
    crate::render::images::encode_srgb_png(&rgba)
}

async fn finalize_capture(path: std::path::PathBuf, silent: bool, cx: &mut gpui::AsyncApp) {
    let (history, play_sound, screenshot) = cx.update(|cx| {
        let service = &cx.global::<crate::state::AppState>().service;
        let config = service.config.get();
        let history = config
            .history
            .enabled
            .then(|| CaptureHistoryWrite::reserve(config.history.max_items as usize, cx));
        (
            history,
            config.general.play_sound_on_screenshot,
            config.screenshot.clone(),
        )
    });

    if play_sound && !silent {
        cx.background_executor()
            .spawn(async {
                if let Err(error) =
                    crate::system::sound::play_asset(crate::system::sound::CAPTURE_SOUND)
                {
                    eprintln!("[sound] failed to play capture sound: {error}");
                }
            })
            .detach();
    }

    let copy = screenshot.capture_to_clipboard || screenshot.auto_copy_to_clipboard;
    let show_preview = preview_will_open(&screenshot);
    let (finalization, pending) = if show_preview && (history.is_some() || copy) {
        let (sender, receiver) = smol::channel::bounded(1);
        (Some(sender), Some(receiver))
    } else {
        (None, None)
    };
    if show_preview {
        cx.update(|cx| {
            crate::windows::capture_preview::CapturePreviewWindow::open_screenshot(
                cx,
                path.clone(),
                pending,
            );
        });
    } else {
        cx.update(crate::windows::capture_preview::CapturePreviewWindow::discard_idle);
    }
    let clipboard = copy.then(|| {
        let generation = cx.update(|cx| {
            crate::state::coordinator(cx).update(cx, |coordinator, _| {
                coordinator.clipboard_generation = coordinator.clipboard_generation.wrapping_add(1);
                coordinator.clipboard_generation
            })
        });
        let path = path.clone();
        let read = cx
            .background_executor()
            .spawn(async move { read_png_bytes_for_clipboard(&path) });
        (generation, read)
    });

    let editor = (!show_preview && !screenshot.capture_to_clipboard).then(|| {
        let path = path.to_string_lossy().into_owned();
        let source = path.clone();
        let image = cx.background_executor().spawn(async move {
            let result = crate::editor::window::PreparedScreenshot::open(&source);
            #[cfg(all(feature = "parity", target_os = "macos"))]
            if std::env::var_os("PORATAKE_NATIVE_SMOKE_DIRECT_EDITOR").is_some() {
                println!(
                    "NATIVE_SMOKE direct editor image prepared {}",
                    result.is_ok()
                );
            }
            result
        });
        (path, image)
    });

    if let Some(write) = history {
        let item = crate::history_store::HistoryItem {
            id: uuid_simple(),
            timestamp: chrono::Local::now().timestamp_millis(),
            original_path: path.to_string_lossy().to_string(),
            r#type: crate::history_store::HistoryItemType::Screenshot,
            editor_state: None,
            duration: None,
            pinned: false,
        };
        if let Some((title, message)) = write.persist(item, cx).await.warning("screenshot") {
            cx.update(|cx| {
                crate::windows::toast::Toast::show(cx, title, message);
            });
        }
    }

    if let Some((generation, read)) = clipboard {
        if let Ok(bytes) = read.await {
            cx.update(|cx| {
                let coordinator = crate::state::coordinator(cx);
                if coordinator.read(cx).clipboard_generation == generation {
                    crate::system::clipboard::ClipboardService::write_png(cx, bytes);
                    crate::system::memory::compact_heap();
                }
            });
        }
    }
    drop(finalization);
    if let Some((path, image)) = editor {
        let image = image.await;
        cx.update(|cx| {
            crate::open_editor_with_image(cx, &path, Some(Default::default()), image);
        });
    }
}

fn show_capture_error(cx: &mut gpui::AsyncApp, title: &'static str, body: &str) {
    let body = body.to_string();
    cx.update(|cx| {
        crate::windows::capture_preview::CapturePreviewWindow::discard_idle(cx);
        crate::windows::toast::Toast::show(cx, title, body);
    });
}

fn preview_will_open(config: &ScreenshotConfig) -> bool {
    config.show_preview && !config.capture_to_clipboard
}

fn restore_editor_window(window: AnyWindowHandle, cx: &mut gpui::App) {
    let _ = window.update(cx, |_, window, _| {
        crate::system::window_visibility::show(window);
        window.activate_window();
    });
}

impl Coordinator {
    pub(crate) fn has_pending_editor_attach(&self) -> bool {
        self.pending_attach.is_some()
    }

    /// Remembers which editor edge a pending attach capture belongs to. The
    /// editor hides itself before the overlay opens, so the frozen frame and
    /// the pixels both come out without it — the `screenshot:capture-for-editor`
    /// contract.
    pub fn begin_editor_attach(
        &mut self,
        window: AnyWindowHandle,
        editor: WeakEntity<crate::editor::window::EditorWindow>,
        edge: crate::editor::layers::Edge,
    ) {
        self.pending_attach = Some(PendingEditorAttach {
            window,
            editor,
            edge,
        });
    }

    /// Re-shows the editor after the attach overlay is dismissed without a
    /// selection. The `finally` branch of `screenshot:capture-for-editor`.
    pub fn cancel_editor_attach(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_attach.take() else {
            return;
        };
        restore_editor_window(pending.window, cx);
    }

    fn attach_area(
        &mut self,
        capture: DisplayCapture,
        excluded_window_ids: Vec<i64>,
        reservation: Option<CachedCaptureReservation>,
        release_after: Option<u64>,
        hide: Option<Arc<CaptureHide>>,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.pending_attach.take() else {
            drop(reservation);
            if let Some(generation) = release_after {
                crate::capture::overlay::release_frozen_screen(generation, cx);
            }
            crate::capture::desktop_icons::release_for_capture(hide, cx);
            return;
        };
        let service = self.service.clone();
        let path = std::env::temp_dir().join(format!(
            "{}-{}.png",
            CaptureIntent::EditorAttach.temp_prefix(),
            uuid_simple()
        ));
        let transition = hide
            .as_ref()
            .map(|_| crate::capture::desktop_icons::track_transition());
        let task = cx.background_executor().spawn(async move {
            let (result, released) =
                crate::capture::capture_then_release(&service, release_after, || {
                    service.capture_area_cached(
                        capture,
                        &path,
                        reservation,
                        None,
                        excluded_window_ids,
                    )
                });
            if result.is_err() {
                let _ = std::fs::remove_file(&path);
            }
            drop(hide);
            drop(transition);
            (result.map(|_| path), released)
        });
        cx.spawn(async move |_entity, cx| {
            let (result, released) = task.await;
            let result = cx.update(|cx| {
                crate::capture::complete_capture_release(result, release_after, released, cx)
            });
            let captured = match result {
                Ok(path) => path,
                Err(error) => {
                    cx.update(|cx| {
                        restore_editor_window(pending.window, cx);
                        crate::windows::toast::Toast::show(cx, "Capture Failed", error.to_string());
                    });
                    return;
                }
            };
            let attached = cx.background_executor().spawn({
                let captured = captured.clone();
                async move {
                    let bytes = std::fs::read(&captured).ok();
                    let size = bytes
                        .as_deref()
                        .and_then(crate::render::images::dimensions)
                        .map(|(width, height)| (f64::from(width), f64::from(height)));
                    let _ = std::fs::remove_file(&captured);
                    bytes.zip(size)
                }
            });
            let Some((bytes, (width, height))) = attached.await else {
                cx.update(|cx| {
                    restore_editor_window(pending.window, cx);
                    crate::windows::toast::Toast::show(
                        cx,
                        "Capture Failed",
                        "The capture produced no image",
                    );
                });
                return;
            };
            use base64::Engine;
            let image_url = format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            );
            cx.update(|cx| {
                restore_editor_window(pending.window, cx);
                let _ = pending.editor.update(cx, |editor, cx| {
                    editor.push_image_layer(image_url, width, height, pending.edge, cx);
                });
            });
        })
        .detach();
    }

    /// Captures a picked window through the daemon and routes the file the
    /// same way an area capture is routed.
    pub fn capture_window(
        &mut self,
        window_id: i64,
        capture: DisplayCapture,
        reservation: Option<CachedCaptureReservation>,
        release_after: Option<u64>,
        hide: Option<Arc<CaptureHide>>,
        cx: &mut Context<Self>,
    ) {
        let service = self.service.clone();
        let resolve_destination = service.screenshot_destination();
        let transition = hide
            .as_ref()
            .map(|_| crate::capture::desktop_icons::track_transition());
        let task = cx.background_executor().spawn(async move {
            let path = resolve_destination();
            let (result, released) =
                crate::capture::capture_then_release(&service, release_after, || {
                    capture_screenshot_to_file(&path, |temporary| {
                        service.capture_window_to_file(window_id, capture, temporary, reservation)
                    })
                });
            drop(hide);
            drop(transition);
            (result, released)
        });

        cx.spawn(async move |_entity, cx| {
            let (result, released) = task.await;
            let result = cx.update(|cx| {
                crate::capture::complete_capture_release(result, release_after, released, cx)
            });
            match result {
                Ok(path) => finalize_capture(path, false, cx).await,
                Err(error) => show_capture_error(cx, "Window Capture Failed", &error.to_string()),
            }
        })
        .detach();
    }

    /// Starts a daemon scroll-capture session over the selection. On macOS the
    /// daemon draws only the click-through area frame while the GPUI preview
    /// panel and control bar report progress; elsewhere the daemon owns the
    /// whole control panel and the app only finalizes the stitched image.
    fn run_scroll_capture(
        &mut self,
        capture: DisplayCapture,
        excluded_window_ids: Vec<i64>,
        owner: Option<u64>,
        hide: Option<Arc<CaptureHide>>,
        cx: &mut Context<Self>,
    ) {
        let service = self.service.clone();
        let config = service.config.get().scroll_capture;
        #[cfg(target_os = "macos")]
        let area = capture.rect;
        let request = ScrollCaptureStartRequest {
            capture,
            auto_scroll_speed: ScrollSpeed::parse(&config.auto_scroll_speed),
            max_height: config.max_height.round().clamp(1.0, i32::MAX as f64) as i32,
            native_controls: Some(!cfg!(target_os = "macos")),
            boundary_only: cfg!(target_os = "macos").then_some(true),
        };
        let (tx, rx) = smol::channel::unbounded::<crate::capture::scroll::ScrollSessionSignal>();
        let (progress_tx, progress_rx) = crate::capture::scroll::scroll_progress_channel();
        let (finish_tx, finish_rx) = smol::channel::unbounded::<ScrollFinishEvent>();
        let daemon = service.daemon.clone();
        let event_tx = tx.clone();
        let subscription = daemon.subscribe(std::sync::Arc::new(move |event: &str, payload| {
            use crate::capture::scroll::ScrollSessionSignal as Signal;
            if let Some(signal) = Signal::from_daemon_event(event, payload) {
                signal.send(&event_tx, &progress_tx);
            }
        }));
        if !crate::capture::scroll::begin() {
            crate::capture::overlay::release_scroll_selectors(owner, cx);
            crate::capture::desktop_icons::release_for_capture(hide, cx);
            crate::windows::toast::Toast::show(
                cx,
                "Scroll Capture Failed",
                "The scroll capture could not be started",
            );
            return;
        }

        let resolve_destination = service.screenshot_destination();
        cx.spawn(async move |_entity, cx| {
            use crate::capture::scroll::ScrollSessionSignal as Signal;
            let daemon = service.daemon.clone();
            let (started, output) = cx
                .background_executor()
                .spawn(async move {
                    let output = resolve_destination();
                    (crate::capture::scroll::start_reserved(&daemon, &request), output)
                })
                .await;
            if !started {
                cx.update(|cx| {
                    crate::capture::overlay::release_scroll_selectors(owner, cx);
                    crate::capture::desktop_icons::release_for_capture(hide, cx);
                    if !crate::capture::desktop_icons::is_shutting_down() {
                        crate::windows::toast::Toast::show(
                            cx,
                            "Scroll Capture Failed",
                            "The scroll capture could not be started",
                        );
                    }
                });
                return;
            }
            if crate::capture::desktop_icons::is_shutting_down() {
                cx.update(|cx| crate::capture::overlay::release_scroll_selectors(owner, cx));
                cx.background_executor()
                    .spawn(async move {
                        crate::capture::scroll::cancel(&service.daemon);
                        drop(hide);
                    })
                    .await;
                return;
            }
            #[cfg(target_os = "macos")]
            let ui = cx.update(|cx| {
                let ui = crate::windows::scroll_capture::ScrollCaptureSession::open(
                    cx,
                    service.daemon.clone(),
                    area,
                    tx.clone(),
                );
                if owner.is_some() {
                    crate::windows::scroll_capture::ScrollCaptureSession::include_selector_windows(
                        &ui,
                        excluded_window_ids,
                        cx,
                    );
                }
                ui
            });
            #[cfg(not(target_os = "macos"))]
            let _ = excluded_window_ids;
            let mut hide = hide;
            let mut transition = hide
                .as_ref()
                .map(|_| crate::capture::desktop_icons::track_transition());
            let mut finish_requested = false;
            let mut finish_request_sent = false;
            let mut finish_result = None;
            let mut temporary = None;
            let mut cancel_requested = false;
            let mut cancel_required = false;
            let mut cancel_started = false;
            let mut cancel_result = None;

            loop {
                if finish_result.is_some() && !cancel_requested {
                    while let Ok(signal) = rx.try_recv() {
                        if matches!(signal, Signal::Cancel) {
                            cancel_requested = true;
                            #[cfg(target_os = "macos")]
                            cx.update({
                                let ui = ui.clone();
                                move |cx| crate::windows::scroll_capture::ScrollCaptureSession::mark_cancelling(&ui, cx)
                            });
                        }
                    }
                }
                if (cancel_requested || cancel_required)
                    && !cancel_started
                    && (!finish_requested || finish_request_sent || finish_result.is_some())
                {
                    cancel_started = true;
                    #[cfg(feature = "parity")]
                    let force_spawn_failure = FAIL_NEXT_SCROLL_CANCEL_THREAD_SPAWN
                        .swap(false, std::sync::atomic::Ordering::SeqCst);
                    #[cfg(not(feature = "parity"))]
                    let force_spawn_failure = false;
                    let spawned = if force_spawn_failure {
                        Err(std::io::Error::other(
                            "parity-injected scroll cancel thread creation failure",
                        ))
                    } else {
                        let daemon = service.daemon.clone();
                        let events = finish_tx.clone();
                        std::thread::Builder::new()
                            .name("scroll-capture-cancel".into())
                            .spawn(move || {
                                let result = crate::capture::scroll::cancel_in_flight(&daemon)
                                    .map_err(|error| error.to_string());
                                let _ = events.try_send(ScrollFinishEvent::Cancelled(result));
                            })
                    };
                    if let Err(error) = spawned {
                        eprintln!("[scroll-capture] failed to spawn cancel worker: {error}");
                        let daemon = service.daemon.clone();
                        let events = finish_tx.clone();
                        cx.background_executor()
                            .spawn(async move {
                                let result = crate::capture::scroll::cancel_in_flight(&daemon)
                                    .map_err(|error| error.to_string());
                                let _ = events.try_send(ScrollFinishEvent::Cancelled(result));
                            })
                            .detach();
                    }
                }

                if finish_result.is_some()
                    && (!(cancel_requested || cancel_required) || cancel_result.is_some())
                {
                    break;
                }
                if cancel_result.is_some() && !finish_requested {
                    break;
                }

                enum Event {
                    Signal(Option<Signal>),
                    Finish(Option<ScrollFinishEvent>),
                }
                let signal = async { Event::Signal(Signal::receive(&rx, &progress_rx).await) };
                let finish = async { Event::Finish(finish_rx.recv().await.ok()) };
                match smol::future::or(signal, finish).await {
                    Event::Signal(Some(Signal::Finish)) if !finish_requested && !cancel_requested => {
                        finish_requested = true;
                        #[cfg(target_os = "macos")]
                        cx.update({
                            let ui = ui.clone();
                            move |cx| crate::windows::scroll_capture::ScrollCaptureSession::mark_finishing(&ui, cx)
                        });
                        if let Some(hide) = hide.take() {
                            let transition = transition.take();
                            cx.background_executor()
                                .spawn(async move {
                                    drop(hide);
                                    drop(transition);
                                })
                                .await;
                        }
                        let daemon = service.daemon.clone();
                        let output = output.clone();
                        let events = finish_tx.clone();
                        let spawn_error_events = finish_tx.clone();
                        #[cfg(feature = "parity")]
                        let force_spawn_failure = FAIL_NEXT_SCROLL_FINISH_THREAD_SPAWN
                            .swap(false, std::sync::atomic::Ordering::SeqCst);
                        #[cfg(not(feature = "parity"))]
                        let force_spawn_failure = false;
                        let spawned = if force_spawn_failure {
                            Err(std::io::Error::other(
                                "parity-injected scroll finish thread creation failure",
                            ))
                        } else {
                            std::thread::Builder::new()
                                .name("scroll-capture-finish".into())
                                .spawn(move || {
                                    let temporary = match prepare_screenshot(&output) {
                                        Ok(temporary) => temporary,
                                        Err(error) => {
                                            let _ = events.try_send(
                                                ScrollFinishEvent::Completed(Err(error.into())),
                                            );
                                            return;
                                        }
                                    };
                                    let _ = events.try_send(ScrollFinishEvent::Prepared(
                                        temporary.clone(),
                                    ));
                                    let request_events = events.clone();
                                    let result = crate::capture::scroll::finish_with_started(
                                        &daemon,
                                        &temporary,
                                        move || {
                                            let _ = request_events
                                                .try_send(ScrollFinishEvent::RequestSent);
                                        },
                                    )
                                    .and_then(|path| {
                                        path.map(|_| ()).ok_or_else(|| {
                                            anyhow::anyhow!("The scroll capture produced no image")
                                        })
                                    });
                                    let _ = events
                                        .try_send(ScrollFinishEvent::Completed(result));
                                })
                        };
                        if let Err(error) = spawned {
                            let _ = spawn_error_events.try_send(ScrollFinishEvent::Completed(
                                Err(error.into()),
                            ));
                        }
                    }
                    Event::Signal(Some(Signal::Finish)) => {}
                    Event::Signal(Some(Signal::Cancel)) => {
                        cancel_requested = true;
                        #[cfg(target_os = "macos")]
                        cx.update({
                            let ui = ui.clone();
                            move |cx| crate::windows::scroll_capture::ScrollCaptureSession::mark_cancelling(&ui, cx)
                        });
                        if let Some(hide) = hide.take() {
                            let transition = transition.take();
                            cx.background_executor()
                                .spawn(async move {
                                    drop(hide);
                                    drop(transition);
                                })
                                .await;
                        }
                    }
                    Event::Signal(Some(Signal::Stopped(message))) => {
                        cx.update(|cx| crate::windows::toast::Toast::show(cx, "Scroll Capture Stopped", message));
                    }
                    #[cfg(target_os = "macos")]
                    Event::Signal(Some(progress)) => {
                        let ui = ui.clone();
                        cx.update(|cx| {
                            crate::windows::scroll_capture::apply_progress(&ui, progress, cx);
                        });
                    }
                    Event::Signal(None) => {
                        cancel_requested = true;
                        #[cfg(target_os = "macos")]
                        cx.update({
                            let ui = ui.clone();
                            move |cx| crate::windows::scroll_capture::ScrollCaptureSession::mark_cancelling(&ui, cx)
                        });
                    }
                    #[cfg(all(not(target_os = "macos"), any(test, all(windows, feature = "parity"))))]
                    Event::Signal(Some(_)) => {}
                    Event::Finish(Some(ScrollFinishEvent::Prepared(path))) => {
                        temporary = Some(path);
                    }
                    Event::Finish(Some(ScrollFinishEvent::RequestSent)) => {
                        finish_request_sent = true;
                    }
                    Event::Finish(Some(ScrollFinishEvent::Completed(result))) => {
                        if !cancel_requested
                            && result.as_ref().is_err_and(is_retryable_scroll_finish_error)
                        {
                            if let Some(temporary) = temporary.take() {
                                let _ = cx
                                    .background_executor()
                                    .spawn(async move {
                                        if std::fs::metadata(&temporary)
                                            .is_ok_and(|metadata| metadata.len() == 0)
                                        {
                                            let _ = std::fs::remove_file(temporary);
                                        }
                                    })
                                    .await;
                            }
                            finish_requested = false;
                            finish_request_sent = false;
                            #[cfg(target_os = "macos")]
                            cx.update({
                                let ui = ui.clone();
                                move |cx| crate::windows::scroll_capture::ScrollCaptureSession::mark_retryable(&ui, cx)
                            });
                            #[cfg(feature = "parity")]
                            SCROLL_RETRYABLE_FINISH_COUNT
                                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            continue;
                        }
                        if !finish_request_sent {
                            cancel_required = true;
                            #[cfg(target_os = "macos")]
                            cx.update({
                                let ui = ui.clone();
                                move |cx| crate::windows::scroll_capture::ScrollCaptureSession::mark_cancelling(&ui, cx)
                            });
                        }
                        finish_result = Some(result);
                    }
                    Event::Finish(Some(ScrollFinishEvent::Cancelled(result))) => {
                        cancel_result = Some(result);
                    }
                    Event::Finish(None) => {
                        cancel_required = true;
                    }
                }
            }

            drop(subscription);
            crate::capture::scroll::finish_session();
            #[cfg(target_os = "macos")]
            cx.update(|cx| {
                crate::windows::scroll_capture::ScrollCaptureSession::close(cx);
                crate::capture::overlay::release_scroll_selectors(owner, cx);
            });

            if let Some(Err(error)) = cancel_result {
                eprintln!("[scroll-capture] cancel failed: {error}");
            }
            let result = cx
                .background_executor()
                .spawn(async move {
                    if cancel_requested {
                        if let Some(temporary) = temporary {
                            if let Err(error) = std::fs::remove_file(&temporary) {
                                if error.kind() != std::io::ErrorKind::NotFound {
                                    eprintln!("[scroll-capture] failed to discard temporary output: {error}");
                                }
                            }
                        }
                        return None;
                    }

                    let result = finish_result?;
                    let path = match result {
                        Ok(()) => match temporary.as_deref() {
                            Some(temporary) => publish_captured_screenshot(
                                temporary,
                                &output,
                                "The scroll capture produced no image",
                            ),
                            None => Err(anyhow::anyhow!(
                                "The scroll capture produced no temporary image"
                            )),
                        },
                        Err(error) => {
                            if let Some(temporary) = temporary {
                                match std::fs::metadata(&temporary) {
                                    Ok(metadata) if metadata.len() == 0 => {
                                        let _ = std::fs::remove_file(&temporary);
                                        Err(anyhow::anyhow!(
                                            "The scroll capture produced no image"
                                        ))
                                    }
                                    Ok(_) => Err(anyhow::anyhow!(
                                        "{error}. Capture data is available at {}",
                                        temporary.display()
                                    )),
                                    Err(_) => Err(anyhow::anyhow!(
                                        "{error}. Capture data may be available at {}",
                                        temporary.display()
                                    )),
                                }
                            } else {
                                Err(anyhow::anyhow!(error))
                            }
                        }
                    };
                    Some(path)
                })
                .await;
            match result {
                Some(Ok(path)) => finalize_capture(path, true, cx).await,
                Some(Err(error)) => {
                    show_capture_error(cx, "Scroll Capture Failed", &error.to_string())
                }
                None => {}
            }
        })
        .detach();
    }

    fn run_countdown(
        &mut self,
        capture: DisplayCapture,
        excluded_window_ids: Vec<i64>,
        hide: Option<Arc<CaptureHide>>,
        owner: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = crate::capture::timer::begin() else {
            if crate::capture::overlay::close_timer(owner, cx) {
                crate::windows::toast::Toast::show(
                    cx,
                    "Timer Capture Failed",
                    "Another timer capture is still finishing",
                );
            }
            crate::capture::desktop_icons::release_for_capture(hide, cx);
            return;
        };
        let daemon = self.service.daemon.clone();
        let (tx, rx) = smol::channel::bounded::<bool>(1);
        if !crate::capture::overlay::watch_timer(owner, tx.clone(), cx) {
            crate::capture::desktop_icons::release_for_capture(hide, cx);
            return;
        }
        let subscription =
            daemon.subscribe(std::sync::Arc::new(move |event, _payload| match event {
                poratake_daemon_common::contract::TIMER_CONTROL_COMPLETED_EVENT => {
                    let _ = tx.try_send(true);
                }
                poratake_daemon_common::contract::TIMER_CONTROL_CANCEL_EVENT => {
                    let _ = tx.try_send(false);
                }
                poratake_daemon_common::contract::SYSTEM_EXIT_EVENT => {
                    let _ = tx.try_send(false);
                }
                _ => {}
            }));
        let theme = crate::theme::vars::active_theme(cx);
        let placement_bounds = crate::capture::timer::placement_bounds(capture, cx);
        let accent = theme.accent;
        let accent_foreground = theme.accent_foreground;
        let transition = hide
            .as_ref()
            .map(|_| crate::capture::desktop_icons::track_transition());
        cx.spawn(async move |entity, cx| {
            let start_daemon = daemon.clone();
            let shown = cx
                .background_executor()
                .spawn(async move {
                    crate::capture::timer::show(
                        &start_daemon,
                        capture,
                        placement_bounds,
                        crate::capture::timer::TIMER_DURATION,
                        accent,
                        accent_foreground,
                    )
                })
                .await;
            if !shown {
                drop(subscription);
                drop(session);
                cx.update(|cx| {
                    if crate::capture::overlay::close_timer(owner, cx) {
                        crate::windows::toast::Toast::show(
                            cx,
                            "Timer Capture Failed",
                            "The countdown control could not be started",
                        );
                    }
                    crate::capture::desktop_icons::release_for_capture(hide, cx);
                });
                drop(transition);
                return;
            }

            let timeout = cx
                .background_executor()
                .timer(std::time::Duration::from_secs(
                    crate::capture::timer::TIMER_DURATION as u64 + 5,
                ));
            let completed = smol::future::or(async { rx.recv().await.unwrap_or(false) }, async {
                timeout.await;
                false
            })
            .await;
            drop(subscription);
            cx.background_executor()
                .spawn(async move { crate::capture::timer::hide(&daemon) })
                .await;
            drop(session);
            let owned = cx.update(|cx| crate::capture::overlay::close_timer(owner, cx));
            if !completed || !owned {
                cx.background_executor()
                    .spawn(async move {
                        drop(hide);
                        drop(transition);
                    })
                    .detach();
                return;
            }
            cx.update(|cx| {
                cx.defer(move |cx| {
                    drop(transition);
                    let _ = entity.update(cx, |coordinator, cx| {
                        coordinator.capture_area_reserved(
                            capture,
                            CaptureIntent::Screenshot,
                            excluded_window_ids,
                            None,
                            None,
                            hide,
                            None,
                            cx,
                        );
                    });
                });
            });
        })
        .detach();
    }

    fn analyze_area(
        &mut self,
        capture: DisplayCapture,
        intent: CaptureIntent,
        excluded_window_ids: Vec<i64>,
        reservation: Option<CachedCaptureReservation>,
        release_after: Option<u64>,
        hide: Option<Arc<CaptureHide>>,
        cx: &mut Context<Self>,
    ) {
        self.analysis_generation = self.analysis_generation.wrapping_add(1);
        let generation = self.analysis_generation;
        #[cfg(feature = "parity")]
        {
            self.pending_analyses += 1;
        }
        let service = self.service.clone();
        let daemon = service.daemon.clone();
        let path =
            std::env::temp_dir().join(format!("{}-{}.png", intent.temp_prefix(), uuid_simple()));
        let transition = hide
            .as_ref()
            .map(|_| crate::capture::desktop_icons::track_transition());

        let task = cx.background_executor().spawn(async move {
            let (result, released) =
                crate::capture::capture_then_release(&service, release_after, || {
                    service.capture_area_cached(
                        capture,
                        &path,
                        reservation,
                        None,
                        excluded_window_ids,
                    )
                });
            drop(hide);
            drop(transition);
            if let Err(error) = result {
                let _ = std::fs::remove_file(&path);
                return (Err(error), released);
            }
            (Ok(path), released)
        });

        cx.spawn(async move |entity, cx| {
            let (result, released) = task.await;
            let result = cx.update(|cx| {
                crate::capture::complete_capture_release(result, release_after, released, cx)
            });
            let captured = match result {
                Ok(path) => path,
                Err(error) => {
                    eprintln!("[capture] analysis capture failed: {error}");
                    let title = match intent {
                        CaptureIntent::Ocr => "OCR Failed",
                        _ => "Scan Failed",
                    };
                    let _ = entity.update(cx, |coordinator, cx| {
                        if coordinator.complete_analysis(generation) {
                            crate::windows::toast::Toast::show(
                                cx,
                                title,
                                "Failed to capture the selected area",
                            );
                        }
                    });
                    return;
                }
            };

            let outcome = smol::unblock(move || {
                let outcome = match intent {
                    CaptureIntent::Ocr => {
                        crate::capture::analysis::recognize_text(&daemon, &captured)
                    }
                    _ => crate::capture::analysis::scan_qr_code(&daemon, &captured),
                };
                let _ = std::fs::remove_file(&captured);
                outcome
            })
            .await;

            let _ = entity.update(cx, |coordinator, cx| {
                if !coordinator.complete_analysis(generation) {
                    return;
                }
                match outcome.clipboard {
                    Some(text) => {
                        crate::system::clipboard::ClipboardService::write_text(cx, text);
                        crate::windows::toast::Toast::show_transient(
                            cx,
                            outcome.title,
                            outcome.body,
                        );
                    }
                    None => crate::windows::toast::Toast::show(cx, outcome.title, outcome.body),
                }
            });
        })
        .detach();
    }

    fn complete_analysis(&mut self, generation: u64) -> bool {
        #[cfg(feature = "parity")]
        {
            self.pending_analyses -= 1;
        }
        self.analysis_generation == generation
    }

    #[cfg(feature = "parity")]
    pub(crate) fn pending_analyses_for_parity(&self) -> usize {
        self.pending_analyses
    }
}

/// Global handle to the coordinator entity.
#[derive(Clone)]
pub struct CoordinatorHandle(pub Entity<Coordinator>);

impl gpui::Global for CoordinatorHandle {}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn only_structured_retryable_finish_errors_keep_scroll_session_open() {
        let retryable = anyhow::Error::new(crate::daemon::DaemonRpcError {
            code: "STITCH_RETRYABLE".into(),
            message: "temporary worker start failure".into(),
        });
        let terminal = anyhow::Error::new(crate::daemon::DaemonRpcError {
            code: "STITCH_ERROR".into(),
            message: "image encoding failed".into(),
        });
        let unstructured = anyhow::anyhow!("STITCH_RETRYABLE: text is not a protocol code");

        assert!(super::is_retryable_scroll_finish_error(&retryable));
        assert!(!super::is_retryable_scroll_finish_error(&terminal));
        assert!(!super::is_retryable_scroll_finish_error(&unstructured));
    }

    #[test]
    fn scroll_start_queued_before_shutdown_does_not_start_daemon() {
        if std::env::var_os("PORATAKE_TEST_SCROLL_SHUTDOWN").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "capture::coordinator::tests::scroll_start_queued_before_shutdown_does_not_start_daemon",
                    "--nocapture",
                ])
                .env("PORATAKE_TEST_SCROLL_SHUTDOWN", "1")
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                stderr
            );
            assert!(
                !stderr.contains("[scroll-capture] start failed:"),
                "{stderr}"
            );
            return;
        }

        use poratake_daemon_common::geometry::{CaptureRect, DisplayCaptureContext, DisplayOrigin};

        let cx = gpui::TestAppContext::single();
        let dir = tempfile::tempdir().unwrap();
        let config = std::sync::Arc::new(
            crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
        );
        config.update(|settings| settings.screenshot.hide_desktop_icons = false);
        let notifications = crate::system::notification::capture_for_test();
        cx.update(|cx| {
            crate::state::set_test_state(cx, config);
            crate::state::coordinator(cx).update(cx, |coordinator, cx| {
                coordinator.capture_area_reserved(
                    DisplayCaptureContext::new(
                        CaptureRect {
                            x: 0,
                            y: 0,
                            width: 100,
                            height: 100,
                        },
                        1.0,
                        DisplayOrigin::default(),
                        None,
                    ),
                    crate::capture::intent::CaptureIntent::ScrollCapture,
                    Vec::new(),
                    None,
                    None,
                    None,
                    None,
                    cx,
                );
            });
            assert!(crate::capture::scroll::is_active());
            assert!(crate::capture::desktop_icons::begin_shutdown());
        });
        cx.run_until_parked();
        assert!(!crate::capture::scroll::is_active());
        assert!(notifications.borrow().is_empty());
    }

    fn start_timer(cx: &gpui::TestAppContext) {
        cx.update(|cx| {
            crate::capture::start_area_selection(crate::capture::intent::CaptureIntent::Timer, cx);
        });
        cx.run_until_parked();
        let window = cx
            .update(crate::capture::overlay::parity_active_overlay)
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window, cx);
        visual.simulate_mouse_down(
            gpui::point(gpui::px(100.), gpui::px(100.)),
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        visual.simulate_mouse_move(
            gpui::point(gpui::px(300.), gpui::px(250.)),
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        visual.simulate_mouse_up(
            gpui::point(gpui::px(300.), gpui::px(250.)),
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        assert!(crate::capture::timer::is_active());
    }

    #[test]
    fn an_old_timer_does_not_close_a_new_selection() {
        if std::env::var_os("PORATAKE_TEST_TIMER_CONTROL").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "capture::coordinator::tests::an_old_timer_does_not_close_a_new_selection",
                    "--nocapture",
                ])
                .env("PORATAKE_TEST_TIMER_CONTROL", "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let cx = gpui::TestAppContext::single();
        let dir = tempfile::tempdir().unwrap();
        let screenshots = dir.path().join("screenshots");
        std::fs::create_dir(&screenshots).unwrap();
        let config = std::sync::Arc::new(
            crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
        );
        config.update(|settings| {
            settings.screenshot.freeze_screen = false;
            settings.screenshot.hide_desktop_icons = false;
            settings.storage.screenshots_path = screenshots.to_string_lossy().into_owned();
        });
        let notifications = crate::system::notification::capture_for_test();
        cx.update(|cx| {
            crate::state::set_test_state(cx, config);
            crate::capture::overlay::init_bindings(cx);
        });
        for event in [
            None,
            Some(poratake_daemon_common::contract::TIMER_CONTROL_COMPLETED_EVENT),
            Some(poratake_daemon_common::contract::TIMER_CONTROL_CANCEL_EVENT),
        ] {
            start_timer(&cx);
            let observer = event.is_none().then(|| {
                let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
                let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
                crate::capture::timer::gate_hide_for_test(entered_tx, release_rx);
                std::thread::spawn(move || {
                    entered_rx
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                    let active = crate::capture::timer::is_active();
                    let blocked = crate::capture::timer::begin().is_none();
                    release_tx.send(()).unwrap();
                    (active, blocked)
                })
            });
            cx.update(|cx| {
                if let Some(event) = event {
                    crate::state::state(cx).daemon.emit_for_test(event);
                }
                crate::capture::start_area_selection(
                    crate::capture::intent::CaptureIntent::Screenshot,
                    cx,
                );
            });
            cx.run_until_parked();
            if let Some(observer) = observer {
                assert_eq!(observer.join().unwrap(), (true, true));
                cx.run_until_parked();
            }
            assert!(!crate::capture::timer::is_active());
            assert!(cx.update(crate::capture::overlay::parity_is_active));
            cx.background_executor
                .advance_clock(std::time::Duration::from_secs(10));
            cx.run_until_parked();
            assert!(cx.update(crate::capture::overlay::parity_is_active));
            assert!(notifications.borrow().is_empty());
            assert_eq!(std::fs::read_dir(&screenshots).unwrap().count(), 0);
            cx.update(crate::capture::overlay::close_all);
            cx.run_until_parked();
        }
        start_timer(&cx);
        cx.update(|cx| {
            crate::state::state(cx)
                .daemon
                .emit_for_test(poratake_daemon_common::contract::TIMER_CONTROL_COMPLETED_EVENT);
        });
        cx.run_until_parked();
        assert!(!crate::capture::timer::is_active());
        assert!(!cx.update(crate::capture::overlay::parity_is_active));
        assert_eq!(*notifications.borrow(), ["Capture Failed"]);
        notifications.borrow_mut().clear();
        let previous = crate::capture::timer::begin().unwrap();
        start_timer(&cx);
        assert!(!cx.update(crate::capture::overlay::parity_is_active));
        assert_eq!(*notifications.borrow(), ["Timer Capture Failed"]);
        drop(previous);
    }
}
