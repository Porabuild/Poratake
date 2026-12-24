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
#[path = "windows.rs"]
mod backend;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "unix.rs"]
mod backend;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
#[path = "stub.rs"]
mod backend;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
