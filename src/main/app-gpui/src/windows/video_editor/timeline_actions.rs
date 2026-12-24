use super::*;

impl VideoEditorWindow {
    pub(super) fn adopt_source_duration(&mut self, duration: f64, cx: &mut Context<Self>) {
        let saved_duration_was_missing = self.state.source_duration.is_none();
        let has_saved_state = self
            .path
            .as_deref()
            .is_some_and(|path| crate::video::project::editor_state_path(path).is_file());
        let Some(changes) = model::normalize_loaded_state(
            self.path.as_deref(),
            &mut self.state,
            duration,
            !self.camera_segments_initialized,
        ) else {
            return;
        };
        self.camera_segments_initialized = true;
        let include_embedded = self
            .has_system_audio
            .unwrap_or(!cfg!(any(target_os = "macos", target_os = "linux")));
        let tracks_changed = (changes.source_duration_changed
            || self.has_system_audio == Some(true))
            && self.path.as_deref().is_some_and(|project| {
                materialize_builtin_audio_tracks(&mut self.state, project, include_embedded)
            });
        if !changes.source_duration_changed
            && !changes.segments_changed
            && !changes.camera_segments_changed
            && !tracks_changed
        {
            return;
        }
        if tracks_changed
            && (!has_saved_state || (saved_duration_was_missing && !changes.segments_changed))
        {
            self.persist(cx);
        }
        self.sync_preview_state(cx);
        self.request_audio_sync(cx);
        cx.notify();
    }

    pub(super) fn total_duration(&self) -> f64 {
        Self::state_duration(&self.state)
    }

    pub(super) fn state_duration(state: &VideoEditorState) -> f64 {
        first_frame_duration(state)
            + model::total_duration(&state.segments, state.source_duration.unwrap_or(0.0))
    }

    pub fn toggle_cut_tool(&mut self, cx: &mut Context<Self>) {
        self.is_cut_tool_active = !self.is_cut_tool_active;
        self.selected_clip = None;
        cx.notify();
    }

    #[cfg(all(feature = "parity", any(windows, target_os = "macos")))]
    pub(crate) fn parity_cut_tool_active(&self) -> bool {
        self.is_cut_tool_active
    }

    pub fn set_scrub_audio(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.state.ui.scrub_audio_enabled = enabled;
        if !enabled {
            self.scrub_audio_generation += 1;
            self.preview_audio.stop_scrub();
        }
        self.persist(cx);
        cx.notify();
    }

    pub fn select_clip(&mut self, id: SharedString, cx: &mut Context<Self>) {
        self.selected_clip = if self.selected_clip.as_ref() == Some(&id) {
            None
        } else {
            Some(id)
        };
        self.sync_drawing_text_field(cx);
        cx.notify();
    }

    pub fn ensure_clip_selected(&mut self, id: SharedString, cx: &mut Context<Self>) {
        if self.selected_clip.as_ref() == Some(&id) {
            return;
        }
        self.selected_clip = Some(id);
        self.sync_drawing_text_field(cx);
        cx.notify();
    }

    pub(super) fn selected_segment_index(&self) -> Option<usize> {
        let id = self.selected_clip.as_ref()?;
        self.state
            .segments
            .iter()
            .position(|segment| segment.id.as_str() == id.as_ref())
    }

    pub(super) fn selected_clip_kind(&self) -> Option<TrackKind> {
        let id: &str = self.selected_clip.as_ref()?.as_ref();
        if self.state.segments.iter().any(|segment| segment.id == id) {
            return Some(TrackKind::Video);
        }
        if self
            .state
            .zoom_segments
            .iter()
            .any(|segment| segment.id == id)
        {
            return Some(TrackKind::Zoom);
        }
        if self
            .state
            .camera_segments
            .iter()
            .any(|segment| segment.id == id)
        {
            return Some(TrackKind::Camera);
        }
        if self
            .state
            .drawing_segments
            .iter()
            .any(|segment| segment.id == id)
        {
            return Some(TrackKind::Drawing);
        }
        self.state
            .music_tracks
            .iter()
            .any(|segment| segment.id == id)
            .then_some(TrackKind::Music)
    }

    pub(super) fn delete_selection(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.selected_clip_kind() else {
            return;
        };
        let Some(id) = self.selected_clip.clone() else {
            return;
        };
        self.delete_clip(kind, id, cx);
    }

