//! Video decoding for the editor preview. Media Foundation interfaces are not
//! agile, so the reader lives on one dedicated thread and callers talk to it
//! over a channel; decoded frames are plain byte buffers, which are `Send`.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
#[cfg(test)]
use std::sync::Arc;
use std::time::Duration;

use herogpui::gpui::BackgroundExecutor;

const FRAME_RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub duration: f64,
    pub frame_rate: f64,
    pub has_embedded_audio: Option<bool>,
}

impl VideoInfo {
    pub fn is_valid(self) -> bool {
        self.width > 0 && self.height > 0
    }

    pub fn frame_rate(self) -> f64 {
        if self.frame_rate.is_finite() && self.frame_rate > 0.0 {
            return self.frame_rate;
        }
        60.0
    }
}

fn force_opaque_bgra(bytes: &mut [u8]) {
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
}

fn align_even_capped(value: u32, cap: u32) -> u32 {
    let capped = value.min(cap);
    if capped <= 1 {
        return capped.max(1);
    }
    (capped & !1).max(2)
}

fn preview_decode_size(
    src_w: u32,
    src_h: u32,
    max_decode_size: Option<(u32, u32)>,
) -> Option<(u32, u32)> {
    max_decode_size.and_then(|limit| {
        let resolved = resolve_decode_dimensions(src_w, src_h, Some(limit));
        (resolved != (src_w, src_h)).then_some(resolved)
    })
}

pub fn resolve_decode_dimensions(
    src_w: u32,
    src_h: u32,
    max_size: Option<(u32, u32)>,
) -> (u32, u32) {
    if src_w == 0 || src_h == 0 {
        return (src_w, src_h);
    }
    let Some((max_w, max_h)) = max_size else {
        return (src_w, src_h);
    };
    if max_w == 0 || max_h == 0 || (src_w <= max_w && src_h <= max_h) {
        return (src_w, src_h);
    }
    let scale = (f64::from(max_w) / f64::from(src_w)).min(f64::from(max_h) / f64::from(src_h));
    let target_w = align_even_capped((f64::from(src_w) * scale).round() as u32, max_w.min(src_w));
    let target_h = align_even_capped((f64::from(src_h) * scale).round() as u32, max_h.min(src_h));
    (target_w, target_h)
}

pub(crate) fn downscale_bgra_frame(
    frame: &DecodedFrame,
    target_width: u32,
    target_height: u32,
    pool: &crate::video::frame_pool::FramePool,
) -> DecodedFrame {
    if target_width == 0
        || target_height == 0
        || frame.width == 0
        || frame.height == 0
        || (target_width == frame.width && target_height == frame.height)
    {
        return frame.clone();
    }
    let src_w = frame.width as usize;
    let src_h = frame.height as usize;
    let dst_w = target_width as usize;
    let dst_h = target_height as usize;
    let expected_src_len = src_w.saturating_mul(src_h).saturating_mul(4);
    if frame.bgra.len() < expected_src_len {
        return frame.clone();
    }
    let mut out = pool.take(dst_w * dst_h * 4);
    let src = frame.bgra.as_slice();
    let x_coords: Vec<(usize, usize, u32)> = (0..dst_w)
        .map(|x| {
            let num = (2 * x + 1) * src_w;
            let mapped_256 = (num * 128 / dst_w).saturating_sub(128);
            let max_256 = (src_w - 1) * 256;
            let clamped = mapped_256.min(max_256);
            let x0 = clamped >> 8;
            let x1 = (x0 + 1).min(src_w - 1);
            let frac = (clamped & 0xFF) as u32;
            (x0 * 4, x1 * 4, frac)
        })
        .collect();
    let max_y_256 = (src_h - 1) * 256;
    let dst_row_bytes = dst_w * 4;
    let out_ptr = out.as_mut_ptr() as usize;
    let rows_per_band = if dst_w * dst_h >= 262_144 && dst_h >= 64 {
        dst_h.div_ceil(crate::render::blur::pool_worker_count().max(1))
    } else {
        dst_h
    };
    let bands = dst_h.div_ceil(rows_per_band);
    crate::render::blur::run_parallel(bands, |band| {
        let y_start = band * rows_per_band;
        let y_end = (y_start + rows_per_band).min(dst_h);
        let band_len = (y_end - y_start) * dst_row_bytes;
        let dst = unsafe {
            std::slice::from_raw_parts_mut((out_ptr + y_start * dst_row_bytes) as *mut u8, band_len)
        };
        for y in y_start..y_end {
            let num = (2 * y + 1) * src_h;
            let clamped_y = (num * 128 / dst_h).saturating_sub(128).min(max_y_256);
            let y0 = clamped_y >> 8;
            let y1 = (y0 + 1).min(src_h - 1);
            let wy = (clamped_y & 0xFF) as u32;
            let wy_inv = 256 - wy;
            let row0 = y0 * src_w * 4;
            let row1 = y1 * src_w * 4;
            let dst_row = (y - y_start) * dst_row_bytes;
            for (x, &(x0, x1, wx)) in x_coords.iter().enumerate() {
                let wx_inv = 256 - wx;
                let p00 = row0 + x0;
                let p10 = row0 + x1;
                let p01 = row1 + x0;
                let p11 = row1 + x1;
                let dst_offset = dst_row + x * 4;
                let top0 = u32::from(src[p00]) * wx_inv + u32::from(src[p10]) * wx;
                let bot0 = u32::from(src[p01]) * wx_inv + u32::from(src[p11]) * wx;
                let top1 = u32::from(src[p00 + 1]) * wx_inv + u32::from(src[p10 + 1]) * wx;
                let bot1 = u32::from(src[p01 + 1]) * wx_inv + u32::from(src[p11 + 1]) * wx;
                let top2 = u32::from(src[p00 + 2]) * wx_inv + u32::from(src[p10 + 2]) * wx;
                let bot2 = u32::from(src[p01 + 2]) * wx_inv + u32::from(src[p11 + 2]) * wx;
                dst[dst_offset] = ((top0 * wy_inv + bot0 * wy + 32_768) >> 16).min(255) as u8;
                dst[dst_offset + 1] = ((top1 * wy_inv + bot1 * wy + 32_768) >> 16).min(255) as u8;
                dst[dst_offset + 2] = ((top2 * wy_inv + bot2 * wy + 32_768) >> 16).min(255) as u8;
                dst[dst_offset + 3] = 255;
            }
        }
    });
    DecodedFrame {
        width: target_width,
        height: target_height,
        bgra: pool.share(out),
    }
}

/// A decoded frame in BGRA, the layout GPUI composites in.
#[derive(Clone)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: crate::video::frame_pool::FrameBytes,
}

impl DecodedFrame {
    pub(crate) fn to_pixmap(&self) -> Option<tiny_skia::Pixmap> {
        let mut pixmap = tiny_skia::Pixmap::new(self.width.max(1), self.height.max(1))?;
        self.write_to_pixmap(&mut pixmap)?;
        Some(pixmap)
    }

    pub(crate) fn write_to_pixmap(&self, pixmap: &mut tiny_skia::Pixmap) -> Option<()> {
        if (pixmap.width(), pixmap.height()) != (self.width.max(1), self.height.max(1)) {
            return None;
        }
        let target = pixmap.data_mut();
        if target.len() != self.bgra.len() {
            return None;
        }
        #[cfg(target_os = "macos")]
        if permute_bgra(&self.bgra, target, self.width.max(1), self.height.max(1)) {
            return Some(());
        }
        crate::video::composition::opaque::copy_bgra_to_rgba(&self.bgra, target);
        Some(())
    }
}

#[cfg(target_os = "macos")]
fn permute_bgra(source: &[u8], target: &mut [u8], width: u32, height: u32) -> bool {
    use std::ffi::c_void;

    #[repr(C)]
    struct ImageBuffer {
        data: *mut c_void,
        height: usize,
        width: usize,
        row_bytes: usize,
    }

    #[link(name = "Accelerate", kind = "framework")]
    unsafe extern "C" {
        fn vImagePermuteChannels_ARGB8888(
            source: *const ImageBuffer,
            target: *const ImageBuffer,
            channel_map: *const u8,
            flags: u32,
        ) -> isize;
    }

    const DO_NOT_TILE: u32 = 16;
    const BGRA_TO_RGBA: [u8; 4] = [2, 1, 0, 3];
    let width = width as usize;
    let height = height as usize;
    let row_bytes = width * 4;
    let Some(size) = row_bytes.checked_mul(height) else {
        return false;
    };
    if source.len() != size || target.len() != size {
        return false;
    }
    let source = ImageBuffer {
        data: source.as_ptr().cast_mut().cast(),
        height,
        width,
        row_bytes,
    };
    let target = ImageBuffer {
        data: target.as_mut_ptr().cast(),
        ..source
    };
    unsafe {
        vImagePermuteChannels_ARGB8888(&source, &target, BGRA_TO_RGBA.as_ptr(), DO_NOT_TILE) == 0
    }
}

pub(crate) type FrameCancellation = smol::channel::Receiver<()>;

async fn wait_for_cancellation(signal: Option<&FrameCancellation>) {
    if let Some(signal) = signal {
        let _ = signal.recv().await;
    } else {
        std::future::pending().await
    }
}

const STREAM_SEEK_PREROLL: f64 = 2.0;

fn bounded_time(time: f64, info: VideoInfo) -> f64 {
    if info.duration <= 0.0 {
        return time.max(0.0);
    }
    time.clamp(0.0, info.duration)
}

pub(crate) fn needs_stream_seek(previous: f64, requested: f64) -> bool {
    requested < previous || requested - previous > STREAM_SEEK_PREROLL
}

enum FramePosition {
    First,
    Time(f64, Option<(u32, u32)>),
}

enum Command {
    Frame(FrameCommand),
    ReleaseFrames,
    SetMaxDecodeSize(Option<(u32, u32)>),
    SetPlaybackActive(bool),
}

struct FrameCommand {
    position: FramePosition,
    reply: FrameReply,
    cancelled: Option<FrameCancellation>,
    superseded: Option<FrameCancellation>,
    abandoned: FrameCancellation,
}

enum FrameReply {
    Blocking(Sender<Option<DecodedFrame>>),
    Supersedable(smol::channel::Sender<Option<DecodedFrame>>),
}

impl FrameReply {
    fn send(self, frame: Option<DecodedFrame>) {
        match self {
            Self::Blocking(reply) => {
                let _ = reply.send(frame);
            }
            Self::Supersedable(reply) => {
                let _ = reply.try_send(frame);
            }
        }
    }
}

pub(crate) struct PendingFrame {
    reply: Receiver<Option<DecodedFrame>>,
    _waiting: smol::channel::Sender<()>,
}

impl PendingFrame {
    pub(crate) fn wait(self) -> Option<DecodedFrame> {
        self.reply.recv_timeout(FRAME_RESPONSE_TIMEOUT).ok()?
    }
}

pub struct VideoDecoder {
    commands: Sender<Command>,
    info: VideoInfo,
}

pub(crate) struct DecoderOpening {
    commands: Sender<Command>,
    info: smol::channel::Receiver<Option<VideoInfo>>,
}

impl DecoderOpening {
    fn finish(self) -> Option<VideoDecoder> {
        self.finish_interruptible(None, None).ok().flatten()
    }

    pub(crate) fn finish_interruptible(
        self,
        cancelled: Option<&FrameCancellation>,
        superseded: Option<&FrameCancellation>,
    ) -> Result<Option<VideoDecoder>, Self> {
        let info = smol::block_on(smol::future::or(
            async {
                wait_for_cancellation(cancelled).await;
                Err(())
            },
            smol::future::or(async { Ok(self.info.recv().await.ok().flatten()) }, async {
                wait_for_cancellation(superseded).await;
                Err(())
            }),
        ));
        match info {
            Ok(info) => Ok(info
                .filter(|info| info.is_valid())
                .map(|info| VideoDecoder {
                    commands: self.commands,
                    info,
                })),
            Err(()) => Err(self),
        }
    }

    pub(crate) fn release_frames(&self) {
        let _ = self.commands.send(Command::ReleaseFrames);
    }

    pub(crate) fn request_warmup(
        &self,
        time: f64,
        cancelled: FrameCancellation,
    ) -> Option<Receiver<()>> {
        request_warmup(&self.commands, time, cancelled)
    }
}

impl VideoDecoder {
    pub fn open(path: &Path) -> Option<Self> {
        Self::begin_open(path)?.finish()
    }

    pub fn open_with_max_size(path: &Path, max_decode_size: Option<(u32, u32)>) -> Option<Self> {
        Self::begin_open_with_max_size(path, max_decode_size)?.finish()
    }

    #[cfg(test)]
    pub(crate) fn from_frame_fn_for_test(
        info: VideoInfo,
        render: impl Fn(f64) -> Vec<u8> + Send + 'static,
    ) -> Self {
        let (commands, rx) = mpsc::channel::<Command>();
        let _ = std::thread::Builder::new()
            .name("test-video-decoder".into())
            .spawn(move || {
                while let Ok(command) = rx.recv() {
                    if let Command::Frame(frame) = command {
                        let time = match frame.position {
                            FramePosition::First => 0.0,
                            FramePosition::Time(time, _) => time,
                        };
                        let bgra = render(time);
                        let result = Some(DecodedFrame {
                            width: info.width,
                            height: info.height,
                            bgra: crate::video::frame_pool::FrameBytes::from(bgra),
                        });
                        frame.reply.send(result);
                    }
                }
            });
        Self { commands, info }
    }

    pub(crate) fn begin_open(path: &Path) -> Option<DecoderOpening> {
        Self::begin_open_with_max_size(path, None)
    }

    pub(crate) fn begin_open_with_max_size(
        path: &Path,
        max_decode_size: Option<(u32, u32)>,
    ) -> Option<DecoderOpening> {
        let (commands, command_rx) = mpsc::channel();
        let (info_tx, info) = smol::channel::bounded(1);
        let owned = path.to_path_buf();

        std::thread::Builder::new()
            .name("video-decoder".into())
            .spawn(move || backend::run(owned, max_decode_size, command_rx, info_tx))
            .ok()?;

        Some(DecoderOpening { commands, info })
    }

    pub fn set_preview_max_size(&self, max_decode_size: Option<(u32, u32)>) {
        let _ = self
            .commands
            .send(Command::SetMaxDecodeSize(max_decode_size));
    }

    pub fn set_playback_active(&self, active: bool) {
        let _ = self.commands.send(Command::SetPlaybackActive(active));
    }

    pub(crate) fn begin_frame_at(&self, time: f64) -> Option<PendingFrame> {
        self.begin_frame_at_size(time, None, None)
    }

    pub(crate) fn begin_frame_at_size(
        &self,
        time: f64,
        size: Option<(u32, u32)>,
        cancelled: Option<&FrameCancellation>,
    ) -> Option<PendingFrame> {
        request_frame(
            &self.commands,
            FramePosition::Time(time.max(0.0), size),
            cancelled.cloned(),
        )
    }
    pub fn info(&self) -> VideoInfo {
        self.info
    }

    pub fn frame_at(&self, time: f64) -> Option<DecodedFrame> {
        self.frame_at_interruptible(time, None)
    }

    pub(crate) fn first_frame(&self) -> Option<DecodedFrame> {
        request_frame(&self.commands, FramePosition::First, None)?.wait()
    }

    pub(crate) fn frame_at_interruptible(
        &self,
        time: f64,
        cancelled: Option<&FrameCancellation>,
    ) -> Option<DecodedFrame> {
        self.frame_at_size(time, None, cancelled)
    }

    pub(crate) fn frame_at_size(
        &self,
        time: f64,
        size: Option<(u32, u32)>,
        cancelled: Option<&FrameCancellation>,
    ) -> Option<DecodedFrame> {
        self.begin_frame_at_size(time, size, cancelled)?.wait()
    }

    pub(crate) async fn frame_at_supersedable(
        &self,
        time: f64,
        cancelled: Option<&FrameCancellation>,
        superseded: &FrameCancellation,
        executor: &BackgroundExecutor,
    ) -> Option<DecodedFrame> {
        let timeout = executor.timer(FRAME_RESPONSE_TIMEOUT);
        let (reply, received) = smol::channel::bounded(1);
        let _waiting = queue_frame(
            &self.commands,
            FramePosition::Time(time.max(0.0), None),
            FrameReply::Supersedable(reply),
            cancelled.cloned(),
            Some(superseded.clone()),
        )?;
        smol::future::or(async { received.recv().await.ok().flatten() }, async {
            smol::future::or(
                smol::future::or(
                    wait_for_cancellation(cancelled),
                    wait_for_cancellation(Some(superseded)),
                ),
                timeout,
            )
            .await;
            None
        })
        .await
    }

    pub(crate) fn release_frames(&self) {
        let _ = self.commands.send(Command::ReleaseFrames);
    }

    pub(crate) fn request_warmup(
        &self,
        time: f64,
        cancelled: FrameCancellation,
    ) -> Option<Receiver<()>> {
        request_warmup(&self.commands, time, cancelled)
    }
}

fn request_frame(
    commands: &Sender<Command>,
    position: FramePosition,
    cancelled: Option<FrameCancellation>,
) -> Option<PendingFrame> {
    let (reply, received) = mpsc::channel();
    let waiting = queue_frame(
        commands,
        position,
        FrameReply::Blocking(reply),
        cancelled,
        None,
    )?;
    Some(PendingFrame {
        reply: received,
        _waiting: waiting,
    })
}

fn queue_frame(
    commands: &Sender<Command>,
    position: FramePosition,
    reply: FrameReply,
    cancelled: Option<FrameCancellation>,
    superseded: Option<FrameCancellation>,
) -> Option<smol::channel::Sender<()>> {
    let (waiting, abandoned) = smol::channel::bounded(1);
    commands
        .send(Command::Frame(FrameCommand {
            position,
            reply,
            cancelled,
            superseded,
            abandoned,
        }))
        .ok()?;
    Some(waiting)
}

fn request_warmup(
    commands: &Sender<Command>,
    time: f64,
    cancelled: FrameCancellation,
) -> Option<Receiver<()>> {
    let pending = request_frame(
        commands,
        FramePosition::Time(time.max(0.0), None),
        Some(cancelled),
    )?;
    let (reply, completion) = mpsc::channel();
    smol::unblock(move || {
        let _ = pending.wait();
        let _ = reply.send(());
    })
    .detach();
    Some(completion)
}

