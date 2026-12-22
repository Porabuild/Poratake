use gpui::{
    div, point, prelude::*, px, AnyElement, Context, Hsla, MouseDownEvent, MouseMoveEvent,
    ScrollEvent, ScrollHandle, SharedString, Styled,
};
use herogpui::gpui;

use crate::theme::color::Srgba;
use crate::theme::vars::ThemeVars;
use crate::ui::icon::icon_element;
use crate::ui::menu::MenuHandle;
use crate::windows::video_editor::timeline::{
    menu, quantize_scrub, reorder, time_at_position, TRACK_GUTTER_WIDTH, TRACK_HEIGHT,
};
use crate::windows::video_editor::{ClipDrag, DragMode, DrawDrag, ReorderDrag, VideoEditorWindow};

const RESIZE_HANDLE: f32 = 12.0;
const EDGE_RESIZE_RATIO: f64 = 0.15;
const MAX_EDGE_THRESHOLD: f64 = 0.3;
const CLIP_GAP: f32 = 2.0;
const CLIP_LABEL_TEXT: f32 = 12.0;
const PLAYHEAD_COLOR: &str = "#f43f5e";
const CUT_MARKER_COLOR: &str = "#f59e0b";

pub fn can_add_to(kind: TrackKind) -> bool {
    matches!(
        kind,
        TrackKind::Zoom | TrackKind::Camera | TrackKind::Drawing
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrackKind {
    Video,
    Zoom,
    Camera,
    Drawing,
    Music,
}

impl TrackKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Zoom => "zoom",
            Self::Camera => "camera",
            Self::Drawing => "drawing",
            Self::Music => "music",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Video => "film",
            Self::Zoom => "zoom-in",
            Self::Camera => "camera",
            Self::Drawing => "pen-line",
            Self::Music => "volume-2",
        }
    }

    pub(crate) fn gradient(self) -> (&'static str, &'static str) {
        match self {
            Self::Video => ("#d97706", "#b45309"),
            Self::Zoom => ("#818cf8", "#4f46e5"),
            Self::Camera => ("#f472b6", "#be185d"),
            Self::Drawing => ("#2dd4bf", "#0f766e"),
            Self::Music => ("#c084fc", "#7e22ce"),
        }
    }

    fn empty_text(self) -> Option<&'static str> {
        match self {
            Self::Zoom => Some("Click or drag to add zoom"),
            Self::Camera => Some("Drag to show camera"),
            Self::Drawing => Some("Click or drag to draw"),
            _ => None,
        }
    }

    fn label_rule(self) -> LabelRule {
        match self {
            Self::Video => LabelRule {
                icon_always: false,
                text_at: 100.0,
                detail_at: None,
            },
            Self::Zoom => LabelRule {
                icon_always: true,
                text_at: 50.0,
                detail_at: None,
            },
            Self::Camera | Self::Drawing => LabelRule {
                icon_always: true,
                text_at: 100.0,
                detail_at: None,
            },
            Self::Music => LabelRule {
                icon_always: true,
                text_at: 100.0,
                detail_at: Some(140.0),
            },
        }
    }
}

pub fn source_icon(source: &str) -> &'static str {
    match source {
        "system" => "volume-2",
        "mic" => "mic",
        _ => "music",
    }
}

pub fn drawing_icon(kind: &str) -> &'static str {
    match kind {
        "highlight" => "highlighter",
        "rectangle" => "square",
        "circle" => "circle",
        "line" => "minus",
        "arrow" => "arrow-up-right",
        "text" => "type",
        "number" => "hash",
        "redact" => "eraser",
        _ => "pen-line",
    }
}

pub fn drawing_label(kind: &str) -> &'static str {
    match kind {
        "highlight" => "Highlight",
        "rectangle" => "Rectangle",
        "circle" => "Circle",
        "line" => "Line",
        "arrow" => "Arrow",
        "text" => "Text",
        "number" => "Number",
        "redact" => "Redact",
        _ => "Pen",
    }
}

