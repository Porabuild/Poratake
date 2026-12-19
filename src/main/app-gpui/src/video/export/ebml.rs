use std::io::{Seek, SeekFrom, Write};

const SEEK_HEAD_SLOT_LEN: usize = 96;
const MAX_CLUSTER_SPAN_MS: u64 = 30_000;
pub(super) const OPUS_PRE_SKIP: u16 = 312;
const OPUS_CODEC_DELAY_NS: u64 = 6_500_000;
const OPUS_SEEK_PREROLL_NS: u64 = 80_000_000;
const UNKNOWN_SIZE_8: [u8; 8] = [0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_EBML_VERSION: u32 = 0x4286;
const ID_EBML_READ_VERSION: u32 = 0x42F7;
const ID_EBML_MAX_ID_LEN: u32 = 0x42F2;
const ID_EBML_MAX_SIZE_LEN: u32 = 0x42F3;
const ID_DOC_TYPE: u32 = 0x4282;
const ID_DOC_TYPE_VERSION: u32 = 0x4287;
const ID_DOC_TYPE_READ_VERSION: u32 = 0x4285;

const ID_SEGMENT: u32 = 0x1853_8067;
const ID_VOID: u32 = 0xEC;
const ID_SEEK_HEAD: u32 = 0x114D_9B74;
const ID_SEEK: u32 = 0x4DBB;
const ID_SEEK_ID: u32 = 0x53AB;
const ID_SEEK_POSITION: u32 = 0x53AC;

const ID_INFO: u32 = 0x1549_A966;
const ID_TIMESTAMP_SCALE: u32 = 0x2A_D7B1;
const ID_MUXING_APP: u32 = 0x4D80;
const ID_WRITING_APP: u32 = 0x5741;
const ID_DURATION: u32 = 0x4489;

const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_TRACK_ENTRY: u32 = 0xAE;
const ID_TRACK_NUMBER: u32 = 0xD7;
const ID_TRACK_UID: u32 = 0x73C5;
const ID_TRACK_TYPE: u32 = 0x83;
const ID_FLAG_LACING: u32 = 0x9C;
const ID_CODEC_ID: u32 = 0x86;
const ID_CODEC_PRIVATE: u32 = 0x63A2;
const ID_CODEC_DELAY: u32 = 0x56AA;
const ID_SEEK_PRE_ROLL: u32 = 0x56BB;
const ID_DEFAULT_DURATION: u32 = 0x23_E383;
const ID_VIDEO: u32 = 0xE0;
const ID_PIXEL_WIDTH: u32 = 0xB0;
const ID_PIXEL_HEIGHT: u32 = 0xBA;
const ID_COLOUR: u32 = 0x55B0;
const ID_MATRIX_COEFFICIENTS: u32 = 0x55B1;
const ID_RANGE: u32 = 0x55B9;
const ID_TRANSFER_CHARACTERISTICS: u32 = 0x55BA;
const ID_PRIMARIES: u32 = 0x55BB;
const ID_AUDIO: u32 = 0xE1;
const ID_SAMPLING_FREQUENCY: u32 = 0xB5;
const ID_CHANNELS: u32 = 0x9F;
const ID_BIT_DEPTH: u32 = 0x6264;

const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_CLUSTER_TIMESTAMP: u32 = 0xE7;
const ID_SIMPLE_BLOCK: u32 = 0xA3;

const ID_CUES: u32 = 0x1C53_BB6B;
const ID_CUE_POINT: u32 = 0xBB;
const ID_CUE_TIME: u32 = 0xB3;
const ID_CUE_TRACK_POSITIONS: u32 = 0xB7;
const ID_CUE_TRACK: u32 = 0xF7;
const ID_CUE_CLUSTER_POSITION: u32 = 0xF1;

pub(super) struct WebmConfig {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) fps: u32,
    pub(super) has_audio: bool,
}

struct OpenCluster {
    size_pos: u64,
    data_start: u64,
    rel_pos: u64,
    start_ms: u64,
}

struct CueEntry {
    time_ms: u64,
    cluster_pos: u64,
}

pub(super) struct WebmMuxer<W: Write + Seek> {
    writer: W,
    segment_size_pos: u64,
    segment_data_start: u64,
    info_pos: u64,
    tracks_pos: u64,
    duration_value_pos: u64,
    cluster: Option<OpenCluster>,
    cues: Vec<CueEntry>,
}

