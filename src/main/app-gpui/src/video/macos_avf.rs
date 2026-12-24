use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::Path;

use objc2::msg_send;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_foundation::{NSArray, NSString, NSURL};

use crate::video::decoder::{DecodedFrame, VideoInfo};
use crate::video::encoder::{AUDIO_BITS_PER_SAMPLE, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use crate::video::frame_pool::FramePool;

const K_CV_PIXEL_FORMAT_TYPE_32_BGRA: u32 = 0x4247_5241;
const K_AUDIO_FORMAT_LINEAR_PCM: u32 = 0x6C70_636D;
const K_CV_PIXEL_BUFFER_LOCK_READ_ONLY: u64 = 1;
const K_VIMAGE_DO_NOT_TILE: u32 = 16;
const MAX_CACHE_FRAMES: usize = 6;
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
const K_AV_ASSET_READER_STATUS_READING: isize = 1;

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
struct VImageBuffer {
    data: *mut c_void,
    height: usize,
    width: usize,
    row_bytes: usize,
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeVideo: *const AnyObject;
    static AVMediaTypeAudio: *const AnyObject;
}

#[link(name = "AVFAudio", kind = "framework")]
unsafe extern "C" {
    static AVFormatIDKey: *const AnyObject;
    static AVSampleRateKey: *const AnyObject;
    static AVNumberOfChannelsKey: *const AnyObject;
    static AVLinearPCMBitDepthKey: *const AnyObject;
    static AVLinearPCMIsBigEndianKey: *const AnyObject;
    static AVLinearPCMIsFloatKey: *const AnyObject;
    static AVLinearPCMIsNonInterleaved: *const AnyObject;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    static kCMTimePositiveInfinity: CMTime;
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
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: *const AnyObject;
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

pub(crate) struct AvfVideoDecoder {
    asset: Retained<AnyObject>,
    track: Retained<AnyObject>,
    reader: Option<ActiveReader>,
    info: VideoInfo,
    rotation: Rotation,
    current: Option<TimedAvfFrame>,
    next: Option<TimedAvfFrame>,
    prefetch: VecDeque<TimedAvfFrame>,
    recent: VecDeque<TimedAvfFrame>,
    recent_bytes: usize,
    pool: FramePool,
    eof: bool,
}

impl AvfVideoDecoder {
    pub(crate) fn open(path: &Path) -> Option<Self> {
        autoreleasepool(|_| {
            let asset = create_url_asset(path)?;
            let track = first_track(&asset, unsafe { AVMediaTypeVideo })?;
            let audio_track = first_track(&asset, unsafe { AVMediaTypeAudio });

            let natural: CGSize = unsafe { msg_send![&*track, naturalSize] };
            let transform: CGAffineTransform = unsafe { msg_send![&*track, preferredTransform] };
            let rotation = Rotation::from_transform(transform)?;
            let nominal_fps: f32 = unsafe { msg_send![&*track, nominalFrameRate] };
            let asset_duration: CMTime = unsafe { msg_send![&*asset, duration] };
            let track_range: CMTimeRange = unsafe { msg_send![&*track, timeRange] };

            let mut width = natural.width.round().max(0.0) as u32;
            let mut height = natural.height.round().max(0.0) as u32;
            if rotation.swaps_dimensions() {
                std::mem::swap(&mut width, &mut height);
            }
            if width == 0 || height == 0 {
                return None;
            }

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

            let mut decoder = Self {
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
                pool: FramePool::new(8),
                eof: false,
            };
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
        let half_frame = 0.5 / self.info.frame_rate.max(1.0);
        let mut best: Option<&TimedAvfFrame> = None;
        for entry in &self.recent {
            if (entry.frame.width, entry.frame.height) != expected {
                continue;
            }
            if entry.timestamp <= time {
                match best {
                    Some(prev) if entry.timestamp <= prev.timestamp => {}
                    _ => best = Some(entry),
                }
            }
        }
        let candidate = best?;
        let next_exists = self.recent.iter().any(|entry| {
            (entry.frame.width, entry.frame.height) == expected
                && entry.timestamp > candidate.timestamp
                && entry.timestamp <= candidate.timestamp + (half_frame * 3.0)
        });
        if time - candidate.timestamp <= half_frame * 2.0 || next_exists {
            return Some(candidate.frame.clone());
        }
        None
    }

    fn record_recent(&mut self, frame: &TimedAvfFrame) {
        let byte_len = frame.frame.bgra.len();
        if byte_len > MAX_CACHE_BYTES {
            return;
        }
        if self
            .recent
            .back()
            .is_some_and(|back| (back.timestamp - frame.timestamp).abs() < 1e-6)
        {
            return;
        }
        while self.recent.len() >= MAX_CACHE_FRAMES
            || self.recent_bytes.saturating_add(byte_len) > MAX_CACHE_BYTES
        {
            let Some(evicted) = self.recent.pop_front() else {
                break;
            };
            self.recent_bytes = self.recent_bytes.saturating_sub(evicted.frame.bgra.len());
        }
        self.recent_bytes = self.recent_bytes.saturating_add(byte_len);
        self.recent.push_back(TimedAvfFrame {
            timestamp: frame.timestamp,
            frame: frame.frame.clone(),
        });
    }

    fn start_reader_at(&mut self, start_seconds: f64) -> Option<()> {
        self.reader = None;
        self.eof = false;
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

pub(crate) fn decode_audio(path: &Path) -> Option<Vec<i16>> {
    autoreleasepool(|_| unsafe {
        let asset = create_url_asset(path)?;
        let track = first_track(&asset, AVMediaTypeAudio)?;
        let reader_cls = AnyClass::get(c"AVAssetReader")?;
        let mut error: *mut AnyObject = std::ptr::null_mut();
        let reader: *mut AnyObject = msg_send![
            reader_cls,
            assetReaderWithAsset: &*asset,
            error: &mut error
        ];
        let reader = Retained::retain(reader)?;

        let settings = pcm_audio_settings()?;
        let output_cls = AnyClass::get(c"AVAssetReaderTrackOutput")?;
        let output: *mut AnyObject = msg_send![
            output_cls,
            assetReaderTrackOutputWithTrack: &*track,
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
        let _active = ActiveReader {
            reader: reader.clone(),
            output: output.clone(),
        };

        let mut samples: Vec<i16> = Vec::new();
        let mut scratch: Vec<u8> = Vec::new();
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
            if !block.is_null() {
                let len = CMBlockBufferGetDataLength(block);
                if len >= 2 {
                    scratch.resize(len, 0);
                    let copy_status =
                        CMBlockBufferCopyDataBytes(block, 0, len, scratch.as_mut_ptr().cast());
                    if copy_status == 0 {
                        samples.reserve(len / 2);
                        for pair in scratch[..len].as_chunks::<2>().0 {
                            samples.push(i16::from_le_bytes(*pair));
                        }
                    }
                }
            }
            CFRelease(sample_ptr);
        }

        (!samples.is_empty()).then_some(samples)
    })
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
}