pub fn drawing_gradient(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "highlight" => ("#facc15", "#a16207"),
        "rectangle" => ("#38bdf8", "#0369a1"),
        "circle" => ("#22d3ee", "#0e7490"),
        "line" => ("#a3e635", "#4d7c0f"),
        "arrow" => ("#34d399", "#047857"),
        "text" => ("#f472b6", "#be185d"),
        "number" => ("#fb923c", "#c2410c"),
        "redact" => ("#fb7185", "#9f1239"),
        _ => ("#2dd4bf", "#0f766e"),
    }
}

struct LabelRule {
    icon_always: bool,
    text_at: f32,
    detail_at: Option<f32>,
}

pub struct Clip {
    pub id: SharedString,
    pub label: SharedString,
    pub detail: Option<SharedString>,
    pub badge: Option<SharedString>,
    pub icon: &'static str,
    pub start: f64,
    pub duration: f64,
    pub selected: bool,
    pub gradient: (&'static str, &'static str),
    pub zoom_level: Option<f64>,
    pub speed: Option<f64>,
}

impl Clip {
    pub fn new(id: String, selected: bool, start: f64, duration: f64) -> Self {
        Self {
            id: SharedString::from(id),
            label: SharedString::default(),
            detail: None,
            badge: None,
            icon: "film",
            start,
            duration: duration.max(0.0),
            selected,
            gradient: TrackKind::Video.gradient(),
            zoom_level: None,
            speed: None,
        }
    }

    fn end(&self) -> f64 {
        self.start + self.duration
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoLane {
    pub playhead: f64,
    pub audio_muted: bool,
    pub has_cuts_or_trims: bool,
}

pub struct MusicLane {
    pub group_id: SharedString,
    pub speed: f64,
    pub removable: bool,
}

pub struct Track {
    pub kind: TrackKind,
    pub lane_id: SharedString,
    pub icon: &'static str,
    pub empty_text: Option<&'static str>,
    pub clips: Vec<Clip>,
    pub video: Option<VideoLane>,
    pub music: Option<MusicLane>,
}

impl Track {
    pub fn new(kind: TrackKind, clips: Vec<Clip>) -> Self {
        Self {
            kind,
            lane_id: SharedString::from(kind.id()),
            icon: kind.icon(),
            empty_text: kind.empty_text(),
            clips,
            video: None,
            music: None,
        }
    }

    pub fn lane(mut self, suffix: &str) -> Self {
        self.lane_id = SharedString::from(format!("{}-{suffix}", self.kind.id()));
        self
    }

    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = icon;
        self
    }

    pub fn video(mut self, video: VideoLane) -> Self {
        self.video = Some(video);
        self
    }

    pub fn music(mut self, music: MusicLane) -> Self {
        self.music = Some(music);
        self
    }
}

pub struct Timeline<'a> {
    pub tracks: &'a [Track],
    pub display_duration: f64,
    pub total_duration: f64,
    pub pixels_per_second: f32,
    pub playhead: f64,
    pub is_cut_tool_active: bool,
    pub clip_drag: Option<&'a ClipDrag>,
    pub reorder: Option<&'a ReorderDrag>,
    pub draw: Option<&'a DrawDrag>,
    pub menu: &'a MenuHandle,
    pub scroll: &'a ScrollHandle,
}

pub fn handle_seconds(duration: f64) -> f64 {
    (duration * EDGE_RESIZE_RATIO).min(MAX_EDGE_THRESHOLD)
}

pub fn handle_width(duration: f64, pixels_per_second: f32) -> f32 {
    ((handle_seconds(duration) * pixels_per_second as f64) as f32).clamp(1.0, RESIZE_HANDLE)
}

pub fn clip_geometry(
    start: f64,
    duration: f64,
    previous_end: Option<f64>,
    pixels_per_second: f32,
) -> (f32, f32) {
    let raw_width = duration as f32 * pixels_per_second;
    let adjacent = previous_end.is_some_and(|end| (start - end).abs() < 0.01);
    let gap = if adjacent && raw_width > CLIP_GAP {
        CLIP_GAP
    } else {
        0.0
    };
    (
        start as f32 * pixels_per_second + gap,
        (raw_width - gap).max(2.0),
    )
}

