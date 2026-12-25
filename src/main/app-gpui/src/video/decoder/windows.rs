use super::*;

use windows::core::{Interface, GUID, HSTRING, PCWSTR};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
#[cfg(test)]
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VT_I8;

const UNITS_PER_SECOND: f64 = 10_000_000.0;
const FORWARD_SEEK_THRESHOLD_HNS: i64 = (UNITS_PER_SECOND as i64) * 4;
const PREFETCH_QUEUE_CAPACITY: usize = 6;
const FRAME_POOL_CAPACITY: usize = 10;

struct DxvaContext {
    _device: ID3D11Device,
    manager: IMFDXGIDeviceManager,
}

unsafe fn create_dxva_context() -> Option<DxvaContext> {
    let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let mut device = None;
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        windows::Win32::Foundation::HMODULE::default(),
        flags,
        Some(&feature_levels),
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        None,
    )
    .ok()?;
    let device = device?;
    if let Ok(multithread) = device.cast::<ID3D10Multithread>() {
        let _ = multithread.SetMultithreadProtected(true);
    }
    let mut reset_token = 0u32;
    let mut manager = None;
    MFCreateDXGIDeviceManager(&mut reset_token, &mut manager).ok()?;
    let manager = manager?;
    manager.ResetDevice(&device, reset_token).ok()?;
    Some(DxvaContext {
        _device: device,
        manager,
    })
}

pub fn run(
    path: PathBuf,
    initial_max_decode_size: Option<(u32, u32)>,
    commands: Receiver<Command>,
    info_tx: smol::channel::Sender<Option<VideoInfo>>,
) {
    unsafe {
        let _com = crate::video::ComGuard::init();
        if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
            let _ = info_tx.try_send(None);
            return;
        }

        let pool = crate::video::frame_pool::FramePool::new(FRAME_POOL_CAPACITY);
        let Some((mut reader, info, initial_frame)) =
            open_reader_with_fallback(&path, &pool, initial_max_decode_size)
        else {
            let _ = info_tx.try_send(None);
            let _ = MFShutdown();
            return;
        };

        let _ = info_tx.try_send(Some(info));
        if !info.is_valid() {
            drop(reader);
            let _ = MFShutdown();
            return;
        }

        let mut cursor = DecodeCursor {
            stream_start: None,
            current: initial_frame,
            next: None,
            lookahead: std::collections::VecDeque::new(),
        };
        let preview_pool = crate::video::frame_pool::FramePool::new(FRAME_POOL_CAPACITY);
        let mut max_decode_size = initial_max_decode_size;
        let mut playback_active = false;
        let mut prefetch_eof = false;
        loop {
            let command = if playback_active
                && !prefetch_eof
                && cursor.lookahead.len() < PREFETCH_QUEUE_CAPACITY
                && cursor.current.is_some()
            {
                match commands.try_recv() {
                    Ok(command) => command,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        if !reader.prefetch_next(info, &mut cursor, &pool) {
                            prefetch_eof = true;
                        }
                        continue;
                    }
                }
            } else {
                match commands.recv() {
                    Ok(command) => command,
                    Err(_) => break,
                }
            };
            let FrameCommand {
                position,
                reply,
                cancelled,
                superseded,
                abandoned,
            } = match command {
                Command::Frame(frame) => frame,
                Command::ReleaseFrames => {
                    cursor.clear();
                    pool.clear();
                    preview_pool.clear();
                    prefetch_eof = false;
                    continue;
                }
                Command::SetMaxDecodeSize(next) => {
                    max_decode_size = next;
                    continue;
                }
                Command::SetPlaybackActive(active) => {
                    playback_active = active;
                    if active {
                        prefetch_eof = false;
                    }
                    continue;
                }
            };
            let is_interrupted = || {
                abandoned.is_closed()
                    || cancelled.as_ref().is_some_and(FrameCancellation::is_closed)
                    || superseded
                        .as_ref()
                        .is_some_and(FrameCancellation::is_closed)
            };
            if is_interrupted() {
                reply.send(None);
                continue;
            }
            let (time, explicit_size) = match position {
                FramePosition::First => (0.0, None),
                FramePosition::Time(time, size) => (time, size),
            };
            let target_size = match explicit_size {
                Some((width, height))
                    if width > 0 && height > 0 && (width, height) != (info.width, info.height) =>
                {
                    Some((width, height))
                }
                Some(_) => None,
                None => preview_decode_size(info.width, info.height, max_decode_size),
            };
            if target_size != reader.output_size
                && reader.try_reconfigure_output_size(&path, info, target_size)
            {
                cursor.clear();
                preview_pool.clear();
            }
            let frame = reader
                .read_frame(&path, time, info, &mut cursor, &pool, &is_interrupted)
                .map(|frame| match target_size {
                    Some((width, height)) if (width, height) != (frame.width, frame.height) => {
                        downscale_bgra_frame(&frame, width, height, &preview_pool)
                    }
                    _ => frame,
                });
            prefetch_eof = false;
            reply.send(frame);
        }

        drop(reader);
        let _ = MFShutdown();
    }
}

