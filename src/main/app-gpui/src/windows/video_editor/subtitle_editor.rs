use gpui::{div, prelude::*, px, AnyElement, App, Context, Entity, Styled, WeakEntity, Window};
use herogpui::components::{Button, InputState, Size, TextArea, TextField, Variant};
use herogpui::gpui;

use crate::theme::vars::ThemeVars;
use crate::ui::chrome;
use crate::ui::icon_button;
use crate::ui::primitives::icon_label;
use crate::ui::toolbar;
use crate::video::composition::segments;
use crate::video::sidecars::{self, SubtitleData, SubtitleMeta, SubtitleSegment};
use crate::windows::video_editor::model::{Segment, VideoEditorState};
use crate::windows::video_editor::panel_kit as kit;
use crate::windows::video_editor::VideoEditorWindow;

pub const MIN_CUE_DURATION: f64 = 0.1;
pub const DEFAULT_NEW_CUE_DURATION: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubtitleExportFormat {
    Srt,
    Vtt,
    Txt,
}

impl SubtitleExportFormat {
    pub const ALL: [Self; 3] = [Self::Srt, Self::Vtt, Self::Txt];

    pub fn transcription_format(self) -> Option<crate::video::transcription::SubtitleExportFormat> {
        match self {
            Self::Srt => Some(crate::video::transcription::SubtitleExportFormat::Srt),
            Self::Vtt => Some(crate::video::transcription::SubtitleExportFormat::Vtt),
            Self::Txt => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self.transcription_format() {
            Some(format) => format.extension(),
            None => "txt",
        }
    }

    pub fn label(self) -> &'static str {
        match self.transcription_format() {
            Some(format) => format.label(),
            None => "TXT",
        }
    }

    pub fn button_label(self) -> &'static str {
        match self {
            Self::Srt => "Export .srt",
            Self::Vtt => "Export .vtt",
            Self::Txt => "TXT",
        }
    }

    pub fn filter_name(self) -> &'static str {
        match self {
            Self::Srt => "SubRip Subtitles",
            Self::Vtt => "WebVTT Subtitles",
            Self::Txt => "Transcript Text",
        }
    }

    pub fn selector(self) -> &'static str {
        match self {
            Self::Srt => "subtitle-export-srt",
            Self::Vtt => "subtitle-export-vtt",
            Self::Txt => "subtitle-export-txt",
        }
    }

    pub fn serialize(self, data: &SubtitleData) -> String {
        match self {
            Self::Srt => sidecars::export_srt(data),
            Self::Vtt => sidecars::export_vtt(data),
            Self::Txt => sidecars::export_transcript(data),
        }
    }
}

pub fn format_cue_timestamp(seconds: f64) -> String {
    sidecars::format_caption_timestamp(seconds, '.', false)
}

#[cfg(test)]
pub use crate::video::sidecars::parse_caption_timestamp as parse_cue_timestamp;

pub fn manual_subtitle_data() -> SubtitleData {
    SubtitleData {
        segments: Vec::new(),
        meta: SubtitleMeta {
            generated_at: chrono::Utc::now().to_rfc3339(),
            language: "en".to_string(),
            model: "manual".to_string(),
            prompt: None,
        },
    }
}

pub fn add_cue(data: &mut SubtitleData, start: f64, duration: f64) -> usize {
    let start = if start.is_finite() {
        start.max(0.0)
    } else {
        0.0
    };
    let end = start + duration.max(MIN_CUE_DURATION);
    let insert_at = data
        .segments
        .iter()
        .position(|segment| segment.start > start)
        .unwrap_or(data.segments.len());
    data.segments.insert(
        insert_at,
        SubtitleSegment {
            start,
            end,
            text: "New caption".to_string(),
            words: None,
        },
    );
    insert_at
}

pub fn update_cue_start(data: &mut SubtitleData, index: usize, start: f64) -> bool {
    let Some(segment) = data.segments.get_mut(index) else {
        return false;
    };
    if !start.is_finite() {
        return false;
    }
    let start = start.max(0.0);
    let end = segment.end.max(start + MIN_CUE_DURATION);
    if (segment.start - start).abs() < 0.0005 && (segment.end - end).abs() < 0.0005 {
        return false;
    }
    segment.start = start;
    segment.end = end;
    segment.words = None;
    true
}

