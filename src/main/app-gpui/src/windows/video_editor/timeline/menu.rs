use gpui::{Context, SharedString, WeakEntity};
use herogpui::gpui;

use crate::ui::menu::{MenuBuilder, MenuEntry, MenuItem};
use crate::windows::video_editor::timeline::edit::MIN_SPLIT_DURATION;
use crate::windows::video_editor::timeline::tracks::{Clip, MusicLane, TrackKind, VideoLane};
use crate::windows::video_editor::timeline::{format_speed, format_zoom_level, SPEED_PRESETS};
use crate::windows::video_editor::VideoEditorWindow;

pub const ZOOM_LEVELS: [f64; 8] = [1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 2.75, 3.0];

pub fn has_menu(_kind: TrackKind) -> bool {
    true
}

pub fn can_split_video_clip(clip: &Clip, playhead: f64) -> bool {
    let speed = clip.speed.unwrap_or(1.0).max(0.01);
    (playhead - clip.start) * speed >= MIN_SPLIT_DURATION
        && (clip.start + clip.duration - playhead) * speed >= MIN_SPLIT_DURATION
}

pub fn clip_menu(
    kind: TrackKind,
    clip: &Clip,
    video: Option<&VideoLane>,
    music: Option<&MusicLane>,
    siblings: usize,
    editor: WeakEntity<VideoEditorWindow>,
) -> Vec<MenuEntry> {
    match kind {
        TrackKind::Video => video_menu(clip, video, siblings, editor),
        TrackKind::Zoom => zoom_menu(clip, siblings, editor),
        TrackKind::Camera | TrackKind::Drawing => MenuBuilder::new()
            .item(delete(kind, &clip.id, false, editor))
            .build(),
        TrackKind::Music => music_menu(music, editor),
    }
}

fn delete(
    kind: TrackKind,
    id: &SharedString,
    disabled: bool,
    editor: WeakEntity<VideoEditorWindow>,
) -> MenuItem {
    let id = id.clone();
    MenuItem::new("Delete")
        .icon("trash-2")
        .danger()
        .disabled(disabled)
        .on_select(move |_window, cx| {
            if let Some(editor) = editor.upgrade() {
                editor.update(cx, |this, cx| this.delete_clip(kind, id.clone(), cx));
            }
        })
}

fn delete_others(
    kind: TrackKind,
    id: &SharedString,
    siblings: usize,
    editor: WeakEntity<VideoEditorWindow>,
) -> MenuItem {
    let id = id.clone();
    MenuItem::new("Delete Others")
        .icon("trash-2")
        .disabled(siblings <= 1)
        .on_select(move |_window, cx| {
            if let Some(editor) = editor.upgrade() {
                editor.update(cx, |this, cx| this.delete_other_clips(kind, id.clone(), cx));
            }
        })
}

fn speed_submenu(
    current: f64,
    editor: WeakEntity<VideoEditorWindow>,
    on_select: impl Fn(f64, &mut VideoEditorWindow, &mut Context<VideoEditorWindow>) + Clone + 'static,
) -> MenuItem {
    let mut speeds = MenuBuilder::new();
    for value in SPEED_PRESETS {
        let editor = editor.clone();
        let on_select = on_select.clone();
        speeds = speeds.item(
            MenuItem::new(format_speed(value))
                .radio((current - value).abs() < f64::EPSILON)
                .on_select(move |_window, cx| {
                    if let Some(editor) = editor.upgrade() {
                        editor.update(cx, |this, cx| on_select(value, this, cx));
                    }
                }),
        );
    }
    MenuItem::new("Speed").icon("gauge").submenu(speeds.build())
}

