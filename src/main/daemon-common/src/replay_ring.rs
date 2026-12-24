use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::fmp4_boxes::{
    BoxHeaderStatus, find_next_known_top_level_box, next_child_box, parse_box_header, parse_tfdt,
    read_u24_be, read_u32_be,
};
use crate::fmp4_duration::with_duration;
use crate::fmp4_fragment::{FragmentSamples, Keyframe, SampleDefaults, rescale};

const DEFAULT_FRAGMENT_DURATION_MS: u64 = 2_000;
const RETENTION_HEADROOM_MS: u64 = 2_000;
const ORIGIN_TIMESCALE: u32 = 1_000_000_000;

static NEXT_RING_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayRingConfig {
    pub max_duration_ms: u64,
    pub max_ram_bytes: usize,
    pub spill_dir: Option<PathBuf>,
}

impl Default for ReplayRingConfig {
    fn default() -> Self {
        Self {
            max_duration_ms: 30_000,
            max_ram_bytes: 1024 * 1024 * 1024,
            spill_dir: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplayRingStats {
    pub buffered_ms: u64,
    pub ram_bytes: u64,
    pub disk_bytes: u64,
    pub fragment_count: usize,
    pub has_init: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SavedReplayFile {
    pub duration_ms: u64,
    pub bytes_written: u64,
    pub fragment_count: usize,
}

#[derive(Debug)]
struct SpillDirGuard {
    path: PathBuf,
}

impl Drop for SpillDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.path);
    }
}

#[derive(Debug)]
struct SpilledFile {
    path: PathBuf,
    len: usize,
    _dir: Option<Arc<SpillDirGuard>>,
}

impl Drop for SpilledFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Clone, Debug)]
enum FragmentStorage {
    Ram(Arc<Vec<u8>>),
    Spilled(Arc<SpilledFile>),
}

impl FragmentStorage {
    fn byte_len(&self) -> usize {
        match self {
            Self::Ram(bytes) => bytes.len(),
            Self::Spilled(file) => file.len,
        }
    }

    fn read_bytes(&self) -> Result<Vec<u8>, String> {
        match self {
            Self::Ram(bytes) => Ok(bytes.as_ref().clone()),
            Self::Spilled(file) => std::fs::read(&file.path).map_err(|error| {
                format!(
                    "failed to read spilled replay fragment {}: {error}",
                    file.path.display()
                )
            }),
        }
    }
}

#[derive(Clone, Debug)]
struct ReplayFragment {
    seq: u64,
    storage: FragmentStorage,
    duration_ms: u64,
    track_tfdts: HashMap<u32, u64>,
    keyframe: Option<Keyframe>,
}

#[derive(Clone, Debug, Default)]
struct TrackMetadata {
    timescales: HashMap<u32, u32>,
    sample_defaults: HashMap<u32, SampleDefaults>,
    video_track: Option<u32>,
}

impl TrackMetadata {
    fn shared_origin(&self, first_tfdts: &HashMap<u32, u64>) -> HashMap<u32, u64> {
        if self.video_track.is_none() {
            return first_tfdts.clone();
        }
        let origin = first_tfdts
            .iter()
            .filter_map(|(track_id, &ticks)| {
                let &timescale = self.timescales.get(track_id)?;
                Some((ticks, timescale))
            })
            .min_by_key(|&(ticks, timescale)| rescale(ticks, timescale, ORIGIN_TIMESCALE));
        let Some((ticks, origin_scale)) = origin else {
            return first_tfdts.clone();
        };
        self.timescales
            .iter()
            .map(|(&track_id, &timescale)| (track_id, rescale(ticks, origin_scale, timescale)))
            .collect()
    }
}

#[derive(Clone, Debug)]
struct SnapshotFragment {
    storage: FragmentStorage,
    track_tfdts: HashMap<u32, u64>,
}

type TrimmedFragment = (Vec<u8>, HashMap<u32, u64>);

#[derive(Clone, Debug)]
pub struct ReplaySaveSnapshot {
    init_segment: Arc<Vec<u8>>,
    metadata: TrackMetadata,
    leading_keyframe: Keyframe,
    fragments: Vec<SnapshotFragment>,
    total_duration_ms: u64,
}

impl ReplaySaveSnapshot {
    pub fn duration_ms(&self) -> u64 {
        self.total_duration_ms
    }

    pub fn fragment_count(&self) -> usize {
        self.fragments.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fragments.is_empty()
    }

    pub fn write_to_path(&self, output_path: &Path) -> Result<SavedReplayFile, String> {
        if self.fragments.is_empty() {
            return Err("replay snapshot contains no fragments".into());
        }
        let file_name = output_path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| "output path must include a file name".to_string())?;
        let parent = output_path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("failed to create replay output directory: {error}"))?;

        let temp_id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let temp_path = parent.join(format!(
            ".{file_name}.poratake-tmp-{}-{temp_id}",
            std::process::id()
        ));

        let result = self.write_temp_and_rename(&temp_path, output_path);
        if result.is_err() {
            let _ = std::fs::remove_file(&temp_path);
        }
        result
    }

    fn trimmed_leading_fragment(&self) -> Result<Option<TrimmedFragment>, String> {
        let Some(video_track) = self.metadata.video_track else {
            return Ok(None);
        };
        if self.leading_keyframe.index == 0 {
            return Ok(None);
        }
        let source = self.fragments[0].storage.read_bytes()?;
        let mut samples = FragmentSamples::parse(&source, 0, &self.metadata.sample_defaults)
            .ok_or_else(|| "failed to parse the first replay fragment".to_string())?;
        samples.drop_before_sample(
            video_track,
            self.leading_keyframe.index,
            &self.metadata.timescales,
        );
        let bytes = samples.serialize(&source);
        let tfdts = parse_fragment_moof(&bytes, &self.metadata).track_tfdts;
        Ok(Some((bytes, tfdts)))
    }

    fn write_temp_and_rename(
        &self,
        temp_path: &Path,
        output_path: &Path,
    ) -> Result<SavedReplayFile, String> {
        let file = File::create(temp_path)
            .map_err(|error| format!("failed to create temporary replay file: {error}"))?;
        let mut writer = BufWriter::new(file);
        let init_segment = with_duration(&self.init_segment, self.total_duration_ms);
        writer
            .write_all(&init_segment)
            .map_err(|error| format!("failed to write replay init segment: {error}"))?;
        let mut bytes_written = init_segment.len() as u64;

        let mut leading = self.trimmed_leading_fragment()?;
        let mut base_tfdt = self.metadata.shared_origin(
            leading
                .as_ref()
                .map_or(&self.fragments[0].track_tfdts, |(_, tfdts)| tfdts),
        );
        let mut moof_scratch = Vec::new();
        let write_patched = |writer: &mut BufWriter<File>,
                             bytes_written: &mut u64,
                             raw: &mut [u8],
                             seq: u32,
                             tfdt: &mut HashMap<u32, u64>|
         -> Result<(), String> {
            patch_fragment_moof(raw, seq, tfdt);
            writer
                .write_all(raw)
                .map_err(|error| format!("failed to write replay fragment: {error}"))?;
            *bytes_written = bytes_written.saturating_add(raw.len() as u64);
            Ok(())
        };
        for (index, fragment) in self.fragments.iter().enumerate() {
            let sequence_number = u32::try_from(index + 1)
                .map_err(|_| "replay fragment count exceeded u32::MAX".to_string())?;
            if let Some((mut raw, _)) = leading.take() {
                write_patched(
                    &mut writer,
                    &mut bytes_written,
                    &mut raw,
                    sequence_number,
                    &mut base_tfdt,
                )?;
                continue;
            }
            match &fragment.storage {
                FragmentStorage::Ram(bytes) => {
                    let Some((moof, moof_end)) = next_child_box(bytes, 0) else {
                        let mut raw = bytes.as_ref().clone();
                        write_patched(
                            &mut writer,
                            &mut bytes_written,
                            &mut raw,
                            sequence_number,
                            &mut base_tfdt,
                        )?;
                        continue;
                    };
                    if moof.box_type != *b"moof" {
                        writer
                            .write_all(bytes)
                            .map_err(|error| format!("failed to write replay fragment: {error}"))?;
                        bytes_written = bytes_written.saturating_add(bytes.len() as u64);
                        continue;
                    }
                    moof_scratch.clear();
                    moof_scratch.extend_from_slice(&bytes[..moof_end]);
                    patch_fragment_moof(&mut moof_scratch, sequence_number, &mut base_tfdt);
                    writer
                        .write_all(&moof_scratch)
                        .map_err(|error| format!("failed to write replay fragment: {error}"))?;
                    writer
                        .write_all(&bytes[moof_end..])
                        .map_err(|error| format!("failed to write replay fragment: {error}"))?;
                    bytes_written = bytes_written.saturating_add(bytes.len() as u64);
                }
                FragmentStorage::Spilled(spilled) => {
                    let mut raw = std::fs::read(&spilled.path).map_err(|error| {
                        format!(
                            "failed to read spilled replay fragment {}: {error}",
                            spilled.path.display()
                        )
                    })?;
                    write_patched(
                        &mut writer,
                        &mut bytes_written,
                        &mut raw,
                        sequence_number,
                        &mut base_tfdt,
                    )?;
                }
            }
        }

        writer
            .flush()
            .map_err(|error| format!("failed to flush replay file: {error}"))?;
        drop(writer);

        std::fs::rename(temp_path, output_path)
            .map_err(|error| format!("failed to finalize replay file: {error}"))?;

        Ok(SavedReplayFile {
            duration_ms: self.total_duration_ms,
            bytes_written,
            fragment_count: self.fragments.len(),
        })
    }
}

