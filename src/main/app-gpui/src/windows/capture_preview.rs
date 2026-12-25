#[cfg(any(target_os = "macos", all(feature = "parity", any(windows, test))))]
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(any(target_os = "macos", target_os = "linux", test))]
use gpui::size;
#[cfg(any(windows, test))]
use gpui::Entity;
#[cfg(any(target_os = "macos", test))]
use gpui::Pixels;
use gpui::{
    div, img, prelude::*, px, AnyWindowHandle, App, Bounds, Context, MouseButton, Render, Styled,
    Window,
};
use herogpui::components::TooltipPlacement;
use herogpui::gpui;

use crate::theme::bridge::{MENU_PANEL_PADDING, MENU_ROW_HEIGHT};
use crate::theme::vars::active_theme;
#[cfg(test)]
use crate::ui::chrome::PREVIEW_STACK_GAP;
use crate::ui::chrome::{
    self, PreviewCorner, PREVIEW_CONTROL, PREVIEW_CONTROL_INSET, PREVIEW_HEIGHT,
    PREVIEW_HOVER_SCALE, PREVIEW_MAX_STACK, PREVIEW_SHADOW_PADDING, PREVIEW_WIDTH,
};
use crate::ui::icon::icon_element;
use crate::ui::preview;
use crate::ui::primitives::{
    OVERLAY_ENTER_SLIDE as PREVIEW_ENTER_OFFSET, OVERLAY_EXIT_MS as PREVIEW_EXIT_MS,
};
use crate::windows::registry::{self, WindowKind};

mod layout;
#[cfg(target_os = "macos")]
use layout::preview_stack_top_inset;
use layout::{
    advance_layout, configure_preview_stack_window, configure_stack_window, preview_bottom_aligned,
    preview_layout_y, preview_opacity, preview_stack_placement, start_dismiss_animation,
    step_hover,
};
#[cfg(test)]
use layout::{layout_position, preview_fitted_stack_bounds};
#[cfg(any(target_os = "macos", test))]
use layout::{preview_stack_height, preview_stack_size};

static NEXT_PREVIEW_ID: AtomicU64 = AtomicU64::new(1);
const UPLOAD_DONE_DISPLAY_MS: u64 = 800;
const PREVIEW_MOVE_MS: u64 = 120;
const VIDEO_PLAYBACK_TICK: Duration = Duration::from_millis(125);
const VIDEO_THUMBNAIL_OVERSAMPLING: f64 = 3.0;
const EXPORT_PROGRESS_STEP_PERMILLE: u32 = 5;

#[derive(Clone)]
struct PreviewThumbnailDecodeSlots(Arc<smol::lock::Semaphore>);

impl gpui::Global for PreviewThumbnailDecodeSlots {}

fn preview_thumbnail_decode_slots(cx: &mut App) -> Arc<smol::lock::Semaphore> {
    if let Some(slots) = cx.try_global::<PreviewThumbnailDecodeSlots>() {
        return slots.0.clone();
    }
    let slots = Arc::new(smol::lock::Semaphore::new(1));
    cx.set_global(PreviewThumbnailDecodeSlots(slots.clone()));
    slots
}

#[cfg(all(feature = "parity", any(windows, test)))]
thread_local! {
    static SIMULATE_HEADLESS_PREVIEW_REVEAL: Cell<bool> = const { Cell::new(false) };
}

#[cfg(all(feature = "parity", any(windows, test)))]
pub(crate) struct HeadlessPreviewRevealGuard(bool);

#[cfg(all(feature = "parity", any(windows, test)))]
impl HeadlessPreviewRevealGuard {
    pub(crate) fn enter() -> Self {
        Self(SIMULATE_HEADLESS_PREVIEW_REVEAL.with(|active| active.replace(true)))
    }
}

#[cfg(all(feature = "parity", any(windows, test)))]
impl Drop for HeadlessPreviewRevealGuard {
    fn drop(&mut self) {
        SIMULATE_HEADLESS_PREVIEW_REVEAL.with(|active| active.set(self.0));
    }
}

#[cfg(all(feature = "parity", any(windows, test)))]
fn simulate_headless_preview_reveal() -> bool {
    SIMULATE_HEADLESS_PREVIEW_REVEAL.with(Cell::get)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreviewKind {
    Screenshot,
    Video,
}

struct PreviewDrag {
    path: PathBuf,
    image: Option<Arc<gpui::RenderImage>>,
}

struct PreviewDragGhost {
    image: Option<Arc<gpui::RenderImage>>,
}

impl Render for PreviewDragGhost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut ghost = div()
            .w(px(PREVIEW_WIDTH))
            .h(px(PREVIEW_HEIGHT))
            .overflow_hidden()
            .rounded(px(chrome::CONTENT_SURFACE_RADIUS))
            .opacity(0.9);
        if let Some(image) = self.image.clone() {
            ghost = ghost.child(
                img(image)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
                    .rounded(px(chrome::CONTENT_SURFACE_RADIUS)),
            );
        }
        ghost
    }
}

struct VideoPlayback {
    decoder: Arc<crate::video::decoder::VideoDecoder>,
    duration: f64,
    started: Instant,
    in_flight: bool,
    frames_released: bool,
    #[cfg(target_os = "macos")]
    viewport_clipped: Cell<bool>,
    visibility_changed: smol::channel::Sender<()>,
}

#[derive(Clone, Copy)]
struct LayoutAnimation {
    from: f32,
    to: f32,
    started: Instant,
    duration_ms: u64,
}

#[derive(Clone, Copy)]
struct DismissAnimation {
    started: Instant,
    from_opacity: f32,
    controls_progress: Option<f32>,
}

#[derive(Clone, Copy)]
enum DismissBehavior {
    Automatic,
    PreserveControls,
}

struct CapturePreview {
    id: u64,
    kind: PreviewKind,
    path: PathBuf,
    image: Option<Arc<gpui::RenderImage>>,
    thumbnail_loading: bool,
    thumbnail_cancel: Option<smol::channel::Sender<()>>,
    thumbnail_generation: u64,
    #[cfg(all(test, feature = "parity"))]
    thumbnail_ready: Option<smol::channel::Receiver<()>>,
    video: Option<VideoPlayback>,
    export_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    blurred: Option<Arc<gpui::RenderImage>>,
    /// How far through the 200ms hover transition we are, 0.0 to 1.0.
    /// `transition-transform duration-200` animates in *and* out, so this
    /// decays after the pointer leaves rather than snapping back.
    hover_progress: f32,
    /// When the last frame was drawn, so the step is time-based rather than
    /// frame-rate dependent.
    last_frame: Option<std::time::Instant>,
    hovered: bool,
    busy: bool,
    deleting: bool,
    copying: bool,
    finalizing: bool,
    completed: Option<Instant>,
    export_progress: Option<Arc<AtomicU32>>,
    dismiss_token: Arc<AtomicU64>,
    #[cfg(target_os = "macos")]
    dismiss_viewport_clipped: Cell<bool>,
    entered_at: Instant,
    layout_y: Option<f32>,
    layout_animation: Option<LayoutAnimation>,
    dismiss_animation: Option<DismissAnimation>,
}

impl CapturePreview {
    fn is_busy(&self) -> bool {
        self.busy || self.deleting || self.copying
    }
}

fn cancel_thumbnail_load(preview: &mut CapturePreview) {
    if let Some(cancel) = preview.thumbnail_cancel.take() {
        let _ = cancel.try_send(());
    }
    preview.thumbnail_generation = preview.thumbnail_generation.wrapping_add(1);
    preview.thumbnail_loading = false;
}

fn release_preview_images(
    preview: &mut CapturePreview,
    cx: &mut App,
    mut window: Option<&mut Window>,
) {
    for image in [preview.image.take(), preview.blurred.take()]
        .into_iter()
        .flatten()
    {
        cx.drop_image(image, window.as_deref_mut());
    }
}

fn thumbnail_preview_matches(
    preview: &CapturePreview,
    id: u64,
    path: &Path,
    generation: u64,
) -> bool {
    preview.id == id
        && preview.kind == PreviewKind::Screenshot
        && preview.path == path
        && preview.thumbnail_loading
        && preview.thumbnail_generation == generation
        && preview.dismiss_animation.is_none()
}

fn thumbnail_preview_mut<'a>(
    previews: &'a mut [CapturePreview],
    id: u64,
    path: &Path,
    generation: u64,
) -> Option<&'a mut CapturePreview> {
    previews
        .iter_mut()
        .find(|preview| thumbnail_preview_matches(preview, id, path, generation))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn restart_screenshot_thumbnail_loads(
    previews: &mut [CapturePreview],
) -> Vec<(
    u64,
    PathBuf,
    u64,
    smol::channel::Receiver<()>,
    Option<smol::channel::Sender<()>>,
)> {
    let mut pending = Vec::new();
    for preview in previews {
        cancel_thumbnail_load(preview);
        if preview.kind != PreviewKind::Screenshot
            || preview.image.is_some()
            || preview.dismiss_animation.is_some()
        {
            continue;
        }
        let (cancel, canceled) = smol::channel::bounded(1);
        preview.thumbnail_cancel = Some(cancel);
        preview.thumbnail_loading = true;
        preview.thumbnail_generation = preview.thumbnail_generation.wrapping_add(1);
        #[cfg(all(test, feature = "parity"))]
        let (ready_sender, ready_receiver) = smol::channel::bounded(1);
        #[cfg(not(all(test, feature = "parity")))]
        let ready_sender = None;
        #[cfg(all(test, feature = "parity"))]
        {
            preview.thumbnail_ready = Some(ready_receiver);
        }
        #[cfg(all(test, feature = "parity"))]
        let ready_sender = Some(ready_sender);
        pending.push((
            preview.id,
            preview.path.clone(),
            preview.thumbnail_generation,
            canceled,
            ready_sender,
        ));
    }
    pending
}

pub struct CapturePreviewWindow {
    previews: Vec<CapturePreview>,
    revealed: bool,
    layout_generation: u64,
    #[cfg(target_os = "macos")]
    pointer_inside: bool,
    #[cfg(target_os = "macos")]
    keyboard_controls: bool,
    #[cfg(target_os = "macos")]
    pending_keyboard_tab: Option<bool>,
    #[cfg(target_os = "macos")]
    viewport_scroll: Option<(PreviewCorner, gpui::ScrollHandle)>,
    display_menu: crate::ui::menu::MenuHandle,
    tooltip_presenter: Arc<crate::ui::tooltip::NativeTooltipPresenter>,
    _display_observer: Option<gpui::Subscription>,
    _visibility_observer: Option<gpui::Subscription>,
}

impl CapturePreviewWindow {
    #[cfg(all(feature = "parity", target_os = "macos", not(test)))]
    pub(crate) fn parity_viewport_scroll_offset(&self) -> Option<gpui::Point<Pixels>> {
        self.viewport_scroll
            .as_ref()
            .map(|(_, scroll)| scroll.offset())
    }

    #[cfg(all(feature = "parity", target_os = "macos", not(test)))]
    pub(crate) fn parity_hovered(&self) -> bool {
        self.previews.iter().any(|preview| preview.hovered)
    }