    pub(super) fn reorder_selected_segment(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(index) = self.selected_segment_index() else {
            return;
        };
        self.move_segment(index, index as isize + delta, cx);
    }

    pub(super) fn move_segment(&mut self, index: usize, next: isize, cx: &mut Context<Self>) {
        if next < 0 || next >= self.state.segments.len() as isize || next == index as isize {
            return;
        }
        self.commit(cx, move |state| {
            let segment = state.segments.remove(index);
            state.segments.insert(next as usize, segment);
        });
    }

    pub fn delete_selected_segment(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected_segment_index() else {
            return;
        };
        if self.state.segments.len() <= 1 {
            return;
        }
        self.selected_clip = None;
        self.commit(cx, move |state| {
            state.segments.remove(index);
        });
    }

    pub fn set_selected_segment_speed(&mut self, speed: f64, cx: &mut Context<Self>) {
        let Some(index) = self.selected_segment_index() else {
            return;
        };
        let id = SharedString::from(self.state.segments[index].id.clone());
        self.set_video_segment_speed(id, speed, cx);
    }

    pub fn set_video_segment_speed(
        &mut self,
        id: SharedString,
        speed: f64,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .state
            .segments
            .iter()
            .position(|segment| segment.id == id.as_ref())
        else {
            return;
        };
        let total_duration = self.total_duration();
        self.commit(cx, move |state| {
            edit::set_video_speed(state, index, speed, total_duration);
        });
    }

    pub fn split_video_segment_at_playhead(&mut self, id: SharedString, cx: &mut Context<Self>) {
        let can_split = timeline::tracks::video_clips(&self.state.segments, None)
            .into_iter()
            .find(|clip| clip.id == id)
            .is_some_and(|clip| timeline::menu::can_split_video_clip(&clip, self.playhead));
        if !can_split {
            return;
        }
        self.cut_at(self.playhead, Some(TrackKind::Video), cx);
    }

    pub fn reset_video_cuts(&mut self, cx: &mut Context<Self>) {
        let duration = self
            .state
            .source_duration
            .filter(|duration| *duration > 0.0)
            .or_else(|| {
                self.state
                    .segments
                    .iter()
                    .map(|segment| segment.trim_max_end)
                    .reduce(f64::max)
            })
            .unwrap_or_default();
        if duration <= 0.0 {
            return;
        }
        if self.selected_clip_kind() == Some(TrackKind::Video) {
            self.selected_clip = None;
        }
        self.commit(cx, move |state| {
            state.segments = vec![model::Segment::spanning(duration)];
            edit::bound_overlay_ranges(state, duration);
        });
    }

    pub(super) fn is_video_audio_muted(&self) -> bool {
        let program_tracks: Vec<&model::MusicTrack> = self
            .available_music_tracks()
            .filter(|track| track.source != crate::video::audio_tracks::MUSIC_SOURCE)
            .collect();
        if !program_tracks.is_empty() {
            return program_tracks.iter().all(|track| !track.enabled);
        }
        !self.state.audio_style.system_audio_enabled && !self.state.audio_style.mic_audio_enabled
    }

    pub(super) fn has_video_cuts_or_trims(&self) -> bool {
        if self.state.segments.len() > 1 {
            return true;
        }
        self.state.segments.first().is_some_and(|segment| {
            segment.original_start > segment.trim_min_start + 0.01
                || segment.original_end + 0.01 < segment.trim_max_end
                || self.state.source_duration.is_some_and(|duration| {
                    segment.original_start > 0.01 || segment.original_end + 0.01 < duration
                })
        })
    }

    pub fn toggle_video_audio_mute(&mut self, cx: &mut Context<Self>) {
        let target_enabled = self.is_video_audio_muted();
        self.commit(cx, move |state| {
            state.audio_style.system_audio_enabled = target_enabled;
            state.audio_style.mic_audio_enabled = target_enabled;
            for track in state
                .music_tracks
                .iter_mut()
                .filter(|track| track.source != crate::video::audio_tracks::MUSIC_SOURCE)
            {
                track.enabled = target_enabled;
            }
        });
    }

    pub(super) fn video_time_at(&self, timeline_time: f64) -> f64 {
        let segments = timeline_segments::to_video_segments(&self.state.segments);
        timeline_segments::map_timeline_to_video_time(timeline_time, &segments)
            .or_else(|| segments.last().map(|segment| segment.end_time))
            .unwrap_or(timeline_time)
    }