pub struct Fmp4ReplayRing {
    ring_id: u64,
    next_seq: u64,
    config: ReplayRingConfig,
    init_segment: Option<Arc<Vec<u8>>>,
    metadata: TrackMetadata,
    pending: Vec<u8>,
    pending_offset: usize,
    pending_ftyp: Option<Vec<u8>>,
    pending_moof: Option<(u64, Vec<u8>)>,
    stream_position: u64,
    track_clocks: HashMap<u32, u64>,
    fragments: VecDeque<ReplayFragment>,
    buffered_ms: u64,
    ram_bytes: u64,
    disk_bytes: u64,
    spill_dir_guard: Option<Arc<SpillDirGuard>>,
}

impl Fmp4ReplayRing {
    pub fn new(config: ReplayRingConfig) -> Self {
        Self {
            ring_id: NEXT_RING_ID.fetch_add(1, Ordering::Relaxed),
            next_seq: 1,
            config,
            init_segment: None,
            metadata: TrackMetadata::default(),
            pending: Vec::new(),
            pending_offset: 0,
            pending_ftyp: None,
            pending_moof: None,
            stream_position: 0,
            track_clocks: HashMap::new(),
            fragments: VecDeque::new(),
            buffered_ms: 0,
            ram_bytes: 0,
            disk_bytes: 0,
            spill_dir_guard: None,
        }
    }

    pub fn config(&self) -> &ReplayRingConfig {
        &self.config
    }

    pub fn stats(&self) -> ReplayRingStats {
        ReplayRingStats {
            buffered_ms: self.buffered_ms,
            ram_bytes: self.ram_bytes,
            disk_bytes: self.disk_bytes,
            fragment_count: self.fragments.len(),
            has_init: self.init_segment.is_some(),
        }
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.pending_offset = 0;
        self.pending_ftyp = None;
        self.pending_moof = None;
        self.stream_position = 0;
        self.track_clocks.clear();
        self.fragments.clear();
        self.buffered_ms = 0;
        self.ram_bytes = 0;
        self.disk_bytes = 0;
    }

    pub fn set_init_segment(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let mut metadata = TrackMetadata::default();
        let mut offset = 0_usize;
        while let Some((span, next_offset)) = next_child_box(&bytes, offset) {
            if span.box_type == *b"moov" {
                parse_moov_metadata(&bytes[offset + span.header_len..next_offset], &mut metadata);
            }
            offset = next_offset;
        }
        self.metadata = metadata;
        self.init_segment = Some(Arc::new(bytes));
        self.pending_ftyp = None;
    }

    pub fn push_bytes(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.pending.extend_from_slice(data);
        loop {
            let unread = &self.pending[self.pending_offset..];
            match parse_box_header(unread) {
                BoxHeaderStatus::Incomplete => break,
                BoxHeaderStatus::Valid(span) => {
                    if unread.len() < span.total_len {
                        break;
                    }
                    let start = self.pending_offset;
                    let end = start + span.total_len;
                    let box_bytes = if end == self.pending.len() && start == 0 {
                        std::mem::take(&mut self.pending)
                    } else {
                        let bytes = self.pending[start..end].to_vec();
                        if end == self.pending.len() {
                            self.pending.clear();
                            self.pending_offset = 0;
                        } else {
                            self.pending_offset = end;
                        }
                        bytes
                    };
                    let position = self.stream_position;
                    self.stream_position += span.total_len as u64;
                    self.handle_top_level_box(span.box_type, position, box_bytes);
                }
                BoxHeaderStatus::Invalid => {
                    if let Some(pos) = find_next_known_top_level_box(unread, 1) {
                        self.pending_offset += pos;
                        self.stream_position += pos as u64;
                        continue;
                    }
                    let drop_len = unread.len().saturating_sub(7);
                    self.pending_offset += drop_len;
                    self.stream_position += drop_len as u64;
                    break;
                }
            }
        }
        if self.pending_offset > 0
            && (self.pending_offset == self.pending.len() || self.pending_offset >= 64 * 1024)
        {
            self.pending.drain(..self.pending_offset);
            self.pending_offset = 0;
        }
    }

    pub fn push_fragment_bytes(&mut self, bytes: Vec<u8>, duration_ms_hint: Option<u64>) {
        if bytes.is_empty() {
            return;
        }
        let mut local_moof: Option<Vec<u8>> = None;
        let mut offset = 0_usize;
        while let Some((span, next_offset)) = next_child_box(&bytes, offset) {
            match &span.box_type {
                b"moof" => {
                    local_moof = Some(bytes[offset..next_offset].to_vec());
                }
                b"mdat" => {
                    if let Some(mut moof) = local_moof.take() {
                        moof.extend_from_slice(&bytes[offset..next_offset]);
                        self.append_fragment(moof, 0, duration_ms_hint);
                    }
                }
                _ => {}
            }
            offset = next_offset;
        }
    }

    pub fn reconfigure(&mut self, config: ReplayRingConfig) {
        let spill_dir_changed = self.config.spill_dir != config.spill_dir;
        self.config = config;
        if spill_dir_changed {
            if self.config.spill_dir.is_none() {
                self.drop_spilled_fragments();
            }
            self.spill_dir_guard = None;
        }
        self.enforce_limits();
    }