    #[cfg(all(feature = "parity", target_os = "macos", not(test)))]
    pub(crate) fn parity_pointer_inside(&self) -> bool {
        self.pointer_inside
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn act_on_latest_for_parity(
        handle: gpui::WindowHandle<Self>,
        copy: bool,
        cx: &mut App,
    ) -> bool {
        handle
            .update(cx, |view, window, cx| {
                let Some(preview) = view.previews.last() else {
                    return false;
                };
                let id = preview.id;
                let entity = cx.entity().downgrade();
                window.defer(cx, move |window, cx| {
                    if copy {
                        copy_screenshot(&entity, id, false, window, cx);
                    } else {
                        delete_preview(&entity, id, window, cx);
                    }
                });
                true
            })
            .unwrap_or(false)
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn action_pending_for_parity(&self, copy: bool) -> bool {
        self.previews.last().is_some_and(|preview| {
            if copy {
                preview.copying
            } else {
                preview.deleting
            }
        })
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn finalizing_for_parity(&self) -> bool {
        self.previews.iter().any(|preview| preview.finalizing)
    }

    #[cfg(feature = "parity")]
    pub(crate) fn thumbnails_ready_for_parity(&self) -> bool {
        self.previews.iter().all(|preview| {
            preview.kind != PreviewKind::Screenshot
                || (!preview.thumbnail_loading
                    && preview.image.is_some()
                    && preview.blurred.is_some())
        })
    }

    #[cfg(all(feature = "parity", target_os = "macos"))]
    pub(crate) fn video_thumbnail_status_for_parity(&self) -> Option<(bool, bool, bool)> {
        self.previews
            .iter()
            .find(|preview| preview.kind == PreviewKind::Video)
            .map(|preview| {
                (
                    preview.hovered,
                    preview.image.is_some(),
                    preview.blurred.is_some(),
                )
            })
    }

    fn active_preview_count(&self) -> usize {
        self.previews
            .iter()
            .filter(|preview| preview.dismiss_animation.is_none())
            .count()
    }

    fn window_preview_count(&self) -> usize {
        if cfg!(target_os = "macos") {
            self.previews.len().min(PREVIEW_MAX_STACK)
        } else {
            self.active_preview_count()
        }
    }

    pub fn open(cx: &mut App, path: PathBuf) {
        Self::open_screenshot(cx, path, None);
    }

    pub(crate) fn open_screenshot(
        cx: &mut App,
        path: PathBuf,
        finalization: Option<smol::channel::Receiver<()>>,
    ) {
        let id = NEXT_PREVIEW_ID.fetch_add(1, Ordering::Relaxed);
        let dismiss_token = Arc::new(AtomicU64::new(0));
        let (thumbnail_cancel, thumbnail_canceled) = smol::channel::bounded(1);
        #[cfg(all(test, feature = "parity"))]
        let (thumbnail_ready_sender, thumbnail_ready_receiver) = smol::channel::bounded(1);
        #[cfg(not(all(test, feature = "parity")))]
        let thumbnail_ready_sender = None;
        let entered_at = cx.background_executor().now();
        Self::push_preview(
            cx,
            id,
            dismiss_token.clone(),
            CapturePreview {
                id,
                kind: PreviewKind::Screenshot,
                image: None,
                thumbnail_loading: true,
                thumbnail_cancel: Some(thumbnail_cancel),
                thumbnail_generation: 1,
                #[cfg(all(test, feature = "parity"))]
                thumbnail_ready: Some(thumbnail_ready_receiver),
                blurred: None,
                path: path.clone(),
                video: None,
                export_cancel: None,
                hover_progress: 0.0,
                last_frame: None,
                hovered: false,
                busy: false,
                deleting: false,
                copying: false,
                finalizing: finalization.is_some(),
                completed: None,
                export_progress: None,
                dismiss_token,
                #[cfg(target_os = "macos")]
                dismiss_viewport_clipped: Cell::new(false),
                entered_at,
                layout_y: None,
                layout_animation: None,
                dismiss_animation: None,
            },
        );
        Self::load_screenshot_thumbnails(
            id,
            path,
            1,
            thumbnail_canceled,
            #[cfg(all(test, feature = "parity"))]
            Some(thumbnail_ready_sender),
            #[cfg(not(all(test, feature = "parity")))]
            thumbnail_ready_sender,
            cx,
        );
        Self::watch_finalization(id, finalization, cx);
    }

    fn watch_finalization(
        id: u64,
        finalization: Option<smol::channel::Receiver<()>>,
        cx: &mut App,
    ) {
        let Some(finalization) = finalization else {
            return;
        };
        let Some(handle) = registry::handle(WindowKind::CapturePreview, cx)
            .and_then(|handle| handle.downcast::<CapturePreviewWindow>())
        else {
            return;
        };
        cx.spawn(async move |cx| {
            let _ = finalization.recv().await;
            cx.update(|cx| {
                let _ = handle.update(cx, |view, _, cx| {
                    if let Some(preview) = view.previews.iter_mut().find(|preview| preview.id == id)
                    {
                        preview.finalizing = false;
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn open_video(
        cx: &mut App,
        project: PathBuf,
        finalization: Option<smol::channel::Receiver<()>>,
    ) {
        let id = NEXT_PREVIEW_ID.fetch_add(1, Ordering::Relaxed);
        let dismiss_token = Arc::new(AtomicU64::new(0));
        let entered_at = cx.background_executor().now();
        Self::push_preview(
            cx,
            id,
            dismiss_token.clone(),
            CapturePreview {
                id,
                kind: PreviewKind::Video,
                image: None,
                thumbnail_loading: true,
                thumbnail_cancel: None,
                thumbnail_generation: 0,
                #[cfg(all(test, feature = "parity"))]
                thumbnail_ready: None,
                blurred: None,
                path: project,
                video: None,
                export_cancel: None,
                hover_progress: 0.0,
                last_frame: None,
                hovered: false,
                busy: false,
                deleting: false,
                copying: false,
                finalizing: finalization.is_some(),
                completed: None,
                export_progress: None,
                dismiss_token,
                #[cfg(target_os = "macos")]
                dismiss_viewport_clipped: Cell::new(false),
                entered_at,
                layout_y: None,
                layout_animation: None,
                dismiss_animation: None,
            },
        );
        pump_video_preview(cx, id);
        Self::watch_finalization(id, finalization, cx);
    }

    fn load_screenshot_thumbnails(
        id: u64,
        path: PathBuf,
        generation: u64,
        thumbnail_canceled: smol::channel::Receiver<()>,
        thumbnail_ready: Option<smol::channel::Sender<()>>,
        cx: &mut App,
    ) {
        let Some(handle) = registry::handle(WindowKind::CapturePreview, cx)
            .and_then(|handle| handle.downcast::<CapturePreviewWindow>())
        else {
            return;
        };
        let active = handle
            .update(cx, |view, _, _| {
                view.previews
                    .iter()
                    .any(|preview| thumbnail_preview_matches(preview, id, &path, generation))
            })
            .unwrap_or(false);
        if !active {
            return;
        }
        let decode_slots = preview_thumbnail_decode_slots(cx);
        cx.spawn(async move |cx| {
            let permit = smol::future::race(async { Some(decode_slots.acquire().await) }, async {
                let _ = thumbnail_canceled.recv().await;
                None
            })
            .await;
            let Some(_permit) = permit else { return };
            let active = cx.update(|cx| {
                registry::handle(WindowKind::CapturePreview, cx)
                    .and_then(|handle| handle.downcast::<CapturePreviewWindow>())
                    .is_some_and(|handle| {
                        handle
                            .update(cx, |view, _, _| {
                                view.previews.iter().any(|preview| {
                                    thumbnail_preview_matches(preview, id, &path, generation)
                                })
                            })
                            .unwrap_or(false)
                    })
            });
            if !active {
                return;
            }
            let decode_path = path.clone();
            let (image, blurred) = cx
                .background_executor()
                .spawn(async move { load_preview_thumbnails(&decode_path) })
                .await;
            #[cfg(all(test, feature = "parity"))]
            let mut thumbnail_ready = thumbnail_ready;
            #[cfg(not(all(test, feature = "parity")))]
            let _ = thumbnail_ready;
            cx.update(|cx| {
                let Some(handle) = registry::handle(WindowKind::CapturePreview, cx)
                    .and_then(|handle| handle.downcast::<CapturePreviewWindow>())
                else {
                    return;
                };
                let timer = handle
                    .update(cx, |view, _, cx| {
                        let revealed = view.revealed;
                        let preview =
                            thumbnail_preview_mut(&mut view.previews, id, &path, generation)?;
                        preview.image = image;
                        preview.blurred = blurred;
                        preview.thumbnail_loading = false;
                        preview.thumbnail_cancel.take();
                        #[cfg(all(test, feature = "parity"))]
                        if let Some(ready) = thumbnail_ready.take() {
                            let _ = ready.try_send(());
                        }
                        let timer = revealed.then(|| {
                            preview.dismiss_token.fetch_add(1, Ordering::Relaxed);
                            (preview.id, preview.dismiss_token.clone())
                        });
                        cx.notify();
                        timer
                    })
                    .ok()
                    .flatten();
                if let Some((id, dismiss_token)) = timer {
                    schedule_auto_dismiss(handle.into(), id, cx, dismiss_token);
                }
            });
        })
        .detach();
    }

    fn push_preview(cx: &mut App, id: u64, dismiss_token: Arc<AtomicU64>, preview: CapturePreview) {
        let mut preview = Some(preview);

        let existing = registry::handle(WindowKind::CapturePreview, cx);
        if let Some(handle) = existing {
            let updated = handle
                .downcast::<CapturePreviewWindow>()
                .and_then(|handle| {
                    handle
                        .update(cx, |view, window, cx| {
                            let Some(preview) = preview.take() else {
                                return false;
                            };
                            if view.active_preview_count() >= PREVIEW_MAX_STACK {
                                if let Some(oldest) = view
                                    .previews
                                    .iter()
                                    .find(|preview| {
                                        preview.dismiss_animation.is_none() && !preview.busy
                                    })
                                    .map(|preview| preview.id)
                                {
                                    begin_remove_preview(
                                        view,
                                        oldest,
                                        DismissBehavior::Automatic,
                                        window,
                                        cx,
                                    );
                                }
                            }
                            view.previews.push(preview);
                            configure_stack_window(window, cx, view.window_preview_count());
                            #[cfg(windows)]
                            if !view.revealed {
                                schedule_preview_reveal(window, cx.entity());
                            }
                            cx.notify();
                            view.revealed
                                && view
                                    .previews
                                    .iter()
                                    .find(|preview| preview.id == id)
                                    .is_some_and(|preview| !preview.thumbnail_loading)
                        })
                        .ok()
                });
            if let Some(revealed) = updated {
                if revealed {
                    schedule_auto_dismiss(handle, id, cx, dismiss_token);
                }
                return;
            }
            registry::forget(WindowKind::CapturePreview, cx);
        }

        let Some(preview) = preview else {
            return;
        };
        Self::open_stack_window(cx, vec![preview]);
    }

    pub fn reposition(cx: &mut App) {
        let Some(stack) = registry::handle(WindowKind::CapturePreview, cx) else {
            return;
        };
        let Some(handle) = stack.downcast::<CapturePreviewWindow>() else {
            registry::forget(WindowKind::CapturePreview, cx);
            return;
        };
        #[cfg(any(windows, target_os = "macos"))]
        {
            let moved = handle
                .update(cx, |view, window, cx| {
                    #[cfg(target_os = "macos")]
                    {
                        view.display_menu.close(window, cx);
                        view.pointer_inside = false;
                        view.clear_native_tooltip(window);
                    }
                    configure_stack_window(window, cx, view.window_preview_count());
                    cx.notify();
                })
                .is_ok();
            if !moved {
                registry::forget(WindowKind::CapturePreview, cx);
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let previews =
                handle.update(cx, |view, _window, _cx| std::mem::take(&mut view.previews));
            let Ok(previews) = previews else {
                registry::forget(WindowKind::CapturePreview, cx);
                return;
            };
            registry::forget(WindowKind::CapturePreview, cx);
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            if !previews.is_empty() {
                let mut previews = previews;
                for preview in previews.iter_mut() {
                    if preview.kind == PreviewKind::Video {
                        preview.video = None;
                    }
                }
                let thumbnail_loads = restart_screenshot_thumbnail_loads(&mut previews);
                let ids: Vec<u64> = previews
                    .iter()
                    .filter(|preview| preview.kind == PreviewKind::Video)
                    .map(|preview| preview.id)
                    .collect();
                Self::open_stack_window(cx, previews);
                for (id, path, generation, canceled, ready_sender) in thumbnail_loads {
                    Self::load_screenshot_thumbnails(
                        id,
                        path,
                        generation,
                        canceled,
                        ready_sender,
                        cx,
                    );
                }
                for id in ids {
                    pump_video_preview(cx, id);
                }
            }
        }
    }

    #[cfg(windows)]
    pub(crate) fn prewarm(cx: &mut App) {
        if registry::handle(WindowKind::CapturePreview, cx).is_some() {
            return;
        }
        Self::open_stack_window(cx, Vec::new());
    }

    #[cfg(not(windows))]
    pub(crate) fn prewarm(_cx: &mut App) {}

    #[cfg(windows)]
    pub(crate) fn discard_idle(cx: &mut App) {
        let Some(handle) = registry::handle(WindowKind::CapturePreview, cx) else {
            return;
        };
        let Some(handle) = handle.downcast::<CapturePreviewWindow>() else {
            registry::forget(WindowKind::CapturePreview, cx);
            return;
        };
        let idle = handle
            .update(cx, |view, _, _| !view.revealed && view.previews.is_empty())
            .unwrap_or(true);
        if idle {
            registry::forget(WindowKind::CapturePreview, cx);
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    #[cfg(not(windows))]
    pub(crate) fn discard_idle(_cx: &mut App) {}

    fn open_stack_window(cx: &mut App, previews: Vec<CapturePreview>) {
        let announce = !previews.is_empty();
        let (bounds, display_id) = preview_stack_placement(cx, previews.len());
        let window_bounds = display_id
            .and_then(|id| cx.find_display(id))
            .map(|display| crate::system::work_area::local_window_bounds(bounds, display.as_ref()))
            .unwrap_or(bounds);
        let failure_body = match previews.as_slice() {
            [preview] => match preview.kind {
                PreviewKind::Screenshot => {
                    "The screenshot was saved, but its preview could not be opened."
                }
                PreviewKind::Video => {
                    "The recording was saved, but its preview could not be opened."
                }
            },
            _ => "The saved previews could not be opened.",
        };
        #[cfg(target_os = "linux")]
        let layer_anchor =
            match PreviewCorner::parse(&crate::state::state(cx).config.get().preview.corner) {
                PreviewCorner::TopLeft => {
                    gpui::layer_shell::Anchor::TOP | gpui::layer_shell::Anchor::LEFT
                }
                PreviewCorner::TopRight => {
                    gpui::layer_shell::Anchor::TOP | gpui::layer_shell::Anchor::RIGHT
                }
                PreviewCorner::BottomLeft => {
                    gpui::layer_shell::Anchor::BOTTOM | gpui::layer_shell::Anchor::LEFT
                }
                PreviewCorner::BottomRight => {
                    gpui::layer_shell::Anchor::BOTTOM | gpui::layer_shell::Anchor::RIGHT
                }
            };
        let make_options = || {
            super::popup_window_options(
                window_bounds,
                super::PopupWindowConfig {
                    focus: false,
                    show: !cfg!(windows),
                    movable: true,
                    display_id,
                    ..Default::default()
                },
            )
        };
        let build_preview = |window: &mut Window, cx: &mut App| {
            window.set_window_title("Poratake capture preview");
            super::remove_popup_frame(window);
            #[cfg(all(target_os = "macos", not(test)))]
            super::pin_macos_window_contents(window, preview_bottom_aligned(cx));
            #[cfg(windows)]
            if !cfg!(test) {
                crate::system::window_surface::prepare_transparent_surface(window);
                crate::system::window_surface::stage(window, bounds, None, false);
                sync_preview_viewport(window, bounds);
            }
            let handle = window.window_handle();
            let display_observer = cx.observe_displays(move |_, cx| {
                let Some(preview) = handle.downcast::<CapturePreviewWindow>() else {
                    return;
                };
                if preview
                    .update(cx, |view, window, cx| {
                        view.display_menu.close(window, cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
                cx.defer(move |cx| {
                    if registry::handle(WindowKind::CapturePreview, cx) == Some(handle) {
                        CapturePreviewWindow::reposition(cx);
                    }
                });
            });
            let view = cx.new(|_| Self {
                previews,
                revealed: !cfg!(windows) || cfg!(test),
                layout_generation: 0,
                #[cfg(target_os = "macos")]
                pointer_inside: false,
                #[cfg(target_os = "macos")]
                keyboard_controls: false,
                #[cfg(target_os = "macos")]
                pending_keyboard_tab: None,
                #[cfg(target_os = "macos")]
                viewport_scroll: None,
                display_menu: crate::ui::menu::MenuHandle::new(),
                tooltip_presenter: crate::ui::tooltip::NativeTooltipPresenter::new(
                    "capture-preview",
                ),
                _display_observer: Some(display_observer),
                _visibility_observer: None,
            });
            view.update(cx, |view, cx| {
                view._visibility_observer = Some(cx.observe_window_visibility(
                    window,
                    |view, visibility, window, cx| {
                        let visible = visibility.is_visible();
                        for preview in &view.previews {
                            if let Some(video) = &preview.video {
                                let _ = video.visibility_changed.try_send(());
                            }
                            #[cfg(target_os = "macos")]
                            if !visible {
                                preview.dismiss_token.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        #[cfg(target_os = "macos")]
                        if visible {
                            let handle = window.window_handle();
                            cx.defer(move |cx| {
                                if registry::handle(WindowKind::CapturePreview, cx) == Some(handle)
                                {
                                    schedule_revealed_previews(handle, cx);
                                }
                            });
                        } else {
                            view.pointer_inside = false;
                            view.clear_native_tooltip(window);
                            cx.notify();
                        }
                        #[cfg(not(target_os = "macos"))]
                        {
                            let _ = (visible, window, cx);
                        }
                    },
                ));
            });
            #[cfg(windows)]
            if announce {
                schedule_preview_reveal(window, view.clone());
            }
            view
        };
        #[cfg(target_os = "linux")]
        let opened = super::open_wayland_layer_or_fallback(
            cx,
            gpui::layer_shell::LayerShellOptions {
                namespace: "poratake-preview".to_string(),
                layer: gpui::layer_shell::Layer::Overlay,
                anchor: layer_anchor,
                margin: Some((
                    px(chrome::PREVIEW_MARGIN - chrome::PREVIEW_SHADOW_PADDING),
                    px(chrome::PREVIEW_MARGIN - chrome::PREVIEW_SHADOW_PADDING),
                    px(chrome::PREVIEW_MARGIN - chrome::PREVIEW_SHADOW_PADDING),
                    px(chrome::PREVIEW_MARGIN - chrome::PREVIEW_SHADOW_PADDING),
                )),
                keyboard_interactivity: gpui::layer_shell::KeyboardInteractivity::None,
                ..Default::default()
            },
            make_options,
            build_preview,
        );
        #[cfg(not(target_os = "linux"))]
        let opened = cx
            .open_window_sync(make_options(), build_preview)
            .map(|handle| (handle, false));
        if let Ok((handle, _)) = opened {
            let handle: AnyWindowHandle = handle.into();
            registry::remember(WindowKind::CapturePreview, handle, cx);
            if announce {
                schedule_revealed_previews(handle, cx);
            }
        } else if announce {
            crate::windows::toast::Toast::show(cx, "Preview unavailable", failure_body);
        }
    }
}

#[cfg(windows)]
fn sync_preview_viewport(window: &mut Window, bounds: Bounds<gpui::Pixels>) {
    window.resize(bounds.size);
}

#[cfg(any(windows, test))]
fn preview_viewport_ready(
    viewport: gpui::Size<gpui::Pixels>,
    bounds: Bounds<gpui::Pixels>,
) -> bool {
    viewport == bounds.size
}

#[cfg(windows)]
fn schedule_preview_reveal(window: &mut Window, view: Entity<CapturePreviewWindow>) {
    if cfg!(test) {
        return;
    }
    let handle = window.window_handle();
    window.on_next_frame(move |window, cx| {
        reveal_preview_when_ready(window, handle, view, false, cx);
    });
}

#[cfg(windows)]
fn reveal_preview_when_ready(
    window: &mut Window,
    handle: AnyWindowHandle,
    view: Entity<CapturePreviewWindow>,
    configured: bool,
    cx: &mut App,
) {
    let (bounds, display_id) = preview_stack_placement(cx, PREVIEW_MAX_STACK);
    let native_window = crate::windows::window_hwnd(window);
    #[cfg(feature = "parity")]
    let simulate_headless = native_window.is_none() && simulate_headless_preview_reveal();
    #[cfg(not(feature = "parity"))]
    let simulate_headless = false;
    if native_window.is_none() && !simulate_headless {
        fail_preview_reveal(window, view, cx);
        return;
    }
    let display = display_id.and_then(|id| cx.find_display(id));
    let scale = display
        .as_ref()
        .map(|display| crate::system::work_area::capture_scale_factor(display.as_ref(), cx))
        .unwrap_or_else(|| window.scale_factor());
    if let Some(hwnd) = native_window {
        crate::system::window_composition::apply_window_bounds(hwnd, bounds, scale);
    }
    if !preview_viewport_ready(window.viewport_size(), bounds) {
        sync_preview_viewport(window, bounds);
        window.on_next_frame(move |window, cx| {
            reveal_preview_when_ready(window, handle, view, false, cx)
        });
        return;
    }
    let count = view.update(cx, |view, _| view.active_preview_count());
    if count == 0 {
        fail_preview_reveal(window, view, cx);
        return;
    }
    configure_preview_stack_window(window, count, preview_bottom_aligned(cx));
    if !configured {
        window.on_next_frame(move |window, cx| {
            reveal_preview_when_ready(window, handle, view, true, cx)
        });
        return;
    }
    if let Some(hwnd) = native_window {
        crate::system::window_composition::reveal_window(hwnd, false);
        if !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd).as_bool() } {
            fail_preview_reveal(window, view, cx);
            return;
        }
    }
    reveal_preview_stack_view(handle, view, cx);
}

#[cfg(windows)]
fn fail_preview_reveal(window: &mut Window, view: Entity<CapturePreviewWindow>, cx: &mut App) {
    let failure_body = view.update(cx, |view, _| {
        for preview in &mut view.previews {
            cancel_thumbnail_load(preview);
        }
        preview_open_failure_body(&view.previews)
    });
    registry::forget(WindowKind::CapturePreview, cx);
    window.remove_window();
    crate::windows::toast::Toast::show(cx, "Preview unavailable", failure_body);
}

#[cfg(any(windows, test))]
fn reveal_preview_stack_view(
    handle: AnyWindowHandle,
    view: Entity<CapturePreviewWindow>,
    cx: &mut App,
) {
    let timers = view.update(cx, |view, _| {
        if view.revealed {
            return None;
        }
        view.revealed = true;
        for preview in &view.previews {
            if let Some(video) = &preview.video {
                let _ = video.visibility_changed.try_send(());
            }
        }
        Some(
            view.previews
                .iter()
                .filter(|preview| !preview.thumbnail_loading)
                .map(|preview| (preview.id, preview.dismiss_token.clone()))
                .collect::<Vec<_>>(),
        )
    });
    let Some(timers) = timers else { return };
    for (id, dismiss_token) in timers {
        schedule_auto_dismiss(handle, id, cx, dismiss_token);
    }
}

#[cfg(windows)]
fn preview_open_failure_body(previews: &[CapturePreview]) -> &'static str {
    match previews {
        [preview] => match preview.kind {
            PreviewKind::Screenshot => {
                "The screenshot was saved, but its preview could not be opened."
            }
            PreviewKind::Video => "The recording was saved, but its preview could not be opened.",
        },
        _ => "The saved previews could not be opened.",
    }
}

fn schedule_revealed_previews(handle: AnyWindowHandle, cx: &mut App) {
    let timers = handle
        .downcast::<CapturePreviewWindow>()
        .and_then(|handle| {
            handle
                .update(cx, |view, _, _| {
                    view.revealed.then(|| {
                        view.previews
                            .iter()
                            .filter(|preview| {
                                !preview.thumbnail_loading && preview.dismiss_animation.is_none()
                            })
                            .map(|preview| (preview.id, preview.dismiss_token.clone()))
                            .collect::<Vec<_>>()
                    })
                })
                .ok()
        })
        .flatten();
    let Some(timers) = timers else { return };
    for (id, dismiss_token) in timers {
        schedule_auto_dismiss(handle, id, cx, dismiss_token);
    }
}

const DISMISS_RETRY: Duration = Duration::from_millis(250);

#[derive(Debug, PartialEq, Eq)]
enum DismissVerdict {
    Ready,
    Blocked,
    Gone,
}

fn schedule_auto_dismiss(
    handle: AnyWindowHandle,
    id: u64,
    cx: &mut App,
    dismiss_token: Arc<AtomicU64>,
) {
    let preview = crate::state::state(cx).config.get().preview;
    if !preview.auto_dismiss {
        return;
    }
    let Ok(timeout) = Duration::try_from_secs_f64(preview.auto_dismiss_seconds) else {
        return;
    };
    if timeout.is_zero() {
        return;
    }
    let Some(deadline) = cx.background_executor().now().checked_add(timeout) else {
        return;
    };
    let generation = dismiss_token.fetch_add(1, Ordering::Relaxed) + 1;
    cx.spawn(async move |cx| {
        let mut elapsed = false;
        loop {
            let verdict = cx.update(|cx| dismiss_verdict(handle, id, generation, cx));
            match verdict {
                DismissVerdict::Gone => return,
                _ if !elapsed => {
                    let executor = cx.background_executor();
                    let remaining = deadline.saturating_duration_since(executor.now());
                    if !remaining.is_zero() {
                        executor.timer(remaining).await;
                    }
                    elapsed = true;
                }
                DismissVerdict::Ready => {
                    let removed = cx.update(|cx| {
                        handle
                            .downcast::<CapturePreviewWindow>()
                            .is_some_and(|handle| {
                                handle
                                    .update(cx, |view, window, cx| {
                                        begin_remove_preview(
                                            view,
                                            id,
                                            DismissBehavior::Automatic,
                                            window,
                                            cx,
                                        )
                                    })
                                    .is_ok()
                            })
                    });
                    if removed {
                        return;
                    }
                }
                DismissVerdict::Blocked => {
                    cx.background_executor().timer(DISMISS_RETRY).await;
                }
            }
        }
    })
    .detach();
}

fn dismiss_verdict(
    handle: AnyWindowHandle,
    id: u64,
    generation: u64,
    cx: &mut App,
) -> DismissVerdict {
    let Some(handle) = handle.downcast::<CapturePreviewWindow>() else {
        return DismissVerdict::Gone;
    };
    handle
        .update(cx, |view, window, cx| {
            #[cfg(target_os = "macos")]
            if !window.is_visible() {
                return DismissVerdict::Gone;
            }
            let Some(preview) = view.previews.iter().find(|preview| preview.id == id) else {
                return DismissVerdict::Gone;
            };
            let verdict = dismiss_state(
                preview.dismiss_token.load(Ordering::Relaxed),
                generation,
                preview.hovered,
                view.preview_window_hovered(window),
                view.keyboard_controls_visible(window)
                    || preview.thumbnail_loading
                    || preview.finalizing
                    || preview.is_busy()
                    || preview.completed.is_some()
                    || view
                        .display_menu
                        .is_open_for(&format!("preview-display-menu-{id}"), cx),
            );
            #[cfg(target_os = "macos")]
            if verdict != DismissVerdict::Gone && view.preview_is_clipped(preview, window) {
                preview.dismiss_viewport_clipped.set(true);
                return DismissVerdict::Gone;
            }
            verdict
        })
        .unwrap_or(DismissVerdict::Gone)
}

fn dismiss_state(
    current_generation: u64,
    generation: u64,
    hovered: bool,
    window_hovered: bool,
    blocked: bool,
) -> DismissVerdict {
    if current_generation != generation {
        return DismissVerdict::Gone;
    }
    if hovered && window_hovered || blocked {
        return DismissVerdict::Blocked;
    }
    DismissVerdict::Ready
}

/// Starts the autoplay loop for a video preview: the decoder opens on a
/// background thread, then a tick decodes the looped playhead time into the
/// thumbnail until the preview is removed.
fn pump_video_preview(cx: &mut App, id: u64) {
    let Some(stack) = registry::handle(WindowKind::CapturePreview, cx) else {
        return;
    };
    let Some(handle) = stack.downcast::<CapturePreviewWindow>() else {
        return;
    };
    let started = handle
        .update(cx, |view, _, cx| {
            let preview = view.previews.iter().find(|preview| preview.id == id)?;
            if preview.kind != PreviewKind::Video
                || preview.video.is_some()
                || preview.dismiss_animation.is_some()
            {
                return None;
            }
            let video_path = crate::video::project::recording_video_path(&preview.path);
            cx.spawn(async move |entity, cx| {
                let initial_max_size = video_thumbnail_initial_max_size();
                let decoder = cx
                    .background_executor()
                    .spawn(async move {
                        let decoder = crate::video::decoder::VideoDecoder::open_with_max_size(
                            &video_path,
                            Some(initial_max_size),
                        )?;
                        let info = decoder.info();
                        let target_size = video_thumbnail_decode_size(info);
                        let initial_resolved = crate::video::decoder::resolve_decode_dimensions(
                            info.width,
                            info.height,
                            Some(initial_max_size),
                        );
                        let target_resolved = crate::video::decoder::resolve_decode_dimensions(
                            info.width,
                            info.height,
                            target_size,
                        );
                        if target_resolved != initial_resolved {
                            decoder.set_preview_max_size(target_size);
                        }
                        Some(decoder)
                    })
                    .await;
                let Some(decoder) = decoder else {
                    cx.update(|cx| apply_video_preview_frame(handle.into(), &entity, id, None, cx));
                    return;
                };
                let duration = decoder.info().duration;
                let decoder = Arc::new(decoder);
                let (visibility_changed, visibility_changes) = smol::channel::bounded(1);
                let surface_id = gpui::RenderImage::allocate_id();
                let blurred_surface_id = gpui::RenderImage::allocate_id();
                let surface_revision = Arc::new(AtomicU64::new(0));
                let attached = cx.update(|cx| {
                    entity
                        .update(cx, |view, cx| {
                            let preview =
                                view.previews.iter_mut().find(|preview| preview.id == id)?;
                            if preview.dismiss_animation.is_some() {
                                return None;
                            }
                            preview.video = Some(VideoPlayback {
                                decoder,
                                duration,
                                started: cx.background_executor().now(),
                                in_flight: false,
                                frames_released: false,
                                #[cfg(target_os = "macos")]
                                viewport_clipped: Cell::new(false),
                                visibility_changed,
                            });
                            cx.notify();
                            Some(())
                        })
                        .ok()
                        .flatten()
                });
                if attached.is_none() {
                    return;
                };
                let mut first_frame = true;
                let mut wait_for_visibility = false;
                loop {
                    if !first_frame {
                        let awake = if wait_for_visibility {
                            visibility_changes.recv().await.is_ok()
                        } else {
                            smol::future::or(
                                async { visibility_changes.recv().await.is_ok() },
                                async {
                                    cx.background_executor().timer(VIDEO_PLAYBACK_TICK).await;
                                    true
                                },
                            )
                            .await
                        };
                        if !awake {
                            return;
                        }
                        wait_for_visibility = false;
                    }
                    first_frame = false;
                    let job = cx.update(|cx| {
                        handle
                            .update(cx, |view, _window, cx| {
                                let index =
                                    view.previews.iter().position(|preview| preview.id == id)?;
                                #[cfg(target_os = "macos")]
                                let clipped =
                                    view.preview_is_clipped(&view.previews[index], _window);
                                #[cfg(not(target_os = "macos"))]
                                let clipped = false;
                                let now = cx.background_executor().now();
                                let menu_open = view
                                    .display_menu
                                    .is_open_for(&format!("preview-display-menu-{id}"), cx);
                                let preview = &mut view.previews[index];
                                let blur = preview.hovered
                                    || preview.is_busy()
                                    || menu_open
                                    || preview.dismiss_animation.is_some_and(|animation| {
                                        animation.controls_progress.is_some()
                                    });
                                let playback = preview.video.as_mut()?;
                                if playback.in_flight {
                                    return None;
                                }
                                #[cfg(target_os = "macos")]
                                playback.viewport_clipped.set(clipped);
                                if clipped || (!_window.is_visible() && !preview.thumbnail_loading)
                                {
                                    wait_for_visibility = true;
                                    if !playback.frames_released {
                                        playback.decoder.release_frames();
                                        playback.frames_released = true;
                                    }
                                    return None;
                                }
                                playback.frames_released = false;
                                playback.in_flight = true;
                                let time = (!preview.thumbnail_loading).then(|| {
                                    looped_playhead(
                                        now.saturating_duration_since(playback.started)
                                            .as_secs_f64(),
                                        playback.duration,
                                    )
                                });
                                Some((playback.decoder.clone(), time, blur))
                            })
                            .ok()
                            .flatten()
                    });
                    let Some((decoder, time, blur)) = job else {
                        let alive = entity
                            .update(cx, |view, _| {
                                view.previews
                                    .iter()
                                    .any(|preview| preview.id == id && preview.video.is_some())
                            })
                            .unwrap_or(false);
                        if !alive {
                            return;
                        }
                        continue;
                    };
                    let revision = surface_revision.clone();
                    let frame = cx
                        .background_executor()
                        .spawn({
                            async move {
                                let frame = match time {
                                    Some(time) => decoder.frame_at_size(
                                        time,
                                        video_thumbnail_decode_size(decoder.info()),
                                        None,
                                    ),
                                    None => decoder.first_frame(),
                                };
                                frame.and_then(|frame| {
                                    video_thumbnails_streaming(
                                        &frame,
                                        blur,
                                        surface_id,
                                        blurred_surface_id,
                                        &revision,
                                    )
                                })
                            }
                        })
                        .await;
                    cx.update(|cx| {
                        apply_video_preview_frame(handle.into(), &entity, id, frame, cx)
                    });
                }
            })
            .detach();
            Some(())
        })
        .ok()
        .flatten();
    let _ = started;
}

fn video_thumbnail_initial_max_size() -> (u32, u32) {
    let side =
        (f64::from(PREVIEW_HEIGHT) * VIDEO_THUMBNAIL_OVERSAMPLING * (16.0 / 9.0)).ceil() as u32;
    (side, side)
}

fn video_thumbnail_decode_size(info: crate::video::decoder::VideoInfo) -> Option<(u32, u32)> {
    if !info.is_valid() {
        return None;
    }
    let (width, height) = (f64::from(info.width), f64::from(info.height));
    let cover = f64::max(
        f64::from(PREVIEW_WIDTH) / width,
        f64::from(PREVIEW_HEIGHT) / height,
    );
    let scale = cover * VIDEO_THUMBNAIL_OVERSAMPLING;
    (scale < 1.0).then(|| {
        (
            (width * scale).ceil() as u32,
            (height * scale).ceil() as u32,
        )
    })
}

type VideoThumbnails = (Arc<gpui::RenderImage>, Option<Arc<gpui::RenderImage>>);

fn apply_video_preview_frame(
    handle: AnyWindowHandle,
    entity: &gpui::WeakEntity<CapturePreviewWindow>,
    id: u64,
    frame: Option<VideoThumbnails>,
    cx: &mut App,
) {
    let dismiss_token = entity
        .update(cx, |view, cx| {
            let preview = view.previews.iter_mut().find(|preview| preview.id == id)?;
            if preview.dismiss_animation.is_some() {
                return None;
            }
            if let Some(playback) = preview.video.as_mut() {
                playback.in_flight = false;
            }
            if let Some((image, blurred)) = frame {
                let next_id = image.id;
                let next_blurred_id = blurred.as_ref().map(|blurred| blurred.id);
                if let Some(previous) = preview.image.replace(image) {
                    if previous.id != next_id {
                        cx.drop_image(previous, None);
                    }
                }
                if let Some(previous) = std::mem::replace(&mut preview.blurred, blurred) {
                    if Some(previous.id) != next_blurred_id {
                        cx.drop_image(previous, None);
                    }
                }
            }
            let finished_loading = std::mem::take(&mut preview.thumbnail_loading);
            cx.notify();
            (finished_loading && view.revealed).then(|| preview.dismiss_token.clone())
        })
        .ok()
        .flatten();
    if let Some(dismiss_token) = dismiss_token {
        schedule_auto_dismiss(handle, id, cx, dismiss_token);
    }
}

fn looped_playhead(elapsed: f64, duration: f64) -> f64 {
    if duration.is_finite() && duration > 0.0 {
        elapsed % duration
    } else {
        0.0
    }
}

fn streaming_bgra_thumbnail(
    id: gpui::ImageId,
    revision: u64,
    width: u32,
    height: u32,
    bytes: Vec<u8>,
) -> Arc<gpui::RenderImage> {
    Arc::new(gpui::RenderImage::new_streaming(
        id,
        revision,
        gpui::size(
            gpui::DevicePixels(width as i32),
            gpui::DevicePixels(height as i32),
        ),
        Arc::new(bytes),
    ))
}

fn video_thumbnails_streaming(
    frame: &crate::video::decoder::DecodedFrame,
    blur: bool,
    surface_id: gpui::ImageId,
    blurred_surface_id: gpui::ImageId,
    revision: &AtomicU64,
) -> Option<VideoThumbnails> {
    if frame.width == 0 || frame.height == 0 {
        return None;
    }
    let decoded = image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(
        frame.width,
        frame.height,
        &frame.bgra,
    )?;
    let target_w = PREVIEW_WIDTH as u32;
    let target_h = PREVIEW_HEIGHT as u32;
    let wratio = target_w as f64 / frame.width as f64;
    let hratio = target_h as f64 / frame.height as f64;
    let ratio = f64::max(wratio, hratio);
    let inter_w = (frame.width as f64 * ratio).round().max(1.0) as u32;
    let inter_h = (frame.height as f64 * ratio).round().max(1.0) as u32;
    let resized = image::imageops::resize(
        &decoded,
        inter_w,
        inter_h,
        image::imageops::FilterType::Triangle,
    );
    let crop_x = inter_w.saturating_sub(target_w) / 2;
    let crop_y = inter_h.saturating_sub(target_h) / 2;
    let mut buffer =
        image::imageops::crop_imm(&resized, crop_x, crop_y, target_w, target_h).to_image();
    let rev = revision.fetch_add(1, Ordering::Relaxed) + 1;
    if !blur {
        return Some((
            streaming_bgra_thumbnail(surface_id, rev, target_w, target_h, buffer.into_raw()),
            None,
        ));
    }
    for pixel in buffer.as_mut().as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let blurred = crate::editor::export::from_rgba(&buffer).map(|mut pixmap| {
        crate::render::blur::blur(&mut pixmap, BLUR_SIGMA);
        let mut bgra = crate::editor::export::to_rgba(&pixmap);
        for pixel in bgra.as_mut().as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        streaming_bgra_thumbnail(
            blurred_surface_id,
            rev,
            pixmap.width(),
            pixmap.height(),
            bgra.into_raw(),
        )
    });
    let mut sharp_bgra = buffer.into_raw();
    for pixel in sharp_bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some((
        streaming_bgra_thumbnail(surface_id, rev, target_w, target_h, sharp_bgra),
        blurred,
    ))
}

#[cfg(test)]
fn video_thumbnails(
    frame: &crate::video::decoder::DecodedFrame,
    blur: bool,
) -> Option<VideoThumbnails> {
    let revision = AtomicU64::new(0);
    video_thumbnails_streaming(
        frame,
        blur,
        gpui::RenderImage::allocate_id(),
        gpui::RenderImage::allocate_id(),
        &revision,
    )
}

fn run_quick_video_export(
    project: PathBuf,
    progress: Arc<AtomicU32>,
    progress_changed: smol::channel::Sender<()>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
) -> (Result<PathBuf, String>, bool) {
    let (state, camera_segments_were_saved) =
        crate::windows::video_editor::model::load_state_with_camera_segments_presence(&project);
    let output = crate::video::export::default_output_path(&project, &state);
    let result = crate::video::export::run_with_camera_segments_presence(
        crate::video::export::Request {
            project,
            output,
            state,
        },
        camera_segments_were_saved,
        &mut |value| {
            if store_export_progress(&progress, value) {
                let _ = progress_changed.try_send(());
            }
        },
        &|| cancel.load(Ordering::Relaxed),
    );
    let cancelled = cancel.load(Ordering::Relaxed);
    (result, cancelled)
}

fn start_video_export(
    id: u64,
    project: PathBuf,
    entity: gpui::WeakEntity<CapturePreviewWindow>,
    cx: &mut App,
) {
    let prepared = registry::handle(WindowKind::CapturePreview, cx)
        .and_then(|stack| stack.downcast::<CapturePreviewWindow>())
        .and_then(|handle| {
            handle
                .update(cx, |view, _, cx| {
                    let preview = view.previews.iter_mut().find(|preview| preview.id == id)?;
                    if preview.finalizing || preview.is_busy() || preview.completed.is_some() {
                        return None;
                    }
                    preview.busy = true;
                    preview.dismiss_token.fetch_add(1, Ordering::Relaxed);
                    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    preview.export_cancel = Some(cancel.clone());
                    let progress = Arc::new(AtomicU32::new(0));
                    preview.export_progress = Some(progress.clone());
                    cx.notify();
                    Some((cancel, progress, preview.dismiss_token.clone()))
                })
                .ok()
                .flatten()
        });
    let Some((cancel, progress, dismiss_token)) = prepared else {
        return;
    };
    let (progress_changed, progress_changes) = smol::channel::bounded(1);
    cx.spawn({
        let entity = entity.clone();
        async move |cx| {
            while progress_changes.recv().await.is_ok() {
                if entity.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let output = cx
            .background_executor()
            .spawn({
                let project = project.clone();
                async move {
                    let (result, cancelled) =
                        run_quick_video_export(project, progress, progress_changed, cancel.clone());
                    let copied = match &result {
                        Ok(path) if !cancelled && !cancel.load(Ordering::Relaxed) => {
                            crate::system::clipboard::ClipboardService::write_file(path)
                        }
                        _ => false,
                    };
                    (result, cancelled || cancel.load(Ordering::Relaxed), copied)
                }
            })
            .await;
        cx.update(|cx| {
            let handle = registry::handle(WindowKind::CapturePreview, cx);
            let _ = entity.update(cx, |view, cx| {
                if let Some(preview) = view.previews.iter_mut().find(|preview| preview.id == id) {
                    preview.busy = false;
                    preview.export_cancel = None;
                    preview.export_progress = None;
                }
                cx.notify();
            });
            let (result, cancelled, copied) = output;
            match result {
                Ok(_) if !cancelled && !copied => {
                    report_copy_failure(cx, "could not put the recording on the clipboard");
                }
                Err(error) if !cancelled => {
                    crate::windows::toast::Toast::show(cx, "Export failed", error);
                }
                _ => {}
            }
            let Some(handle) = handle else {
                return;
            };
            if !copied {
                schedule_auto_dismiss(handle, id, cx, dismiss_token);
                return;
            }
            mark_completed(handle, id, cx);
            hold_then_dismiss(handle, id, cx);
        });
    })
    .detach();
}

fn cancel_video_export(id: u64, cx: &mut App) {
    if let Some(stack) = registry::handle(WindowKind::CapturePreview, cx) {
        let _ = stack.downcast::<CapturePreviewWindow>().map(|handle| {
            handle.update(cx, |view, _, _| {
                if let Some(preview) = view.previews.iter().find(|preview| preview.id == id) {
                    if let Some(cancel) = preview.export_cancel.as_ref() {
                        cancel.store(true, Ordering::Relaxed);
                    }
                }
            })
        });
    }
}

fn is_direct_video_preview(kind: PreviewKind, path: &Path) -> bool {
    kind == PreviewKind::Video && !crate::video::project::is_project(path)
}

fn allows_external_file_drag(kind: PreviewKind, path: &Path) -> bool {
    kind == PreviewKind::Screenshot || is_direct_video_preview(kind, path)
}

fn allows_cloud_upload(kind: PreviewKind, path: &Path) -> bool {
    kind == PreviewKind::Screenshot || is_direct_video_preview(kind, path)
}

fn copy_direct_video(
    id: u64,
    path: &Path,
    preview_entity: &gpui::WeakEntity<CapturePreviewWindow>,
    window: &Window,
    cx: &mut App,
) {
    let dismiss_token = preview_entity
        .update(cx, |view, cx| {
            let preview = view.previews.iter_mut().find(|preview| preview.id == id)?;
            if !is_direct_video_preview(preview.kind, &preview.path)
                || preview.finalizing
                || preview.is_busy()
                || preview.completed.is_some()
                || preview.dismiss_animation.is_some()
            {
                return None;
            }
            preview.busy = true;
            preview.dismiss_token.fetch_add(1, Ordering::Relaxed);
            cx.notify();
            Some(preview.dismiss_token.clone())
        })
        .ok()
        .flatten();
    let Some(dismiss_token) = dismiss_token else {
        return;
    };
    let handle = window.window_handle();
    let task_entity = preview_entity.clone();
    let path = path.to_path_buf();
    cx.spawn(async move |cx| {
        let written = cx
            .background_executor()
            .spawn(async move { crate::system::clipboard::ClipboardService::write_file(&path) })
            .await;
        cx.update(|cx| {
            let _ = task_entity.update(cx, |view, cx| {
                if let Some(preview) = view.previews.iter_mut().find(|preview| preview.id == id) {
                    preview.busy = false;
                    cx.notify();
                }
            });
            if !written {
                report_copy_failure(cx, "could not put the recording on the clipboard");
                schedule_auto_dismiss(handle, id, cx, dismiss_token);
                return;
            }
            mark_completed(handle, id, cx);
            hold_then_dismiss(handle, id, cx);
        });
    })
    .detach();
}

fn upload_preview_to_cloud(
    id: u64,
    path: PathBuf,
    is_video: bool,
    preview_entity: &gpui::WeakEntity<CapturePreviewWindow>,
    window: &Window,
    cx: &mut App,
) {
    let config = crate::state::state(cx).config.get().cloud;
    let handle = window.window_handle();
    let dismiss_token = preview_entity
        .update(cx, |view, cx| {
            let preview = view.previews.iter_mut().find(|preview| preview.id == id)?;
            if preview.finalizing || preview.is_busy() || preview.completed.is_some() {
                return None;
            }
            preview.busy = true;
            preview.dismiss_token.fetch_add(1, Ordering::Relaxed);
            cx.notify();
            Some(preview.dismiss_token.clone())
        })
        .ok()
        .flatten();
    let Some(dismiss_token) = dismiss_token else {
        return;
    };
    let task_entity = preview_entity.clone();
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { crate::cloud::upload(&config, &path) })
            .await;
        let succeeded = result.is_ok();
        cx.update(|cx| {
            let _ = task_entity.update(cx, |view, cx| {
                if let Some(preview) = view.previews.iter_mut().find(|preview| preview.id == id) {
                    preview.busy = false;
                    if succeeded {
                        preview.completed = Some(cx.background_executor().now());
                    }
                }
                cx.notify();
            });
            match result {
                Ok(url) => {
                    crate::system::clipboard::ClipboardService::write_text(cx, url);
                    crate::windows::toast::Toast::show_transient(
                        cx,
                        if is_video {
                            "Video Uploaded"
                        } else {
                            "Image Uploaded"
                        },
                        "Link copied to clipboard",
                    );
                }
                Err(error) => {
                    crate::windows::toast::Toast::show(cx, "Upload failed", error.to_string())
                }
            }
        });
        if succeeded {
            cx.background_executor()
                .timer(Duration::from_millis(UPLOAD_DONE_DISPLAY_MS))
                .await;
            cx.update(|cx| {
                let Some(preview) = handle.downcast::<CapturePreviewWindow>() else {
                    return;
                };
                let _ = preview.update(cx, |view, window, cx| {
                    begin_remove_preview(view, id, DismissBehavior::PreserveControls, window, cx)
                });
            });
        } else {
            cx.update(|cx| schedule_auto_dismiss(handle, id, cx, dismiss_token));
        }
    })
    .detach();
}

fn selected_display(cx: &mut App) -> Option<(Bounds<gpui::Pixels>, gpui::DisplayId)> {
    let displays = cx.displays();
    let config = crate::state::state(cx).config.get();
    config
        .preview
        .display_id
        .and_then(|id| {
            displays
                .iter()
                .find(|display| {
                    crate::system::work_area::display_preference_id(display.id()) == Some(id)
                })
                .cloned()
        })
        .or_else(|| cx.primary_display())
        .or_else(|| displays.first().cloned())
        .map(|display| {
            (
                crate::system::work_area::work_area(display.as_ref()),
                display.id(),
            )
        })
}

/// Tailwind's `backdrop-blur-md` is `blur(12px)`, and a CSS filter blur takes a
/// standard deviation, so the sigma is the radius.
const BLUR_SIGMA: f32 = 12.0;

/// The thumbnail, scaled to the size it is drawn at and then blurred.
///
/// Scaling first matters: `backdrop-blur-md` blurs the *rendered* pixels, so
/// blurring a 3440x1440 capture and then shrinking it to 200x140 would come out
/// almost sharp.
fn decode_preview_fallback(path: &Path) -> Option<image::RgbaImage> {
    let target_w = PREVIEW_WIDTH as u32;
    let target_h = PREVIEW_HEIGHT as u32;
    let decoded = crate::render::images::open(path).ok()?;
    let scaled = decoded
        .resize_to_fill(target_w, target_h, image::imageops::FilterType::Triangle)
        .into_rgba8();
    drop(decoded);
    crate::system::memory::compact_heap();
    Some(scaled)
}

fn build_preview_thumbnails(
    scaled: image::RgbaImage,
) -> (
    Option<Arc<gpui::RenderImage>>,
    Option<Arc<gpui::RenderImage>>,
) {
    let blurred = blur_thumbnail(&scaled);
    (Some(render_thumbnail(scaled)), blurred)
}

fn load_preview_thumbnails(
    path: &Path,
) -> (
    Option<Arc<gpui::RenderImage>>,
    Option<Arc<gpui::RenderImage>>,
) {
    let target_w = PREVIEW_WIDTH as u32;
    let target_h = PREVIEW_HEIGHT as u32;
    let Some(scaled) = crate::thumbnails::decode_cover_rgba(path, target_w, target_h)
        .or_else(|| decode_preview_fallback(path))
    else {
        return (None, None);
    };
    build_preview_thumbnails(scaled)
}

fn blur_thumbnail(scaled: &image::RgbaImage) -> Option<Arc<gpui::RenderImage>> {
    crate::editor::export::from_rgba(scaled).map(|mut pixmap| {
        crate::render::blur::blur(&mut pixmap, BLUR_SIGMA);
        render_thumbnail(crate::editor::export::to_rgba(&pixmap))
    })
}

fn render_thumbnail(mut image: image::RgbaImage) -> Arc<gpui::RenderImage> {
    for pixel in image.as_mut().as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    render_bgra_thumbnail(image)
}

fn render_bgra_thumbnail(image: image::RgbaImage) -> Arc<gpui::RenderImage> {
    let frame = image::Frame::new(image);
    Arc::new(gpui::RenderImage::new(smallvec::smallvec![frame]))
}

pub(crate) fn starred_wallpaper_preset(
    wallpaper: &crate::config::schema::WallpaperConfig,
) -> Option<&crate::config::schema::WallpaperPreset> {
    let id = wallpaper.default_preset_id.as_deref()?;
    wallpaper.presets.iter().find(|preset| preset.id == id)
}

fn starred_preset(cx: &mut App) -> Option<crate::config::schema::WallpaperPreset> {
    crate::state::state(cx)
        .config
        .read(|config| starred_wallpaper_preset(&config.wallpaper).cloned())
}

pub(crate) fn prepare_screenshot_copy(
    path: &Path,
    polish: Option<&crate::config::schema::WallpaperPreset>,
    scale_factor: f32,
) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(path).map_err(|_| format!("could not read {}", path.display()))?;
    if polish.is_none() && crate::render::images::is_plain_srgb_png(&bytes) {
        return Ok(bytes);
    }
    let decoded =
        crate::render::images::decode(&bytes).map_err(|_| "could not decode the capture")?;
    let image = match polish {
        None => decoded.into_rgba8(),
        Some(preset) => {
            let mut settings = crate::editor::wallpaper::WallpaperSettings::default();
            crate::editor::wallpaper::apply_preset(&mut settings, preset);
            let native_scale = crate::editor::wallpaper::native_scale(
                f64::from(decoded.width()),
                f64::from(decoded.height()),
                f64::from(scale_factor),
            );
            crate::editor::export::compose(
                Some(&decoded),
                decoded.width(),
                decoded.height(),
                &[],
                &settings.for_scale(native_scale),
                native_scale,
            )
        }
    };
    crate::render::images::encode_srgb_png(&image)
        .map_err(|error| format!("could not prepare the clipboard image: {error}"))
}

fn copy_screenshot(
    preview_entity: &gpui::WeakEntity<CapturePreviewWindow>,
    id: u64,
    polish: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let preset = if polish {
        let Some(preset) = starred_preset(cx) else {
            return;
        };
        Some(preset)
    } else {
        None
    };
    let Ok(Some(path)) = preview_entity.update(cx, |view, cx| {
        if view.previews.iter().any(|preview| preview.copying) {
            return None;
        }
        let preview = view.previews.iter_mut().find(|preview| preview.id == id)?;
        if preview.kind != PreviewKind::Screenshot
            || preview.is_busy()
            || preview.finalizing
            || preview.completed.is_some()
            || preview.dismiss_animation.is_some()
        {
            return None;
        }
        preview.copying = true;
        cx.notify();
        Some(preview.path.clone())
    }) else {
        return;
    };
    let scale = window.scale_factor();
    let handle = window.window_handle();
    let preview_entity = preview_entity.clone();
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { prepare_screenshot_copy(&path, preset.as_ref(), scale) })
            .await;
        cx.update(|cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = preview_entity.update(cx, |view, cx| {
                    let Some(preview) = view.previews.iter_mut().find(|preview| preview.id == id)
                    else {
                        return;
                    };
                    preview.copying = false;
                    if preview.dismiss_animation.is_some() {
                        return;
                    }
                    match result {
                        Ok(bytes) => {
                            crate::system::clipboard::ClipboardService::write_png(cx, bytes);
                            crate::system::memory::compact_heap();
                            begin_remove_preview(
                                view,
                                id,
                                DismissBehavior::PreserveControls,
                                window,
                                cx,
                            );
                        }
                        Err(error) => {
                            report_copy_failure(cx, &error);
                            cx.notify();
                        }
                    }
                });
            });
        });
    })
    .detach();
}

fn report_copy_failure(cx: &mut App, message: &str) {
    crate::windows::toast::Toast::show(cx, "Copy failed", message.to_string());
}

fn delete_preview(
    preview_entity: &gpui::WeakEntity<CapturePreviewWindow>,
    id: u64,
    window: &mut Window,
    cx: &mut App,
) {
    let Ok(Some((path, kind))) = preview_entity.update(cx, |view, cx| {
        let preview = view.previews.iter_mut().find(|preview| preview.id == id)?;
        if preview.finalizing
            || preview.is_busy()
            || preview.completed.is_some()
            || preview.dismiss_animation.is_some()
        {
            return None;
        }
        preview.deleting = true;
        cx.notify();
        let kind = match preview.kind {
            PreviewKind::Video => crate::history_store::HistoryItemType::Video,
            PreviewKind::Screenshot => crate::history_store::HistoryItemType::Screenshot,
        };
        Some((preview.path.clone(), kind))
    }) else {
        return;
    };
    let handle = window.window_handle();
    let preview_entity = preview_entity.clone();
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { crate::history_store::delete_path(&path, kind) })
            .await;
        cx.update(|cx| {
            let deleted = report_delete_result(
                result,
                kind == crate::history_store::HistoryItemType::Video,
                cx,
            );
            let _ = handle.update(cx, |_, window, cx| {
                let _ = preview_entity.update(cx, |view, cx| {
                    let Some(preview) = view.previews.iter_mut().find(|preview| preview.id == id)
                    else {
                        return;
                    };
                    preview.deleting = false;
                    if deleted {
                        begin_remove_preview(
                            view,
                            id,
                            DismissBehavior::PreserveControls,
                            window,
                            cx,
                        );
                    } else {
                        cx.notify();
                    }
                });
            });
        });
    })
    .detach();
}

fn report_delete_result(
    result: crate::history_store::DeleteOutcome,
    is_video: bool,
    cx: &mut App,
) -> bool {
    use crate::history_store::DeleteOutcome;

    match result {
        DeleteOutcome::Deleted => {}
        DeleteOutcome::DeletedWithBackupWarning(path) => {
            crate::windows::toast::Toast::show(
                cx,
                "History recovery copy remains",
                format!("Could not remove the saved recovery copy at {path}"),
            );
        }
        DeleteOutcome::HistoryPersistenceFailed(error) => {
            crate::windows::toast::Toast::show(
                cx,
                "History update failed",
                format!("The capture was deleted, but its history entry may return after restart: {error}"),
            );
        }
        DeleteOutcome::SourceDeletionFailed
        | DeleteOutcome::HistoryUnavailable
        | DeleteOutcome::NotFound => {
            let message = if is_video {
                "Could not delete the recording."
            } else {
                "Could not delete the screenshot."
            };
            crate::windows::toast::Toast::show(cx, "Delete failed", message);
            return false;
        }
    }
    true
}

fn edit_preview(
    preview_entity: &gpui::WeakEntity<CapturePreviewWindow>,
    id: u64,
    window: &mut Window,
    cx: &mut App,
) {
    let edited = preview_entity.update(cx, |view, cx| {
        let preview = view.previews.iter().find(|preview| preview.id == id)?;
        if preview.dismiss_animation.is_some()
            || preview.finalizing
            || preview.is_busy()
            || preview.completed.is_some()
        {
            return None;
        }
        let source = (preview.kind, preview.path.to_string_lossy().into_owned());
        begin_remove_preview(view, id, DismissBehavior::PreserveControls, window, cx);
        Some(source)
    });
    let Ok(Some((kind, path))) = edited else {
        return;
    };
    match kind {
        PreviewKind::Screenshot => crate::open_editor_async(cx, path, false),
        PreviewKind::Video => crate::windows::video_editor::VideoEditorWindow::open(cx, Some(path)),
    }
}

fn begin_remove_preview(
    view: &mut CapturePreviewWindow,
    id: u64,
    behavior: DismissBehavior,
    window: &mut Window,
    cx: &mut Context<CapturePreviewWindow>,
) {
    let now = cx.background_executor().now();
    let Some(index) = view.previews.iter().position(|preview| preview.id == id) else {
        return;
    };
    if view.previews[index].dismiss_animation.is_some() {
        return;
    }
    cancel_thumbnail_load(&mut view.previews[index]);
    if let Some(cancel) = view.previews[index].export_cancel.take() {
        cancel.store(true, Ordering::Relaxed);
    }
    if view
        .display_menu
        .is_open_for(&format!("preview-display-menu-{id}"), cx)
    {
        view.display_menu.close(window, cx);
    }
    let active_index = view.previews[..index]
        .iter()
        .filter(|preview| preview.dismiss_animation.is_none())
        .count();
    let initial_y = preview_layout_y(active_index, preview_bottom_aligned(cx));
    let preview = &mut view.previews[index];
    if preview.layout_y.is_none() {
        preview.layout_y = Some(initial_y);
    }
    preview.dismiss_token.fetch_add(1, Ordering::Relaxed);
    preview.dismiss_animation = Some(start_dismiss_animation(preview, behavior, now));
    preview.video = None;
    let bottom_aligned = preview_bottom_aligned(cx);
    let layout_generation = start_layout_transition(view, bottom_aligned, now);
    cx.notify();
    let removal_handle = window.window_handle();
    cx.spawn(async move |_, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(PREVIEW_EXIT_MS))
            .await;
        cx.update(|cx| {
            let Some(handle) = removal_handle.downcast::<CapturePreviewWindow>() else {
                return;
            };
            let _ = handle.update(cx, |view, window, cx| {
                remove_preview_now(view, id, window, cx)
            });
        });
    })
    .detach();
    let region_handle = window.window_handle();
    cx.spawn(async move |_, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(PREVIEW_MOVE_MS))
            .await;
        cx.update(|cx| {
            let Some(handle) = region_handle.downcast::<CapturePreviewWindow>() else {
                return;
            };
            let _ = handle.update(cx, |view, window, cx| {
                if view.layout_generation != layout_generation {
                    return;
                }
                configure_preview_stack_window(
                    window,
                    view.active_preview_count(),
                    preview_bottom_aligned(cx),
                );
            });
        });
    })
    .detach();
}

fn start_layout_transition(
    view: &mut CapturePreviewWindow,
    bottom_aligned: bool,
    now: Instant,
) -> u64 {
    let mut active_index = 0;
    for preview in &mut view.previews {
        if preview.dismiss_animation.is_some() {
            continue;
        }
        let target = preview_layout_y(active_index, bottom_aligned);
        active_index += 1;
        let current = preview.layout_y.unwrap_or(target);
        if (current - target).abs() < f32::EPSILON {
            continue;
        }
        preview.layout_animation = Some(LayoutAnimation {
            from: current,
            to: target,
            started: now,
            duration_ms: PREVIEW_MOVE_MS,
        });
    }
    view.layout_generation = view.layout_generation.wrapping_add(1);
    view.layout_generation
}

fn remove_preview_now(
    view: &mut CapturePreviewWindow,
    id: u64,
    window: &mut Window,
    cx: &mut Context<CapturePreviewWindow>,
) {
    if let Some(preview) = view.previews.iter_mut().find(|preview| preview.id == id) {
        cancel_thumbnail_load(preview);
        if let Some(cancel) = preview.export_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        release_preview_images(preview, cx, Some(window));
    }
    view.previews.retain(|preview| preview.id != id);
    if view.previews.is_empty() {
        registry::forget(WindowKind::CapturePreview, cx);
        window.remove_window();
        return;
    }
    #[cfg(target_os = "macos")]
    configure_stack_window(window, cx, view.window_preview_count());
    cx.notify();
}

fn finished_progress(started: Instant, now: Instant) -> f32 {
    let elapsed = now.saturating_duration_since(started).as_secs_f32() * 1000.0;
    (elapsed / crate::ui::preview::FINISHED_ENTER_MS as f32).clamp(0.0, 1.0)
}

fn store_export_progress(progress: &AtomicU32, fraction: f32) -> bool {
    let permille = (fraction.clamp(0.0, 1.0) * 1000.0) as u32;
    let previous = progress.swap(permille, Ordering::Relaxed);
    previous / EXPORT_PROGRESS_STEP_PERMILLE != permille / EXPORT_PROGRESS_STEP_PERMILLE
}

fn export_fraction(progress: &Arc<AtomicU32>) -> f32 {
    (progress.load(Ordering::Relaxed) as f32 / 1000.0).clamp(0.0, 1.0)
}

fn mark_completed(handle: AnyWindowHandle, id: u64, cx: &mut App) {
    let Some(handle) = handle.downcast::<CapturePreviewWindow>() else {
        return;
    };
    let _ = handle.update(cx, |view, _window, cx| {
        let Some(preview) = view.previews.iter_mut().find(|preview| preview.id == id) else {
            return;
        };
        preview.busy = false;
        preview.export_progress = None;
        preview.completed = Some(cx.background_executor().now());
        cx.notify();
    });
}

fn hold_then_dismiss(handle: AnyWindowHandle, id: u64, cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(UPLOAD_DONE_DISPLAY_MS))
            .await;
        cx.update(|cx| {
            let Some(handle) = handle.downcast::<CapturePreviewWindow>() else {
                return;
            };
            let _ = handle.update(cx, |view, window, cx| {
                begin_remove_preview(view, id, DismissBehavior::Automatic, window, cx)
            });
        });
    })
    .detach();
}