struct ActiveReader {
    source: IMFSourceReader,
    dxva: Option<DxvaContext>,
    output_size: Option<(u32, u32)>,
    failed_output_size: Option<(u32, u32)>,
    frame_info: VideoInfo,
    hardware: bool,
}

impl ActiveReader {
    unsafe fn try_reconfigure_output_size(
        &mut self,
        path: &Path,
        info: VideoInfo,
        target_size: Option<(u32, u32)>,
    ) -> bool {
        let resolved = target_size
            .map(|limit| resolve_decode_dimensions(info.width, info.height, Some(limit)));
        let requested = resolved.filter(|&size| size != (info.width, info.height));
        if self.output_size == requested {
            return false;
        }
        if requested.is_some() && self.failed_output_size == requested {
            return false;
        }
        let dxva = if self.hardware {
            self.dxva.as_ref()
        } else {
            None
        };
        if let Some((source, frame_info)) =
            open_reader_with_mode(path, self.hardware, dxva, requested)
        {
            self.source = source;
            self.output_size = requested;
            self.failed_output_size = None;
            self.frame_info = frame_info;
            return true;
        }
        self.failed_output_size = requested;
        false
    }

    unsafe fn prefetch_next(
        &mut self,
        info: VideoInfo,
        cursor: &mut DecodeCursor,
        pool: &crate::video::frame_pool::FramePool,
    ) -> bool {
        let mut frame_info = if self.frame_info.is_valid() {
            self.frame_info
        } else {
            info
        };
        let mut stream_flags = 0u32;
        let mut timestamp = 0i64;
        let mut sample: Option<IMFSample> = None;
        if self
            .source
            .ReadSample(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                0,
                None,
                Some(&mut stream_flags),
                Some(&mut timestamp),
                Some(&mut sample),
            )
            .is_err()
        {
            return false;
        }
        if stream_flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return false;
        }
        if stream_flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            let updated = describe(&self.source);
            if updated.is_valid() {
                frame_info = updated;
                self.frame_info = updated;
            }
        }
        if stream_flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return false;
        }
        let Some(sample) = sample else {
            return true;
        };
        let Some(frame) = copy_sample(&sample, frame_info, pool) else {
            return false;
        };
        cursor.lookahead.push_back(TimedFrame { timestamp, frame });
        true
    }

    unsafe fn read_frame(
        &mut self,
        path: &Path,
        time: f64,
        info: VideoInfo,
        cursor: &mut DecodeCursor,
        pool: &crate::video::frame_pool::FramePool,
        is_interrupted: &dyn Fn() -> bool,
    ) -> Option<DecodedFrame> {
        if !self.frame_info.is_valid() {
            self.frame_info = info;
        }
        let frame = read_frame(
            &self.source,
            time,
            info,
            &mut self.frame_info,
            cursor,
            pool,
            is_interrupted,
        );
        if frame.is_some() || is_interrupted() || !self.hardware {
            return frame;
        }
        let (source, mut sw_info, cleared_output_size) =
            match open_reader_with_mode(path, false, None, self.output_size) {
                Some((source, sw_info)) => (source, sw_info, None),
                None if self.output_size.is_some() => {
                    let (source, sw_info) = open_reader_with_mode(path, false, None, None)?;
                    (source, sw_info, self.output_size)
                }
                None => return None,
            };
        if let Some(failed) = cleared_output_size {
            self.output_size = None;
            self.failed_output_size = Some(failed);
        }
        self.source = source;
        self.dxva = None;
        self.frame_info = sw_info;
        self.hardware = false;
        cursor.clear();
        let frame = read_frame(
            &self.source,
            time,
            info,
            &mut sw_info,
            cursor,
            pool,
            is_interrupted,
        );
        self.frame_info = sw_info;
        frame
    }
}