    pub fn snapshot_for_save(
        &self,
        duration_override_ms: Option<u64>,
    ) -> Result<ReplaySaveSnapshot, String> {
        let Some(init_segment) = self.init_segment.clone() else {
            return Err("instant replay buffer has no init segment yet".into());
        };
        if self.fragments.is_empty() {
            return Err("instant replay buffer has no buffered fragments yet".into());
        }
        let target_ms = duration_override_ms
            .filter(|&ms| ms > 0)
            .unwrap_or(self.config.max_duration_ms);
        let mut selected_count = 0_usize;
        let mut accumulated_ms = 0_u64;
        for fragment in self.fragments.iter().rev() {
            selected_count += 1;
            accumulated_ms = accumulated_ms.saturating_add(fragment.duration_ms);
            if target_ms > 0 && accumulated_ms >= target_ms {
                break;
            }
        }
        let start_index = self.keyframe_start(self.fragments.len() - selected_count);
        let leading_keyframe = self.fragments[start_index].keyframe.unwrap_or_default();
        let trimmed_ms = self
            .metadata
            .video_track
            .and_then(|track_id| self.metadata.timescales.get(&track_id))
            .map_or(0, |&scale| {
                ticks_to_ms(leading_keyframe.ticks_before, scale)
            });
        let fragments = self
            .fragments
            .iter()
            .skip(start_index)
            .map(|fragment| SnapshotFragment {
                storage: fragment.storage.clone(),
                track_tfdts: fragment.track_tfdts.clone(),
            })
            .collect();
        let buffered_ms: u64 = self
            .fragments
            .iter()
            .skip(start_index)
            .map(|fragment| fragment.duration_ms)
            .sum();
        Ok(ReplaySaveSnapshot {
            init_segment,
            metadata: self.metadata.clone(),
            leading_keyframe,
            fragments,
            total_duration_ms: buffered_ms.saturating_sub(trimmed_ms),
        })
    }

    fn keyframe_start(&self, wanted: usize) -> usize {
        let has_keyframe = |index: &usize| self.fragments[*index].keyframe.is_some();
        (0..=wanted)
            .rev()
            .find(has_keyframe)
            .or_else(|| (wanted..self.fragments.len()).find(has_keyframe))
            .unwrap_or(wanted)
    }

    fn handle_top_level_box(&mut self, box_type: [u8; 4], position: u64, box_bytes: Vec<u8>) {
        match &box_type {
            b"ftyp" => {
                self.pending_ftyp = Some(box_bytes);
            }
            b"moov" => {
                let mut init = self.pending_ftyp.take().unwrap_or_default();
                init.extend_from_slice(&box_bytes);
                self.set_init_segment(init);
            }
            b"moof" => {
                self.pending_moof = Some((position, box_bytes));
            }
            b"mdat" => {
                if let Some((position, mut moof)) = self.pending_moof.take() {
                    moof.extend_from_slice(&box_bytes);
                    self.append_fragment(moof, position, None);
                }
            }
            _ => {}
        }
    }

    fn make_self_contained(
        &mut self,
        bytes: Vec<u8>,
        position: u64,
    ) -> (Vec<u8>, Option<Keyframe>) {
        let Some(mut samples) =
            FragmentSamples::parse(&bytes, position, &self.metadata.sample_defaults)
        else {
            return (bytes, Some(Keyframe::default()));
        };
        let keyframe = match self.metadata.video_track {
            Some(track_id) => samples.first_keyframe(track_id),
            None => Some(Keyframe::default()),
        };
        if samples.is_self_contained() {
            return (bytes, keyframe);
        }
        for track in &mut samples.tracks {
            let clock = self.track_clocks.entry(track.track_id).or_default();
            let decode_time = track.decode_time.unwrap_or(*clock);
            track.decode_time = Some(decode_time);
            *clock = decode_time.saturating_add(track.duration_ticks());
        }
        (samples.serialize(&bytes), keyframe)
    }

    fn append_fragment(
        &mut self,
        fragment_bytes: Vec<u8>,
        position: u64,
        duration_ms_hint: Option<u64>,
    ) {
        let (fragment_bytes, keyframe) = self.make_self_contained(fragment_bytes, position);
        let parsed = parse_fragment_moof(&fragment_bytes, &self.metadata);
        let duration_ms = self.resolve_fragment_duration(&parsed, duration_ms_hint);
        let len = fragment_bytes.len() as u64;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.fragments.push_back(ReplayFragment {
            seq,
            storage: FragmentStorage::Ram(Arc::new(fragment_bytes)),
            duration_ms,
            track_tfdts: parsed.track_tfdts,
            keyframe,
        });
        self.buffered_ms = self.buffered_ms.saturating_add(duration_ms);
        self.ram_bytes = self.ram_bytes.saturating_add(len);
        self.enforce_limits();
    }

    fn resolve_fragment_duration(&self, parsed: &ParsedMoof, duration_ms_hint: Option<u64>) -> u64 {
        if parsed.video_duration_ms > 0 {
            return parsed.video_duration_ms;
        }
        if parsed.duration_ms > 0 {
            return parsed.duration_ms;
        }
        if let Some(previous) = self.fragments.back() {
            let mut delta_ms = 0_u64;
            for (&track_id, &curr_tfdt) in &parsed.track_tfdts {
                let Some(&prev_tfdt) = previous.track_tfdts.get(&track_id) else {
                    continue;
                };
                if curr_tfdt <= prev_tfdt {
                    continue;
                }
                let Some(&timescale) = self.metadata.timescales.get(&track_id) else {
                    continue;
                };
                delta_ms = delta_ms.max(ticks_to_ms(curr_tfdt - prev_tfdt, timescale));
            }
            if delta_ms > 0 {
                return delta_ms;
            }
        }
        if let Some(hint) = duration_ms_hint.filter(|&ms| ms > 0) {
            return hint;
        }
        DEFAULT_FRAGMENT_DURATION_MS
    }

    fn enforce_limits(&mut self) {
        let retention_ms = self
            .config
            .max_duration_ms
            .saturating_add(RETENTION_HEADROOM_MS);
        while self.fragments.len() > 1 {
            let front_duration = self.fragments.front().map_or(0, |f| f.duration_ms);
            if self.buffered_ms.saturating_sub(front_duration) >= retention_ms {
                self.pop_front_fragment();
            } else {
                break;
            }
        }

        let max_ram = self.config.max_ram_bytes as u64;
        let mut spill_failed = false;
        while self.ram_bytes > max_ram {
            if !spill_failed && self.config.spill_dir.is_some() {
                match self.try_spill_oldest_ram_fragment() {
                    SpillAttempt::Spilled => continue,
                    SpillAttempt::Failed => spill_failed = true,
                    SpillAttempt::NoneInRam => break,
                }
            }
            if !self.pop_front_fragment() {
                break;
            }
        }
    }

    fn try_spill_oldest_ram_fragment(&mut self) -> SpillAttempt {
        let Some(dir) = self.config.spill_dir.clone() else {
            return SpillAttempt::Failed;
        };
        let Some(index) = self
            .fragments
            .iter()
            .position(|fragment| matches!(fragment.storage, FragmentStorage::Ram(_)))
        else {
            return SpillAttempt::NoneInRam;
        };
        let guard = match self.ensure_spill_dir(&dir) {
            Ok(guard) => guard,
            Err(()) => return SpillAttempt::Failed,
        };
        let seq = self.fragments[index].seq;
        let spill_path = dir.join(format!(
            "poratake-replay-{}-{}-{seq:06}.m4s",
            std::process::id(),
            self.ring_id
        ));
        let bytes = match &self.fragments[index].storage {
            FragmentStorage::Ram(bytes) => Arc::clone(bytes),
            FragmentStorage::Spilled(_) => return SpillAttempt::NoneInRam,
        };
        if std::fs::write(&spill_path, bytes.as_slice()).is_err() {
            let _ = std::fs::remove_file(&spill_path);
            return SpillAttempt::Failed;
        }
        let len = bytes.len();
        self.fragments[index].storage = FragmentStorage::Spilled(Arc::new(SpilledFile {
            path: spill_path,
            len,
            _dir: guard,
        }));
        self.ram_bytes = self.ram_bytes.saturating_sub(len as u64);
        self.disk_bytes = self.disk_bytes.saturating_add(len as u64);
        SpillAttempt::Spilled
    }