fn video_menu(
    clip: &Clip,
    video: Option<&VideoLane>,
    siblings: usize,
    editor: WeakEntity<VideoEditorWindow>,
) -> Vec<MenuEntry> {
    let lane = video.copied().unwrap_or(VideoLane {
        playhead: clip.start,
        audio_muted: false,
        has_cuts_or_trims: siblings > 1,
    });
    let current_speed = clip.speed.unwrap_or(1.0);
    let can_split = can_split_video_clip(clip, lane.playhead);
    let speed_changed = (current_speed - 1.0).abs() >= f64::EPSILON;
    let mute_label = if lane.audio_muted {
        "Unmute Audio"
    } else {
        "Mute Audio"
    };
    let mute_icon = if lane.audio_muted {
        "volume-2"
    } else {
        "volume-x"
    };

    MenuBuilder::new()
        .item({
            let editor = editor.clone();
            let id = clip.id.clone();
            MenuItem::new("Split at Playhead")
                .icon("scissors")
                .disabled(!can_split)
                .on_select(move |_window, cx| {
                    if let Some(editor) = editor.upgrade() {
                        editor.update(cx, |this, cx| {
                            this.split_video_segment_at_playhead(id.clone(), cx)
                        });
                    }
                })
        })
        .item({
            let id = clip.id.clone();
            speed_submenu(current_speed, editor.clone(), move |speed, this, cx| {
                this.set_video_segment_speed(id.clone(), speed, cx);
            })
        })
        .item({
            let editor = editor.clone();
            let id = clip.id.clone();
            MenuItem::new("Reset Speed")
                .icon("rotate-ccw")
                .disabled(!speed_changed)
                .on_select(move |_window, cx| {
                    if let Some(editor) = editor.upgrade() {
                        editor.update(cx, |this, cx| {
                            this.set_video_segment_speed(id.clone(), 1.0, cx)
                        });
                    }
                })
        })
        .item({
            let editor = editor.clone();
            MenuItem::new("Reset Cuts")
                .icon("rotate-ccw")
                .disabled(!lane.has_cuts_or_trims)
                .on_select(move |_window, cx| {
                    if let Some(editor) = editor.upgrade() {
                        editor.update(cx, |this, cx| this.reset_video_cuts(cx));
                    }
                })
        })
        .item({
            let editor = editor.clone();
            MenuItem::new(mute_label)
                .icon(mute_icon)
                .on_select(move |_window, cx| {
                    if let Some(editor) = editor.upgrade() {
                        editor.update(cx, |this, cx| this.toggle_video_audio_mute(cx));
                    }
                })
        })
        .separator()
        .item(delete(
            TrackKind::Video,
            &clip.id,
            siblings <= 1,
            editor.clone(),
        ))
        .item(delete_others(TrackKind::Video, &clip.id, siblings, editor))
        .build()
}

fn zoom_menu(
    clip: &Clip,
    siblings: usize,
    editor: WeakEntity<VideoEditorWindow>,
) -> Vec<MenuEntry> {
    let current = clip.zoom_level.unwrap_or_default();
    let mut levels = MenuBuilder::new();
    for value in ZOOM_LEVELS {
        let editor = editor.clone();
        let id = clip.id.clone();
        levels = levels.item(
            MenuItem::new(format_zoom_level(value))
                .radio((current - value).abs() < f64::EPSILON)
                .on_select(move |_window, cx| {
                    if let Some(editor) = editor.upgrade() {
                        editor.update(cx, |this, cx| {
                            this.set_zoom_segment_level(id.clone(), value, cx)
                        });
                    }
                }),
        );
    }

    MenuBuilder::new()
        .item(
            MenuItem::new("Zoom Level")
                .icon("zoom-in")
                .submenu(levels.build()),
        )
        .separator()
        .item({
            let editor = editor.clone();
            let id = clip.id.clone();
            MenuItem::new("Apply zoom to All")
                .icon("copy")
                .disabled(siblings <= 1)
                .on_select(move |_window, cx| {
                    if let Some(editor) = editor.upgrade() {
                        editor.update(cx, |this, cx| this.apply_zoom_level_to_all(id.clone(), cx));
                    }
                })
        })
        .separator()
        .item(delete(TrackKind::Zoom, &clip.id, false, editor.clone()))
        .item(delete_others(TrackKind::Zoom, &clip.id, siblings, editor))
        .build()
}