impl<W: Write + Seek> WebmMuxer<W> {
    pub(super) fn new(mut writer: W, config: WebmConfig) -> Result<Self, String> {
        let ebml_header = build_ebml_header();
        write_all(&mut writer, &ebml_header)?;

        write_all(&mut writer, &encode_id(ID_SEGMENT))?;
        let segment_size_pos = stream_pos(&mut writer)?;
        write_all(&mut writer, &UNKNOWN_SIZE_8)?;
        let segment_data_start = stream_pos(&mut writer)?;

        let mut placeholder = vec![0_u8; SEEK_HEAD_SLOT_LEN];
        placeholder[0] = ID_VOID as u8;
        placeholder[1] = 0x80 | (SEEK_HEAD_SLOT_LEN - 2) as u8;
        write_all(&mut writer, &placeholder)?;

        let info_pos = stream_pos(&mut writer)? - segment_data_start;
        let info = build_info_element();
        write_all(&mut writer, &info)?;
        let duration_value_pos = stream_pos(&mut writer)? - 8;

        let tracks_pos = stream_pos(&mut writer)? - segment_data_start;
        let tracks = build_tracks_element(&config);
        write_all(&mut writer, &tracks)?;

        Ok(Self {
            writer,
            segment_size_pos,
            segment_data_start,
            info_pos,
            tracks_pos,
            duration_value_pos,
            cluster: None,
            cues: Vec::new(),
        })
    }

    pub(super) fn write_video_packet(
        &mut self,
        timestamp_ms: u64,
        keyframe: bool,
        data: &[u8],
    ) -> Result<(), String> {
        let cluster_pos = self.ensure_cluster(timestamp_ms, keyframe)?;
        if keyframe {
            let duplicate = self.cues.last().is_some_and(|last| {
                last.cluster_pos == cluster_pos && last.time_ms == timestamp_ms
            });
            if !duplicate {
                self.cues.push(CueEntry {
                    time_ms: timestamp_ms,
                    cluster_pos,
                });
            }
        }
        let flags = if keyframe { 0x80 } else { 0x00 };
        self.write_simple_block(0x81, timestamp_ms, flags, data)
    }

    pub(super) fn write_audio_packet(
        &mut self,
        timestamp_ms: u64,
        data: &[u8],
    ) -> Result<(), String> {
        self.ensure_cluster(timestamp_ms, false)?;
        self.write_simple_block(0x82, timestamp_ms, 0x80, data)
    }

    pub(super) fn finish(mut self, duration_ms: u64) -> Result<(), String> {
        self.close_cluster()?;

        let cues_pos = stream_pos(&mut self.writer)? - self.segment_data_start;
        let cues = build_cues_element(&self.cues);
        write_all(&mut self.writer, &cues)?;

        let segment_end = stream_pos(&mut self.writer)?;
        let segment_size = segment_end - self.segment_data_start;

        seek_to(&mut self.writer, self.segment_size_pos)?;
        write_all(&mut self.writer, &encode_vint_size_8(segment_size))?;

        seek_to(&mut self.writer, self.duration_value_pos)?;
        write_all(&mut self.writer, &(duration_ms as f64).to_be_bytes())?;

        let seek_head_slot = build_seek_head_slot(self.info_pos, self.tracks_pos, cues_pos)?;
        seek_to(&mut self.writer, self.segment_data_start)?;
        write_all(&mut self.writer, &seek_head_slot)?;

        self.writer
            .flush()
            .map_err(|error| format!("could not flush WebM output: {error}"))
    }

    fn ensure_cluster(&mut self, timestamp_ms: u64, force_new: bool) -> Result<u64, String> {
        let should_roll = match &self.cluster {
            None => true,
            Some(_) if force_new => true,
            Some(cluster) => {
                timestamp_ms < cluster.start_ms
                    || timestamp_ms - cluster.start_ms > MAX_CLUSTER_SPAN_MS
            }
        };
        if !should_roll {
            return Ok(self.cluster.as_ref().expect("active cluster").rel_pos);
        }
        self.close_cluster()?;

        let cluster_header_pos = stream_pos(&mut self.writer)?;
        let rel_pos = cluster_header_pos - self.segment_data_start;
        write_all(&mut self.writer, &encode_id(ID_CLUSTER))?;
        let size_pos = stream_pos(&mut self.writer)?;
        write_all(&mut self.writer, &UNKNOWN_SIZE_8)?;
        let data_start = stream_pos(&mut self.writer)?;
        write_all(
            &mut self.writer,
            &el_uint(ID_CLUSTER_TIMESTAMP, timestamp_ms),
        )?;

        self.cluster = Some(OpenCluster {
            size_pos,
            data_start,
            rel_pos,
            start_ms: timestamp_ms,
        });
        Ok(rel_pos)
    }

