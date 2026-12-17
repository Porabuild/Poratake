#[cfg(windows)]
fn first_audio_sample_time(path: &Path) -> i64 {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    let path = path.to_path_buf();
    std::thread::Builder::new()
        .name("first-frame-audio-timestamp".into())
        .spawn(move || unsafe {
            if let Err(error) = CoInitializeEx(None, COINIT_MULTITHREADED).ok() {
                return Err(error.to_string());
            }
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                CoUninitialize();
                return Err(error.to_string());
            }
            let result = (|| -> Result<i64, String> {
                let wide = HSTRING::from(path.as_os_str());
                let reader = MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None)
                    .map_err(|error| error.to_string())?;
                reader
                    .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                    .map_err(|error| error.to_string())?;
                reader
                    .SetStreamSelection(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, true)
                    .map_err(|error| error.to_string())?;

                let output = MFCreateMediaType().map_err(|error| error.to_string())?;
                output
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                    .map_err(|error| error.to_string())?;
                output
                    .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
                    .map_err(|error| error.to_string())?;
                output
                    .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                    .map_err(|error| error.to_string())?;
                output
                    .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)
                    .map_err(|error| error.to_string())?;
                output
                    .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS)
                    .map_err(|error| error.to_string())?;
                reader
                    .SetCurrentMediaType(
                        MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                        None,
                        &output,
                    )
                    .map_err(|error| error.to_string())?;

                loop {
                    let mut flags = 0u32;
                    let mut timestamp = 0i64;
                    let mut sample = None;
                    reader
                        .ReadSample(
                            MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                            0,
                            None,
                            Some(&mut flags),
                            Some(&mut timestamp),
                            Some(&mut sample),
                        )
                        .map_err(|error| error.to_string())?;
                    if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                        return Err("export has no audio samples".to_string());
                    }
                    if sample.is_some() {
                        return Ok(timestamp);
                    }
                }
            })();
            let _ = MFShutdown();
            CoUninitialize();
            result
        })
        .expect("start audio timestamp reader")
        .join()
        .expect("audio timestamp reader thread")
        .expect("read exported audio sample timestamp")
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires development FFmpeg"]
fn delayed_camera_toggle_survives_edits_and_matches_export() {
    use crate::windows::video_editor::{model, preview};

    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("delayed-camera.poratake");
    std::fs::create_dir(&project).unwrap();
    let mut video = Encoder::create(
        &project::recording_video_path(&project),
        Settings {
            width: 160,
            height: 120,
            frame_rate: 2,
            bitrate: 2_000_000,
            has_audio: false,
        },
    )
    .unwrap();
    for _ in 0..40 {
        video
            .write_frame([180, 50, 10, 255].repeat(160 * 120))
            .unwrap();
    }
    video.finish().unwrap();
    std::fs::write(
        project::camera_video_path(&project),
        include_bytes!("../../ui/parity/fixtures/camera-delayed-toggle.mov"),
    )
    .unwrap();
    std::fs::write(
        project::camera_meta_path(&project),
        serde_json::to_vec(&serde_json::json!({
            "videoFile": "camera.mov",
            "meta": {"visibleRanges": [{"start": 10., "end": 11.5}, {"start": 16., "end": 19.8}]}
        }))
        .unwrap(),
    )
    .unwrap();
    let mut state = VideoEditorState {
        source_duration: Some(20.),
        segments: vec![
            model::Segment {
                original_start: 10.,
                original_end: 12.,
                ..model::Segment::spanning(20.)
            },
            model::Segment {
                id: "faster".into(),
                original_start: 16.,
                speed: Some(2.),
                ..model::Segment::spanning(20.)
            },
        ],
        ..VideoEditorState::default()
    };
    let meta = sidecars::load_camera_meta(&project).unwrap();
    state.camera_segments = sidecars::map_visible_ranges_to_segments(
        meta.visible_ranges.as_deref(),
        &state.segments,
        4.,
    );
    assert_eq!(state.camera_segments.len(), 2);
    state.export_settings.resolution = "original".into();
    state.export_settings.frame_rate = "12".into();
    state.wallpaper.enabled = false;
    state.camera_style.position = "top-left".into();
    state.camera_style.size = "large".into();
    state.camera_style.padding = 0.;
    state.camera_style.border_radius = 0.;
    state.camera_style.shadow = 0.;
    let mut preview = preview::Source::open(&project, state.clone()).unwrap();
    let output = directory.path().join("edited.mp4");
    run(
        Request {
            project,
            output: output.clone(),
            state,
        },
        &mut |_| {},
        &|| false,
    )
    .unwrap();
    let exported = VideoDecoder::open(&output).unwrap();
    for (time, expected_red) in [
        (0.25, Some(37_u8)),
        (1.25, Some(71)),
        (1.75, None),
        (2.25, Some(145)),
        (2.75, Some(219)),
        (3.75, Some(110)),
    ] {
        let expected = to_bgra(&preview.compose(time, None).unwrap());
        let actual = exported.frame_at(time).unwrap();
        let mean = expected
            .iter()
            .zip(actual.bgra.iter())
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum::<u64>() as f64
            / expected.len() as f64;
        assert!(mean < 3., "preview/export channel error {mean} at {time}s");
        let pixel = (20 * 160 + 20) * 4;
        let red = expected[pixel + 2];
        if let Some(value) = expected_red {
            assert!(
                red.abs_diff(value) <= 20,
                "preview red={red}, expected {value} at {time}s"
            );
        } else {
            assert!(red < 30, "camera was visible at {time}s: red={red}");
        }
    }
}

#[test]
fn export_frame_count_uses_the_timeline_boundary_at_microsecond_precision() {
    let trimmed_duration = 14.0 / 60.0 + (298.0 / 60.0 - 284.0 / 60.0);
    assert_eq!(export_frame_count(trimmed_duration, 60), 28);
    assert_eq!(export_frame_count(trimmed_duration + 1.0 / 60.0, 60), 29);
    assert_eq!(export_frame_count(trimmed_duration + 0.000_001, 60), 29);
    assert_eq!(export_frame_count(0.000_000_1, 60), 1);
    assert_eq!(export_frame_count(1.0 / 12.0, 12), 1);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires development FFmpeg"]
fn frame_aligned_trims_export_exactly_the_requested_frames() {
    use crate::windows::video_editor::model::Segment;

    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("trim.poratake");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        project::recording_video_path(&project),
        include_bytes!("../../ui/parity/fixtures/sparse-screen-pause.mov"),
    )
    .unwrap();

    let mut state = VideoEditorState {
        segments: vec![
            Segment {
                original_end: 14.0 / 60.0,
                ..Segment::spanning(31.0)
            },
            Segment {
                id: "second".into(),
                original_start: 284.0 / 60.0,
                original_end: 298.0 / 60.0,
                ..Segment::spanning(31.0)
            },
        ],
        ..VideoEditorState::default()
    };
    state.wallpaper.enabled = false;
    state.export_settings.resolution = "original".into();
    state.export_settings.frame_rate = "60".into();
    let output = directory.path().join("trim.mp4");
    run(
        Request {
            project,
            output: output.clone(),
            state,
        },
        &mut |_| {},
        &|| false,
    )
    .unwrap();

    let decoded = std::process::Command::new(crate::video::ffmpeg_path())
        .args(["-v", "error", "-i"])
        .arg(output)
        .args(["-an", "-f", "framehash", "-"])
        .output()
        .unwrap();
    assert!(decoded.status.success(), "{:?}", decoded.stderr);
    let manifest = String::from_utf8(decoded.stdout).unwrap();
    assert!(manifest.lines().any(|line| line == "#tb 0: 1/60"));
    let timestamps: Vec<u64> = manifest
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.split(',').nth(2).unwrap().trim().parse().unwrap())
        .collect();
    assert_eq!(timestamps, (0..28).collect::<Vec<_>>());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires development FFmpeg"]