fn clip_colors(clip: &Clip, theme: &ThemeVars) -> (Hsla, Hsla) {
    let dark = crate::theme::color::relative_luminance(Srgba::from_hsla(theme.background)) < 0.2;
    let base = Srgba::from_hsla(if dark {
        theme.content_surface_fill
    } else {
        theme.surface
    });
    if clip.selected {
        let primary = Srgba::from_hsla(theme.primary);
        let fill = crate::theme::color::mix_srgb(primary, base, 0.40).to_hsla();
        return (fill, theme.primary);
    }
    let tint = Srgba::parse(clip.gradient.0);
    let fill = crate::theme::color::mix_srgb(tint, base, if dark { 0.28 } else { 0.16 }).to_hsla();
    let border = tint.to_hsla().opacity(if dark { 0.55 } else { 0.45 });
    (fill, border)
}

fn glow(color: Hsla, blur: f32) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: color.opacity(0.55),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(blur),
        spread_radius: px(0.0),
        inset: false,
    }]
}

fn playhead(position_pixels: f32) -> AnyElement {
    let color: Hsla = Srgba::parse(PLAYHEAD_COLOR).to_hsla();
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(position_pixels))
        .w(px(1.5))
        .bg(color)
        .shadow(glow(color, 6.0))
        .child(
            div()
                .absolute()
                .top_0()
                .left(px(-3.75))
                .w(px(9.0))
                .h(px(7.0))
                .rounded_t(px(2.0))
                .rounded_b(px(4.0))
                .bg(color)
                .shadow(glow(color, 6.0)),
        )
        .into_any_element()
}

fn cut_marker(left_pixels: f32) -> AnyElement {
    let amber: Hsla = Srgba::parse(CUT_MARKER_COLOR).to_hsla();
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(left_pixels - 9.0))
        .w(px(18.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .absolute()
                .top(px(2.0))
                .bottom(px(2.0))
                .w(px(1.5))
                .bg(amber.opacity(0.65)),
        )
        .child(
            div()
                .relative()
                .size(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(amber)
                .text_color(crate::ui::colors::white(1.0))
                .child(icon_element("scissors", px(10.0))),
        )
        .into_any_element()
}

fn drop_indicator(left_pixels: f32) -> AnyElement {
    let white = crate::ui::colors::white(1.0);
    div()
        .absolute()
        .top_0()
        .left(px(left_pixels))
        .w(px(2.0))
        .h_full()
        .bg(white)
        .shadow(glow(white, 6.0))
        .into_any_element()
}

fn draw_preview(drag: &DrawDrag, pixels_per_second: f32) -> AnyElement {
    let from = drag.start.min(drag.end) as f32 * pixels_per_second;
    let width = ((drag.end - drag.start).abs() as f32 * pixels_per_second).max(2.0);
    let tint = Srgba::parse(drag.kind.gradient().0).to_hsla();
    div()
        .absolute()
        .top(px(3.0))
        .bottom(px(3.0))
        .left(px(from))
        .w(px(width))
        .rounded(px(crate::ui::chrome::RADIUS_3XL))
        .border_1()
        .border_dashed()
        .border_color(tint.opacity(0.75))
        .bg(tint.opacity(0.22))
        .into_any_element()
}

fn label_element(clip: &Clip, kind: TrackKind, width: f32, theme: &ThemeVars) -> AnyElement {
    let rule = kind.label_rule();
    let macos = crate::ui::chrome::is_macos();
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .px(px(6.0))
        .overflow_hidden()
        .when(macos, |row| {
            row.line_height(px(16.0))
                .rounded(px(4.0))
                .bg(crate::ui::colors::black(0.64))
                .text_color(crate::ui::colors::white(1.0))
        });
    if rule.icon_always || width < rule.text_at {
        row = row.child(icon_element(clip.icon, px(12.0)));
    }
    if width >= rule.text_at && !clip.label.is_empty() {
        row = row.child(
            div()
                .truncate()
                .when(matches!(kind, TrackKind::Video | TrackKind::Zoom), |el| {
                    el.font_family(crate::ui::font::MONO_FONT)
                })
                .child(clip.label.clone()),
        );
    }
    if let Some(detail) = clip.detail.clone() {
        if rule.detail_at.is_some_and(|at| width >= at) {
            row = row.child(
                div()
                    .when(!macos, |detail| {
                        detail.text_color(theme.foreground.opacity(0.7))
                    })
                    .child(detail),
            );
        }
    }
    if let Some(badge) = clip.badge.clone() {
        if width >= rule.text_at {
            row = row.child(
                div()
                    .rounded(px(crate::ui::chrome::RADIUS_2XL))
                    .bg(if macos {
                        crate::ui::colors::white(0.14)
                    } else {
                        theme.foreground.opacity(0.12)
                    })
                    .px(px(5.0))
                    .font_family(crate::ui::font::MONO_FONT)
                    .text_size(px(10.0))
                    .child(badge),
            );
        }
    }
    #[cfg(all(feature = "parity", target_os = "macos"))]
    let row = match kind {
        TrackKind::Video => row.on_children_prepainted(|bounds, _, _| {
            crate::ui::parity::record("video-timeline-video-label", bounds);
        }),
        TrackKind::Music => row.on_children_prepainted(|bounds, _, _| {
            crate::ui::parity::record("video-timeline-audio-label", bounds);
        }),
        _ => row,
    };
    row.into_any_element()
}

fn resize_handle(
    clip: &Clip,
    context: &ClipContext<'_>,
    start_edge: bool,
    width: f32,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let id = clip.id.clone();
    let kind = context.kind;
    let scroll = context.scroll.clone();
    let pixels_per_second = context.pixels_per_second;
    let edge = if start_edge { clip.start } else { clip.end() };
    let selector = format!(
        "clip-handle-{}-{}",
        clip.id,
        if start_edge { "start" } else { "end" }
    );
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .absolute()
        .top_0()
        .h_full()
        .w(px(width))
        .when(start_edge, |el| el.left_0())
        .when(!start_edge, |el| el.right_0())
        .flex()
        .items_center()
        .when(start_edge, |el| el.justify_start())
        .when(!start_edge, |el| el.justify_end())
        .cursor_ew_resize()
        .hover(|el| el.bg(theme.foreground.opacity(0.10)))
        .child(
            div()
                .mx(px(3.0))
                .h(px(12.0))
                .w(px(2.0))
                .rounded_full()
                .bg(theme.foreground.opacity(0.35)),
        )
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.select_clip(id.clone(), cx);
                let time =
                    super::raw_time_at_position(event.position.x, &scroll, pixels_per_second);
                this.begin_clip_drag(
                    ClipDrag {
                        kind,
                        id: id.clone(),
                        mode: if start_edge {
                            DragMode::ResizeStart
                        } else {
                            DragMode::ResizeEnd
                        },
                        grab_offset: time - edge,
                    },
                    cx,
                );
            }),
        )
        .into_any_element()
}