#[cfg(windows)]
mod backend {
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
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
                let _ = info_tx.try_send(None);
                CoUninitialize();
                return;
            }

            let pool = crate::video::frame_pool::FramePool::new(FRAME_POOL_CAPACITY);
            let Some((mut reader, info, initial_frame)) =
                open_reader_with_fallback(&path, &pool, initial_max_decode_size)
            else {
                let _ = info_tx.try_send(None);
                let _ = MFShutdown();
                CoUninitialize();
                return;
            };

            let _ = info_tx.try_send(Some(info));
            if !info.is_valid() {
                drop(reader);
                let _ = MFShutdown();
                CoUninitialize();
                return;
            }

            let mut cursor = DecodeCursor {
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
                        if max_decode_size != next {
                            max_decode_size = next;
                            preview_pool.clear();
                            if reader.output_size != next
                                && reader.try_reconfigure_output_size(&path, info, next)
                            {
                                cursor.clear();
                                prefetch_eof = false;
                            }
                        }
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
                    Some((width, height)) if width > 0 && height > 0 => Some((width, height)),
                    Some(_) => None,
                    None => preview_decode_size(info.width, info.height, max_decode_size),
                };
                if target_size != reader.output_size
                    && reader.try_reconfigure_output_size(&path, info, target_size)
                {
                    cursor.clear();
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
            CoUninitialize();
        }
    }

    struct ActiveReader {
        source: IMFSourceReader,
        _dxva: Option<DxvaContext>,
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
            if let Some((source, dxva, frame_info)) =
                open_reader_with_mode(path, self.hardware, requested)
            {
                self.source = source;
                self._dxva = dxva;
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
            let frame_info = if self.frame_info.is_valid() {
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
            if stream_flags
                & (MF_SOURCE_READERF_ERROR.0 as u32 | MF_SOURCE_READERF_ENDOFSTREAM.0 as u32)
                != 0
            {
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
            let frame_info = if self.frame_info.is_valid() {
                self.frame_info
            } else {
                info
            };
            let frame = read_frame(
                &self.source,
                time,
                info,
                frame_info,
                cursor,
                pool,
                is_interrupted,
            );
            if frame.is_some() || is_interrupted() || !self.hardware {
                return frame;
            }
            let (source, dxva, sw_info) = open_reader_with_mode(path, false, self.output_size)?;
            self.source = source;
            self._dxva = dxva;
            self.frame_info = sw_info;
            self.hardware = false;
            cursor.clear();
            read_frame(
                &self.source,
                time,
                info,
                sw_info,
                cursor,
                pool,
                is_interrupted,
            )
        }
    }

    unsafe fn open_reader_with_fallback(
        path: &Path,
        pool: &crate::video::frame_pool::FramePool,
        initial_max_size: Option<(u32, u32)>,
    ) -> Option<(ActiveReader, VideoInfo, Option<TimedFrame>)> {
        if let Some((source, dxva, mut info)) = open_reader_with_mode(path, true, None) {
            let desired = initial_max_size.and_then(|limit| {
                let resolved = resolve_decode_dimensions(info.width, info.height, Some(limit));
                (resolved != (info.width, info.height)).then_some(resolved)
            });
            let (source, dxva, output_size, frame_info) = match desired {
                Some(size) => match open_reader_with_mode(path, true, Some(size)) {
                    Some((scaled_source, scaled_dxva, scaled_info)) => {
                        (scaled_source, scaled_dxva, Some(size), scaled_info)
                    }
                    None => (source, dxva, None, info),
                },
                None => (source, dxva, None, info),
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
                    _dxva: dxva,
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
        let (source, dxva, info) = open_reader_with_mode(path, false, None)?;
        let reader = ActiveReader {
            source,
            _dxva: dxva,
            output_size: None,
            failed_output_size: None,
            frame_info: info,
            hardware: false,
        };
        Some((reader, info, None))
    }

    unsafe fn open_reader_with_mode(
        path: &Path,
        hardware: bool,
        scaled_size: Option<(u32, u32)>,
    ) -> Option<(IMFSourceReader, Option<DxvaContext>, VideoInfo)> {
        let dxva = if hardware {
            create_dxva_context()
        } else {
            None
        };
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
                if let Some(ctx) = dxva.as_ref() {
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
        Some((reader, dxva, info))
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

        if let Ok(media_type) =
            reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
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
        current: Option<TimedFrame>,
        next: Option<TimedFrame>,
        lookahead: std::collections::VecDeque<TimedFrame>,
    }

    impl DecodeCursor {
        fn needs_seek(&self, position: i64) -> bool {
            self.current.as_ref().is_none_or(|current| {
                position < current.timestamp
                    || position.saturating_sub(current.timestamp) > FORWARD_SEEK_THRESHOLD_HNS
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
        frame_info: VideoInfo,
        cursor: &mut DecodeCursor,
        pool: &crate::video::frame_pool::FramePool,
        is_interrupted: &dyn Fn() -> bool,
    ) -> Option<DecodedFrame> {
        const TIMESTAMP_TOLERANCE: i64 = 100;
        let position = (bounded_time(time, info) * UNITS_PER_SECOND).round() as i64;
        if cursor.needs_seek(position) {
            set_reader_position(reader, position)?;
            cursor.clear();
        }

        cursor.drain_lookahead(position, TIMESTAMP_TOLERANCE);
        if cursor
            .next
            .as_ref()
            .is_some_and(|next| next.timestamp > position.saturating_add(TIMESTAMP_TOLERANCE))
            || cursor.current.as_ref().is_some_and(|current| {
                current.timestamp >= position.saturating_sub(TIMESTAMP_TOLERANCE)
                    && current.timestamp <= position.saturating_add(TIMESTAMP_TOLERANCE)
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
            if stream_flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                if let Some((timestamp, sample)) = candidate {
                    let frame = copy_sample(&sample, frame_info, pool)?;
                    cursor.replace_current(Some(TimedFrame { timestamp, frame }));
                    cursor.replace_next(None);
                } else if !retried_tail && cursor.frame().is_none() && info.duration > 0.0 {
                    retried_tail = true;
                    let tail = ((info.duration - 1.0 / info.frame_rate()).max(0.0)
                        * UNITS_PER_SECOND)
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
            if timestamp > position.saturating_add(TIMESTAMP_TOLERANCE) {
                if let Some((timestamp, sample)) = candidate {
                    let frame = copy_sample(&sample, frame_info, pool)?;
                    cursor.replace_current(Some(TimedFrame { timestamp, frame }));
                }
                let frame = copy_sample(&sample, frame_info, pool)?;
                cursor.replace_next(Some(TimedFrame { timestamp, frame }));
                return cursor.frame();
            }
            if timestamp >= position.saturating_sub(TIMESTAMP_TOLERANCE) {
                let frame = copy_sample(&sample, frame_info, pool)?;
                cursor.replace_current(Some(TimedFrame { timestamp, frame }));
                cursor.replace_next(None);
                return cursor.frame();
            }
            candidate = Some((timestamp, sample));
        }
    }

    unsafe fn copy_sample(
        sample: &IMFSample,
        info: VideoInfo,
        pool: &crate::video::frame_pool::FramePool,
    ) -> Option<DecodedFrame> {
        let buffer = sample.ConvertToContiguousBuffer().ok()?;
        let stride = (info.width * 4) as i32;

        // RGB32 frames are bottom-up unless the buffer reports otherwise, so
        // the 2D interface is preferred when the decoder offers it.
        if let Ok(two_d) = buffer.cast::<IMF2DBuffer2>() {
            let mut scanline = std::ptr::null_mut();
            let mut pitch = 0i32;
            let mut start = std::ptr::null_mut();
            let mut length = 0u32;
            two_d
                .Lock2DSize(
                    MF2DBuffer_LockFlags_Read,
                    &mut scanline,
                    &mut pitch,
                    &mut start,
                    &mut length,
                )
                .ok()?;
            let frame = copy_rows(scanline, pitch, info, pool);
            let _ = two_d.Unlock2D();
            return frame;
        }

        let mut data = std::ptr::null_mut();
        let mut max_length = 0u32;
        let mut current_length = 0u32;
        buffer
            .Lock(&mut data, Some(&mut max_length), Some(&mut current_length))
            .ok()?;
        let frame = copy_rows(data, stride, info, pool);
        let _ = buffer.Unlock();
        frame
    }

    /// Copies `info.height` rows, honouring a negative pitch (bottom-up).
    unsafe fn copy_rows(
        start: *mut u8,
        pitch: i32,
        info: VideoInfo,
        pool: &crate::video::frame_pool::FramePool,
    ) -> Option<DecodedFrame> {
        if start.is_null() || info.width == 0 || info.height == 0 {
            return None;
        }
        let row_bytes = (info.width * 4) as usize;
        let height = info.height as usize;
        let mut bgra = pool.take(row_bytes * height);
        blit_bgra_rows(start, pitch, row_bytes, height, &mut bgra);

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
                current: Some(timed_frame(10_000_000, 1)),
                next: None,
                lookahead: std::collections::VecDeque::new(),
            };
            assert!(cursor.needs_seek(9_000_000));
            assert!(cursor.needs_seek(51_000_000));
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
                let (source, dxva, info) = open_reader_with_mode(&path, false, None).unwrap();
                let mut reader = ActiveReader {
                    source,
                    _dxva: dxva,
                    output_size: None,
                    failed_output_size: None,
                    frame_info: info,
                    hardware: true,
                };
                let mut cursor = DecodeCursor {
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
                assert!(
                    read_frame(&reader.source, 0.1, info, info, &mut cursor, &pool, &|| {
                        false
                    })
                    .is_none()
                );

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
        fn unknown_duration_does_not_clamp_playback_to_zero() {
            let info = VideoInfo {
                duration: 0.0,
                frame_rate: 60.0,
                ..Default::default()
            };
            assert_eq!(bounded_time(2.9, info), 2.9);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod backend {
    use super::*;
    use std::io::{BufRead as _, BufReader, Read};
    use std::process::{Child, Command as ProcessCommand, Stdio};

    struct TimedFrame {
        timestamp: f64,
        frame: DecodedFrame,
    }

    #[derive(Clone, Copy, Default)]
    struct MediaInfo {
        video: VideoInfo,
        start_time: f64,
        scaling: Scaling,
    }

    #[derive(Clone, Copy, Default)]
    enum Scaling {
        #[default]
        Native,
        SquarePixels,
        Preview,
    }

    struct DecoderProcess {
        child: Child,
        frames: smol::channel::Receiver<Option<TimedFrame>>,
        pool: crate::video::frame_pool::FramePool,
        seek_start: f64,
        fallback_seek_start: Option<f64>,
        current: Option<TimedFrame>,
        next: Option<TimedFrame>,
        prefetch: std::collections::VecDeque<TimedFrame>,
        eof: bool,
    }

    const RECENT_CACHE_FRAMES: usize = 6;
    const RECENT_CACHE_BYTES: usize = 64 * 1024 * 1024;
    const PREFETCH_DEPTH: usize = 3;

    #[derive(Default)]
    struct RecentFrameCache {
        frames: std::collections::VecDeque<TimedFrame>,
        bytes: usize,
    }

    impl RecentFrameCache {
        fn clear(&mut self) {
            self.frames.clear();
            self.bytes = 0;
        }

        fn record(&mut self, frame: &TimedFrame) {
            let byte_len = frame.frame.bgra.len();
            if byte_len > RECENT_CACHE_BYTES {
                return;
            }
            if self
                .frames
                .back()
                .is_some_and(|back| (back.timestamp - frame.timestamp).abs() < 1e-6)
            {
                return;
            }
            while self.frames.len() >= RECENT_CACHE_FRAMES
                || self.bytes.saturating_add(byte_len) > RECENT_CACHE_BYTES
            {
                let Some(evicted) = self.frames.pop_front() else {
                    break;
                };
                self.bytes = self.bytes.saturating_sub(evicted.frame.bgra.len());
            }
            self.bytes = self.bytes.saturating_add(byte_len);
            self.frames.push_back(TimedFrame {
                timestamp: frame.timestamp,
                frame: frame.frame.clone(),
            });
        }

        fn lookup(&self, time: f64, frame_rate: f64, expected: (u32, u32)) -> Option<DecodedFrame> {
            let half_frame = 0.5 / frame_rate.max(1.0);
            let mut best: Option<&TimedFrame> = None;
            for entry in &self.frames {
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
            let next_exists = self.frames.iter().any(|entry| {
                (entry.frame.width, entry.frame.height) == expected
                    && entry.timestamp > candidate.timestamp
                    && entry.timestamp <= candidate.timestamp + half_frame * 3.0
            });
            if time - candidate.timestamp <= half_frame * 2.0 || next_exists {
                return Some(candidate.frame.clone());
            }
            None
        }
    }

    fn probe_hwaccel(ffmpeg: &Path) -> Option<&'static str> {
        #[cfg(target_os = "macos")]
        let candidate = "videotoolbox";
        #[cfg(target_os = "linux")]
        let candidate = {
            let entries = std::fs::read_dir("/dev/dri").ok()?;
            let mut found = false;
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("renderD")
                    && std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(entry.path())
                        .is_ok()
                {
                    found = true;
                    break;
                }
            }
            if !found {
                return None;
            }
            "vaapi"
        };
        let output = crate::video::command_output(
            crate::util::process::command(ffmpeg)
                .args(["-hide_banner", "-loglevel", "error", "-hwaccels"])
                .stdin(Stdio::null()),
            Duration::from_secs(5),
        )
        .ok()?;
        if !output.status.success() {
            return None;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        stdout
            .lines()
            .any(|line| line.trim() == candidate)
            .then_some(candidate)
    }

    fn disabled_hwaccels() -> &'static std::sync::Mutex<std::collections::HashSet<PathBuf>> {
        static DISABLED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
            std::sync::OnceLock::new();
        DISABLED.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
    }

    fn disable_hwaccel(ffmpeg: &Path) {
        if let Ok(mut guard) = disabled_hwaccels().lock() {
            guard.insert(ffmpeg.to_path_buf());
        }
    }

    fn preferred_hwaccel(ffmpeg: &Path) -> Option<&'static str> {
        if disabled_hwaccels()
            .lock()
            .is_ok_and(|guard| guard.contains(ffmpeg))
        {
            return None;
        }
        static CACHE: std::sync::OnceLock<
            std::sync::Mutex<std::collections::HashMap<PathBuf, Option<&'static str>>>,
        > = std::sync::OnceLock::new();
        let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
        if let Ok(guard) = cache.lock() {
            if let Some(&cached) = guard.get(ffmpeg) {
                return cached;
            }
        }
        let detected = probe_hwaccel(ffmpeg);
        if let Ok(mut guard) = cache.lock() {
            guard.insert(ffmpeg.to_path_buf(), detected);
        }
        detected
    }

    impl DecoderProcess {
        fn advance(&mut self, frame: TimedFrame) {
            self.current = Some(frame);
        }
    }

    impl Drop for DecoderProcess {
        fn drop(&mut self) {
            self.pool.clear();
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    #[cfg(target_os = "macos")]
    fn run_avf(
        mut avf: crate::video::macos_avf::AvfVideoDecoder,
        initial_max_decode_size: Option<(u32, u32)>,
        commands: Receiver<Command>,
        info_tx: smol::channel::Sender<Option<VideoInfo>>,
    ) {
        let info = avf.info();
        let _ = info_tx.try_send(Some(info));
        let mut max_decode_size = initial_max_decode_size;
        let mut playback_active = false;
        loop {
            let command =
                if playback_active && avf.can_prefetch() && avf.prefetch_len() < PREFETCH_DEPTH {
                    match commands.try_recv() {
                        Ok(command) => command,
                        Err(mpsc::TryRecvError::Empty) => {
                            let target_size =
                                preview_decode_size(info.width, info.height, max_decode_size);
                            avf.prefetch_one(target_size);
                            continue;
                        }
                        Err(mpsc::TryRecvError::Disconnected) => break,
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
                    avf.clear_frames();
                    continue;
                }
                Command::SetMaxDecodeSize(next) => {
                    max_decode_size = next;
                    continue;
                }
                Command::SetPlaybackActive(active) => {
                    playback_active = active;
                    if !active {
                        avf.clear_prefetch();
                    }
                    continue;
                }
            };
            let wait = FrameWait {
                cancelled: cancelled.as_ref(),
                superseded: superseded.as_ref(),
                abandoned: Some(&abandoned),
            };
            if wait.is_interrupted() {
                reply.send(None);
                continue;
            }
            let explicit_size = match position {
                FramePosition::First => None,
                FramePosition::Time(_, size) => size,
            };
            let target_size = explicit_size
                .or_else(|| preview_decode_size(info.width, info.height, max_decode_size));
            let frame = match position {
                FramePosition::First => avf.read_first(target_size),
                FramePosition::Time(time, _) => {
                    avf.read_frame(time, target_size, || wait.is_interrupted())
                }
            };
            reply.send(frame);
        }
    }

    pub fn run(
        path: PathBuf,
        initial_max_decode_size: Option<(u32, u32)>,
        commands: Receiver<Command>,
        info_tx: smol::channel::Sender<Option<VideoInfo>>,
    ) {
        #[cfg(target_os = "macos")]
        if let Some(avf) = crate::video::macos_avf::AvfVideoDecoder::open(&path) {
            run_avf(avf, initial_max_decode_size, commands, info_tx);
            return;
        }
        let ffmpeg = crate::video::ffmpeg_path();
        let Some(media) = describe(&ffmpeg, &path) else {
            let _ = info_tx.try_send(None);
            return;
        };
        let _ = info_tx.try_send(Some(media.video));
        let mut decoder: Option<DecoderProcess> = None;
        let mut recent = RecentFrameCache::default();
        let mut decoder_size = None;
        let mut max_decode_size = initial_max_decode_size;
        let mut playback_active = false;
        loop {
            let command = if playback_active
                && decoder
                    .as_ref()
                    .is_some_and(|proc| !proc.eof && proc.prefetch.len() < PREFETCH_DEPTH)
            {
                match commands.try_recv() {
                    Ok(command) => command,
                    Err(mpsc::TryRecvError::Empty) => {
                        if let Some(proc) = decoder.as_mut() {
                            match proc.frames.try_recv() {
                                Ok(Some(frame)) => {
                                    recent.record(&frame);
                                    proc.prefetch.push_back(frame);
                                    continue;
                                }
                                Ok(None) | Err(smol::channel::TryRecvError::Closed) => {
                                    proc.eof = true;
                                    continue;
                                }
                                Err(smol::channel::TryRecvError::Empty) => match commands.recv() {
                                    Ok(command) => command,
                                    Err(_) => break,
                                },
                            }
                        } else {
                            continue;
                        }
                    }
                    Err(mpsc::TryRecvError::Disconnected) => break,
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
                    drop(decoder.take());
                    recent.clear();
                    continue;
                }
                Command::SetMaxDecodeSize(next) => {
                    max_decode_size = next;
                    continue;
                }
                Command::SetPlaybackActive(active) => {
                    playback_active = active;
                    if !active {
                        if let Some(proc) = decoder.as_mut() {
                            proc.prefetch.clear();
                        }
                    }
                    continue;
                }
            };
            handle_ffmpeg_frame(
                &ffmpeg,
                &path,
                media,
                &mut decoder,
                &mut recent,
                &mut decoder_size,
                max_decode_size,
                position,
                reply,
                cancelled,
                superseded,
                abandoned,
            );
        }
    }

    fn handle_ffmpeg_frame(
        ffmpeg: &Path,
        path: &Path,
        media: MediaInfo,
        decoder: &mut Option<DecoderProcess>,
        recent: &mut RecentFrameCache,
        decoder_size: &mut Option<(u32, u32)>,
        max_decode_size: Option<(u32, u32)>,
        position: FramePosition,
        reply: FrameReply,
        cancelled: Option<FrameCancellation>,
        superseded: Option<FrameCancellation>,
        abandoned: FrameCancellation,
    ) {
        let wait = FrameWait {
            cancelled: cancelled.as_ref(),
            superseded: superseded.as_ref(),
            abandoned: Some(&abandoned),
        };
        if wait.is_interrupted() {
            reply.send(None);
            return;
        }
        let explicit_size = match position {
            FramePosition::First => None,
            FramePosition::Time(_, size) => size,
        };
        let size = explicit_size.or_else(|| {
            preview_decode_size(media.video.width, media.video.height, max_decode_size)
        });
        if size != *decoder_size {
            drop(decoder.take());
            *decoder_size = size;
        }
        let mut media = media;
        if let Some((width, height)) = size {
            media.video.width = width;
            media.video.height = height;
            media.scaling = Scaling::Preview;
        }
        let frame = match position {
            FramePosition::First => {
                read_first_frame_with_cache(ffmpeg, path, media, decoder, recent, wait)
            }
            FramePosition::Time(time, _) => {
                let bounded = bounded_time(time, media.video).next_up();
                if let Some(cached) = recent.lookup(
                    bounded,
                    media.video.frame_rate(),
                    (media.video.width, media.video.height),
                ) {
                    Some(cached)
                } else {
                    read_frame_with_cache(ffmpeg, path, time, media, decoder, recent, wait)
                }
            }
        };
        reply.send(frame);
    }

    fn describe(ffmpeg: &Path, path: &Path) -> Option<MediaInfo> {
        let output = crate::video::command_output(
            crate::util::process::command(ffmpeg)
                .args(["-hide_banner", "-i"])
                .arg(path)
                .stdin(Stdio::null()),
            std::time::Duration::from_secs(10),
        )
        .ok()?;
        let metadata = String::from_utf8_lossy(&output.stderr);
        let mut stream = metadata.lines().skip_while(|line| !line.contains("Video:"));
        let video = stream.next()?;
        let (mut width, mut height) = video
            .split(|character: char| character.is_whitespace() || character == ',')
            .find_map(parse_dimensions)?;
        let aspect = sample_aspect(video).unwrap_or((1, 1));
        let scaling = if aspect.0 == aspect.1 {
            Scaling::Native
        } else {
            Scaling::SquarePixels
        };
        (width, height) = square_pixel_size(width, height, aspect)?;
        let rotation = stream
            .take_while(|line| !line.trim_start().starts_with("Stream #"))
            .find_map(parse_rotation);
        if rotation.is_some_and(rotation_swaps_dimensions) {
            std::mem::swap(&mut width, &mut height);
        }
        let words: Vec<_> = video.split_whitespace().collect();
        let frame_rate = words
            .windows(2)
            .find(|pair| pair[1].trim_matches(',') == "fps")
            .and_then(|pair| pair[0].parse::<f64>().ok())
            .unwrap_or(60.0);
        let timing = metadata
            .lines()
            .find_map(|line| line.split_once("Duration: ").map(|(_, value)| value));
        let duration = timing
            .and_then(|value| value.split(',').next())
            .and_then(parse_duration)
            .unwrap_or(0.0);
        let start_time = timing
            .and_then(|value| value.split_once("start: ").map(|(_, value)| value))
            .and_then(|value| value.split(',').next())
            .and_then(|value| value.parse().ok())
            .unwrap_or(0.0);
        Some(MediaInfo {
            video: VideoInfo {
                width,
                height,
                duration,
                frame_rate,
                has_embedded_audio: Some(metadata.lines().any(|line| {
                    line.trim_start().starts_with("Stream #0:")
                        && line
                            .split_once(": ")
                            .is_some_and(|(_, stream)| stream.starts_with("Audio:"))
                })),
            },
            start_time,
            scaling,
        })
    }

    fn sample_aspect(video: &str) -> Option<(u32, u32)> {
        let (_, ratio) = video.split_once("[SAR ")?;
        let (num, den) = ratio
            .split_whitespace()
            .next()?
            .trim_end_matches(']')
            .split_once(':')?;
        let (num, den) = (num.parse().ok()?, den.parse().ok()?);
        (num > 0 && den > 0).then_some((num, den))
    }

    fn square_pixel_size(width: u32, height: u32, (num, den): (u32, u32)) -> Option<(u32, u32)> {
        if num == den {
            return Some((width, height));
        }
        let expand = |size: u32, num: u32, den: u32| {
            let rounded = (u64::from(size) * u64::from(num) + u64::from(den / 2)) / u64::from(den);
            u32::try_from(rounded).ok()
        };
        let (width, height) = if num > den {
            (expand(width, num, den)?, height)
        } else {
            (width, expand(height, den, num)?)
        };
        let frame_bytes = u64::from(width)
            .checked_mul(u64::from(height))?
            .checked_mul(4)?;
        (frame_bytes <= image::Limits::default().max_alloc.unwrap_or(u64::MAX))
            .then_some((width, height))
    }

    fn parse_dimensions(value: &str) -> Option<(u32, u32)> {
        let value = value.trim_matches(|character: char| !character.is_ascii_alphanumeric());
        let (width, height) = value.split_once('x')?;
        let width = width.parse().ok()?;
        let height = height.parse().ok()?;
        (width > 0 && height > 0).then_some((width, height))
    }

    fn parse_duration(value: &str) -> Option<f64> {
        let mut parts = value.trim().split(':');
        let hours = parts.next()?.parse::<f64>().ok()?;
        let minutes = parts.next()?.parse::<f64>().ok()?;
        let seconds = parts.next()?.parse::<f64>().ok()?;
        Some(hours * 3600.0 + minutes * 60.0 + seconds)
    }

    fn parse_rotation(metadata: &str) -> Option<f64> {
        metadata.lines().find_map(|line| {
            let (_, rotation) = line.split_once("rotation of ")?;
            rotation.split_whitespace().next()?.parse().ok()
        })
    }

    fn rotation_swaps_dimensions(rotation: f64) -> bool {
        (rotation.abs().rem_euclid(180.0) - 90.0).abs() < 0.5
    }

    #[derive(Clone, Copy, Default)]
    struct FrameWait<'a> {
        cancelled: Option<&'a FrameCancellation>,
        superseded: Option<&'a FrameCancellation>,
        abandoned: Option<&'a FrameCancellation>,
    }

    impl FrameWait<'_> {
        fn is_interrupted(self) -> bool {
            self.cancelled.is_some_and(FrameCancellation::is_closed)
                || self.superseded.is_some_and(FrameCancellation::is_closed)
                || self.abandoned.is_some_and(FrameCancellation::is_closed)
        }

        async fn interrupted(self) -> FrameReadError {
            smol::future::or(
                async {
                    smol::future::or(
                        wait_for_cancellation(self.cancelled),
                        wait_for_cancellation(self.superseded),
                    )
                    .await;
                    FrameReadError::Cancelled
                },
                async {
                    wait_for_cancellation(self.abandoned).await;
                    FrameReadError::TimedOut
                },
            )
            .await
        }
    }

    fn read_first_frame_with_cache(
        ffmpeg: &Path,
        path: &Path,
        media: MediaInfo,
        decoder: &mut Option<DecoderProcess>,
        recent: &mut RecentFrameCache,
        wait: FrameWait<'_>,
    ) -> Option<DecodedFrame> {
        if wait.is_interrupted() {
            return None;
        }
        drop(decoder.take());
        let hwaccel = preferred_hwaccel(ffmpeg);
        let mut process = start_with_hwaccel(ffmpeg, path, media, 0.0, None, hwaccel)?;
        let mut frame = smol::block_on(wait_for_first_frame_with_cache(
            &mut process,
            Some(recent),
            wait,
        ));
        if frame.is_none() && hwaccel.is_some() && !wait.is_interrupted() {
            disable_hwaccel(ffmpeg);
            drop(process);
            process = start_with_hwaccel(ffmpeg, path, media, 0.0, None, None)?;
            frame = smol::block_on(wait_for_first_frame_with_cache(
                &mut process,
                Some(recent),
                wait,
            ));
        }
        let frame = frame?;
        *decoder = Some(process);
        Some(frame)
    }

    #[cfg(test)]
    async fn wait_for_first_frame(
        decoder: &mut DecoderProcess,
        wait: FrameWait<'_>,
    ) -> Option<DecodedFrame> {
        wait_for_first_frame_with_cache(decoder, None, wait).await
    }

    async fn wait_for_first_frame_with_cache(
        decoder: &mut DecoderProcess,
        recent: Option<&mut RecentFrameCache>,
        wait: FrameWait<'_>,
    ) -> Option<DecodedFrame> {
        let frame = smol::future::or(
            async {
                wait.interrupted().await;
                None
            },
            async { decoder.frames.recv().await.ok().flatten() },
        )
        .await?;
        if let Some(recent) = recent {
            recent.record(&frame);
        }
        decoder.next = Some(frame);
        selected_frame(decoder)
    }

    #[cfg(test)]
    fn read_frame(
        ffmpeg: &Path,
        path: &Path,
        time: f64,
        media: MediaInfo,
        decoder: &mut Option<DecoderProcess>,
        wait: FrameWait<'_>,
    ) -> Option<DecodedFrame> {
        let mut recent = RecentFrameCache::default();
        read_frame_with_cache(ffmpeg, path, time, media, decoder, &mut recent, wait)
    }

    fn read_frame_with_cache(
        ffmpeg: &Path,
        path: &Path,
        time: f64,
        media: MediaInfo,
        decoder: &mut Option<DecoderProcess>,
        recent: &mut RecentFrameCache,
        wait: FrameWait<'_>,
    ) -> Option<DecodedFrame> {
        if wait.is_interrupted() {
            return None;
        }
        let time = bounded_time(time, media.video).next_up();
        if let Some(decoder) = decoder.as_mut() {
            while let Some(front) = decoder.prefetch.front() {
                if front.timestamp <= time {
                    let frame = decoder.prefetch.pop_front().unwrap();
                    decoder.advance(frame);
                    decoder.next = None;
                    continue;
                }
                if decoder.next.is_none() {
                    decoder.next = decoder.prefetch.pop_front();
                }
                break;
            }
            if let Some(next) = decoder.next.take_if(|next| next.timestamp <= time) {
                decoder.advance(next);
            }
        }
        let restart = decoder.as_ref().is_none_or(|decoder| {
            let bracketed = decoder.current.as_ref().is_some_and(|current| {
                current.timestamp <= time
                    && decoder
                        .next
                        .as_ref()
                        .is_some_and(|next| time < next.timestamp)
            });
            let position = decoder
                .current
                .as_ref()
                .or(decoder.next.as_ref())
                .map_or(decoder.seek_start, |frame| frame.timestamp);
            !bracketed && needs_stream_seek(position, time)
        });
        let hwaccel = preferred_hwaccel(ffmpeg);
        let used_hwaccel = restart && hwaccel.is_some();
        let (mut process, used_trim) = if restart {
            drop(decoder.take());
            let preroll_start = (time - STREAM_SEEK_PREROLL).max(0.0);
            let seek_start = if preroll_start > 0.0 { time } else { 0.0 };
            let lookbehind = time - 1.0 / media.video.frame_rate();
            let trim_start = (lookbehind > 0.0)
                .then_some(lookbehind + media.start_time)
                .filter(|start| start.is_finite() && *start > 0.0);
            let mut process =
                start_with_hwaccel(ffmpeg, path, media, seek_start, trim_start, hwaccel)?;
            process.fallback_seek_start =
                (preroll_start > 0.0 || trim_start.is_some()).then_some(preroll_start);
            (process, trim_start)
        } else {
            (decoder.take()?, None)
        };
        let mut frame = smol::block_on(wait_for_frame_with_cache(
            &mut process,
            Some(recent),
            time,
            wait,
        ));
        if matches!(frame, Ok(None)) && used_hwaccel && !wait.is_interrupted() {
            disable_hwaccel(ffmpeg);
            let seek_start = process.seek_start;
            let fallback = process.fallback_seek_start;
            drop(process);
            process = start_with_hwaccel(ffmpeg, path, media, seek_start, used_trim, None)?;
            process.fallback_seek_start = fallback;
            frame = smol::block_on(wait_for_frame_with_cache(
                &mut process,
                Some(recent),
                time,
                wait,
            ));
        }
        if process.current.is_some() {
            process.fallback_seek_start = None;
        }
        if let Some(preroll_start) = process.fallback_seek_start.filter(|_| frame.is_ok()) {
            drop(process);
            process = start_with_hwaccel(ffmpeg, path, media, preroll_start, None, None)?;
            frame = smol::block_on(wait_for_frame_with_cache(
                &mut process,
                Some(recent),
                time,
                wait,
            ));
        }
        if matches!(frame, Ok(Some(_)) | Err(FrameReadError::Cancelled)) {
            *decoder = Some(process);
        }
        frame.ok().flatten()
    }

    #[derive(Debug)]
    enum FrameReadError {
        Cancelled,
        TimedOut,
    }

    #[cfg(test)]
    async fn wait_for_frame(
        decoder: &mut DecoderProcess,
        time: f64,
        wait: FrameWait<'_>,
    ) -> Result<Option<DecodedFrame>, FrameReadError> {
        wait_for_frame_with_cache(decoder, None, time, wait).await
    }

    async fn wait_for_frame_with_cache(
        decoder: &mut DecoderProcess,
        mut recent: Option<&mut RecentFrameCache>,
        time: f64,
        wait: FrameWait<'_>,
    ) -> Result<Option<DecodedFrame>, FrameReadError> {
        if let Some(next) = decoder.next.take_if(|next| next.timestamp <= time) {
            decoder.advance(next);
        }
        if decoder
            .next
            .as_ref()
            .is_some_and(|next| next.timestamp > time)
        {
            return Ok(selected_frame(decoder));
        }

        let mut interrupt = std::pin::pin!(async { Err(wait.interrupted().await) });
        while let Some(frame) = smol::future::or(interrupt.as_mut(), async {
            Ok(decoder.frames.recv().await.ok().flatten())
        })
        .await?
        {
            if let Some(recent) = recent.as_deref_mut() {
                recent.record(&frame);
            }
            if frame.timestamp <= time {
                decoder.advance(frame);
                continue;
            }
            decoder.next = Some(frame);
            break;
        }
        Ok(selected_frame(decoder))
    }

    fn selected_frame(decoder: &DecoderProcess) -> Option<DecodedFrame> {
        decoder
            .current
            .as_ref()
            .or(decoder.next.as_ref())
            .map(|frame| frame.frame.clone())
    }

    const FRAME_SOCKET_BUFFER: usize = 1024 * 1024;
    const MAX_FRAME_SOCKET_SEND_BUFFER: usize = 4 * 1024 * 1024;

    fn frame_socket(frame_size: usize) -> Option<(std::os::unix::net::UnixStream, Stdio)> {
        use std::os::fd::{AsRawFd, OwnedFd};
        use std::os::unix::net::UnixStream;

        if frame_size <= FRAME_SOCKET_BUFFER {
            return None;
        }
        let (reader, writer) = UnixStream::pair().ok()?;
        let configure_buffer = |fd, option, capacity: usize| {
            let capacity = capacity as libc::c_int;
            unsafe {
                libc::setsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    option,
                    (&capacity as *const libc::c_int).cast(),
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                ) == 0
            }
        };
        if !configure_buffer(reader.as_raw_fd(), libc::SO_RCVBUF, FRAME_SOCKET_BUFFER) {
            return None;
        }
        let capacity = frame_size.min(MAX_FRAME_SOCKET_SEND_BUFFER);
        let writer_fd = writer.as_raw_fd();
        if !configure_buffer(writer_fd, libc::SO_SNDBUF, capacity)
            && !configure_buffer(writer_fd, libc::SO_SNDBUF, FRAME_SOCKET_BUFFER)
        {
            return None;
        }
        Some((reader, Stdio::from(OwnedFd::from(writer))))
    }

    fn spawn_frame_reader(
        mut command: ProcessCommand,
        frame_size: usize,
    ) -> Option<(Child, Box<dyn Read + Send>)> {
        if let Some((reader, stdout)) = frame_socket(frame_size) {
            if let Ok(child) = command.stdout(stdout).spawn() {
                return Some((child, Box::new(reader)));
            }
        }

        let mut child = command.stdout(Stdio::piped()).spawn().ok()?;
        if let Some(output) = child.stdout.take() {
            return Some((child, Box::new(output)));
        }
        let _ = child.kill();
        let _ = child.wait();
        None
    }

    fn start_with_hwaccel(
        ffmpeg: &Path,
        path: &Path,
        media: MediaInfo,
        seek_start: f64,
        trim_start: Option<f64>,
        hwaccel: Option<&str>,
    ) -> Option<DecoderProcess> {
        let MediaInfo {
            video: info,
            start_time,
            scaling,
        } = media;
        let frame_size = info.width as usize * info.height as usize * 4;
        let filter = match scaling {
            Scaling::Native => "showinfo=checksum=0".to_owned(),
            mode => {
                let flags = if matches!(mode, Scaling::Preview) {
                    ":flags=fast_bilinear"
                } else {
                    ""
                };
                format!(
                    "scale={}:{}{flags},setsar=1,showinfo=checksum=0",
                    info.width, info.height
                )
            }
        };
        let filter = if let Some(trim_start) = trim_start {
            format!("trim=start={trim_start:.9},{filter}")
        } else {
            filter
        };
        let seek_start = seek_start.max(0.0);
        let mut command = crate::util::process::command(ffmpeg);
        command.args(["-hide_banner", "-loglevel", "info", "-copyts"]);
        if let Some(hwaccel) = hwaccel {
            command.args(["-hwaccel", hwaccel]);
        }
        if seek_start > 0.0 {
            command.args(["-ss", &format!("{seek_start:.6}"), "-noaccurate_seek"]);
        }
        command
            .args(["-threads", "0"])
            .arg("-i")
            .arg(path)
            .args([
                "-map",
                "0:v:0",
                "-an",
                "-vf",
                &filter,
                "-fps_mode",
                "passthrough",
                "-threads:v",
                "0",
                "-thread_queue_size",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "bgra",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::piped());
        let (mut child, mut output) = spawn_frame_reader(command, frame_size)?;
        let Some(stderr) = child.stderr.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        };
        let (timestamp_tx, timestamp_rx) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("ffmpeg-timestamp-reader".into())
            .spawn(move || {
                let mut time_base = None;
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    if let Some(parsed) = parse_time_base(&line) {
                        time_base = Some(parsed);
                        continue;
                    }
                    let Some(timestamp) = parse_pts_time(&line, time_base) else {
                        continue;
                    };
                    if timestamp_tx.send(timestamp).is_err() {
                        return;
                    }
                }
            })
            .is_err()
        {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        #[cfg(all(feature = "parity", target_os = "macos"))]
        let trace_pid =
            std::env::var_os("PORATAKE_NATIVE_SMOKE_VIDEO_PLAYBACK").map(|_| child.id());
        let (frame_tx, frames) = smol::channel::bounded(3);
        let pool = crate::video::frame_pool::FramePool::new(5);
        let reader_pool = pool.clone();
        if std::thread::Builder::new()
            .name("ffmpeg-frame-reader".into())
            .spawn(move || {
                #[cfg(all(feature = "parity", target_os = "macos"))]
                let _ = trace_pid;
                while let Ok(timestamp) = timestamp_rx.recv() {
                    #[cfg(all(feature = "parity", target_os = "macos"))]
                    let timestamp_started = trace_pid.map(|_| std::time::Instant::now());
                    #[cfg(all(feature = "parity", target_os = "macos"))]
                    let timestamp_received = trace_pid.map(|_| std::time::Instant::now());
                    #[cfg(all(feature = "parity", target_os = "macos"))]
                    let (mut bytes, reused) = match reader_pool.try_take(frame_size) {
                        Ok(bytes) => (bytes, true),
                        Err(bytes) => (bytes, false),
                    };
                    #[cfg(not(all(feature = "parity", target_os = "macos")))]
                    let mut bytes = reader_pool.take(frame_size);
                    let payload = bytes.as_mut_slice();
                    #[cfg(all(feature = "parity", target_os = "macos"))]
                    let (payload, payload_phases) = if trace_pid.is_some() {
                        let allocated = std::time::Instant::now();
                        let (first, rest) = payload.split_at_mut(1);
                        if output.read_exact(first).is_err() {
                            break;
                        }
                        (rest, Some((allocated, std::time::Instant::now())))
                    } else {
                        (payload, None)
                    };
                    if output.read_exact(payload).is_err() {
                        break;
                    }
                    force_opaque_bgra(bytes.as_mut_slice());
                    #[cfg(all(feature = "parity", target_os = "macos"))]
                    if let (
                        Some(pid),
                        Some(started),
                        Some(received),
                        Some((allocated, first_byte)),
                    ) = (
                        trace_pid,
                        timestamp_started,
                        timestamp_received,
                        payload_phases,
                    ) {
                        let finished = std::time::Instant::now();
                        println!(
                            "VIDEO_SMOKE pipe {pid} {:.6} {:.3} {:.3} {:.3} {:.3} {:.3} {reused}",
                            timestamp - start_time,
                            received.duration_since(started).as_secs_f64() * 1000.,
                            finished.duration_since(received).as_secs_f64() * 1000.,
                            allocated.duration_since(received).as_secs_f64() * 1000.,
                            first_byte.duration_since(allocated).as_secs_f64() * 1000.,
                            finished.duration_since(first_byte).as_secs_f64() * 1000.,
                        );
                    }
                    if frame_tx
                        .send_blocking(Some(TimedFrame {
                            timestamp: timestamp - start_time,
                            frame: DecodedFrame {
                                width: info.width,
                                height: info.height,
                                bgra: reader_pool.share(bytes),
                            },
                        }))
                        .is_err()
                    {
                        return;
                    }
                }
                let _ = frame_tx.send_blocking(None);
            })
            .is_err()
        {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        Some(DecoderProcess {
            child,
            frames,
            pool,
            seek_start,
            fallback_seek_start: None,
            current: None,
            next: None,
            prefetch: std::collections::VecDeque::new(),
            eof: false,
        })
    }

    fn parse_time_base(line: &str) -> Option<(u64, u64)> {
        let (_, base) = line.split_once("config in time_base: ")?;
        let base = base.split(',').next()?;
        let (numerator, denominator) = base.split_once('/')?;
        let numerator = numerator.trim().parse::<u64>().ok()?;
        let denominator = denominator.trim().parse::<u64>().ok()?;
        (numerator > 0 && denominator > 0).then_some((numerator, denominator))
    }

    fn parse_pts_time(line: &str, time_base: Option<(u64, u64)>) -> Option<f64> {
        if let Some((numerator, denominator)) = time_base {
            let pts = line.split_once(" pts:")?.1.split_whitespace().next()?;
            if let Ok(pts) = pts.parse::<i64>() {
                return Some(pts as f64 * numerator as f64 / denominator as f64);
            }
        }
        let (_, timestamp) = line.split_once("pts_time:")?;
        timestamp.split_whitespace().next()?.parse().ok()
    }

    #[cfg(test)]
    mod tests {
        use std::os::unix::fs::PermissionsExt as _;

        use super::*;

        fn fake_ffmpeg() -> tempfile::TempDir {
            let directory = tempfile::tempdir().expect("temp directory");
            let executable = directory.path().join("ffmpeg");
            std::fs::write(
                &executable,
                r#"#!/bin/sh
case "$*" in
  *'-i'*'showinfo=checksum=0'*'-threads:v'*'rawvideo'*)
    if [ -f "$0.previous" ]; then
      read -r previous < "$0.previous"
      if kill -0 "$previous" 2>/dev/null; then exit 1; fi
    fi
    printf x >> "$0.count"
    if [ -f "$0.fail-once" ]; then
      rm "$0.fail-once"
      exit 1
    fi
    printf '[Parsed_showinfo] n:0 pts:5 pts_time:5 duration:1\n' >&2
    printf '\003\002\001\377\006\005\004\377'
    printf '[Parsed_showinfo] n:1 pts:15 pts_time:15 duration:1\n' >&2
    printf '\011\010\007\377\014\013\012\377'
    ;;
  *)
    printf 'Duration: 00:00:20.00, start: 5.000000, bitrate: 1 kb/s\nStream #0:0: Video: h264, bgra, 2x1, 1 fps\n' >&2
    printf '    title: Audio: example\n' >&2
    if [ -f "$0.with-audio" ]; then
      printf 'Stream #0:1(und): Audio: aac, 48000 Hz, stereo\n' >&2
    fi
    exit 1
    ;;
esac
"#,
            )
            .expect("fake FFmpeg");
            let mut permissions = std::fs::metadata(&executable)
                .expect("fake FFmpeg metadata")
                .permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(executable, permissions).expect("fake FFmpeg permissions");
            directory
        }

        #[test]
        fn superseded_frame_wait_leaves_the_decoder_available() {
            let (frames_tx, frames) = smol::channel::bounded(1);
            let mut decoder = DecoderProcess {
                child: ProcessCommand::new("/bin/sh")
                    .args(["-c", ":"])
                    .spawn()
                    .unwrap(),
                frames,
                pool: crate::video::frame_pool::FramePool::new(1),
                seek_start: 0.0,
                fallback_seek_start: None,
                current: None,
                next: None,
                prefetch: std::collections::VecDeque::new(),
                eof: false,
            };
            let (cancel, cancelled) = smol::channel::bounded(1);
            smol::block_on(async {
                let wait = FrameWait {
                    cancelled: Some(&cancelled),
                    superseded: None,
                    abandoned: None,
                };
                let mut pending = std::pin::pin!(wait_for_frame(&mut decoder, 1.0, wait));
                assert!(smol::future::poll_once(pending.as_mut()).await.is_none());
                cancel.close();
                assert!(matches!(pending.await, Err(FrameReadError::Cancelled)));
            });

            frames_tx
                .send_blocking(Some(TimedFrame {
                    timestamp: 0.5,
                    frame: DecodedFrame {
                        width: 1,
                        height: 1,
                        bgra: vec![10, 20, 30, 255].into(),
                    },
                }))
                .unwrap();
            let frame = smol::block_on(wait_for_frame(&mut decoder, 0.0, FrameWait::default()))
                .unwrap()
                .unwrap();
            assert_eq!(frame.bgra.as_slice(), [10, 20, 30, 255]);

            let (_, reply) = mpsc::channel();
            let (waiting, abandoned) = smol::channel::bounded(1);
            let caller = PendingFrame {
                reply,
                _waiting: waiting,
            };
            smol::block_on(async {
                let wait = FrameWait {
                    cancelled: None,
                    superseded: None,
                    abandoned: Some(&abandoned),
                };
                let mut pending = std::pin::pin!(wait_for_frame(&mut decoder, 1.0, wait));
                assert!(smol::future::poll_once(pending.as_mut()).await.is_none());
                drop(caller);
                assert!(matches!(pending.await, Err(FrameReadError::TimedOut)));
            });
        }

        #[test]
        fn first_frame_is_available_before_lookahead_and_kept_for_playback() {
            let (frames_tx, frames) = smol::channel::bounded(1);
            let mut decoder = DecoderProcess {
                child: ProcessCommand::new("/usr/bin/true").spawn().unwrap(),
                frames,
                pool: crate::video::frame_pool::FramePool::new(1),
                seek_start: 0.0,
                fallback_seek_start: None,
                current: None,
                next: None,
                prefetch: std::collections::VecDeque::new(),
                eof: false,
            };
            frames_tx
                .send_blocking(Some(TimedFrame {
                    timestamp: 0.0,
                    frame: DecodedFrame {
                        width: 1,
                        height: 1,
                        bgra: vec![10, 20, 30, 255].into(),
                    },
                }))
                .unwrap();
            smol::block_on(async {
                let mut first =
                    std::pin::pin!(wait_for_first_frame(&mut decoder, FrameWait::default()));
                let frame = smol::future::poll_once(first.as_mut())
                    .await
                    .expect("poster can be decoded while the second frame is unavailable")
                    .unwrap();
                assert_eq!(frame.bgra.as_slice(), [10, 20, 30, 255]);
            });
            assert!(decoder.current.is_none());
            assert_eq!(decoder.next.as_ref().unwrap().timestamp, 0.0);
            smol::block_on(async {
                let mut pending =
                    std::pin::pin!(wait_for_frame(&mut decoder, 0.0, FrameWait::default()));
                assert!(smol::future::poll_once(pending.as_mut()).await.is_none());
                frames_tx.close();
                let frame = pending.await.unwrap().unwrap();
                assert_eq!(frame.bgra.as_slice(), [10, 20, 30, 255]);
            });
        }

        #[test]
        fn decoder_reuses_only_unshared_frame_storage() {
            let pool = crate::video::frame_pool::FramePool::new(1);
            let mut decoder = DecoderProcess {
                child: ProcessCommand::new("/usr/bin/true").spawn().unwrap(),
                frames: smol::channel::bounded(1).1,
                pool: pool.clone(),
                seek_start: 0.0,
                fallback_seek_start: None,
                current: None,
                next: None,
                prefetch: std::collections::VecDeque::new(),
                eof: false,
            };
            let frame = |timestamp, byte| TimedFrame {
                timestamp,
                frame: DecodedFrame {
                    width: 1,
                    height: 1,
                    bgra: pool.share(vec![byte, 0, 0, 255]),
                },
            };
            decoder.advance(frame(0.0, 10));
            let held = selected_frame(&decoder).unwrap();
            decoder.advance(frame(1.0, 20));
            assert_eq!(pool.take(4), vec![0, 0, 0, 0]);
            assert_eq!(held.bgra[0], 10);

            let current = decoder.current.as_ref().unwrap();
            let cached = current.frame.bgra.downgrade();
            let address = current.frame.bgra.as_ptr();
            decoder.advance(frame(2.0, 30));
            let bytes = pool.take(4);
            assert_eq!(bytes.as_ptr(), address);
            assert_eq!(bytes.as_slice(), [20, 0, 0, 255]);
            assert!(cached.upgrade().is_none());
            assert_eq!(selected_frame(&decoder).unwrap().bgra[0], 30);
        }

        #[test]
        fn large_frame_reader_delivers_stdout_then_eof() {
            let mut command = ProcessCommand::new("/usr/bin/printf");
            command.arg("frame");
            let (mut child, mut output) =
                spawn_frame_reader(command, MAX_FRAME_SOCKET_SEND_BUFFER).unwrap();
            let mut bytes = Vec::new();
            output.read_to_end(&mut bytes).unwrap();
            assert!(child.wait().unwrap().success());
            assert_eq!(bytes, b"frame");
        }

        #[test]
        fn parses_ffmpeg_dimensions() {
            assert_eq!(parse_dimensions("1920x1080"), Some((1920, 1080)));
            assert_eq!(parse_dimensions("0x1080"), None);
        }

        #[test]
        #[ignore = "requires development FFmpeg"]
        fn sparse_camera_timeline_decodes_at_main_video_times() {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("camera.mov");
            std::fs::write(
                &source,
                include_bytes!("../ui/parity/fixtures/camera-delayed-toggle.mov"),
            )
            .unwrap();
            let ffmpeg = crate::video::ffmpeg_path();
            let media = describe(&ffmpeg, &source).expect("camera metadata");
            assert_eq!(media.start_time, 0.0);
            let mut decoder = None;
            for (time, expected_red) in [
                (10.1, 37_u8),
                (11.1, 71),
                (16.1, 145),
                (17.1, 219),
                (19.0, 108),
            ] {
                let frame = read_frame(
                    &ffmpeg,
                    &source,
                    time,
                    media,
                    &mut decoder,
                    FrameWait::default(),
                )
                .expect("camera frame");
                let red = frame.bgra[(32 * 64 + 32) * 4 + 2];
                assert!(red.abs_diff(expected_red) <= 15, "red={red} at {time}s");
            }
        }

        #[test]
        #[ignore = "requires development FFmpeg"]
        fn sparse_screen_timeline_seeks_through_pause_and_end() {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("screen.mov");
            std::fs::write(
                &source,
                include_bytes!("../ui/parity/fixtures/sparse-screen-pause.mov"),
            )
            .unwrap();
            let ffmpeg = crate::video::ffmpeg_path();
            let media = describe(&ffmpeg, &source).expect("screen metadata");
            assert!((media.video.duration - 31.0).abs() < 0.01);
            let mut decoder = None;
            for (time, expected) in [
                (0.0, 34_u8),
                (12.0, 34),
                (29.5, 34),
                (30.1, 119),
                (30.98, 119),
                (8.0, 34),
            ] {
                let frame = read_frame(
                    &ffmpeg,
                    &source,
                    time,
                    media,
                    &mut decoder,
                    FrameWait::default(),
                )
                .expect("screen frame");
                let channel = frame.bgra[(32 * 64 + 32) * 4 + 2];
                assert!(
                    channel.abs_diff(expected) <= 5,
                    "channel={channel} at {time}s"
                );
            }
        }

        #[test]
        fn parses_ffmpeg_duration() {
            assert_eq!(parse_duration("01:02:03.50"), Some(3723.5));
        }

        #[test]
        fn ffmpeg_integer_pts_preserves_frame_boundary_precision() {
            let base =
                parse_time_base("[Parsed_showinfo] config in time_base: 1/12, frame_rate: 12/1");
            assert_eq!(base, Some((1, 12)));
            let line = "[Parsed_showinfo] n: 2 pts: 2 pts_time:0.166667 duration: 1";
            assert_eq!(parse_pts_time(line, base), Some(2.0 / 12.0));
            assert_eq!(parse_pts_time(line, None), Some(0.166667));
            assert_eq!(
                parse_time_base("config in time_base: 1/0, frame_rate: 12/1"),
                None
            );
        }

        #[test]
        fn unix_frame_selection_uses_precise_pts_at_fractional_boundaries() {
            let directory = tempfile::tempdir().unwrap();
            let ffmpeg = directory.path().join("ffmpeg");
            std::fs::write(
                &ffmpeg,
                "#!/bin/sh\nprintf '[Parsed_showinfo] config in time_base: 1/12, frame_rate: 12/1\\n' >&2\nprintf '[Parsed_showinfo] n:0 pts:0 pts_time:0\\n' >&2\nprintf '\\000\\000\\000\\377'\nprintf '[Parsed_showinfo] n:1 pts:1 pts_time:0.0833333\\n' >&2\nprintf '\\001\\001\\001\\377'\nprintf '[Parsed_showinfo] n:2 pts:2 pts_time:0.166667\\n' >&2\nprintf '\\002\\002\\002\\377'\nprintf '[Parsed_showinfo] n:3 pts:12 pts_time:1\\n' >&2\nprintf '\\014\\014\\014\\377'\n",
            )
            .unwrap();
            let mut permissions = std::fs::metadata(&ffmpeg).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&ffmpeg, permissions).unwrap();
            let info = VideoInfo {
                width: 1,
                height: 1,
                duration: 2.0,
                frame_rate: 12.0,
                ..Default::default()
            };
            let media = MediaInfo {
                video: info,
                ..Default::default()
            };
            let mut decoder = None;
            let source = directory.path().join("source.mov");
            for (time, expected) in [
                (2.0 / 12.0 - 0.000_000_1, 1),
                (2.0 / 12.0, 2),
                ((1.0 + 1.0 / 12.0) - 1.0 / 12.0, 12),
            ] {
                let frame = read_frame(
                    &ffmpeg,
                    &source,
                    time,
                    media,
                    &mut decoder,
                    FrameWait::default(),
                )
                .unwrap();
                assert_eq!(frame.bgra[0], expected, "frame at {time:.17}");
            }
        }

        #[test]
        fn square_pixel_dimensions_expand_the_shortened_axis() {
            assert_eq!(sample_aspect("144x108 [SAR 4:3 DAR 16:9]"), Some((4, 3)));
            assert_eq!(sample_aspect("144x108 [SAR 1:0]"), None);
            assert_eq!(sample_aspect("144x108"), None);
            assert_eq!(square_pixel_size(144, 108, (4, 3)), Some((192, 108)));
            assert_eq!(square_pixel_size(144, 108, (3, 4)), Some((144, 144)));
            assert_eq!(square_pixel_size(146, 108, (5, 4)), Some((183, 108)));
            assert_eq!(square_pixel_size(3840, 2160, (1, 1)), Some((3840, 2160)));
            assert_eq!(square_pixel_size(3840, 2160, (65535, 1)), None);
        }

        #[test]
        #[ignore = "requires development FFmpeg"]
        fn anamorphic_video_decodes_at_square_pixel_dimensions() {
            let ffmpeg = crate::video::ffmpeg_path();
            let directory = tempfile::tempdir().unwrap();
            let upright = directory.path().join("upright.mp4");
            let rotated = directory.path().join("rotated.mp4");
            let encoded = ProcessCommand::new(&ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=144x108:rate=12",
                    "-vf",
                    "setsar=4/3",
                    "-frames:v",
                    "12",
                    "-c:v",
                    "mpeg4",
                ])
                .arg(&upright)
                .status()
                .unwrap();
            assert!(encoded.success());
            let rotated_copy = ProcessCommand::new(&ffmpeg)
                .args(["-v", "error", "-display_rotation:v:0", "90", "-i"])
                .arg(&upright)
                .args(["-map", "0:v:0", "-c", "copy"])
                .arg(&rotated)
                .status()
                .unwrap();
            assert!(rotated_copy.success());

            for (path, dimensions) in [(upright, (192, 108)), (rotated, (108, 192))] {
                let decoder = VideoDecoder::open(&path).unwrap();
                let info = decoder.info();
                assert_eq!((info.width, info.height), dimensions);
                let first = decoder.frame_at(0.).unwrap();
                let later = decoder.frame_at(0.5).unwrap();
                let reopened = decoder.frame_at(0.).unwrap();
                for frame in [&first, &later, &reopened] {
                    assert_eq!((frame.width, frame.height), dimensions);
                    assert_eq!(frame.bgra.len(), (dimensions.0 * dimensions.1 * 4) as usize);
                }
                assert_eq!(first.bgra, reopened.bgra);
                assert_ne!(first.bgra, later.bgra);
                let target = (dimensions.0 / 2, dimensions.1 / 2);
                let preview = decoder.frame_at_size(0., Some(target), None).unwrap();
                assert_eq!((preview.width, preview.height), target);
                assert_eq!(preview.bgra.len(), (target.0 * target.1 * 4) as usize);
                assert_eq!(decoder.frame_at(0.).unwrap().bgra, first.bgra);
            }
        }

        #[test]
        fn display_rotation_swaps_video_dimensions() {
            assert_eq!(parse_rotation("rotation of -90.00 degrees"), Some(-90.0));
            assert!(rotation_swaps_dimensions(-90.0));
            assert!(!rotation_swaps_dimensions(180.0));
        }

        #[test]
        fn a_seek_retires_the_old_decoder_before_launching_its_replacement() {
            for (last_frame, requested) in [(Some(10.0), 0.25), (None, 4.5)] {
                let directory = fake_ffmpeg();
                let ffmpeg = directory.path().join("ffmpeg");
                let source = directory.path().join("source.mp4");
                let media = describe(&ffmpeg, &source).expect("video metadata");
                let child = ProcessCommand::new("sleep")
                    .arg("30")
                    .spawn()
                    .expect("stand-in for the active decoder");
                let (_, frames) = smol::channel::bounded(1);
                let mut decoder = Some(DecoderProcess {
                    child,
                    frames,
                    pool: crate::video::frame_pool::FramePool::new(1),
                    seek_start: 0.0,
                    fallback_seek_start: None,
                    current: last_frame.map(|timestamp| TimedFrame {
                        timestamp,
                        frame: DecodedFrame {
                            width: 2,
                            height: 1,
                            bgra: vec![9, 8, 7, 255, 12, 11, 10, 255].into(),
                        },
                    }),
                    next: None,
                    prefetch: std::collections::VecDeque::new(),
                    eof: false,
                });
                let old_pid = decoder.as_ref().unwrap().child.id();
                std::fs::write(
                    directory.path().join("ffmpeg.previous"),
                    old_pid.to_string(),
                )
                .expect("decoder PID for the replacement to check");

                let frame = read_frame(
                    &ffmpeg,
                    &source,
                    requested,
                    media,
                    &mut decoder,
                    FrameWait::default(),
                )
                .expect("replacement decoder must run after the old process exits");

                assert_eq!(frame.bgra.as_slice(), [3, 2, 1, 255, 6, 5, 4, 255]);
            }
        }

        #[test]
        fn cold_seek_retries_when_the_trim_skips_the_held_frame() {
            let directory = fake_ffmpeg();
            let ffmpeg = directory.path().join("ffmpeg");
            std::fs::write(
                &ffmpeg,
                r#"#!/bin/sh
case "$*" in
  *'-hwaccels'*)
    exit 0
    ;;
  *'trim=start=5.650000000,showinfo=checksum=0'*)
    printf t >> "$0.calls"
    ;;
  *)
    printf p >> "$0.calls"
    printf '[Parsed_showinfo] n:0 pts:5 pts_time:5\n' >&2
    printf '\021\000\000\377'
    ;;
esac
printf '[Parsed_showinfo] n:1 pts:6 pts_time:6\n' >&2
printf '\042\000\000\377'
"#,
            )
            .unwrap();
            let media = MediaInfo {
                video: VideoInfo {
                    width: 1,
                    height: 1,
                    duration: 2.0,
                    frame_rate: 10.0,
                    ..Default::default()
                },
                start_time: 5.0,
                ..Default::default()
            };
            let frame = read_frame(
                &ffmpeg,
                &directory.path().join("source.mov"),
                0.75,
                media,
                &mut None,
                FrameWait::default(),
            )
            .unwrap();
            assert_eq!(frame.bgra.as_slice(), [17, 0, 0, 255]);
            assert_eq!(
                std::fs::read(directory.path().join("ffmpeg.calls")).unwrap(),
                b"tp"
            );
        }

        #[test]
        fn a_stream_restart_trims_preroll_and_retries_if_it_skips_the_target() {
            let directory = fake_ffmpeg();
            let ffmpeg = directory.path().join("ffmpeg");
            std::fs::write(
                &ffmpeg,
                r#"#!/bin/sh
case "$*" in
  *'-ss 8.000000'*)
    case "$*" in
      *'trim=start=7.000000000,showinfo=checksum=0'*) printf d >> "$0.calls" ;;
      *) exit 1 ;;
    esac
    ;;
  *'-ss 6.000000'*)
    printf p >> "$0.calls"
    printf '[Parsed_showinfo] n:0 pts:7 pts_time:7\n' >&2
    printf '\021\000\000\377'
    ;;
  *'-i '*)
    printf i >> "$0.calls"
    printf '[Parsed_showinfo] n:0 pts:0 pts_time:0\n' >&2
    printf '\010\000\000\377'
    printf '[Parsed_showinfo] n:1 pts:1 pts_time:1\n' >&2
    printf '\011\000\000\377'
    exit 0
    ;;
  *) exit 1 ;;
esac
printf '[Parsed_showinfo] n:1 pts:9 pts_time:9\n' >&2
printf '\042\000\000\377'
"#,
            )
            .unwrap();
            let mut decoder = None;
            let info = VideoInfo {
                width: 1,
                height: 1,
                duration: 10.0,
                frame_rate: 1.0,
                ..Default::default()
            };
            let media = MediaInfo {
                video: info,
                ..Default::default()
            };
            let source = directory.path().join("source.mov");
            let first = read_frame(
                &ffmpeg,
                &source,
                0.0,
                media,
                &mut decoder,
                FrameWait::default(),
            )
            .unwrap();
            assert_eq!(first.bgra.as_slice(), [8, 0, 0, 255]);

            let frame = read_frame(
                &ffmpeg,
                &source,
                8.0,
                media,
                &mut decoder,
                FrameWait::default(),
            )
            .unwrap();
            assert_eq!(frame.bgra.as_slice(), [17, 0, 0, 255]);
            assert_eq!(
                std::fs::read(directory.path().join("ffmpeg.calls")).unwrap(),
                b"idp"
            );
        }

        #[test]
        fn requests_past_the_end_hold_the_last_frame_without_restarting() {
            let directory = fake_ffmpeg();
            let ffmpeg = directory.path().join("ffmpeg");
            std::fs::write(
                &ffmpeg,
                r#"#!/bin/sh
case "$*" in
  *'-hwaccels'*)
    exit 0
    ;;
esac
printf x >> "$0.calls"
case "$*" in
  *'-ss 10.000000'*)
    printf '[Parsed_showinfo] n:0 pts:19 pts_time:9.5\n' >&2
    printf '\021\000\000\377'
    ;;