pub fn update_cue_end(data: &mut SubtitleData, index: usize, end: f64) -> bool {
    let Some(segment) = data.segments.get_mut(index) else {
        return false;
    };
    if !end.is_finite() {
        return false;
    }
    let end = end.max(segment.start + MIN_CUE_DURATION);
    if (segment.end - end).abs() < 0.0005 {
        return false;
    }
    segment.end = end;
    segment.words = None;
    true
}

pub fn update_cue_text(data: &mut SubtitleData, index: usize, text: String) -> bool {
    let Some(segment) = data.segments.get_mut(index) else {
        return false;
    };
    if segment.text == text && segment.words.is_none() {
        return false;
    }
    segment.text = text;
    segment.words = None;
    true
}

fn split_cue_text(text: &str) -> (String, String) {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() >= 2 {
        let mid = words.len().div_ceil(2);
        return (words[..mid].join(" "), words[mid..].join(" "));
    }
    (text.trim().to_string(), text.trim().to_string())
}

pub fn split_cue(data: &mut SubtitleData, index: usize) -> bool {
    let Some(segment) = data.segments.get(index).cloned() else {
        return false;
    };
    if segment.end - segment.start < MIN_CUE_DURATION * 2.0 {
        return false;
    }
    let mid = (segment.start + segment.end) * 0.5;
    let (left_text, right_text) = split_cue_text(&segment.text);
    data.segments[index] = SubtitleSegment {
        start: segment.start,
        end: mid,
        text: left_text,
        words: None,
    };
    data.segments.insert(
        index + 1,
        SubtitleSegment {
            start: mid,
            end: segment.end,
            text: right_text,
            words: None,
        },
    );
    true
}

pub fn merge_cue_with_next(data: &mut SubtitleData, index: usize) -> bool {
    if index + 1 >= data.segments.len() {
        return false;
    }
    let next = data.segments.remove(index + 1);
    let current = &mut data.segments[index];
    current.end = current.end.max(next.end);
    let left = current.text.trim();
    let right = next.text.trim();
    current.text = match (left.is_empty(), right.is_empty()) {
        (true, _) => right.to_string(),
        (_, true) => left.to_string(),
        (false, false) => format!("{left} {right}"),
    };
    current.words = None;
    true
}

pub fn delete_cue(data: &mut SubtitleData, index: usize) -> bool {
    if index >= data.segments.len() {
        return false;
    }
    data.segments.remove(index);
    true
}

pub fn current_video_time(
    state: &VideoEditorState,
    playhead: f64,
    first_frame_duration: f64,
) -> f64 {
    let adjusted = (playhead - first_frame_duration).max(0.0);
    let video_segments = segments::to_video_segments(&state.segments);
    segments::map_timeline_to_video_time(adjusted, &video_segments)
        .or_else(|| video_segments.last().map(|segment| segment.end_time))
        .unwrap_or(adjusted)
}

pub fn active_cue_index(subtitles: Option<&SubtitleData>, video_time: f64) -> Option<usize> {
    subtitles?
        .segments
        .iter()
        .position(|segment| video_time >= segment.start && video_time <= segment.end)
}

pub fn timeline_time_for_cue(
    state: &VideoEditorState,
    first_frame_duration: f64,
    cue_start: f64,
) -> f64 {
    first_frame_duration + segments::map_video_to_timeline(cue_start.max(0.0), &state.segments)
}

const JOINED_CUE_GAP: f64 = 0.001;

pub fn subtitles_on_timeline(
    data: &SubtitleData,
    segments: &[Segment],
    first_frame_duration: f64,
) -> SubtitleData {
    SubtitleData {
        segments: data
            .segments
            .iter()
            .flat_map(|cue| cue_on_timeline(cue, segments, first_frame_duration))
            .collect(),
        meta: data.meta.clone(),
    }
}