unsafe fn open_reader_with_fallback(
    path: &Path,
    pool: &crate::video::frame_pool::FramePool,
    initial_max_size: Option<(u32, u32)>,
) -> Option<(ActiveReader, VideoInfo, Option<TimedFrame>)> {
    let dxva = create_dxva_context();
    if let Some((source, mut info)) = open_reader_with_mode(path, true, dxva.as_ref(), None) {
        let desired = initial_max_size.and_then(|limit| {
            let resolved = resolve_decode_dimensions(info.width, info.height, Some(limit));
            (resolved != (info.width, info.height)).then_some(resolved)
        });
        let (source, output_size, frame_info) = match desired {
            Some(size) => match open_reader_with_mode(path, true, dxva.as_ref(), Some(size)) {
                Some((scaled_source, scaled_info)) => (scaled_source, Some(size), scaled_info),
                None => (source, None, info),
            },
            None => (source, None, info),
        };
        let mut probe_info = frame_info;
        let initial = info
            .is_valid()
            .then(|| probe_initial_frame(&source, &mut probe_info, pool))
            .flatten();
        if let Some(initial) = initial {
            if output_size.is_none() && probe_info.is_valid() {
                info = probe_info;
            }
            let reader = ActiveReader {
                source,
                dxva,
                output_size,
                failed_output_size: (output_size.is_none() && desired.is_some())
                    .then_some(desired)
                    .flatten(),
                frame_info: probe_info,
                hardware: true,
            };
            return Some((reader, info, Some(initial)));
        }
    }
    let (source, mut info) = open_reader_with_mode(path, false, None, None)?;
    let mut probe_info = info;
    let initial = info
        .is_valid()
        .then(|| probe_initial_frame(&source, &mut probe_info, pool))
        .flatten();
    if probe_info.is_valid() {
        info = probe_info;
    }
    let reader = ActiveReader {
        source,
        dxva: None,
        output_size: None,
        failed_output_size: None,
        frame_info: probe_info,
        hardware: false,
    };
    Some((reader, info, initial))
}

unsafe fn open_reader_with_mode(
    path: &Path,
    hardware: bool,
    dxva: Option<&DxvaContext>,
    scaled_size: Option<(u32, u32)>,
) -> Option<(IMFSourceReader, VideoInfo)> {
    let attributes = {
        let mut attributes: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attributes, 4).ok()?;
        let attributes = attributes?;
        attributes
            .SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
            .ok()?;
        if hardware {
            attributes
                .SetUINT32(&MF_SOURCE_READER_DISABLE_DXVA, 0)
                .ok()?;
            attributes
                .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
                .ok()?;
            if let Some(ctx) = dxva {
                let _ = attributes.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &ctx.manager);
            }
        } else {
            attributes
                .SetUINT32(&MF_SOURCE_READER_DISABLE_DXVA, 1)
                .ok()?;
        }
        attributes
    };

    let wide = HSTRING::from(path.as_os_str());
    let reader = MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), &attributes).ok()?;

    reader
        .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
        .ok()?;
    reader
        .SetStreamSelection(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, true)
        .ok()?;

    let output = MFCreateMediaType().ok()?;
    output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).ok()?;
    output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).ok()?;
    let native = reader
        .GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0)
        .ok()?;
    if let Some((width, height)) = scaled_size {
        let packed = (u64::from(width) << 32) | u64::from(height);
        output.SetUINT64(&MF_MT_FRAME_SIZE, packed).ok()?;
    } else if let Some(size) = visible_frame_size(&native) {
        output.SetUINT64(&MF_MT_FRAME_SIZE, size).ok()?;
    }
    reader
        .SetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &output)
        .ok()?;

    let info = describe(&reader);
    Some((reader, info))
}