esac
"#,
            )
            .unwrap();
            let media = MediaInfo {
                video: VideoInfo {
                    width: 1,
                    height: 1,
                    duration: 10.0,
                    frame_rate: 2.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut decoder = None;
            for time in [13.0, 13.5, 60.0] {
                let frame = read_frame(
                    &ffmpeg,
                    &directory.path().join("camera.mov"),
                    time,
                    media,
                    &mut decoder,
                    FrameWait::default(),
                )
                .unwrap_or_else(|| panic!("no frame at {time}s"));
                assert_eq!(frame.bgra.as_slice(), [17, 0, 0, 255]);
            }
            assert_eq!(
                std::fs::read(directory.path().join("ffmpeg.calls")).unwrap(),
                b"x"
            );
        }

        #[test]
        #[ignore = "requires development FFmpeg"]
        fn a_short_clip_holds_its_last_frame_past_the_end() {
            let ffmpeg = crate::video::ffmpeg_path();
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("camera.mp4");
            let encoded = ProcessCommand::new(&ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=64x64:rate=12",
                    "-frames:v",
                    "12",
                    "-c:v",
                    "mpeg4",
                ])
                .arg(&source)
                .status()
                .unwrap();
            assert!(encoded.success());
            let media = describe(&ffmpeg, &source).expect("clip metadata");
            let read = |time, decoder: &mut Option<DecoderProcess>| {
                read_frame(&ffmpeg, &source, time, media, decoder, FrameWait::default())
                    .unwrap_or_else(|| panic!("no frame at {time}s"))
            };
            let last = read(11.0 / 12.0, &mut None);
            let mut decoder = None;
            read(3.5, &mut decoder);
            let process = decoder.as_ref().map(|decoder| decoder.child.id());
            assert!(process.is_some());
            for time in [3.5, 3.6, 30.0] {
                let held = read(time, &mut decoder);
                assert_eq!(held.bgra.as_slice(), last.bgra.as_slice(), "{time}s");
                assert_eq!(
                    decoder.as_ref().map(|decoder| decoder.child.id()),
                    process,
                    "FFmpeg restarted at {time}s"
                );
            }
        }

        #[test]
        fn an_empty_decoder_is_restarted_for_the_next_frame_request() {
            let directory = fake_ffmpeg();
            let ffmpeg = directory.path().join("ffmpeg");
            let source = directory.path().join("source.mp4");
            let media = describe(&ffmpeg, &source).expect("video metadata");
            std::fs::write(directory.path().join("ffmpeg.fail-once"), []).unwrap();
            let mut decoder = None;

            let first = read_frame(
                &ffmpeg,
                &source,
                0.25,
                media,
                &mut decoder,
                FrameWait::default(),
            );
            assert!(first.is_none());
            assert!(decoder.is_none());

            let recovered = read_frame(
                &ffmpeg,
                &source,
                0.25,
                media,
                &mut decoder,
                FrameWait::default(),
            )
            .expect("decoder should restart after delivering no frames");
            assert_eq!(recovered.bgra.as_slice(), [3, 2, 1, 255, 6, 5, 4, 255]);
            assert_eq!(
                std::fs::read(directory.path().join("ffmpeg.count")).unwrap(),
                b"xx"
            );
        }

        #[test]
        fn unix_ffmpeg_process_describes_and_decodes_bgra() {
            let directory = fake_ffmpeg();
            let ffmpeg = directory.path().join("ffmpeg");
            let source = directory.path().join("source.mp4");
            std::fs::write(&source, []).expect("source file");
            let media = describe(&ffmpeg, &source).expect("video metadata");
            assert_eq!(
                media.video,
                VideoInfo {
                    width: 2,
                    height: 1,
                    duration: 20.0,
                    frame_rate: 1.0,
                    has_embedded_audio: Some(false),
                }
            );
            assert_eq!(media.start_time, 5.0);
            std::fs::write(directory.path().join("ffmpeg.with-audio"), []).unwrap();
            assert_eq!(
                describe(&ffmpeg, &source).unwrap().video.has_embedded_audio,
                Some(true)
            );

            let mut decoder = None;
            let first = read_frame(
                &ffmpeg,
                &source,
                0.25,
                media,
                &mut decoder,
                FrameWait::default(),
            )
            .expect("first video frame");
            assert_eq!(first.bgra.as_slice(), [3, 2, 1, 255, 6, 5, 4, 255]);
            let gap = read_frame(
                &ffmpeg,
                &source,
                5.0,
                media,
                &mut decoder,
                FrameWait::default(),
            )
            .expect("sparse video gap");
            assert_eq!(gap.bgra.as_slice(), first.bgra.as_slice());
            assert_eq!(
                std::fs::read_to_string(directory.path().join("ffmpeg.count"))
                    .expect("FFmpeg launch count"),
                "x"
            );
            let second = read_frame(
                &ffmpeg,
                &source,
                10.0,
                media,
                &mut decoder,
                FrameWait::default(),
            )
            .expect("second video frame");
            assert_eq!(second.bgra.as_slice(), [9, 8, 7, 255, 12, 11, 10, 255]);

            let random = read_frame(
                &ffmpeg,
                &source,
                5.0,
                media,
                &mut None,
                FrameWait::default(),
            )
            .expect("random seek video frame");
            assert_eq!(random.bgra.as_slice(), first.bgra.as_slice());
        }

        #[test]
        fn preview_scaling_passes_fast_bilinear_filter_to_ffmpeg() {
            let directory = tempfile::tempdir().expect("temp directory");
            let ffmpeg = directory.path().join("ffmpeg");
            std::fs::write(
                &ffmpeg,
                "#!/bin/sh\nprintf '%s' \"$*\" > \"$0.args\"\nprintf '[Parsed_showinfo] n:0 pts:0 pts_time:0\\n' >&2\nprintf '\\010\\020\\030\\377\\040\\050\\060\\377\\070\\100\\110\\377\\120\\130\\140\\377'\n",
            )
            .expect("fake ffmpeg");
            let mut permissions = std::fs::metadata(&ffmpeg).expect("meta").permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&ffmpeg, permissions).expect("chmod");
            let source = directory.path().join("source.mp4");
            let media = MediaInfo {
                video: VideoInfo {
                    width: 2,
                    height: 2,
                    duration: 1.0,
                    frame_rate: 30.0,
                    ..Default::default()
                },
                start_time: 0.0,
                scaling: Scaling::Preview,
            };
            let frame = read_frame(
                &ffmpeg,
                &source,
                0.0,
                media,
                &mut None,
                FrameWait::default(),
            )
            .expect("scaled frame");
            assert_eq!((frame.width, frame.height), (2, 2));
            let args = std::fs::read_to_string(directory.path().join("ffmpeg.args")).unwrap();
            assert!(
                args.contains("scale=2:2:flags=fast_bilinear,setsar=1,showinfo=checksum=0"),
                "{args}"
            );
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod backend {
    use super::*;

    pub fn run(
        _path: PathBuf,
        _initial_max_decode_size: Option<(u32, u32)>,
        commands: Receiver<Command>,
        info_tx: smol::channel::Sender<Option<VideoInfo>>,
    ) {
        let _ = info_tx.try_send(None);
        while let Ok(Command::Frame(FrameCommand {
            position, reply, ..
        })) = commands.recv()
        {
            let _ = position;
            drop(reply);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoded_bgra_alpha_is_forced_opaque_without_touching_color() {
        let mut bytes = [1u8, 2, 3, 0, 4, 5, 6, 9, 7];
        force_opaque_bgra(&mut bytes);
        assert_eq!(bytes, [1, 2, 3, 255, 4, 5, 6, 255, 7]);
    }

    fn expect_frame(command: Command) -> FrameCommand {
        match command {
            Command::Frame(command) => command,
            Command::ReleaseFrames
            | Command::SetMaxDecodeSize(_)
            | Command::SetPlaybackActive(_) => {
                panic!("expected a frame request")
            }
        }
    }

    #[test]
    fn a_superseded_frame_returns_while_the_decoder_is_still_busy() {
        let (commands, receiver) = mpsc::channel();
        let decoder = VideoDecoder {
            commands,
            info: VideoInfo::default(),
        };
        let (supersede, superseded) = smol::channel::bounded(1);
        let (done, finished) = mpsc::channel();
        let waiting = std::thread::spawn(move || {
            let executor =
                BackgroundExecutor::new(Arc::new(herogpui::gpui::TestDispatcher::new(0)));
            let _ = done.send(smol::block_on(decoder.frame_at_supersedable(
                1.0,
                None,
                &superseded,
                &executor,
            )));
        });
        let command = expect_frame(receiver.recv_timeout(Duration::from_secs(2)).unwrap());
        supersede.close();
        assert!(finished
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_none());
        assert!(command.abandoned.is_closed());
        assert!(command.superseded.as_ref().unwrap().is_closed());
        drop(command);
        waiting.join().unwrap();
    }

    #[test]
    fn supersedable_frame_timeout_follows_the_gpui_clock() {
        let executor = BackgroundExecutor::new(Arc::new(herogpui::gpui::TestDispatcher::new(0)));
        let (commands, receiver) = mpsc::channel();
        let decoder = VideoDecoder {
            commands,
            info: VideoInfo::default(),
        };
        let (_supersede, superseded) = smol::channel::bounded(1);
        let mut waiting =
            std::pin::pin!(decoder.frame_at_supersedable(1.0, None, &superseded, &executor));
        assert!(smol::block_on(smol::future::poll_once(waiting.as_mut())).is_none());

        let command = expect_frame(receiver.try_recv().unwrap());
        let margin = Duration::from_millis(1);
        executor.advance_clock(FRAME_RESPONSE_TIMEOUT - margin);
        while executor.tick() {}
        assert!(smol::block_on(smol::future::poll_once(waiting.as_mut())).is_none());
        executor.advance_clock(margin);
        while executor.tick() {}
        assert!(matches!(
            smol::block_on(smol::future::poll_once(waiting.as_mut())),
            Some(None)
        ));
        assert!(command.abandoned.is_closed());
    }

    #[test]
    fn a_cancelled_metadata_wait_preserves_the_pending_decoder() {
        let (commands, receiver) = mpsc::channel();
        let (info_tx, info) = smol::channel::bounded(1);
        let opening = DecoderOpening { commands, info };
        let (cancel, cancelled) = smol::channel::bounded(1);
        let warmup = opening.request_warmup(0.5, cancelled.clone()).unwrap();
        let command = expect_frame(receiver.try_recv().unwrap());
        assert!(matches!(command.position, FramePosition::Time(0.5, None)));
        drop(command);
        warmup.recv_timeout(Duration::from_secs(1)).unwrap();

        cancel.close();
        let opening = match opening.finish_interruptible(Some(&cancelled), None) {
            Err(opening) => opening,
            Ok(_) => panic!("cancelled wait consumed the opening decoder"),
        };
        let info = VideoInfo {
            width: 1,
            height: 1,
            duration: 2.0,
            frame_rate: 30.0,
            ..Default::default()
        };
        let opening = match opening.finish_interruptible(None, Some(&cancelled)) {
            Err(opening) => opening,
            Ok(_) => panic!("superseded wait consumed the opening decoder"),
        };
        info_tx.try_send(Some(info)).unwrap();
        let ready = opening
            .finish_interruptible(None, Some(&cancelled))
            .ok()
            .flatten()
            .unwrap();
        assert_eq!(ready.info(), info);
    }

    #[test]
    fn a_backend_that_exits_without_metadata_ends_the_open() {
        let (commands, _receiver) = mpsc::channel();
        let (info_tx, info) = smol::channel::bounded(1);
        let opening = DecoderOpening { commands, info };
        drop(info_tx);
        assert!(opening.finish().is_none());
    }

    #[cfg(windows)]
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RecordedTooltipProof {
        video_path: std::path::PathBuf,
        reference_path: std::path::PathBuf,
        marker_reference_path: std::path::PathBuf,
        fiducial_reference_path: std::path::PathBuf,
        fiducial_bounds: RecordedTooltipBounds,
        #[serde(default)]
        editor_preview_path: Option<std::path::PathBuf>,
        #[serde(default)]
        editor_preview_seek_path: Option<std::path::PathBuf>,
        #[serde(default)]
        editor_preview_seek_time: Option<f64>,
        marker_move_seconds: f64,
        #[serde(default)]
        expected_duration: Option<f64>,
        paint_proof_path: std::path::PathBuf,
        tooltip_hwnd: i64,
        owner_hwnd: i64,
        tooltip_text: String,
        capture_bounds: RecordedTooltipBounds,
        tooltip_bounds: RecordedTooltipBounds,
        owner_bounds: RecordedTooltipBounds,
        marker_panel_bounds: RecordedTooltipBounds,
        marker_initial_bounds: RecordedTooltipBounds,
        marker_moved_bounds: RecordedTooltipBounds,
        paint_client_bounds: RecordedTooltipClientBounds,
    }

    #[cfg(windows)]
    #[derive(serde::Deserialize)]
    struct RecordedTooltipBounds {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[cfg(windows)]
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RecordedTooltipClientBounds {
        screen_left: i32,
        screen_top: i32,
        width: i32,
        height: i32,
    }

    #[cfg(windows)]
    #[derive(Clone, Copy)]
    struct FiducialPreviewMatch {
        left: u32,
        top: u32,
        width: u32,
        height: u32,
        scale: f64,
        mean_error: f64,
    }

    #[cfg(windows)]
    fn numeric_fiducial() -> image::RgbaImage {
        let cell_size = 12u32;
        let mut image = image::RgbaImage::new(8 * cell_size, 6 * cell_size);
        for index in 0..48u32 {
            let color = match index {
                0 => [236, 36, 36, 255],
                7 => [32, 220, 48, 255],
                40 => [40, 56, 236, 255],
                47 => [236, 220, 32, 255],
                _ => [
                    24 + ((index * 47) % 208) as u8,
                    24 + ((index * 83) % 208) as u8,
                    24 + ((index * 131) % 208) as u8,
                    255,
                ],
            };
            let x = (index % 8) * cell_size;
            let y = (index / 8) * cell_size;
            for row in y..y + cell_size {
                for column in x..x + cell_size {
                    image.put_pixel(column, row, image::Rgba(color));
                }
            }
        }
        image
    }

    #[cfg(windows)]
    fn average_rgb(image: &image::RgbaImage, x: f64, y: f64) -> [f64; 3] {
        let center_x = x.round() as i32;
        let center_y = y.round() as i32;
        let mut channels = [0.0; 3];
        let mut count = 0.0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let sample_x = (center_x + dx).clamp(0, image.width() as i32 - 1) as u32;
                let sample_y = (center_y + dy).clamp(0, image.height() as i32 - 1) as u32;
                let pixel = image.get_pixel(sample_x, sample_y);
                for channel in 0..3 {
                    channels[channel] += f64::from(pixel[channel]);
                }
                count += 1.0;
            }
        }
        channels.map(|channel| channel / count)
    }

    #[cfg(windows)]
    fn average_frame_rgb(frame: &DecodedFrame, x: f64, y: f64, radius: i32) -> [f64; 3] {
        let center_x = x.round() as i32;
        let center_y = y.round() as i32;
        let mut channels = [0.0; 3];
        let mut count = 0.0;
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let sample_x = (center_x + dx).clamp(0, frame.width as i32 - 1) as u32;
                let sample_y = (center_y + dy).clamp(0, frame.height as i32 - 1) as u32;
                let offset = ((sample_y * frame.width + sample_x) * 4) as usize;
                channels[0] += f64::from(frame.bgra[offset + 2]);
                channels[1] += f64::from(frame.bgra[offset + 1]);
                channels[2] += f64::from(frame.bgra[offset]);
                count += 1.0;
            }
        }
        channels.map(|channel| channel / count)
    }

    #[cfg(windows)]
    fn marker_preview_sample_errors(
        screenshot: &image::RgbaImage,
        frame: &DecodedFrame,
        capture_bounds: &RecordedTooltipBounds,
        marker_panel_bounds: &RecordedTooltipBounds,
        fiducial_bounds: &RecordedTooltipBounds,
        fiducial_match: FiducialPreviewMatch,
    ) -> Vec<f64> {
        let mut errors = Vec::with_capacity(18);
        let markers = [
            RecordedTooltipBounds {
                left: marker_panel_bounds.left,
                top: marker_panel_bounds.top,
                right: marker_panel_bounds.left + 32,
                bottom: marker_panel_bounds.top + 32,
            },
            RecordedTooltipBounds {
                left: marker_panel_bounds.right - 32,
                top: marker_panel_bounds.top,
                right: marker_panel_bounds.right,
                bottom: marker_panel_bounds.bottom,
            },
        ];
        for marker in markers {
            for y_fraction in [0.25, 0.5, 0.75] {
                for x_fraction in [0.25, 0.5, 0.75] {
                    let source_x =
                        f64::from(marker.left) + f64::from(marker.right - marker.left) * x_fraction;
                    let source_y =
                        f64::from(marker.top) + f64::from(marker.bottom - marker.top) * y_fraction;
                    let preview_x = f64::from(fiducial_match.left)
                        + (source_x - f64::from(fiducial_bounds.left)) * fiducial_match.scale;
                    let preview_y = f64::from(fiducial_match.top)
                        + (source_y - f64::from(fiducial_bounds.top)) * fiducial_match.scale;
                    let preview = average_rgb(screenshot, preview_x, preview_y);
                    let decoded = average_frame_rgb(
                        frame,
                        source_x - f64::from(capture_bounds.left),
                        source_y - f64::from(capture_bounds.top),
                        3,
                    );
                    errors.push(
                        (0..3)
                            .map(|channel| (preview[channel] - decoded[channel]).abs())
                            .sum::<f64>()
                            / 3.0,
                    );
                }
            }
        }
        errors
    }

    #[cfg(windows)]
    #[test]
    fn marker_preview_sample_errors_handles_scaled_mapping_offset_and_stale_polarity() {
        fn marker_frame(marker_left: u32) -> DecodedFrame {
            let mut image = image::RgbaImage::from_pixel(320, 180, image::Rgba([96, 96, 96, 255]));
            for y in 30..62 {
                for x in 30..158 {
                    image.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
                }
            }
            for y in 30..62 {
                for x in marker_left..marker_left + 32 {
                    image.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
                }
            }
            let bgra = image
                .pixels()
                .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]])
                .collect::<Vec<_>>();
            DecodedFrame {
                width: 320,
                height: 180,
                bgra: bgra.into(),
            }
        }

        fn preview(frame: &DecodedFrame) -> image::RgbaImage {
            let source = image::RgbaImage::from_fn(frame.width, frame.height, |x, y| {
                let offset = ((y * frame.width + x) * 4) as usize;
                image::Rgba([
                    frame.bgra[offset + 2],
                    frame.bgra[offset + 1],
                    frame.bgra[offset],
                    frame.bgra[offset + 3],
                ])
            });
            let scaled =
                image::imageops::resize(&source, 160, 90, image::imageops::FilterType::Nearest);
            let mut screenshot =
                image::RgbaImage::from_pixel(200, 140, image::Rgba([24, 24, 24, 255]));
            image::imageops::overlay(&mut screenshot, &scaled, 17, 25);
            screenshot
        }

        let moved_frame = marker_frame(126);
        let stale_frame = marker_frame(30);
        let screenshot = preview(&moved_frame);
        let capture_bounds = RecordedTooltipBounds {
            left: -200,
            top: -100,
            right: 120,
            bottom: 80,
        };
        let marker_panel_bounds = RecordedTooltipBounds {
            left: -170,
            top: -70,
            right: -42,
            bottom: -38,
        };
        let fiducial_bounds = RecordedTooltipBounds {
            left: -34,
            top: -70,
            right: 62,
            bottom: 2,
        };
        let fiducial_match = FiducialPreviewMatch {
            left: 101,
            top: 38,
            width: 48,
            height: 36,
            scale: 0.5,
            mean_error: 0.0,
        };
        let moved_errors = marker_preview_sample_errors(
            &screenshot,
            &moved_frame,
            &capture_bounds,
            &marker_panel_bounds,
            &fiducial_bounds,
            fiducial_match,
        );
        let stale_errors = marker_preview_sample_errors(
            &screenshot,
            &stale_frame,
            &capture_bounds,
            &marker_panel_bounds,
            &fiducial_bounds,
            fiducial_match,
        );
        assert!(
            moved_errors.iter().all(|error| *error <= 1.0),
            "scaled moved marker ROI errors: {moved_errors:?}"
        );
        assert!(
            stale_errors.iter().all(|error| *error >= 80.0),
            "stale marker polarity errors: {stale_errors:?}"
        );
    }

    #[cfg(windows)]
    fn fiducial_roi_matches(
        reference: &image::RgbaImage,
        actual: &image::RgbaImage,
    ) -> (bool, f64, f64, u8) {
        let (width, height) = reference.dimensions();
        let cell_width = width / 8;
        let cell_height = height / 6;
        let total_error: u64 = reference
            .pixels()
            .zip(actual.pixels())
            .flat_map(|(expected, actual)| {
                (0..3).map(move |channel| u64::from(expected[channel].abs_diff(actual[channel])))
            })
            .sum();
        let mut interior_error = 0u64;
        let mut max_pixel_error = 0u8;
        let mut interior_pixels = 0u64;
        for row in 0..6 {
            for column in 0..8 {
                for y in row * cell_height + 3..(row + 1) * cell_height - 3 {
                    for x in column * cell_width + 3..(column + 1) * cell_width - 3 {
                        let expected = reference.get_pixel(x, y);
                        let actual = actual.get_pixel(x, y);
                        let difference = [
                            expected[0].abs_diff(actual[0]),
                            expected[1].abs_diff(actual[1]),
                            expected[2].abs_diff(actual[2]),
                        ];
                        max_pixel_error =
                            max_pixel_error.max(difference.into_iter().max().unwrap_or_default());
                        interior_error += difference.into_iter().map(u64::from).sum::<u64>();
                        interior_pixels += 1;
                    }
                }
            }
        }
        let mean_error = total_error as f64 / f64::from(width * height * 3);
        let interior_mean_error = interior_error as f64 / (interior_pixels * 3) as f64;
        (
            mean_error <= 18.0 && interior_mean_error <= 10.0 && max_pixel_error <= 48,
            mean_error,
            interior_mean_error,
            max_pixel_error,
        )
    }

    #[cfg(windows)]
    fn preview_fiducial_match(
        screenshot: &image::RgbaImage,
        template: &image::RgbaImage,
        search: &RecordedTooltipBounds,
    ) -> Option<FiducialPreviewMatch> {
        const COLUMNS: u32 = 8;
        const ROWS: u32 = 6;
        if !template.width().is_multiple_of(COLUMNS) || !template.height().is_multiple_of(ROWS) {
            return None;
        }
        let cell_width = template.width() / COLUMNS;
        let cell_height = template.height() / ROWS;
        if cell_width < 4 || cell_height < 4 {
            return None;
        }
        let search_left = search.left.max(0) as u32;
        let search_top = search.top.max(0) as u32;
        let search_right = search.right.min(screenshot.width() as i32).max(0) as u32;
        let search_bottom = search.bottom.min(screenshot.height() as i32).max(0) as u32;
        if search_right <= search_left || search_bottom <= search_top {
            return None;
        }

        let anchors = [(0, 0), (7, 0), (0, 5), (7, 5)];
        let template_point = |column: u32, row: u32| {
            (
                f64::from(column * cell_width) + f64::from(cell_width) / 2.0,
                f64::from(row * cell_height) + f64::from(cell_height) / 2.0,
            )
        };
        let anchor_template: Vec<_> = anchors
            .iter()
            .map(|(column, row)| {
                let (x, y) = template_point(*column, *row);
                average_rgb(template, x, y)
            })
            .collect();
        let mut sample_points = Vec::with_capacity(212);
        for row in 0..ROWS {
            for column in 0..COLUMNS {
                let (center_x, center_y) = template_point(column, row);
                sample_points.push((center_x, center_y));
                if column + 1 < COLUMNS {
                    let boundary_x = f64::from((column + 1) * cell_width);
                    sample_points.push((boundary_x - 2.0, center_y));
                    sample_points.push((boundary_x + 2.0, center_y));
                }
                if row + 1 < ROWS {
                    let boundary_y = f64::from((row + 1) * cell_height);
                    sample_points.push((center_x, boundary_y - 2.0));
                    sample_points.push((center_x, boundary_y + 2.0));
                }
            }
        }
        let tolerance = 58.0;
        const MAX_ANCHOR_CANDIDATES: usize = 50_000;
        const MAX_VERIFIED_TRANSFORMS: usize = 10_000;
        const MAX_MATCH_CANDIDATES: usize = 1_024;
        let mut anchor_candidates: [Vec<(u32, u32)>; 4] = std::array::from_fn(|_| Vec::new());
        let mut anchor_overflow = [false; 4];
        for screen_y in search_top..search_bottom {
            for screen_x in search_left..search_right {
                let pixel = screenshot.get_pixel(screen_x, screen_y);
                for (index, expected) in anchor_template.iter().enumerate() {
                    if anchor_overflow[index] {
                        continue;
                    }
                    let error = (0..3)
                        .map(|channel| (f64::from(pixel[channel]) - expected[channel]).abs())
                        .fold(0.0, f64::max);
                    if error > tolerance {
                        continue;
                    }
                    if anchor_candidates[index].len() == MAX_ANCHOR_CANDIDATES {
                        anchor_overflow[index] = true;
                        anchor_candidates[index].clear();
                        continue;
                    }
                    anchor_candidates[index].push((screen_x, screen_y));
                }
            }
        }
        let (anchor_index, candidate_points) = anchor_candidates
            .iter()
            .enumerate()
            .filter(|(_, points)| !points.is_empty())
            .min_by_key(|(_, points)| points.len())?;
        let (anchor_column, anchor_row) = anchors[anchor_index];
        let (anchor_point_x, anchor_point_y) = template_point(anchor_column, anchor_row);
        let mut candidates = Vec::<FiducialPreviewMatch>::new();
        let mut candidate_buckets = std::collections::HashMap::<(u32, u32), usize>::new();
        let mut verified_transforms = 0usize;
        for (screen_x, screen_y) in candidate_points {
            for step in 0..=45 {
                let scale = 0.30 + f64::from(step) * 0.01;
                let left = (f64::from(*screen_x) - anchor_point_x * scale).round();
                let top = (f64::from(*screen_y) - anchor_point_y * scale).round();
                let width = (f64::from(template.width()) * scale).round() as u32;
                let height = (f64::from(template.height()) * scale).round() as u32;
                if left < f64::from(search_left)
                    || top < f64::from(search_top)
                    || left + f64::from(width) > f64::from(search_right)
                    || top + f64::from(height) > f64::from(search_bottom)
                {
                    continue;
                }
                let left = left as u32;
                let top = top as u32;
                let mut anchors_match = true;
                for (index, (column, row)) in anchors.iter().enumerate() {
                    let (template_x, template_y) = template_point(*column, *row);
                    let actual = average_rgb(
                        screenshot,
                        f64::from(left) + template_x * scale,
                        f64::from(top) + template_y * scale,
                    );
                    let error = (0..3)
                        .map(|channel| (actual[channel] - anchor_template[index][channel]).abs())
                        .fold(0.0, f64::max);
                    if error > tolerance {
                        anchors_match = false;
                        break;
                    }
                }
                if !anchors_match {
                    continue;
                }
                verified_transforms += 1;
                if verified_transforms > MAX_VERIFIED_TRANSFORMS {
                    return None;
                }
                let mut error = 0.0;
                let mut high_error_samples = 0;
                for (template_x, template_y) in &sample_points {
                    let expected = average_rgb(template, *template_x, *template_y);
                    let actual = average_rgb(
                        screenshot,
                        f64::from(left) + template_x * scale,
                        f64::from(top) + template_y * scale,
                    );
                    let cell_error = (0..3)
                        .map(|channel| (actual[channel] - expected[channel]).abs())
                        .sum::<f64>()
                        / 3.0;
                    if (0..3)
                        .map(|channel| (actual[channel] - expected[channel]).abs())
                        .fold(0.0, f64::max)
                        > 48.0
                    {
                        high_error_samples += 1;
                    }
                    error += cell_error;
                }
                let mean_error = error / sample_points.len() as f64;
                if mean_error > 22.0 || high_error_samples > sample_points.len() / 8 {
                    continue;
                }
                let candidate = FiducialPreviewMatch {
                    left,
                    top,
                    width,
                    height,
                    scale,
                    mean_error,
                };
                let bucket = (candidate.left / 8, candidate.top / 8);
                if let Some(index) = candidate_buckets.get(&bucket).copied() {
                    if candidate.mean_error < candidates[index].mean_error {
                        candidates[index] = candidate;
                    }
                } else {
                    if candidates.len() >= MAX_MATCH_CANDIDATES {
                        return None;
                    }
                    candidate_buckets.insert(bucket, candidates.len());
                    candidates.push(candidate);
                }
            }
        }
        candidates.sort_by(|left, right| left.mean_error.total_cmp(&right.mean_error));
        let best = *candidates.first()?;
        let has_second = candidates.iter().copied().any(|candidate| {
            let left = candidate.left.max(best.left);
            let top = candidate.top.max(best.top);
            let right = (candidate.left + candidate.width).min(best.left + best.width);
            let bottom = (candidate.top + candidate.height).min(best.top + best.height);
            let overlap = right.saturating_sub(left) * bottom.saturating_sub(top);
            let smaller = (candidate.width * candidate.height).min(best.width * best.height);
            f64::from(overlap) / f64::from(smaller) <= 0.75
        });
        if has_second {
            return None;
        }
        Some(best)
    }

    #[cfg(windows)]
    #[test]
    fn numeric_scratch_fiducial_match_is_scaled_unique_and_rejects_rotation() {
        let reference = numeric_fiducial();
        let mut edge_bleed = reference.clone();
        for (x, y, pixel) in edge_bleed.enumerate_pixels_mut() {
            if x % 12 < 2 || x % 12 >= 10 || y % 12 < 2 || y % 12 >= 10 {
                pixel[0] = pixel[0].saturating_add(60);
            }
        }
        assert!(fiducial_roi_matches(&reference, &edge_bleed).0);
        assert!(!fiducial_roi_matches(&reference, &image::imageops::rotate180(&reference)).0);
        let mut shifted_reference = reference.clone();
        for (x, y, pixel) in shifted_reference.enumerate_pixels_mut() {
            *pixel = *reference.get_pixel(x.saturating_sub(3), y);
        }
        assert!(!fiducial_roi_matches(&reference, &shifted_reference).0);
        let mut screenshot = image::RgbaImage::new(984, 680);
        let mut noise = 0x1234_5678u32;
        for pixel in screenshot.pixels_mut() {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            *pixel = image::Rgba([
                144 + (noise as u8 % 112),
                (noise.rotate_left(7) as u8) % 112,
                (noise.rotate_left(15) as u8) % 88,
                255,
            ]);
        }
        let mut outside_screenshot = screenshot.clone();
        let scaled =
            image::imageops::resize(&reference, 50, 37, image::imageops::FilterType::Triangle);
        image::imageops::overlay(&mut screenshot, &scaled, 510, 160);
        for y in 160..197 {
            for x in 510..560 {
                let noise = ((x * 7 + y * 13) % 9) as i16 - 4;
                let pixel = screenshot.get_pixel_mut(x, y);
                for channel in 0..3 {
                    pixel[channel] = (i16::from(pixel[channel]) + noise).clamp(0, 255) as u8;
                }
            }
        }
        let mut duplicate_screenshot = screenshot.clone();
        image::imageops::overlay(&mut duplicate_screenshot, &scaled, 250, 160);
        let mut shifted_duplicate_screenshot =
            image::RgbaImage::from_pixel(984, 680, image::Rgba([0, 0, 0, 255]));
        image::imageops::overlay(&mut shifted_duplicate_screenshot, &scaled, 100, 60);
        let mut shifted = scaled.clone();
        for pixel in shifted.pixels_mut() {
            for channel in 0..3 {
                pixel[channel] = pixel[channel].saturating_add(10);
            }
        }
        image::imageops::overlay(&mut shifted_duplicate_screenshot, &shifted, 300, 160);
        image::imageops::overlay(&mut outside_screenshot, &scaled, 760, 160);
        let mut negative = reference.clone();
        image::imageops::rotate180_in_place(&mut negative);
        let search = RecordedTooltipBounds {
            left: 0,
            top: (screenshot.height() as f32 * 0.04) as i32,
            right: (screenshot.width() as f32 * 0.68) as i32,
            bottom: (screenshot.height() as f32 * 0.70) as i32,
        };
        let matched = preview_fiducial_match(&screenshot, &reference, &search)
            .expect("positive numeric fiducial match");
        assert!(
            matched.left.abs_diff(510) <= 3,
            "numeric matcher x {}, scale {}, score {}",
            matched.left,
            matched.scale,
            matched.mean_error
        );
        assert!(
            matched.top.abs_diff(160) <= 3,
            "numeric matcher y {}, scale {}, score {}",
            matched.top,
            matched.scale,
            matched.mean_error
        );
        assert!(
            (matched.scale - (50.0 / 96.0)).abs() <= 0.015,
            "numeric matcher scale {}, score {}",
            matched.scale,
            matched.mean_error
        );
        assert!(
            matched.mean_error <= 16.0,
            "numeric matcher mean error {}",
            matched.mean_error
        );
        assert!(
            preview_fiducial_match(&screenshot, &negative, &search).is_none(),
            "rotated numeric negative control matched the screenshot"
        );
        assert!(
            preview_fiducial_match(&outside_screenshot, &reference, &search).is_none(),
            "outside-pane numeric negative control matched the cropped preview search"
        );
        assert!(
            preview_fiducial_match(&duplicate_screenshot, &reference, &search).is_none(),
            "two disjoint numeric fiducials were accepted as a unique preview match"
        );
        assert!(
            preview_fiducial_match(&shifted_duplicate_screenshot, &reference, &search).is_none(),
            "a color-shifted duplicate was accepted as a unique preview match"
        );
        let mut uniform_background =
            image::RgbaImage::from_pixel(984, 680, image::Rgba([236, 36, 36, 255]));
        image::imageops::overlay(&mut uniform_background, &scaled, 510, 160);
        let uniform_match = preview_fiducial_match(&uniform_background, &reference, &search)
            .expect("fiducial remains detectable over a uniform first-anchor background");
        assert!(uniform_match.left.abs_diff(510) <= 3);
        assert!(uniform_match.top.abs_diff(160) <= 3);

        let mut mixed_background = image::RgbaImage::new(984, 680);
        let anchor_colors = [
            image::Rgba([236, 36, 36, 255]),
            image::Rgba([32, 220, 48, 255]),
            image::Rgba([40, 56, 236, 255]),
            image::Rgba([236, 220, 32, 255]),
        ];
        for y in 0..mixed_background.height() {
            for x in 0..mixed_background.width() {
                let index = (if x >= mixed_background.width() / 2 {
                    1
                } else {
                    0
                }) + 2
                    * (if y >= mixed_background.height() / 2 {
                        1
                    } else {
                        0
                    });
                mixed_background.put_pixel(x, y, anchor_colors[index]);
            }
        }
        image::imageops::overlay(&mut mixed_background, &scaled, 510, 160);
        assert!(
            preview_fiducial_match(&mixed_background, &reference, &search).is_none(),
            "ambiguous mixed-anchor background was accepted as a unique fiducial"
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires the hosted native tooltip video fixture"]
    fn recorded_tooltip_is_excluded_from_video_frames() {
        assert_eq!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
        let manifest_path = std::env::var_os("PORATAKE_NATIVE_TOOLTIP_VIDEO_PROOF")
            .map(std::path::PathBuf::from)
            .expect("hosted tooltip video proof manifest");
        let manifest: RecordedTooltipProof = serde_json::from_slice(
            &std::fs::read(&manifest_path).expect("read hosted tooltip video manifest"),
        )
        .expect("parse hosted tooltip video manifest");
        let reference = image::open(&manifest.reference_path)
            .expect("open positive white underlay capture")
            .to_rgba8();
        let marker_reference = image::open(&manifest.marker_reference_path)
            .expect("open white marker underlay capture")
            .to_rgba8();
        let fiducial_reference = image::open(&manifest.fiducial_reference_path)
            .expect("open captured multicolor fiducial reference")
            .to_rgba8();
        let paint_proof = image::open(&manifest.paint_proof_path)
            .expect("open actual WM_PRINTCLIENT tooltip paint proof")
            .to_rgba8();
        let paint_metadata_path = manifest.paint_proof_path.with_extension("json");
        let paint_metadata: serde_json::Value = serde_json::from_slice(
            &std::fs::read(paint_metadata_path).expect("read tooltip paint proof metadata"),
        )
        .expect("parse tooltip paint proof metadata");
        assert_eq!(
            paint_metadata["tooltipHwnd"].as_i64(),
            Some(manifest.tooltip_hwnd)
        );
        assert_eq!(
            paint_metadata["ownerHwnd"].as_i64(),
            Some(manifest.owner_hwnd)
        );
        assert_eq!(
            paint_metadata["text"].as_str(),
            Some(manifest.tooltip_text.as_str())
        );
        let decoder = VideoDecoder::open(&manifest.video_path)
            .expect("open recorded tooltip video with Media Foundation");
        let info = decoder.info();
        assert!(
            info.is_valid(),
            "recording has no decodable video dimensions"
        );
        assert!(
            info.duration >= 1.2,
            "recording is too short: {}s",
            info.duration
        );
        if let Some(expected_duration) = manifest.expected_duration {
            assert!(
                manifest.editor_preview_path.is_some(),
                "UI-export proof must include the actual editor screenshot for fiducial parity"
            );
            assert!(
                manifest.editor_preview_seek_path.is_some()
                    && manifest.editor_preview_seek_time.is_some(),
                "UI-export proof must include an after-seek editor screenshot and timestamp"
            );
            assert!(
                (info.duration - expected_duration).abs() <= 0.100_001,
                "decoded video duration {}s differs by more than one 10-FPS frame from the expected segment {}s",
                info.duration,
                expected_duration
            );
        }

        let tooltip_width =
            u32::try_from(manifest.tooltip_bounds.right - manifest.tooltip_bounds.left)
                .expect("positive tooltip width");
        let tooltip_height =
            u32::try_from(manifest.tooltip_bounds.bottom - manifest.tooltip_bounds.top)
                .expect("positive tooltip height");
        assert_eq!(
            (reference.width(), reference.height()),
            (tooltip_width, tooltip_height)
        );
        let capture_width =
            u32::try_from(manifest.capture_bounds.right - manifest.capture_bounds.left)
                .expect("positive capture width");
        let capture_height =
            u32::try_from(manifest.capture_bounds.bottom - manifest.capture_bounds.top)
                .expect("positive capture height");
        assert_eq!((info.width, info.height), (capture_width, capture_height));
        assert!(manifest.tooltip_bounds.left >= manifest.capture_bounds.left);
        assert!(manifest.tooltip_bounds.top >= manifest.capture_bounds.top);
        assert!(manifest.tooltip_bounds.right <= manifest.capture_bounds.right);
        assert!(manifest.tooltip_bounds.bottom <= manifest.capture_bounds.bottom);
        let late_sample_time = info.duration - 0.1;
        assert!(manifest.marker_move_seconds >= 0.5);
        assert!(
            late_sample_time >= manifest.marker_move_seconds + 0.7,
            "late sample at {late_sample_time:.3}s is too close to marker move at {:.3}s",
            manifest.marker_move_seconds
        );
        let marker_panel_width =
            u32::try_from(manifest.marker_panel_bounds.right - manifest.marker_panel_bounds.left)
                .expect("positive marker panel width");
        let marker_panel_height =
            u32::try_from(manifest.marker_panel_bounds.bottom - manifest.marker_panel_bounds.top)
                .expect("positive marker panel height");
        assert_eq!(
            marker_reference.dimensions(),
            (marker_panel_width, marker_panel_height)
        );
        for marker in [
            &manifest.marker_initial_bounds,
            &manifest.marker_moved_bounds,
        ] {
            assert!(marker.left >= manifest.marker_panel_bounds.left);
            assert!(marker.top >= manifest.marker_panel_bounds.top);
            assert!(marker.right <= manifest.marker_panel_bounds.right);
            assert!(marker.bottom <= manifest.marker_panel_bounds.bottom);
            assert!(marker.left >= manifest.capture_bounds.left);
            assert!(marker.top >= manifest.capture_bounds.top);
            assert!(marker.right <= manifest.capture_bounds.right);
            assert!(marker.bottom <= manifest.capture_bounds.bottom);
            assert!(
                marker.right <= manifest.owner_bounds.left
                    || marker.left >= manifest.owner_bounds.right
                    || marker.bottom <= manifest.owner_bounds.top
                    || marker.top >= manifest.owner_bounds.bottom
            );
            assert!(
                marker.right <= manifest.tooltip_bounds.left
                    || marker.left >= manifest.tooltip_bounds.right
                    || marker.bottom <= manifest.tooltip_bounds.top
                    || marker.top >= manifest.tooltip_bounds.bottom
            );
        }
        assert!(
            manifest.marker_initial_bounds.right <= manifest.marker_moved_bounds.left
                || manifest.marker_moved_bounds.right <= manifest.marker_initial_bounds.left
                || manifest.marker_initial_bounds.bottom <= manifest.marker_moved_bounds.top
                || manifest.marker_moved_bounds.bottom <= manifest.marker_initial_bounds.top
        );
        let fiducial_width =
            u32::try_from(manifest.fiducial_bounds.right - manifest.fiducial_bounds.left)
                .expect("positive fiducial width");
        let fiducial_height =
            u32::try_from(manifest.fiducial_bounds.bottom - manifest.fiducial_bounds.top)
                .expect("positive fiducial height");
        assert_eq!(
            fiducial_reference.dimensions(),
            (fiducial_width, fiducial_height)
        );
        assert_eq!(fiducial_width % 8, 0);
        assert_eq!(fiducial_height % 6, 0);
        assert!(fiducial_width >= 64 && fiducial_height >= 48);
        assert!(manifest.fiducial_bounds.left >= manifest.capture_bounds.left);
        assert!(manifest.fiducial_bounds.top >= manifest.capture_bounds.top);
        assert!(manifest.fiducial_bounds.right <= manifest.capture_bounds.right);
        assert!(manifest.fiducial_bounds.bottom <= manifest.capture_bounds.bottom);
        let intersects = |first: &RecordedTooltipBounds, second: &RecordedTooltipBounds| {
            first.left < second.right
                && first.right > second.left
                && first.top < second.bottom
                && first.bottom > second.top
        };
        assert!(!intersects(
            &manifest.fiducial_bounds,
            &manifest.tooltip_bounds
        ));
        assert!(!intersects(
            &manifest.fiducial_bounds,
            &manifest.owner_bounds
        ));
        assert!(!intersects(
            &manifest.fiducial_bounds,
            &manifest.marker_panel_bounds
        ));
        assert!(!intersects(
            &manifest.fiducial_bounds,
            &manifest.marker_initial_bounds
        ));
        assert!(!intersects(
            &manifest.fiducial_bounds,
            &manifest.marker_moved_bounds
        ));
        let cell_width = fiducial_width / 8;
        let cell_height = fiducial_height / 6;
        let mut reference_cell_colors = std::collections::HashSet::new();
        for row in 0..6 {
            for column in 0..8 {
                let pixel = fiducial_reference.get_pixel(
                    column * cell_width + cell_width / 2,
                    row * cell_height + cell_height / 2,
                );
                reference_cell_colors.insert((pixel[0], pixel[1], pixel[2]));
            }
        }
        assert_eq!(
            reference_cell_colors.len(),
            48,
            "captured fiducial must have a unique color at every cell center"
        );
        let paint_client = &manifest.paint_client_bounds;
        let paint_client_right = paint_client.screen_left + paint_client.width;
        let paint_client_bottom = paint_client.screen_top + paint_client.height;
        assert_eq!(
            paint_proof.dimensions(),
            (paint_client.width as u32, paint_client.height as u32)
        );
        assert!(paint_client.width > 0 && paint_client.height > 0);
        assert!(paint_client.screen_left >= manifest.tooltip_bounds.left);
        assert!(paint_client.screen_top >= manifest.tooltip_bounds.top);
        assert!(paint_client_right <= manifest.tooltip_bounds.right);
        assert!(paint_client_bottom <= manifest.tooltip_bounds.bottom);
        assert!(paint_client.screen_left >= manifest.capture_bounds.left);
        assert!(paint_client.screen_top >= manifest.capture_bounds.top);
        assert!(paint_client_right <= manifest.capture_bounds.right);
        assert!(paint_client_bottom <= manifest.capture_bounds.bottom);

        let analyze_frame = |bgra: &[u8]| {
            let mut compared_pixels = 0usize;
            let mut high_error_pixels = 0usize;
            let mut total_error = 0u64;
            let mut proof = image::RgbaImage::new(tooltip_width, tooltip_height);
            for y in 0..tooltip_height {
                for x in 0..tooltip_width {
                    let screen_x = manifest.tooltip_bounds.left + x as i32;
                    let screen_y = manifest.tooltip_bounds.top + y as i32;
                    let frame_x = (screen_x - manifest.capture_bounds.left) as u32;
                    let frame_y = (screen_y - manifest.capture_bounds.top) as u32;
                    let offset = ((frame_y * info.width + frame_x) * 4) as usize;
                    let pixel = &bgra[offset..offset + 4];
                    proof.put_pixel(x, y, image::Rgba([pixel[2], pixel[1], pixel[0], 255]));
                    if screen_x >= manifest.owner_bounds.left
                        && screen_x < manifest.owner_bounds.right
                        && screen_y >= manifest.owner_bounds.top
                        && screen_y < manifest.owner_bounds.bottom
                    {
                        continue;
                    }
                    let expected = reference.get_pixel(x, y);
                    let differences = [
                        pixel[2].abs_diff(expected[0]),
                        pixel[1].abs_diff(expected[1]),
                        pixel[0].abs_diff(expected[2]),
                    ];
                    if differences.into_iter().max().unwrap_or_default() > 24 {
                        high_error_pixels += 1;
                    }
                    total_error += differences.into_iter().map(u64::from).sum::<u64>();
                    compared_pixels += 1;
                }
            }
            let mean_error = total_error as f64 / (compared_pixels * 3) as f64;
            let allowed_high_error_pixels = 12.max(compared_pixels / 100);
            (
                compared_pixels,
                high_error_pixels,
                mean_error,
                allowed_high_error_pixels,
                proof,
            )
        };

        let marker_crop = |bgra: &[u8]| {
            let mut crop = image::RgbaImage::new(marker_panel_width, marker_panel_height);
            for y in 0..marker_panel_height {
                for x in 0..marker_panel_width {
                    let frame_x = (manifest.marker_panel_bounds.left - manifest.capture_bounds.left)
                        as u32
                        + x;
                    let frame_y =
                        (manifest.marker_panel_bounds.top - manifest.capture_bounds.top) as u32 + y;
                    let offset = ((frame_y * info.width + frame_x) * 4) as usize;
                    let pixel = &bgra[offset..offset + 4];
                    crop.put_pixel(x, y, image::Rgba([pixel[2], pixel[1], pixel[0], 255]));
                }
            }
            crop
        };
        let fiducial_crop = |bgra: &[u8]| {
            let mut crop = image::RgbaImage::new(fiducial_width, fiducial_height);
            for y in 0..fiducial_height {
                for x in 0..fiducial_width {
                    let frame_x =
                        (manifest.fiducial_bounds.left - manifest.capture_bounds.left) as u32 + x;
                    let frame_y =
                        (manifest.fiducial_bounds.top - manifest.capture_bounds.top) as u32 + y;
                    let offset = ((frame_y * info.width + frame_x) * 4) as usize;
                    let pixel = &bgra[offset..offset + 4];
                    crop.put_pixel(x, y, image::Rgba([pixel[2], pixel[1], pixel[0], 255]));
                }
            }
            crop
        };
        let marker_matches_black = |bgra: &[u8], bounds: &RecordedTooltipBounds| {
            let mut black = 0usize;
            let mut compared = 0usize;
            for y in bounds.top + 3..bounds.bottom - 3 {
                for x in bounds.left + 3..bounds.right - 3 {
                    let frame_x = (x - manifest.capture_bounds.left) as u32;
                    let frame_y = (y - manifest.capture_bounds.top) as u32;
                    let offset = ((frame_y * info.width + frame_x) * 4) as usize;
                    let pixel = &bgra[offset..offset + 4];
                    if pixel[0] <= 24 && pixel[1] <= 24 && pixel[2] <= 24 {
                        black += 1;
                    }
                    compared += 1;
                }
            }
            compared > 0 && black * 100 >= compared * 90
        };
        let marker_matches_reference = |bgra: &[u8], bounds: &RecordedTooltipBounds| {
            let mut matching = 0usize;
            let mut compared = 0usize;
            for y in bounds.top + 3..bounds.bottom - 3 {
                for x in bounds.left + 3..bounds.right - 3 {
                    let frame_x = (x - manifest.capture_bounds.left) as u32;
                    let frame_y = (y - manifest.capture_bounds.top) as u32;
                    let offset = ((frame_y * info.width + frame_x) * 4) as usize;
                    let pixel = &bgra[offset..offset + 4];
                    let expected = marker_reference.get_pixel(
                        (x - manifest.marker_panel_bounds.left) as u32,
                        (y - manifest.marker_panel_bounds.top) as u32,
                    );
                    let max_difference = [
                        pixel[2].abs_diff(expected[0]),
                        pixel[1].abs_diff(expected[1]),
                        pixel[0].abs_diff(expected[2]),
                    ]
                    .into_iter()
                    .max()
                    .unwrap_or_default();
                    if max_difference <= 24 {
                        matching += 1;
                    }
                    compared += 1;
                }
            }
            compared > 0 && matching * 100 >= compared * 90
        };

        let sample_times = [0.1, info.duration / 2.0, late_sample_time];
        for (sample_index, time) in sample_times.into_iter().enumerate() {
            let frame = decoder
                .frame_at(time)
                .unwrap_or_else(|| panic!("could not decode video frame at {time:.3}s"));
            assert_eq!((frame.width, frame.height), (info.width, info.height));
            assert_eq!(frame.bgra.len(), (info.width * info.height * 4) as usize);
            if sample_index == 0 {
                assert!(
                    marker_matches_black(&frame.bgra, &manifest.marker_initial_bounds),
                    "initial video sample does not contain the black marker at its starting position"
                );
                assert!(
                    marker_matches_reference(&frame.bgra, &manifest.marker_moved_bounds),
                    "initial video sample does not match the white underlay at the marker's later position"
                );
            }
            if sample_index == 2 {
                assert!(
                    marker_matches_reference(&frame.bgra, &manifest.marker_initial_bounds),
                    "late video sample does not match the white underlay at the marker's starting position"
                );
                assert!(
                    marker_matches_black(&frame.bgra, &manifest.marker_moved_bounds),
                    "late video sample does not contain the black marker at its later position"
                );
            }
            if sample_index == 0 || sample_index == 2 {
                marker_crop(&frame.bgra)
                    .save(
                        manifest_path
                            .with_file_name(format!("tooltip-video-marker-{sample_index:02}.png")),
                    )
                    .expect("save decoded marker-state evidence");
            }
            if sample_index == 0 {
                let fiducial_export = fiducial_crop(&frame.bgra);
                let export_roi_path =
                    manifest_path.with_file_name(if manifest.editor_preview_path.is_some() {
                        "tooltip-video-fiducial-export.png"
                    } else {
                        "tooltip-video-fiducial-recording.png"
                    });
                fiducial_export
                    .save(&export_roi_path)
                    .expect("save decoded fiducial export ROI");
                let (matches, mean_error, interior_mean_error, max_pixel_error) =
                    fiducial_roi_matches(&fiducial_reference, &fiducial_export);
                assert!(
                    matches,
                    "decoded recording did not preserve the multicolor fiducial ROI: mean channel error {mean_error:.2}, interior mean {interior_mean_error:.2}, max interior channel error {max_pixel_error}"
                );
                for row in 0..6 {
                    for column in 0..8 {
                        let x = column * cell_width + cell_width / 2;
                        let y = row * cell_height + cell_height / 2;
                        let expected = fiducial_reference.get_pixel(x, y);
                        let actual = fiducial_export.get_pixel(x, y);
                        let error = (0..3)
                            .map(|channel| expected[channel].abs_diff(actual[channel]))
                            .max()
                            .unwrap_or_default();
                        assert!(
                            error <= 40,
                            "fiducial cell center {column},{row} differs by {error} channel levels"
                        );
                    }
                }
                let rotated_negative = image::imageops::rotate180(&fiducial_reference);
                let negative_mean_error = fiducial_reference
                    .pixels()
                    .zip(rotated_negative.pixels())
                    .map(|(expected, actual)| {
                        (0..3)
                            .map(|channel| u64::from(expected[channel].abs_diff(actual[channel])))
                            .sum::<u64>()
                    })
                    .sum::<u64>() as f64
                    / (fiducial_width as usize * fiducial_height as usize * 3) as f64;
                assert!(
                    negative_mean_error >= 45.0,
                    "fiducial rotated-pattern negative control is not distinct enough: mean error {negative_mean_error:.2}"
                );
                if let Some(editor_preview_path) = &manifest.editor_preview_path {
                    let editor_preview = image::open(editor_preview_path)
                        .expect("open actual GPUI editor preview screenshot")
                        .to_rgba8();
                    let search = RecordedTooltipBounds {
                        left: 0,
                        top: (editor_preview.height() as f32 * 0.04) as i32,
                        right: (editor_preview.width() as f32 * 0.68) as i32,
                        bottom: (editor_preview.height() as f32 * 0.70) as i32,
                    };
                    let preview_match =
                        preview_fiducial_match(&editor_preview, &fiducial_export, &search).expect(
                            "unique multicolor fiducial match in the actual GPUI video preview",
                        );
                    let initial_marker_matches = marker_preview_sample_errors(
                        &editor_preview,
                        &frame,
                        &manifest.capture_bounds,
                        &manifest.marker_panel_bounds,
                        &manifest.fiducial_bounds,
                        preview_match,
                    );
                    let initial_marker_match_count = initial_marker_matches
                        .iter()
                        .filter(|error| **error <= 48.0)
                        .count();
                    assert!(
                        initial_marker_match_count >= 16,
                        "pre-marker editor preview did not show the initial marker state: {initial_marker_match_count}/18 matched"
                    );
                    let preview_roi = image::imageops::crop_imm(
                        &editor_preview,
                        preview_match.left,
                        preview_match.top,
                        preview_match.width,
                        preview_match.height,
                    )
                    .to_image();
                    preview_roi
                        .save(manifest_path.with_file_name("tooltip-video-fiducial-preview.png"))
                        .expect("save matched GPUI preview fiducial ROI");
                    let negative_match = preview_fiducial_match(
                        &editor_preview,
                        &image::imageops::rotate180(&fiducial_export),
                        &search,
                    );
                    assert!(
                        negative_match.is_none(),
                        "rotated numeric fiducial negative control also matched the GPUI preview"
                    );
                    let source_offset_x =
                        (manifest.fiducial_bounds.left - manifest.capture_bounds.left) as f64;
                    let source_offset_y =
                        (manifest.fiducial_bounds.top - manifest.capture_bounds.top) as f64;
                    let full_left =
                        f64::from(preview_match.left) - source_offset_x * preview_match.scale;
                    let full_top =
                        f64::from(preview_match.top) - source_offset_y * preview_match.scale;
                    let full_right = full_left + f64::from(info.width) * preview_match.scale;
                    let full_bottom = full_top + f64::from(info.height) * preview_match.scale;
                    assert!(full_left >= f64::from(search.left));
                    assert!(full_top >= f64::from(search.top));
                    assert!(full_right <= f64::from(search.right));
                    assert!(full_bottom <= f64::from(search.bottom));
                    eprintln!(
                        "GPUI preview matched trimmed export fiducial ROI at {},{} scale {:.3}, mean cell error {:.2}; approximate frame {:.1},{:.1}-{:.1},{:.1}",
                        preview_match.left,
                        preview_match.top,
                        preview_match.scale,
                        preview_match.mean_error,
                        full_left,
                        full_top,
                        full_right,
                        full_bottom
                    );
                }
                if let (Some(seek_path), Some(seek_time)) = (
                    &manifest.editor_preview_seek_path,
                    manifest.editor_preview_seek_time,
                ) {
                    assert!(seek_time > manifest.marker_move_seconds + 0.2);
                    assert!(seek_time < info.duration - 0.25);
                    let seek_frame = decoder.frame_at(seek_time).unwrap_or_else(|| {
                        panic!("could not decode sought preview frame at {seek_time:.3}s")
                    });
                    assert!(
                        marker_matches_reference(&seek_frame.bgra, &manifest.marker_initial_bounds),
                        "after-seek export frame does not show the marker's initial position as white"
                    );
                    assert!(
                        marker_matches_black(&seek_frame.bgra, &manifest.marker_moved_bounds),
                        "after-seek export frame does not show the moved marker as black"
                    );
                    marker_crop(&seek_frame.bgra)
                        .save(manifest_path.with_file_name("tooltip-video-seek-marker-export.png"))
                        .expect("save after-seek decoded marker ROI");
                    let seek_screenshot = image::open(seek_path)
                        .expect("open actual GPUI editor screenshot after ruler seek")
                        .to_rgba8();
                    let seek_fiducial = fiducial_crop(&seek_frame.bgra);
                    let seek_search = RecordedTooltipBounds {
                        left: 0,
                        top: (seek_screenshot.height() as f32 * 0.04) as i32,
                        right: (seek_screenshot.width() as f32 * 0.68) as i32,
                        bottom: (seek_screenshot.height() as f32 * 0.70) as i32,
                    };
                    let seek_match =
                        preview_fiducial_match(&seek_screenshot, &seek_fiducial, &seek_search)
                            .expect("unique fiducial match in the after-seek editor screenshot");
                    let negative_match = preview_fiducial_match(
                        &seek_screenshot,
                        &image::imageops::rotate180(&seek_fiducial),
                        &seek_search,
                    );
                    assert!(
                        negative_match.is_none(),
                        "rotated fiducial also matched the after-seek preview"
                    );
                    let seek_full_left = f64::from(seek_match.left)
                        - (manifest.fiducial_bounds.left - manifest.capture_bounds.left) as f64
                            * seek_match.scale;
                    let seek_full_top = f64::from(seek_match.top)
                        - (manifest.fiducial_bounds.top - manifest.capture_bounds.top) as f64
                            * seek_match.scale;
                    let seek_full_right = seek_full_left + f64::from(info.width) * seek_match.scale;
                    let seek_full_bottom =
                        seek_full_top + f64::from(info.height) * seek_match.scale;
                    assert!(seek_full_left >= f64::from(seek_search.left));
                    assert!(seek_full_top >= f64::from(seek_search.top));
                    assert!(seek_full_right <= f64::from(seek_search.right));
                    assert!(seek_full_bottom <= f64::from(seek_search.bottom));
                    let seek_matches = marker_preview_sample_errors(
                        &seek_screenshot,
                        &seek_frame,
                        &manifest.capture_bounds,
                        &manifest.marker_panel_bounds,
                        &manifest.fiducial_bounds,
                        seek_match,
                    );
                    let stale_frame = decoder
                        .frame_at(0.1)
                        .expect("decode pre-move stale marker negative frame");
                    assert!(marker_matches_black(
                        &stale_frame.bgra,
                        &manifest.marker_initial_bounds
                    ));
                    assert!(marker_matches_reference(
                        &stale_frame.bgra,
                        &manifest.marker_moved_bounds
                    ));
                    let stale_matches = marker_preview_sample_errors(
                        &seek_screenshot,
                        &stale_frame,
                        &manifest.capture_bounds,
                        &manifest.marker_panel_bounds,
                        &manifest.fiducial_bounds,
                        seek_match,
                    );
                    let seek_error = seek_matches.iter().sum::<f64>() / seek_matches.len() as f64;
                    let stale_error =
                        stale_matches.iter().sum::<f64>() / stale_matches.len() as f64;
                    let seek_match_count =
                        seek_matches.iter().filter(|error| **error <= 48.0).count();
                    let stale_match_count =
                        stale_matches.iter().filter(|error| **error <= 48.0).count();
                    assert!(
                        seek_match_count >= 16
                            && stale_match_count <= 2
                            && stale_error >= seek_error + 80.0,
                        "after-seek preview did not match the moved-marker export: seek={seek_match_count}/18 mean={seek_error:.2}, stale={stale_match_count}/18 mean={stale_error:.2}"
                    );
                    eprintln!(
                        "After-seek preview marker ROI matched export at {seek_time:.3}s: {seek_match_count}/18 samples, mean error {seek_error:.2}; stale polarity {stale_match_count}/18, mean error {stale_error:.2}."
                    );
                }
            }
            let (compared_pixels, high_error_pixels, mean_error, allowed_high_error_pixels, proof) =
                analyze_frame(&frame.bgra);
            let evidence_path =
                manifest_path.with_file_name(format!("tooltip-video-frame-{sample_index:02}.png"));
            proof
                .save(&evidence_path)
                .expect("save decoded tooltip evidence");
            assert!(compared_pixels >= 64, "too few outside-owner video pixels");
            assert!(
                mean_error <= 6.0,
                "video underlay differs from the positive white capture at {time:.3}s: mean channel error {mean_error:.2}"
            );
            assert!(
                high_error_pixels <= allowed_high_error_pixels,
                "tooltip-like video pixels at {time:.3}s: {high_error_pixels} of {compared_pixels} pixels exceeded the 24-level H.264 tolerance"
            );

            if sample_index == 0 {
                let mut visible_tooltip_frame = frame.bgra.to_vec();
                for y in 0..paint_client.height as u32 {
                    for x in 0..paint_client.width as u32 {
                        let frame_x =
                            (paint_client.screen_left - manifest.capture_bounds.left) as u32 + x;
                        let frame_y =
                            (paint_client.screen_top - manifest.capture_bounds.top) as u32 + y;
                        let frame_offset = ((frame_y * info.width + frame_x) * 4) as usize;
                        let pixel = paint_proof.get_pixel(x, y);
                        visible_tooltip_frame[frame_offset..frame_offset + 4]
                            .copy_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
                    }
                }
                let (
                    control_pixels,
                    control_outliers,
                    control_mean_error,
                    control_allowed_outliers,
                    visible_tooltip_roi,
                ) = analyze_frame(&visible_tooltip_frame);
                visible_tooltip_roi
                    .save(manifest_path.with_file_name("tooltip-video-visible-control.png"))
                    .expect("save synthetic visible-tooltip control");
                assert!(control_pixels >= 64, "too few positive-control pixels");
                assert!(
                    control_mean_error > 6.0 || control_outliers > control_allowed_outliers,
                    "the video comparator accepted the actual tooltip WM_PRINTCLIENT pixels against the white underlay"
                );
            }
        }
    }

    #[test]
    fn an_unreadable_file_yields_no_decoder() {
        let missing = crate::util::test_paths::unique_temp("poratake-missing-video.mov");
        assert!(VideoDecoder::open(&missing).is_none());
    }

    #[test]
    fn info_needs_both_dimensions() {
        assert!(!VideoInfo::default().is_valid());
        assert!(VideoInfo {
            width: 1920,
            height: 1080,
            duration: 3.0,
            frame_rate: 60.0,
            ..Default::default()
        }
        .is_valid());
        assert!(!VideoInfo {
            width: 1920,
            height: 0,
            duration: 3.0,
            frame_rate: 60.0,
            ..Default::default()
        }
        .is_valid());
    }

    #[test]
    fn requested_times_stay_within_a_known_duration() {
        let info = VideoInfo {
            duration: 4.0,
            ..Default::default()
        };
        assert_eq!(bounded_time(-1.0, info), 0.0);
        assert_eq!(bounded_time(2.5, info), 2.5);
        assert_eq!(bounded_time(9.0, info), 4.0);
        assert_eq!(bounded_time(9.0, VideoInfo::default()), 9.0);
        assert_eq!(bounded_time(-1.0, VideoInfo::default()), 0.0);
    }

    #[test]
    fn missing_frame_rate_defaults_to_sixty() {
        assert_eq!(VideoInfo::default().frame_rate(), 60.0);
        assert_eq!(
            VideoInfo {
                frame_rate: 120.0,
                ..Default::default()
            }
            .frame_rate(),
            120.0
        );
    }

    #[test]
    fn resolve_decode_dimensions_caps_even_and_never_upscales() {
        assert_eq!(resolve_decode_dimensions(3840, 2160, None), (3840, 2160));
        assert_eq!(
            resolve_decode_dimensions(3840, 2160, Some((1920, 1080))),
            (1920, 1080)
        );
        assert_eq!(
            resolve_decode_dimensions(3840, 2160, Some((1280, 720))),
            (1280, 720)
        );
        assert_eq!(
            resolve_decode_dimensions(1280, 720, Some((1920, 1080))),
            (1280, 720)
        );
        assert_eq!(
            resolve_decode_dimensions(2160, 3840, Some((1920, 1080))),
            (608, 1080)
        );
        let (w, h) = resolve_decode_dimensions(1920, 1080, Some((1001, 1001)));
        assert_eq!(w % 2, 0);
        assert_eq!(h % 2, 0);
        assert!(w <= 1001 && h <= 1001);
        assert_eq!((w, h), (1000, 562));
        assert_eq!(
            resolve_decode_dimensions(3840, 2160, Some((0, 720))),
            (3840, 2160)
        );
        assert_eq!(
            resolve_decode_dimensions(0, 2160, Some((1280, 720))),
            (0, 2160)
        );
    }

    #[test]
    fn downscale_bgra_frame_preserves_quadrants_and_forces_opaque_alpha() {
        let mut bgra = vec![0u8; 4 * 4 * 4];
        for y in 0..4usize {
            for x in 0..4usize {
                let offset = (y * 4 + x) * 4;
                let color = match (x >= 2, y >= 2) {
                    (false, false) => [200, 10, 20, 0],
                    (true, false) => [10, 200, 20, 64],
                    (false, true) => [10, 20, 200, 128],
                    (true, true) => [220, 220, 220, 200],
                };
                bgra[offset..offset + 4].copy_from_slice(&color);
            }
        }
        let source = DecodedFrame {
            width: 4,
            height: 4,
            bgra: bgra.into(),
        };
        let pool = crate::video::frame_pool::FramePool::new(2);
        let scaled = downscale_bgra_frame(&source, 2, 2, &pool);
        assert_eq!((scaled.width, scaled.height), (2, 2));
        assert_eq!(scaled.bgra.len(), 2 * 2 * 4);
        assert_eq!(&scaled.bgra[0..4], &[200, 10, 20, 255]);
        assert_eq!(&scaled.bgra[4..8], &[10, 200, 20, 255]);
        assert_eq!(&scaled.bgra[8..12], &[10, 20, 200, 255]);
        assert_eq!(&scaled.bgra[12..16], &[220, 220, 220, 255]);

        let same = downscale_bgra_frame(&source, 4, 4, &pool);
        assert_eq!(same.bgra.as_slice(), source.bgra.as_slice());
    }

    #[test]
    fn preview_max_size_commands_and_missing_file_open_behave_cleanly() {
        let missing = crate::util::test_paths::unique_temp("poratake-missing-preview.mov");
        assert!(VideoDecoder::open_with_max_size(&missing, Some((1280, 720))).is_none());

        let (commands, receiver) = mpsc::channel();
        let decoder = VideoDecoder {
            commands,
            info: VideoInfo::default(),
        };
        decoder.set_preview_max_size(Some((1280, 720)));
        decoder.set_preview_max_size(None);
        assert!(matches!(
            receiver.try_recv().unwrap(),
            Command::SetMaxDecodeSize(Some((1280, 720)))
        ));
        assert!(matches!(
            receiver.try_recv().unwrap(),
            Command::SetMaxDecodeSize(None)
        ));
    }
}
