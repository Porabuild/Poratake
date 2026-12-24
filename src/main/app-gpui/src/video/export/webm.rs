use std::io::{BufWriter, Seek, Write};
use std::path::PathBuf;

use rusty_opus::{Application, OpusEncoder};
use rusty_vp9::{Error as Vp9Error, Vp9Encoder, Vp9EncoderConfig};

use crate::video::audio;
use crate::video::encoder::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};

use super::ebml::{WebmConfig, WebmMuxer, OPUS_PRE_SKIP};
use super::gif::phase_fraction;
use super::pipeline::{build_audio, compose_pixmap, Session};
use super::spec::Request;

const WEBM_ENCODE_SHARE: f32 = 0.95;
const OPUS_BITRATE_BPS: i32 = 128_000;
const OPUS_FRAME_SAMPLES: usize = 960;
const OPUS_CHANNELS: usize = AUDIO_CHANNELS as usize;

fn vp9_crf_and_speed(preset: &str) -> (u32, u32) {
    match preset {
        "studio" => (20, 4),
        "social" => (28, 5),
        "web" => (34, 5),
        "web-low" => (42, 6),
        _ => (28, 5),
    }
}

fn rgba_to_i420(
    rgba: &[u8],
    width: usize,
    height: usize,
    y_plane: &mut Vec<u8>,
    u_plane: &mut Vec<u8>,
    v_plane: &mut Vec<u8>,
) {
    let cw = width.div_ceil(2);
    let ch = height.div_ceil(2);
    y_plane.resize(width * height, 0);
    u_plane.resize(cw * ch, 0);
    v_plane.resize(cw * ch, 0);

    for row in 0..height {
        let row_offset = row * width * 4;
        for col in 0..width {
            let px = row_offset + col * 4;
            let r = i32::from(rgba[px]);
            let g = i32::from(rgba[px + 1]);
            let b = i32::from(rgba[px + 2]);
            let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            y_plane[row * width + col] = y.clamp(16, 235) as u8;
        }
    }

    for cy in 0..ch {
        let y0 = cy * 2;
        let y1 = (y0 + 1).min(height - 1);
        for cx in 0..cw {
            let x0 = cx * 2;
            let x1 = (x0 + 1).min(width - 1);
            let mut r_sum = 0_i32;
            let mut g_sum = 0_i32;
            let mut b_sum = 0_i32;
            for sy in [y0, y1] {
                for sx in [x0, x1] {
                    let px = (sy * width + sx) * 4;
                    r_sum += i32::from(rgba[px]);
                    g_sum += i32::from(rgba[px + 1]);
                    b_sum += i32::from(rgba[px + 2]);
                }
            }
            let r = (r_sum + 2) >> 2;
            let g = (g_sum + 2) >> 2;
            let b = (b_sum + 2) >> 2;
            let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
            let idx = cy * cw + cx;
            u_plane[idx] = u.clamp(16, 240) as u8;
            v_plane[idx] = v.clamp(16, 240) as u8;
        }
    }
}

struct OpusAudioPump {
    encoder: OpusEncoder,
    samples: Vec<i16>,
    frame_cursor: usize,
    packet_index: u64,
    float_buf: Vec<f32>,
    packet_buf: [u8; 4000],
}

impl OpusAudioPump {
    fn new(pcm: audio::Pcm, first_frame_duration: f64) -> Result<Self, String> {
        let mut encoder =
            OpusEncoder::new(AUDIO_SAMPLE_RATE as i32, OPUS_CHANNELS, Application::Audio)
                .map_err(|error| format!("could not start the Opus encoder: {error:?}"))?;
        encoder.bitrate_bps = OPUS_BITRATE_BPS;

        let offset_frames =
            (first_frame_duration.max(0.0) * f64::from(AUDIO_SAMPLE_RATE)).round() as usize;
        let mut samples = Vec::with_capacity(
            offset_frames * OPUS_CHANNELS + pcm.len() + usize::from(OPUS_PRE_SKIP) * OPUS_CHANNELS,
        );
        samples.resize(offset_frames * OPUS_CHANNELS, 0);
        samples.extend(pcm);
        samples.resize(
            samples.len() + usize::from(OPUS_PRE_SKIP) * OPUS_CHANNELS,
            0,
        );

        Ok(Self {
            encoder,
            samples,
            frame_cursor: 0,
            packet_index: 0,
            float_buf: vec![0.0_f32; OPUS_FRAME_SAMPLES * OPUS_CHANNELS],
            packet_buf: [0_u8; 4000],
        })
    }

