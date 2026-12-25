use super::instant_replay::{MediaSinkGuard, create_fmp4_sink, set_pcm_input};
use super::recorder_types::RecorderError;
use crate::mf::{attribute_error, create_attributes, create_video_type};
use std::borrow::Cow;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use windows::Win32::Media::MediaFoundation::{
    IMFByteStream, IMFClockStateSink_Impl, IMFMediaSink, IMFMediaType, IMFPresentationClock,
    IMFSampleGrabberSinkCallback, IMFSampleGrabberSinkCallback_Impl, IMFSinkWriter,
    IMFSinkWriterEx, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG4_CURRENT_SAMPLE_ENTRY,
    MF_MT_MPEG4_SAMPLE_DESCRIPTION, MF_SAMPLEGRABBERSINK_IGNORE_CLOCK,
    MF_SINK_WRITER_DISABLE_THROTTLING, MFCreateMemoryBuffer, MFCreateSample,
    MFCreateSampleGrabberSinkActivate, MFCreateSinkWriterFromMediaSink,
    MFSampleExtension_CleanPoint, MFT_CATEGORY_VIDEO_ENCODER,
};
use windows::core::{GUID, Interface, Ref, implement};

const HVC1_SUBTYPE: GUID = GUID::from_u128(0x31637668_0000_0010_8000_00aa00389b71);
const NAL_VPS: u8 = 32;
const NAL_SPS: u8 = 33;
const NAL_PPS: u8 = 34;
const NAL_ACCESS_UNIT_DELIMITER: u8 = 35;
const RANDOM_ACCESS_NALS: std::ops::RangeInclusive<u8> = 16..=21;
const MAIN_PROFILE: u8 = 1;
const PROFILE_TIER_LEVEL: std::ops::Range<usize> = 3..15;

struct EncodedFrame {
    timestamp: i64,
    duration: i64,
    keyframe: bool,
    data: Vec<u8>,
}

const MAX_BUFFERED_HEVC_FRAMES: usize = 256;

#[implement(IMFSampleGrabberSinkCallback)]
struct FrameCollector {
    frames: SyncSender<EncodedFrame>,
}

fn enqueue_encoded_frame(
    sender: &SyncSender<EncodedFrame>,
    frame: EncodedFrame,
) -> windows::core::Result<()> {
    match sender.try_send(frame) {
        Ok(()) | Err(TrySendError::Disconnected(_)) => Ok(()),
        Err(TrySendError::Full(_)) => Err(windows::core::Error::from(
            windows::Win32::Foundation::E_OUTOFMEMORY,
        )),
    }
}

impl IMFClockStateSink_Impl for FrameCollector_Impl {
    fn OnClockStart(&self, _system_time: i64, _start_offset: i64) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnClockStop(&self, _system_time: i64) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnClockPause(&self, _system_time: i64) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnClockRestart(&self, _system_time: i64) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnClockSetRate(&self, _system_time: i64, _rate: f32) -> windows::core::Result<()> {
        Ok(())
    }
}

impl IMFSampleGrabberSinkCallback_Impl for FrameCollector_Impl {
    fn OnSetPresentationClock(
        &self,
        _clock: Ref<'_, IMFPresentationClock>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnProcessSample(
        &self,
        _major_type: *const GUID,
        _flags: u32,
        timestamp: i64,
        duration: i64,
        buffer: *const u8,
        size: u32,
    ) -> windows::core::Result<()> {
        if buffer.is_null() || size == 0 {
            return Ok(());
        }
        let stream = unsafe { std::slice::from_raw_parts(buffer, size as usize) };
        let (data, keyframe) = length_prefixed_frame(stream);
        enqueue_encoded_frame(
            &self.frames,
            EncodedFrame {
                timestamp,
                duration,
                keyframe,
                data,
            },
        )
    }