fn cue_on_timeline(
    cue: &SubtitleSegment,
    segments: &[Segment],
    first_frame_duration: f64,
) -> Vec<SubtitleSegment> {
    let shown = |start: f64, end: f64| SubtitleSegment {
        start: first_frame_duration + start,
        end: first_frame_duration + end,
        text: cue.text.clone(),
        words: None,
    };
    if segments.is_empty() {
        return vec![shown(cue.start, cue.end)];
    }

    let mut parts: Vec<SubtitleSegment> = Vec::new();
    for segment in segments::to_video_segments(segments) {
        let start = cue.start.max(segment.start_time);
        let end = cue.end.min(segment.end_time);
        if end <= start {
            continue;
        }
        let on_timeline =
            |time: f64| segment.timeline_start + (time - segment.start_time) / segment.speed;
        let part = shown(on_timeline(start), on_timeline(end));
        match parts.last_mut() {
            Some(previous) if (part.start - previous.end).abs() < JOINED_CUE_GAP => {
                previous.end = part.end;
            }
            _ => parts.push(part),
        }
    }
    parts
}

pub struct CueInputs {
    pub start: Entity<InputState>,
    pub end: Entity<InputState>,
    pub text: Entity<InputState>,
}

#[derive(Default)]
pub struct SubtitleEditorState {
    rows: Vec<CueInputs>,
}

impl SubtitleEditorState {
    pub fn rows(&self) -> &[CueInputs] {
        &self.rows
    }

    pub fn fields(&self) -> impl Iterator<Item = &Entity<InputState>> {
        self.rows
            .iter()
            .flat_map(|row| [&row.start, &row.end, &row.text])
    }

    pub fn sync(&mut self, subtitles: Option<&SubtitleData>, force: bool, cx: &mut App) {
        let segments = subtitles
            .map(|data| data.segments.as_slice())
            .unwrap_or(&[]);
        self.rows.truncate(segments.len());

        for (index, segment) in segments.iter().enumerate() {
            let start_str = format_cue_timestamp(segment.start);
            let end_str = format_cue_timestamp(segment.end);
            if index >= self.rows.len() {
                self.rows.push(CueInputs {
                    start: cx.new(|cx| InputState::with_value(cx, start_str)),
                    end: cx.new(|cx| InputState::with_value(cx, end_str)),
                    text: cx.new(|cx| InputState::with_value(cx, segment.text.clone())),
                });
                continue;
            }
            if !force {
                continue;
            }
            let row = &self.rows[index];
            sync_field_if_changed(&row.start, &start_str, cx);
            sync_field_if_changed(&row.end, &end_str, cx);
            sync_field_if_changed(&row.text, &segment.text, cx);
        }
    }

    pub fn sync_cue_bounds(
        &self,
        index: usize,
        sync_start: bool,
        sync_end: bool,
        subtitles: Option<&SubtitleData>,
        cx: &mut App,
    ) {
        let Some(segment) = subtitles.and_then(|data| data.segments.get(index)) else {
            return;
        };
        let Some(row) = self.rows.get(index) else {
            return;
        };
        if sync_start {
            sync_field_if_changed(&row.start, &format_cue_timestamp(segment.start), cx);
        }
        if sync_end {
            sync_field_if_changed(&row.end, &format_cue_timestamp(segment.end), cx);
        }
    }
}

fn sync_field_if_changed(field: &Entity<InputState>, expected: &str, cx: &mut App) {
    if field.read(cx).value() == expected {
        return;
    }
    field.update(cx, |state, cx| {
        state.set_value(expected);
        cx.notify();
    });
}

fn export_format_button(
    format: SubtitleExportFormat,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let _ = theme;
    let label = format.button_label();
    let selector = format.selector();
    div()
        .debug_selector(move || selector.into())
        .child(
            Button::new(selector)
                .variant(Variant::Tertiary)
                .size(Size::Sm)
                .label(label)
                .sx(|el| el.h(px(26.0)).px(px(7.0)).text_size(px(11.0)))
                .content(move |_| {
                    icon_label(
                        "download",
                        label.into(),
                        px(chrome::BUTTON_XS_ICON),
                        px(4.0),
                        false,
                    )
                })
                .on_press(cx.listener(move |this, _event, window, cx| {
                    this.export_subtitles(format, window, cx);
                })),
        )
        .into_any_element()
}