#[derive(Clone, Copy)]
struct ClipContext<'a> {
    kind: TrackKind,
    pixels_per_second: f32,
    total_duration: f64,
    is_cut_tool_active: bool,
    is_moving: bool,
    is_reordering: bool,
    siblings: usize,
    video: Option<&'a VideoLane>,
    music: Option<&'a MusicLane>,
    menu: &'a MenuHandle,
    scroll: &'a ScrollHandle,
}

fn clip_element(
    clip: &Clip,
    previous_end: Option<f64>,
    context: &ClipContext<'_>,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let kind = context.kind;
    let pixels_per_second = context.pixels_per_second;
    let total_duration = context.total_duration;
    let is_cut_tool_active = context.is_cut_tool_active;
    let (left, width) = clip_geometry(clip.start, clip.duration, previous_end, pixels_per_second);
    let (fill, border) = clip_colors(clip, theme);
    let id = clip.id.clone();
    let clip_selector = format!("timeline-clip-{}", clip.id);
    let handle = handle_width(clip.duration, pixels_per_second);

    let mut element = div()
        .id(SharedString::from(format!("clip-{}", clip.id)))
        .debug_selector(move || clip_selector.clone())
        .absolute()
        .top(px(3.0))
        .bottom(px(3.0))
        .left(px(left))
        .w(px(width))
        .rounded(px(crate::ui::chrome::RADIUS_3XL))
        .border_1()
        .border_color(border)
        .overflow_hidden()
        .bg(fill)
        .when(context.is_reordering, |el| el.opacity(0.4))
        .when(context.is_moving, |el| el.cursor_grabbing())
        .when(is_cut_tool_active, |el| el.cursor_crosshair())
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(CLIP_LABEL_TEXT))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.foreground)
        .child(label_element(clip, kind, width, theme))
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener({
                let id = id.clone();
                let scroll = context.scroll.clone();
                let start = clip.start;
                let duration = clip.duration;
                move |this, event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    let time = time_at_position(
                        event.position.x,
                        &scroll,
                        pixels_per_second,
                        total_duration,
                    );
                    if is_cut_tool_active {
                        let only = event.modifiers.shift.then_some(kind);
                        this.cut_at(time, only, cx);
                        return;
                    }
                    this.select_clip(id.clone(), cx);
                    if kind == TrackKind::Video {
                        this.begin_reorder(id.clone(), f32::from(event.position.x), cx);
                        return;
                    }
                    this.begin_clip_drag(
                        ClipDrag {
                            kind,
                            id: id.clone(),
                            mode: DragMode::Move,
                            grab_offset: (time - start).clamp(0.0, duration),
                        },
                        cx,
                    );
                }
            }),
        );

    if !is_cut_tool_active {
        element = element
            .child(resize_handle(clip, context, true, handle, theme, cx))
            .child(resize_handle(clip, context, false, handle, theme, cx));
    }

    if !menu::has_menu(kind) {
        return element.into_any_element();
    }

    let entries = menu::clip_menu(
        kind,
        clip,
        context.video,
        context.music,
        context.siblings,
        cx.entity().downgrade(),
    );
    element
        .on_mouse_down(
            gpui::MouseButton::Right,
            cx.listener({
                let menu = context.menu.clone();
                let id = id.clone();
                move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.ensure_clip_selected(id.clone(), cx);
                    menu.open_at(event.position, entries.clone(), window, cx);
                }
            }),
        )
        .into_any_element()
}

