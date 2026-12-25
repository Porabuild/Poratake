use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::msg_send;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_foundation::{NSArray, NSString, NSURL};

use crate::video::decoder::{DecodedFrame, VideoInfo};
use crate::video::encoder::{
    AUDIO_BITS_PER_SAMPLE, AUDIO_BYTES_PER_SECOND, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE,
    UNITS_PER_SECOND,
};
use crate::video::frame_pool::FramePool;

const K_CV_PIXEL_FORMAT_TYPE_32_BGRA: u32 = 0x4247_5241;
const K_AUDIO_FORMAT_LINEAR_PCM: u32 = 0x6C70_636D;
const K_AUDIO_FORMAT_MPEG4_AAC: u32 = 0x6161_6320;
const K_AUDIO_FORMAT_FLAG_IS_SIGNED_INTEGER: u32 = 1 << 2;
const K_AUDIO_FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;
const K_CV_PIXEL_BUFFER_LOCK_READ_ONLY: u64 = 1;
const K_CM_BLOCK_BUFFER_ASSURE_MEMORY_NOW_FLAG: u32 = 1;
const K_VIMAGE_DO_NOT_TILE: u32 = 16;
const MAX_CACHE_FRAMES: usize = 6;
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
const K_AV_ASSET_READER_STATUS_READING: isize = 1;
const K_AV_ASSET_WRITER_STATUS_WRITING: isize = 1;
const K_AV_ASSET_WRITER_STATUS_COMPLETED: isize = 2;
const K_AV_ASSET_WRITER_STATUS_FAILED: isize = 3;
const K_AV_ASSET_WRITER_STATUS_CANCELLED: isize = 4;
const WRITER_READY_TIMEOUT: Duration = Duration::from_secs(30);
const WRITER_FINISH_TIMEOUT: Duration = Duration::from_secs(120);

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