unsafe fn visible_frame_size(media_type: &IMFMediaType) -> Option<u64> {
    let mut area = MFVideoArea::default();
    let bytes = std::slice::from_raw_parts_mut(
        std::ptr::from_mut(&mut area).cast::<u8>(),
        std::mem::size_of::<MFVideoArea>(),
    );
    media_type
        .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None)
        .ok()?;
    let width = u32::try_from(area.Area.cx)
        .ok()
        .filter(|&width| width > 0)?;
    let height = u32::try_from(area.Area.cy)
        .ok()
        .filter(|&height| height > 0)?;
    Some(u64::from(width) << 32 | u64::from(height))
}

unsafe fn probe_initial_frame(
    reader: &IMFSourceReader,
    info: &mut VideoInfo,
    pool: &crate::video::frame_pool::FramePool,
) -> Option<TimedFrame> {
    for _ in 0..32 {
        let mut stream_flags = 0u32;
        let mut timestamp = 0i64;
        let mut sample: Option<IMFSample> = None;
        reader
            .ReadSample(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                0,
                None,
                Some(&mut stream_flags),
                Some(&mut timestamp),
                Some(&mut sample),
            )
            .ok()?;
        if stream_flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return None;
        }
        if stream_flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            let updated = describe(reader);
            if updated.is_valid() {
                *info = updated;
            }
        }
        if stream_flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return None;
        }
        if let Some(sample) = sample {
            let frame = copy_sample(&sample, *info, pool)?;
            return Some(TimedFrame { timestamp, frame });
        }
    }
    None
}

unsafe fn describe(reader: &IMFSourceReader) -> VideoInfo {
    let mut info = VideoInfo::default();

    if let Ok(media_type) = reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
    {
        if let Ok(packed) = media_type.GetUINT64(&MF_MT_FRAME_SIZE) {
            info.width = (packed >> 32) as u32;
            info.height = (packed & 0xFFFF_FFFF) as u32;
        }
        if let Ok(packed) = media_type.GetUINT64(&MF_MT_FRAME_RATE) {
            let numerator = (packed >> 32) as u32;
            let denominator = (packed & 0xFFFF_FFFF) as u32;
            if denominator > 0 {
                info.frame_rate = numerator as f64 / denominator as f64;
            }
        }
    }

    if let Ok(value) =
        reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
    {
        let units = value.Anonymous.Anonymous.Anonymous.uhVal;
        info.duration = units as f64 / UNITS_PER_SECOND;
    }

    info
}

struct TimedFrame {
    timestamp: i64,
    frame: DecodedFrame,
}

#[derive(Default)]
struct DecodeCursor {
    stream_start: Option<i64>,
    current: Option<TimedFrame>,
    next: Option<TimedFrame>,
    lookahead: std::collections::VecDeque<TimedFrame>,
}

impl DecodeCursor {
    fn effective_position(&self, position: i64) -> i64 {
        self.stream_start
            .map_or(position, |floor| position.max(floor))
    }

    fn needs_seek(&self, position: i64) -> bool {
        let target = self.effective_position(position);
        self.current.as_ref().is_none_or(|current| {
            target < current.timestamp
                || target.saturating_sub(current.timestamp) > FORWARD_SEEK_THRESHOLD_HNS
        })
    }

    fn frame(&self) -> Option<DecodedFrame> {
        self.current
            .as_ref()
            .or(self.next.as_ref())
            .map(|frame| frame.frame.clone())
    }

    fn replace_current(&mut self, frame: Option<TimedFrame>) {
        self.current = frame;
    }

    fn replace_next(&mut self, frame: Option<TimedFrame>) {
        self.next = frame;
    }

    fn drain_lookahead(&mut self, position: i64, tolerance: i64) {
        let upper = position.saturating_add(tolerance);
        if self
            .next
            .as_ref()
            .is_some_and(|next| next.timestamp <= upper)
        {
            let next = self.next.take();
            self.current = next;
        }
        while let Some(front) = self.lookahead.front() {
            if front.timestamp <= upper {
                self.current = self.lookahead.pop_front();
            } else {
                if self.next.is_none() {
                    self.next = self.lookahead.pop_front();
                }
                break;
            }
        }
    }