    fn close_cluster(&mut self) -> Result<(), String> {
        let Some(cluster) = self.cluster.take() else {
            return Ok(());
        };
        let end_pos = stream_pos(&mut self.writer)?;
        let payload_len = end_pos - cluster.data_start;
        seek_to(&mut self.writer, cluster.size_pos)?;
        write_all(&mut self.writer, &encode_vint_size_8(payload_len))?;
        seek_to(&mut self.writer, end_pos)
    }

    fn write_simple_block(
        &mut self,
        track_vint: u8,
        timestamp_ms: u64,
        flags: u8,
        data: &[u8],
    ) -> Result<(), String> {
        let start_ms = self.cluster.as_ref().expect("active cluster").start_ms;
        let rel_ts = (timestamp_ms.saturating_sub(start_ms)).min(i16::MAX as u64) as i16;
        let block_len = 4_u64 + data.len() as u64;

        write_all(&mut self.writer, &encode_id(ID_SIMPLE_BLOCK))?;
        write_all(&mut self.writer, &encode_vint_size(block_len))?;
        write_all(&mut self.writer, &[track_vint])?;
        write_all(&mut self.writer, &rel_ts.to_be_bytes())?;
        write_all(&mut self.writer, &[flags])?;
        write_all(&mut self.writer, data)
    }
}

fn build_ebml_header() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend(el_uint(ID_EBML_VERSION, 1));
    body.extend(el_uint(ID_EBML_READ_VERSION, 1));
    body.extend(el_uint(ID_EBML_MAX_ID_LEN, 4));
    body.extend(el_uint(ID_EBML_MAX_SIZE_LEN, 8));
    body.extend(el_string(ID_DOC_TYPE, "webm"));
    body.extend(el_uint(ID_DOC_TYPE_VERSION, 4));
    body.extend(el_uint(ID_DOC_TYPE_READ_VERSION, 2));
    el_master(ID_EBML, &body)
}

fn build_info_element() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend(el_uint(ID_TIMESTAMP_SCALE, 1_000_000));
    body.extend(el_string(ID_MUXING_APP, "Poratake"));
    body.extend(el_string(ID_WRITING_APP, "Poratake"));
    body.extend(el_float64(ID_DURATION, 0.0));
    el_master(ID_INFO, &body)
}

fn build_tracks_element(config: &WebmConfig) -> Vec<u8> {
    let mut colour = Vec::new();
    colour.extend(el_uint(ID_MATRIX_COEFFICIENTS, 6));
    colour.extend(el_uint(ID_RANGE, 1));
    colour.extend(el_uint(ID_TRANSFER_CHARACTERISTICS, 6));
    colour.extend(el_uint(ID_PRIMARIES, 6));

    let mut video = Vec::new();
    video.extend(el_uint(ID_PIXEL_WIDTH, u64::from(config.width)));
    video.extend(el_uint(ID_PIXEL_HEIGHT, u64::from(config.height)));
    video.extend(el_master(ID_COLOUR, &colour));

    let mut video_track = Vec::new();
    video_track.extend(el_uint(ID_TRACK_NUMBER, 1));
    video_track.extend(el_uint(ID_TRACK_UID, 1));
    video_track.extend(el_uint(ID_TRACK_TYPE, 1));
    video_track.extend(el_uint(ID_FLAG_LACING, 0));
    video_track.extend(el_string(ID_CODEC_ID, "V_VP9"));
    video_track.extend(el_uint(
        ID_DEFAULT_DURATION,
        1_000_000_000 / u64::from(config.fps.max(1)),
    ));
    video_track.extend(el_master(ID_VIDEO, &video));

    let mut body = el_master(ID_TRACK_ENTRY, &video_track);

    if config.has_audio {
        let opus_head = build_opus_head();
        let mut audio = Vec::new();
        audio.extend(el_float64(ID_SAMPLING_FREQUENCY, 48_000.0));
        audio.extend(el_uint(ID_CHANNELS, 2));
        audio.extend(el_uint(ID_BIT_DEPTH, 16));

        let mut audio_track = Vec::new();
        audio_track.extend(el_uint(ID_TRACK_NUMBER, 2));
        audio_track.extend(el_uint(ID_TRACK_UID, 2));
        audio_track.extend(el_uint(ID_TRACK_TYPE, 2));
        audio_track.extend(el_uint(ID_FLAG_LACING, 0));
        audio_track.extend(el_string(ID_CODEC_ID, "A_OPUS"));
        audio_track.extend(el_bytes(ID_CODEC_PRIVATE, &opus_head));
        audio_track.extend(el_uint(ID_CODEC_DELAY, OPUS_CODEC_DELAY_NS));
        audio_track.extend(el_uint(ID_SEEK_PRE_ROLL, OPUS_SEEK_PREROLL_NS));
        audio_track.extend(el_master(ID_AUDIO, &audio));
        body.extend(el_master(ID_TRACK_ENTRY, &audio_track));
    }

    el_master(ID_TRACKS, &body)
}