    fn next_timestamp_ms(&self) -> Option<u64> {
        let total_frames = self.samples.len() / OPUS_CHANNELS;
        (self.frame_cursor < total_frames).then_some(self.packet_index * 20)
    }

    fn encode_next(&mut self) -> Result<Option<(u64, Vec<u8>)>, String> {
        let Some(ts_ms) = self.next_timestamp_ms() else {
            return Ok(None);
        };
        let chunk_len = OPUS_FRAME_SAMPLES * OPUS_CHANNELS;
        let start = self.frame_cursor * OPUS_CHANNELS;
        let available = self.samples.len().saturating_sub(start).min(chunk_len);
        self.float_buf.fill(0.0);
        for (dst, src) in self.float_buf[..available]
            .iter_mut()
            .zip(&self.samples[start..start + available])
        {
            *dst = *src as f32 / 32768.0;
        }
        let encoded_len = self
            .encoder
            .encode(&self.float_buf, OPUS_FRAME_SAMPLES, &mut self.packet_buf)
            .map_err(|error| format!("could not encode Opus audio: {error:?}"))?;
        self.frame_cursor += OPUS_FRAME_SAMPLES;
        self.packet_index += 1;
        Ok(Some((ts_ms, self.packet_buf[..encoded_len].to_vec())))
    }
}

fn frame_timestamp_ms(index: u64, fps: u32) -> u64 {
    let fps = u64::from(fps.max(1));
    (index * 1000 + fps / 2) / fps
}

fn drain_audio_until<W: Write + Seek>(
    pump: &mut Option<OpusAudioPump>,
    muxer: &mut WebmMuxer<W>,
    limit_ms: u64,
) -> Result<(), String> {
    let Some(pump) = pump.as_mut() else {
        return Ok(());
    };
    while pump
        .next_timestamp_ms()
        .is_some_and(|ts_ms| ts_ms <= limit_ms)
    {
        let Some((ts_ms, packet)) = pump.encode_next()? else {
            break;
        };
        muxer.write_audio_packet(ts_ms, &packet)?;
    }
    Ok(())
}

fn write_vp9_packet<W: Write + Seek>(
    packet: rusty_vp9::EncodedPacket,
    emitted_video: &mut u64,
    fps: u32,
    audio_pump: &mut Option<OpusAudioPump>,
    muxer: &mut WebmMuxer<W>,
) -> Result<(), String> {
    let ts_ms = frame_timestamp_ms(*emitted_video, fps);
    if packet.keyframe {
        if ts_ms > 0 {
            drain_audio_until(audio_pump, muxer, ts_ms - 1)?;
        }
        muxer.write_video_packet(ts_ms, true, &packet.data)?;
        drain_audio_until(audio_pump, muxer, ts_ms)?;
    } else {
        drain_audio_until(audio_pump, muxer, ts_ms)?;
        muxer.write_video_packet(ts_ms, false, &packet.data)?;
    }
    *emitted_video += 1;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "testable entry point keeps encoder parameters explicit without extra wrapper types"
)]
pub(super) fn encode_webm_to_writer<W: Write + Seek>(
    writer: W,
    width: u32,
    height: u32,
    fps: u32,
    quality_preset: &str,
    frame_count: u64,
    audio_pcm: Option<audio::Pcm>,
    first_frame_duration: f64,
    mut next_rgba: impl FnMut(u64) -> Result<Vec<u8>, String>,
    progress: &mut dyn FnMut(f32),
    should_cancel: &dyn Fn() -> bool,
) -> Result<(), String> {
    let fps = fps.max(1);
    let (crf, speed) = vp9_crf_and_speed(quality_preset);
    let mut vp9 = Vp9Encoder::default();
    vp9.configure(&Vp9EncoderConfig {
        crf: Some(crf),
        fps: Some(f64::from(fps)),
        speed: Some(speed),
        keyframe_interval: Some((fps * 2).max(1)),
        ..Default::default()
    })
    .map_err(|error| format!("could not configure the VP9 encoder: {error}"))?;

    let mut audio_pump = audio_pcm
        .map(|pcm| OpusAudioPump::new(pcm, first_frame_duration))
        .transpose()?;
    let mut muxer = WebmMuxer::new(
        writer,
        WebmConfig {
            width,
            height,
            fps,
            has_audio: audio_pump.is_some(),
        },
    )?;

    let w = width as usize;
    let h = height as usize;
    let cw = w.div_ceil(2);
    let mut y_plane = Vec::new();
    let mut u_plane = Vec::new();
    let mut v_plane = Vec::new();
    let mut emitted_video = 0_u64;

    for index in 0..frame_count {
        if should_cancel() {
            return Err("the export was cancelled".to_string());
        }
        let rgba = next_rgba(index)?;
        rgba_to_i420(&rgba, w, h, &mut y_plane, &mut u_plane, &mut v_plane);
        vp9.push_frame([&y_plane, &u_plane, &v_plane], [w, cw, cw], width, height)
            .map_err(|error| format!("could not encode a VP9 frame: {error}"))?;

        loop {
            match vp9.next_packet() {
                Ok(packet) => {
                    write_vp9_packet(packet, &mut emitted_video, fps, &mut audio_pump, &mut muxer)?;
                }
                Err(Vp9Error::Again) | Err(Vp9Error::Eof) => break,
                Err(error) => return Err(format!("could not read VP9 output: {error}")),
            }
        }
        progress(phase_fraction(
            0.0,
            WEBM_ENCODE_SHARE,
            (index + 1) as f32 / frame_count.max(1) as f32,
        ));
    }

    vp9.flush();
    loop {
        if should_cancel() {
            return Err("the export was cancelled".to_string());
        }
        match vp9.next_packet() {
            Ok(packet) => {
                write_vp9_packet(packet, &mut emitted_video, fps, &mut audio_pump, &mut muxer)?;
            }
            Err(Vp9Error::Eof) | Err(Vp9Error::Again) => break,
            Err(error) => return Err(format!("could not flush VP9 output: {error}")),
        }
    }

    let total_duration_ms = frame_timestamp_ms(frame_count, fps).max(1);
    drain_audio_until(&mut audio_pump, &mut muxer, u64::MAX)?;
    muxer.finish(total_duration_ms)
}

