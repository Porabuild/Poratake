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

struct CachedFrame {
    timestamp: f64,
    valid_until: Option<f64>,
    frame: DecodedFrame,
}

#[derive(Default)]
struct RecentFrameCache {
    frames: std::collections::VecDeque<CachedFrame>,
    bytes: usize,
    sequence_active: bool,
}

impl RecentFrameCache {
    fn clear(&mut self) {
        self.frames.clear();
        self.bytes = 0;
        self.sequence_active = false;
    }

    fn break_sequence(&mut self) {
        self.sequence_active = false;
    }

    fn record(&mut self, frame: &TimedFrame) {
        let byte_len = frame.frame.bgra.len();
        if byte_len > RECENT_CACHE_BYTES {
            self.sequence_active = false;
            return;
        }
        if self.sequence_active {
            if let Some(back) = self.frames.back_mut() {
                if (back.frame.width, back.frame.height) == (frame.frame.width, frame.frame.height)
                    && back.timestamp < frame.timestamp
                {
                    back.valid_until = Some(frame.timestamp);
                }
            }
        }
        if self.frames.back().is_some_and(|back| {
            (back.timestamp - frame.timestamp).abs() < 1e-6
                && (back.frame.width, back.frame.height) == (frame.frame.width, frame.frame.height)
        }) {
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
        self.frames.push_back(CachedFrame {
            timestamp: frame.timestamp,
            valid_until: None,
            frame: frame.frame.clone(),
        });
        self.sequence_active = true;
    }

    fn lookup(&self, time: f64, expected: (u32, u32)) -> Option<DecodedFrame> {
        for entry in self.frames.iter().rev() {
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
        let target_size =
            explicit_size.or_else(|| preview_decode_size(info.width, info.height, max_decode_size));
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
    let size = explicit_size
        .or_else(|| preview_decode_size(media.video.width, media.video.height, max_decode_size));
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
            if let Some(cached) = recent.lookup(bounded, (media.video.width, media.video.height)) {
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
    let (width, height) = if num == den {
        (width, height)
    } else {
        let expand = |size: u32, num: u32, den: u32| {
            let rounded = (u64::from(size) * u64::from(num) + u64::from(den / 2)) / u64::from(den);
            u32::try_from(rounded).ok()
        };
        if num > den {
            (expand(width, num, den)?, height)
        } else {
            (width, expand(height, den, num)?)
        }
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
    recent.break_sequence();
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
        recent.break_sequence();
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
        recent.break_sequence();
        let preroll_start = (time - STREAM_SEEK_PREROLL).max(0.0);
        let seek_start = if preroll_start > 0.0 { time } else { 0.0 };
        let lookbehind = time - 1.0 / media.video.frame_rate();
        let trim_start = (lookbehind > 0.0)
            .then_some(lookbehind + media.start_time)
            .filter(|start| start.is_finite() && *start > 0.0);
        let mut process = start_with_hwaccel(ffmpeg, path, media, seek_start, trim_start, hwaccel)?;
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
        recent.break_sequence();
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
        recent.break_sequence();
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
    let frame_size = usize::try_from(info.width)
        .ok()?
        .checked_mul(usize::try_from(info.height).ok()?)?
        .checked_mul(4)?;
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
    let trace_pid = std::env::var_os("PORATAKE_NATIVE_SMOKE_VIDEO_PLAYBACK").map(|_| child.id());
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
                if let (Some(pid), Some(started), Some(received), Some((allocated, first_byte))) = (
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
            include_bytes!("../../ui/parity/fixtures/camera-delayed-toggle.mov"),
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
            include_bytes!("../../ui/parity/fixtures/sparse-screen-pause.mov"),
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
        let base = parse_time_base("[Parsed_showinfo] config in time_base: 1/12, frame_rate: 12/1");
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

    #[test]
    fn recent_frame_cache_tracks_exact_sequential_intervals_and_breaks_on_seek() {
        let make = |timestamp: f64, value: u8| TimedFrame {
            timestamp,
            frame: DecodedFrame {
                width: 2,
                height: 2,
                bgra: vec![value; 16].into(),
            },
        };
        let mut cache = RecentFrameCache::default();
        cache.record(&make(0.0, 1));
        assert_eq!(cache.lookup(0.0, (2, 2)).map(|f| f.bgra[0]), Some(1));
        assert!(cache.lookup(1.0 / 60.0, (2, 2)).is_none());

        cache.record(&make(1.0 / 60.0, 2));
        assert_eq!(cache.lookup(0.010, (2, 2)).map(|f| f.bgra[0]), Some(1));
        assert!(cache.lookup(0.030, (2, 2)).is_none());

        cache.break_sequence();
        cache.record(&make(0.100, 3));
        assert!(cache.lookup(0.050, (2, 2)).is_none());
        assert_eq!(cache.lookup(0.100, (2, 2)).map(|f| f.bgra[0]), Some(3));

        cache.break_sequence();
        cache.record(&TimedFrame {
            timestamp: 0.100,
            frame: DecodedFrame {
                width: 4,
                height: 4,
                bgra: vec![4; 64].into(),
            },
        });
        assert_eq!(cache.lookup(0.100, (4, 4)).map(|f| f.bgra[0]), Some(4));
    }
}