fn lane_background(index: usize, theme: &ThemeVars) -> Hsla {
    if index % 2 == 1 {
        theme.content_surface_fill.opacity(0.35)
    } else {
        gpui::transparent_black()
    }
}

fn gutter(tracks: &[Track], theme: &ThemeVars) -> AnyElement {
    let mut gutter = div()
        .flex()
        .flex_col()
        .w(px(TRACK_GUTTER_WIDTH))
        .flex_shrink_0()
        .pb(px(10.0));
    for (index, track) in tracks.iter().enumerate() {
        gutter = gutter.child(
            div()
                .h(px(TRACK_HEIGHT))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(lane_background(index, theme))
                .text_color(theme.muted_foreground)
                .child(icon_element(track.icon, px(12.0))),
        );
    }
    gutter.into_any_element()
}

fn lane(
    index: usize,
    track: &Track,
    timeline: &Timeline<'_>,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let kind = track.kind;
    let pixels_per_second = timeline.pixels_per_second;
    let total_duration = timeline.total_duration;
    let is_cut_tool_active = timeline.is_cut_tool_active;
    let drawable = can_add_to(kind) && total_duration > 0.0;
    let moving_id = timeline
        .clip_drag
        .filter(|drag| drag.mode == DragMode::Move)
        .map(|drag| drag.id.clone());
    let reordering_id = timeline
        .reorder
        .filter(|drag| drag.dragging)
        .map(|drag| drag.id.clone());
    let lane_selector = format!("timeline-lane-{}", track.lane_id);

    let mut lane = div()
        .id(track.lane_id.clone())
        .debug_selector(move || lane_selector.clone())
        .relative()
        .h(px(TRACK_HEIGHT))
        .flex_shrink_0()
        .w_full()
        .bg(lane_background(index, theme))
        .when(index > 0, |el| {
            el.border_t_1().border_color(theme.hairline_soft)
        })
        .when(is_cut_tool_active, |el| el.cursor_crosshair())
        .when(!is_cut_tool_active && drawable, |el| el.cursor_pointer())
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener({
                let scroll = timeline.scroll.clone();
                move |this, event: &MouseDownEvent, _window, cx| {
                    let time = time_at_position(
                        event.position.x,
                        &scroll,
                        pixels_per_second,
                        total_duration,
                    );
                    if is_cut_tool_active {
                        cx.stop_propagation();
                        let only = event.modifiers.shift.then_some(kind);
                        this.cut_at(time, only, cx);
                        return;
                    }
                    if drawable {
                        cx.stop_propagation();
                        this.begin_draw(kind, time, cx);
                        return;
                    }
                    this.set_playhead(time, cx);
                }
            }),
        );

    let context = ClipContext {
        kind,
        pixels_per_second,
        total_duration,
        is_cut_tool_active,
        is_moving: false,
        is_reordering: false,
        siblings: track.clips.len(),
        video: track.video.as_ref(),
        music: track.music.as_ref(),
        menu: timeline.menu,
        scroll: timeline.scroll,
    };
    let mut previous_end = None;
    for clip in &track.clips {
        let context = ClipContext {
            is_moving: moving_id.as_ref() == Some(&clip.id),
            is_reordering: reordering_id.as_ref() == Some(&clip.id),
            ..context
        };
        lane = lane.child(clip_element(clip, previous_end, &context, theme, cx));
        previous_end = Some(clip.end());
    }

    if kind == TrackKind::Video && reordering_id.is_none() {
        for clip in track.clips.iter().take(track.clips.len().saturating_sub(1)) {
            lane = lane.child(cut_marker(clip.end() as f32 * pixels_per_second));
        }
    }

    if let Some(drag) = timeline.draw.filter(|drag| drag.kind == kind) {
        lane = lane.child(draw_preview(drag, pixels_per_second));
    }

    if kind == TrackKind::Video {
        if let Some(drag) = timeline.reorder.filter(|drag| drag.dragging) {
            let durations: Vec<f64> = track.clips.iter().map(|clip| clip.duration).collect();
            let dragged = track
                .clips
                .iter()
                .position(|clip| clip.id == drag.id)
                .unwrap_or_default();
            if let Some(time) = reorder::drop_indicator_time(&durations, dragged, drag.drop_index) {
                lane = lane.child(drop_indicator(time as f32 * pixels_per_second));
            }
        }
    }

    if let Some(text) = track
        .empty_text
        .filter(|_| drawable && track.clips.is_empty())
    {
        if timeline.draw.is_none() {
            let selector = format!("timeline-empty-{}", track.lane_id);
            lane = lane.child(
                div()
                    .debug_selector(move || selector.clone())
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(crate::ui::chrome::TEXT_XS))
                    .text_color(theme.muted_foreground)
                    .child(text),
            );
        }
    }

    lane.into_any_element()
}