pub(super) fn run_webm(
    request: &Request,
    session: &mut Session<'_>,
    progress: &mut dyn FnMut(f32),
    should_cancel: &dyn Fn() -> bool,
) -> Result<PathBuf, String> {
    let first_frame_duration = session.engine.first_frame_duration();
    let audio_pcm = build_audio(
        &request.project,
        &request.state,
        session.source_duration,
        (session.total_duration - first_frame_duration).max(0.0),
    );
    let file = std::fs::File::create(&request.output)
        .map_err(|error| format!("could not create the file: {error}"))?;
    let writer = BufWriter::new(file);
    let width = session.dimensions.width;
    let height = session.dimensions.height;
    let fps = session.fps;
    let total_frames = session.total_frames;
    let quality = request.state.export_settings.quality_preset.as_str();

    let result = encode_webm_to_writer(
        writer,
        width,
        height,
        fps,
        quality,
        total_frames,
        audio_pcm,
        first_frame_duration,
        |index| {
            let timeline_time = index as f64 / fps.max(1) as f64;
            let frame = compose_pixmap(session, first_frame_duration, timeline_time)?;
            let bytes = frame.data().to_vec();
            crate::video::composition::recycle_scratch_pixmap(frame);
            Ok(bytes)
        },
        progress,
        should_cancel,
    );
    if let Err(error) = result {
        let _ = std::fs::remove_file(&request.output);
        return Err(error);
    }
    progress(1.0);
    Ok(request.output.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_opus::OpusDecoder;
    use rusty_vp9::Vp9Decoder;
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

    fn extract_simple_blocks(webm: &[u8]) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
        let mut video_packets = Vec::new();
        let mut audio_packets = Vec::new();
        let (_, pos) = read_vint(webm, 0, false);
        let (ebml_size, body) = read_vint(webm, pos, true);
        let seg_pos = body + ebml_size as usize;
        let (_, pos) = read_vint(webm, seg_pos, false);
        let (_, mut cursor) = read_vint(webm, pos, true);
        while cursor < webm.len() {
            let (id, next) = read_vint(webm, cursor, false);
            let (size, data_start) = read_vint(webm, next, true);
            let end = data_start + size as usize;
            if id == 0x1F43_B675 {
                let mut inner = data_start;
                while inner < end {
                    let (bid, bnext) = read_vint(webm, inner, false);
                    let (bsize, bdata) = read_vint(webm, bnext, true);
                    let bend = bdata + bsize as usize;
                    if bid == 0xA3 {
                        let (track, tnext) = read_vint(webm, bdata, true);
                        let payload = webm[tnext + 3..bend].to_vec();
                        if track == 1 {
                            video_packets.push(payload);
                        } else if track == 2 {
                            audio_packets.push(payload);
                        }
                    }
                    inner = bend;
                }
            }
            cursor = end;
        }
        (video_packets, audio_packets)
    }

    fn make_solid_frame(width: usize, height: usize, color: [u8; 4]) -> Vec<u8> {
        color.repeat(width * height)
    }

    #[test]
    fn encodes_and_decodes_webm_with_vp9_video_and_offset_opus_audio() {
        let width = 64_u32;
        let height = 36_u32;
        let fps = 10_u32;
        let frame_count = 6_u64;
        let sample_count = AUDIO_SAMPLE_RATE as usize / 2;
        let mut pcm = Vec::with_capacity(sample_count * 2);
        for index in 0..sample_count {
            let phase = (index as f32 * 440.0 * std::f32::consts::TAU) / AUDIO_SAMPLE_RATE as f32;
            let sample = (phase.sin() * 12_000.0) as i16;
            pcm.push(sample);
            pcm.push(sample);
        }

        let colors = [
            [200, 40, 40, 255],
            [40, 200, 40, 255],
            [40, 40, 200, 255],
            [200, 200, 40, 255],
            [200, 40, 200, 255],
            [40, 200, 200, 255],
        ];
        let mut cursor = Cursor::new(Vec::<u8>::new());
        encode_webm_to_writer(
            &mut cursor,
            width,
            height,
            fps,
            "social",
            frame_count,
            Some(pcm),
            0.1,
            |index| {
                Ok(make_solid_frame(
                    width as usize,
                    height as usize,
                    colors[index as usize],
                ))
            },
            &mut |_| {},
            &|| false,
        )
        .unwrap();

        let bytes = cursor.into_inner();
        let (video_packets, audio_packets) = extract_simple_blocks(&bytes);
        assert!(!video_packets.is_empty());
        assert!(!audio_packets.is_empty());

        let mut vp9_decoder = Vp9Decoder::new();
        let mut decoded_frames = Vec::new();
        for packet in &video_packets {
            vp9_decoder.push(packet, None).unwrap();
            while let Ok(frame) = vp9_decoder.next_frame() {
                decoded_frames.push(frame);
            }
        }
        vp9_decoder.flush();
        while let Ok(frame) = vp9_decoder.next_frame() {
            decoded_frames.push(frame);
        }
        assert_eq!(decoded_frames.len(), frame_count as usize);
        for frame in &decoded_frames {
            assert_eq!((frame.width, frame.height), (width, height));
        }

        let mut opus_decoder = OpusDecoder::new(AUDIO_SAMPLE_RATE as i32, 2).unwrap();
        let mut decoded_audio = Vec::new();
        let mut out = vec![0.0_f32; OPUS_FRAME_SAMPLES * 2];
        for packet in &audio_packets {
            let count = opus_decoder
                .decode(packet, OPUS_FRAME_SAMPLES, &mut out)
                .unwrap();
            decoded_audio.extend_from_slice(&out[..count * 2]);
        }
        let leading_peak = decoded_audio[..4_000]
            .iter()
            .fold(0.0_f32, |acc, sample| acc.max(sample.abs()));
        let signal_peak = decoded_audio[12_000..]
            .iter()
            .fold(0.0_f32, |acc, sample| acc.max(sample.abs()));
        assert!(
            leading_peak < 0.05,
            "expected leading silence, got {leading_peak}"
        );
        assert!(
            signal_peak > 0.1,
            "expected audible sine signal, got {signal_peak}"
        );
    }

    #[test]
    fn encodes_and_decodes_video_only_webm() {
        let mut cursor = Cursor::new(Vec::<u8>::new());
        encode_webm_to_writer(
            &mut cursor,
            64,
            36,
            10,
            "web",
            4,
            None,
            0.0,
            |index| {
                let value = (index as u8) * 50 + 30;
                Ok(make_solid_frame(64, 36, [value, 100, 180, 255]))
            },
            &mut |_| {},
            &|| false,
        )
        .unwrap();

        let bytes = cursor.into_inner();
        let (video_packets, audio_packets) = extract_simple_blocks(&bytes);
        assert!(audio_packets.is_empty());

        let mut vp9_decoder = Vp9Decoder::new();
        let mut count = 0_usize;
        for packet in &video_packets {
            vp9_decoder.push(packet, None).unwrap();
            while vp9_decoder.next_frame().is_ok() {
                count += 1;
            }
        }
        vp9_decoder.flush();
        while vp9_decoder.next_frame().is_ok() {
            count += 1;
        }
        assert_eq!(count, 4);
    }
}