fn build_opus_head() -> [u8; 19] {
    let mut head = [0_u8; 19];
    head[..8].copy_from_slice(b"OpusHead");
    head[8] = 1;
    head[9] = 2;
    head[10..12].copy_from_slice(&OPUS_PRE_SKIP.to_le_bytes());
    head[12..16].copy_from_slice(&48_000_u32.to_le_bytes());
    head[16..18].copy_from_slice(&0_i16.to_le_bytes());
    head[18] = 0;
    head
}

fn build_cues_element(cues: &[CueEntry]) -> Vec<u8> {
    let mut body = Vec::new();
    for entry in cues {
        let mut pos = Vec::new();
        pos.extend(el_uint(ID_CUE_TRACK, 1));
        pos.extend(el_uint(ID_CUE_CLUSTER_POSITION, entry.cluster_pos));

        let mut point = Vec::new();
        point.extend(el_uint(ID_CUE_TIME, entry.time_ms));
        point.extend(el_master(ID_CUE_TRACK_POSITIONS, &pos));

        body.extend(el_master(ID_CUE_POINT, &point));
    }
    el_master(ID_CUES, &body)
}

fn build_seek_head_slot(info_pos: u64, tracks_pos: u64, cues_pos: u64) -> Result<Vec<u8>, String> {
    let mut entries = Vec::new();
    for (id, pos) in [
        (ID_INFO, info_pos),
        (ID_TRACKS, tracks_pos),
        (ID_CUES, cues_pos),
    ] {
        let mut seek = Vec::new();
        seek.extend(el_bytes(ID_SEEK_ID, &encode_id(id)));
        seek.extend(el_uint(ID_SEEK_POSITION, pos));
        entries.extend(el_master(ID_SEEK, &seek));
    }
    let mut slot = el_master(ID_SEEK_HEAD, &entries);
    if slot.len() > SEEK_HEAD_SLOT_LEN {
        return Err("WebM SeekHead exceeded reserved header slot".to_string());
    }
    let remaining = SEEK_HEAD_SLOT_LEN - slot.len();
    if remaining == 1 {
        return Err("WebM SeekHead padding cannot encode 1-byte Void".to_string());
    }
    if remaining >= 2 {
        let void_payload = remaining - 2;
        slot.push(ID_VOID as u8);
        slot.push(0x80 | void_payload as u8);
        slot.resize(SEEK_HEAD_SLOT_LEN, 0);
    }
    Ok(slot)
}

fn encode_id(id: u32) -> Vec<u8> {
    let bytes = id.to_be_bytes();
    let start = bytes.iter().position(|byte| *byte != 0).unwrap_or(3);
    bytes[start..].to_vec()
}

pub(super) fn encode_vint_size(value: u64) -> Vec<u8> {
    for width in 1..=8_usize {
        let shift = 7 * width;
        let max_val = (1_u64 << shift) - 2;
        if value <= max_val {
            let encoded = (1_u64 << shift) | value;
            let bytes = encoded.to_be_bytes();
            return bytes[8 - width..].to_vec();
        }
    }
    encode_vint_size_8(value).to_vec()
}

fn encode_vint_size_8(value: u64) -> [u8; 8] {
    (0x0100_0000_0000_0000_u64 | value).to_be_bytes()
}

fn encode_uint(value: u64) -> Vec<u8> {
    if value == 0 {
        return vec![0];
    }
    let bytes = value.to_be_bytes();
    let start = bytes.iter().position(|byte| *byte != 0).unwrap_or(7);
    bytes[start..].to_vec()
}

fn el_bytes(id: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = encode_id(id);
    out.extend(encode_vint_size(payload.len() as u64));
    out.extend_from_slice(payload);
    out
}

fn el_uint(id: u32, value: u64) -> Vec<u8> {
    el_bytes(id, &encode_uint(value))
}

fn el_float64(id: u32, value: f64) -> Vec<u8> {
    el_bytes(id, &value.to_be_bytes())
}

fn el_string(id: u32, value: &str) -> Vec<u8> {
    el_bytes(id, value.as_bytes())
}

fn el_master(id: u32, body: &[u8]) -> Vec<u8> {
    el_bytes(id, body)
}

fn write_all<W: Write>(writer: &mut W, bytes: &[u8]) -> Result<(), String> {
    writer
        .write_all(bytes)
        .map_err(|error| format!("could not write WebM output: {error}"))
}