fn cue_row_card(
    index: usize,
    total: usize,
    segment: &SubtitleSegment,
    row: &CueInputs,
    active: bool,
    owner: WeakEntity<VideoEditorWindow>,
    theme: &ThemeVars,
    _window: &mut Window,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let can_split = segment.end - segment.start >= MIN_CUE_DURATION * 2.0;
    let can_merge = index + 1 < total;
    let cue_label = format!("#{}", index + 1);
    let seek_label = cue_label.clone();

    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(4.0))
        .child(
            div()
                .font_family(crate::ui::font::MONO_FONT)
                .debug_selector(move || format!("subtitle-cue-seek-{index}"))
                .child(
                    Button::new(format!("subtitle-cue-seek-{index}"))
                        .variant(Variant::Ghost)
                        .size(Size::Sm)
                        .label(cue_label)
                        .content(move |_| {
                            icon_label(
                                "play",
                                seek_label.clone().into(),
                                px(chrome::BUTTON_XS_ICON),
                                px(4.0),
                                false,
                            )
                        })
                        .on_press(cx.listener(move |this, _event, _window, cx| {
                            this.seek_to_subtitle_cue(index, cx);
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .child(
                    div()
                        .debug_selector(move || format!("subtitle-cue-split-{index}"))
                        .child(toolbar::tooltip_button(
                            icon_button::compact_sm(
                                format!("subtitle-cue-split-{index}"),
                                "scissors",
                                "Split cue",
                            )
                            .is_disabled(!can_split),
                            "Split cue",
                            cx,
                            move |this, _window, cx| this.split_subtitle_cue(index, cx),
                        )),
                )
                .child(
                    div()
                        .debug_selector(move || format!("subtitle-cue-merge-{index}"))
                        .child(toolbar::tooltip_button(
                            icon_button::compact_sm(
                                format!("subtitle-cue-merge-{index}"),
                                "chevron-down",
                                "Merge with next cue",
                            )
                            .is_disabled(!can_merge),
                            "Merge with next cue",
                            cx,
                            move |this, _window, cx| this.merge_subtitle_cue(index, cx),
                        )),
                )
                .child(
                    div()
                        .debug_selector(move || format!("subtitle-cue-delete-{index}"))
                        .child(toolbar::tooltip_button(
                            icon_button::compact_sm(
                                format!("subtitle-cue-delete-{index}"),
                                "trash-2",
                                "Delete cue",
                            ),
                            "Delete cue",
                            cx,
                            move |this, _window, cx| this.delete_subtitle_cue(index, cx),
                        )),
                ),
        );

    let timings = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .font_family(crate::ui::font::MONO_FONT)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .debug_selector(move || format!("subtitle-cue-start-{index}"))
                .child(
                    TextField::new(row.start.clone())
                        .recipe("compact")
                        .full_width()
                        .on_change({
                            let owner = owner.clone();
                            move |value, _window, app| {
                                let value = value.to_string();
                                let _ = owner.update(app, |this, cx| {
                                    this.set_subtitle_cue_start(index, &value, cx);
                                });
                            }
                        }),
                ),
        )
        .child(
            div()
                .text_size(px(chrome::TEXT_XS))
                .text_color(theme.muted_foreground)
                .child("->"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .debug_selector(move || format!("subtitle-cue-end-{index}"))
                .child(
                    TextField::new(row.end.clone())
                        .recipe("compact")
                        .full_width()
                        .on_change({
                            let owner = owner.clone();
                            move |value, _window, app| {
                                let value = value.to_string();
                                let _ = owner.update(app, |this, cx| {
                                    this.set_subtitle_cue_end(index, &value, cx);
                                });
                            }
                        }),
                ),
        );

    let text =
        div()
            .w_full()
            .debug_selector(move || format!("subtitle-cue-text-{index}"))
            .child(TextArea::new(row.text.clone()).rows(2).on_change(
                move |value, _window, app| {
                    let value = value.to_string();
                    let _ = owner.update(app, |this, cx| {
                        this.set_subtitle_cue_text(index, value, cx);
                    });
                },
            ));

    crate::ui::primitives::content_surface(theme)
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(8.0))
        .when(active, |el| el.border_color(theme.accent))
        .child(header)
        .child(timings)
        .child(text)
        .into_any_element()
}

pub fn render_cue_editor(
    view: &VideoEditorWindow,
    state: &VideoEditorState,
    theme: &ThemeVars,
    window: &mut Window,
    cx: &mut Context<VideoEditorWindow>,
) -> Vec<AnyElement> {
    let Some(data) = view.subtitles.as_ref() else {
        return Vec::new();
    };
    let rows = view.subtitle_editor.rows();
    let total = data.segments.len();
    let video_time = current_video_time(
        state,
        view.playhead,
        super::media::first_frame_duration(state),
    );
    let active_index = active_cue_index(Some(data), video_time);
    let owner = cx.entity().downgrade();

    let mut elements = Vec::new();

    elements.push(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .pt(px(chrome::SECTION_GAP - chrome::VIDEO_PANEL_GAP))
            .child(crate::ui::primitives::section_eyebrow(
                format!("Cues ({total})"),
                theme,
            ))
            .child(
                div().debug_selector(|| "subtitle-add-cue".into()).child(
                    Button::new("subtitle-add-cue")
                        .variant(Variant::Tertiary)
                        .size(Size::Sm)
                        .label("Add Cue")
                        .content(|_| {
                            icon_label(
                                "plus",
                                "Add Cue".into(),
                                px(chrome::BUTTON_XS_ICON),
                                px(4.0),
                                false,
                            )
                        })
                        .on_press(cx.listener(|this, _event, _window, cx| {
                            this.add_subtitle_cue(cx);
                        })),
                ),
            )
            .into_any_element(),
    );

    if !data.segments.is_empty() {
        let mut export_row = div().flex().flex_row().flex_wrap().gap(px(6.0));
        for format in SubtitleExportFormat::ALL {
            export_row = export_row.child(export_format_button(format, theme, cx));
        }
        elements.push(kit::field(
            "Export Subtitles",
            export_row.into_any_element(),
            theme,
        ));
    }

    let mut list = div().flex().flex_col().gap(px(8.0));
    for (index, segment) in data.segments.iter().enumerate() {
        let Some(row) = rows.get(index) else {
            break;
        };
        list = list.child(cue_row_card(
            index,
            total,
            segment,
            row,
            active_index == Some(index),
            owner.clone(),
            theme,
            window,
            cx,
        ));
    }
    elements.push(list.into_any_element());

    elements
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::sidecars::SubtitleWord;

    fn timeline_segment(start: f64, end: f64, speed: Option<f64>) -> Segment {
        Segment {
            id: format!("{start}-{end}"),
            original_start: start,
            original_end: end,
            trim_min_start: start,
            trim_max_end: end,
            speed,
        }
    }

    fn exported_ranges(segments: &[Segment], first_frame_duration: f64) -> Vec<(f64, f64)> {
        subtitles_on_timeline(&sample_subtitles(), segments, first_frame_duration)
            .segments
            .iter()
            .map(|cue| (cue.start, cue.end))
            .collect()
    }

    #[test]
    fn exported_cues_follow_trims_cuts_and_speed() {
        assert_eq!(exported_ranges(&[], 0.0), [(1.0, 4.0), (5.0, 8.0)]);
        assert_eq!(
            exported_ranges(&[timeline_segment(2.0, 6.0, None)], 0.0),
            [(0.0, 2.0), (3.0, 4.0)]
        );
        assert_eq!(
            exported_ranges(&[timeline_segment(4.0, 10.0, Some(2.0))], 0.5),
            [(1.0, 2.5)]
        );
    }

    #[test]
    fn a_split_without_a_cut_keeps_one_exported_cue() {
        let split = [
            timeline_segment(0.0, 2.0, None),
            timeline_segment(2.0, 8.0, None),
        ];
        assert_eq!(exported_ranges(&split, 0.0), [(1.0, 4.0), (5.0, 8.0)]);
        let cut = [
            timeline_segment(0.0, 2.0, None),
            timeline_segment(3.0, 8.0, None),
        ];
        assert_eq!(exported_ranges(&cut, 0.0), [(1.0, 3.0), (4.0, 7.0)]);
    }

    fn sample_subtitles() -> SubtitleData {
        SubtitleData {
            segments: vec![
                SubtitleSegment {
                    start: 1.0,
                    end: 4.0,
                    text: "Hello brave world".into(),
                    words: Some(vec![SubtitleWord {
                        text: "Hello".into(),
                        start: 1.0,
                        end: 1.5,
                    }]),
                },
                SubtitleSegment {
                    start: 5.0,
                    end: 8.0,
                    text: "Second cue".into(),
                    words: None,
                },
            ],
            meta: SubtitleMeta {
                generated_at: "2026-01-01T00:00:00Z".into(),
                language: "en".into(),
                model: "base".into(),
                prompt: None,
            },
        }
    }

    #[test]
    fn formats_and_parses_cue_timestamps() {
        assert_eq!(format_cue_timestamp(1.25), "00:01.250");
        assert_eq!(format_cue_timestamp(3662.45), "01:01:02.450");
        assert_eq!(parse_cue_timestamp("00:01.250"), Some(1.25));
        assert_eq!(parse_cue_timestamp("01:01:02,450"), Some(3662.45));
        assert_eq!(parse_cue_timestamp("42.5"), Some(42.5));
        assert_eq!(parse_cue_timestamp(""), None);
        assert_eq!(parse_cue_timestamp("00:99.0"), None);
    }

    #[test]
    fn edits_cues_and_clears_word_timings() {
        let mut data = sample_subtitles();
        assert!(update_cue_start(&mut data, 0, 1.5));
        assert!((data.segments[0].start - 1.5).abs() < 0.001);
        assert!(data.segments[0].words.is_none());

        assert!(update_cue_end(&mut data, 0, 4.5));
        assert!((data.segments[0].end - 4.5).abs() < 0.001);

        assert!(update_cue_text(&mut data, 0, "Updated caption".into()));
        assert_eq!(data.segments[0].text, "Updated caption");
    }

    #[test]
    fn adds_splits_merges_and_deletes_cues() {
        let mut data = sample_subtitles();
        assert!(split_cue(&mut data, 0));
        assert_eq!(data.segments.len(), 3);
        assert_eq!(data.segments[0].text, "Hello brave");
        assert_eq!(data.segments[1].text, "world");
        assert!((data.segments[0].end - 2.5).abs() < 0.001);
        assert!((data.segments[1].start - 2.5).abs() < 0.001);

        assert!(merge_cue_with_next(&mut data, 0));
        assert_eq!(data.segments.len(), 2);
        assert_eq!(data.segments[0].text, "Hello brave world");
        assert!((data.segments[0].end - 4.0).abs() < 0.001);

        let inserted = add_cue(&mut data, 4.2, 0.7);
        assert_eq!(inserted, 1);
        assert_eq!(data.segments.len(), 3);
        assert_eq!(data.segments[1].text, "New caption");

        assert!(delete_cue(&mut data, 1));
        assert_eq!(data.segments.len(), 2);
    }

    #[test]
    fn maps_cue_clicks_and_export_formats_cleanly() {
        let data = sample_subtitles();
        assert_eq!(active_cue_index(Some(&data), 2.0), Some(0));
        assert_eq!(active_cue_index(Some(&data), 4.5), None);

        let state = VideoEditorState {
            segments: vec![Segment {
                id: "s0".into(),
                original_start: 0.0,
                original_end: 10.0,
                trim_min_start: 0.0,
                trim_max_end: 10.0,
                speed: Some(2.0),
            }],
            ..Default::default()
        };
        assert!((timeline_time_for_cue(&state, 0.5, 4.0) - 2.5).abs() < 0.001);

        assert!(SubtitleExportFormat::Srt
            .serialize(&data)
            .contains("00:00:01,000 --> 00:00:04,000"));
        assert!(SubtitleExportFormat::Vtt
            .serialize(&data)
            .starts_with("WEBVTT\n\n"));
        assert!(SubtitleExportFormat::Txt
            .serialize(&data)
            .contains("[00:01] Hello brave world"));
    }

    #[herogpui::test]
    fn clamping_cue_start_pushes_end_and_syncs_sibling_field(cx: &mut gpui::TestAppContext) {
        let mut data = sample_subtitles();
        let mut editor = SubtitleEditorState::default();
        cx.update(|cx| {
            editor.sync(Some(&data), true, cx);
            assert!(update_cue_start(&mut data, 0, 5.0));
            assert!((data.segments[0].end - 5.1).abs() < 0.001);
            editor.sync_cue_bounds(0, false, true, Some(&data), cx);
            assert_eq!(editor.rows()[0].start.read(cx).value(), "00:01.000");
            assert_eq!(editor.rows()[0].end.read(cx).value(), "00:05.100");
        });
    }
}