fn sparse_screen_pause_matches_preview_after_trim_and_export() {
    use crate::windows::video_editor::{model, preview};

    let cases: [(&str, &[u8], f64, [(f64, f64); 2], &[(f64, u8)]); 2] = [
        (
            "pause",
            include_bytes!("../../ui/parity/fixtures/sparse-screen-pause.mov"),
            31.,
            [(28., 29.), (30., 31.)],
            &[(0.25, 34), (0.75, 34), (1.25, 119), (1.75, 119)],
        ),
        (
            "busy",
            include_bytes!("../../ui/parity/fixtures/busy-screen-change.mov"),
            25.,
            [(9., 11.), (24., 25.)],
            &[(0.5, 34), (1.25, 119), (1.75, 119), (2.5, 119)],
        ),
    ];
    for (name, fixture, source_duration, spans, samples) in cases {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join(format!("{name}.poratake"));
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project::recording_video_path(&project), fixture).unwrap();
        let mut state = VideoEditorState {
            source_duration: Some(source_duration),
            segments: vec![
                model::Segment {
                    original_start: spans[0].0,
                    original_end: spans[0].1,
                    ..model::Segment::spanning(source_duration)
                },
                model::Segment {
                    id: "second".into(),
                    original_start: spans[1].0,
                    original_end: spans[1].1,
                    ..model::Segment::spanning(source_duration)
                },
            ],
            ..VideoEditorState::default()
        };
        state.export_settings.resolution = "original".into();
        state.export_settings.frame_rate = "12".into();
        state.wallpaper.enabled = false;
        let mut preview = preview::Source::open(&project, state.clone()).unwrap();
        let output = directory.path().join("edited.mp4");
        run(
            Request {
                project,
                output: output.clone(),
                state,
            },
            &mut |_| {},
            &|| false,
        )
        .unwrap();
        let exported = VideoDecoder::open(&output).unwrap();
        for &(time, value) in samples {
            let expected = to_bgra(&preview.compose(time, None).unwrap());
            let actual = exported.frame_at(time).unwrap();
            let mean = expected
                .iter()
                .zip(actual.bgra.iter())
                .map(|(a, b)| u64::from(a.abs_diff(*b)))
                .sum::<u64>() as f64
                / expected.len() as f64;
            assert!(mean < 3., "preview/export channel error {mean} at {time}s");
            let pixel = (32 * 64 + 32) * 4 + 2;
            assert!(
                expected[pixel].abs_diff(value) <= 5,
                "preview pixel {} at {time}s",
                expected[pixel]
            );
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires development FFmpeg"]
fn static_screen_microphone_toggle_matches_preview_after_trim() {
    use crate::video::audio_tracks::VolumeSource;
    use crate::video::preview_audio::{self, RebuildInputs};
    use crate::windows::video_editor::model;
    use std::collections::HashMap;

    let cases: [(&str, &[u8], f64); 2] = [
        (
            "static",
            include_bytes!("../../ui/parity/fixtures/mic-static-clock.m4a"),
            19.5,
        ),
        (
            "delayed",
            include_bytes!("../../ui/parity/fixtures/mic-delayed-clock.m4a"),
            20.5,
        ),
    ];
    for (name, microphone, start) in cases {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join(format!("{name}-microphone.poratake"));
        std::fs::create_dir(&project).unwrap();
        std::fs::write(
            project::recording_video_path(&project),
            include_bytes!("../../ui/parity/fixtures/busy-screen-change.mov"),
        )
        .unwrap();
        std::fs::write(project::mic_audio_path(&project), microphone).unwrap();
        let mut state = VideoEditorState {
            source_duration: Some(25.),
            segments: vec![model::Segment {
                original_start: start,
                original_end: start + 1.25,
                ..model::Segment::spanning(25.)
            }],
            ..VideoEditorState::default()
        };
        state.wallpaper.enabled = false;
        state.export_settings.resolution = "original".into();
        state.export_settings.frame_rate = "12".into();
        let built = preview_audio::build_stems(RebuildInputs::capture(
            &project,
            &state,
            &HashMap::new(),
            true,
        ));
        assert!(built
            .stems
            .iter()
            .any(|stem| stem.volume == VolumeSource::MicAudio));
        let tracks: Vec<audio::Track> = built
            .stems
            .iter()
            .map(|stem| audio::Track {
                samples: stem.samples.iter().collect(),
                volume: stem.volume.resolve(&state),
            })
            .collect();
        let preview = audio::mix(&tracks, (1.25 * f64::from(AUDIO_SAMPLE_RATE)) as usize * 2);
        let output = directory.path().join("static-microphone.mp4");
        run(
            Request {
                project,
                output: output.clone(),
                state,
            },
            &mut |_| {},
            &|| false,
        )
        .unwrap();
        let exported = audio::decode(&output).expect("exported microphone");
        for (time, audible) in [(0.2, false), (0.6, true), (0.9, true)] {
            let start = (time * f64::from(AUDIO_SAMPLE_RATE)) as usize * 2;
            let end = start + AUDIO_SAMPLE_RATE as usize / 50 * 2;
            let mut levels = Vec::new();
            for samples in [&preview, &exported] {
                let mean = samples[start..end]
                    .iter()
                    .map(|sample| f64::from(sample.unsigned_abs()))
                    .sum::<f64>()
                    / (end - start) as f64;
                assert!(
                    if audible { mean > 8000. } else { mean < 1000. },
                    "audio level {mean} at {time}s"
                );
                levels.push(mean);
            }
            assert!(
                (levels[0] - levels[1]).abs() < 1500.,
                "preview/export levels differ at {time}s: {levels:?}"
            );
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", ignore = "requires development FFmpeg")]
#[test]
fn audio_preview_and_export_follow_volume_changes_across_a_cut() {
    use crate::video::audio_tracks::VolumeSource;
    use crate::video::preview_audio::{self, RebuildInputs, StemSignature};
    use crate::windows::video_editor::model;
    use std::collections::HashMap;

    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("Audio workflow.poratake");
    std::fs::create_dir(&project).unwrap();
    let mut encoder = Encoder::create(
        &project::recording_video_path(&project),
        Settings {
            width: 320,
            height: 180,
            frame_rate: 12,
            bitrate: 1_000_000,
            has_audio: true,
        },
    )
    .unwrap();
    let samples: Vec<i16> = (0..AUDIO_SAMPLE_RATE * 2)
        .flat_map(|frame| {
            let frequency = if frame < AUDIO_SAMPLE_RATE {
                440.
            } else {
                880.
            };
            let phase =
                frame as f64 * frequency * std::f64::consts::TAU / f64::from(AUDIO_SAMPLE_RATE);
            let mut value = phase.sin() * 5000.;
            for start in [AUDIO_SAMPLE_RATE * 48 / 100, AUDIO_SAMPLE_RATE * 160 / 100] {
                if (start..start + AUDIO_SAMPLE_RATE / 100).contains(&frame) {
                    let phase = f64::from(frame - start) * 3000. * std::f64::consts::TAU
                        / f64::from(AUDIO_SAMPLE_RATE);
                    value += phase.sin() * 12_000.;
                }
            }
            let sample = value as i16;
            [sample, sample]
        })
        .collect();
    encoder.write_audio(audio::to_bytes(&samples), 0).unwrap();
    for _ in 0..24 {
        encoder
            .write_frame([32, 64, 128, 255].repeat(320 * 180))
            .unwrap();
    }
    encoder.finish().unwrap();
    std::fs::write(
        project::keys_path(&project),
        serde_json::to_vec(&serde_json::json!({
            "events": [
                {"timestamp": 0.3, "key": "a", "type": "down"},
                {"timestamp": 1.0, "key": "b", "type": "down"},
                {"timestamp": 1.4, "key": "c", "type": "down"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let mut state = VideoEditorState {
        source_duration: Some(2.),
        segments: vec![
            model::Segment {
                original_end: 0.75,
                speed: Some(1.5),
                ..model::Segment::spanning(2.)
            },
            model::Segment {
                id: "after-cut".into(),
                original_start: 1.25,
                speed: Some(0.5),
                ..model::Segment::spanning(2.)
            },
        ],
        ..VideoEditorState::default()
    };
    state.wallpaper.enabled = false;
    state.export_settings.resolution = "original".into();
    state.export_settings.frame_rate = "12".into();
    state.audio_style.system_audio_volume = 0.35;
    state.audio_style.keyboard_sound_enabled = true;
    state.audio_style.keyboard_sound_volume = 0.;
    let built = preview_audio::build_stems(RebuildInputs::capture(
        &project,
        &state,
        &HashMap::new(),
        true,
    ));
    let keyboard = built
        .stems
        .iter()
        .find(|stem| stem.volume == VolumeSource::Keyboard)
        .expect("keyboard clicks must be ready while muted");
    let keyboard_samples = keyboard.samples.iter().collect::<Vec<_>>();
    for start in [0.2, 0.8] {
        let start = (start * f64::from(AUDIO_SAMPLE_RATE)) as usize * 2;
        let end = start + AUDIO_SAMPLE_RATE as usize / 10 * 2;
        assert!(keyboard_samples[start..end]
            .iter()
            .any(|sample| *sample != 0));
    }
    assert!(built
        .stems
        .iter()
        .any(|stem| stem.volume == VolumeSource::SystemAudio));

    state.audio_style.keyboard_sound_volume = 0.6;
    assert_eq!(built.signature, StemSignature::capture(&state));
    model::save_state(&project, &state);
    assert_eq!(model::load_state(&project), state);
    let tracks: Vec<audio::Track> = built
        .stems
        .iter()
        .map(|stem| audio::Track {
            samples: stem.samples.iter().collect(),
            volume: stem.volume.resolve(&state),
        })
        .collect();
    let preview = audio::mix(&tracks, AUDIO_SAMPLE_RATE as usize * 2);
    let other_tracks: Vec<audio::Track> = built
        .stems
        .iter()
        .filter(|stem| stem.volume != VolumeSource::Keyboard)
        .map(|stem| audio::Track {
            samples: stem.samples.iter().collect(),
            volume: stem.volume.resolve(&state),
        })
        .collect();
    let without_keyboard = audio::mix(&other_tracks, AUDIO_SAMPLE_RATE as usize * 2);
    assert_eq!(build_audio(&project, &state, 2., 2.).unwrap(), preview);

    let output = directory.path().join("audio-edited.mp4");
    run(
        Request {
            project,
            output: output.clone(),
            state,
        },
        &mut |_| {},
        &|| false,
    )
    .unwrap();
    let exported = audio::decode(&output).expect("exported audio");
    let duration = exported.len() as f64 / f64::from(AUDIO_SAMPLE_RATE * AUDIO_CHANNELS);
    assert!(
        (duration - 2.).abs() < 0.05,
        "exported audio duration {duration}s"
    );
    for (time, frequency) in [
        (0.05, 440.),
        (0.35, 440.),
        (0.6, 880.),
        (1.4, 880.),
        (1.85, 880.),
    ] {
        let start = (time * f64::from(AUDIO_SAMPLE_RATE)) as usize * 2;
        let end = start + AUDIO_SAMPLE_RATE as usize / 10 * 2;
        for (name, samples) in [("preview", &preview), ("export", &exported)] {
            let strength = audio::tone_strength(&samples[start..end], frequency);
            assert!(
                strength > 0.5,
                "{name} has the wrong {frequency} Hz tone at {time}s: {strength}"
            );
        }
    }
    for time in [0.32, 1.2] {
        let center = (time * f64::from(AUDIO_SAMPLE_RATE)) as usize;
        let radius = AUDIO_SAMPLE_RATE as usize / 25;
        let length = AUDIO_SAMPLE_RATE as usize / 100;
        let step = AUDIO_SAMPLE_RATE as usize / 200;
        for (name, samples) in [("preview", &preview), ("export", &exported)] {
            let present = (center - radius..center + radius - length)
                .step_by(step)
                .any(|start| {
                    let samples = &samples[start * 2..(start + length) * 2];
                    audio::tone_strength(samples, 3000.) > 0.5
                        && samples.iter().any(|sample| sample.unsigned_abs() > 2500)
                });
            assert!(present, "{name} lost the short sound near {time}s");
        }
    }
    let count = exported.len().min(preview.len());
    assert!(count >= AUDIO_SAMPLE_RATE as usize * 3);
    let error: f64 = exported[..count]
        .iter()
        .zip(&preview[..count])
        .map(|(actual, expected)| f64::from((*actual as i32 - *expected as i32).abs()))
        .sum::<f64>()
        / count as f64;
    assert!(error < 500., "preview/export audio error {error}");
    for time in [0.2, 0.8] {
        let start = (time * f64::from(AUDIO_SAMPLE_RATE)) as usize * 2;
        let end = start + AUDIO_SAMPLE_RATE as usize / 10 * 2;
        let difference: f64 = preview[start..end]
            .iter()
            .zip(&without_keyboard[start..end])
            .map(|(actual, baseline)| f64::from((*actual as i32 - *baseline as i32).abs()))
            .sum::<f64>()
            / (end - start) as f64;
        let error: f64 = exported[start..end]
            .iter()
            .zip(&preview[start..end])
            .map(|(actual, expected)| f64::from((*actual as i32 - *expected as i32).abs()))
            .sum::<f64>()
            / (end - start) as f64;
        #[cfg(windows)]
        assert!(difference > 100., "keyboard click missing at {time}s");
        #[cfg(target_os = "macos")]
        assert!(difference > 0., "keyboard click missing at {time}s");
        assert!(
            error < difference / 2.,
            "keyboard click export error {error} at {time}s"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires development FFmpeg"]
fn macos_audio_sidecars_mix_and_mute_in_preview_and_export() {
    use crate::video::audio_tracks::VolumeSource;
    use crate::video::preview_audio::{self, RebuildInputs};
    use crate::windows::video_editor::model;
    use std::collections::HashMap;

    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("Audio sidecars.poratake");
    std::fs::create_dir(&project).unwrap();
    let recording = project::recording_video_path(&project);
    std::fs::write(
        &recording,
        include_bytes!("../../ui/parity/fixtures/capture.mov"),
    )
    .unwrap();
    let duration = VideoDecoder::open(&recording).unwrap().info().duration;
    assert!(duration >= 1.8);
    for (path, first_frequency, second_frequency) in [
        (project::system_audio_path(&project), 440, 660),
        (project::mic_audio_path(&project), 880, 1100),
    ] {
        let output = std::process::Command::new(crate::video::ffmpeg_path())
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg(format!(
                "aevalsrc=exprs='0.125*sin(2*PI*if(lt(t,0.8),{first_frequency},{second_frequency})*t)':sample_rate=48000:duration=2"
            ))
            .args(["-ac", "2", "-c:a", "aac_at", "-y"])
            .arg(path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let mut state = VideoEditorState {
        source_duration: Some(duration),
        segments: vec![
            model::Segment {
                original_end: 0.6,
                ..model::Segment::spanning(duration)
            },
            model::Segment {
                id: "after-cut".into(),
                original_start: 1.0,
                original_end: 1.6,
                ..model::Segment::spanning(duration)
            },
        ],
        ..VideoEditorState::default()
    };
    state.wallpaper.enabled = false;
    state.export_settings.resolution = "original".into();
    state.export_settings.frame_rate = "10".into();
    state.export_settings.open_in_finder = false;

    for (system_enabled, microphone_enabled) in [(true, true), (true, false), (false, true)] {
        state.audio_style.system_audio_enabled = system_enabled;
        state.audio_style.mic_audio_enabled = microphone_enabled;
        let built = preview_audio::build_stems(RebuildInputs::capture(
            &project,
            &state,
            &HashMap::new(),
            true,
        ));
        assert_eq!(
            built
                .stems
                .iter()
                .any(|stem| stem.volume == VolumeSource::SystemAudio),
            system_enabled
        );
        assert_eq!(
            built
                .stems
                .iter()
                .any(|stem| stem.volume == VolumeSource::MicAudio),
            microphone_enabled
        );
        let tracks: Vec<audio::Track> = built
            .stems
            .iter()
            .map(|stem| audio::Track {
                samples: stem.samples.iter().collect(),
                volume: stem.volume.resolve(&state),
            })
            .collect();
        let preview = audio::mix(&tracks, (1.2 * f64::from(AUDIO_SAMPLE_RATE)) as usize);
        assert_eq!(
            build_audio(&project, &state, 1.2, 1.2),
            Some(preview.clone())
        );
        let output = directory.path().join(format!(
            "system-{system_enabled}-mic-{microphone_enabled}.mp4"
        ));
        run(
            Request {
                project: project.clone(),
                output: output.clone(),
                state: state.clone(),
            },
            &mut |_| {},
            &|| false,
        )
        .unwrap();
        let exported = audio::decode(&output).expect("decode exported audio");
        for (time, system_frequency, mic_frequency) in [(0.2, 440., 880.), (0.8, 660., 1100.)] {
            let start = (time * f64::from(AUDIO_SAMPLE_RATE)) as usize * 2;
            let end = start + AUDIO_SAMPLE_RATE as usize / 10 * 2;
            for (name, samples) in [("preview", &preview), ("export", &exported)] {
                let system = audio::tone_strength(&samples[start..end], system_frequency);
                let mic = audio::tone_strength(&samples[start..end], mic_frequency);
                if system_enabled {
                    assert!(system > 0.5, "{name} system tone at {time}: {system}");
                } else {
                    assert!(system < 0.1, "{name} muted system at {time}: {system}");
                }
                if microphone_enabled {
                    assert!(mic > 0.5, "{name} mic tone at {time}: {mic}");
                } else {
                    assert!(mic < 0.1, "{name} muted mic at {time}: {mic}");
                }
            }
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", ignore = "requires development FFmpeg")]
#[test]
fn first_frame_intro_matches_preview_and_delays_exported_audio() {
    use crate::video::audio_tracks::VolumeSource;
    use crate::video::preview_audio::{self, RebuildInputs};
    use crate::windows::video_editor::{model, preview};
    use std::collections::HashMap;

    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("First frame workflow.poratake");
    std::fs::create_dir(&project).unwrap();
    let mut encoder = Encoder::create(
        &project::recording_video_path(&project),
        Settings {
            width: 320,
            height: 180,
            frame_rate: 12,
            bitrate: 1_000_000,
            has_audio: true,
        },
    )
    .unwrap();
    let samples: Vec<i16> = (0..AUDIO_SAMPLE_RATE * 2)
        .flat_map(|frame| {
            let phase = frame as f64 * 440. * std::f64::consts::TAU / f64::from(AUDIO_SAMPLE_RATE);
            let sample = (phase.sin() * 5000.) as i16;
            [sample, sample]
        })
        .collect();
    encoder.write_audio(audio::to_bytes(&samples), 0).unwrap();
    for index in 0..24 {
        let color = if index < 2 {
            [32, 64, 192, 255]
        } else if index < 12 {
            [32, 192, 64, 255]
        } else {
            [192, 64, 32, 255]
        };
        encoder.write_frame(color.repeat(320 * 180)).unwrap();
    }
    encoder.finish().unwrap();

    let first_frame_path = project.join("intro.png");
    image::RgbaImage::from_pixel(320, 180, image::Rgba([240, 32, 48, 255]))
        .save(&first_frame_path)
        .unwrap();
    let mut state = VideoEditorState {
        source_duration: Some(2.),
        segments: vec![model::Segment::spanning(2.)],
        ..VideoEditorState::default()
    };
    state.export_settings.resolution = "original".into();
    state.export_settings.frame_rate = "12".into();
    state.wallpaper.enabled = false;
    state.audio_style.system_audio_volume = 1.0;
    state.audio_style.mic_audio_enabled = false;
    state.first_frame.enabled = true;
    state.first_frame.image_data = Some(first_frame_path.to_string_lossy().into_owned());
    state.first_frame.fit = "stretch".into();
    model::save_state(&project, &state);
    assert_eq!(model::load_state(&project), state);

    let frame_duration = 1.0 / f64::from(crate::video::export::frame_rate(&state));
    let mut preview = preview::Source::open(&project, model::load_state(&project)).unwrap();
    let preview_stems = preview_audio::build_stems(RebuildInputs::capture(
        &project,
        &state,
        &HashMap::new(),
        true,
    ));
    let system_stem = preview_stems
        .stems
        .iter()
        .find(|stem| stem.volume == VolumeSource::SystemAudio)
        .expect("embedded source audio is available in preview");
    let tone_window = AUDIO_SAMPLE_RATE as usize / 5 * 2;
    let preview_samples = system_stem
        .samples
        .iter()
        .take(tone_window)
        .collect::<Vec<_>>();
    assert_eq!(preview_samples.len(), tone_window);
    assert!(audio::tone_strength(&preview_samples, 440.) > 0.5);

    let output = directory.path().join("first-frame-edited.mp4");
    run(
        Request {
            project,
            output: output.clone(),
            state,
        },
        &mut |_| {},
        &|| false,
    )
    .unwrap();

    let exported = VideoDecoder::open(&output).unwrap();
    assert!((exported.info().duration - (2.0 + frame_duration)).abs() < frame_duration / 2.0);
    for (time, expected_color) in [
        (0.0, [48_u8, 32, 240]),
        (frame_duration, [32, 64, 192]),
        (frame_duration + 2.0 / 12.0, [32, 192, 64]),
        (frame_duration + 1.0, [192, 64, 32]),
    ] {
        let preview_frame = preview.compose(time, None).unwrap();
        let expected = to_bgra(&preview_frame);
        let actual = exported.frame_at(time).unwrap();
        let error: u64 = expected
            .iter()
            .zip(actual.bgra.iter())
            .map(|(expected, actual)| u64::from(expected.abs_diff(*actual)))
            .sum();
        let mean = error as f64 / expected.len() as f64;
        assert!(mean < 4.0, "preview/export error {mean} at {time}s");
        let pixel = (90 * exported.info().width as usize + 160) * 4;
        for (channel, color) in expected_color.into_iter().enumerate() {
            assert!(
                expected[pixel + channel].abs_diff(color) <= 3,
                "preview color differs at {time}s: {:?}",
                &expected[pixel..pixel + 3]
            );
            assert!(
                actual.bgra[pixel + channel].abs_diff(color) <= 8,
                "decoded export color differs at {time}s: {:?}",
                &actual.bgra[pixel..pixel + 3]
            );
        }
    }

    #[cfg(windows)]
    {
        let first_audio_time = first_audio_sample_time(&output) as f64 / 10_000_000.0;
        let aac_packet_duration = 1024.0 / f64::from(AUDIO_SAMPLE_RATE);
        assert!(
            (first_audio_time - frame_duration).abs() <= aac_packet_duration,
            "decoded audio starts at {first_audio_time}s, expected first-frame offset {frame_duration}s"
        );
    }
    let exported_audio = audio::decode(&output).expect("decoded exported audio");
    #[cfg(windows)]
    assert!(audio::tone_strength(&exported_audio[..tone_window], 440.) > 0.5);
    #[cfg(target_os = "macos")]
    {
        let quiet_end = (frame_duration * 0.5 * f64::from(AUDIO_SAMPLE_RATE)) as usize * 2;
        let tone_start = ((frame_duration + 0.1) * f64::from(AUDIO_SAMPLE_RATE)) as usize * 2;
        let quiet: f64 = exported_audio[..quiet_end]
            .iter()
            .map(|sample| f64::from(sample.unsigned_abs()))
            .sum::<f64>()
            / quiet_end as f64;
        let tone = &exported_audio[tone_start..tone_start + tone_window];
        let active: f64 = tone
            .iter()
            .map(|sample| f64::from(sample.unsigned_abs()))
            .sum::<f64>()
            / tone.len() as f64;
        assert!(
            quiet < active / 20.,
            "intro is not silent: {quiet} versus {active}"
        );
        assert!(
            audio::tone_strength(tone, 440.) > 0.5,
            "exported audio is corrupted after intro"
        );
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires the hosted audio-only M4A fixture"]
fn system_audio_sidecar_tones_match_preview_and_export() {
    use crate::video::audio_tracks::{self, VolumeSource};
    use crate::video::preview_audio::{self, RebuildInputs};
    use crate::windows::video_editor::model;
    use std::collections::HashMap;

    assert_eq!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    let fixture = std::env::var_os("PORATAKE_SYSTEM_AUDIO_FIXTURE")
        .map(PathBuf::from)
        .expect("hosted audio-only M4A fixture path");
    let result_path = std::env::var_os("PORATAKE_SYSTEM_AUDIO_PROOF")
        .map(PathBuf::from)
        .expect("hosted system-audio proof path");
    assert!(fixture.is_file(), "audio-only M4A fixture is missing");
    assert!(result_path.parent().is_some_and(Path::is_dir));
    let runner_temp = std::fs::canonicalize(
        std::env::var_os("RUNNER_TEMP")
            .map(PathBuf::from)
            .expect("hosted runner temporary directory"),
    )
    .expect("resolve runner temp");
    let fixture_path = std::fs::canonicalize(&fixture).expect("resolve M4A fixture");
    let proof_parent =
        std::fs::canonicalize(result_path.parent().unwrap()).expect("resolve proof parent");
    assert!(fixture_path.starts_with(&runner_temp));
    assert!(proof_parent.starts_with(&runner_temp));

    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("System Audio Sidecar.poratake");
    std::fs::create_dir(&project).unwrap();
    let recording = project::recording_video_path(&project);
    std::fs::write(
        &recording,
        include_bytes!("../../ui/parity/fixtures/capture.mov"),
    )
    .unwrap();
    let source_info = VideoDecoder::open(&recording)
        .expect("open video fixture")
        .info();
    assert!(source_info.duration >= 1.8);

    let system_path = project::system_audio_path(&project);
    std::fs::copy(&fixture, &system_path).expect("copy system-audio M4A sidecar");
    let sources = audio_tracks::Sources::resolve(&project);
    assert!(!sources.system_is_embedded);
    assert_eq!(sources.system.as_deref(), Some(system_path.as_path()));

    let state = VideoEditorState {
        source_duration: Some(source_info.duration),
        segments: vec![model::Segment::spanning(source_info.duration)],
        ..VideoEditorState::default()
    };
    let built = preview_audio::build_stems(RebuildInputs::capture(
        &project,
        &state,
        &HashMap::new(),
        true,
    ));
    assert_eq!(built.stems.len(), 1);
    assert_eq!(built.stems[0].volume, VolumeSource::SystemAudio);
    let preview = built.stems[0].samples.iter().collect::<Vec<_>>();
    assert_eq!(
        build_audio(&project, &state, source_info.duration, source_info.duration),
        Some(preview.clone())
    );

    let output = directory.path().join("system-audio-export.mp4");
    run(
        Request {
            project: project.clone(),
            output: output.clone(),
            state,
        },
        &mut |_| {},
        &|| false,
    )
    .expect("export the project with its system-audio sidecar");
    let exported = audio::decode(&output).expect("decode exported AAC audio");
    let sidecar = audio::decode(&system_path).expect("decode the AAC system-audio sidecar");
    let strength = |samples: &[i16], time: f64, frequency: f64| {
        let start = (time * f64::from(AUDIO_SAMPLE_RATE)) as usize * 2;
        let end = start + AUDIO_SAMPLE_RATE as usize / 10 * 2;
        audio::tone_strength(&samples[start..end], frequency)
    };
    let tones = [
        ("440Hz-0.3s", 0.3, 440.0, 880.0),
        ("440Hz-0.5s", 0.5, 440.0, 880.0),
        ("880Hz-1.1s", 1.1, 880.0, 440.0),
        ("880Hz-1.3s", 1.3, 880.0, 440.0),
    ];
    let mut strengths = serde_json::Map::new();
    for (name, time, frequency, rejected_frequency) in tones {
        let sidecar_strength = strength(&sidecar, time, frequency);
        let preview_strength = strength(&preview, time, frequency);
        let export_strength = strength(&exported, time, frequency);
        let sidecar_rejected = strength(&sidecar, time, rejected_frequency);
        let preview_rejected = strength(&preview, time, rejected_frequency);
        let export_rejected = strength(&exported, time, rejected_frequency);
        assert!(
            sidecar_strength > 0.6,
            "sidecar lacks {name}: {sidecar_strength}"
        );
        assert!(
            preview_strength > 0.6,
            "preview lacks {name}: {preview_strength}"
        );
        assert!(
            export_strength > 0.5,
            "export lacks {name}: {export_strength}"
        );
        assert!(
            sidecar_rejected < 0.35,
            "sidecar has the wrong pitch at {name}: {sidecar_rejected}"
        );
        assert!(
            preview_rejected < 0.35,
            "preview has the wrong pitch at {name}: {preview_rejected}"
        );
        assert!(
            export_rejected < 0.35,
            "export has the wrong pitch at {name}: {export_rejected}"
        );
        strengths.insert(
            name.into(),
            serde_json::json!({
                "sidecar": sidecar_strength,
                "preview": preview_strength,
                "export": export_strength,
                "sidecarRejectedPitch": sidecar_rejected,
                "previewRejectedPitch": preview_rejected,
                "exportRejectedPitch": export_rejected,
            }),
        );
    }
    let audio_duration =
        |samples: &[i16]| samples.len() as f64 / f64::from(AUDIO_SAMPLE_RATE * AUDIO_CHANNELS);
    let sidecar_duration = audio_duration(&sidecar);
    let preview_duration = audio_duration(&preview);
    let export_duration = audio_duration(&exported);
    for (name, duration) in [
        ("sidecar", sidecar_duration),
        ("preview", preview_duration),
        ("export", export_duration),
    ] {
        assert!(
            (duration - 2.0).abs() < 0.08,
            "{name} audio duration {duration}s differs from the 2s fixture"
        );
    }
    let count = preview.len().min(exported.len());
    let mean_error = preview[..count]
        .iter()
        .zip(&exported[..count])
        .map(|(actual, expected)| f64::from((*actual as i32 - *expected as i32).abs()))
        .sum::<f64>()
        / count as f64;
    assert!(
        mean_error < 500.0,
        "system-audio preview/export error {mean_error}"
    );
    std::fs::write(
        result_path,
        serde_json::to_vec(&serde_json::json!({
            "sidecarSelected": !sources.system_is_embedded,
            "durationSeconds": {
                "sidecar": sidecar_duration,
                "preview": preview_duration,
                "export": export_duration,
            },
            "previewExportMeanError": mean_error,
            "toneStrengths": strengths,
        }))
        .expect("serialize system-audio proof"),
    )
    .expect("write system-audio proof");
}

#[cfg(windows)]
#[test]
fn cursor_keyboard_and_subtitles_match_export_across_timeline_edits() {
    use crate::windows::video_editor::{model, preview};

    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("Overlay workflow.poratake");
    std::fs::create_dir(&project).unwrap();
    let mut encoder = Encoder::create(
        &project::recording_video_path(&project),
        Settings {
            width: 960,
            height: 720,
            frame_rate: 12,
            bitrate: 12_000_000,
            has_audio: false,
        },
    )
    .unwrap();
    for index in 0..24 {
        let color = if index < 12 {
            [176, 96, 32, 255]
        } else {
            [48, 80, 192, 255]
        };
        encoder.write_frame(color.repeat(960 * 720)).unwrap();
    }
    encoder.finish().unwrap();
    for (path, data) in [
        (
            project::cursor_path(&project),
            serde_json::json!({
                "recordingArea": {"width": 960, "height": 720},
                "events": [
                    {"timestamp": 0., "x": 0.2, "y": 0.1, "type": "move"},
                    {"timestamp": 1.25, "x": 0.7, "y": 0.1, "type": "move"}
                ]
            }),
        ),
        (
            project::keys_path(&project),
            serde_json::json!({
                "events": [
                    {"timestamp": 0.25, "key": "c", "modifiers": ["control"], "type": "down"},
                    {"timestamp": 1.3, "key": "v", "modifiers": ["control"], "type": "down"}
                ],
                "meta": {"platform": "windows"}
            }),
        ),
        (
            project::subtitle_path(&project),
            serde_json::json!({
                "segments": [
                    {"start": 0.2, "end": 0.6, "text": "A"},
                    {"start": 1.3, "end": 1.6, "text": "B"}
                ]
            }),
        ),
    ] {
        std::fs::write(path, serde_json::to_vec(&data).unwrap()).unwrap();
    }
    let mut state = VideoEditorState {
        source_duration: Some(2.),
        segments: vec![
            model::Segment {
                original_end: 0.75,
                speed: Some(1.5),
                ..model::Segment::spanning(2.)
            },
            model::Segment {
                id: "after-cut".into(),
                original_start: 1.25,
                speed: Some(0.5),
                ..model::Segment::spanning(2.)
            },
        ],
        ..VideoEditorState::default()
    };
    state.wallpaper.enabled = false;
    state.export_settings.resolution = "original".into();
    state.export_settings.frame_rate = "12".into();
    state.cursor_style.smoothing = 0.;
    state.cursor_style.motion_blur = false;
    state.keyboard_style.visible = true;
    state.keyboard_style.display_duration = 0.3;
    let segments = crate::video::composition::segments::to_video_segments(&state.segments);
    let keys = sidecars::load_keyboard(&project).unwrap();
    let subtitles = sidecars::load_subtitle(&project).unwrap();
    for (time, key, caption) in [
        (0.25, Some("Ctrl+C"), Some("A")),
        (0.75, Some("Ctrl+V"), Some("B")),
        (1.25, None, None),
    ] {
        let active = crate::video::composition::keyboard::active_keys(
            &keys,
            &segments,
            time,
            &state.keyboard_style,
        );
        assert_eq!(active.first().map(|value| value.display_text.as_str()), key);
        assert_eq!(active.len(), usize::from(key.is_some()));
        let active =
            crate::video::composition::subtitle::active_subtitle(&subtitles, &segments, time);
        assert_eq!(
            active
                .as_ref()
                .and_then(|value| value.words.first())
                .map(String::as_str),
            caption
        );
    }
    model::save_state(&project, &state);
    assert_eq!(model::load_state(&project), state);

    let mut plain_state = state.clone();
    plain_state.cursor_style.enabled = false;
    plain_state.keyboard_style.visible = false;
    plain_state.subtitle_style.visible = false;
    let mut cursor_state = plain_state.clone();
    cursor_state.cursor_style.enabled = true;
    let mut keyboard_state = plain_state.clone();
    keyboard_state.keyboard_style.visible = true;
    let mut subtitle_state = plain_state.clone();
    subtitle_state.subtitle_style.visible = true;
    let mut plain = preview::Source::open(&project, plain_state).unwrap();
    let mut cursor = preview::Source::open(&project, cursor_state).unwrap();
    let mut keyboard = preview::Source::open(&project, keyboard_state).unwrap();
    let mut subtitle = preview::Source::open(&project, subtitle_state).unwrap();
    let mut combined = preview::Source::open(&project, model::load_state(&project)).unwrap();
    let mut without_cursor = state.clone();
    without_cursor.cursor_style.enabled = false;
    let mut without_keyboard = state.clone();
    without_keyboard.keyboard_style.visible = false;
    let mut without_subtitle = state.clone();
    without_subtitle.subtitle_style.visible = false;
    let mut without_cursor = preview::Source::open(&project, without_cursor).unwrap();
    let mut without_keyboard = preview::Source::open(&project, without_keyboard).unwrap();
    let mut without_subtitle = preview::Source::open(&project, without_subtitle).unwrap();

    let output = directory.path().join("overlay-edited.mp4");
    run(
        Request {
            project,
            output: output.clone(),
            state,
        },
        &mut |_| {},
        &|| false,
    )
    .unwrap();
    let exported = VideoDecoder::open(&output).unwrap();
    assert!((exported.info().duration - 2.).abs() <= 1. / 12.);
    for (time, overlays_visible, source_color) in [
        (0.25, true, [176_u8, 96, 32]),
        (0.75, true, [48, 80, 192]),
        (1.25, false, [48, 80, 192]),
    ] {
        let baseline = plain.compose(time, None).unwrap();
        for (name, source, visible) in [
            ("cursor", &mut cursor, true),
            ("keyboard", &mut keyboard, overlays_visible),
            ("subtitle", &mut subtitle, overlays_visible),
        ] {
            let frame = source.compose(time, None).unwrap();
            let changed = frame
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .zip(baseline.data().as_chunks::<4>().0)
                .filter(|(actual, baseline)| actual != baseline)
                .count();
            if visible {
                assert!(changed > 30, "{name} must be visible at {time}s");
            } else {
                assert_eq!(changed, 0, "{name} must be hidden at {time}s");
            }
        }
        let expected = to_bgra(&combined.compose(time, None).unwrap());
        let actual = exported.frame_at(time).unwrap();
        assert_eq!(actual.bgra.len(), expected.len());
        let error: u64 = actual
            .bgra
            .iter()
            .zip(&expected)
            .map(|(actual, expected)| u64::from(actual.abs_diff(*expected)))
            .sum();
        let mean = error as f64 / expected.len() as f64;
        assert!(mean < 3., "preview/export channel error {mean} at {time}s");
        for (name, source, visible) in [
            ("cursor", &mut without_cursor, true),
            ("keyboard", &mut without_keyboard, overlays_visible),
            ("subtitle", &mut without_subtitle, overlays_visible),
        ] {
            if !visible {
                continue;
            }
            let without = to_bgra(&source.compose(time, None).unwrap());
            let (error, count) = expected
                .as_chunks::<4>()
                .0
                .iter()
                .zip(without.as_chunks::<4>().0)
                .zip(actual.bgra.as_chunks::<4>().0)
                .filter(|((expected, without), _)| expected != without)
                .fold((0_u64, 0_u64), |(error, count), ((expected, _), actual)| {
                    let delta: u64 = expected[..3]
                        .iter()
                        .zip(&actual[..3])
                        .map(|(expected, actual)| u64::from(expected.abs_diff(*actual)))
                        .sum();
                    (error + delta, count + 1)
                });
            assert!(
                count > 30,
                "{name} must affect the combined preview at {time}s"
            );
            let mean = error as f64 / (count * 3) as f64;
            assert!(mean < 8., "{name} preview/export error {mean} at {time}s");
        }
        let pixel = (50 * 960 + 800) * 4;
        for channel in 0..3 {
            assert!(expected[pixel + channel].abs_diff(source_color[channel]) < 8);
            assert!(actual.bgra[pixel + channel].abs_diff(source_color[channel]) < 8);
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", ignore = "requires development FFmpeg")]
#[test]
fn edited_video_exports_the_preview_and_reopens_the_saved_project() {
    use crate::editor::annotations::Annotation;
    use crate::windows::video_editor::{model, preview};

    let directory = tempfile::tempdir().unwrap();
    let recording = directory.path().join("recording.mp4");
    let mut encoder = Encoder::create(
        &recording,
        Settings {
            width: 320,
            height: 180,
            frame_rate: 12,
            bitrate: 12_000_000,
            has_audio: false,
        },
    )
    .unwrap();
    for index in 0..36 {
        let color = match index / 12 {
            0 => [176, 96, 32, 255],
            1 => [64, 160, 64, 255],
            _ => [48, 80, 192, 255],
        };
        let mut frame = color.repeat(320 * 180);
        for y in 60..80 {
            for x in (0..30).chain(160..190).chain(200..230) {
                let shade = if x % 2 == 0 { 16 } else { 240 };
                let pixel = (y * 320 + x) * 4;
                frame[pixel..pixel + 4].copy_from_slice(&[shade, shade, shade, 255]);
            }
        }
        encoder.write_frame(frame).unwrap();
    }
    encoder.finish().unwrap();
    let mut state = VideoEditorState {
        source_duration: Some(3.),
        segments: vec![
            model::Segment {
                original_start: 0.25,
                original_end: 1.,
                speed: Some(2.),
                ..model::Segment::spanning(3.)
            },
            model::Segment {
                id: "second".into(),
                original_start: 2.,
                original_end: 2.5,
                speed: Some(0.5),
                ..model::Segment::spanning(3.)
            },
        ],
        ..VideoEditorState::default()
    };
    state.export_settings.resolution = "original".into();
    state.export_settings.frame_rate = "8".into();
    state.wallpaper.enabled = true;
    state.wallpaper.padding = 12.;
    state.wallpaper.corners = 8.;
    state.wallpaper.gradient = Some(serde_json::json!({
        "id": "translucent-export-test",
        "colors": ["#80402080", "#80402080"],
        "angle": 135.0,
    }));
    state.drawing_segments.push(model::DrawingSegment {
        id: "drawing".into(),
        start_time: 0.,
        end_time: 2.,
        canvas_width: 320.,
        canvas_height: 180.,
        annotations: vec![
            Annotation::Rectangle {
                id: "shape".into(),
                x: 24.,
                y: 24.,
                width: 72.,
                height: 48.,
                stroke: "#ffffff".into(),
                stroke_width: 3.,
                fill: Some("#e04040".into()),
            },
            Annotation::Redact {
                id: "blackout-over-shape".into(),
                x: 40.,
                y: 32.,
                width: 24.,
                height: 24.,
                style: "blackout".into(),
                intensity: 5.,
            },
            Annotation::Redact {
                id: "pixelate".into(),
                x: 160.5,
                y: 60.5,
                width: 30.,
                height: 20.,
                style: "pixelate".into(),
                intensity: 5.,
            },
            Annotation::Redact {
                id: "blur".into(),
                x: 200.5,
                y: 60.5,
                width: 30.,
                height: 20.,
                style: "blur".into(),
                intensity: 5.,
            },
            Annotation::Redact {
                id: "clipped-blur".into(),
                x: -8.,
                y: 60.,
                width: 30.,
                height: 20.,
                style: "blur".into(),
                intensity: 5.,
            },
        ],
    });
    model::save_state(&recording, &state);
    assert_eq!(model::load_state(&recording), state);
    let mut preview = preview::Source::open(&recording, model::load_state(&recording)).unwrap();
    let mut unredacted_state = state.clone();
    unredacted_state.drawing_segments[0].annotations.truncate(1);
    let mut unredacted = preview::Source::open(&recording, unredacted_state).unwrap();
    let output = directory.path().join("edited.mp4");
    let mut progress = 0.;
    run(
        Request {
            project: recording,
            output: output.clone(),
            state,
        },
        &mut |value| progress = value,
        &|| false,
    )
    .unwrap();
    assert_eq!(progress, 1.);
    let exported = VideoDecoder::open(&output).unwrap();
    let info = exported.info();
    assert_eq!((info.width, info.height), (344, 204));
    assert!((info.duration - 1.375).abs() <= 1. / 8., "{info:?}");
    for time in [0., 0.25, 0.5, 1.25] {
        let composed = preview.compose(time, None).unwrap();
        assert_eq!(
            composed.data()[3],
            128,
            "wallpaper padding must retain alpha"
        );
        let preview_image = preview::to_render_image_opaque(&composed).unwrap();
        let expected = preview_image.as_bytes(0).unwrap().to_vec();
        assert_eq!(expected, to_bgra(&composed));
        let original = to_bgra(&unredacted.compose(time, None).unwrap());
        let actual = exported.frame_at(time).unwrap();
        assert_eq!(actual.bgra.len(), expected.len());
        for y in 40..60 {
            for x in 47..65 {
                let pixel = (y * info.width as usize + x) * 4;
                assert_eq!(
                    &expected[pixel..pixel + 4],
                    &[0, 0, 0, 255],
                    "preview blackout must cover the earlier filled annotation at {time}s, {x},{y}"
                );
                assert!(
                    original[pixel + 2] >= 180,
                    "unredacted control must retain the earlier filled annotation at {time}s, {x},{y}"
                );
                if (50..63).contains(&x) && (44..56).contains(&y) {
                    assert!(
                        actual.bgra[pixel..pixel + 3]
                            .iter()
                            .all(|channel| *channel <= 8),
                        "decoded export exposed the earlier filled annotation through blackout at {time}s, {x},{y}: {:?}",
                        &actual.bgra[pixel..pixel + 3]
                    );
                }
            }
        }
        let error: u64 = actual
            .bgra
            .iter()
            .zip(&expected)
            .map(|(actual, expected)| u64::from(actual.abs_diff(*expected)))
            .sum();
        let mean_error = error as f64 / expected.len() as f64;
        assert!(
            mean_error < 3.,
            "preview/export mean channel error {mean_error} at {time}s"
        );
        let mut drawing_error = 0_u64;
        for y in 45..65 {
            for x in 80..96 {
                let pixel = (y * info.width as usize + x) * 4;
                for (channel, expected_color) in [64_u8, 64, 224].into_iter().enumerate() {
                    assert!(
                        expected[pixel + channel].abs_diff(expected_color) <= 2,
                        "the preview must contain the drawing at {time}s"
                    );
                    drawing_error +=
                        u64::from(actual.bgra[pixel + channel].abs_diff(expected[pixel + channel]));
                }
            }
        }
        assert!(
            drawing_error as f64 / (20. * 16. * 3.) < 3.,
            "the exported drawing differs from preview at {time}s"
        );
        for (style, left, top, width, height) in [
            ("pixelate", 172, 72, 30, 20),
            ("blur", 212, 72, 30, 20),
            ("clipped blur", 0, 68, 24, 23),
        ] {
            let mut redaction_change = 0_u64;
            let mut redaction_error = 0_u64;
            for y in top..top + height {
                for x in left..left + width {
                    let pixel = (y * info.width as usize + x) * 4;
                    for channel in 0..3 {
                        redaction_change += u64::from(
                            expected[pixel + channel].abs_diff(original[pixel + channel]),
                        );
                        redaction_error += u64::from(
                            actual.bgra[pixel + channel].abs_diff(expected[pixel + channel]),
                        );
                    }
                }
            }
            assert!(
                redaction_change as f64 / (height as f64 * width as f64 * 3.) > 8.,
                "{style} must change the preview at {time}s"
            );
            assert!(
                redaction_error as f64 / (height as f64 * width as f64 * 3.) < 8.,
                "the exported {style} differs from preview at {time}s"
            );
        }
        let scaled = preview.compose(time, Some((172, 102))).unwrap();
        assert_eq!((scaled.width(), scaled.height()), (172, 102));
        let scaled_pixels = to_bgra(&scaled);
        let scaled_original = to_bgra(&unredacted.compose(time, Some((172, 102))).unwrap());
        for (style, left, top, width, height) in [
            ("pixelate", 86, 36, 15, 10),
            ("blur", 106, 36, 15, 10),
            ("clipped blur", 0, 34, 12, 11),
        ] {
            let mut scaled_error = 0_u64;
            let mut scaled_change = 0_u64;
            for y in top..top + height {
                for x in left..left + width {
                    let target = (y * 172 + x) * 4;
                    for channel in 0..3 {
                        let mut sum = 0_u16;
                        for dy in 0..2 {
                            for dx in 0..2 {
                                let source = (((y * 2 + dy) * 344 + x * 2 + dx) * 4) + channel;
                                sum += u16::from(actual.bgra[source]);
                            }
                        }
                        let decoded = ((sum + 2) / 4) as u8;
                        scaled_error +=
                            u64::from(decoded.abs_diff(scaled_pixels[target + channel]));
                        scaled_change += u64::from(
                            scaled_pixels[target + channel]
                                .abs_diff(scaled_original[target + channel]),
                        );
                    }
                }
            }
            let count = (width * height * 3) as f64;
            assert!(
                scaled_change as f64 / count > 5.,
                "scaled {style} did not change the preview at {time}s"
            );
            assert!(
                scaled_error as f64 / count < 8.,
                "scaled preview {style} differs from decoded export at {time}s: {}",
                scaled_error as f64 / count
            );
        }
        for (x, y) in [(0, 80), (23, 80), (10, 68), (10, 90)] {
            let pixel = (y * info.width as usize + x) * 4;
            let effect: u16 = expected[pixel..pixel + 3]
                .iter()
                .zip(&original[pixel..pixel + 3])
                .map(|(actual, original)| u16::from(actual.abs_diff(*original)))
                .sum();
            assert!(
                effect > 24,
                "clipped blur did not affect its bounds at {time}s, {x},{y}: {effect}"
            );
            let deviation = (0..3)
                .map(|channel| actual.bgra[pixel + channel].abs_diff(expected[pixel + channel]))
                .max()
                .unwrap();
            assert!(
                deviation <= 40,
                "clipped blur export differs from preview at {time}s, {x},{y}: {deviation}"
            );
        }
        for (x, y) in [(24, 80), (30, 80), (10, 67), (10, 91)] {
            let pixel = (y * info.width as usize + x) * 4;
            assert_eq!(
                &expected[pixel..pixel + 3],
                &original[pixel..pixel + 3],
                "clipped blur changed a preview pixel outside its bounds at {time}s, {x},{y}"
            );
            let deviation = (0..3)
                .map(|channel| actual.bgra[pixel + channel].abs_diff(expected[pixel + channel]))
                .max()
                .unwrap();
            assert!(
                deviation <= 40,
                "clipped blur changed an exported pixel outside its bounds at {time}s, {x},{y}: {deviation}"
            );
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires an isolated native recording"]
fn macos_recording_trim_and_zoom_match_the_decoded_export() {
    use crate::windows::video_editor::{model, preview};

    let source = std::env::var_os("PORATAKE_TEST_RECORDING")
        .map(PathBuf::from)
        .expect("PORATAKE_TEST_RECORDING");
    let directory = tempfile::tempdir().unwrap();
    let recording = directory.path().join("recording.mov");
    std::fs::copy(source, &recording).expect("copy isolated recording");
    let info = VideoDecoder::open(&recording).unwrap().info();
    assert!(info.is_valid() && info.duration > 1.4, "{info:?}");
    let mut state = VideoEditorState {
        source_duration: Some(info.duration),
        segments: vec![
            model::Segment {
                id: "first".into(),
                original_start: 0.1,
                original_end: 0.6,
                ..model::Segment::spanning(info.duration)
            },
            model::Segment {
                id: "after-cut".into(),
                original_start: info.duration - 0.7,
                original_end: info.duration - 0.2,
                ..model::Segment::spanning(info.duration)
            },
        ],
        ..VideoEditorState::default()
    };
    state.wallpaper.enabled = false;
    state.export_settings.resolution = "original".into();
    state.export_settings.frame_rate = "8".into();
    state.export_settings.open_in_finder = false;
    state.zoom_segments.push(model::ZoomSegment {
        id: "native-zoom".into(),
        start_time: 0.,
        end_time: 1.,
        zoom_level: 1.5,
        transition_in_duration: Some(0.),
        transition_out_duration: Some(0.),
        target_mode: Some("manual".into()),
        focus_point: Some(model::FocusPoint { x: 0.1, y: 0.9 }),
    });
    model::save_state(&recording, &state);
    let saved = model::load_state(&recording);
    assert_eq!(saved.zoom_segments, state.zoom_segments);
    assert_eq!(saved.segments.len(), 2);
    for (actual, expected) in saved.segments.iter().zip(&state.segments) {
        assert_eq!(actual.id, expected.id);
        assert!((actual.original_start - expected.original_start).abs() < 1e-9);
        assert!((actual.original_end - expected.original_end).abs() < 1e-9);
    }
    let mut preview = preview::Source::open(&recording, saved.clone()).unwrap();
    let mut unzoomed_state = saved.clone();
    unzoomed_state.zoom_segments.clear();
    let mut unzoomed = preview::Source::open(&recording, unzoomed_state).unwrap();
    let output = directory.path().join("edited.mp4");
    run(
        Request {
            project: recording,
            output: output.clone(),
            state: saved,
        },
        &mut |_| {},
        &|| false,
    )
    .expect("export edited recording");
    let exported = VideoDecoder::open(&output).unwrap();
    assert!((exported.info().duration - 1.).abs() <= 1. / 8.);
    for time in [0., 0.25, 0.5, 0.75] {
        let expected = to_bgra(&preview.compose(time, None).unwrap());
        let actual = exported.frame_at(time).unwrap();
        assert_eq!(expected.len(), actual.bgra.len());
        let error: u64 = expected
            .iter()
            .zip(actual.bgra.iter())
            .map(|(expected, actual)| u64::from(expected.abs_diff(*actual)))
            .sum();
        let mean = error as f64 / expected.len() as f64;
        assert!(mean < 8., "preview/export error {mean} at {time}s");
        eprintln!("native trim/zoom preview/export mean error {mean:.3} at {time}s");
        if time == 0.25 {
            let baseline = to_bgra(&unzoomed.compose(time, None).unwrap());
            let mut changed = 0_u64;
            let mut edited_error = 0_u64;
            let mut baseline_error = 0_u64;
            for ((edited, baseline), actual) in expected
                .as_chunks::<4>()
                .0
                .iter()
                .zip(baseline.as_chunks::<4>().0.iter())
                .zip(actual.bgra.as_chunks::<4>().0.iter())
            {
                if (0..3).all(|channel| edited[channel].abs_diff(baseline[channel]) < 16) {
                    continue;
                }
                changed += 1;
                for channel in 0..3 {
                    edited_error += u64::from(edited[channel].abs_diff(actual[channel]));
                    baseline_error += u64::from(baseline[channel].abs_diff(actual[channel]));
                }
            }
            assert!(changed > 0, "zoom must visibly change the native recording");
            assert!(
                edited_error < baseline_error,
                "export must match the zoomed preview"
            );
            eprintln!(
                "native zoom affected {changed} pixels; edited error {edited_error}, unzoomed error {baseline_error}"
            );
        }
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires the hosted native recording fixture"]
fn native_recording_edit_exports_and_decodes() {
    use crate::editor::annotations::Annotation;
    use crate::windows::video_editor::{model, preview};

    assert_eq!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    let manifest_path = std::env::var_os("PORATAKE_NATIVE_TOOLTIP_VIDEO_PROOF")
        .map(PathBuf::from)
        .expect("hosted native recording proof manifest");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&manifest_path).expect("read native recording proof manifest"),
    )
    .expect("parse native recording proof manifest");
    let bounds = |name: &str| {
        let value = &manifest[name];
        (
            value["left"].as_i64().expect("left") as i32,
            value["top"].as_i64().expect("top") as i32,
            value["right"].as_i64().expect("right") as i32,
            value["bottom"].as_i64().expect("bottom") as i32,
        )
    };
    let source_path = manifest["videoPath"]
        .as_str()
        .map(PathBuf::from)
        .expect("native recording path");
    let marker_reference_path = manifest["markerReferencePath"]
        .as_str()
        .map(PathBuf::from)
        .expect("native marker reference path");
    let marker_reference = image::open(marker_reference_path)
        .expect("open native marker underlay")
        .to_rgb8();
    let capture_bounds = bounds("captureBounds");
    let marker_panel_bounds = bounds("markerPanelBounds");
    let marker_initial_bounds = bounds("markerInitialBounds");
    let marker_moved_bounds = bounds("markerMovedBounds");
    assert_eq!(
        marker_reference.dimensions(),
        (
            (marker_panel_bounds.2 - marker_panel_bounds.0) as u32,
            (marker_panel_bounds.3 - marker_panel_bounds.1) as u32
        )
    );
    let marker_move_time = manifest["markerMoveSeconds"]
        .as_f64()
        .expect("native marker move time");
    let directory = tempfile::tempdir().unwrap();
    let recording = directory.path().join("native-recording.mp4");
    std::fs::copy(&source_path, &recording).expect("copy native recording into isolated project");
    let source_info = VideoDecoder::open(&recording)
        .expect("open native Windows recording")
        .info();
    assert!(source_info.is_valid());
    assert!(source_info.width >= 160 && source_info.height >= 120);
    assert_eq!(
        (source_info.width, source_info.height),
        (
            (capture_bounds.2 - capture_bounds.0) as u32,
            (capture_bounds.3 - capture_bounds.1) as u32
        )
    );
    assert!(
        source_info.duration >= 1.2,
        "recording is too short: {}s",
        source_info.duration
    );

    assert!(marker_move_time >= 0.5);
    let first_start = 0.1;
    let first_end = 0.4;
    let moved_start = marker_move_time + 0.3;
    let moved_end = marker_move_time + 0.5;
    assert!(first_end < marker_move_time);
    assert!(moved_end < source_info.duration - 0.1);
    for marker_bounds in [marker_initial_bounds, marker_moved_bounds] {
        assert!(marker_bounds.0 >= marker_panel_bounds.0);
        assert!(marker_bounds.1 >= marker_panel_bounds.1);
        assert!(marker_bounds.2 <= marker_panel_bounds.2);
        assert!(marker_bounds.3 <= marker_panel_bounds.3);
        assert!(marker_bounds.0 >= capture_bounds.0);
        assert!(marker_bounds.1 >= capture_bounds.1);
        assert!(marker_bounds.2 <= capture_bounds.2);
        assert!(marker_bounds.3 <= capture_bounds.3);
    }
    let timeline_duration = first_end - first_start + moved_end - moved_start;
    let marker = (source_info.width / 4, source_info.height / 4, 64, 64);
    for bounds in [marker_initial_bounds, marker_moved_bounds] {
        let x = (bounds.0 - capture_bounds.0) as u32;
        let y = (bounds.1 - capture_bounds.1) as u32;
        assert!(
            x + (bounds.2 - bounds.0) as u32 <= marker.0
                || marker.0 + marker.2 <= x
                || y + (bounds.3 - bounds.1) as u32 <= marker.1
                || marker.1 + marker.3 <= y,
            "edit marker overlaps a native recorded marker"
        );
    }
    let mut state = VideoEditorState {
        source_duration: Some(source_info.duration),
        segments: vec![
            model::Segment {
                id: "initial-marker-position".into(),
                original_start: first_start,
                original_end: first_end,
                ..model::Segment::spanning(source_info.duration)
            },
            model::Segment {
                id: "moved-marker-position".into(),
                original_start: moved_start,
                original_end: moved_end,
                ..model::Segment::spanning(source_info.duration)
            },
        ],
        drawing_segments: vec![model::DrawingSegment {
            id: "hosted-edit-marker".into(),
            start_time: 0.,
            end_time: timeline_duration,
            canvas_width: source_info.width as f64,
            canvas_height: source_info.height as f64,
            annotations: vec![Annotation::Rectangle {
                id: "hosted-edit-marker-rectangle".into(),
                x: marker.0 as f64,
                y: marker.1 as f64,
                width: marker.2 as f64,
                height: marker.3 as f64,
                stroke: "#00ff00".into(),
                stroke_width: 1.,
                fill: Some("#00ff00".into()),
            }],
        }],
        ..VideoEditorState::default()
    };
    state.export_settings.format = "mp4".into();
    state.export_settings.resolution = "original".into();
    state.export_settings.frame_rate = "8".into();
    state.export_settings.open_in_finder = false;
    model::save_state(&recording, &state);
    let saved_state = model::load_state(&recording);
    let floats_match = |actual: f64, expected: f64| (actual - expected).abs() < 1e-9;
    assert!(floats_match(
        saved_state.source_duration.expect("saved source duration"),
        state.source_duration.expect("source duration")
    ));
    assert_eq!(saved_state.segments.len(), state.segments.len());
    for (saved, expected) in saved_state.segments.iter().zip(&state.segments) {
        assert_eq!(saved.id, expected.id);
        assert!(floats_match(saved.original_start, expected.original_start));
        assert!(floats_match(saved.original_end, expected.original_end));
        assert!(floats_match(saved.trim_min_start, expected.trim_min_start));
        assert!(floats_match(saved.trim_max_end, expected.trim_max_end));
        assert_eq!(saved.speed, expected.speed);
    }
    assert_eq!(saved_state.drawing_segments.len(), 1);
    let saved_drawing = &saved_state.drawing_segments[0];
    let expected_drawing = &state.drawing_segments[0];
    assert_eq!(saved_drawing.id, expected_drawing.id);
    assert!(floats_match(
        saved_drawing.start_time,
        expected_drawing.start_time
    ));
    assert!(floats_match(
        saved_drawing.end_time,
        expected_drawing.end_time
    ));
    assert!(floats_match(
        saved_drawing.canvas_width,
        expected_drawing.canvas_width
    ));
    assert!(floats_match(
        saved_drawing.canvas_height,
        expected_drawing.canvas_height
    ));
    assert_eq!(saved_drawing.annotations, expected_drawing.annotations);
    assert_eq!(saved_state.export_settings, state.export_settings);
    let saved_timeline_duration: f64 = saved_state
        .segments
        .iter()
        .map(model::Segment::timeline_duration)
        .sum();
    assert!(floats_match(saved_timeline_duration, timeline_duration));

    let mut preview = preview::Source::open(&recording, saved_state.clone())
        .expect("open native capture in the video composition");
    let mut unedited_state = saved_state.clone();
    unedited_state.drawing_segments.clear();
    let mut unedited_preview = preview::Source::open(&recording, unedited_state)
        .expect("open unedited native capture in the video composition");
    let output = directory.path().join("native-recording-edited.mp4");
    let mut progress = 0.;
    run(
        Request {
            project: recording,
            output: output.clone(),
            state: saved_state,
        },
        &mut |value| progress = value,
        &|| false,
    )
    .expect("export edited native recording");
    assert_eq!(progress, 1.);

    let exported_decoder =
        VideoDecoder::open(&output).expect("open edited native recording export");
    let exported = exported_decoder.info();
    assert_eq!(
        (exported.width, exported.height),
        (source_info.width, source_info.height)
    );
    assert!(
        (exported.duration - timeline_duration).abs() <= 1. / 8.,
        "edited duration {}s does not match {timeline_duration}s",
        exported.duration
    );
    assert!(exported.duration < source_info.duration);

    let marker_matches_black = |frame: &[u8], bounds: (i32, i32, i32, i32)| {
        let mut black = 0usize;
        let mut count = 0usize;
        for y in bounds.1 + 3..bounds.3 - 3 {
            for x in bounds.0 + 3..bounds.2 - 3 {
                let pixel = (((y - capture_bounds.1) as u32 * exported.width
                    + (x - capture_bounds.0) as u32)
                    * 4) as usize;
                if frame[pixel] <= 32 && frame[pixel + 1] <= 32 && frame[pixel + 2] <= 32 {
                    black += 1;
                }
                count += 1;
            }
        }
        count > 0 && black * 100 >= count * 90
    };
    let marker_matches_underlay = |frame: &[u8], bounds: (i32, i32, i32, i32)| {
        let mut matching = 0usize;
        let mut count = 0usize;
        for y in bounds.1 + 3..bounds.3 - 3 {
            for x in bounds.0 + 3..bounds.2 - 3 {
                let pixel = (((y - capture_bounds.1) as u32 * exported.width
                    + (x - capture_bounds.0) as u32)
                    * 4) as usize;
                let expected = marker_reference.get_pixel(
                    (x - marker_panel_bounds.0) as u32,
                    (y - marker_panel_bounds.1) as u32,
                );
                let differences = [
                    frame[pixel + 2].abs_diff(expected[0]),
                    frame[pixel + 1].abs_diff(expected[1]),
                    frame[pixel].abs_diff(expected[2]),
                ];
                if differences.into_iter().max().unwrap_or_default() <= 48 {
                    matching += 1;
                }
                count += 1;
            }
        }
        count > 0 && matching * 100 >= count * 85
    };

    for (time, marker_moved) in [(0.1, false), (0.25, false), (0.4, true)] {
        let composed = preview
            .compose(time, None)
            .expect("compose edited preview frame");
        let expected = to_bgra(&composed);
        if marker_moved {
            assert!(marker_matches_underlay(&expected, marker_initial_bounds));
            assert!(marker_matches_black(&expected, marker_moved_bounds));
        } else {
            assert!(marker_matches_black(&expected, marker_initial_bounds));
            assert!(marker_matches_underlay(&expected, marker_moved_bounds));
        }
        let unedited = to_bgra(
            &unedited_preview
                .compose(time, None)
                .expect("compose unedited native frame"),
        );
        let marker_left = marker.0 as usize;
        let marker_top = marker.1 as usize;
        let marker_right = marker_left + marker.2 as usize;
        let marker_bottom = marker_top + marker.3 as usize;
        let mut green_preview_pixels = 0usize;
        let mut green_pixels = 0usize;
        for y in marker_top + 8..marker_bottom - 8 {
            for x in marker_left + 8..marker_right - 8 {
                let pixel = (y * exported.width as usize + x) * 4;
                if expected[pixel] <= 10 && expected[pixel + 1] >= 245 && expected[pixel + 2] <= 10
                {
                    green_preview_pixels += 1;
                }
                green_pixels += 1;
            }
        }
        assert!(green_preview_pixels * 100 >= green_pixels * 95);

        let actual = exported_decoder
            .frame_at(time)
            .unwrap_or_else(|| panic!("decode edited export at {time:.3}s"));
        assert_eq!(
            (actual.width, actual.height),
            (exported.width, exported.height)
        );
        assert_eq!(actual.bgra.len(), expected.len());
        let mut edit_error = 0u64;
        let mut green_export_pixels = 0usize;
        for y in marker_top + 8..marker_bottom - 8 {
            for x in marker_left + 8..marker_right - 8 {
                let pixel = (y * exported.width as usize + x) * 4;
                edit_error += (0..3)
                    .map(|channel| {
                        u64::from(actual.bgra[pixel + channel].abs_diff(expected[pixel + channel]))
                    })
                    .sum::<u64>();
                if actual.bgra[pixel] <= 45
                    && actual.bgra[pixel + 1] >= 180
                    && actual.bgra[pixel + 2] <= 45
                {
                    green_export_pixels += 1;
                }
            }
        }
        assert!(green_export_pixels * 100 >= green_pixels * 95);
        assert!(
            edit_error as f64 / ((green_pixels * 3) as f64) < 8.,
            "edit ROI preview/export error at {time}s"
        );
        let error: u64 = actual
            .bgra
            .iter()
            .zip(&expected)
            .map(|(actual, expected)| u64::from(actual.abs_diff(*expected)))
            .sum();
        let mean_error = error as f64 / expected.len() as f64;
        assert!(
            mean_error < 8.,
            "preview/export error {mean_error} at {time}s"
        );
        let mut outside_checked = 0usize;
        let mut outside_unchanged = 0usize;
        let mut outside_export_within_tolerance = 0usize;
        for y in marker_top.saturating_sub(16)..marker_bottom + 16 {
            for x in marker_left.saturating_sub(16)..marker_right + 16 {
                if x >= marker_left.saturating_sub(2)
                    && x < marker_right + 2
                    && y >= marker_top.saturating_sub(2)
                    && y < marker_bottom + 2
                {
                    continue;
                }
                let pixel = (y * exported.width as usize + x) * 4;
                if expected[pixel..pixel + 3] == unedited[pixel..pixel + 3] {
                    outside_unchanged += 1;
                }
                let max_difference = (0..3)
                    .map(|channel| actual.bgra[pixel + channel].abs_diff(expected[pixel + channel]))
                    .max()
                    .unwrap_or_default();
                if max_difference <= 40 {
                    outside_export_within_tolerance += 1;
                }
                outside_checked += 1;
            }
        }
        assert_eq!(outside_unchanged, outside_checked);
        assert!(outside_export_within_tolerance * 100 >= outside_checked * 95);

        if marker_moved {
            assert!(marker_matches_underlay(&actual.bgra, marker_initial_bounds));
            assert!(marker_matches_black(&actual.bgra, marker_moved_bounds));
        } else {
            assert!(marker_matches_black(&actual.bgra, marker_initial_bounds));
            assert!(marker_matches_underlay(&actual.bgra, marker_moved_bounds));
        }
    }
}