    pub fn cut_at(&mut self, time: f64, only: Option<TrackKind>, cx: &mut Context<Self>) {
        let video_time = self.video_time_at(time);
        self.commit(cx, |state| {
            match only {
                None => {
                    edit::split_all(state, time, video_time);
                }
                Some(TrackKind::Video) => {
                    edit::split_video(&mut state.segments, video_time);
                }
                Some(TrackKind::Zoom) => {
                    edit::split_ranges(&mut state.zoom_segments, time);
                }
                Some(TrackKind::Camera) => {
                    edit::split_ranges(&mut state.camera_segments, time);
                }
                Some(TrackKind::Drawing) => {
                    edit::split_ranges(&mut state.drawing_segments, time);
                }
                Some(TrackKind::Music) => {
                    edit::split_music(&mut state.music_tracks, time);
                }
            };
        });
        self.set_playhead(time, cx);
    }

    pub fn delete_clip(&mut self, kind: TrackKind, id: SharedString, cx: &mut Context<Self>) {
        if self.selected_clip.as_ref() == Some(&id) {
            self.selected_clip = None;
        }
        self.commit(cx, move |state| {
            match kind {
                TrackKind::Video => {
                    if state.segments.len() > 1 {
                        state.segments.retain(|segment| segment.id != id.as_ref());
                    }
                }
                TrackKind::Zoom => {
                    edit::remove_range(&mut state.zoom_segments, &id);
                }
                TrackKind::Camera => {
                    edit::remove_range(&mut state.camera_segments, &id);
                }
                TrackKind::Drawing => {
                    edit::remove_range(&mut state.drawing_segments, &id);
                }
                TrackKind::Music => {
                    edit::remove_range(&mut state.music_tracks, &id);
                }
            };
        });
    }

    pub fn delete_other_clips(
        &mut self,
        kind: TrackKind,
        id: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.selected_clip = Some(id.clone());
        self.commit(cx, move |state| match kind {
            TrackKind::Video => state.segments.retain(|segment| segment.id == id.as_ref()),
            TrackKind::Zoom => state
                .zoom_segments
                .retain(|segment| segment.id == id.as_ref()),
            TrackKind::Camera => state
                .camera_segments
                .retain(|segment| segment.id == id.as_ref()),
            TrackKind::Drawing => state
                .drawing_segments
                .retain(|segment| segment.id == id.as_ref()),
            TrackKind::Music => state.music_tracks.retain(|track| track.id == id.as_ref()),
        });
    }

    pub fn selected_zoom_segment(&self) -> Option<&model::ZoomSegment> {
        let id = self.selected_clip.as_ref()?;
        self.state
            .zoom_segments
            .iter()
            .find(|segment| segment.id.as_str() == id.as_ref())
    }