fn music_menu(music: Option<&MusicLane>, editor: WeakEntity<VideoEditorWindow>) -> Vec<MenuEntry> {
    let Some(lane) = music else {
        return Vec::new();
    };

    let group = lane.group_id.clone();
    let mut builder = MenuBuilder::new().item(speed_submenu(
        lane.speed,
        editor.clone(),
        move |speed, this, cx| {
            this.set_music_group_speed(group.clone(), speed, cx);
        },
    ));
    if !lane.removable {
        return builder.build();
    }

    let group = lane.group_id.clone();
    builder =
        builder
            .separator()
            .item(MenuItem::new("Remove").icon("trash-2").danger().on_select(
                move |_window, cx| {
                    if let Some(editor) = editor.upgrade() {
                        editor.update(cx, |this, cx| this.remove_music_group(group.clone(), cx));
                    }
                },
            ));
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(zoom_level: Option<f64>) -> Clip {
        Clip {
            zoom_level,
            ..Clip::new("a".to_string(), false, 0.0, 2.0)
        }
    }

    fn video_lane(playhead: f64, audio_muted: bool, has_cuts_or_trims: bool) -> VideoLane {
        VideoLane {
            playhead,
            audio_muted,
            has_cuts_or_trims,
        }
    }

    fn lane(removable: bool) -> MusicLane {
        MusicLane {
            group_id: "g".into(),
            speed: 1.0,
            removable,
        }
    }

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => item.label.to_string(),
                MenuEntry::Separator => "-".to_string(),
            })
            .collect()
    }

    fn is_disabled(entries: &[MenuEntry], label: &str) -> bool {
        entries
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Item(item) if item.label.as_ref() == label => Some(item.disabled),
                _ => None,
            })
            .expect("menu item exists")
    }

    #[test]
    fn a_video_clip_has_a_complete_context_menu() {
        assert!(has_menu(TrackKind::Video));
        let mut c = clip(None);
        c.speed = Some(1.5);
        let entries = clip_menu(
            TrackKind::Video,
            &c,
            Some(&video_lane(1.0, false, true)),
            None,
            2,
            WeakEntity::new_invalid(),
        );
        assert_eq!(
            labels(&entries),
            vec![
                "Split at Playhead",
                "Speed",
                "Reset Speed",
                "Reset Cuts",
                "Mute Audio",
                "-",
                "Delete",
                "Delete Others",
            ]
        );
        assert!(!is_disabled(&entries, "Split at Playhead"));
        assert!(!is_disabled(&entries, "Reset Speed"));
        assert!(!is_disabled(&entries, "Reset Cuts"));
        assert!(!is_disabled(&entries, "Delete"));
        assert!(!is_disabled(&entries, "Delete Others"));

        let single_at_start = clip_menu(
            TrackKind::Video,
            &clip(None),
            Some(&video_lane(0.0, true, false)),
            None,
            1,
            WeakEntity::new_invalid(),
        );
        assert!(labels(&single_at_start).contains(&"Unmute Audio".to_string()));
        assert!(is_disabled(&single_at_start, "Split at Playhead"));
        assert!(is_disabled(&single_at_start, "Reset Speed"));
        assert!(is_disabled(&single_at_start, "Reset Cuts"));
        assert!(is_disabled(&single_at_start, "Delete"));
        assert!(is_disabled(&single_at_start, "Delete Others"));
    }

    #[test]
    fn a_camera_or_drawing_clip_offers_delete_only() {
        for kind in [TrackKind::Camera, TrackKind::Drawing] {
            let entries = clip_menu(kind, &clip(None), None, None, 3, WeakEntity::new_invalid());
            assert_eq!(labels(&entries), vec!["Delete"]);
        }
    }

    #[test]
    fn a_zoom_clip_offers_the_level_submenu_and_the_delete_pair() {
        let entries = clip_menu(
            TrackKind::Zoom,
            &clip(Some(1.5)),
            None,
            None,
            1,
            WeakEntity::new_invalid(),
        );
        assert_eq!(
            labels(&entries),
            vec![
                "Zoom Level",
                "-",
                "Apply zoom to All",
                "-",
                "Delete",
                "Delete Others"
            ]
        );
    }

    #[test]
    fn a_music_clip_offers_speed_and_only_removes_an_imported_group() {
        let built_in = clip_menu(
            TrackKind::Music,
            &clip(None),
            None,
            Some(&lane(false)),
            1,
            WeakEntity::new_invalid(),
        );
        assert_eq!(labels(&built_in), vec!["Speed"]);

        let imported = clip_menu(
            TrackKind::Music,
            &clip(None),
            None,
            Some(&lane(true)),
            1,
            WeakEntity::new_invalid(),
        );
        assert_eq!(labels(&imported), vec!["Speed", "-", "Remove"]);
    }
}