pub fn render(
    timeline: &Timeline<'_>,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let pixels_per_second = timeline.pixels_per_second;
    let total_duration = timeline.total_duration;
    let total_width = (timeline.display_duration as f32 * pixels_per_second).max(1.0);

    let mut lanes = div()
        .relative()
        .flex()
        .flex_col()
        .w(px(total_width))
        .min_w_full();
    for (index, track) in timeline.tracks.iter().enumerate() {
        lanes = lanes.child(lane(index, track, timeline, theme, cx));
    }
    lanes = lanes.child(playhead(timeline.playhead as f32 * pixels_per_second));
    #[cfg(feature = "parity")]
    let lanes = lanes.on_children_prepainted(|bounds, _, _| {
        crate::ui::parity::record("video-timeline-lanes", bounds);
    });

    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .child(gutter(timeline.tracks, theme))
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .id("timeline-tracks-scroll")
                        .debug_selector(|| "timeline-tracks-scroll".into())
                        .track_scroll(timeline.scroll)
                        .relative()
                        .size_full()
                        .overflow_x_scroll()
                        .on_scroll(cx.listener({
                            let scroll = timeline.scroll.clone();
                            move |this, event: &ScrollEvent, _window, cx| {
                                let delta = event.delta.pixel_delta(px(TRACK_HEIGHT));
                                if event.modifiers.platform || event.modifiers.control {
                                    let pointer =
                                        f32::from(event.position.x - scroll.bounds().left())
                                            .max(0.0);
                                    this.zoom_timeline_at(f32::from(delta.y), pointer, cx);
                                    return;
                                }
                                if event.modifiers.shift && f32::from(delta.x) == 0.0 {
                                    this.scroll_timeline_by(f32::from(delta.y), total_width, cx);
                                }
                            }
                        }))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener({
                                let scroll = timeline.scroll.clone();
                                move |this, event: &MouseDownEvent, _window, cx| {
                                    this.begin_scrub();
                                    let time = time_at_position(
                                        event.position.x,
                                        &scroll,
                                        pixels_per_second,
                                        total_duration,
                                    );
                                    this.set_playhead(time, cx);
                                }
                            }),
                        )
                        .on_mouse_move(cx.listener({
                            let scroll = timeline.scroll.clone();
                            move |this, event: &MouseMoveEvent, _window, cx| {
                                let time = time_at_position(
                                    event.position.x,
                                    &scroll,
                                    pixels_per_second,
                                    total_duration,
                                );
                                if !event.dragging() {
                                    this.preview_seek(Some(quantize_scrub(time)), cx);
                                    return;
                                }
                                if this.is_dragging_clip() {
                                    return;
                                }
                                this.set_playhead(time, cx);
                            }
                        }))
                        .on_mouse_exit(cx.listener(
                            |this, _event: &gpui::MouseExitEvent, _window, cx| {
                                this.preview_seek(None, cx);
                            },
                        ))
                        .child(
                            div()
                                .w(px(total_width))
                                .min_w_full()
                                .pb(px(10.0))
                                .child(lanes),
                        ),
                )
                .child(crate::windows::scrollbars::overlay_horizontal(
                    "timeline-tracks-scrollbar",
                    timeline.scroll,
                    theme.muted_foreground,
                )),
        )
        .into_any_element()
}