    fn clear(&mut self) {
        self.replace_current(None);
        self.replace_next(None);
        self.lookahead.clear();
    }
}

unsafe fn set_reader_position(reader: &IMFSourceReader, position: i64) -> Option<()> {
    let mut variant = PROPVARIANT::default();
    {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_I8;
        inner.Anonymous.hVal = position;
    }
    reader.SetCurrentPosition(&GUID::zeroed(), &variant).ok()
}

unsafe fn read_frame(
    reader: &IMFSourceReader,
    time: f64,
    info: VideoInfo,
    frame_info: &mut VideoInfo,
    cursor: &mut DecodeCursor,
    pool: &crate::video::frame_pool::FramePool,
    is_interrupted: &dyn Fn() -> bool,
) -> Option<DecodedFrame> {
    const TIMESTAMP_TOLERANCE: i64 = 100;
    let position = (bounded_time(time, info) * UNITS_PER_SECOND).round() as i64;
    let mut effective = cursor.effective_position(position);
    let mut seeked_to_start = false;
    if cursor.needs_seek(position) {
        let seek_target = if cursor.stream_start.is_some_and(|floor| position <= floor) {
            seeked_to_start = true;
            0
        } else {
            seeked_to_start = position == 0;
            effective
        };
        set_reader_position(reader, seek_target)?;
        cursor.clear();
    }

    cursor.drain_lookahead(effective, TIMESTAMP_TOLERANCE);
    if cursor
        .next
        .as_ref()
        .is_some_and(|next| next.timestamp > effective.saturating_add(TIMESTAMP_TOLERANCE))
        || cursor.current.as_ref().is_some_and(|current| {
            current.timestamp >= effective.saturating_sub(TIMESTAMP_TOLERANCE)
                && current.timestamp <= effective.saturating_add(TIMESTAMP_TOLERANCE)
        })
    {
        return cursor.frame();
    }

    let mut candidate = None;
    let mut retried_tail = false;
    loop {
        if is_interrupted() {
            return None;
        }
        let mut stream_flags = 0u32;
        let mut timestamp = 0i64;
        let mut sample: Option<IMFSample> = None;
        reader
            .ReadSample(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                0,
                None,
                Some(&mut stream_flags),
                Some(&mut timestamp),
                Some(&mut sample),
            )
            .ok()?;

        if stream_flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return None;
        }
        if stream_flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            let updated = describe(reader);
            if updated.is_valid() {
                *frame_info = updated;
            }
        }
        if stream_flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            if let Some((timestamp, sample)) = candidate {
                let frame = copy_sample(&sample, *frame_info, pool)?;
                cursor.replace_current(Some(TimedFrame { timestamp, frame }));
                cursor.replace_next(None);
            } else if !retried_tail && cursor.frame().is_none() && info.duration > 0.0 {
                retried_tail = true;
                seeked_to_start = false;
                let tail = ((info.duration - 1.0 / info.frame_rate()).max(0.0) * UNITS_PER_SECOND)
                    .round() as i64;
                set_reader_position(reader, tail)?;
                cursor.clear();
                continue;
            }
            return cursor.frame();
        }
        let Some(sample) = sample else {
            continue;
        };
        if seeked_to_start && candidate.is_none() && cursor.current.is_none() {
            seeked_to_start = false;
            if timestamp > 0 {
                cursor.stream_start = Some(timestamp);
                effective = cursor.effective_position(position);
            }
        }
        if timestamp > effective.saturating_add(TIMESTAMP_TOLERANCE) {
            if let Some((timestamp, sample)) = candidate {
                let frame = copy_sample(&sample, *frame_info, pool)?;
                cursor.replace_current(Some(TimedFrame { timestamp, frame }));
            }
            let frame = copy_sample(&sample, *frame_info, pool)?;
            cursor.replace_next(Some(TimedFrame { timestamp, frame }));
            return cursor.frame();
        }
        if timestamp >= effective.saturating_sub(TIMESTAMP_TOLERANCE) {
            let frame = copy_sample(&sample, *frame_info, pool)?;
            cursor.replace_current(Some(TimedFrame { timestamp, frame }));
            cursor.replace_next(None);
            return cursor.frame();
        }
        candidate = Some((timestamp, sample));
    }
}