    fn OnShutdown(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

pub(super) struct HevcFrames(Receiver<EncodedFrame>);

pub(super) fn create_frame_sink(
    output_type: &IMFMediaType,
) -> Result<(MediaSinkGuard, HevcFrames), RecorderError> {
    let (sender, receiver) = std::sync::mpsc::sync_channel(MAX_BUFFERED_HEVC_FRAMES);
    let callback: IMFSampleGrabberSinkCallback = FrameCollector { frames: sender }.into();
    let sink: IMFMediaSink = unsafe {
        MFCreateSampleGrabberSinkActivate(output_type, &callback).and_then(|activate| {
            activate.SetUINT32(&MF_SAMPLEGRABBERSINK_IGNORE_CLOCK, 1)?;
            activate.ActivateObject()
        })
    }
    .map_err(|error| hevc_error("create the HEVC frame sink", error))?;
    Ok((MediaSinkGuard::new(sink), HevcFrames(receiver)))
}

pub(super) struct HevcMuxer {
    writer: IMFSinkWriter,
    _sink: MediaSinkGuard,
    video_stream_index: u32,
    audio_stream_index: Option<u32>,
    frames: HevcFrames,
}

impl HevcMuxer {
    pub(super) fn open(
        byte_stream: &IMFByteStream,
        encoder: &IMFSinkWriter,
        frames: HevcFrames,
        size: (u32, u32),
        frame_rate: u32,
        audio_type: Option<&IMFMediaType>,
    ) -> Result<Self, RecorderError> {
        let description = sample_description(&encoder_sequence_header(encoder)?, size)?;
        let video_type = create_video_type(HVC1_SUBTYPE, size.0, size.1, frame_rate, 1, None)?;
        unsafe {
            video_type
                .SetBlob(&MF_MT_MPEG4_SAMPLE_DESCRIPTION, &description)
                .map_err(attribute_error)?;
            video_type
                .SetUINT32(&MF_MT_MPEG4_CURRENT_SAMPLE_ENTRY, 0)
                .map_err(attribute_error)?;
        }

        let (sink, video_stream_index, audio_stream_index) =
            create_fmp4_sink(byte_stream, &video_type, audio_type)?;
        let attributes = create_attributes(1)?;
        let writer = unsafe {
            attributes
                .SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)
                .map_err(attribute_error)?;
            MFCreateSinkWriterFromMediaSink(sink.as_ref(), &attributes)
                .map_err(|error| hevc_error("create the HEVC replay writer", error))?
        };
        unsafe { writer.SetInputMediaType(video_stream_index, &video_type, None) }
            .map_err(|error| hevc_error("configure the HEVC replay writer", error))?;
        if let Some(index) = audio_stream_index {
            set_pcm_input(&writer, index)?;
        }
        unsafe { writer.BeginWriting() }
            .map_err(|error| hevc_error("begin the HEVC replay", error))?;

        Ok(Self {
            writer,
            _sink: sink,
            video_stream_index,
            audio_stream_index,
            frames,
        })
    }

    pub(super) fn writer(&self) -> &IMFSinkWriter {
        &self.writer
    }

    pub(super) fn audio_stream_index(&self) -> Option<u32> {
        self.audio_stream_index
    }

    pub(super) fn write_encoded_frames(&self) -> Result<(), RecorderError> {
        self.frames.0.try_iter().try_for_each(|frame| {
            self.write_frame(&frame)
                .map_err(|error| hevc_error("write an HEVC replay frame", error))
        })
    }

    fn write_frame(&self, frame: &EncodedFrame) -> windows::core::Result<()> {
        if frame.data.is_empty() {
            return Ok(());
        }
        let length = frame.data.len() as u32;
        unsafe {
            let buffer = MFCreateMemoryBuffer(length)?;
            let mut target = std::ptr::null_mut();
            buffer.Lock(&mut target, None, None)?;
            if target.is_null() {
                let _ = buffer.Unlock();
                return Err(windows::core::Error::from(
                    windows::Win32::Foundation::E_POINTER,
                ));
            }
            std::ptr::copy_nonoverlapping(frame.data.as_ptr(), target, frame.data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(length)?;

            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(frame.timestamp)?;
            sample.SetSampleDuration(frame.duration)?;
            sample.SetUINT32(&MFSampleExtension_CleanPoint, u32::from(frame.keyframe))?;
            self.writer.WriteSample(self.video_stream_index, &sample)
        }
    }

    pub(super) fn finish(self) {
        let _ = self.write_encoded_frames();
        let _ = unsafe { self.writer.Finalize() };
    }
}

fn hevc_error(action: &str, error: impl std::fmt::Display) -> RecorderError {
    RecorderError::capture(format!("Failed to {action}: {error}"))
}

fn encoder_sequence_header(encoder: &IMFSinkWriter) -> Result<Vec<u8>, RecorderError> {
    let read = || -> windows::core::Result<Option<Vec<u8>>> {
        let encoder: IMFSinkWriterEx = encoder.cast()?;
        for index in 0.. {
            let mut category = GUID::zeroed();
            let mut transform = None;
            unsafe {
                encoder.GetTransformForStream(0, index, Some(&mut category), &mut transform)?;
            }
            let Some(transform) = transform.filter(|_| category == MFT_CATEGORY_VIDEO_ENCODER)
            else {
                continue;
            };
            let output_type = unsafe { transform.GetOutputCurrentType(0) }?;
            let size = unsafe { output_type.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) }?;
            let mut header = vec![0; size as usize];
            unsafe { output_type.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None) }?;
            return Ok(Some(header));
        }
        Ok(None)
    };
    read()
        .map_err(|error| hevc_error("read the HEVC encoder header", error))?
        .ok_or_else(|| RecorderError::capture("The HEVC encoder is missing from the replay writer"))
}