pub fn video_clips(
    segments: &[crate::windows::video_editor::model::Segment],
    selected: Option<&str>,
) -> Vec<Clip> {
    let mut clips = Vec::with_capacity(segments.len());
    let mut start = 0.0;
    for segment in segments {
        let duration = segment.timeline_duration();
        let speed = segment.speed.unwrap_or(1.0);
        let mut clip = Clip::new(
            segment.id.clone(),
            selected == Some(segment.id.as_str()),
            start,
            duration,
        );
        clip.label = SharedString::from(crate::util::format::format_duration(duration));
        clip.gradient = TrackKind::Video.gradient();
        clip.speed = segment.speed;
        if (speed - 1.0).abs() > f64::EPSILON {
            clip.badge = Some(SharedString::from(
                crate::windows::video_editor::timeline::format_speed(speed),
            ));
        }
        clips.push(clip);
        start += duration;
    }
    clips
}

pub fn range_clips<T>(
    items: &[T],
    selected: Option<&str>,
    id: impl Fn(&T) -> String,
    range: impl Fn(&T) -> (f64, f64),
    decorate: impl Fn(&T, &mut Clip),
) -> Vec<Clip> {
    items
        .iter()
        .map(|item| {
            let (start, end) = range(item);
            let identifier = id(item);
            let mut clip = Clip::new(
                identifier.clone(),
                selected == Some(identifier.as_str()),
                start,
                end - start,
            );
            decorate(item, &mut clip);
            clip
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::video_editor::model::Segment;

    fn segment(id: &str, start: f64, end: f64, speed: Option<f64>) -> Segment {
        Segment {
            id: id.to_string(),
            original_start: start,
            original_end: end,
            trim_min_start: start,
            trim_max_end: end,
            speed,
        }
    }

    #[test]
    fn lays_video_clips_end_to_end_on_the_timeline() {
        let clips = video_clips(
            &[
                segment("a", 0.0, 4.0, None),
                segment("b", 4.0, 12.0, Some(2.0)),
            ],
            Some("b"),
        );
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0].start, 0.0);
        assert_eq!(clips[0].duration, 4.0);
        assert!(!clips[0].selected);
        assert_eq!(clips[0].badge, None);
        assert_eq!(clips[1].start, 4.0);
        assert_eq!(clips[1].duration, 4.0);
        assert!(clips[1].selected);
        assert_eq!(clips[1].badge.as_deref(), Some("2x"));
    }

    #[test]
    fn maps_drawing_kinds_to_their_renderer_gradients() {
        assert_eq!(drawing_gradient("highlight"), ("#facc15", "#a16207"));
        assert_eq!(drawing_gradient("unknown"), ("#2dd4bf", "#0f766e"));
        assert_eq!(drawing_icon("arrow"), "arrow-up-right");
        assert_eq!(drawing_icon("unknown"), "pen-line");
        assert_eq!(drawing_label("redact"), "Redact");
        assert_eq!(drawing_label("unknown"), "Pen");
    }

    #[test]
    fn camera_clips_are_pink_and_music_clips_are_purple() {
        assert_eq!(TrackKind::Camera.gradient(), ("#f472b6", "#be185d"));
        assert_eq!(TrackKind::Music.gradient(), ("#c084fc", "#7e22ce"));
    }

    #[test]
    fn a_music_group_takes_its_gutter_icon_from_its_source() {
        assert_eq!(source_icon("system"), "volume-2");
        assert_eq!(source_icon("mic"), "mic");
        assert_eq!(source_icon("music"), "music");
    }

    #[test]
    fn adjacent_clips_open_a_two_pixel_seam() {
        assert_eq!(clip_geometry(0.0, 2.0, None, 100.0), (0.0, 200.0));
        assert_eq!(clip_geometry(2.0, 2.0, Some(2.0), 100.0), (202.0, 198.0));
        assert_eq!(clip_geometry(2.0, 0.01, Some(2.0), 100.0), (200.0, 2.0));
        assert_eq!(clip_geometry(4.0, 2.0, Some(2.0), 100.0), (400.0, 200.0));
    }

    #[test]
    fn the_grab_zone_shrinks_with_the_clip_but_never_past_the_reference_width() {
        assert_eq!(handle_seconds(10.0), 0.3);
        assert_eq!(handle_seconds(1.0), 0.15);
        assert_eq!(handle_width(10.0, 100.0), RESIZE_HANDLE);
        assert_eq!(handle_width(0.5, 100.0), 7.5);
        assert_eq!(handle_width(0.0, 100.0), 1.0);
    }

    #[test]
    fn satin_clip_colors_adapt_to_dark_light_and_selected_states() {
        use crate::theme::color::{contrast_ratio, mix_srgb, Srgba};
        use crate::theme::presets::{get_theme_preset, ThemeMode, DEFAULT_THEME_ID};

        let preset = get_theme_preset(DEFAULT_THEME_ID);
        let dark = ThemeVars::for_preset(preset, ThemeMode::Dark, false);
        let light = ThemeVars::for_preset(preset, ThemeMode::Light, false);
        let unselected = Clip::new("v1".into(), false, 0.0, 2.0);
        let selected = Clip::new("v2".into(), true, 0.0, 2.0);
        let tint = Srgba::parse(unselected.gradient.0);

        let (dark_fill, dark_border) = clip_colors(&unselected, &dark);
        assert_eq!(
            dark_fill,
            mix_srgb(tint, Srgba::from_hsla(dark.content_surface_fill), 0.28).to_hsla()
        );
        assert_eq!(dark_border, tint.to_hsla().opacity(0.55));
        assert!(
            contrast_ratio(
                Srgba::from_hsla(dark.foreground),
                Srgba::from_hsla(dark_fill)
            ) >= 7.0
        );

        let (light_fill, light_border) = clip_colors(&unselected, &light);
        assert_eq!(
            light_fill,
            mix_srgb(tint, Srgba::from_hsla(light.surface), 0.16).to_hsla()
        );
        assert_eq!(light_border, tint.to_hsla().opacity(0.45));
        assert!(
            contrast_ratio(
                Srgba::from_hsla(light.foreground),
                Srgba::from_hsla(light_fill)
            ) >= 7.0
        );

        let (sel_fill, sel_border) = clip_colors(&selected, &dark);
        assert_eq!(
            sel_fill,
            mix_srgb(
                Srgba::from_hsla(dark.primary),
                Srgba::from_hsla(dark.content_surface_fill),
                0.40
            )
            .to_hsla()
        );
        assert_eq!(sel_border, dark.primary);
    }
}