fn validate_row_bounds(
    first_row_offset: usize,
    buffer_len: usize,
    pitch: i32,
    row_bytes: usize,
    height: usize,
) -> bool {
    if row_bytes == 0 || height == 0 || pitch == 0 {
        return false;
    }
    let Ok(abs_pitch) = usize::try_from(pitch.unsigned_abs()) else {
        return false;
    };
    if abs_pitch < row_bytes {
        return false;
    }
    let Some(span) = (height - 1).checked_mul(abs_pitch) else {
        return false;
    };
    let Some(first_row_end) = first_row_offset.checked_add(row_bytes) else {
        return false;
    };
    if pitch > 0 {
        return first_row_offset
            .checked_add(span)
            .and_then(|last_row_start| last_row_start.checked_add(row_bytes))
            .is_some_and(|end| end <= buffer_len);
    }
    first_row_end <= buffer_len && first_row_offset >= span
}

unsafe fn copy_sample(
    sample: &IMFSample,
    info: VideoInfo,
    pool: &crate::video::frame_pool::FramePool,
) -> Option<DecodedFrame> {
    let buffer = sample.ConvertToContiguousBuffer().ok()?;
    let stride = i32::try_from(info.width.checked_mul(4)?).ok()?;

    if let Ok(two_d) = buffer.cast::<IMF2DBuffer2>() {
        let mut scanline = std::ptr::null_mut();
        let mut pitch = 0i32;
        let mut start = std::ptr::null_mut();
        let mut length = 0u32;
        if two_d
            .Lock2DSize(
                MF2DBuffer_LockFlags_Read,
                &mut scanline,
                &mut pitch,
                &mut start,
                &mut length,
            )
            .is_ok()
        {
            let frame = copy_rows(start, length as usize, scanline, pitch, info, pool);
            let _ = two_d.Unlock2D();
            return frame;
        }
    }

    let mut data = std::ptr::null_mut();
    let mut max_length = 0u32;
    let mut current_length = 0u32;
    buffer
        .Lock(&mut data, Some(&mut max_length), Some(&mut current_length))
        .ok()?;
    let frame = copy_rows(data, current_length as usize, data, stride, info, pool);
    let _ = buffer.Unlock();
    frame
}

unsafe fn copy_rows(
    buffer_start: *const u8,
    buffer_len: usize,
    scanline: *const u8,
    pitch: i32,
    info: VideoInfo,
    pool: &crate::video::frame_pool::FramePool,
) -> Option<DecodedFrame> {
    if buffer_start.is_null() || scanline.is_null() || info.width == 0 || info.height == 0 {
        return None;
    }
    let row_bytes = (info.width as usize).checked_mul(4)?;
    let height = info.height as usize;
    let start_addr = buffer_start as usize;
    let scanline_addr = scanline as usize;
    if scanline_addr < start_addr {
        return None;
    }
    let first_row_offset = scanline_addr - start_addr;
    if !validate_row_bounds(first_row_offset, buffer_len, pitch, row_bytes, height) {
        return None;
    }
    let total_bytes = row_bytes.checked_mul(height)?;
    let mut bgra = pool.take(total_bytes);
    blit_bgra_rows(scanline, pitch, row_bytes, height, &mut bgra);

    Some(DecodedFrame {
        width: info.width,
        height: info.height,
        bgra: pool.share(bgra),
    })
}