fn nal_units(stream: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = after_start_code(stream);
    std::iter::from_fn(move || {
        let current = rest?;
        let end = start_code(current).unwrap_or(current.len());
        rest = after_start_code(&current[end..]);
        let trailing = current[..end]
            .iter()
            .rev()
            .take_while(|&&byte| byte == 0)
            .count();
        Some(&current[..end - trailing])
    })
    .filter(|unit| unit.len() > 2)
}

fn start_code(stream: &[u8]) -> Option<usize> {
    stream.windows(3).position(|window| window == [0, 0, 1])
}

fn after_start_code(stream: &[u8]) -> Option<&[u8]> {
    start_code(stream).map(|position| &stream[position + 3..])
}

fn nal_type(unit: &[u8]) -> u8 {
    (unit[0] >> 1) & 0x3f
}

fn length_prefixed_frame(stream: &[u8]) -> (Vec<u8>, bool) {
    let mut data = Vec::with_capacity(stream.len() + 16);
    let mut keyframe = false;
    for unit in nal_units(stream) {
        let kind = nal_type(unit);
        if (NAL_VPS..=NAL_ACCESS_UNIT_DELIMITER).contains(&kind) {
            continue;
        }
        keyframe |= RANDOM_ACCESS_NALS.contains(&kind);
        data.extend((unit.len() as u32).to_be_bytes());
        data.extend(unit);
    }
    (data, keyframe)
}

fn without_emulation_prevention(unit: &[u8]) -> Cow<'_, [u8]> {
    if !unit.windows(3).any(|window| window == [0, 0, 3]) {
        return Cow::Borrowed(unit);
    }
    let mut zeros = 0;
    let bytes = unit
        .iter()
        .copied()
        .filter(|&byte| {
            let inserted = zeros >= 2 && byte == 3;
            zeros = if byte == 0 { zeros + 1 } else { 0 };
            !inserted
        })
        .collect();
    Cow::Owned(bytes)
}

fn decoder_configuration(header: &[u8]) -> Option<Vec<u8>> {
    let parameter_set = |kind| nal_units(header).find(|unit| nal_type(unit) == kind);
    let sets = [NAL_VPS, NAL_SPS, NAL_PPS].map(|kind| Some((kind, parameter_set(kind)?)));
    let [Some(vps), Some(sps), Some(pps)] = sets else {
        return None;
    };
    let sequence = without_emulation_prevention(sps.1);
    let profile_tier_level = sequence.get(PROFILE_TIER_LEVEL)?;
    if profile_tier_level[0] & 0x1f != MAIN_PROFILE {
        return None;
    }
    let temporal_layers = ((sequence[2] >> 1) & 0x07) + 1;
    let temporal_nesting = sequence[2] & 0x01;

    let mut configuration = vec![1];
    configuration.extend(profile_tier_level);
    configuration.extend([0xf0, 0x00, 0xfc, 0xfd, 0xf8, 0xf8, 0x00, 0x00]);
    configuration.push((temporal_layers << 3) | (temporal_nesting << 2) | 0x03);
    configuration.push(3);
    for (kind, unit) in [vps, sps, pps] {
        configuration.extend([0x80 | kind, 0, 1]);
        configuration.extend(u16::try_from(unit.len()).ok()?.to_be_bytes());
        configuration.extend(unit);
    }
    Some(configuration)
}

fn mp4_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut bytes = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
    bytes.extend(kind);
    bytes.extend(payload);
    bytes
}