fn stream_pos<W: Seek>(writer: &mut W) -> Result<u64, String> {
    writer
        .stream_position()
        .map_err(|error| format!("could not read WebM output position: {error}"))
}

fn seek_to<W: Seek>(writer: &mut W, pos: u64) -> Result<(), String> {
    writer
        .seek(SeekFrom::Start(pos))
        .map(|_| ())
        .map_err(|error| format!("could not seek WebM output: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn read_vint(data: &[u8], offset: usize, strip_marker: bool) -> (u64, usize) {
        let first = data[offset];
        let width = first.leading_zeros() as usize + 1;
        let mask = if strip_marker {
            (0xFF_u16 >> width) as u8
        } else {
            0xFF
        };
        let mut value = u64::from(first & mask);
        for index in 1..width {
            value = (value << 8) | u64::from(data[offset + index]);
        }
        (value, offset + width)
    }

    #[test]
    fn vint_size_encoding_handles_boundaries_without_unknown_sentinel() {
        assert_eq!(encode_vint_size(0), vec![0x80]);
        assert_eq!(encode_vint_size(126), vec![0xFE]);
        assert_eq!(encode_vint_size(127), vec![0x40, 0x7F]);
        assert_eq!(encode_vint_size(16_382), vec![0x7F, 0xFE]);
        assert_eq!(encode_vint_size(16_383), vec![0x20, 0x3F, 0xFF]);
    }

    #[test]
    fn muxer_writes_valid_header_seek_head_duration_clusters_and_cues() {
        let mut cursor = Cursor::new(Vec::<u8>::new());
        let mut muxer = WebmMuxer::new(
            &mut cursor,
            WebmConfig {
                width: 64,
                height: 36,
                fps: 10,
                has_audio: true,
            },
        )
        .unwrap();
        muxer.write_video_packet(0, true, &[1, 2, 3, 4]).unwrap();
        muxer.write_audio_packet(0, &[9, 9]).unwrap();
        muxer.write_video_packet(100, false, &[5, 6]).unwrap();
        muxer.write_video_packet(31_000, false, &[7, 8]).unwrap();
        muxer.write_video_packet(31_100, true, &[10, 11]).unwrap();
        muxer.finish(31_200).unwrap();

        let bytes = cursor.into_inner();
        let (ebml_id, pos) = read_vint(&bytes, 0, false);
        assert_eq!(ebml_id, u64::from(ID_EBML));
        let (ebml_size, body_start) = read_vint(&bytes, pos, true);
        let ebml_body = &bytes[body_start..body_start + ebml_size as usize];
        assert!(ebml_body.windows(4).any(|window| window == b"webm"));

        let seg_pos = body_start + ebml_size as usize;
        let (seg_id, pos) = read_vint(&bytes, seg_pos, false);
        assert_eq!(seg_id, u64::from(ID_SEGMENT));
        let (seg_size, seg_data_start) = read_vint(&bytes, pos, true);
        assert_eq!(seg_data_start + seg_size as usize, bytes.len());

        let (seek_head_id, pos) = read_vint(&bytes, seg_data_start, false);
        assert_eq!(seek_head_id, u64::from(ID_SEEK_HEAD));
        let (seek_head_size, seek_body_start) = read_vint(&bytes, pos, true);
        assert!(seek_body_start + seek_head_size as usize <= seg_data_start + SEEK_HEAD_SLOT_LEN);

        let mut cluster_offsets = Vec::new();
        let mut cursor_pos = seg_data_start;
        let mut found_duration = None;
        while cursor_pos < bytes.len() {
            let (id, next) = read_vint(&bytes, cursor_pos, false);
            let (size, data_start) = read_vint(&bytes, next, true);
            if id == u64::from(ID_CLUSTER) {
                cluster_offsets.push((cursor_pos - seg_data_start) as u64);
            }
            if id == u64::from(ID_INFO) {
                let mut info_pos = data_start;
                let info_end = data_start + size as usize;
                while info_pos < info_end {
                    let (field_id, field_next) = read_vint(&bytes, info_pos, false);
                    let (field_size, field_data) = read_vint(&bytes, field_next, true);
                    if field_id == u64::from(ID_DURATION) {
                        let raw: [u8; 8] = bytes[field_data..field_data + 8].try_into().unwrap();
                        found_duration = Some(f64::from_be_bytes(raw));
                    }
                    info_pos = field_data + field_size as usize;
                }
            }
            cursor_pos = data_start + size as usize;
        }
        assert_eq!(found_duration, Some(31_200.0));
        assert_eq!(cluster_offsets.len(), 3);
    }
}