    pub fn update_selected_zoom(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut model::ZoomSegment),
    ) {
        let Some(id) = self.selected_clip.clone() else {
            return;
        };
        self.commit(cx, move |state| {
            if let Some(segment) = state
                .zoom_segments
                .iter_mut()
                .find(|segment| segment.id.as_str() == id.as_ref())
            {
                mutate(segment);
            }
        });
    }

    pub fn set_zoom_target_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        let needs_focus = self
            .selected_zoom_segment()
            .is_some_and(|segment| segment.focus_point.is_none());
        self.update_selected_zoom(cx, move |segment| {
            if mode == "manual" && needs_focus {
                segment.focus_point = Some(model::FocusPoint { x: 0.5, y: 0.5 });
            }
            segment.target_mode = Some(mode);
        });
    }

    pub fn set_zoom_focus_point(&mut self, x: f64, y: f64, cx: &mut Context<Self>) {
        self.update_selected_zoom(cx, move |segment| {
            segment.focus_point = Some(model::FocusPoint {
                x: x.clamp(0.0, 1.0),
                y: y.clamp(0.0, 1.0),
            });
        });
    }

    pub fn set_zoom_segment_level(&mut self, id: SharedString, level: f64, cx: &mut Context<Self>) {
        self.commit(cx, move |state| {
            if let Some(segment) = state
                .zoom_segments
                .iter_mut()
                .find(|segment| segment.id == id.as_ref())
            {
                segment.zoom_level = level;
            }
        });
    }

    pub fn apply_zoom_level_to_all(&mut self, id: SharedString, cx: &mut Context<Self>) {
        let Some(level) = self
            .state
            .zoom_segments
            .iter()
            .find(|segment| segment.id == id.as_ref())
            .map(|segment| segment.zoom_level)
        else {
            return;
        };
        self.commit(cx, move |state| {
            for segment in &mut state.zoom_segments {
                segment.zoom_level = level;
            }
        });
    }

    pub fn generate_auto_zoom(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let Some(cursor_data) = crate::video::sidecars::load_cursor(&path) else {
            crate::windows::toast::Toast::show(
                cx,
                "No cursor data",
                "This recording has no pointer track to zoom from.",
            );
            return;
        };
        let stamp = chrono::Utc::now().timestamp_millis();
        let generated = crate::video::auto_zoom::generate(&cursor_data, stamp);
        if generated.is_empty() {
            crate::windows::toast::Toast::show(
                cx,
                "Nothing to zoom",
                "No activity in this recording was worth a zoom.",
            );
            return;
        }
        self.commit(cx, move |state| {
            state.zoom_segments = crate::video::auto_zoom::merge(&state.zoom_segments, &generated);
        });
    }

    pub fn add_clip(&mut self, kind: TrackKind, start: f64, end: f64, cx: &mut Context<Self>) {
        let total = self.total_duration();
        if !total.is_finite() || total <= 0.0 || !start.is_finite() || !end.is_finite() {
            return;
        }
        let start = start.clamp(0.0, total);
        let end = end.clamp(0.0, total);
        if end - start < edit::MIN_SPLIT_DURATION {
            return;
        }
        let available = match kind {
            TrackKind::Zoom => edit::range_available(&self.state.zoom_segments, start, end, None),
            TrackKind::Camera => {
                edit::range_available(&self.state.camera_segments, start, end, None)
            }
            TrackKind::Drawing | TrackKind::Video | TrackKind::Music => true,
        };
        if !available {
            return;
        }
        let id = self.next_timeline_id(kind.id());
        let composition = self.composition_size.unwrap_or_default();
        self.selected_clip = Some(SharedString::from(id.clone()));
        self.commit(cx, move |state| match kind {
            TrackKind::Zoom => state.zoom_segments.push(model::ZoomSegment {
                id,
                start_time: start,
                end_time: end,
                zoom_level: 1.5,
                ..model::ZoomSegment::default()
            }),
            TrackKind::Camera => state.camera_segments.push(model::CameraSegment {
                id,
                start_time: start,
                end_time: end,
            }),
            TrackKind::Drawing => state.drawing_segments.push(model::DrawingSegment {
                id,
                start_time: start,
                end_time: end,
                canvas_width: composition.0,
                canvas_height: composition.1,
                annotations: Vec::new(),
            }),
            TrackKind::Video | TrackKind::Music => {}
        });
    }

    pub fn add_music_track(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.path.clone() else {
            return;
        };
        let timeline_start = self.playhead;
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("Add Music")
            .add_filter("Audio Files", &crate::video::music::SUPPORTED_EXTENSIONS)
            .set_parent(window);
        self.choose_file(dialog, cx, move |_this, source, cx| {
            cx.spawn(async move |entity, cx| {
                let background_project = project.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        crate::video::music::add(&background_project, &source, timeline_start)
                    })
                    .await;
                let _ = entity.update(cx, |this, cx| {
                    match result {
                        Ok(track) => {
                            this.accept_music_track(&project, track, cx);
                        }
                        Err(error) => {
                            crate::windows::toast::Toast::show(cx, "Could not add music", &error);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        });
    }

    pub(super) fn accept_music_track(
        &mut self,
        project: &std::path::Path,
        mut track: model::MusicTrack,
        cx: &mut Context<Self>,
    ) {
        let base = track.id.clone();
        let mut id = base.clone();
        let mut suffix = 1;
        while self
            .state
            .music_tracks
            .iter()
            .any(|existing| existing.id == id || model::group_key(existing) == id)
        {
            id = format!("{base}-{suffix}");
            suffix += 1;
        }
        track.id = id.clone();
        track.group_id = id;
        if let Some(folder) = crate::video::project::music_folder(project) {
            self.preview_audio
                .invalidate(&folder.join(&track.file_name));
        }
        self.selected_clip = Some(SharedString::from(track.id.clone()));
        self.commit(cx, move |state| state.music_tracks.push(track));
    }

    pub fn remove_music_track(&mut self, id: SharedString, cx: &mut Context<Self>) {
        if self.path.is_none()
            || !self
                .state
                .music_tracks
                .iter()
                .any(|track| track.id.as_str() == id.as_ref())
        {
            return;
        }

        self.commit(cx, {
            let id = id.clone();
            move |state| {
                state
                    .music_tracks
                    .retain(|track| track.id.as_str() != id.as_ref());
            }
        });
    }

    pub fn set_music_volume(&mut self, id: SharedString, volume: f64, cx: &mut Context<Self>) {
        self.commit(cx, move |state| {
            if let Some(track) = state
                .music_tracks
                .iter_mut()
                .find(|track| track.id.as_str() == id.as_ref())
            {
                track.volume = volume.clamp(0.0, 1.0);
            }
        });
    }

    pub fn set_music_speed(&mut self, id: SharedString, speed: f64, cx: &mut Context<Self>) {
        self.commit(cx, move |state| {
            if let Some(track) = state
                .music_tracks
                .iter_mut()
                .find(|track| track.id.as_str() == id.as_ref())
            {
                track.speed = speed.max(0.01);
            }
        });
    }

    pub fn set_music_group_enabled(
        &mut self,
        group: SharedString,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.commit(cx, move |state| {
            for track in state
                .music_tracks
                .iter_mut()
                .filter(|track| model::group_key(track) == group.as_ref())
            {
                track.enabled = enabled;
            }
        });
    }

    pub fn begin_clip_drag(&mut self, drag: ClipDrag, cx: &mut Context<Self>) {
        self.selected_clip = Some(drag.id.clone());
        self.clip_drag = Some(drag);
        self.begin_gesture();
        cx.notify();
    }

    pub fn update_clip_drag(&mut self, time: f64, cx: &mut Context<Self>) {
        let Some(drag) = self.clip_drag.clone() else {
            return;
        };
        let total = self.total_duration();
        let id = drag.id.to_string();
        let time = time - drag.grab_offset;
        if drag.kind == TrackKind::Video {
            if let Some(before) = &self.gesture_snapshot {
                self.state.segments.clone_from(&before.segments);
            }
        }
        let state = &mut self.state;

        macro_rules! apply {
            ($items:expr) => {{
                match drag.mode {
                    DragMode::Move => {
                        edit::move_range($items, &id, time, total);
                    }
                    DragMode::ResizeStart => {
                        let end = $items
                            .iter()
                            .find(|item| edit::TimelineRange::id(*item) == id)
                            .map(edit::TimelineRange::end)
                            .unwrap_or(time);
                        edit::resize_range($items, &id, time, end, total);
                    }
                    DragMode::ResizeEnd => {
                        let start = $items
                            .iter()
                            .find(|item| edit::TimelineRange::id(*item) == id)
                            .map(edit::TimelineRange::start)
                            .unwrap_or(time);
                        edit::resize_range($items, &id, start, time, total);
                    }
                }
            }};
        }

        match drag.kind {
            TrackKind::Zoom => apply!(&mut state.zoom_segments[..]),
            TrackKind::Camera => apply!(&mut state.camera_segments[..]),
            TrackKind::Drawing => apply!(&mut state.drawing_segments[..]),
            TrackKind::Music => apply!(&mut state.music_tracks[..]),
            TrackKind::Video => match drag.mode {
                DragMode::ResizeStart => {
                    edit::trim_video(&mut state.segments, &id, time, true);
                }
                DragMode::ResizeEnd => {
                    edit::trim_video(&mut state.segments, &id, time, false);
                }
                DragMode::Move => {}
            },
        }
        if drag.kind == TrackKind::Video {
            if let Some(before) = &self.gesture_snapshot {
                self.state.zoom_segments.clone_from(&before.zoom_segments);
                self.state
                    .camera_segments
                    .clone_from(&before.camera_segments);
                self.state
                    .drawing_segments
                    .clone_from(&before.drawing_segments);
                let duration = Self::state_duration(&self.state);
                if duration != Self::state_duration(before) {
                    edit::bound_overlay_ranges(&mut self.state, duration);
                }
            }
        }
        self.sync_preview_state(cx);
        cx.notify();
    }

    pub fn begin_reorder(&mut self, id: SharedString, x: f32, cx: &mut Context<Self>) {
        self.reorder_drag = Some(ReorderDrag {
            drop_index: self
                .state
                .segments
                .iter()
                .position(|segment| segment.id.as_str() == id.as_ref())
                .unwrap_or_default(),
            id,
            origin_x: x,
            dragging: false,
        });
        cx.notify();
    }

    pub fn begin_draw(&mut self, kind: TrackKind, time: f64, cx: &mut Context<Self>) {
        self.selected_clip = None;
        self.draw_drag = Some(DrawDrag {
            kind,
            start: time,
            end: time,
        });
        cx.notify();
    }

    pub fn update_timeline_drag(&mut self, time: f64, x: f32, cx: &mut Context<Self>) -> bool {
        if self.clip_drag.is_some() {
            self.update_clip_drag(time, cx);
            return true;
        }
        if let Some(drag) = self.draw_drag.as_mut() {
            drag.end = time;
            cx.notify();
            return true;
        }
        let Some(drag) = self.reorder_drag.as_ref() else {
            return false;
        };
        if !drag.dragging && (x - drag.origin_x).abs() < timeline::reorder::DRAG_THRESHOLD {
            return true;
        }
        let durations: Vec<f64> = self
            .state
            .segments
            .iter()
            .map(model::Segment::timeline_duration)
            .collect();
        let dragged = self
            .state
            .segments
            .iter()
            .position(|segment| segment.id.as_str() == drag.id.as_ref())
            .unwrap_or_default();
        let drop_index = timeline::reorder::drop_index(&durations, dragged, time);
        if let Some(drag) = self.reorder_drag.as_mut() {
            drag.dragging = true;
            drag.drop_index = drop_index;
        }
        cx.notify();
        true
    }

    pub fn end_clip_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.draw_drag.take() {
            let total = self.total_duration();
            if let Some((start, end)) = edit::drawn_range(drag.start, drag.end, total) {
                self.add_clip(drag.kind, start, end, cx);
            }
            cx.notify();
            return;
        }
        if let Some(drag) = self.reorder_drag.take() {
            if drag.dragging {
                let index = self
                    .state
                    .segments
                    .iter()
                    .position(|segment| segment.id.as_str() == drag.id.as_ref());
                if let Some(index) = index {
                    self.move_segment(index, drag.drop_index as isize, cx);
                }
            }
            cx.notify();
            return;
        }
        let Some(drag) = self.clip_drag.take() else {
            return;
        };
        if drag.kind == TrackKind::Video {
            if let Some(index) = self
                .state
                .segments
                .iter()
                .position(|segment| segment.id.as_str() == drag.id.as_ref())
            {
                let start: f64 = self.state.segments[..index]
                    .iter()
                    .map(|segment| segment.timeline_duration())
                    .sum();
                self.set_playhead(start, cx);
            }
        }
        self.end_gesture(cx);
    }

    pub fn is_dragging_clip(&self) -> bool {
        self.clip_drag.is_some() || self.reorder_drag.is_some() || self.draw_drag.is_some()
    }

    pub fn preview_seek(&mut self, time: Option<f64>, cx: &mut Context<Self>) {
        if time.is_some() && (self.is_playing || self.is_scrubbing || self.is_dragging_clip()) {
            return;
        }
        let time = time.map(|time| time.clamp(0.0, self.total_duration()));
        if self.preview_playhead == time {
            return;
        }
        if time.is_none() {
            self.invalidate_preview_frames();
        } else {
            self.supersede_camera_wait();
        }
        self.preview_playhead = time;
        self.request_frame(cx);
        cx.notify();
    }

    pub(super) fn set_timeline_scroll(&self, left: f32) {
        let left = px(-left);
        self.tracks_scroll
            .set_offset(gpui::point(left, self.tracks_scroll.offset().y));
        self.mirror_timeline_scroll();
    }

    pub(super) fn mirror_timeline_scroll(&self) {
        self.ruler_scroll.set_offset(gpui::point(
            self.tracks_scroll.offset().x,
            self.ruler_scroll.offset().y,
        ));
    }

    pub(super) fn timeline_scroll_left(&self) -> f32 {
        -f32::from(self.tracks_scroll.offset().x)
    }

    pub fn zoom_timeline_at(&mut self, delta_y: f32, pointer: f32, cx: &mut Context<Self>) {
        let (next, left) = timeline::wheel_zoom(
            self.pixels_per_second,
            delta_y,
            pointer,
            self.timeline_scroll_left(),
        );
        self.set_timeline_zoom(next, cx);
        self.set_timeline_scroll(left);
    }

    pub fn scroll_timeline_by(&mut self, delta: f32, content_width: f32, cx: &mut Context<Self>) {
        let viewport = f32::from(self.tracks_scroll.bounds().size.width);
        let left = timeline::clamp_scroll_left(
            self.timeline_scroll_left() + delta,
            content_width,
            viewport,
        );
        self.set_timeline_scroll(left);
        cx.notify();
    }

    pub(super) fn autoscroll_timeline(&self) {
        let viewport = f32::from(self.tracks_scroll.bounds().size.width);
        let playhead = self.playhead as f32 * self.pixels_per_second;
        let Some(left) = timeline::autoscroll_left(playhead, self.timeline_scroll_left(), viewport)
        else {
            return;
        };
        self.set_timeline_scroll(left);
    }

    pub fn begin_timeline_resize(&mut self, y: f32, cx: &mut Context<Self>) {
        let displayed_height = f32::from(self.pane_scroll.bounds().size.height);
        let height = if displayed_height > 0.0 {
            displayed_height
        } else {
            self.timeline_height
        };
        self.timeline_resize = Some((y, height));
        cx.notify();
    }

    pub fn update_timeline_resize(&mut self, y: f32, cx: &mut Context<Self>) {
        let Some((origin, height)) = self.timeline_resize else {
            return;
        };
        self.timeline_height = timeline::clamp_pane_height(height + (origin - y));
        cx.notify();
    }

    pub fn end_timeline_resize(&mut self, cx: &mut Context<Self>) {
        if self.timeline_resize.take().is_none() {
            return;
        }
        self.state.ui.timeline_height = Some(self.timeline_height as f64);
        self.persist(cx);
        cx.notify();
    }

    pub fn is_resizing_timeline(&self) -> bool {
        self.timeline_resize.is_some()
    }

    pub fn set_music_group_speed(
        &mut self,
        group: SharedString,
        speed: f64,
        cx: &mut Context<Self>,
    ) {
        self.commit(cx, move |state| {
            for track in state
                .music_tracks
                .iter_mut()
                .filter(|track| track.group_id == group.as_ref())
            {
                track.speed = speed;
            }
        });
    }

    pub fn remove_music_group(&mut self, group: SharedString, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        self.selected_clip = None;
        self.commit(cx, move |state| {
            state
                .music_tracks
                .retain(|track| model::group_key(track) != group.as_ref());
        });
    }

    pub fn step_selected_segment_speed(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(index) = self.selected_segment_index() else {
            return;
        };
        let current = self
            .state
            .segments
            .get(index)
            .and_then(|segment| segment.speed)
            .unwrap_or(1.0);
        self.set_selected_segment_speed(timeline::step_speed(current, delta), cx);
    }

    pub(super) fn display_duration(&self) -> f64 {
        self.total_duration()
            .max(model::music_display_end(&self.state.music_tracks))
    }

    pub fn set_timeline_zoom(&mut self, pixels_per_second: f32, cx: &mut Context<Self>) {
        self.pixels_per_second = timeline::clamp_zoom(pixels_per_second);
        self.state.timeline_zoom = Some(self.pixels_per_second as f64);
        self.persist(cx);
        cx.notify();
    }

    pub fn zoom_timeline_in(&mut self, cx: &mut Context<Self>) {
        let next = self.pixels_per_second * timeline::ZOOM_STEP;
        self.set_timeline_zoom(next, cx);
    }

    pub fn zoom_timeline_out(&mut self, cx: &mut Context<Self>) {
        let next = self.pixels_per_second / timeline::ZOOM_STEP;
        self.set_timeline_zoom(next, cx);
    }

    pub fn fit_timeline_to_view(&mut self, cx: &mut Context<Self>) {
        let width = f32::from(self.tracks_scroll.bounds().size.width);
        let next = timeline::fit_zoom(self.total_duration(), width);
        self.set_timeline_zoom(next, cx);
    }

    pub(super) fn next_timeline_id(&mut self, prefix: &str) -> String {
        loop {
            self.timeline_id_seed = self.timeline_id_seed.wrapping_add(1);
            let id = format!("{prefix}-{}", self.timeline_id_seed);
            let in_use = self.state.segments.iter().any(|segment| segment.id == id)
                || self
                    .state
                    .zoom_segments
                    .iter()
                    .any(|segment| segment.id == id)
                || self
                    .state
                    .camera_segments
                    .iter()
                    .any(|segment| segment.id == id)
                || self.state.music_tracks.iter().any(|track| track.id == id)
                || self.state.drawing_segments.iter().any(|segment| {
                    segment.id == id
                        || segment
                            .annotations
                            .iter()
                            .any(|annotation| annotation.id() == id)
                });
            if !in_use {
                return id;
            }
        }
    }

    pub(super) fn available_music_tracks(&self) -> impl Iterator<Item = &model::MusicTrack> {
        self.state.music_tracks.iter().filter(|track| {
            track.source != crate::video::audio_tracks::SYSTEM_SOURCE
                || self.has_system_audio != Some(false)
        })
    }

    pub(super) fn tracks(&self, has_camera: bool) -> Vec<Track> {
        use timeline::tracks::{range_clips, source_icon, Clip, MusicLane, VideoLane};

        let selected: Option<&str> = self.selected_clip.as_ref().map(|id| id.as_ref());
        let mut tracks = vec![Track::new(
            TrackKind::Video,
            timeline::tracks::video_clips(&self.state.segments, selected),
        )
        .video(VideoLane {
            playhead: self.playhead,
            audio_muted: self.is_video_audio_muted(),
            has_cuts_or_trims: self.has_video_cuts_or_trims(),
        })];

        tracks.push(Track::new(
            TrackKind::Zoom,
            range_clips(
                &self.state.zoom_segments,
                selected,
                |segment| segment.id.clone(),
                |segment| (segment.start_time, segment.end_time),
                |segment, clip: &mut Clip| {
                    clip.label = timeline::format_zoom_level(segment.zoom_level).into();
                    clip.icon = TrackKind::Zoom.icon();
                    clip.gradient = TrackKind::Zoom.gradient();
                    clip.zoom_level = Some(segment.zoom_level);
                },
            ),
        ));

        if has_camera {
            tracks.push(Track::new(
                TrackKind::Camera,
                range_clips(
                    &self.state.camera_segments,
                    selected,
                    |segment| segment.id.clone(),
                    |segment| (segment.start_time, segment.end_time),
                    |_, clip: &mut Clip| {
                        clip.label = "Camera".into();
                        clip.icon = TrackKind::Camera.icon();
                        clip.gradient = TrackKind::Camera.gradient();
                    },
                ),
            ));
        }

        if self.state.drawing_segments.is_empty() {
            tracks.push(Track::new(TrackKind::Drawing, Vec::new()));
        }
        for segment in &self.state.drawing_segments {
            let kind = segment.kind();
            tracks.push(
                Track::new(
                    TrackKind::Drawing,
                    range_clips(
                        std::slice::from_ref(segment),
                        selected,
                        |segment| segment.id.clone(),
                        |segment| (segment.start_time, segment.end_time),
                        |segment, clip: &mut Clip| {
                            clip.label = timeline::tracks::drawing_label(segment.kind()).into();
                            clip.icon = timeline::tracks::drawing_icon(segment.kind());
                            clip.gradient = timeline::tracks::drawing_gradient(segment.kind());
                        },
                    ),
                )
                .lane(&segment.id)
                .icon(timeline::tracks::drawing_icon(kind)),
            );
        }

        for group in
            model::music_groups(self.available_music_tracks().filter(|track| track.enabled))
        {
            let Some(first) = group.first() else {
                continue;
            };
            let clips = range_clips(
                &group,
                selected,
                |track| track.id.clone(),
                |track| (track.start_time, track.end_time),
                |track, clip: &mut Clip| {
                    clip.label = track.name.clone().into();
                    clip.detail = Some(
                        crate::util::format::format_duration(track.end_time - track.start_time)
                            .into(),
                    );
                    clip.icon = source_icon(&track.source);
                    clip.gradient = TrackKind::Music.gradient();
                    if (track.speed - 1.0).abs() > f64::EPSILON {
                        clip.badge = Some(timeline::format_speed(track.speed).into());
                    }
                },
            );
            tracks.push(
                Track::new(TrackKind::Music, clips)
                    .lane(model::group_key(first))
                    .icon(source_icon(&first.source))
                    .music(MusicLane {
                        group_id: model::group_key(first).to_string().into(),
                        speed: first.speed,
                        removable: first.source == crate::video::audio_tracks::MUSIC_SOURCE,
                    }),
            );
        }
        tracks
    }
}