fn sample_description(header: &[u8], size: (u32, u32)) -> Result<Vec<u8>, RecorderError> {
    let invalid = || RecorderError::capture("The HEVC encoder did not provide a usable header");
    let configuration = decoder_configuration(header).ok_or_else(invalid)?;
    let width = u16::try_from(size.0).map_err(|_| invalid())?;
    let height = u16::try_from(size.1).map_err(|_| invalid())?;

    let mut entry = vec![0, 0, 0, 0, 0, 0, 0, 1];
    entry.extend([0; 16]);
    entry.extend(width.to_be_bytes());
    entry.extend(height.to_be_bytes());
    entry.extend([0, 0x48, 0, 0, 0, 0x48, 0, 0, 0, 0, 0, 0, 0, 1]);
    entry.extend([0; 32]);
    entry.extend([0, 0x18, 0xff, 0xff]);
    entry.extend(mp4_box(b"hvcC", &configuration));

    let mut descriptions = vec![0, 0, 0, 0, 0, 0, 0, 1];
    descriptions.extend(mp4_box(b"hvc1", &entry));
    Ok(mp4_box(b"stsd", &descriptions))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VPS: &[u8] = &[0x40, 0x01, 0x0c, 0x01, 0xff];
    const SPS: &[u8] = &[
        0x42, 0x01, 0x01, 0x01, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 0x78, 0xa0, 0x02,
    ];
    const PPS: &[u8] = &[0x44, 0x01, 0xc1, 0xf7];
    const KEYFRAME: &[u8] = &[0x26, 0x01, 0xaf, 0x10];
    const DELTA: &[u8] = &[0x02, 0x01, 0xd0, 0x20, 0x30];

    fn annex_b(units: &[&[u8]]) -> Vec<u8> {
        units
            .iter()
            .flat_map(|unit| [&[0, 0, 0, 1], *unit].concat())
            .collect()
    }

    #[test]
    fn frames_become_length_prefixed_without_parameter_sets() {
        let (data, keyframe) =
            length_prefixed_frame(&annex_b(&[&[0x46, 0x01, 0x10], VPS, SPS, PPS, KEYFRAME]));
        assert!(keyframe);
        assert_eq!(data, [&[0, 0, 0, 4], KEYFRAME].concat());

        let (data, keyframe) = length_prefixed_frame(&annex_b(&[DELTA, DELTA]));
        assert!(!keyframe);
        assert_eq!(data, [&[0, 0, 0, 5], DELTA, &[0, 0, 0, 5], DELTA].concat());
    }

    #[test]
    fn decoder_configuration_describes_the_encoder_parameter_sets() {
        let configuration = decoder_configuration(&annex_b(&[VPS, SPS, PPS])).expect("hvcC");
        assert_eq!(
            configuration[..13],
            [1, 0x01, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 0x78]
        );
        assert_eq!(configuration[21..23], [0x0f, 3]);
        assert_eq!(configuration[23..28], [0xa0, 0, 1, 0, VPS.len() as u8]);
        assert!(configuration.ends_with(PPS));
    }

    #[test]
    fn unusable_encoder_headers_are_rejected() {
        let mut main_10 = SPS.to_vec();
        main_10[3] = 2;
        assert!(decoder_configuration(&[]).is_none());
        assert!(decoder_configuration(&annex_b(&[VPS, SPS])).is_none());
        assert!(decoder_configuration(&annex_b(&[VPS, &main_10, PPS])).is_none());
        assert!(sample_description(&annex_b(&[VPS, SPS, PPS]), (70_000, 1_080)).is_err());
    }

    #[test]
    fn sample_description_wraps_the_configuration_in_an_hvc1_entry() {
        let description =
            sample_description(&annex_b(&[VPS, SPS, PPS]), (3_440, 1_440)).expect("stsd");
        assert_eq!(description[..4], (description.len() as u32).to_be_bytes());
        assert_eq!(&description[4..8], b"stsd");
        assert_eq!(&description[20..24], b"hvc1");
        assert_eq!(description[48..52], [0x0d, 0x70, 0x05, 0xa0]);
        assert_eq!(&description[106..110], b"hvcC");
    }

    #[test]
    fn frame_queue_returns_out_of_memory_when_full() {
        let (sender, _receiver) = std::sync::mpsc::sync_channel(1);
        let frame = || EncodedFrame {
            timestamp: 0,
            duration: 1,
            keyframe: true,
            data: vec![1, 2, 3],
        };
        assert!(enqueue_encoded_frame(&sender, frame()).is_ok());
        let error = enqueue_encoded_frame(&sender, frame()).unwrap_err();
        assert_eq!(error.code(), windows::Win32::Foundation::E_OUTOFMEMORY);
    }
}