impl CapturePreviewWindow {
    fn show_controls(hovered: bool, busy: bool, completed: bool) -> bool {
        !completed && (hovered || busy)
    }

    fn advance_hover(preview: &mut CapturePreview, hovered: bool, now: Instant) -> (f32, bool) {
        let target = if Self::show_controls(hovered, preview.is_busy(), preview.completed.is_some())
        {
            1.0
        } else {
            0.0
        };
        if (preview.hover_progress - target).abs() < f32::EPSILON {
            preview.last_frame = None;
            return (preview.hover_progress, false);
        }

        let delta = preview
            .last_frame
            .map(|previous| now.saturating_duration_since(previous).as_secs_f32())
            .unwrap_or(0.0);
        preview.last_frame = Some(now);

        preview.hover_progress = step_hover(preview.hover_progress, target, delta);
        let animating = (preview.hover_progress - target).abs() >= f32::EPSILON;
        if !animating {
            preview.last_frame = None;
        }
        (preview.hover_progress, animating)
    }

    fn control_frame(
        preview: &mut CapturePreview,
        window_hovered: bool,
        menu_open: bool,
        keyboard_controls: bool,
        now: Instant,
    ) -> (bool, f32, bool) {
        if let Some(progress) = preview
            .dismiss_animation
            .and_then(|animation| animation.controls_progress)
        {
            preview.last_frame = None;
            return (true, progress, false);
        }
        let controls_active = preview.hovered && window_hovered || menu_open || keyboard_controls;
        let (progress, animating) = Self::advance_hover(preview, controls_active, now);
        (
            Self::show_controls(
                controls_active,
                preview.is_busy(),
                preview.completed.is_some(),
            ),
            progress,
            animating,
        )
    }