unsafe fn blit_bgra_rows(
    start: *const u8,
    pitch: i32,
    row_bytes: usize,
    height: usize,
    target: &mut [u8],
) {
    let length = row_bytes * height;
    if pitch == row_bytes as i32 {
        std::ptr::copy_nonoverlapping(start, target.as_mut_ptr(), length);
        super::force_opaque_bgra(&mut target[..length]);
        return;
    }
    for row in 0..height {
        let source = start.offset(pitch as isize * row as isize);
        let offset = row * row_bytes;
        let target = &mut target[offset..offset + row_bytes];
        std::ptr::copy_nonoverlapping(source, target.as_mut_ptr(), row_bytes);
        super::force_opaque_bgra(target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timed_frame(timestamp: i64, value: u8) -> TimedFrame {
        TimedFrame {
            timestamp,
            frame: DecodedFrame {
                width: 1,
                height: 1,
                bgra: vec![value; 4].into(),
            },
        }
    }

    #[test]
    fn bgra_rows_handle_packed_strided_and_bottom_up_pitches() {
        let mut out = [0u8; 8];
        unsafe {
            blit_bgra_rows([1u8, 2, 3, 0, 4, 5, 6, 9].as_ptr(), 4, 4, 2, &mut out);
        }
        assert_eq!(out, [1, 2, 3, 255, 4, 5, 6, 255]);

        let strided = [1u8, 2, 3, 0, 0, 0, 0, 0, 4, 5, 6, 9, 0, 0, 0, 0];
        let mut out = [0u8; 8];
        unsafe {
            blit_bgra_rows(strided.as_ptr(), 8, 4, 2, &mut out);
        }
        assert_eq!(out, [1, 2, 3, 255, 4, 5, 6, 255]);

        let bottom_up = [4u8, 5, 6, 9, 1, 2, 3, 0];
        let mut out = [0u8; 8];
        unsafe {
            blit_bgra_rows(bottom_up.as_ptr().add(4), -4, 4, 2, &mut out);
        }
        assert_eq!(out, [1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn forward_playback_keeps_the_frame_before_the_next_timestamp() {
        let cursor = DecodeCursor {
            stream_start: None,
            current: Some(timed_frame(28_000_000, 1)),
            next: Some(timed_frame(30_000_000, 2)),
            lookahead: std::collections::VecDeque::new(),
        };
        assert!(!cursor.needs_seek(29_000_000));
        assert_eq!(cursor.frame().expect("frame").bgra[0], 1);
    }

    #[test]
    fn backward_and_large_forward_jumps_seek() {
        let cursor = DecodeCursor {
            stream_start: None,
            current: Some(timed_frame(10_000_000, 1)),
            next: None,
            lookahead: std::collections::VecDeque::new(),
        };
        assert!(cursor.needs_seek(9_000_000));
        assert!(cursor.needs_seek(51_000_000));
    }

    #[test]
    fn nonzero_stream_start_avoids_seeking_for_earlier_positions() {
        let mut cursor = DecodeCursor {
            stream_start: Some(500_000),
            current: Some(timed_frame(500_000, 7)),
            next: None,
            lookahead: std::collections::VecDeque::new(),
        };
        assert!(!cursor.needs_seek(0));
        assert!(!cursor.needs_seek(250_000));
        assert!(!cursor.needs_seek(500_000));
        assert_eq!(cursor.effective_position(0), 500_000);
        assert_eq!(cursor.frame().expect("frame").bgra[0], 7);
        cursor.clear();
        assert_eq!(cursor.stream_start, Some(500_000));
    }

    #[test]
    fn padded_streams_report_their_visible_picture_size() {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
            {
                let media_type = MFCreateMediaType().unwrap();
                assert_eq!(visible_frame_size(&media_type), None);

                let mut area = MFVideoArea::default();
                area.Area.cx = 1920;
                area.Area.cy = 1080;
                let bytes = std::slice::from_raw_parts(
                    std::ptr::from_ref(&area).cast::<u8>(),
                    std::mem::size_of::<MFVideoArea>(),
                );
                media_type
                    .SetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes)
                    .unwrap();
                assert_eq!(visible_frame_size(&media_type), Some(1920 << 32 | 1080));
            }
            MFShutdown().unwrap();
            CoUninitialize();
        }
    }

    #[test]
    fn a_reader_that_dies_mid_stream_reopens_in_software() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("clip.mp4");
        let settings = crate::video::encoder::Settings {
            width: 64,
            height: 64,
            frame_rate: 30,
            bitrate: 1_000_000,
            has_audio: false,
        };
        let mut encoder = crate::video::encoder::Encoder::create(&path, settings).unwrap();
        for _ in 0..10 {
            encoder.write_frame(vec![128; 64 * 64 * 4]).unwrap();
        }
        encoder.finish_cancellable(&|| false).unwrap();

        let pool = crate::video::frame_pool::FramePool::new(2);
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
            let (source, info) = open_reader_with_mode(&path, false, None, None).unwrap();
            let mut reader = ActiveReader {
                source,
                dxva: None,
                output_size: None,
                failed_output_size: None,
                frame_info: info,
                hardware: true,
            };
            let mut cursor = DecodeCursor {
                stream_start: None,
                current: None,
                next: None,
                lookahead: std::collections::VecDeque::new(),
            };
            let mut media_source = std::ptr::null_mut();
            reader
                .source
                .GetServiceForStream(
                    MF_SOURCE_READER_MEDIASOURCE.0 as u32,
                    &GUID::zeroed(),
                    &IMFMediaSource::IID,
                    &mut media_source,
                )
                .unwrap();
            IMFMediaSource::from_raw(media_source).Shutdown().unwrap();
            let mut probe_info = info;
            assert!(read_frame(
                &reader.source,
                0.1,
                info,
                &mut probe_info,
                &mut cursor,
                &pool,
                &|| false,
            )
            .is_none());

            let frame = reader.read_frame(&path, 0.1, info, &mut cursor, &pool, &|| false);

            assert_eq!(
                frame.map(|frame| (frame.width, frame.height)),
                Some((64, 64))
            );
            assert!(!reader.hardware);
            drop(reader);
            let _ = MFShutdown();
            CoUninitialize();
        }
    }

    #[test]
    fn row_bounds_reject_truncated_narrow_and_overflowing_buffers() {
        assert!(validate_row_bounds(0, 16, 8, 8, 2));
        assert!(validate_row_bounds(0, 24, 12, 8, 2));
        assert!(validate_row_bounds(8, 16, -8, 8, 2));
        assert!(validate_row_bounds(12, 20, -12, 8, 2));
        assert!(!validate_row_bounds(0, 15, 8, 8, 2));
        assert!(!validate_row_bounds(0, 16, 0, 8, 2));
        assert!(!validate_row_bounds(0, 16, 4, 8, 2));
        assert!(!validate_row_bounds(0, 16, -4, 8, 2));
        assert!(!validate_row_bounds(4, 16, -8, 8, 2));
        assert!(!validate_row_bounds(10, 16, -8, 8, 2));
        assert!(!validate_row_bounds(usize::MAX - 4, usize::MAX, 8, 8, 2));
        assert!(!validate_row_bounds(0, usize::MAX, i32::MAX, 8, usize::MAX));
    }

    #[test]
    fn unknown_duration_does_not_clamp_playback_to_zero() {
        let info = VideoInfo {
            duration: 0.0,
            frame_rate: 60.0,
            ..Default::default()
        };
        assert_eq!(bounded_time(2.9, info), 2.9);
    }

    #[test]
    fn set_preview_max_size_updates_lazily_without_recreating_reader() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("resize.mp4");
        let settings = crate::video::encoder::Settings {
            width: 320,
            height: 180,
            frame_rate: 15,
            bitrate: 1_000_000,
            has_audio: false,
        };
        let mut encoder = crate::video::encoder::Encoder::create(&path, settings).unwrap();
        for _ in 0..8 {
            encoder.write_frame(vec![96; 320 * 180 * 4]).unwrap();
        }
        encoder.finish_cancellable(&|| false).unwrap();

        let decoder = VideoDecoder::open_with_max_size(&path, Some((320, 180))).unwrap();
        for max_size in [
            Some((300, 170)),
            Some((280, 160)),
            Some((240, 136)),
            Some((320, 180)),
        ] {
            decoder.set_preview_max_size(max_size);
        }
        let frame = decoder.frame_at_size(0.1, Some((160, 90)), None).unwrap();
        assert_eq!((frame.width, frame.height), (160, 90));
        let full = decoder.frame_at_size(0.1, None, None).unwrap();
        assert_eq!((full.width, full.height), (320, 180));
    }
}