unsafe impl objc2::Encode for CMTime {
    const ENCODING: objc2::Encoding = objc2::Encoding::Struct(
        "?",
        &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
    );
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTimeRange {
    start: CMTime,
    duration: CMTime,
}

unsafe impl objc2::Encode for CMTimeRange {
    const ENCODING: objc2::Encoding =
        objc2::Encoding::Struct("?", &[CMTime::ENCODING, CMTime::ENCODING]);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

unsafe impl objc2::Encode for CGSize {
    const ENCODING: objc2::Encoding =
        objc2::Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGAffineTransform {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

unsafe impl objc2::Encode for CGAffineTransform {
    const ENCODING: objc2::Encoding = objc2::Encoding::Struct(
        "CGAffineTransform",
        &[
            f64::ENCODING,
            f64::ENCODING,
            f64::ENCODING,
            f64::ENCODING,
            f64::ENCODING,
            f64::ENCODING,
        ],
    );
}

#[repr(C)]
struct OpaqueCMSampleBuffer {
    _private: [u8; 0],
}

unsafe impl objc2::RefEncode for OpaqueCMSampleBuffer {
    const ENCODING_REF: objc2::Encoding =
        objc2::Encoding::Pointer(&objc2::Encoding::Struct("opaqueCMSampleBuffer", &[]));
}

#[repr(C)]
struct OpaqueCVBuffer {
    _private: [u8; 0],
}

unsafe impl objc2::RefEncode for OpaqueCVBuffer {
    const ENCODING_REF: objc2::Encoding =
        objc2::Encoding::Pointer(&objc2::Encoding::Struct("__CVBuffer", &[]));
}

#[repr(C)]
struct OpaqueCVPixelBufferPool {
    _private: [u8; 0],
}

unsafe impl objc2::RefEncode for OpaqueCVPixelBufferPool {
    const ENCODING_REF: objc2::Encoding =
        objc2::Encoding::Pointer(&objc2::Encoding::Struct("__CVPixelBufferPool", &[]));
}

#[repr(C)]
struct VImageBuffer {
    data: *mut c_void,
    height: usize,
    width: usize,
    row_bytes: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeVideo: *const AnyObject;
    static AVMediaTypeAudio: *const AnyObject;
    static AVFileTypeMPEG4: *const AnyObject;
    static AVFileTypeQuickTimeMovie: *const AnyObject;
    static AVVideoCodecKey: *const AnyObject;
    static AVVideoCodecTypeH264: *const AnyObject;
    static AVVideoWidthKey: *const AnyObject;
    static AVVideoHeightKey: *const AnyObject;
    static AVVideoCompressionPropertiesKey: *const AnyObject;
    static AVVideoAverageBitRateKey: *const AnyObject;
    static AVVideoProfileLevelKey: *const AnyObject;
    static AVVideoProfileLevelH264HighAutoLevel: *const AnyObject;
    static AVVideoMaxKeyFrameIntervalKey: *const AnyObject;
    static AVVideoAllowFrameReorderingKey: *const AnyObject;
    static AVVideoColorPropertiesKey: *const AnyObject;
    static AVVideoColorPrimariesKey: *const AnyObject;
    static AVVideoColorPrimaries_ITU_R_709_2: *const AnyObject;
    static AVVideoTransferFunctionKey: *const AnyObject;
    static AVVideoTransferFunction_ITU_R_709_2: *const AnyObject;
    static AVVideoYCbCrMatrixKey: *const AnyObject;
    static AVVideoYCbCrMatrix_ITU_R_709_2: *const AnyObject;
}

#[link(name = "AVFAudio", kind = "framework")]
unsafe extern "C" {
    static AVFormatIDKey: *const AnyObject;
    static AVSampleRateKey: *const AnyObject;
    static AVNumberOfChannelsKey: *const AnyObject;
    static AVEncoderBitRateKey: *const AnyObject;
    static AVLinearPCMBitDepthKey: *const AnyObject;
    static AVLinearPCMIsBigEndianKey: *const AnyObject;
    static AVLinearPCMIsFloatKey: *const AnyObject;
    static AVLinearPCMIsNonInterleaved: *const AnyObject;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

#[link(name = "System")]
unsafe extern "C" {
    fn dispatch_queue_create(label: *const std::ffi::c_char, attr: *const c_void)
        -> *mut AnyObject;
    fn dispatch_sync_f(
        queue: *mut AnyObject,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
    fn dispatch_async_f(
        queue: *mut AnyObject,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
    fn dispatch_release(object: *mut AnyObject);
}

extern "C" fn noop_dispatch(_: *mut c_void) {}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    static kCMTimePositiveInfinity: CMTime;
    static kCMTimeZero: CMTime;
    fn CMTimeMake(value: i64, timescale: i32) -> CMTime;
    fn CMTimeGetSeconds(time: CMTime) -> f64;
    fn CMTimeMakeWithSeconds(seconds: f64, preferred_timescale: i32) -> CMTime;
    fn CMSampleBufferGetImageBuffer(sbuf: *mut c_void) -> *mut c_void;
    fn CMSampleBufferGetDataBuffer(sbuf: *mut c_void) -> *mut c_void;
    fn CMSampleBufferGetPresentationTimeStamp(sbuf: *mut c_void) -> CMTime;
    fn CMBlockBufferGetDataLength(buf: *mut c_void) -> usize;
    fn CMBlockBufferCopyDataBytes(
        buf: *mut c_void,
        offset_to_data: usize,
        data_length: usize,
        destination: *mut c_void,
    ) -> i32;
    fn CMAudioFormatDescriptionCreate(
        allocator: *const c_void,
        asbd: *const AudioStreamBasicDescription,
        layout_size: usize,
        layout: *const c_void,
        magic_cookie_size: usize,
        magic_cookie: *const c_void,
        extensions: *const c_void,
        format_description_out: *mut *mut c_void,
    ) -> i32;
    fn CMBlockBufferCreateWithMemoryBlock(
        allocator: *const c_void,
        memory_block: *mut c_void,
        block_length: usize,
        block_allocator: *const c_void,
        custom_block_source: *const c_void,
        offset_to_data: usize,
        data_length: usize,
        flags: u32,
        block_buffer_out: *mut *mut c_void,
    ) -> i32;
    fn CMBlockBufferReplaceDataBytes(
        source_bytes: *const c_void,
        destination_buffer: *mut c_void,
        offset_into_destination: usize,
        data_length: usize,
    ) -> i32;
    fn CMAudioSampleBufferCreateReadyWithPacketDescriptions(
        allocator: *const c_void,
        data_buffer: *mut c_void,
        format_description: *mut c_void,
        num_samples: isize,
        presentation_time_stamp: CMTime,
        packet_descriptions: *const c_void,
        sample_buffer_out: *mut *mut c_void,
    ) -> i32;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: *const AnyObject;
    static kCVPixelBufferWidthKey: *const AnyObject;
    static kCVPixelBufferHeightKey: *const AnyObject;
    fn CVPixelBufferCreate(
        allocator: *const c_void,
        width: usize,
        height: usize,
        pixel_format_type: u32,
        pixel_buffer_attributes: *const c_void,
        pixel_buffer_out: *mut *mut c_void,
    ) -> i32;
    fn CVPixelBufferPoolCreatePixelBuffer(
        allocator: *const c_void,
        pixel_buffer_pool: *mut c_void,
        pixel_buffer_out: *mut *mut c_void,
    ) -> i32;
    fn CVPixelBufferLockBaseAddress(pixel_buffer: *mut c_void, lock_flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(pixel_buffer: *mut c_void, unlock_flags: u64) -> i32;
    fn CVPixelBufferGetWidth(pixel_buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetHeight(pixel_buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetBytesPerRow(pixel_buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetBaseAddress(pixel_buffer: *mut c_void) -> *mut u8;
}

#[link(name = "Accelerate", kind = "framework")]
unsafe extern "C" {
    fn vImageScale_ARGB8888(
        src: *const VImageBuffer,
        dest: *const VImageBuffer,
        temp_buffer: *mut c_void,
        flags: u32,
    ) -> isize;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rotation {
    None,
    Cw90,
    Cw180,
    Cw270,
}

impl Rotation {
    fn from_transform(transform: CGAffineTransform) -> Option<Self> {
        let degrees = transform
            .b
            .atan2(transform.a)
            .to_degrees()
            .rem_euclid(360.0);
        if !(degrees < 1.0 || degrees > 359.0)
            && (degrees - 90.0).abs() >= 1.0
            && (degrees - 180.0).abs() >= 1.0
            && (degrees - 270.0).abs() >= 1.0
        {
            return None;
        }
        let mirrored = transform.a * transform.d - transform.b * transform.c < 0.0;
        let sheared = (transform.a * transform.b + transform.c * transform.d).abs() >= 1e-3;
        if mirrored || sheared {
            return None;
        }
        if degrees < 1.0 || degrees > 359.0 {
            Some(Self::None)
        } else if (degrees - 90.0).abs() < 1.0 {
            Some(Self::Cw90)
        } else if (degrees - 180.0).abs() < 1.0 {
            Some(Self::Cw180)
        } else {
            Some(Self::Cw270)
        }
    }

    fn swaps_dimensions(self) -> bool {
        matches!(self, Self::Cw90 | Self::Cw270)
    }
}

pub(crate) struct TimedAvfFrame {
    pub(crate) timestamp: f64,
    pub(crate) frame: DecodedFrame,
}

struct ActiveReader {
    reader: Retained<AnyObject>,
    output: Retained<AnyObject>,
}

impl Drop for ActiveReader {
    fn drop(&mut self) {
        autoreleasepool(|_| unsafe {
            let _: () = msg_send![&*self.reader, cancelReading];
        });
    }
}

struct CachedAvfFrame {
    timestamp: f64,
    valid_until: Option<f64>,
    frame: DecodedFrame,
}

pub(crate) struct AvfVideoDecoder {
    asset: Retained<AnyObject>,
    track: Retained<AnyObject>,
    reader: Option<ActiveReader>,
    info: VideoInfo,
    rotation: Rotation,
    current: Option<TimedAvfFrame>,
    next: Option<TimedAvfFrame>,
    prefetch: VecDeque<TimedAvfFrame>,
    recent: VecDeque<CachedAvfFrame>,
    recent_bytes: usize,
    recent_sequence_active: bool,
    pool: FramePool,
    eof: bool,
}

impl AvfVideoDecoder {
    fn open_video_track(
        path: &Path,
    ) -> Option<(Retained<AnyObject>, Retained<AnyObject>, u32, u32, Rotation)> {
        let asset = create_url_asset(path)?;
        let track = first_track(&asset, unsafe { AVMediaTypeVideo })?;
        let natural: CGSize = unsafe { msg_send![&*track, naturalSize] };
        let transform: CGAffineTransform = unsafe { msg_send![&*track, preferredTransform] };
        let rotation = Rotation::from_transform(transform)?;
        let mut width = natural.width.round().max(0.0) as u32;
        let mut height = natural.height.round().max(0.0) as u32;
        if rotation.swaps_dimensions() {
            std::mem::swap(&mut width, &mut height);
        }
        if width == 0 || height == 0 {
            return None;
        }
        Some((asset, track, width, height, rotation))
    }

    fn new_shell(
        asset: Retained<AnyObject>,
        track: Retained<AnyObject>,
        info: VideoInfo,
        rotation: Rotation,
        pool_capacity: usize,
    ) -> Self {
        Self {
            asset,
            track,
            reader: None,
            info,
            rotation,
            current: None,
            next: None,
            prefetch: VecDeque::new(),
            recent: VecDeque::new(),
            recent_bytes: 0,
            recent_sequence_active: false,
            pool: FramePool::new(pool_capacity),
            eof: false,
        }
    }

    pub(crate) fn first_frame_scaled(path: &Path, max_size: (u32, u32)) -> Option<DecodedFrame> {
        autoreleasepool(|_| {
            let (asset, track, width, height, rotation) = Self::open_video_track(path)?;
            let target_size =
                crate::video::decoder::resolve_decode_dimensions(width, height, Some(max_size));
            let info = VideoInfo {
                width,
                height,
                duration: 0.0,
                frame_rate: 30.0,
                has_embedded_audio: None,
            };
            let mut decoder = Self::new_shell(asset, track, info, rotation, 1);
            decoder.start_reader_at(0.0)?;
            let timed = decoder.pull_from_reader(Some(target_size))?;
            Some(timed.frame)
        })
    }

    pub(crate) fn open(path: &Path) -> Option<Self> {
        autoreleasepool(|_| {
            let (asset, track, width, height, rotation) = Self::open_video_track(path)?;
            let audio_track = first_track(&asset, unsafe { AVMediaTypeAudio });

            let nominal_fps: f32 = unsafe { msg_send![&*track, nominalFrameRate] };
            let asset_duration: CMTime = unsafe { msg_send![&*asset, duration] };
            let track_range: CMTimeRange = unsafe { msg_send![&*track, timeRange] };

            let asset_secs = unsafe { CMTimeGetSeconds(asset_duration) };
            let track_secs = unsafe { CMTimeGetSeconds(track_range.duration) };
            let duration = if asset_secs.is_finite() && asset_secs > 0.0 {
                asset_secs
            } else if track_secs.is_finite() && track_secs > 0.0 {
                track_secs
            } else {
                0.0
            };

            let frame_rate = if nominal_fps.is_finite() && nominal_fps > 0.0 {
                f64::from(nominal_fps)
            } else {
                30.0
            };

            let info = VideoInfo {
                width,
                height,
                duration,
                frame_rate,
                has_embedded_audio: Some(audio_track.is_some()),
            };

            let mut decoder = Self::new_shell(asset, track, info, rotation, 8);
            decoder.start_reader_at(0.0)?;
            let frame = decoder.pull_from_reader(None)?;
            decoder.record_recent(&frame);
            decoder.current = Some(frame);
            Some(decoder)
        })
    }

    pub(crate) fn info(&self) -> VideoInfo {
        self.info
    }

    pub(crate) fn clear_frames(&mut self) {
        self.reader = None;
        self.current = None;
        self.next = None;
        self.prefetch.clear();
        self.recent.clear();
        self.recent_bytes = 0;
        self.recent_sequence_active = false;
        self.pool.clear();
        self.eof = false;
    }

    pub(crate) fn clear_prefetch(&mut self) {
        self.prefetch.clear();
    }

    pub(crate) fn prefetch_len(&self) -> usize {
        self.prefetch.len()
    }

    pub(crate) fn can_prefetch(&self) -> bool {
        !self.eof && self.reader.is_some()
    }

    pub(crate) fn prefetch_one(&mut self, target_size: Option<(u32, u32)>) -> bool {
        if self.eof || self.reader.is_none() {
            return false;
        }
        let Some(frame) = self.pull_from_reader(target_size) else {
            self.eof = true;
            return false;
        };
        self.record_recent(&frame);
        self.prefetch.push_back(frame);
        true
    }

    pub(crate) fn read_first(&mut self, target_size: Option<(u32, u32)>) -> Option<DecodedFrame> {
        self.start_reader_at(0.0)?;
        self.current = None;
        self.next = None;
        self.prefetch.clear();
        let frame = self.pull_from_reader(target_size)?;
        self.record_recent(&frame);
        let output = frame.frame.clone();
        self.current = Some(frame);
        Some(output)
    }

    pub(crate) fn read_frame(
        &mut self,
        requested_time: f64,
        target_size: Option<(u32, u32)>,
        is_interrupted: impl Fn() -> bool,
    ) -> Option<DecodedFrame> {
        if is_interrupted() {
            return None;
        }
        let time = if self.info.duration > 0.0 {
            requested_time.clamp(0.0, self.info.duration)
        } else {
            requested_time.max(0.0)
        }
        .next_up();

        let expected = expected_output_size(self.info.width, self.info.height, target_size);

        if let Some(cached) = self.lookup_recent(time, expected) {
            return Some(cached);
        }

        if let Some(current) = self.current.as_ref() {
            if (current.frame.width, current.frame.height) != expected {
                self.current = None;
                self.next = None;
                self.prefetch.clear();
            }
        }

        while let Some(front) = self.prefetch.front() {
            if (front.frame.width, front.frame.height) != expected {
                self.prefetch.clear();
                break;
            }
            if front.timestamp <= time {
                let frame = self.prefetch.pop_front().unwrap();
                self.current = Some(frame);
                self.next = None;
                continue;
            }
            if self.current.is_some() {
                self.next = self.prefetch.pop_front();
                return self.current.as_ref().map(|f| f.frame.clone());
            }
            break;
        }

        if let Some(next) = self.next.take_if(|n| n.timestamp <= time) {
            if (next.frame.width, next.frame.height) == expected {
                self.current = Some(next);
            }
        }

        if let (Some(current), Some(next)) = (self.current.as_ref(), self.next.as_ref()) {
            if current.timestamp <= time && time < next.timestamp {
                return Some(current.frame.clone());
            }
        }

        let needs_seek = self.reader.is_none()
            || self
                .current
                .as_ref()
                .is_none_or(|current| time < current.timestamp || (time - current.timestamp) > 1.5);

        if needs_seek {
            let seek_start = (time - 0.05).max(0.0);
            self.start_reader_at(seek_start)?;
            self.current = None;
            self.next = None;
            self.prefetch.clear();
        }

        while !self.eof {
            if is_interrupted() {
                return None;
            }
            let Some(frame) = self.pull_from_reader(target_size) else {
                self.eof = true;
                break;
            };
            self.record_recent(&frame);
            if frame.timestamp <= time {
                self.current = Some(frame);
                continue;
            }
            self.next = Some(frame);
            break;
        }

        self.current
            .as_ref()
            .or(self.next.as_ref())
            .map(|frame| frame.frame.clone())
    }

    fn lookup_recent(&self, time: f64, expected: (u32, u32)) -> Option<DecodedFrame> {
        Self::lookup_recent_in(&self.recent, time, expected)
    }

    fn lookup_recent_in(
        recent: &VecDeque<CachedAvfFrame>,
        time: f64,
        expected: (u32, u32),
    ) -> Option<DecodedFrame> {
        for entry in recent.iter().rev() {
            if (entry.frame.width, entry.frame.height) != expected {
                continue;
            }
            if (entry.timestamp - time).abs() < 1e-6 {
                return Some(entry.frame.clone());
            }
            if entry.timestamp <= time && entry.valid_until.is_some_and(|until| time < until) {
                return Some(entry.frame.clone());
            }
        }
        None
    }

    fn record_recent(&mut self, frame: &TimedAvfFrame) {
        Self::record_recent_in(
            &mut self.recent,
            &mut self.recent_bytes,
            &mut self.recent_sequence_active,
            frame,
        );
    }

    fn record_recent_in(
        recent: &mut VecDeque<CachedAvfFrame>,
        recent_bytes: &mut usize,
        sequence_active: &mut bool,
        frame: &TimedAvfFrame,
    ) {
        let byte_len = frame.frame.bgra.len();
        if byte_len > MAX_CACHE_BYTES {
            *sequence_active = false;
            return;
        }
        if *sequence_active {
            if let Some(back) = recent.back_mut() {
                if (back.frame.width, back.frame.height) == (frame.frame.width, frame.frame.height)
                    && back.timestamp < frame.timestamp
                {
                    back.valid_until = Some(frame.timestamp);
                }
            }
        }
        if recent.back().is_some_and(|back| {
            (back.timestamp - frame.timestamp).abs() < 1e-6
                && (back.frame.width, back.frame.height) == (frame.frame.width, frame.frame.height)
        }) {
            return;
        }
        while recent.len() >= MAX_CACHE_FRAMES
            || recent_bytes.saturating_add(byte_len) > MAX_CACHE_BYTES
        {
            let Some(evicted) = recent.pop_front() else {
                break;
            };
            *recent_bytes = recent_bytes.saturating_sub(evicted.frame.bgra.len());
        }
        *recent_bytes = recent_bytes.saturating_add(byte_len);
        recent.push_back(CachedAvfFrame {
            timestamp: frame.timestamp,
            valid_until: None,
            frame: frame.frame.clone(),
        });
        *sequence_active = true;
    }

    fn start_reader_at(&mut self, start_seconds: f64) -> Option<()> {
        self.reader = None;
        self.eof = false;
        self.recent_sequence_active = false;
        autoreleasepool(|_| unsafe {
            let reader_cls = AnyClass::get(c"AVAssetReader")?;
            let mut error: *mut AnyObject = std::ptr::null_mut();
            let reader: *mut AnyObject = msg_send![
                reader_cls,
                assetReaderWithAsset: &*self.asset,
                error: &mut error
            ];
            let reader = Retained::retain(reader)?;

            let range = CMTimeRange {
                start: CMTimeMakeWithSeconds(start_seconds.max(0.0), 600),
                duration: kCMTimePositiveInfinity,
            };
            let _: () = msg_send![&*reader, setTimeRange: range];

            let settings = bgra_output_settings()?;
            let output_cls = AnyClass::get(c"AVAssetReaderTrackOutput")?;
            let output: *mut AnyObject = msg_send![
                output_cls,
                assetReaderTrackOutputWithTrack: &*self.track,
                outputSettings: &*settings
            ];
            let output = Retained::retain(output)?;
            let _: () = msg_send![&*output, setAlwaysCopiesSampleData: Bool::NO];

            let can_add: Bool = msg_send![&*reader, canAddOutput: &*output];
            if !can_add.as_bool() {
                return None;
            }
            let _: () = msg_send![&*reader, addOutput: &*output];
            let started: Bool = msg_send![&*reader, startReading];
            if !started.as_bool() {
                return None;
            }

            self.reader = Some(ActiveReader { reader, output });
            Some(())
        })
    }

    fn pull_from_reader(&mut self, target_size: Option<(u32, u32)>) -> Option<TimedAvfFrame> {
        let active = self.reader.as_ref()?;
        autoreleasepool(|_| unsafe {
            let status: isize = msg_send![&*active.reader, status];
            if status != K_AV_ASSET_READER_STATUS_READING {
                return None;
            }
            let sample_buffer: *mut OpaqueCMSampleBuffer =
                msg_send![&*active.output, copyNextSampleBuffer];
            if sample_buffer.is_null() {
                return None;
            }
            let sample_ptr = sample_buffer.cast::<c_void>();
            let extracted = extract_video_frame(sample_ptr, self.rotation, target_size, &self.pool);
            CFRelease(sample_ptr);
            extracted
        })
    }
}

#[cfg(test)]
pub(crate) fn decode_audio(path: &Path) -> Option<Vec<i16>> {
    let mut samples = Vec::new();
    let ok = decode_audio_streaming(path, &mut |chunk| {
        samples.extend_from_slice(chunk);
        true
    });
    (ok && !samples.is_empty()).then_some(samples)
}

pub(crate) fn decode_audio_streaming(
    path: &Path,
    on_chunk: &mut dyn FnMut(&[i16]) -> bool,
) -> bool {
    autoreleasepool(|_| unsafe {
        let Some(asset) = create_url_asset(path) else {
            return false;
        };
        let Some(track) = first_track(&asset, AVMediaTypeAudio) else {
            return false;
        };
        let Some(reader_cls) = AnyClass::get(c"AVAssetReader") else {
            return false;
        };
        let mut error: *mut AnyObject = std::ptr::null_mut();
        let reader: *mut AnyObject = msg_send![
            reader_cls,
            assetReaderWithAsset: &*asset,
            error: &mut error
        ];
        let Some(reader) = Retained::retain(reader) else {
            return false;
        };

        let Some(settings) = pcm_audio_settings() else {
            return false;
        };
        let Some(output_cls) = AnyClass::get(c"AVAssetReaderTrackOutput") else {
            return false;
        };
        let output: *mut AnyObject = msg_send![
            output_cls,
            assetReaderTrackOutputWithTrack: &*track,
            outputSettings: &*settings
        ];
        let Some(output) = Retained::retain(output) else {
            return false;
        };
        let _: () = msg_send![&*output, setAlwaysCopiesSampleData: Bool::NO];

        let can_add: Bool = msg_send![&*reader, canAddOutput: &*output];
        if !can_add.as_bool() {
            return false;
        }
        let _: () = msg_send![&*reader, addOutput: &*output];
        let started: Bool = msg_send![&*reader, startReading];
        if !started.as_bool() {
            return false;
        }
        let _active = ActiveReader {
            reader: reader.clone(),
            output: output.clone(),
        };

        let mut scratch: Vec<u8> = Vec::new();
        let mut pcm_chunk: Vec<i16> = Vec::new();
        let mut emitted = false;
        loop {
            let status: isize = msg_send![&*reader, status];
            if status != K_AV_ASSET_READER_STATUS_READING {
                break;
            }
            let sample_buffer: *mut OpaqueCMSampleBuffer =
                msg_send![&*output, copyNextSampleBuffer];
            if sample_buffer.is_null() {
                break;
            }
            let sample_ptr = sample_buffer.cast::<c_void>();
            let block = CMSampleBufferGetDataBuffer(sample_ptr);
            let mut keep_going = true;
            if !block.is_null() {
                let len = CMBlockBufferGetDataLength(block);
                if len >= 2 {
                    scratch.resize(len, 0);
                    let copy_status =
                        CMBlockBufferCopyDataBytes(block, 0, len, scratch.as_mut_ptr().cast());
                    if copy_status == 0 {
                        pcm_chunk.clear();
                        pcm_chunk.reserve(len / 2);
                        for pair in scratch[..len].as_chunks::<2>().0 {
                            pcm_chunk.push(i16::from_le_bytes(*pair));
                        }
                        if !pcm_chunk.is_empty() {
                            emitted = true;
                            keep_going = on_chunk(&pcm_chunk);
                        }
                    }
                }
            }
            CFRelease(sample_ptr);
            if !keep_going {
                return true;
            }
        }

        emitted
    })
}

struct SendRetained(Retained<AnyObject>);
unsafe impl Send for SendRetained {}
unsafe impl Sync for SendRetained {}

struct SendCf(*mut c_void);
unsafe impl Send for SendCf {}

impl Drop for SendCf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

enum PendingMedia {
    Video { buffer: SendCf, pts: CMTime },
    Audio { buffer: SendCf },
}

unsafe fn writer_failed(writer: &AnyObject) -> Option<String> {
    let status: isize = msg_send![writer, status];
    if status == K_AV_ASSET_WRITER_STATUS_WRITING {
        None
    } else {
        Some(writer_error_message(writer))
    }
}

struct CancelOnDrop<'a> {
    writer: &'a AnyObject,
    active: bool,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                let _: () = msg_send![self.writer, cancelWriting];
            }
        }
    }
}

unsafe fn add_writer_input(
    writer: &AnyObject,
    input_cls: &AnyClass,
    media_type: *const AnyObject,
    output_settings: &AnyObject,
    label: &str,
) -> Result<Retained<AnyObject>, String> {
    let input: *mut AnyObject = msg_send![
        input_cls,
        assetWriterInputWithMediaType: media_type,
        outputSettings: output_settings
    ];
    let input =
        Retained::retain(input).ok_or_else(|| format!("could not create {label} writer input"))?;
    let _: () = msg_send![&*input, setExpectsMediaDataInRealTime: Bool::NO];
    let can_add: Bool = msg_send![writer, canAddInput: &*input];
    if !can_add.as_bool() {
        return Err(format!("AVAssetWriter rejected {label} input"));
    }
    let _: () = msg_send![writer, addInput: &*input];
    Ok(input)
}

struct PumpShared {
    queue: VecDeque<PendingMedia>,
    finishing: bool,
    done: bool,
    aborted: bool,
    idle: bool,
    finished_marked: bool,
    error: Option<String>,
}

struct PumpContext {
    shared: (Mutex<PumpShared>, Condvar),
    writer: SendRetained,
    input: SendRetained,
    adaptor: Option<SendRetained>,
}

impl PumpContext {
    fn drain(&self) {
        autoreleasepool(|_| unsafe {
            let (lock, cvar) = &self.shared;
            loop {
                {
                    let guard = lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if guard.aborted {
                        return;
                    }
                }
                let ready: Bool = msg_send![&*self.input.0, isReadyForMoreMediaData];
                if !ready.as_bool() {
                    if let Some(message) = writer_failed(&self.writer.0) {
                        let mut guard = lock
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if !guard.aborted {
                            guard.error.get_or_insert(message);
                            guard.done = true;
                            guard.idle = false;
                            cvar.notify_all();
                        }
                    }
                    return;
                }
                let mut guard = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if guard.aborted {
                    return;
                }
                if guard.error.is_some() || guard.done {
                    if !guard.finished_marked {
                        guard.finished_marked = true;
                        let _: () = msg_send![&*self.input.0, markAsFinished];
                    }
                    guard.done = true;
                    guard.idle = false;
                    cvar.notify_all();
                    return;
                }
                let Some(item) = guard.queue.pop_front() else {
                    if guard.finishing {
                        if !guard.finished_marked {
                            guard.finished_marked = true;
                            let _: () = msg_send![&*self.input.0, markAsFinished];
                        }
                        guard.done = true;
                        guard.idle = false;
                        cvar.notify_all();
                        return;
                    }
                    guard.idle = true;
                    return;
                };
                cvar.notify_all();
                drop(guard);

                let appended: Bool = match (&item, &self.adaptor) {
                    (PendingMedia::Video { buffer, pts }, Some(adaptor)) => {
                        msg_send![
                            &*adaptor.0,
                            appendPixelBuffer: buffer.0.cast::<OpaqueCVBuffer>(),
                            withPresentationTime: *pts
                        ]
                    }
                    (PendingMedia::Audio { buffer }, None) => {
                        msg_send![
                            &*self.input.0,
                            appendSampleBuffer: buffer.0.cast::<OpaqueCMSampleBuffer>()
                        ]
                    }
                    _ => Bool::NO,
                };
                if !appended.as_bool() {
                    let message = writer_error_message(&self.writer.0);
                    let mut guard = lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if !guard.aborted {
                        guard.error.get_or_insert(message);
                        guard.done = true;
                        guard.idle = false;
                        if !guard.finished_marked {
                            guard.finished_marked = true;
                            let _: () = msg_send![&*self.input.0, markAsFinished];
                        }
                        cvar.notify_all();
                    }
                    return;
                }
            }
        });
    }
}

extern "C" fn drain_trampoline(raw: *mut c_void) {
    let ctx = unsafe { Arc::from_raw(raw.cast::<PumpContext>()) };
    ctx.drain();
}

struct InputPump {
    ctx: Arc<PumpContext>,
    dispatch_queue: *mut AnyObject,
    drained: AtomicBool,
}

impl InputPump {
    fn start(
        label: &std::ffi::CStr,
        writer: Retained<AnyObject>,
        input: Retained<AnyObject>,
        adaptor: Option<Retained<AnyObject>>,
    ) -> Result<Self, String> {
        let dispatch_queue = unsafe { dispatch_queue_create(label.as_ptr(), std::ptr::null()) };
        if dispatch_queue.is_null() {
            return Err("could not create AVAssetWriter dispatch queue".to_string());
        }
        let input_raw = Retained::as_ptr(&input).cast_mut();
        let ctx = Arc::new(PumpContext {
            shared: (
                Mutex::new(PumpShared {
                    queue: VecDeque::with_capacity(4),
                    finishing: false,
                    done: false,
                    aborted: false,
                    idle: false,
                    finished_marked: false,
                    error: None,
                }),
                Condvar::new(),
            ),
            writer: SendRetained(writer),
            input: SendRetained(input),
            adaptor: adaptor.map(SendRetained),
        });
        let ctx_cb = Arc::downgrade(&ctx);
        let block = RcBlock::new(move || {
            if let Some(ctx_cb) = ctx_cb.upgrade() {
                ctx_cb.drain();
            }
        });
        unsafe {
            let _: () = msg_send![
                input_raw,
                requestMediaDataWhenReadyOnQueue: dispatch_queue,
                usingBlock: &*block
            ];
        }
        Ok(Self {
            ctx,
            dispatch_queue,
            drained: AtomicBool::new(false),
        })
    }

    fn schedule_drain(&self) {
        if self.dispatch_queue.is_null() {
            return;
        }
        let raw = Arc::into_raw(self.ctx.clone()).cast_mut().cast::<c_void>();
        unsafe {
            dispatch_async_f(self.dispatch_queue, raw, drain_trampoline);
        }
    }

    fn push(
        &self,
        item: PendingMedia,
        capacity: usize,
        cancelled: &AtomicBool,
    ) -> Result<(), String> {
        let deadline = Instant::now() + WRITER_READY_TIMEOUT;
        let (lock, cvar) = &self.ctx.shared;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while guard.queue.len() >= capacity {
            if cancelled.load(Ordering::Acquire) {
                return Err("the export was cancelled".to_string());
            }
            if let Some(error) = guard.error.as_ref() {
                return Err(format!("AVAssetWriter failed: {error}"));
            }
            if guard.done {
                return Err("AVAssetWriter input closed unexpectedly".to_string());
            }
            if let Some(message) = unsafe { writer_failed(&self.ctx.writer.0) } {
                guard.error.get_or_insert_with(|| message.clone());
                guard.done = true;
                cvar.notify_all();
                return Err(format!("AVAssetWriter failed: {message}"));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("AVAssetWriter timed out waiting for input readiness".to_string());
            }
            let (next, _) = cvar
                .wait_timeout(guard, remaining.min(Duration::from_millis(25)))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
        }
        if cancelled.load(Ordering::Acquire) {
            return Err("the export was cancelled".to_string());
        }
        if let Some(error) = guard.error.as_ref() {
            return Err(format!("AVAssetWriter failed: {error}"));
        }
        if guard.done {
            return Err("AVAssetWriter input closed unexpectedly".to_string());
        }
        if let Some(message) = unsafe { writer_failed(&self.ctx.writer.0) } {
            guard.error.get_or_insert_with(|| message.clone());
            guard.done = true;
            cvar.notify_all();
            return Err(format!("AVAssetWriter failed: {message}"));
        }
        guard.queue.push_back(item);
        let wake = guard.idle && !guard.done && !guard.aborted;
        if wake {
            guard.idle = false;
        }
        cvar.notify_all();
        drop(guard);
        if wake {
            self.schedule_drain();
        }
        Ok(())
    }

    fn signal_finish(&self) {
        let (lock, cvar) = &self.ctx.shared;
        let wake = if let Ok(mut guard) = lock.lock() {
            guard.finishing = true;
            let wake = guard.idle && !guard.done && !guard.aborted;
            if wake {
                guard.idle = false;
            }
            cvar.notify_all();
            wake
        } else {
            false
        };
        if wake {
            self.schedule_drain();
        }
    }

    fn wait_finished(&self, cancelled: &AtomicBool) -> Result<(), String> {
        let deadline = Instant::now() + WRITER_FINISH_TIMEOUT;
        let (lock, cvar) = &self.ctx.shared;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.finishing = true;
        let wake = guard.idle && !guard.done && !guard.aborted;
        if wake {
            guard.idle = false;
        }
        cvar.notify_all();
        if wake {
            drop(guard);
            self.schedule_drain();
            guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        while !guard.done {
            if cancelled.load(Ordering::Acquire) {
                guard.error = Some("the export was cancelled".to_string());
                cvar.notify_all();
                return Err("the export was cancelled".to_string());
            }
            if let Some(message) = unsafe { writer_failed(&self.ctx.writer.0) } {
                guard.error.get_or_insert_with(|| message.clone());
                guard.done = true;
                cvar.notify_all();
                return Err(format!("AVAssetWriter failed: {message}"));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                guard.error = Some("timed out".to_string());
                cvar.notify_all();
                return Err("AVAssetWriter input did not finish".to_string());
            }
            let (next, _) = cvar
                .wait_timeout(guard, remaining.min(Duration::from_millis(25)))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
        }
        match guard.error.as_ref() {
            Some(error) => Err(format!("AVAssetWriter failed: {error}")),
            None => Ok(()),
        }
    }

    fn abort(&self) {
        let (lock, cvar) = &self.ctx.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.aborted = true;
            guard.finishing = true;
            guard.done = true;
            guard.idle = false;
            guard.queue.clear();
            cvar.notify_all();
        }
        if !self.drained.swap(true, Ordering::AcqRel) && !self.dispatch_queue.is_null() {
            unsafe {
                dispatch_sync_f(self.dispatch_queue, std::ptr::null_mut(), noop_dispatch);
            }
        }
    }
}

impl Drop for InputPump {
    fn drop(&mut self) {
        self.abort();
        if !self.dispatch_queue.is_null() {
            unsafe { dispatch_release(self.dispatch_queue) };
            self.dispatch_queue = std::ptr::null_mut();
        }
    }
}

pub(crate) struct AvfVideoEncoder {
    writer: Retained<AnyObject>,
    video_pump: InputPump,
    audio_pump: Option<InputPump>,
    adaptor: Retained<AnyObject>,
    audio_format: Option<SendCf>,
    width: u32,
    height: u32,
    frame_duration_hns: i64,
    last_video_pts_hns: i64,
    video_frames: u64,
    finished: bool,
}

impl Drop for AvfVideoEncoder {
    fn drop(&mut self) {
        self.video_pump.abort();
        if let Some(audio_pump) = self.audio_pump.as_ref() {
            audio_pump.abort();
        }
        let _ = self.audio_pump.take();
        let _ = self.audio_format.take();
        autoreleasepool(|_| unsafe {
            if !self.finished {
                let _: () = msg_send![&*self.writer, cancelWriting];
            }
        });
    }
}

impl AvfVideoEncoder {
    pub(crate) fn create(
        path: &Path,
        settings: crate::video::encoder::Settings,
    ) -> Result<Self, String> {
        if settings.width == 0 || settings.height == 0 {
            return Err("invalid video dimensions".to_string());
        }
        let _ = std::fs::remove_file(path);
        autoreleasepool(|_| unsafe {
            let path_str = path
                .to_str()
                .ok_or_else(|| "export path is not valid UTF-8".to_string())?;
            let ns_path = NSString::from_str(path_str);
            let url = NSURL::fileURLWithPath(&ns_path);
            let file_type = match path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("mov") => AVFileTypeQuickTimeMovie,
                _ => AVFileTypeMPEG4,
            };

            let writer_cls = AnyClass::get(c"AVAssetWriter")
                .ok_or_else(|| "AVAssetWriter is unavailable".to_string())?;
            let mut error: *mut AnyObject = std::ptr::null_mut();
            let writer: *mut AnyObject = msg_send![
                writer_cls,
                assetWriterWithURL: &*url,
                fileType: file_type,
                error: &mut error
            ];
            let writer = Retained::retain(writer)
                .ok_or_else(|| format!("AVAssetWriter init failed: {}", ns_error_message(error)))?;
            let _: () = msg_send![&*writer, setShouldOptimizeForNetworkUse: Bool::YES];

            let bitrate = ns_number_u32(settings.bitrate.max(100_000))
                .ok_or_else(|| "could not allocate bitrate".to_string())?;
            let keyframe_interval = ns_number_u32(settings.frame_rate.max(1).saturating_mul(2))
                .ok_or_else(|| "could not allocate keyframe interval".to_string())?;
            let allow_reordering = ns_number_bool(false)
                .ok_or_else(|| "could not allocate reordering flag".to_string())?;
            let compression = ns_dictionary(&[
                (AVVideoAverageBitRateKey, &*bitrate),
                (
                    AVVideoProfileLevelKey,
                    &*AVVideoProfileLevelH264HighAutoLevel,
                ),
                (AVVideoMaxKeyFrameIntervalKey, &*keyframe_interval),
                (AVVideoAllowFrameReorderingKey, &*allow_reordering),
            ])
            .ok_or_else(|| "could not build H.264 compression settings".to_string())?;
            let color_props = ns_dictionary(&[
                (
                    AVVideoColorPrimariesKey,
                    &*AVVideoColorPrimaries_ITU_R_709_2,
                ),
                (
                    AVVideoTransferFunctionKey,
                    &*AVVideoTransferFunction_ITU_R_709_2,
                ),
                (AVVideoYCbCrMatrixKey, &*AVVideoYCbCrMatrix_ITU_R_709_2),
            ])
            .ok_or_else(|| "could not build video color properties".to_string())?;
            let width_num = ns_number_u32(settings.width)
                .ok_or_else(|| "could not allocate width".to_string())?;
            let height_num = ns_number_u32(settings.height)
                .ok_or_else(|| "could not allocate height".to_string())?;
            let video_settings = ns_dictionary(&[
                (AVVideoCodecKey, &*AVVideoCodecTypeH264),
                (AVVideoWidthKey, &*width_num),
                (AVVideoHeightKey, &*height_num),
                (AVVideoCompressionPropertiesKey, &*compression),
                (AVVideoColorPropertiesKey, &*color_props),
            ])
            .ok_or_else(|| "could not build video output settings".to_string())?;

            let input_cls = AnyClass::get(c"AVAssetWriterInput")
                .ok_or_else(|| "AVAssetWriterInput is unavailable".to_string())?;
            let video_input = add_writer_input(
                &writer,
                input_cls,
                AVMediaTypeVideo,
                &video_settings,
                "video",
            )?;

            let pixel_format = ns_number_u32(K_CV_PIXEL_FORMAT_TYPE_32_BGRA)
                .ok_or_else(|| "could not allocate pixel format".to_string())?;
            let buffer_attrs = ns_dictionary(&[
                (kCVPixelBufferPixelFormatTypeKey, &*pixel_format),
                (kCVPixelBufferWidthKey, &*width_num),
                (kCVPixelBufferHeightKey, &*height_num),
            ])
            .ok_or_else(|| "could not build pixel buffer attributes".to_string())?;
            let adaptor_cls = AnyClass::get(c"AVAssetWriterInputPixelBufferAdaptor")
                .ok_or_else(|| "AVAssetWriterInputPixelBufferAdaptor is unavailable".to_string())?;
            let adaptor: *mut AnyObject = msg_send![
                adaptor_cls,
                assetWriterInputPixelBufferAdaptorWithAssetWriterInput: &*video_input,
                sourcePixelBufferAttributes: &*buffer_attrs
            ];
            let adaptor = Retained::retain(adaptor)
                .ok_or_else(|| "could not create pixel buffer adaptor".to_string())?;

            let mut audio_input = None;
            let mut audio_format = None;
            if settings.has_audio {
                let format_id = ns_number_u32(K_AUDIO_FORMAT_MPEG4_AAC)
                    .ok_or_else(|| "could not allocate AAC format id".to_string())?;
                let sample_rate = ns_number_f64(f64::from(AUDIO_SAMPLE_RATE))
                    .ok_or_else(|| "could not allocate audio sample rate".to_string())?;
                let channels = ns_number_u32(AUDIO_CHANNELS)
                    .ok_or_else(|| "could not allocate audio channels".to_string())?;
                let audio_bitrate = ns_number_u32(AUDIO_BYTES_PER_SECOND * 8)
                    .ok_or_else(|| "could not allocate audio bitrate".to_string())?;
                let audio_settings = ns_dictionary(&[
                    (AVFormatIDKey, &*format_id),
                    (AVSampleRateKey, &*sample_rate),
                    (AVNumberOfChannelsKey, &*channels),
                    (AVEncoderBitRateKey, &*audio_bitrate),
                ])
                .ok_or_else(|| "could not build AAC output settings".to_string())?;
                let input = add_writer_input(
                    &writer,
                    input_cls,
                    AVMediaTypeAudio,
                    &audio_settings,
                    "audio",
                )?;

                let bytes_per_frame = AUDIO_CHANNELS * (AUDIO_BITS_PER_SAMPLE / 8);
                let asbd = AudioStreamBasicDescription {
                    sample_rate: f64::from(AUDIO_SAMPLE_RATE),
                    format_id: K_AUDIO_FORMAT_LINEAR_PCM,
                    format_flags: K_AUDIO_FORMAT_FLAG_IS_SIGNED_INTEGER
                        | K_AUDIO_FORMAT_FLAG_IS_PACKED,
                    bytes_per_packet: bytes_per_frame,
                    frames_per_packet: 1,
                    bytes_per_frame,
                    channels_per_frame: AUDIO_CHANNELS,
                    bits_per_channel: AUDIO_BITS_PER_SAMPLE,
                    reserved: 0,
                };
                let mut raw_audio_format: *mut c_void = std::ptr::null_mut();
                let status = CMAudioFormatDescriptionCreate(
                    std::ptr::null(),
                    &asbd,
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut raw_audio_format,
                );
                if status != 0 || raw_audio_format.is_null() {
                    return Err(format!(
                        "could not create PCM format description (status {status})"
                    ));
                }
                audio_format = Some(SendCf(raw_audio_format));
                audio_input = Some(input);
            }

            let started: Bool = msg_send![&*writer, startWriting];
            if !started.as_bool() {
                return Err(format!(
                    "AVAssetWriter failed to start: {}",
                    writer_error_message(&writer)
                ));
            }
            let mut cancel_guard = CancelOnDrop {
                writer: &writer,
                active: true,
            };
            let _: () = msg_send![&*writer, startSessionAtSourceTime: kCMTimeZero];

            let video_pump = InputPump::start(
                c"com.poratake.avf-video-writer",
                writer.clone(),
                video_input,
                Some(adaptor.clone()),
            )?;
            let audio_pump = match audio_input {
                Some(input) => Some(InputPump::start(
                    c"com.poratake.avf-audio-writer",
                    writer.clone(),
                    input,
                    None,
                )?),
                None => None,
            };
            cancel_guard.active = false;
            drop(cancel_guard);
            let frame_duration_hns = UNITS_PER_SECOND / i64::from(settings.frame_rate.max(1));

            Ok(Self {
                writer,
                video_pump,
                audio_pump,
                adaptor,
                audio_format,
                width: settings.width,
                height: settings.height,
                frame_duration_hns,
                last_video_pts_hns: 0,
                video_frames: 0,
                finished: false,
            })
        })
    }

    pub(crate) fn has_audio(&self) -> bool {
        self.audio_pump.is_some()
    }

    pub(crate) fn write_video(
        &mut self,
        bgra: &[u8],
        time_hns: i64,
        cancelled: &AtomicBool,
    ) -> Result<(), String> {
        let row_bytes = (self.width as usize)
            .checked_mul(4)
            .ok_or_else(|| "video row size overflow".to_string())?;
        let expected = row_bytes
            .checked_mul(self.height as usize)
            .ok_or_else(|| "video frame size overflow".to_string())?;
        if bgra.len() != expected {
            return Err(format!(
                "frame is {} bytes, expected {expected}",
                bgra.len()
            ));
        }
        autoreleasepool(|_| unsafe {
            let mut pixel_buffer: *mut c_void = std::ptr::null_mut();
            let pool: *mut OpaqueCVPixelBufferPool = msg_send![&*self.adaptor, pixelBufferPool];
            let pool_status = if !pool.is_null() {
                CVPixelBufferPoolCreatePixelBuffer(std::ptr::null(), pool.cast(), &mut pixel_buffer)
            } else {
                -1
            };
            if pool_status != 0 || pixel_buffer.is_null() {
                let create_status = CVPixelBufferCreate(
                    std::ptr::null(),
                    self.width as usize,
                    self.height as usize,
                    K_CV_PIXEL_FORMAT_TYPE_32_BGRA,
                    std::ptr::null(),
                    &mut pixel_buffer,
                );
                if create_status != 0 || pixel_buffer.is_null() {
                    return Err(format!(
                        "could not allocate CVPixelBuffer (status {create_status})"
                    ));
                }
            }

            let pixel_buffer = SendCf(pixel_buffer);
            let lock_status = CVPixelBufferLockBaseAddress(pixel_buffer.0, 0);
            if lock_status != 0 {
                return Err(format!(
                    "could not lock CVPixelBuffer (status {lock_status})"
                ));
            }
            let dst = CVPixelBufferGetBaseAddress(pixel_buffer.0);
            let dst_stride = CVPixelBufferGetBytesPerRow(pixel_buffer.0);
            let height = self.height as usize;
            if dst.is_null() || dst_stride < row_bytes {
                CVPixelBufferUnlockBaseAddress(pixel_buffer.0, 0);
                return Err("CVPixelBuffer has invalid layout".to_string());
            }
            if dst_stride == row_bytes {
                std::ptr::copy_nonoverlapping(bgra.as_ptr(), dst, expected);
            } else {
                for row in 0..height {
                    std::ptr::copy_nonoverlapping(
                        bgra.as_ptr().add(row * row_bytes),
                        dst.add(row * dst_stride),
                        row_bytes,
                    );
                }
            }
            CVPixelBufferUnlockBaseAddress(pixel_buffer.0, 0);

            let clamped_pts = time_hns.max(0);
            let pts = CMTimeMake(clamped_pts, UNITS_PER_SECOND as i32);
            self.video_pump.push(
                PendingMedia::Video {
                    buffer: pixel_buffer,
                    pts,
                },
                4,
                cancelled,
            )?;
            self.last_video_pts_hns = clamped_pts;
            self.video_frames += 1;
            Ok(())
        })
    }

    pub(crate) fn write_audio(
        &mut self,
        pcm_le_bytes: &[u8],
        time_hns: i64,
        cancelled: &AtomicBool,
    ) -> Result<(), String> {
        let (Some(audio_pump), Some(audio_format)) =
            (self.audio_pump.as_ref(), self.audio_format.as_ref())
        else {
            return Ok(());
        };
        let bytes_per_frame = (AUDIO_CHANNELS * (AUDIO_BITS_PER_SAMPLE / 8)) as usize;
        let aligned_len = pcm_le_bytes.len() - (pcm_le_bytes.len() % bytes_per_frame);
        if aligned_len == 0 {
            return Ok(());
        }
        let num_frames = (aligned_len / bytes_per_frame) as isize;
        autoreleasepool(|_| unsafe {
            let mut raw_block_buffer: *mut c_void = std::ptr::null_mut();
            let block_status = CMBlockBufferCreateWithMemoryBlock(
                std::ptr::null(),
                std::ptr::null_mut(),
                aligned_len,
                std::ptr::null(),
                std::ptr::null(),
                0,
                aligned_len,
                K_CM_BLOCK_BUFFER_ASSURE_MEMORY_NOW_FLAG,
                &mut raw_block_buffer,
            );
            if block_status != 0 || raw_block_buffer.is_null() {
                return Err(format!(
                    "could not allocate audio CMBlockBuffer (status {block_status})"
                ));
            }
            let block_buffer = SendCf(raw_block_buffer);
            let copy_status = CMBlockBufferReplaceDataBytes(
                pcm_le_bytes.as_ptr().cast(),
                block_buffer.0,
                0,
                aligned_len,
            );
            if copy_status != 0 {
                return Err(format!(
                    "could not copy PCM audio bytes (status {copy_status})"
                ));
            }
            let pts = CMTimeMake(time_hns.max(0), UNITS_PER_SECOND as i32);
            let mut sample_buffer: *mut c_void = std::ptr::null_mut();
            let sample_status = CMAudioSampleBufferCreateReadyWithPacketDescriptions(
                std::ptr::null(),
                block_buffer.0,
                audio_format.0,
                num_frames,
                pts,
                std::ptr::null(),
                &mut sample_buffer,
            );
            drop(block_buffer);
            if sample_status != 0 || sample_buffer.is_null() {
                return Err(format!(
                    "could not create audio CMSampleBuffer (status {sample_status})"
                ));
            }
            audio_pump.push(
                PendingMedia::Audio {
                    buffer: SendCf(sample_buffer),
                },
                8,
                cancelled,
            )
        })
    }

    pub(crate) fn finish(mut self, cancelled: &AtomicBool) -> Result<(), String> {
        if self.video_frames == 0 {
            return Err("no video frames were written".to_string());
        }
        self.video_pump.signal_finish();
        if let Some(audio_pump) = self.audio_pump.as_ref() {
            audio_pump.signal_finish();
        }
        self.video_pump.wait_finished(cancelled)?;
        if let Some(audio_pump) = self.audio_pump.as_ref() {
            audio_pump.wait_finished(cancelled)?;
        }
        autoreleasepool(|_| unsafe {
            if self.video_frames == 1 && self.audio_pump.is_none() {
                let end_time = CMTimeMake(
                    self.last_video_pts_hns
                        .saturating_add(self.frame_duration_hns),
                    UNITS_PER_SECOND as i32,
                );
                let _: () = msg_send![&*self.writer, endSessionAtSourceTime: end_time];
            }
            let signal = Arc::new((Mutex::new(false), Condvar::new()));
            let signal_cb = signal.clone();
            let block = RcBlock::new(move || {
                let (lock, cvar) = &*signal_cb;
                if let Ok(mut done) = lock.lock() {
                    *done = true;
                    cvar.notify_all();
                }
            });
            let _: () = msg_send![&*self.writer, finishWritingWithCompletionHandler: &*block];

            let deadline = Instant::now() + WRITER_FINISH_TIMEOUT;
            let (lock, cvar) = &*signal;
            let mut done = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while !*done {
                if cancelled.load(Ordering::Acquire) {
                    drop(done);
                    let _: () = msg_send![&*self.writer, cancelWriting];
                    self.finished = true;
                    return Err("the export was cancelled".to_string());
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    drop(done);
                    let _: () = msg_send![&*self.writer, cancelWriting];
                    self.finished = true;
                    return Err("AVAssetWriter did not finish".to_string());
                }
                let (next_done, _) = cvar
                    .wait_timeout(done, remaining.min(Duration::from_millis(25)))
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                done = next_done;
            }
            drop(done);
            self.finished = true;

            let status: isize = msg_send![&*self.writer, status];
            match status {
                K_AV_ASSET_WRITER_STATUS_COMPLETED => Ok(()),
                K_AV_ASSET_WRITER_STATUS_CANCELLED => Err("the export was cancelled".to_string()),
                K_AV_ASSET_WRITER_STATUS_FAILED => Err(format!(
                    "AVAssetWriter failed: {}",
                    writer_error_message(&self.writer)
                )),
                other => Err(format!("AVAssetWriter ended in unexpected status {other}")),
            }
        })
    }
}

unsafe fn ns_error_message(error: *mut AnyObject) -> String {
    if error.is_null() {
        return "unknown error".to_string();
    }
    let desc: *mut NSString = msg_send![error, localizedDescription];
    match Retained::retain(desc) {
        Some(text) => text.to_string(),
        None => "unknown error".to_string(),
    }
}

unsafe fn writer_error_message(writer: &AnyObject) -> String {
    let error: *mut AnyObject = msg_send![writer, error];
    ns_error_message(error)
}

fn create_url_asset(path: &Path) -> Option<Retained<AnyObject>> {
    unsafe {
        let path_str = path.to_str()?;
        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath(&ns_path);
        let cls = AnyClass::get(c"AVURLAsset")?;
        let asset: *mut AnyObject =
            msg_send![cls, URLAssetWithURL: &*url, options: std::ptr::null::<AnyObject>()];
        Retained::retain(asset)
    }
}

fn first_track(asset: &AnyObject, media_type: *const AnyObject) -> Option<Retained<AnyObject>> {
    unsafe {
        let tracks: *mut NSArray<AnyObject> = msg_send![asset, tracksWithMediaType: media_type];
        let tracks = Retained::retain(tracks)?;
        if tracks.count() == 0 {
            return None;
        }
        Some(tracks.objectAtIndex(0))
    }
}

fn ns_number_u32(value: u32) -> Option<Retained<AnyObject>> {
    unsafe {
        let cls = AnyClass::get(c"NSNumber")?;
        let obj: *mut AnyObject = msg_send![cls, numberWithUnsignedInt: value];
        Retained::retain(obj)
    }
}

fn ns_number_f64(value: f64) -> Option<Retained<AnyObject>> {
    unsafe {
        let cls = AnyClass::get(c"NSNumber")?;
        let obj: *mut AnyObject = msg_send![cls, numberWithDouble: value];
        Retained::retain(obj)
    }
}

fn ns_number_bool(value: bool) -> Option<Retained<AnyObject>> {
    unsafe {
        let cls = AnyClass::get(c"NSNumber")?;
        let obj: *mut AnyObject = msg_send![cls, numberWithBool: Bool::new(value)];
        Retained::retain(obj)
    }
}

fn ns_dictionary(entries: &[(*const AnyObject, &AnyObject)]) -> Option<Retained<AnyObject>> {
    unsafe {
        let cls = AnyClass::get(c"NSDictionary")?;
        let keys: Vec<*const AnyObject> = entries.iter().map(|(k, _)| *k).collect();
        let values: Vec<*const AnyObject> = entries
            .iter()
            .map(|(_, v)| *v as *const AnyObject)
            .collect();
        let dict: *mut AnyObject = msg_send![
            cls,
            dictionaryWithObjects: values.as_ptr(),
            forKeys: keys.as_ptr(),
            count: entries.len()
        ];
        Retained::retain(dict)
    }
}

fn bgra_output_settings() -> Option<Retained<AnyObject>> {
    let pixel_format = ns_number_u32(K_CV_PIXEL_FORMAT_TYPE_32_BGRA)?;
    ns_dictionary(&[(unsafe { kCVPixelBufferPixelFormatTypeKey }, &*pixel_format)])
}

fn pcm_audio_settings() -> Option<Retained<AnyObject>> {
    let format_id = ns_number_u32(K_AUDIO_FORMAT_LINEAR_PCM)?;
    let sample_rate = ns_number_f64(f64::from(AUDIO_SAMPLE_RATE))?;
    let channels = ns_number_u32(AUDIO_CHANNELS)?;
    let bit_depth = ns_number_u32(AUDIO_BITS_PER_SAMPLE)?;
    let is_float = ns_number_bool(false)?;
    let is_big_endian = ns_number_bool(false)?;
    let is_non_interleaved = ns_number_bool(false)?;
    unsafe {
        ns_dictionary(&[
            (AVFormatIDKey, &*format_id),
            (AVSampleRateKey, &*sample_rate),
            (AVNumberOfChannelsKey, &*channels),
            (AVLinearPCMBitDepthKey, &*bit_depth),
            (AVLinearPCMIsFloatKey, &*is_float),
            (AVLinearPCMIsBigEndianKey, &*is_big_endian),
            (AVLinearPCMIsNonInterleaved, &*is_non_interleaved),
        ])
    }
}

fn expected_output_size(width: u32, height: u32, target_size: Option<(u32, u32)>) -> (u32, u32) {
    match target_size {
        Some((w, h)) if w > 0 && h > 0 => (w, h),
        _ => (width, height),
    }
}

unsafe fn extract_video_frame(
    sample_buffer: *mut c_void,
    rotation: Rotation,
    target_size: Option<(u32, u32)>,
    pool: &FramePool,
) -> Option<TimedAvfFrame> {
    let pts = CMSampleBufferGetPresentationTimeStamp(sample_buffer);
    let timestamp = CMTimeGetSeconds(pts);
    let timestamp = if timestamp.is_finite() {
        timestamp.max(0.0)
    } else {
        0.0
    };
    let pixel_buffer = CMSampleBufferGetImageBuffer(sample_buffer);
    if pixel_buffer.is_null() {
        return None;
    }
    if CVPixelBufferLockBaseAddress(pixel_buffer, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY) != 0 {
        return None;
    }
    let result = (|| {
        let src_w = CVPixelBufferGetWidth(pixel_buffer);
        let src_h = CVPixelBufferGetHeight(pixel_buffer);
        let src_stride = CVPixelBufferGetBytesPerRow(pixel_buffer);
        let base = CVPixelBufferGetBaseAddress(pixel_buffer);
        if src_w == 0 || src_h == 0 || src_stride < src_w * 4 || base.is_null() {
            return None;
        }
        let (rot_w, rot_h) = if rotation.swaps_dimensions() {
            (src_h as u32, src_w as u32)
        } else {
            (src_w as u32, src_h as u32)
        };
        let (out_w, out_h) = expected_output_size(rot_w, rot_h, target_size);
        let row_bytes = src_w * 4;
        let byte_len = (out_w as usize)
            .checked_mul(out_h as usize)?
            .checked_mul(4)?;

        let mut bytes = if rotation == Rotation::None && (out_w, out_h) == (rot_w, rot_h) {
            let mut dst = pool.take(byte_len);
            for y in 0..src_h {
                let src_row = std::slice::from_raw_parts(base.add(y * src_stride), row_bytes);
                let dst_offset = y * row_bytes;
                dst[dst_offset..dst_offset + row_bytes].copy_from_slice(src_row);
            }
            dst
        } else if rotation == Rotation::None {
            let mut dst = pool.take(byte_len);
            let src_buf = VImageBuffer {
                data: base.cast(),
                height: src_h,
                width: src_w,
                row_bytes: src_stride,
            };
            let dst_buf = VImageBuffer {
                data: dst.as_mut_ptr().cast(),
                height: out_h as usize,
                width: out_w as usize,
                row_bytes: out_w as usize * 4,
            };
            if vImageScale_ARGB8888(
                &src_buf,
                &dst_buf,
                std::ptr::null_mut(),
                K_VIMAGE_DO_NOT_TILE,
            ) != 0
            {
                return None;
            }
            dst
        } else {
            let mut rotated = pool.take((rot_w as usize) * (rot_h as usize) * 4);
            rotate_bgra(base, src_w, src_h, src_stride, rotation, &mut rotated);
            if (out_w, out_h) == (rot_w, rot_h) {
                rotated
            } else {
                let mut dst = pool.take(byte_len);
                let src_buf = VImageBuffer {
                    data: rotated.as_mut_ptr().cast(),
                    height: rot_h as usize,
                    width: rot_w as usize,
                    row_bytes: rot_w as usize * 4,
                };
                let dst_buf = VImageBuffer {
                    data: dst.as_mut_ptr().cast(),
                    height: out_h as usize,
                    width: out_w as usize,
                    row_bytes: out_w as usize * 4,
                };
                if vImageScale_ARGB8888(
                    &src_buf,
                    &dst_buf,
                    std::ptr::null_mut(),
                    K_VIMAGE_DO_NOT_TILE,
                ) != 0
                {
                    return None;
                }
                dst
            }
        };

        for pixel in bytes.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }

        Some(TimedAvfFrame {
            timestamp,
            frame: DecodedFrame {
                width: out_w,
                height: out_h,
                bgra: pool.share(bytes),
            },
        })
    })();
    CVPixelBufferUnlockBaseAddress(pixel_buffer, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY);
    result
}

unsafe fn rotate_bgra(
    src: *const u8,
    src_w: usize,
    src_h: usize,
    src_stride: usize,
    rotation: Rotation,
    dst: &mut [u8],
) {
    match rotation {
        Rotation::None => {
            let row_bytes = src_w * 4;
            for y in 0..src_h {
                let row = std::slice::from_raw_parts(src.add(y * src_stride), row_bytes);
                let off = y * row_bytes;
                dst[off..off + row_bytes].copy_from_slice(row);
            }
        }
        Rotation::Cw90 => {
            let dst_w = src_h;
            for y in 0..src_h {
                let row = std::slice::from_raw_parts(src.add(y * src_stride), src_w * 4);
                for x in 0..src_w {
                    let dx = src_h - 1 - y;
                    let dy = x;
                    let si = x * 4;
                    let di = (dy * dst_w + dx) * 4;
                    dst[di..di + 4].copy_from_slice(&row[si..si + 4]);
                }
            }
        }
        Rotation::Cw180 => {
            for y in 0..src_h {
                let row = std::slice::from_raw_parts(src.add(y * src_stride), src_w * 4);
                let dy = src_h - 1 - y;
                for x in 0..src_w {
                    let dx = src_w - 1 - x;
                    let si = x * 4;
                    let di = (dy * src_w + dx) * 4;
                    dst[di..di + 4].copy_from_slice(&row[si..si + 4]);
                }
            }
        }
        Rotation::Cw270 => {
            let dst_w = src_h;
            for y in 0..src_h {
                let row = std::slice::from_raw_parts(src.add(y * src_stride), src_w * 4);
                for x in 0..src_w {
                    let dx = y;
                    let dy = src_w - 1 - x;
                    let si = x * 4;
                    let di = (dy * dst_w + dx) * 4;
                    dst[di..di + 4].copy_from_slice(&row[si..si + 4]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_classification_handles_cardinal_angles_and_rejects_shear() {
        let id = CGAffineTransform {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        };
        assert_eq!(Rotation::from_transform(id), Some(Rotation::None));
        let cw90 = CGAffineTransform {
            a: 0.0,
            b: 1.0,
            c: -1.0,
            d: 0.0,
            tx: 0.0,
            ty: 0.0,
        };
        assert_eq!(Rotation::from_transform(cw90), Some(Rotation::Cw90));
        let cw180 = CGAffineTransform {
            a: -1.0,
            b: 0.0,
            c: 0.0,
            d: -1.0,
            tx: 0.0,
            ty: 0.0,
        };
        assert_eq!(Rotation::from_transform(cw180), Some(Rotation::Cw180));
        let cw270 = CGAffineTransform {
            a: 0.0,
            b: -1.0,
            c: 1.0,
            d: 0.0,
            tx: 0.0,
            ty: 0.0,
        };
        assert_eq!(Rotation::from_transform(cw270), Some(Rotation::Cw270));
        let mirrored = CGAffineTransform {
            a: -1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        };
        assert_eq!(Rotation::from_transform(mirrored), None);
        let sheared = CGAffineTransform {
            a: 1.0,
            b: 0.0,
            c: 1.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        };
        assert_eq!(Rotation::from_transform(sheared), None);
    }

    #[test]
    fn rotate_bgra_rotates_pixels_clockwise() {
        let src = [1u8, 0, 0, 255, 2, 0, 0, 255, 3, 0, 0, 255, 4, 0, 0, 255];
        let mut dst = [0u8; 16];
        unsafe { rotate_bgra(src.as_ptr(), 2, 2, 8, Rotation::Cw90, &mut dst) };
        assert_eq!(
            dst,
            [3, 0, 0, 255, 1, 0, 0, 255, 4, 0, 0, 255, 2, 0, 0, 255,]
        );
    }

    #[test]
    fn avf_decodes_mov_video_and_m4a_audio_fixtures() {
        let dir = tempfile::tempdir().expect("temp dir");
        let video_path = dir.path().join("capture.mov");
        let audio_path = dir.path().join("mic.m4a");
        std::fs::write(
            &video_path,
            include_bytes!("../ui/parity/fixtures/capture.mov"),
        )
        .expect("write video fixture");
        std::fs::write(
            &audio_path,
            include_bytes!("../ui/parity/fixtures/mic-static-clock.m4a"),
        )
        .expect("write audio fixture");

        let mut decoder = AvfVideoDecoder::open(&video_path).expect("open mov with avf");
        let info = decoder.info();
        assert!(info.width > 0 && info.height > 0);
        assert!(info.duration > 0.0);
        let first = decoder.read_first(None).expect("read first frame");
        assert_eq!(first.width, info.width);
        assert_eq!(first.height, info.height);
        assert_eq!(first.bgra.len(), (info.width * info.height * 4) as usize);
        let later = decoder
            .read_frame(0.25, None, || false)
            .expect("read frame at 0.25s");
        assert_eq!(later.width, info.width);
        assert_eq!(later.height, info.height);

        let pcm = decode_audio(&audio_path).expect("decode m4a with avf");
        assert!(!pcm.is_empty());
        assert_eq!(pcm.len() % 2, 0);
    }

    #[test]
    fn avf_encoder_writes_h264_and_aac_with_exact_frame_order_and_audio_offset() {
        let dir = tempfile::tempdir().expect("temp dir");
        let output = dir.path().join("native-export.mp4");
        let cancelled = AtomicBool::new(false);
        let settings = crate::video::encoder::Settings {
            width: 320,
            height: 180,
            frame_rate: 12,
            bitrate: 1_500_000,
            has_audio: true,
        };
        let mut encoder = AvfVideoEncoder::create(&output, settings).expect("create avf encoder");
        let frame_duration = UNITS_PER_SECOND / 12;
        let audio_offset = frame_duration;

        let pcm: Vec<i16> = (0..AUDIO_SAMPLE_RATE as usize)
            .flat_map(|i| {
                let phase = i as f64 * 440.0 * std::f64::consts::TAU / f64::from(AUDIO_SAMPLE_RATE);
                let sample = (phase.sin() * 8_000.0) as i16;
                [sample, sample]
            })
            .collect();
        let pcm_bytes = crate::video::audio::to_bytes(&pcm);
        let silence_frames = ((audio_offset as u128 * u128::from(AUDIO_SAMPLE_RATE)
            + UNITS_PER_SECOND as u128 / 2)
            / UNITS_PER_SECOND as u128) as usize;
        let silence_bytes = vec![0u8; silence_frames * AUDIO_CHANNELS as usize * 2];
        let colors = [
            [48_u8, 32, 240, 255],
            [32, 64, 192, 255],
            [32, 192, 64, 255],
            [192, 64, 32, 255],
        ];
        encoder
            .write_audio(&silence_bytes, 0, &cancelled)
            .expect("write leading silence");
        encoder
            .write_audio(&pcm_bytes, audio_offset, &cancelled)
            .expect("write audio");
        for i in 0..12 {
            let color = match i {
                0 => colors[0],
                1..=3 => colors[1],
                4..=7 => colors[2],
                _ => colors[3],
            };
            encoder
                .write_video(&color.repeat(320 * 180), i * frame_duration, &cancelled)
                .expect("write video frame");
        }
        encoder.finish(&cancelled).expect("finish avf encoder");

        let mut decoder = AvfVideoDecoder::open(&output).expect("reopen exported mp4");
        let info = decoder.info();
        assert_eq!((info.width, info.height), (320, 180));
        assert!(
            info.duration >= 0.9 && info.duration <= 1.2,
            "{}",
            info.duration
        );
        for (time, expected) in [
            (0.0, [48_u8, 32, 240]),
            (1.0 / 12.0, [32, 64, 192]),
            (5.0 / 12.0, [32, 192, 64]),
            (10.0 / 12.0, [192, 64, 32]),
        ] {
            let frame = decoder
                .read_frame(time, None, || false)
                .expect("decoded frame");
            let center = (90 * 320 + 160) * 4;
            for ch in 0..3 {
                assert!(
                    frame.bgra[center + ch].abs_diff(expected[ch]) <= 12,
                    "color mismatch at {time}s ch={ch}: got {:?}, expected {:?}",
                    &frame.bgra[center..center + 3],
                    expected
                );
            }
        }
        let mut streamed = Vec::new();
        assert!(decode_audio_streaming(&output, &mut |chunk| {
            streamed.extend_from_slice(chunk);
            true
        }));
        assert!(!streamed.is_empty());
        assert_eq!(streamed.len() % 2, 0);
        let quiet_end = (silence_frames / 2) * AUDIO_CHANNELS as usize;
        let tone_start =
            (silence_frames + (AUDIO_SAMPLE_RATE as usize / 10)) * AUDIO_CHANNELS as usize;
        let tone_end = tone_start + (AUDIO_SAMPLE_RATE as usize / 5) * AUDIO_CHANNELS as usize;
        let quiet: f64 = streamed[..quiet_end]
            .iter()
            .map(|sample| f64::from(sample.unsigned_abs()))
            .sum::<f64>()
            / quiet_end as f64;
        let tone = &streamed[tone_start..tone_end];
        let active: f64 = tone
            .iter()
            .map(|sample| f64::from(sample.unsigned_abs()))
            .sum::<f64>()
            / tone.len() as f64;
        assert!(
            quiet < active / 20.0,
            "intro not silent: {quiet} vs {active}"
        );
        assert!(crate::video::audio::tone_strength(tone, 440.0) > 0.5);

        let mut stopped_chunks = 0_usize;
        assert!(decode_audio_streaming(&output, &mut |_| {
            stopped_chunks += 1;
            false
        }));
        assert_eq!(stopped_chunks, 1);
    }

    #[test]
    fn avf_encoder_handles_single_frame_mov_errors_and_early_drop() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cancelled = AtomicBool::new(false);
        let mov_path = dir.path().join("single.mov");
        let settings = crate::video::encoder::Settings {
            width: 160,
            height: 120,
            frame_rate: 10,
            bitrate: 500_000,
            has_audio: false,
        };
        let mut encoder = AvfVideoEncoder::create(&mov_path, settings).expect("create mov encoder");
        assert!(encoder.write_video(&[0u8; 8], 0, &cancelled).is_err());
        encoder
            .write_video(&[64u8; 160 * 120 * 4], 0, &cancelled)
            .expect("single frame");
        encoder.finish(&cancelled).expect("finish mov");
        let decoder = AvfVideoDecoder::open(&mov_path).expect("open mov");
        assert!(decoder.info().duration > 0.0, "single frame duration was 0");

        let empty_path = dir.path().join("empty.mp4");
        let empty = AvfVideoEncoder::create(&empty_path, settings).expect("create empty encoder");
        assert!(empty.finish(&cancelled).is_err());

        for iteration in 0..5 {
            let cancel = AtomicBool::new(false);
            let path = dir.path().join(format!("aborted-{iteration}.mp4"));
            let mut enc = AvfVideoEncoder::create(
                &path,
                crate::video::encoder::Settings {
                    width: 160,
                    height: 120,
                    frame_rate: 15,
                    bitrate: 500_000,
                    has_audio: true,
                },
            )
            .expect("create abortable encoder");
            let frame = [32u8; 160 * 120 * 4];
            let _ = enc.write_video(&frame, 0, &cancel);
            cancel.store(true, Ordering::Release);
            drop(enc);
        }

        let cancel_finish = AtomicBool::new(true);
        let path = dir.path().join("cancel-finish.mp4");
        let mut enc = AvfVideoEncoder::create(&path, settings).expect("create cancel finish");
        enc.write_video(&[12u8; 160 * 120 * 4], 0, &cancelled)
            .expect("frame");
        let err = enc.finish(&cancel_finish).unwrap_err();
        assert_eq!(err, "the export was cancelled");
    }

    #[test]
    fn avf_encoder_surfaces_async_writer_failure_without_hanging() {
        let dir = tempfile::tempdir().expect("temp dir");
        let output = dir.path().join("fail-fast.mp4");
        let cancelled = AtomicBool::new(false);
        let mut encoder = AvfVideoEncoder::create(
            &output,
            crate::video::encoder::Settings {
                width: 160,
                height: 120,
                frame_rate: 15,
                bitrate: 500_000,
                has_audio: true,
            },
        )
        .expect("create encoder");
        let frame = [40u8; 160 * 120 * 4];
        let pcm = vec![0u8; AUDIO_SAMPLE_RATE as usize * 4 / 10];
        encoder.write_video(&frame, 0, &cancelled).expect("first");
        let _ = encoder.write_video(&frame, 0, &cancelled);
        let start = Instant::now();
        let result = (0..12)
            .try_for_each(|i| encoder.write_audio(&pcm, i * (UNITS_PER_SECOND / 10), &cancelled));
        let outcome = result.and_then(|_| encoder.finish(&cancelled));
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
        assert!(
            matches!(outcome, Err(ref msg) if msg.contains("AVAssetWriter failed:")),
            "unexpected outcome: {outcome:?}"
        );
    }

    #[test]
    fn recent_avf_cache_tracks_exact_sequential_intervals_and_breaks_on_seek() {
        let make = |timestamp: f64, value: u8| TimedAvfFrame {
            timestamp,
            frame: DecodedFrame {
                width: 2,
                height: 2,
                bgra: vec![value; 16].into(),
            },
        };
        let mut recent = VecDeque::new();
        let mut bytes = 0usize;
        let mut sequence_active = false;

        AvfVideoDecoder::record_recent_in(
            &mut recent,
            &mut bytes,
            &mut sequence_active,
            &make(0.0, 1),
        );
        assert_eq!(
            AvfVideoDecoder::lookup_recent_in(&recent, 0.0, (2, 2)).map(|f| f.bgra[0]),
            Some(1)
        );
        assert!(AvfVideoDecoder::lookup_recent_in(&recent, 0.016, (2, 2)).is_none());

        AvfVideoDecoder::record_recent_in(
            &mut recent,
            &mut bytes,
            &mut sequence_active,
            &make(1.0 / 60.0, 2),
        );
        assert_eq!(
            AvfVideoDecoder::lookup_recent_in(&recent, 0.010, (2, 2)).map(|f| f.bgra[0]),
            Some(1)
        );
        assert!(AvfVideoDecoder::lookup_recent_in(&recent, 0.030, (2, 2)).is_none());

        sequence_active = false;
        AvfVideoDecoder::record_recent_in(
            &mut recent,
            &mut bytes,
            &mut sequence_active,
            &make(0.100, 3),
        );
        assert!(AvfVideoDecoder::lookup_recent_in(&recent, 0.050, (2, 2)).is_none());
        assert_eq!(
            AvfVideoDecoder::lookup_recent_in(&recent, 0.100, (2, 2)).map(|f| f.bgra[0]),
            Some(3)
        );

        sequence_active = false;
        AvfVideoDecoder::record_recent_in(
            &mut recent,
            &mut bytes,
            &mut sequence_active,
            &TimedAvfFrame {
                timestamp: 0.100,
                frame: DecodedFrame {
                    width: 4,
                    height: 4,
                    bgra: vec![4; 64].into(),
                },
            },
        );
        assert_eq!(
            AvfVideoDecoder::lookup_recent_in(&recent, 0.100, (4, 4)).map(|f| f.bgra[0]),
            Some(4)
        );
    }
}