    fn render_preview(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
        theme: &crate::theme::vars::ThemeVars,
        polish: Option<&crate::config::schema::WallpaperPreset>,
        displays: &[(gpui::DisplayId, bool)],
        window_hovered: bool,
        target_y: f32,
        enter_offset: f32,
        now: Instant,
        needs_frame: &mut bool,
    ) -> gpui::AnyElement {
        let preview_entity = cx.entity().downgrade();
        let id = self.previews[index].id;
        let menu_open = self.display_menu.is_open(cx)
            && self
                .display_menu
                .is_open_for(&format!("preview-display-menu-{id}"), cx);
        if menu_open {
            self.clear_native_tooltip(window);
        }
        let keyboard_controls = self.keyboard_controls_visible(window);
        self.tooltip_presenter
            .set_hover_suppressed(keyboard_controls);
        let stack_copying = self.previews.iter().any(|preview| preview.copying);
        #[cfg(target_os = "macos")]
        let wrap_reveal = |chip_id: gpui::ElementId, element: gpui::AnyElement| {
            preview::focus_reveal(chip_id, preview_entity.clone(), element)
        };
        #[cfg(not(target_os = "macos"))]
        let wrap_reveal = |_chip_id: gpui::ElementId, element: gpui::AnyElement| element;
        let preview = &mut self.previews[index];
        let is_video = preview.kind == PreviewKind::Video;
        let is_direct_video = is_direct_video_preview(preview.kind, &preview.path);
        let can_drag = allows_external_file_drag(preview.kind, &preview.path);
        let can_upload = allows_cloud_upload(preview.kind, &preview.path);
        let polish = if is_video { None } else { polish };
        let path = preview.path.clone();
        let dismiss_token = preview.dismiss_token.clone();
        let busy = preview.busy;
        let exporting = preview.export_cancel.is_some();
        let finished = preview.completed.map(|at| finished_progress(at, now));
        let export_progress = preview.export_progress.clone();
        let deleting = preview.deleting;
        let copying = preview.copying;
        let finalizing = preview.finalizing;
        let gated = finalizing || preview.is_busy() || finished.is_some();
        let (show_controls, progress, animating) =
            Self::control_frame(preview, window_hovered, menu_open, keyboard_controls, now);
        let (layout_y, layout_animating) = advance_layout(preview, target_y, enter_offset, now);
        let (opacity, opacity_animating) = preview_opacity(preview, now);
        *needs_frame |= animating || layout_animating || opacity_animating;
        *needs_frame |= finished.is_some_and(|value| value < 1.0);
        // `scale-105` over `duration-200` rather than an instant jump.
        let scale = 1.0 + (PREVIEW_HOVER_SCALE - 1.0) * progress;
        let image_w = PREVIEW_WIDTH * scale;
        let image_h = PREVIEW_HEIGHT * scale;
        let has_multiple_displays = displays.len() > 1;

        let mut root = div()
            .id(("capture-preview", id))
            .relative()
            .size_full()
            .overflow_hidden()
            .rounded(px(chrome::CONTENT_SURFACE_RADIUS))
            .bg(theme.content_surface_fill.opacity(0.94))
            .border_1()
            .border_color(theme.hairline)
            .on_mouse_down(MouseButton::Left, {
                let preview_entity = preview_entity.clone();
                move |event: &gpui::MouseDownEvent, window, cx| {
                    if event.click_count >= 2 {
                        edit_preview(&preview_entity, id, window, cx);
                    }
                }
            });

        let thumbnail = if show_controls {
            preview.blurred.as_ref().or(preview.image.as_ref())
        } else {
            preview.image.as_ref()
        };
        let placeholder = if preview.thumbnail_loading {
            crate::ui::icon::spinner_element(
                gpui::ElementId::Name(format!("capture-preview-thumbnail-{id}").into()),
                px(20.0),
            )
        } else {
            icon_element(if is_video { "film" } else { "image" }, px(48.0))
        };
        if can_drag {
            let drag = PreviewDrag {
                path: path.clone(),
                image: preview.image.clone(),
            };
            root = root
                .on_drag(drag, |drag, _, _, cx| {
                    cx.new(|_| PreviewDragGhost {
                        image: drag.image.clone(),
                    })
                })
                .external_drag_payload(|drag: &PreviewDrag, _, _| {
                    Some(gpui::ExternalDragPayload::Files(gpui::FileDragPaths::new(
                        [(drag.path.clone(), false)],
                    )))
                });
        }
        root = root.child(match thumbnail {
            Some(render_image) => {
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                {
                    let render_image = render_image.clone();
                    gpui::canvas(
                        |_, _, _| {},
                        move |bounds, _: (), window, _| {
                            let natural = render_image.size(0);
                            let nat_w = natural.width.0 as f32;
                            let nat_h = natural.height.0 as f32;
                            let (fitted_w, fitted_h) = if nat_w > 0.0 && nat_h > 0.0 {
                                let cover = (image_w / nat_w).max(image_h / nat_h);
                                (nat_w * cover, nat_h * cover)
                            } else {
                                (image_w, image_h)
                            };
                            let image_bounds = Bounds::new(
                                gpui::point(
                                    bounds.origin.x
                                        + px((f32::from(bounds.size.width) - fitted_w) * 0.5),
                                    bounds.origin.y
                                        + px((f32::from(bounds.size.height) - fitted_h) * 0.5),
                                ),
                                size(px(fitted_w), px(fitted_h)),
                            );
                            let _ = window.paint_image(
                                bounds,
                                image_bounds,
                                gpui::Corners::all(px(chrome::CONTENT_SURFACE_RADIUS - 1.0)),
                                render_image,
                                0,
                                false,
                            );
                        },
                    )
                    .absolute()
                    .inset_0()
                    .into_any_element()
                }
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                div()
                    .absolute()
                    .inset_0()
                    .overflow_hidden()
                    .rounded(px(chrome::CONTENT_SURFACE_RADIUS - 1.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(render_image.clone())
                            .w(px(image_w))
                            .h(px(image_h))
                            .rounded(px(chrome::CONTENT_SURFACE_RADIUS - 1.0))
                            .object_fit(gpui::ObjectFit::Cover),
                    )
                    .into_any_element()
            }
            None => div()
                .absolute()
                .inset_0()
                .rounded(px(chrome::CONTENT_SURFACE_RADIUS - 1.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.content_surface_fill)
                .text_color(theme.muted_foreground)
                .child(
                    div()
                        .when(is_video && show_controls, |el| el.opacity(1.0 - progress))
                        .child(placeholder),
                )
                .into_any_element(),
        });

        if show_controls {
            root = root
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(chrome::CONTENT_SURFACE_RADIUS - 1.0))
                        .bg(gpui::hsla(0.0, 0.0, 0.0, 0.25 * progress)),
                )
                .child(
                    div()
                        .absolute()
                        .opacity(progress)
                        .top(px(PREVIEW_CONTROL_INSET))
                        .left(px(PREVIEW_CONTROL_INSET))
                        .when(menu_open, |el| el.hidden())
                        .child(wrap_reveal(
                            ("preview-close", id).into(),
                            preview::circle(
                                &self.tooltip_presenter,
                                ("preview-close", id),
                                "x",
                                false,
                                "Close preview",
                                TooltipPlacement::BottomStart,
                                theme,
                                theme.destructive,
                                {
                                    let preview_entity = preview_entity.clone();
                                    move |window, cx| {
                                        if gated && !finalizing {
                                            return;
                                        }
                                        let _ = preview_entity.update(cx, |view, cx| {
                                            begin_remove_preview(
                                                view,
                                                id,
                                                DismissBehavior::PreserveControls,
                                                window,
                                                cx,
                                            )
                                        });
                                    }
                                },
                            ),
                        )),
                )
                .child(
                    div()
                        .absolute()
                        .opacity(progress)
                        .top(px(PREVIEW_CONTROL_INSET))
                        .right(px(PREVIEW_CONTROL_INSET))
                        .when(menu_open, |el| el.hidden())
                        .child(wrap_reveal(
                            ("preview-delete", id).into(),
                            preview::circle(
                                &self.tooltip_presenter,
                                ("preview-delete", id),
                                "trash-2",
                                deleting,
                                if deleting {
                                    "Deleting…"
                                } else if is_video {
                                    "Delete recording"
                                } else {
                                    "Delete screenshot"
                                },
                                TooltipPlacement::BottomEnd,
                                theme,
                                theme.destructive,
                                {
                                    let preview_entity = preview_entity.clone();
                                    move |window, cx| {
                                        if gated {
                                            return;
                                        }
                                        delete_preview(&preview_entity, id, window, cx);
                                    }
                                },
                            ),
                        )),
                )
                .child(
                    div()
                        .absolute()
                        .opacity(progress)
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        // `flex-col gap-1`: Polish stacks above Edit when a
                        // preset is starred, and is absent otherwise -- which is
                        // also what Electron renders with no starred preset.
                        .flex_col()
                        .gap(px(4.0))
                        .when(menu_open, |el| el.hidden())
                        .when(is_video && !gated, |el| {
                            el.child(preview::pill(
                                &self.tooltip_presenter,
                                ("preview-copy-video", id),
                                "Copy",
                                Some("Copy".into()),
                                TooltipPlacement::Top,
                                theme,
                                {
                                    let path = path.clone();
                                    let preview_entity = preview_entity.clone();
                                    move |window, cx| {
                                        if is_direct_video {
                                            copy_direct_video(
                                                id,
                                                &path,
                                                &preview_entity,
                                                window,
                                                cx,
                                            );
                                        } else {
                                            start_video_export(
                                                id,
                                                path.clone(),
                                                preview_entity.clone(),
                                                cx,
                                            );
                                        }
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                        })
                        .when(is_video && exporting, |el| {
                            el.child(preview::pill(
                                &self.tooltip_presenter,
                                ("preview-exporting", id),
                                "Exporting...",
                                Some("Exporting...".into()),
                                TooltipPlacement::Top,
                                theme,
                                |_, cx| {
                                    cx.stop_propagation();
                                },
                            ))
                        })
                        .when(finalizing, |el| {
                            el.child(
                                div()
                                    .text_sm()
                                    .px(px(10.))
                                    .py(px(4.))
                                    .rounded_full()
                                    .bg(theme.popover)
                                    .text_color(theme.popover_foreground)
                                    .child(if is_video {
                                        "Saving recording…"
                                    } else {
                                        "Saving capture…"
                                    }),
                            )
                        })
                        .when_some(polish.filter(|_| !gated && !stack_copying), |el, preset| {
                            let tooltip = format!("Copy with \"{}\"", preset.name);
                            el.child(preview::pill(
                                &self.tooltip_presenter,
                                ("preview-polish", id),
                                "Polish",
                                Some(tooltip.into()),
                                TooltipPlacement::Bottom,
                                theme,
                                {
                                    let preview_entity = preview_entity.clone();
                                    move |window, cx| {
                                        copy_screenshot(&preview_entity, id, true, window, cx)
                                    }
                                },
                            ))
                        })
                        .when(!gated, |el| {
                            el.child(wrap_reveal(
                                ("preview-edit", id).into(),
                                preview::pill(
                                    &self.tooltip_presenter,
                                    ("preview-edit", id),
                                    "Edit",
                                    None,
                                    TooltipPlacement::Top,
                                    theme,
                                    {
                                        let preview_entity = preview_entity.clone();
                                        move |window, cx| {
                                            edit_preview(&preview_entity, id, window, cx);
                                        }
                                    },
                                ),
                            ))
                        })
                        .when(is_video && exporting, |el| {
                            el.child(preview::pill(
                                &self.tooltip_presenter,
                                ("preview-cancel-export", id),
                                "Cancel",
                                Some("Cancel".into()),
                                TooltipPlacement::Top,
                                theme,
                                move |_, cx| {
                                    cancel_video_export(id, cx);
                                    cx.stop_propagation();
                                },
                            ))
                        }),
                )
                .when(!is_video, |el| {
                    el.child(
                        div()
                            .absolute()
                            .opacity(progress)
                            .bottom(px(PREVIEW_CONTROL_INSET))
                            .left(px(PREVIEW_CONTROL_INSET))
                            .when(menu_open, |el| el.hidden())
                            .child(preview::circle(
                                &self.tooltip_presenter,
                                ("preview-copy", id),
                                "copy",
                                copying,
                                if copying { "Copying…" } else { "Copy" },
                                TooltipPlacement::TopStart,
                                theme,
                                theme.primary,
                                {
                                    let preview_entity = preview_entity.clone();
                                    move |window, cx| {
                                        if !gated && !stack_copying {
                                            copy_screenshot(&preview_entity, id, false, window, cx);
                                        }
                                        cx.stop_propagation();
                                    }
                                },
                            )),
                    )
                })
                .when(is_video, |el| {
                    el.child(
                        div()
                            .absolute()
                            .opacity(progress)
                            .bottom(px(PREVIEW_CONTROL_INSET))
                            .left(px(PREVIEW_CONTROL_INSET))
                            .when(menu_open, |el| el.hidden())
                            .child(preview::circle(
                                &self.tooltip_presenter,
                                ("preview-show-in-folder", id),
                                "folder-open",
                                false,
                                "Show in Folder",
                                TooltipPlacement::TopStart,
                                theme,
                                theme.primary,
                                {
                                    let path = path.clone();
                                    move |_, cx| {
                                        if !deleting {
                                            crate::system::desktop::show_capture_in_folder(
                                                cx, &path,
                                            );
                                        }
                                        cx.stop_propagation();
                                    }
                                },
                            )),
                    )
                })
                .when(can_upload, |el| {
                    el.child(
                        div()
                            .absolute()
                            .opacity(progress)
                            .bottom(px(PREVIEW_CONTROL_INSET))
                            .right(px(PREVIEW_CONTROL_INSET))
                            .when(menu_open, |el| el.hidden())
                            .child(preview::circle(
                                &self.tooltip_presenter,
                                ("preview-upload", id),
                                "cloud-upload",
                                busy && !exporting,
                                "Upload to Cloud",
                                TooltipPlacement::TopEnd,
                                theme,
                                theme.primary,
                                {
                                    let path = path.clone();
                                    let preview_entity = preview_entity.clone();
                                    move |window, cx| {
                                        if !gated {
                                            upload_preview_to_cloud(
                                                id,
                                                path.clone(),
                                                is_video,
                                                &preview_entity,
                                                window,
                                                cx,
                                            );
                                        }
                                        cx.stop_propagation();
                                    }
                                },
                            )),
                    )
                });

            if has_multiple_displays {
                let owner = format!("preview-display-menu-{id}");
                let displays = displays.to_vec();
                let handle = self.display_menu.clone();
                let placement = owner.clone();
                root = root.child(
                    div()
                        .absolute()
                        .opacity(progress)
                        .bottom(px(PREVIEW_CONTROL_INSET + PREVIEW_CONTROL + 4.0))
                        .right(px(PREVIEW_CONTROL_INSET))
                        .child(preview::circle(
                            &self.tooltip_presenter,
                            owner.clone(),
                            "monitor",
                            false,
                            "Move previews to another display",
                            TooltipPlacement::TopEnd,
                            theme,
                            theme.primary,
                            move |window, cx| {
                                let current =
                                    crate::state::state(cx).config.get().preview.display_id;
                                let ids = displays
                                    .iter()
                                    .map(|&(id, primary)| {
                                        (
                                            id,
                                            primary,
                                            crate::system::work_area::display_preference_id(id),
                                        )
                                    })
                                    .collect::<Vec<_>>();
                                let selected = ids
                                    .iter()
                                    .find(|(_, _, id)| id.is_some() && *id == current)
                                    .or_else(|| ids.iter().find(|(_, primary, _)| *primary))
                                    .or_else(|| ids.first())
                                    .map(|(id, _, _)| *id);
                                let mut builder = crate::ui::menu::MenuBuilder::new();
                                for (index, &(display_id, primary, _)) in ids.iter().enumerate() {
                                    let label = format!(
                                        "Display {}{}",
                                        index + 1,
                                        if primary { " (Primary)" } else { "" }
                                    );
                                    builder = builder.item(
                                        crate::ui::menu::MenuItem::new(label)
                                            .trailing_check(selected == Some(display_id))
                                            .on_select(move |_window, app| {
                                                if app.find_display(display_id).is_none() {
                                                    return;
                                                }
                                                let Some(id) =
                                                    crate::system::work_area::display_preference_id(
                                                        display_id,
                                                    )
                                                else {
                                                    return;
                                                };
                                                let config =
                                                    crate::state::state(app).config.clone();
                                                config.update(|settings| {
                                                    settings.preview.display_id = Some(id);
                                                });
                                                app.defer(CapturePreviewWindow::reposition);
                                            }),
                                    );
                                }
                                handle.toggle(
                                    crate::ui::menu::MenuPlacement::below(placement.clone())
                                        .aligned_right()
                                        .offset(gpui::point(
                                            px(PREVIEW_CONTROL),
                                            px(PREVIEW_CONTROL_INSET * 2.0 + PREVIEW_CONTROL + 4.0
                                                - PREVIEW_HEIGHT),
                                        ))
                                        .min_width(px(PREVIEW_WIDTH - PREVIEW_CONTROL_INSET * 2.0))
                                        .max_width(px(PREVIEW_WIDTH - PREVIEW_CONTROL_INSET * 2.0))
                                        .max_height(px(
                                            MENU_ROW_HEIGHT * 3.0 + MENU_PANEL_PADDING * 2.0
                                        )),
                                    builder.build(),
                                    window,
                                    cx,
                                );
                                cx.stop_propagation();
                            },
                        ))
                        .child(self.display_menu.render_dropdown(&owner, cx)),
                );
            }
        }

        if let Some(fraction) = export_progress.as_ref().map(export_fraction) {
            root = root.child(preview::progress_bar(fraction, theme));
        }
        if let Some(value) = finished {
            root = root.child(preview::finished_badge(value, theme));
        }

        div()
            .id(("capture-preview-hover", id))
            .absolute()
            .top(px(layout_y))
            .left(px(PREVIEW_SHADOW_PADDING))
            .w(px(PREVIEW_WIDTH))
            .h(px(PREVIEW_HEIGHT))
            .opacity(opacity)
            .rounded(px(chrome::CONTENT_SURFACE_RADIUS))
            .shadow_sm()
            .on_hover({
                let preview_entity = preview_entity.clone();
                move |hovered: &bool, window, cx| {
                    let handle = window.window_handle();
                    let _ = preview_entity.update(cx, |view, cx| {
                        let Some(preview) =
                            view.previews.iter_mut().find(|preview| preview.id == id)
                        else {
                            return;
                        };
                        preview.hovered = *hovered;
                        #[cfg(target_os = "macos")]
                        if !*hovered
                            && !Bounds::new(gpui::point(px(0.), px(0.)), window.viewport_size())
                                .contains(&window.mouse_position())
                        {
                            view.pointer_inside = false;
                            view.clear_native_tooltip(window);
                        }
                        cx.notify();
                    });
                    schedule_auto_dismiss(handle, id, cx, dismiss_token.clone());
                }
            })
            .child(root)
            .into_any_element()
    }
}

impl CapturePreviewWindow {
    #[cfg(target_os = "macos")]
    fn preview_is_clipped(&self, preview: &CapturePreview, window: &Window) -> bool {
        if self.viewport_scroll.is_none() {
            return false;
        }
        let Some(bounds) = self.preview_scroll_bounds(preview) else {
            return true;
        };
        let viewport = window.viewport_size();
        bounds.top() >= viewport.height
            || bounds.bottom() <= px(0.)
            || bounds.left() >= viewport.width
            || bounds.right() <= px(0.)
    }

    #[cfg(target_os = "macos")]
    fn update_viewport_visibility(&self, window: &Window) -> Vec<(u64, Arc<AtomicU64>)> {
        let visible = self.revealed && window.is_visible();
        self.previews
            .iter()
            .filter_map(|preview| {
                let clipped = self.preview_is_clipped(preview, window);
                if let Some(video) = &preview.video {
                    if video.viewport_clipped.replace(clipped) != clipped {
                        let _ = video.visibility_changed.try_send(());
                    }
                }
                if preview.dismiss_viewport_clipped.replace(clipped) == clipped {
                    return None;
                }
                if clipped {
                    preview.dismiss_token.fetch_add(1, Ordering::Relaxed);
                    return None;
                }
                (visible && !preview.thumbnail_loading && preview.dismiss_animation.is_none())
                    .then(|| (preview.id, preview.dismiss_token.clone()))
            })
            .collect()
    }

    #[cfg(target_os = "macos")]
    fn preview_scroll_bounds(&self, preview: &CapturePreview) -> Option<Bounds<Pixels>> {
        let (corner, scroll) = self.viewport_scroll.as_ref()?;
        let y = preview.layout_y?;
        let bottom_aligned = matches!(
            corner,
            PreviewCorner::BottomLeft | PreviewCorner::BottomRight
        );
        let height = px(preview_stack_height(self.window_preview_count()));
        let offset = scroll.offset();
        let top = px(y) - preview_stack_top_inset(height, bottom_aligned) + offset.y;
        let left = px(PREVIEW_SHADOW_PADDING) + offset.x;
        Some(Bounds::new(
            gpui::point(left, top),
            size(px(PREVIEW_WIDTH), px(PREVIEW_HEIGHT)),
        ))
    }

    fn keyboard_controls_visible(&self, _window: &Window) -> bool {
        #[cfg(target_os = "macos")]
        return self.keyboard_controls && _window.is_window_active();
        #[cfg(not(target_os = "macos"))]
        false
    }

    fn preview_window_hovered(&self, window: &Window) -> bool {
        #[cfg(target_os = "macos")]
        {
            let _ = window;
            self.pointer_inside
        }
        #[cfg(not(target_os = "macos"))]
        {
            window.is_window_hovered()
        }
    }

    pub(crate) fn surface(
        &mut self,
        window_hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let displays = cx
            .displays()
            .iter()
            .map(|display| {
                let bounds = crate::system::work_area::display_bounds(display.as_ref());
                let primary =
                    f32::from(bounds.origin.x) == 0.0 && f32::from(bounds.origin.y) == 0.0;
                (display.id(), primary)
            })
            .collect::<Vec<_>>();
        self.surface_with_displays(window_hovered, &displays, window, cx)
    }

    pub(crate) fn surface_with_displays(
        &mut self,
        window_hovered: bool,
        displays: &[(gpui::DisplayId, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let corner = PreviewCorner::parse(&crate::state::state(cx).config.get().preview.corner);
        let theme = active_theme(cx);
        let polish = starred_preset(cx);
        let bottom_aligned = matches!(
            corner,
            PreviewCorner::BottomLeft | PreviewCorner::BottomRight
        );
        let enter_offset = if bottom_aligned {
            -PREVIEW_ENTER_OFFSET
        } else {
            PREVIEW_ENTER_OFFSET
        };
        let now = cx.background_executor().now();
        let mut needs_frame = false;
        let mut root = crate::ui::font::root().relative().size_full();
        #[cfg(target_os = "macos")]
        let content = {
            let content = preview_stack_size(self.window_preview_count());
            let viewport = window.viewport_size();
            let overflow_x = (content.width - viewport.width).max(px(0.));
            let overflow_y = (content.height - viewport.height).max(px(0.));
            if overflow_x == px(0.) && overflow_y == px(0.) {
                self.viewport_scroll = None;
            } else {
                let (previous_corner, scroll) = self
                    .viewport_scroll
                    .get_or_insert_with(|| (corner, gpui::ScrollHandle::new()));
                let corner_changed = std::mem::replace(previous_corner, corner) != corner;
                let right_aligned =
                    matches!(corner, PreviewCorner::TopRight | PreviewCorner::BottomRight);
                let current = scroll.offset();
                let limit = scroll.max_offset();
                let anchored_offset = |offset, limit: Pixels, overflow: Pixels, end_aligned| {
                    if end_aligned && (corner_changed || offset == -limit) {
                        -overflow
                    } else if corner_changed {
                        px(0.)
                    } else {
                        offset
                    }
                };
                scroll.set_offset(gpui::point(
                    anchored_offset(current.x, limit.x, overflow_x, right_aligned),
                    anchored_offset(current.y, limit.y, overflow_y, bottom_aligned),
                ));
            }
            let full_height = preview_stack_height(PREVIEW_MAX_STACK);
            let content_height = if self.viewport_scroll.is_some() {
                content.height
            } else {
                viewport.height
            };
            let offset = preview_stack_top_inset(content_height, bottom_aligned);
            root = root.h(px(full_height)).top(-offset);
            content
        };
        let mut active_index = 0;
        for index in 0..self.previews.len() {
            let target_y = if self.previews[index].dismiss_animation.is_some() {
                self.previews[index]
                    .layout_y
                    .unwrap_or_else(|| preview_layout_y(active_index, bottom_aligned))
            } else {
                let target = preview_layout_y(active_index, bottom_aligned);
                active_index += 1;
                target
            };
            root = root.child(self.render_preview(
                index,
                window,
                cx,
                &theme,
                polish.as_ref(),
                displays,
                window_hovered,
                target_y,
                enter_offset,
                now,
                &mut needs_frame,
            ));
        }
        if needs_frame {
            crate::ui::primitives::request_animation_frame(window);
        }
        #[cfg(feature = "parity")]
        let root = root.on_children_prepainted(|bounds, _, _| {
            crate::ui::parity::record("capture-previews", bounds);
        });
        #[cfg(target_os = "macos")]
        let root = root
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                if !this.pointer_inside {
                    this.pointer_inside = true;
                    cx.notify();
                }
            }))
            .on_mouse_exit(cx.listener(|this, _, window, cx| {
                this.pointer_inside = false;
                this.clear_native_tooltip(window);
                cx.notify();
            }));
        #[cfg(target_os = "macos")]
        let root = if let Some((_, scroll)) = &self.viewport_scroll {
            div()
                .id("capture-preview-scroll")
                .size_full()
                .overflow_scroll()
                .track_scroll(scroll)
                .child(
                    div()
                        .relative()
                        .w(content.width)
                        .h(content.height)
                        .child(root),
                )
                .into_any_element()
        } else {
            root.into_any_element()
        };
        #[cfg(target_os = "macos")]
        if let Some(backward) = self.pending_keyboard_tab.take() {
            let owner = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                if !owner
                    .upgrade()
                    .is_some_and(|view| view.read(cx).keyboard_controls_visible(window))
                {
                    return;
                }
                if backward {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
            });
        }
        let root = crate::ui::window_root::focus_root(root, window, cx).capture_key_down(
            cx.listener(|this, _event: &gpui::KeyDownEvent, window, _cx| {
                this.clear_native_tooltip(window);
                #[cfg(target_os = "macos")]
                if _event.keystroke.key == "tab"
                    && !this.keyboard_controls
                    && window.is_window_active()
                    && !this.display_menu.is_open(_cx)
                {
                    this.keyboard_controls = true;
                    this.pending_keyboard_tab = Some(_event.keystroke.modifiers.shift);
                    herogpui::extend::set_focus_visible(true, _cx);
                    _cx.stop_propagation();
                    _cx.notify();
                }
            }),
        );
        #[cfg(target_os = "macos")]
        let root = root.capture_any_mouse_down(cx.listener(|this, _, _, cx| {
            if std::mem::take(&mut this.keyboard_controls) {
                this.pending_keyboard_tab = None;
                cx.notify();
            }
        }));
        #[cfg(target_os = "macos")]
        let root = if self.viewport_scroll.is_some()
            || self.previews.iter().any(|preview| {
                preview.dismiss_viewport_clipped.get()
                    || preview
                        .video
                        .as_ref()
                        .is_some_and(|video| video.viewport_clipped.get())
            }) {
            let owner = cx.entity().downgrade();
            root.on_children_prepainted(move |_, window, cx| {
                if let Some(owner) = owner.upgrade() {
                    let timers = owner.read(cx).update_viewport_visibility(window);
                    if !timers.is_empty() {
                        let handle = window.window_handle();
                        cx.defer(move |cx| {
                            for (id, token) in timers {
                                schedule_auto_dismiss(handle, id, cx, token);
                            }
                        });
                    }
                }
            })
        } else {
            root
        };
        root
    }
}

impl Drop for CapturePreviewWindow {
    fn drop(&mut self) {
        for preview in &mut self.previews {
            cancel_thumbnail_load(preview);
            if let Some(cancel) = preview.export_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
            }
        }
    }
}

impl Render for CapturePreviewWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.surface(self.preview_window_hovered(window), window, cx)
    }
}