    fn ensure_spill_dir(&mut self, dir: &Path) -> Result<Option<Arc<SpillDirGuard>>, ()> {
        if let Some(guard) = self.spill_dir_guard.as_ref()
            && guard.path == dir
        {
            return Ok(Some(Arc::clone(guard)));
        }
        if dir.is_dir() {
            return Ok(None);
        }
        if dir.exists() {
            return Err(());
        }
        std::fs::create_dir_all(dir).map_err(|_| ())?;
        let guard = Arc::new(SpillDirGuard {
            path: dir.to_path_buf(),
        });
        self.spill_dir_guard = Some(Arc::clone(&guard));
        Ok(Some(guard))
    }

    fn pop_front_fragment(&mut self) -> bool {
        let Some(fragment) = self.fragments.pop_front() else {
            return false;
        };
        self.buffered_ms = self.buffered_ms.saturating_sub(fragment.duration_ms);
        let len = fragment.storage.byte_len() as u64;
        match fragment.storage {
            FragmentStorage::Ram(_) => self.ram_bytes = self.ram_bytes.saturating_sub(len),
            FragmentStorage::Spilled(_) => self.disk_bytes = self.disk_bytes.saturating_sub(len),
        }
        true
    }

    fn drop_spilled_fragments(&mut self) {
        let mut retained = VecDeque::with_capacity(self.fragments.len());
        while let Some(fragment) = self.fragments.pop_front() {
            match fragment.storage {
                FragmentStorage::Ram(_) => retained.push_back(fragment),
                FragmentStorage::Spilled(file) => {
                    self.buffered_ms = self.buffered_ms.saturating_sub(fragment.duration_ms);
                    self.disk_bytes = self.disk_bytes.saturating_sub(file.len as u64);
                }
            }
        }
        self.fragments = retained;
    }
}

impl Drop for Fmp4ReplayRing {
    fn drop(&mut self) {
        self.fragments.clear();
        self.spill_dir_guard = None;
    }
}

enum SpillAttempt {
    Spilled,
    Failed,
    NoneInRam,
}

fn ticks_to_ms(ticks: u64, timescale: u32) -> u64 {
    if ticks == 0 || timescale == 0 {
        return 0;
    }
    let scale = u128::from(timescale);
    ((u128::from(ticks) * 1_000 + scale / 2) / scale) as u64
}

fn parse_moov_metadata(moov_payload: &[u8], metadata: &mut TrackMetadata) {
    let mut offset = 0_usize;
    while let Some((span, next_offset)) = next_child_box(moov_payload, offset) {
        let payload = &moov_payload[offset + span.header_len..next_offset];
        match &span.box_type {
            b"trak" => parse_trak_metadata(payload, metadata),
            b"mvex" => parse_mvex_metadata(payload, metadata),
            _ => {}
        }
        offset = next_offset;
    }
}

fn parse_trak_metadata(trak_payload: &[u8], metadata: &mut TrackMetadata) {
    let mut track_id: Option<u32> = None;
    let mut timescale: Option<u32> = None;
    let mut is_video = false;
    let mut offset = 0_usize;
    while let Some((span, next_offset)) = next_child_box(trak_payload, offset) {
        let payload = &trak_payload[offset + span.header_len..next_offset];
        match &span.box_type {
            b"tkhd" => track_id = parse_tkhd_track_id(payload),
            b"mdia" => {
                timescale = parse_mdia_timescale(payload);
                is_video = is_video_media(payload);
            }
            _ => {}
        }
        offset = next_offset;
    }
    if let (Some(id), Some(scale)) = (track_id, timescale.filter(|&scale| scale > 0)) {
        metadata.timescales.insert(id, scale);
        if is_video {
            metadata.video_track.get_or_insert(id);
        }
    }
}

fn parse_tkhd_track_id(payload: &[u8]) -> Option<u32> {
    match *payload.first()? {
        0 => read_u32_be(payload, 12),
        1 => read_u32_be(payload, 20),
        _ => None,
    }
}

fn parse_mdia_timescale(mdia_payload: &[u8]) -> Option<u32> {
    let mut offset = 0_usize;
    while let Some((span, next_offset)) = next_child_box(mdia_payload, offset) {
        if span.box_type == *b"mdhd" {
            let payload = &mdia_payload[offset + span.header_len..next_offset];
            return match *payload.first()? {
                0 => read_u32_be(payload, 12),
                1 => read_u32_be(payload, 20),
                _ => None,
            };
        }
        offset = next_offset;
    }
    None
}

fn is_video_media(mdia_payload: &[u8]) -> bool {
    let mut offset = 0_usize;
    while let Some((span, next_offset)) = next_child_box(mdia_payload, offset) {
        if span.box_type == *b"hdlr" {
            let payload = &mdia_payload[offset + span.header_len..next_offset];
            return payload.get(8..12) == Some(b"vide");
        }
        offset = next_offset;
    }
    false
}

fn parse_mvex_metadata(mvex_payload: &[u8], metadata: &mut TrackMetadata) {
    let mut offset = 0_usize;
    while let Some((span, next_offset)) = next_child_box(mvex_payload, offset) {
        if span.box_type == *b"trex" {
            let payload = &mvex_payload[offset + span.header_len..next_offset];
            if let (Some(track_id), Some(duration), Some(size), Some(flags)) = (
                read_u32_be(payload, 4),
                read_u32_be(payload, 12),
                read_u32_be(payload, 16),
                read_u32_be(payload, 20),
            ) {
                metadata.sample_defaults.insert(
                    track_id,
                    SampleDefaults {
                        duration,
                        size,
                        flags,
                    },
                );
            }
        }
        offset = next_offset;
    }
}

#[derive(Default)]
struct ParsedMoof {
    duration_ms: u64,
    video_duration_ms: u64,
    track_tfdts: HashMap<u32, u64>,
}

fn parse_fragment_moof(fragment_bytes: &[u8], metadata: &TrackMetadata) -> ParsedMoof {
    let mut parsed = ParsedMoof::default();
    let mut offset = 0_usize;
    while let Some((span, next_offset)) = next_child_box(fragment_bytes, offset) {
        if span.box_type == *b"moof" {
            let moof_payload = &fragment_bytes[offset + span.header_len..next_offset];
            parse_moof_box(moof_payload, metadata, &mut parsed);
        }
        offset = next_offset;
    }
    parsed
}

fn parse_moof_box(moof_payload: &[u8], metadata: &TrackMetadata, parsed: &mut ParsedMoof) {
    let mut offset = 0_usize;
    while let Some((span, next_offset)) = next_child_box(moof_payload, offset) {
        if span.box_type == *b"traf" {
            let traf_payload = &moof_payload[offset + span.header_len..next_offset];
            parse_traf_box(traf_payload, metadata, parsed);
        }
        offset = next_offset;
    }
}

fn parse_traf_box(traf_payload: &[u8], metadata: &TrackMetadata, parsed: &mut ParsedMoof) {
    let mut track_id: Option<u32> = None;
    let mut tfhd_default_duration: Option<u32> = None;
    let mut tfdt: Option<u64> = None;
    let mut trun_payloads: Vec<&[u8]> = Vec::new();

    let mut offset = 0_usize;
    while let Some((span, next_offset)) = next_child_box(traf_payload, offset) {
        let payload = &traf_payload[offset + span.header_len..next_offset];
        match &span.box_type {
            b"tfhd" => {
                if let Some((id, default_duration)) = parse_tfhd(payload) {
                    track_id = Some(id);
                    tfhd_default_duration = default_duration;
                }
            }
            b"tfdt" => tfdt = parse_tfdt(payload),
            b"trun" => trun_payloads.push(payload),
            _ => {}
        }
        offset = next_offset;
    }

    let Some(track_id) = track_id else {
        return;
    };
    if let Some(decode_time) = tfdt {
        parsed.track_tfdts.insert(track_id, decode_time);
    }

    let default_sample_duration = tfhd_default_duration
        .or_else(|| {
            metadata
                .sample_defaults
                .get(&track_id)
                .map(|defaults| defaults.duration)
        })
        .filter(|&duration| duration > 0);
    let mut total_ticks = 0_u64;
    for trun in trun_payloads {
        total_ticks =
            total_ticks.saturating_add(parse_trun_duration_ticks(trun, default_sample_duration));
    }
    if total_ticks > 0
        && let Some(&timescale) = metadata.timescales.get(&track_id)
    {
        let duration_ms = ticks_to_ms(total_ticks, timescale);
        parsed.duration_ms = parsed.duration_ms.max(duration_ms);
        if metadata.video_track == Some(track_id) {
            parsed.video_duration_ms = duration_ms;
        }
    }
}

fn parse_tfhd(payload: &[u8]) -> Option<(u32, Option<u32>)> {
    let flags = read_u24_be(payload, 1)?;
    let track_id = read_u32_be(payload, 4)?;
    let mut cursor = 8_usize;
    if flags & 0x00_0001 != 0 {
        cursor = cursor.checked_add(8)?;
    }
    if flags & 0x00_0002 != 0 {
        cursor = cursor.checked_add(4)?;
    }
    let default_duration = if flags & 0x00_0008 != 0 {
        read_u32_be(payload, cursor)
    } else {
        None
    };
    Some((track_id, default_duration))
}

fn parse_trun_duration_ticks(payload: &[u8], default_sample_duration: Option<u32>) -> u64 {
    let Some(flags) = read_u24_be(payload, 1) else {
        return 0;
    };
    let Some(sample_count) = read_u32_be(payload, 4) else {
        return 0;
    };
    let has_duration = flags & 0x00_0100 != 0;
    if !has_duration {
        return default_sample_duration
            .map_or(0, |duration| u64::from(sample_count) * u64::from(duration));
    }
    let mut cursor = 8_usize;
    if flags & 0x00_0001 != 0 {
        cursor += 4;
    }
    if flags & 0x00_0004 != 0 {
        cursor += 4;
    }
    let entry_fields = usize::from(has_duration)
        + usize::from(flags & 0x00_0200 != 0)
        + usize::from(flags & 0x00_0400 != 0)
        + usize::from(flags & 0x00_0800 != 0);
    let entry_size = entry_fields * 4;
    let count = sample_count as usize;
    let Some(total_entry_bytes) = count.checked_mul(entry_size) else {
        return 0;
    };
    let Some(end) = cursor.checked_add(total_entry_bytes) else {
        return 0;
    };
    if end > payload.len() {
        return 0;
    }
    let mut total_ticks = 0_u64;
    for index in 0..count {
        let entry_offset = cursor + index * entry_size;
        if let Some(duration) = read_u32_be(payload, entry_offset) {
            total_ticks = total_ticks.saturating_add(u64::from(duration));
        }
    }
    total_ticks
}

fn patch_fragment_moof(
    fragment_bytes: &mut [u8],
    sequence_number: u32,
    base_tfdt: &mut HashMap<u32, u64>,
) {
    let mut offset = 0_usize;
    while let Some((span, next_offset)) = next_child_box(fragment_bytes, offset) {
        if span.box_type == *b"moof" {
            let moof_payload = &mut fragment_bytes[offset + span.header_len..next_offset];
            patch_moof_children(moof_payload, sequence_number, base_tfdt);
        }
        offset = next_offset;
    }
}

fn patch_moof_children(
    moof_payload: &mut [u8],
    sequence_number: u32,
    base_tfdt: &mut HashMap<u32, u64>,
) {
    let mut offset = 0_usize;
    while let Some((span, next_offset)) = next_child_box(moof_payload, offset) {
        let payload = &mut moof_payload[offset + span.header_len..next_offset];
        match &span.box_type {
            b"mfhd" => {
                if payload.len() >= 8 {
                    payload[4..8].copy_from_slice(&sequence_number.to_be_bytes());
                }
            }
            b"traf" => patch_traf_tfdt(payload, base_tfdt),
            _ => {}
        }
        offset = next_offset;
    }
}

fn patch_traf_tfdt(traf_payload: &mut [u8], base_tfdt: &mut HashMap<u32, u64>) {
    let Some(track_id) = find_traf_track_id(traf_payload) else {
        return;
    };
    let mut offset = 0_usize;
    while let Some((span, next_offset)) = next_child_box(traf_payload, offset) {
        if span.box_type == *b"tfdt" {
            let payload = &mut traf_payload[offset + span.header_len..next_offset];
            match payload.first().copied() {
                Some(0) if payload.len() >= 8 => {
                    let orig = u64::from(u32::from_be_bytes([
                        payload[4], payload[5], payload[6], payload[7],
                    ]));
                    let base = *base_tfdt.entry(track_id).or_insert(orig);
                    let rebased = orig.saturating_sub(base) as u32;
                    payload[4..8].copy_from_slice(&rebased.to_be_bytes());
                }
                Some(1) if payload.len() >= 12 => {
                    let orig = u64::from_be_bytes([
                        payload[4],
                        payload[5],
                        payload[6],
                        payload[7],
                        payload[8],
                        payload[9],
                        payload[10],
                        payload[11],
                    ]);
                    let base = *base_tfdt.entry(track_id).or_insert(orig);
                    let rebased = orig.saturating_sub(base);
                    payload[4..12].copy_from_slice(&rebased.to_be_bytes());
                }
                _ => {}
            }
        }
        offset = next_offset;
    }
}