#[cfg(target_os = "macos")]
impl preview::PreviewFocusRevealHost for CapturePreviewWindow {
    fn keyboard_reveal_target(
        &self,
        window: &Window,
        button: Bounds<Pixels>,
    ) -> Option<(gpui::ScrollHandle, Bounds<Pixels>)> {
        if !self.keyboard_controls_visible(window) {
            return None;
        }
        let (_, scroll) = self.viewport_scroll.as_ref()?;
        let viewport = scroll.bounds();
        let card = self
            .previews
            .iter()
            .filter_map(|preview| self.preview_scroll_bounds(preview))
            .map(|card| Bounds::new(card.origin + viewport.origin, card.size))
            .find(|card| {
                card.size.width <= viewport.size.width
                    && card.size.height <= viewport.size.height
                    && card.contains(&button.center())
            });
        Some((scroll.clone(), card.unwrap_or(button)))
    }
}

impl CapturePreviewWindow {
    fn clear_native_tooltip(&self, window: &mut Window) {
        self.tooltip_presenter.dismiss_active(Some(window));
    }

    #[cfg(all(target_os = "macos", feature = "parity"))]
    pub(crate) fn native_tooltip_anchor(
        &self,
    ) -> Option<(gpui::Bounds<gpui::Pixels>, TooltipPlacement, gpui::Pixels)> {
        self.tooltip_presenter.active_anchor()
    }

    #[cfg(feature = "parity")]
    pub(crate) fn native_tooltip_active(&self) -> bool {
        self.tooltip_presenter.active_content().is_some()
    }
}

#[cfg(test)]
mod tests;