fn find_traf_track_id(traf_payload: &[u8]) -> Option<u32> {
    let mut offset = 0_usize;
    while let Some((span, next_offset)) = next_child_box(traf_payload, offset) {
        if span.box_type == *b"tfhd" {
            return read_u32_be(&traf_payload[offset + span.header_len..next_offset], 4);
        }
        offset = next_offset;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fmp4_fragment::fixtures::{DELTA, KEY, SinkTrack, media_foundation_fragment};

    fn box_u32(box_type: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let total = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(total as usize);
        out.extend_from_slice(&total.to_be_bytes());
        out.extend_from_slice(box_type);
        out.extend_from_slice(payload);
        out
    }

    fn box_u64(box_type: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let total = (16 + payload.len()) as u64;
        let mut out = Vec::with_capacity(total as usize);
        out.extend_from_slice(&1_u32.to_be_bytes());
        out.extend_from_slice(box_type);
        out.extend_from_slice(&total.to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn build_ftyp() -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(b"iso5");
        payload.extend_from_slice(&0x0000_0200_u32.to_be_bytes());
        payload.extend_from_slice(b"iso5mp41");
        box_u32(b"ftyp", &payload)
    }

    fn build_tkhd(version: u8, track_id: u32) -> Vec<u8> {
        let mut payload = vec![version, 0, 0, 3];
        match version {
            0 => {
                payload.extend_from_slice(&0_u32.to_be_bytes());
                payload.extend_from_slice(&0_u32.to_be_bytes());
                payload.extend_from_slice(&track_id.to_be_bytes());
            }
            _ => {
                payload.extend_from_slice(&0_u64.to_be_bytes());
                payload.extend_from_slice(&0_u64.to_be_bytes());
                payload.extend_from_slice(&track_id.to_be_bytes());
            }
        }
        box_u32(b"tkhd", &payload)
    }

    fn build_mdhd(version: u8, timescale: u32) -> Vec<u8> {
        let mut payload = vec![version, 0, 0, 0];
        match version {
            0 => {
                payload.extend_from_slice(&0_u32.to_be_bytes());
                payload.extend_from_slice(&0_u32.to_be_bytes());
                payload.extend_from_slice(&timescale.to_be_bytes());
            }
            _ => {
                payload.extend_from_slice(&0_u64.to_be_bytes());
                payload.extend_from_slice(&0_u64.to_be_bytes());
                payload.extend_from_slice(&timescale.to_be_bytes());
            }
        }
        box_u32(b"mdhd", &payload)
    }

    fn build_trex(track_id: u32, default_sample_duration: u32) -> Vec<u8> {
        let mut payload = vec![0, 0, 0, 0];
        payload.extend_from_slice(&track_id.to_be_bytes());
        payload.extend_from_slice(&1_u32.to_be_bytes());
        payload.extend_from_slice(&default_sample_duration.to_be_bytes());
        payload.extend_from_slice(&0_u32.to_be_bytes());
        payload.extend_from_slice(&0_u32.to_be_bytes());
        box_u32(b"trex", &payload)
    }

    fn build_init_segment(tracks: &[(u8, u32, u32, Option<u32>)]) -> Vec<u8> {
        let mut moov_children = Vec::new();
        let mut mvex_children = Vec::new();
        for &(version, track_id, timescale, default_dur) in tracks {
            let mdia = box_u32(b"mdia", &build_mdhd(version, timescale));
            let mut trak_children = build_tkhd(version, track_id);
            trak_children.extend_from_slice(&mdia);
            moov_children.extend_from_slice(&box_u32(b"trak", &trak_children));
            if let Some(duration) = default_dur {
                mvex_children.extend_from_slice(&build_trex(track_id, duration));
            }
        }
        if !mvex_children.is_empty() {
            moov_children.extend_from_slice(&box_u32(b"mvex", &mvex_children));
        }
        let mut init = build_ftyp();
        init.extend_from_slice(&box_u32(b"moov", &moov_children));
        init
    }

    fn build_mfhd(sequence_number: u32) -> Vec<u8> {
        let mut payload = vec![0, 0, 0, 0];
        payload.extend_from_slice(&sequence_number.to_be_bytes());
        box_u32(b"mfhd", &payload)
    }

    fn build_tfhd(track_id: u32, default_duration: Option<u32>) -> Vec<u8> {
        let flags: u32 = if default_duration.is_some() {
            0x02_0008
        } else {
            0x02_0000
        };
        let mut payload = vec![
            0,
            ((flags >> 16) & 0xFF) as u8,
            ((flags >> 8) & 0xFF) as u8,
            (flags & 0xFF) as u8,
        ];
        payload.extend_from_slice(&track_id.to_be_bytes());
        if let Some(duration) = default_duration {
            payload.extend_from_slice(&duration.to_be_bytes());
        }
        box_u32(b"tfhd", &payload)
    }

    fn build_tfdt(version: u8, decode_time: u64) -> Vec<u8> {
        let mut payload = vec![version, 0, 0, 0];
        match version {
            0 => payload.extend_from_slice(&(decode_time as u32).to_be_bytes()),
            _ => payload.extend_from_slice(&decode_time.to_be_bytes()),
        }
        box_u32(b"tfdt", &payload)
    }

    fn build_trun(
        sample_durations: Option<&[u32]>,
        sample_count_without_durations: u32,
    ) -> Vec<u8> {
        match sample_durations {
            Some(durations) => {
                let mut payload = vec![0, 0x00, 0x03, 0x01];
                payload.extend_from_slice(&(durations.len() as u32).to_be_bytes());
                payload.extend_from_slice(&0_i32.to_be_bytes());
                for &dur in durations {
                    payload.extend_from_slice(&dur.to_be_bytes());
                    payload.extend_from_slice(&16_u32.to_be_bytes());
                }
                box_u32(b"trun", &payload)
            }
            None => {
                let mut payload = vec![0, 0x00, 0x02, 0x01];
                payload.extend_from_slice(&sample_count_without_durations.to_be_bytes());
                payload.extend_from_slice(&0_i32.to_be_bytes());
                for _ in 0..sample_count_without_durations {
                    payload.extend_from_slice(&16_u32.to_be_bytes());
                }
                box_u32(b"trun", &payload)
            }
        }
    }

    struct TrackFragSpec<'a> {
        track_id: u32,
        tfdt_version: u8,
        tfdt: u64,
        tfhd_default_duration: Option<u32>,
        trun_durations: Option<&'a [u32]>,
        sample_count: u32,
    }

    fn build_fragment(
        sequence_number: u32,
        tracks: &[TrackFragSpec<'_>],
        mdat_payload_len: usize,
        extended_mdat: bool,
    ) -> Vec<u8> {
        let mut moof_children = build_mfhd(sequence_number);
        for spec in tracks {
            let mut traf_children = build_tfhd(spec.track_id, spec.tfhd_default_duration);
            traf_children.extend_from_slice(&build_tfdt(spec.tfdt_version, spec.tfdt));
            traf_children.extend_from_slice(&build_trun(spec.trun_durations, spec.sample_count));
            moof_children.extend_from_slice(&box_u32(b"traf", &traf_children));
        }
        let mut fragment = box_u32(b"moof", &moof_children);
        let payload = vec![0xAB_u8; mdat_payload_len];
        if extended_mdat {
            fragment.extend_from_slice(&box_u64(b"mdat", &payload));
        } else {
            fragment.extend_from_slice(&box_u32(b"mdat", &payload));
        }
        fragment
    }

    fn inspect_saved_fragments(file_bytes: &[u8]) -> (bool, Vec<(u32, HashMap<u32, u64>)>) {
        let mut saw_moov = false;
        let mut fragments = Vec::new();
        let mut offset = 0_usize;
        while let Some((span, next_offset)) = next_child_box(file_bytes, offset) {
            let payload = &file_bytes[offset + span.header_len..next_offset];
            if span.box_type == *b"moov" {
                saw_moov = true;
            }
            if span.box_type == *b"moof" {
                let mut seq = 0_u32;
                let mut tfdts = HashMap::new();
                let mut moof_offset = 0_usize;
                while let Some((child, child_next)) = next_child_box(payload, moof_offset) {
                    let child_payload = &payload[moof_offset + child.header_len..child_next];
                    if child.box_type == *b"mfhd" {
                        seq = read_u32_be(child_payload, 4).unwrap_or(0);
                    }
                    if child.box_type == *b"traf" {
                        let id = find_traf_track_id(child_payload).unwrap_or(0);
                        let mut traf_offset = 0_usize;
                        while let Some((tbox, tbox_next)) =
                            next_child_box(child_payload, traf_offset)
                        {
                            if tbox.box_type == *b"tfdt"
                                && let Some(time) = parse_tfdt(
                                    &child_payload[traf_offset + tbox.header_len..tbox_next],
                                )
                            {
                                tfdts.insert(id, time);
                            }
                            traf_offset = tbox_next;
                        }
                    }
                    moof_offset = child_next;
                }
                fragments.push((seq, tfdts));
            }
            offset = next_offset;
        }
        (saw_moov, fragments)
    }

    fn build_sink_init_segment() -> Vec<u8> {
        let mut moov = Vec::new();
        for (track_id, handler) in [(1_u32, b"vide"), (2, b"soun")] {
            let mut hdlr = vec![0; 8];
            hdlr.extend_from_slice(handler);
            let mut mdia = build_mdhd(0, 1_000);
            mdia.extend_from_slice(&box_u32(b"hdlr", &hdlr));
            let mut trak = build_tkhd(0, track_id);
            trak.extend_from_slice(&box_u32(b"mdia", &mdia));
            moov.extend_from_slice(&box_u32(b"trak", &trak));
        }
        let mut init = build_ftyp();
        init.extend_from_slice(&box_u32(b"uuid", &[0; 31]));
        init.extend_from_slice(&box_u32(b"moov", &moov));
        init
    }

    #[test]
    fn media_foundation_clips_start_on_a_keyframe_and_stay_readable_after_eviction() {
        let mut stream = build_sink_init_segment();
        for index in 0..12_u8 {
            let flags = if index % 3 == 1 { KEY } else { DELTA };
            let video = [(500, DELTA, index), (500, flags, 100 + index)];
            let audio = [(250, 0, 200), (250, 0, 201), (250, 0, 202), (250, 0, 203)];
            let fragment = media_foundation_fragment(
                stream.len() as u64,
                &[
                    SinkTrack {
                        track_id: 1,
                        samples: &video,
                    },
                    SinkTrack {
                        track_id: 2,
                        samples: &audio,
                    },
                ],
            );
            stream.extend_from_slice(&fragment);
        }
        let mut ring = Fmp4ReplayRing::new(ReplayRingConfig {
            max_duration_ms: 4_000,
            max_ram_bytes: 1024 * 1024,
            spill_dir: None,
        });
        for chunk in stream.chunks(97) {
            ring.push_bytes(chunk);
        }
        assert_eq!(ring.stats().buffered_ms, 6_000);

        let snapshot = ring.snapshot_for_save(None).expect("snapshot");
        assert_eq!(snapshot.duration_ms(), 4_500);
        let dir = unique_temp_dir("sink");
        let output = dir.join("clip.mp4");
        snapshot.write_to_path(&output).expect("write clip");
        let file = std::fs::read(&output).expect("read clip");
        let _ = std::fs::remove_dir_all(&dir);

        let (_, saved) = inspect_saved_fragments(&file);
        assert_eq!(saved.len(), 5);
        assert_eq!(saved[0], (1, HashMap::from([(1, 0), (2, 0)])));
        assert_eq!(saved[1], (2, HashMap::from([(1, 500), (2, 500)])));
        let first_moof = file.windows(4).position(|kind| kind == b"moof").unwrap() - 4;
        let (_, moof_end) = next_child_box(&file, first_moof).unwrap();
        let (_, mdat_end) = next_child_box(&file, moof_end).unwrap();
        assert_eq!(
            file[moof_end + 8..mdat_end],
            [107, 107, 107, 107, 202, 202, 202, 202, 203, 203, 203, 203]
        );
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "poratake-replay-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn streams_split_chunks_extended_boxes_and_resyncs_after_garbage() {
        let init = build_init_segment(&[(0, 1, 90_000, Some(1_500)), (1, 2, 48_000, None)]);
        let frag1 = build_fragment(
            1,
            &[
                TrackFragSpec {
                    track_id: 1,
                    tfdt_version: 0,
                    tfdt: 0,
                    tfhd_default_duration: None,
                    trun_durations: None,
                    sample_count: 120,
                },
                TrackFragSpec {
                    track_id: 2,
                    tfdt_version: 1,
                    tfdt: 0,
                    tfhd_default_duration: Some(1_024),
                    trun_durations: None,
                    sample_count: 94,
                },
            ],
            64,
            true,
        );
        let frag2 = build_fragment(
            2,
            &[
                TrackFragSpec {
                    track_id: 1,
                    tfdt_version: 0,
                    tfdt: 180_000,
                    tfhd_default_duration: None,
                    trun_durations: Some(&[90_000, 90_000]),
                    sample_count: 2,
                },
                TrackFragSpec {
                    track_id: 2,
                    tfdt_version: 1,
                    tfdt: 96_000,
                    tfhd_default_duration: None,
                    trun_durations: Some(&[48_000, 48_000]),
                    sample_count: 2,
                },
            ],
            64,
            false,
        );

        let mut stream = Vec::new();
        stream.extend_from_slice(&init);
        stream.extend_from_slice(&box_u32(b"styp", b"msdh"));
        stream.extend_from_slice(&box_u32(b"free", &[0; 12]));
        stream.extend_from_slice(&frag1);
        stream.extend_from_slice(&[0x00, 0x00, 0x00, 0x03, 0xFF, 0x01, 0x02, 0x03, 0xDE, 0xAD]);
        stream.extend_from_slice(&frag2);
        stream.extend_from_slice(&box_u32(b"mfra", &[0; 8]));

        for chunk_size in [1_usize, 7, stream.len()] {
            let mut ring = Fmp4ReplayRing::new(ReplayRingConfig {
                max_duration_ms: 30_000,
                max_ram_bytes: 1024 * 1024,
                spill_dir: None,
            });
            for chunk in stream.chunks(chunk_size) {
                ring.push_bytes(chunk);
            }
            let stats = ring.stats();
            assert!(stats.has_init, "chunk_size={chunk_size}");
            assert_eq!(stats.fragment_count, 2, "chunk_size={chunk_size}");
            assert_eq!(stats.buffered_ms, 4_005, "chunk_size={chunk_size}");
            assert_eq!(stats.disk_bytes, 0);
            assert!(stats.ram_bytes > 0);
        }
    }

    #[test]
    fn rebases_v0_and_v1_tfdts_across_two_tracks_and_renumbers_mfhd() {
        let init =
            build_init_segment(&[(0, 1, 90_000, Some(90_000)), (1, 2, 48_000, Some(48_000))]);
        let mut ring = Fmp4ReplayRing::new(ReplayRingConfig {
            max_duration_ms: 6_000,
            max_ram_bytes: 1024 * 1024,
            spill_dir: None,
        });
        ring.set_init_segment(init);

        let base_v1 = 5_000_000_000_u64;
        for index in 0..6_u64 {
            let mut raw = box_u32(b"styp", b"msdh");
            raw.extend_from_slice(&box_u32(b"sidx", &[0; 16]));
            raw.extend_from_slice(&build_fragment(
                (index + 10) as u32,
                &[
                    TrackFragSpec {
                        track_id: 1,
                        tfdt_version: 0,
                        tfdt: (index + 5) * 180_000,
                        tfhd_default_duration: None,
                        trun_durations: None,
                        sample_count: 2,
                    },
                    TrackFragSpec {
                        track_id: 2,
                        tfdt_version: 1,
                        tfdt: base_v1 + index * 96_000,
                        tfhd_default_duration: None,
                        trun_durations: None,
                        sample_count: 2,
                    },
                ],
                48,
                false,
            ));
            ring.push_fragment_bytes(raw, None);
        }

        assert_eq!(ring.stats().fragment_count, 4);
        assert_eq!(ring.stats().buffered_ms, 8_000);

        let snapshot = ring.snapshot_for_save(Some(6_000)).expect("snapshot 6s");
        assert_eq!(snapshot.fragment_count(), 3);
        assert_eq!(snapshot.duration_ms(), 6_000);

        let dir = unique_temp_dir("save");
        let output = dir.join("nested").join("clip.mp4");
        let saved = snapshot.write_to_path(&output).expect("write replay");
        assert_eq!(saved.fragment_count, 3);
        assert_eq!(saved.duration_ms, 6_000);

        let file_bytes = std::fs::read(&output).expect("read saved mp4");
        assert_eq!(saved.bytes_written, file_bytes.len() as u64);
        let (saw_moov, parsed) = inspect_saved_fragments(&file_bytes);
        assert!(saw_moov);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].0, 1);
        assert_eq!(parsed[1].0, 2);
        assert_eq!(parsed[2].0, 3);
        assert_eq!(parsed[0].1.get(&1), Some(&0));
        assert_eq!(parsed[1].1.get(&1), Some(&180_000));
        assert_eq!(parsed[2].1.get(&1), Some(&360_000));
        assert_eq!(parsed[0].1.get(&2), Some(&0));
        assert_eq!(parsed[1].1.get(&2), Some(&96_000));
        assert_eq!(parsed[2].1.get(&2), Some(&192_000));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_duration_from_tfdt_delta_hint_and_default_fallback() {
        let init = build_init_segment(&[(0, 1, 1_000, None)]);
        let mut ring = Fmp4ReplayRing::new(ReplayRingConfig {
            max_duration_ms: 30_000,
            max_ram_bytes: 1024 * 1024,
            spill_dir: None,
        });
        ring.set_init_segment(init);

        let f1 = build_fragment(
            1,
            &[TrackFragSpec {
                track_id: 1,
                tfdt_version: 0,
                tfdt: 1_000,
                tfhd_default_duration: None,
                trun_durations: None,
                sample_count: 30,
            }],
            32,
            false,
        );
        ring.push_fragment_bytes(f1, Some(1_500));
        assert_eq!(ring.stats().buffered_ms, 1_500);

        let f2 = build_fragment(
            2,
            &[TrackFragSpec {
                track_id: 1,
                tfdt_version: 0,
                tfdt: 3_500,
                tfhd_default_duration: None,
                trun_durations: None,
                sample_count: 30,
            }],
            32,
            false,
        );
        ring.push_fragment_bytes(f2, Some(999));
        assert_eq!(ring.stats().buffered_ms, 4_000);

        let f3 = build_fragment(
            3,
            &[TrackFragSpec {
                track_id: 1,
                tfdt_version: 0,
                tfdt: 3_500,
                tfhd_default_duration: None,
                trun_durations: None,
                sample_count: 30,
            }],
            32,
            false,
        );
        ring.push_fragment_bytes(f3, None);
        assert_eq!(ring.stats().buffered_ms, 6_000);
    }

    #[test]
    fn enforces_ram_cap_in_ram_only_and_disk_spill_modes_with_cleanup() {
        let init = build_init_segment(&[(0, 1, 90_000, Some(90_000))]);
        let make_frag = |seq: u32| {
            build_fragment(
                seq,
                &[TrackFragSpec {
                    track_id: 1,
                    tfdt_version: 0,
                    tfdt: u64::from(seq) * 180_000,
                    tfhd_default_duration: None,
                    trun_durations: None,
                    sample_count: 2,
                }],
                1_024,
                false,
            )
        };
        let frag_size = make_frag(1).len();

        let mut ram_only = Fmp4ReplayRing::new(ReplayRingConfig {
            max_duration_ms: 60_000,
            max_ram_bytes: frag_size * 2,
            spill_dir: None,
        });
        ram_only.set_init_segment(init.clone());
        for seq in 1..=5_u32 {
            ram_only.push_fragment_bytes(make_frag(seq), None);
        }
        let ram_stats = ram_only.stats();
        assert_eq!(ram_stats.fragment_count, 2);
        assert_eq!(ram_stats.ram_bytes, (frag_size * 2) as u64);
        assert_eq!(ram_stats.disk_bytes, 0);

        let spill_dir = unique_temp_dir("spill");
        assert!(!spill_dir.exists());
        let output_dir = unique_temp_dir("spill-out");
        {
            let mut spilled = Fmp4ReplayRing::new(ReplayRingConfig {
                max_duration_ms: 6_000,
                max_ram_bytes: frag_size * 2,
                spill_dir: Some(spill_dir.clone()),
            });
            spilled.set_init_segment(init);
            for seq in 1..=4_u32 {
                spilled.push_fragment_bytes(make_frag(seq), None);
            }
            let stats = spilled.stats();
            assert_eq!(stats.fragment_count, 4);
            assert_eq!(stats.ram_bytes, (frag_size * 2) as u64);
            assert_eq!(stats.disk_bytes, (frag_size * 2) as u64);

            let m4s_count = std::fs::read_dir(&spill_dir)
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "m4s"))
                .count();
            assert_eq!(m4s_count, 2);

            let snapshot = spilled
                .snapshot_for_save(None)
                .expect("snapshot with spill");
            spilled.push_fragment_bytes(make_frag(5), None);
            assert_eq!(spilled.stats().fragment_count, 4);

            let output = output_dir.join("spilled.mp4");
            let saved = snapshot.write_to_path(&output).expect("save spilled");
            assert_eq!(saved.fragment_count, 3);
            let bytes = std::fs::read(&output).expect("read spilled output");
            let (_, parsed) = inspect_saved_fragments(&bytes);
            assert_eq!(parsed.len(), 3);
            assert_eq!(parsed[0].1.get(&1), Some(&0));
            assert_eq!(parsed[1].1.get(&1), Some(&180_000));
            assert_eq!(parsed[2].1.get(&1), Some(&360_000));
            drop(snapshot);

            let remaining_m4s = std::fs::read_dir(&spill_dir)
                .unwrap()
                .filter_map(Result::ok)
                .count();
            assert_eq!(remaining_m4s, 2);
        }
        assert!(!spill_dir.exists());
        let _ = std::fs::remove_dir_all(&output_dir);
    }

    #[test]
    fn reconfigure_shrinks_duration_ram_and_clears_disabled_spill() {
        let init = build_init_segment(&[(0, 1, 90_000, Some(90_000))]);
        let spill_dir = unique_temp_dir("reconfigure");
        let make_frag = |seq: u32| {
            build_fragment(
                seq,
                &[TrackFragSpec {
                    track_id: 1,
                    tfdt_version: 0,
                    tfdt: u64::from(seq) * 180_000,
                    tfhd_default_duration: None,
                    trun_durations: None,
                    sample_count: 2,
                }],
                512,
                false,
            )
        };
        let frag_size = make_frag(1).len();

        let mut ring = Fmp4ReplayRing::new(ReplayRingConfig {
            max_duration_ms: 20_000,
            max_ram_bytes: frag_size * 2,
            spill_dir: Some(spill_dir.clone()),
        });
        ring.set_init_segment(init);
        for seq in 1..=6_u32 {
            ring.push_fragment_bytes(make_frag(seq), None);
        }
        assert_eq!(ring.stats().fragment_count, 6);
        assert_eq!(ring.stats().ram_bytes, (frag_size * 2) as u64);
        assert_eq!(ring.stats().disk_bytes, (frag_size * 4) as u64);

        ring.reconfigure(ReplayRingConfig {
            max_duration_ms: 4_000,
            max_ram_bytes: frag_size * 2,
            spill_dir: Some(spill_dir.clone()),
        });
        assert_eq!(ring.stats().fragment_count, 3);
        assert_eq!(ring.stats().buffered_ms, 6_000);
        assert_eq!(ring.stats().disk_bytes, frag_size as u64);

        ring.reconfigure(ReplayRingConfig {
            max_duration_ms: 4_000,
            max_ram_bytes: frag_size,
            spill_dir: None,
        });
        assert_eq!(ring.stats().fragment_count, 1);
        assert_eq!(ring.stats().ram_bytes, frag_size as u64);
        assert_eq!(ring.stats().disk_bytes, 0);
        assert!(!spill_dir.exists());
    }
}
