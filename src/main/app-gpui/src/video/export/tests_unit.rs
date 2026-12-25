#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", ignore = "requires development FFmpeg")]
#[test]
fn edited_gif_exports_match_the_preview_and_timeline_at_each_frame_rate() {
    use crate::editor::annotations::Annotation;
    use crate::windows::video_editor::{model, preview, styles};
    use image::AnimationDecoder;

    let directory = tempfile::tempdir().unwrap();
    let recording = directory.path().join("recording.mp4");
    let mut encoder = Encoder::create(
        &recording,
        Settings {
            width: 160,
            height: 90,
            frame_rate: 12,
            bitrate: 1_000_000,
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
        encoder.write_frame(color.repeat(160 * 90)).unwrap();
    }
    encoder.finish().unwrap();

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
    state.export_settings.format = "gif".into();
    state.wallpaper.enabled = true;
    state.wallpaper.padding = 12.;
    state.wallpaper.gradient = Some(serde_json::json!({
        "id": "transparent-gif-test",
        "colors": ["#80402000", "#80402000", "#80402080", "#80402080"],
        "angle": 135.0,
    }));
    state.export_settings.resolution = "480p".into();
    state.drawing_segments.push(model::DrawingSegment {
        id: "drawing".into(),
        start_time: 0.,
        end_time: 2.,
        canvas_width: 160.,
        canvas_height: 90.,
        annotations: vec![Annotation::Rectangle {
            id: "shape".into(),
            x: 20.,
            y: 20.,
            width: 40.,
            height: 25.,
            stroke: "#ffffff".into(),
            stroke_width: 3.,
            fill: Some("#e04040".into()),
        }],
    });
    model::save_state(&recording, &state);
    assert_eq!(model::load_state(&recording), state);

    let mut timing_errors = Vec::new();
    for rate in styles::GIF_FRAME_RATES {
        let fps: usize = rate.parse().unwrap();
        let mut state = model::load_state(&recording);
        state.export_settings.frame_rate = (*rate).into();
        let mut preview = preview::Source::open(&recording, state.clone()).unwrap();
        #[cfg(target_os = "macos")]
        let diagnostic = prepare_gif_diagnostic(&recording, &state, fps);
        let output = directory.path().join(format!("edited-{fps}.gif"));
        let mut progress = 0.;
        run(
            Request {
                project: recording.clone(),
                output: output.clone(),
                state,
            },
            &mut |value| progress = value,
            &|| false,
        )
        .unwrap();
        assert_eq!(progress, 1.);
        let decoder = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(
            std::fs::File::open(&output).unwrap(),
        ))
        .unwrap();
        let frames = decoder.into_frames().collect_frames().unwrap();
        assert_eq!(frames.len(), fps * 2, "{fps} fps");
        let mut elapsed_ms = 0.;
        let mut max_error_ms = 0_f64;
        for (index, frame) in frames.iter().enumerate() {
            #[cfg(windows)]
            assert_eq!(frame.buffer().dimensions(), (184, 114));
            #[cfg(target_os = "macos")]
            assert_eq!(frame.buffer().dimensions(), (854, 528));
            assert!(
                frame
                    .buffer()
                    .as_raw()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|pixel| pixel[3] == 255),
                "{fps} fps frame {index} contains transparent pixels"
            );
            for (sample, source_color) in [
                (fps / 4, [32_u8, 96, 176]),
                (fps * 3 / 4, [192, 80, 48]),
                (fps * 3 / 2, [192, 80, 48]),
            ] {
                if index != sample {
                    continue;
                }
                let composed = preview.compose(index as f64 / fps as f64, None).unwrap();
                let padding_alpha: Vec<_> = composed
                    .data()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .enumerate()
                    .filter_map(|(index, pixel)| {
                        let x = index as u32 % composed.width();
                        let y = index as u32 / composed.width();
                        (!(12..172).contains(&x) || !(12..102).contains(&y))
                            .then_some((index, pixel[3]))
                    })
                    .collect();
                let transparent_pixel = padding_alpha
                    .iter()
                    .find(|(_, alpha)| *alpha == 0)
                    .map(|(index, _)| *index)
                    .unwrap_or_else(|| {
                        let min = padding_alpha.iter().map(|(_, alpha)| *alpha).min();
                        let max = padding_alpha.iter().map(|(_, alpha)| *alpha).max();
                        panic!(
                            "wallpaper padding should include transparent pixels: {min:?}..{max:?}"
                        );
                    });
                let translucent_pixel = padding_alpha
                    .iter()
                    .find(|(_, alpha)| (1..255).contains(alpha))
                    .map(|(index, _)| *index)
                    .expect("wallpaper padding should include translucent pixels");
                let preview_image = preview::to_render_image_opaque(&composed).unwrap();
                let mut expected = Vec::with_capacity(preview_image.as_bytes(0).unwrap().len());
                for pixel in preview_image.as_bytes(0).unwrap().as_chunks::<4>().0 {
                    expected.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
                }
                #[cfg(target_os = "macos")]
                let resized = image::imageops::resize(
                    frame.buffer(),
                    184,
                    114,
                    image::imageops::FilterType::Lanczos3,
                );
                #[cfg(target_os = "macos")]
                let actual = resized.as_raw();
                #[cfg(windows)]
                let actual = frame.buffer().as_raw();
                #[cfg(target_os = "macos")]
                if let Some((directory, mp4, diagnostic_state)) =
                    diagnostic.as_ref().filter(|_| index == fps / 4)
                {
                    capture_gif_diagnostic(
                        (directory, mp4, diagnostic_state),
                        &recording,
                        index as f64 / fps as f64,
                        frame.buffer(),
                        &expected,
                        translucent_pixel,
                    );
                }
                let error: u64 = actual
                    .iter()
                    .zip(&expected)
                    .map(|(actual, expected)| u64::from(actual.abs_diff(*expected)))
                    .sum();
                let mean = error as f64 / actual.len() as f64;
                assert!(mean < 4., "{fps} fps, frame {index}: mean error {mean}");
                #[cfg(target_os = "macos")]
                {
                    let large_differences = actual
                        .iter()
                        .zip(&expected)
                        .filter(|(a, b)| a.abs_diff(**b) > 32)
                        .count();
                    let alpha = composed.data()[translucent_pixel * 4 + 3];
                    eprintln!(
                        "{fps} fps frame {index}: mean error {mean:.3}, channels differing by more than 32: {large_differences}/{}, padding at alpha {alpha}: {:?} versus {:?}",
                        actual.len(),
                        &actual[translucent_pixel * 4..translucent_pixel * 4 + 3],
                        &expected[translucent_pixel * 4..translucent_pixel * 4 + 3]
                    );
                }
                assert_eq!(
                    actual[3], 255,
                    "the GIF padding should match opaque preview"
                );
                for pixel in [transparent_pixel, translucent_pixel] {
                    assert_eq!(actual[pixel * 4 + 3], 255);
                    for channel in 0..3 {
                        assert!(
                            actual[pixel * 4 + channel].abs_diff(expected[pixel * 4 + channel])
                                <= 8,
                            "{fps} fps frame {index} differs at padding pixel {pixel} channel {channel}: actual {}, expected {}",
                            actual[pixel * 4 + channel],
                            expected[pixel * 4 + channel]
                        );
                    }
                }
                for (x, y, color) in [
                    (132, 72, source_color),
                    (42, 42, [224, 64, 64]),
                    (180, 100, [64, 32, 16]),
                ] {
                    let pixel = (y * 184 + x) * 4;
                    for (channel, expected_color) in color.into_iter().enumerate() {
                        assert!(composed.data()[pixel + channel].abs_diff(expected_color) < 8);
                        assert!(actual[pixel + channel].abs_diff(expected_color) < 8);
                    }
                }
            }
            let (numerator, denominator) = frame.delay().numer_denom_ms();
            elapsed_ms += f64::from(numerator) / f64::from(denominator);
            let expected_ms = (index + 1) as f64 * 1000. / fps as f64;
            max_error_ms = max_error_ms.max((elapsed_ms - expected_ms).abs());
        }
        if max_error_ms > 5.01 {
            timing_errors.push(format!(
                "{fps} fps: {elapsed_ms} ms, max error {max_error_ms} ms"
            ));
        }
        #[cfg(target_os = "macos")]
        eprintln!(
            "{fps} fps: elapsed {elapsed_ms:.1} ms, maximum timing error {max_error_ms:.1} ms"
        );
    }
    assert!(timing_errors.is_empty(), "{}", timing_errors.join("; "));
}

#[cfg(windows)]
#[test]
fn cancelling_during_or_at_the_last_frame_removes_the_export() {
    use crate::windows::video_editor::model;
    use image::AnimationDecoder;
    use std::sync::atomic::{AtomicBool, Ordering};

    let directory = tempfile::tempdir().unwrap();
    let recording = directory.path().join("recording.mp4");
    let mut encoder = Encoder::create(
        &recording,
        Settings {
            width: 160,
            height: 90,
            frame_rate: 10,
            bitrate: 1_000_000,
            has_audio: false,
        },
    )
    .unwrap();
    for _ in 0..10 {
        encoder
            .write_frame([176, 96, 32, 255].repeat(160 * 90))
            .unwrap();
    }
    encoder.finish().unwrap();
    let mut state = VideoEditorState {
        source_duration: Some(1.),
        segments: vec![model::Segment::spanning(1.)],
        ..VideoEditorState::default()
    };
    state.wallpaper.enabled = false;
    state.export_settings.resolution = "original".into();
    state.export_settings.frame_rate = "10".into();

    let mut failures = Vec::new();
    for (format, cancel_progress) in [
        ("mp4", 0.1),
        ("mp4", 1.),
        ("gif", 0.1),
        ("gif", GIF_DIRECT_ENCODE_SHARE),
    ] {
        let output = directory
            .path()
            .join(format!("cancelled-{cancel_progress}.{format}"));
        let cancelled = AtomicBool::new(false);
        state.export_settings.format = format.into();
        let result = run(
            Request {
                project: recording.clone(),
                output: output.clone(),
                state: state.clone(),
            },
            &mut |fraction| {
                if fraction >= cancel_progress {
                    cancelled.store(true, Ordering::Relaxed);
                }
            },
            &|| cancelled.load(Ordering::Relaxed),
        );
        if !matches!(&result, Err(error) if error.contains("cancelled")) || output.exists() {
            failures.push(format!(
                "{format} at {cancel_progress}: result={result:?}, exists={}",
                output.exists()
            ));
            continue;
        }
        run(
            Request {
                project: recording.clone(),
                output: output.clone(),
                state: state.clone(),
            },
            &mut |_| {},
            &|| false,
        )
        .unwrap();
        if format == "mp4" {
            assert!(VideoDecoder::open(&output).unwrap().frame_at(0.).is_some());
        } else {
            let decoder = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(
                std::fs::File::open(&output).unwrap(),
            ))
            .unwrap();
            assert!(decoder.into_frames().next().unwrap().is_ok());
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("; "));
}

#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", ignore = "requires development FFmpeg")]
#[test]
fn camera_ranges_and_zoom_export_the_preview_across_a_cut() {
    use crate::windows::video_editor::{model, preview};

    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("Camera workflow.poratake");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        project::recording_video_path(&project),
        include_bytes!("../../ui/parity/fixtures/capture.mov"),
    )
    .unwrap();
    let mut camera = Encoder::create(
        &project::camera_video_path(&project),
        Settings {
            width: 160,
            height: 120,
            frame_rate: 12,
            bitrate: 12_000_000,
            has_audio: false,
        },
    )
    .unwrap();
    for index in 0..24 {
        let red = if index < 18 { 224 } else { 64 };
        camera
            .write_frame([48, 192, red, 255].repeat(160 * 120))
            .unwrap();
    }
    camera.finish().unwrap();
    let source_camera = VideoDecoder::open(&project::camera_video_path(&project)).unwrap();
    assert!(source_camera.frame_at(1.).unwrap().bgra[2] > 180);
    assert!(source_camera.frame_at(1.5).unwrap().bgra[2] < 90);
    std::fs::write(
        project::camera_meta_path(&project),
        serde_json::to_vec(&serde_json::json!({
            "videoFile": "camera.mov",
            "meta": {
                "duration": 2.,
                "visibleRanges": [{"start": 0.25, "end": 0.65}, {"start": 1.45, "end": 1.8}]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let mut state = VideoEditorState {
        source_duration: Some(2.),
        segments: vec![
            model::Segment {
                original_end: 0.75,
                ..model::Segment::spanning(2.)
            },
            model::Segment {
                id: "after-cut".into(),
                original_start: 1.25,
                ..model::Segment::spanning(2.)
            },
        ],
        ..VideoEditorState::default()
    };
    let meta = sidecars::load_camera_meta(&project).unwrap();
    state.camera_segments = sidecars::map_visible_ranges_to_segments(
        meta.visible_ranges.as_deref(),
        &state.segments,
        1.5,
    );
    assert_eq!(state.camera_segments.len(), 2);
    for (segment, (start, end)) in state
        .camera_segments
        .iter()
        .zip([(0.25, 0.65), (0.95, 1.3)])
    {
        assert!((segment.start_time - start).abs() < 1e-9);
        assert!((segment.end_time - end).abs() < 1e-9);
    }
    state.export_settings.resolution = "original".into();
    state.export_settings.frame_rate = "12".into();
    state.wallpaper.enabled = false;
    state.camera_style.position = "top-left".into();
    state.camera_style.size = "large".into();
    state.camera_style.padding = 0.;
    state.camera_style.border_radius = 0.;
    state.camera_style.shadow = 0.;
    state.zoom_segments.push(model::ZoomSegment {
        id: "zoom".into(),
        start_time: 0.25,
        end_time: 1.25,
        zoom_level: 2.,
        transition_in_duration: Some(0.125),
        transition_out_duration: Some(0.125),
        target_mode: Some("manual".into()),
        focus_point: Some(model::FocusPoint { x: 0.75, y: 0.35 }),
    });
    model::save_state(&project, &state);
    assert_eq!(model::load_state(&project), state);
    let mut preview = preview::Source::open(&project, model::load_state(&project)).unwrap();
    let mut unzoomed = state.clone();
    unzoomed.zoom_segments.clear();
    let unzoomed = preview::Source::open(&project, unzoomed)
        .unwrap()
        .compose(0.75, None)
        .unwrap();
    let zoomed = preview.compose(0.75, None).unwrap();
    let changed = zoomed
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(unzoomed.data().as_chunks::<4>().0)
        .filter(|(zoomed, unzoomed)| zoomed != unzoomed)
        .count();
    assert!(changed > 320 * 180 / 4, "the checker must visibly zoom");
    let output = directory.path().join("camera-edited.mp4");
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
    let exported = VideoDecoder::open(&output).unwrap();
    let info = exported.info();
    assert_eq!((info.width, info.height), (320, 180));
    assert!((info.duration - 1.5).abs() <= 1. / 12., "{info:?}");
    for (time, visible) in [
        (0., false),
        (1. / 3., true),
        (0.5, true),
        (0.75, false),
        (1., true),
        (1.25, true),
        (17. / 12., false),
    ] {
        let expected = to_bgra(&preview.compose(time, None).unwrap());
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
        if visible {
            let (error, channels) = expected
                .as_chunks::<4>()
                .0
                .iter()
                .zip(actual.bgra.as_chunks::<4>().0)
                .filter(|(pixel, _)| pixel[0] < 90 && pixel[1] > 170)
                .fold((0_u64, 0), |(error, channels), (expected, actual)| {
                    let delta: u64 = expected[..3]
                        .iter()
                        .zip(&actual[..3])
                        .map(|(expected, actual)| u64::from(expected.abs_diff(*actual)))
                        .sum();
                    (error + delta, channels + 3)
                });
            let mean = error as f64 / channels as f64;
            assert!(
                mean < 3.,
                "camera preview/export channel error {mean} at {time}s"
            );
        }
        for (name, pixels) in [
            ("preview", expected.as_slice()),
            ("export", actual.bgra.as_ref()),
        ] {
            let camera_pixels = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[0] < 90 && pixel[1] > 170)
                .count();
            if !visible {
                assert_eq!(camera_pixels, 0, "{name}: camera must be hidden at {time}s");
                continue;
            }
            assert!(camera_pixels > 1_000, "{name}: camera missing at {time}s");
            let pixel = (20 * info.width as usize + 20) * 4;
            let red = pixels[pixel + 2];
            assert!(
                if time < 0.75 { red > 180 } else { red < 90 },
                "{name}: wrong camera source frame at {time}s"
            );
        }
    }

    let mut saved = state.clone();
    saved.export_settings.frame_rate = "24".into();
    saved.camera_segments = vec![model::CameraSegment {
        id: "short-at-end".into(),
        start_time: 1.45,
        end_time: 2.,
    }];
    model::save_state(&project, &saved);
    let state_path = project::editor_state_path(&project);
    let original_bytes = std::fs::read(&state_path).unwrap();
    let mut loaded = model::load_state(&project);
    model::normalize_loaded_state(Some(&project), &mut loaded, 2., false).unwrap();
    assert!(loaded.camera_segments.is_empty());
    assert_eq!(std::fs::read(&state_path).unwrap(), original_bytes);
    let time = 35. / 24.;
    let mut unnormalized_preview = preview::Source::open(&project, saved.clone()).unwrap();
    let visible = to_bgra(&unnormalized_preview.compose(time, None).unwrap());
    assert!(
        visible
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[0] < 90 && pixel[1] > 170)
            .count()
            > 1_000
    );
    let mut cleaned_preview = preview::Source::open(&project, loaded).unwrap();
    let expected = to_bgra(&cleaned_preview.compose(time, None).unwrap());
    assert_eq!(
        expected
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[0] < 90 && pixel[1] > 170)
            .count(),
        0
    );
    let output = directory.path().join("camera-past-end.mp4");
    run(
        Request {
            project: project.clone(),
            output: output.clone(),
            state: saved,
        },
        &mut |_| {},
        &|| false,
    )
    .unwrap();
    let actual = VideoDecoder::open(&output).unwrap().frame_at(time).unwrap();
    let error: u64 = actual
        .bgra
        .iter()
        .zip(&expected)
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum();
    assert!(
        error as f64 / (expected.len() as f64) < 3.,
        "past-end camera preview/export mismatch at {time}s"
    );
    assert_eq!(std::fs::read(&state_path).unwrap(), original_bytes);

    crate::windows::video_editor::timeline::edit::set_video_speed(&mut state, 0, 2., 1.5);
    assert_eq!(state.camera_segments[0].start_time, 0.125);
    assert_eq!(state.camera_segments[0].end_time, 0.325);
    assert!((state.camera_segments[1].start_time - 0.575).abs() < 1e-9);
    assert!((state.zoom_segments[0].end_time - 0.875).abs() < 1e-9);
    model::save_state(&project, &state);
    assert_eq!(model::load_state(&project), state);
    let mut preview = preview::Source::open(&project, model::load_state(&project)).unwrap();
    let output = directory.path().join("speed-edited.mp4");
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
    let exported = VideoDecoder::open(&output).unwrap();
    assert!((exported.info().duration - 1.125).abs() <= 1. / 12.);
    for (time, visible) in [
        (0., false),
        (1. / 6., true),
        (1. / 3., false),
        (2. / 3., true),
        (1., false),
    ] {
        let expected = to_bgra(&preview.compose(time, None).unwrap());
        let actual = exported.frame_at(time).unwrap();
        let error: u64 = actual
            .bgra
            .iter()
            .zip(&expected)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        assert!(
            error as f64 / (expected.len() as f64) < 3.,
            "speed preview/export mismatch at {time}s"
        );
        let camera_pixels = expected
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[0] < 90 && pixel[1] > 170)
            .count();
        assert_eq!(
            camera_pixels > 1_000,
            visible,
            "camera visibility at {time}s"
        );
    }

    state.segments.remove(1);
    crate::windows::video_editor::timeline::edit::bound_overlay_ranges(&mut state, 0.375);
    assert_eq!(state.camera_segments.len(), 1);
    assert_eq!(state.zoom_segments[0].end_time, 0.375);
    model::save_state(&project, &state);
    assert_eq!(model::load_state(&project), state);
    let mut preview = preview::Source::open(&project, model::load_state(&project)).unwrap();
    let output = directory.path().join("deleted-clip.mp4");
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
    assert!((exported.info().duration - 0.375).abs() <= 1. / 12.);
    for time in [0., 1. / 6., 1. / 3.] {
        let expected = to_bgra(&preview.compose(time, None).unwrap());
        let actual = exported.frame_at(time).unwrap();
        let error: u64 = actual
            .bgra
            .iter()
            .zip(&expected)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        assert!(
            error as f64 / (expected.len() as f64) < 3.,
            "deleted clip preview/export mismatch at {time}s"
        );
    }
}

#[cfg(windows)]
#[test]
fn fresh_recording_copy_maps_camera_sidecar_but_preserves_explicit_empty_track() {
    use crate::windows::video_editor::model;

    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("Fresh camera recording.poratake");
    std::fs::create_dir(&project).unwrap();
    let mut recording = Encoder::create(
        &project::recording_video_path(&project),
        Settings {
            width: 320,
            height: 180,
            frame_rate: 12,
            bitrate: 1_000_000,
            has_audio: false,
        },
    )
    .unwrap();
    for _ in 0..24 {
        recording
            .write_frame([24, 24, 24, 255].repeat(320 * 180))
            .unwrap();
    }
    recording.finish().unwrap();
    let mut camera = Encoder::create(
        &project::camera_video_path(&project),
        Settings {
            width: 160,
            height: 120,
            frame_rate: 12,
            bitrate: 1_000_000,
            has_audio: false,
        },
    )
    .unwrap();
    for _ in 0..24 {
        camera
            .write_frame([24, 220, 24, 255].repeat(160 * 120))
            .unwrap();
    }
    camera.finish().unwrap();
    std::fs::write(
        project::camera_meta_path(&project),
        serde_json::to_vec(&serde_json::json!({
            "duration": 2.0,
            "visibleRanges": [{"start": 0.0, "end": 2.0}]
        }))
        .unwrap(),
    )
    .unwrap();
    let state = VideoEditorState {
        source_duration: Some(2.0),
        segments: vec![model::Segment::spanning(2.0)],
        wallpaper: crate::windows::video_editor::styles::VideoWallpaperSettings {
            enabled: false,
            ..Default::default()
        },
        export_settings: crate::windows::video_editor::styles::ExportSettings {
            resolution: "original".into(),
            frame_rate: "12".into(),
            ..Default::default()
        },
        camera_style: crate::windows::video_editor::styles::CameraStyle {
            position: "top-left".into(),
            size: "large".into(),
            padding: 0.0,
            border_radius: 0.0,
            shadow: 0.0,
            ..Default::default()
        },
        ..VideoEditorState::default()
    };
    model::save_state_with_camera_segments_presence(&project, &state, false);
    let original_state_bytes = std::fs::read(project::editor_state_path(&project)).unwrap();
    let (loaded, camera_segments_were_saved) =
        model::load_state_with_camera_segments_presence(&project);
    assert!(!camera_segments_were_saved);
    assert!(loaded.camera_segments.is_empty());

    let output = directory.path().join("fresh-camera-copy.mp4");
    run_with_camera_segments_presence(
        Request {
            project: project.clone(),
            output: output.clone(),
            state: loaded,
        },
        camera_segments_were_saved,
        &mut |_| {},
        &|| false,
    )
    .unwrap();
    let exported = VideoDecoder::open(&output).unwrap().frame_at(0.5).unwrap();
    let green_pixels = exported
        .bgra
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[0] < 90 && pixel[1] > 170 && pixel[2] < 90)
        .count();
    assert!(green_pixels > 500, "generated camera should appear in Copy");
    assert_eq!(
        std::fs::read(project::editor_state_path(&project)).unwrap(),
        original_state_bytes
    );

    let explicit_project = directory.path().join("Explicitly hidden camera.poratake");
    std::fs::create_dir(&explicit_project).unwrap();
    for (source, destination) in [
        (
            project::recording_video_path(&project),
            project::recording_video_path(&explicit_project),
        ),
        (
            project::camera_video_path(&project),
            project::camera_video_path(&explicit_project),
        ),
        (
            project::camera_meta_path(&project),
            project::camera_meta_path(&explicit_project),
        ),
    ] {
        std::fs::copy(source, destination).unwrap();
    }
    model::save_state(&explicit_project, &state);
    let explicit_state_bytes =
        std::fs::read(project::editor_state_path(&explicit_project)).unwrap();
    let (explicit_state, camera_segments_were_saved) =
        model::load_state_with_camera_segments_presence(&explicit_project);
    assert!(camera_segments_were_saved);
    let explicit_output = directory.path().join("explicitly-hidden-camera.mp4");
    run_with_camera_segments_presence(
        Request {
            project: explicit_project.clone(),
            output: explicit_output.clone(),
            state: explicit_state,
        },
        camera_segments_were_saved,
        &mut |_| {},
        &|| false,
    )
    .unwrap();
    let explicit_frame = VideoDecoder::open(&explicit_output)
        .unwrap()
        .frame_at(0.5)
        .unwrap();
    let explicit_green_pixels = explicit_frame
        .bgra
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[0] < 90 && pixel[1] > 170 && pixel[2] < 90)
        .count();
    assert_eq!(explicit_green_pixels, 0);
    assert_eq!(
        std::fs::read(project::editor_state_path(&explicit_project)).unwrap(),
        explicit_state_bytes
    );
}

#[test]
fn the_original_resolution_keeps_the_composition_size() {
    let dimensions = export_dimensions(1920, 1080, "original");
    assert_eq!((dimensions.width, dimensions.height), (1920, 1080));
    assert_eq!(dimensions.scale, 1.0);
}

#[test]
fn a_named_resolution_scales_by_height() {
    let dimensions = export_dimensions(3840, 2160, "1080p");
    assert_eq!((dimensions.width, dimensions.height), (1920, 1080));
    assert_eq!(dimensions.scale, 0.5);
}

#[test]
fn odd_sizes_are_rounded_up_to_even() {
    let dimensions = export_dimensions(1001, 1001, "original");
    assert_eq!(dimensions.width % 2, 0);
    assert_eq!(dimensions.height % 2, 0);
}

#[test]
fn oversized_compositions_are_clamped_into_h264_limits() {
    let dimensions = export_dimensions(8000, 6000, "original");
    assert!(dimensions.width <= MAX_H264_DIMENSION);
    assert!(dimensions.height <= MAX_H264_DIMENSION);
    assert!(dimensions.width * dimensions.height <= MAX_H264_PIXELS);
    assert_eq!(dimensions.width % 2, 0);
}

#[test]
fn bitrates_stay_inside_each_preset_band() {
    let studio = bitrate(1920, 1080, 60, "studio", false);
    assert!((12_000_000..=80_000_000).contains(&studio), "{studio}");

    let web_low = bitrate(1920, 1080, 60, "web-low", false);
    assert!((600_000..=5_000_000).contains(&web_low), "{web_low}");

    assert_eq!(bitrate(160, 90, 24, "social", false), 4_000_000);
}

#[test]
fn a_camera_raises_the_bitrate() {
    assert!(bitrate(1280, 720, 30, "web", true) >= bitrate(1280, 720, 30, "web", false));
}

#[test]
fn the_frame_rate_comes_from_the_export_settings() {
    let mut state = VideoEditorState::default();
    assert_eq!(frame_rate(&state), 30);
    state.export_settings.frame_rate = "24".into();
    assert_eq!(frame_rate(&state), 24);
    state.export_settings.frame_rate = "nonsense".into();
    assert_eq!(frame_rate(&state), 60);
}

#[test]
fn the_default_output_sits_beside_the_project_with_an_exported_stem() {
    let mut state = VideoEditorState::default();
    let path = default_output_path(Path::new("/tmp/Take 1.poratake"), &state);
    assert_eq!(path, PathBuf::from("/tmp/Take 1-exported.mp4"));

    state.export_settings.format = "gif".into();
    assert_eq!(
        default_output_path(Path::new("/tmp/Take 1.poratake"), &state),
        PathBuf::from("/tmp/Take 1-exported.gif")
    );
}

fn gif_progress_sequence(frames: u64, conversion_samples: u64) -> Vec<f32> {
    let mut values = Vec::new();
    for index in 0..frames {
        values.push(phase_fraction(
            0.0,
            GIF_FRAME_PASS_SHARE,
            (index + 1) as f32 / frames as f32,
        ));
    }
    for sample in 0..conversion_samples {
        values.push(phase_fraction(
            GIF_FRAME_PASS_SHARE,
            1.0,
            (sample + 1) as f32 / conversion_samples as f32,
        ));
    }
    values
}

#[test]
fn the_gif_progress_never_goes_backwards_and_reaches_the_end_only_at_the_end() {
    let values = gif_progress_sequence(60, 20);

    assert!(
        values.windows(2).all(|pair| pair[1] >= pair[0]),
        "{values:?}"
    );
    assert!(values[0] < 0.05, "{}", values[0]);
    assert_eq!(values.last().copied(), Some(1.0));
    assert!(values[..values.len() - 1].iter().all(|value| *value < 1.0));
}

#[test]
fn the_gif_progress_advances_in_small_steps_through_the_conversion() {
    let values = gif_progress_sequence(60, 20);
    let biggest_step = values
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .fold(0.0_f32, f32::max);
    assert!(biggest_step < 0.05, "{biggest_step}");

    let during_conversion = values
        .iter()
        .filter(|value| **value > GIF_FRAME_PASS_SHARE && **value < 1.0)
        .count();
    assert!(during_conversion >= 10, "{during_conversion}");
}

#[test]
fn a_phase_fraction_stays_inside_its_own_band() {
    assert_eq!(phase_fraction(0.0, GIF_FRAME_PASS_SHARE, -1.0), 0.0);
    assert_eq!(phase_fraction(0.0, GIF_FRAME_PASS_SHARE, 2.0), 0.7);
    assert_eq!(phase_fraction(GIF_FRAME_PASS_SHARE, 1.0, 0.0), 0.7);
    assert_eq!(phase_fraction(GIF_FRAME_PASS_SHARE, 1.0, 1.0), 1.0);
}

#[test]
fn the_in_process_gif_encoder_leaves_room_for_the_flush() {
    let last_frame = phase_fraction(0.0, GIF_DIRECT_ENCODE_SHARE, 1.0);
    assert!(last_frame < 1.0, "{last_frame}");
    assert!(last_frame > GIF_FRAME_PASS_SHARE, "{last_frame}");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn ffmpeg_progress_lines_are_read_as_seconds() {
    assert_eq!(ffmpeg_progress_seconds("out_time_us=1500000"), Some(1.5));
    assert_eq!(ffmpeg_progress_seconds("out_time_ms=2000000"), Some(2.0));
    assert_eq!(ffmpeg_progress_seconds("out_time_us=N/A"), None);
    assert_eq!(ffmpeg_progress_seconds("frame=12"), None);
    assert_eq!(ffmpeg_progress_seconds("progress=end"), None);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn cancelling_during_gif_conversion_stops_the_process() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    let directory = tempfile::tempdir().unwrap();
    let ffmpeg = directory.path().join("ffmpeg");
    std::fs::write(
        &ffmpeg,
        "#!/bin/sh\nprintf 'out_time_us=500000\\n'\nexec sleep 30\n",
    )
    .unwrap();
    std::fs::set_permissions(&ffmpeg, std::fs::Permissions::from_mode(0o700)).unwrap();
    let cancelled = AtomicBool::new(false);
    let started = std::time::Instant::now();
    let result = convert_to_gif(
        &ffmpeg,
        &directory.path().join("input.mp4"),
        &directory.path().join("output.gif"),
        30,
        1.,
        &mut |_| cancelled.store(true, Ordering::Relaxed),
        &|| cancelled.load(Ordering::Relaxed),
    );
    assert!(result.unwrap_err().contains("cancelled"));
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}

#[test]
fn premultiplied_pixels_come_back_as_opaque_bgra() {
    let mut pixmap = Pixmap::new(1, 1).expect("pixmap");
    pixmap.fill(tiny_skia::Color::from_rgba8(10, 20, 30, 255));
    assert_eq!(to_bgra(&pixmap), vec![30, 20, 10, 255]);
}

#[test]
fn translucent_wallpaper_video_preview_matches_encoder_pixels() {
    let mut state = VideoEditorState::default();
    state.wallpaper.enabled = true;
    state.wallpaper.padding = 1.0;
    state.wallpaper.gradient = Some(serde_json::json!({
        "id": "translucent-test",
        "colors": ["#80402080", "#80402080"],
        "angle": 135.0,
    }));
    state.segments = vec![crate::windows::video_editor::model::Segment::spanning(1.0)];
    let mut engine = Engine::new(Config::new(1.0, 1.0, state));
    let mut video = Pixmap::new(1, 1).expect("video frame");
    video.fill(tiny_skia::Color::from_rgba8(10, 20, 30, 255));
    let frame = engine
        .render_frame(
            0.0,
            Frames {
                video: Some(video.as_ref()),
                camera: None,
            },
        )
        .expect("composed frame");
    let preview = crate::windows::video_editor::preview::to_render_image_opaque(&frame)
        .expect("preview image");
    assert_eq!(preview.size(0).width.0, 3);
    assert_eq!(preview.size(0).height.0, 3);

    let padding_pixel = &frame.data()[0..4];
    assert_eq!(padding_pixel, &[64, 32, 16, 128]);
    assert_eq!(&frame.data()[4 * 4..4 * 5], &[10, 20, 30, 255]);
    let preview_bytes = preview.as_bytes(0).expect("preview pixels");
    let exported = to_bgra(&frame);
    assert_eq!(&exported[0..4], &[16, 32, 64, 255]);
    assert_eq!(preview_bytes, exported);
}

#[test]
fn the_audio_offset_is_the_first_frame_in_media_units() {
    assert_eq!(audio_offset(0.0), 0);
    assert_eq!(audio_offset(1.0 / 60.0), 166_667);
}

#[test]
fn gif_dimensions_cap_the_width_and_keep_the_aspect() {
    let dimensions = gif_dimensions(1920, 1080, "original");
    assert_eq!((dimensions.width, dimensions.height), (1280, 720));

    let hd = gif_dimensions(1920, 1080, "1080p");
    assert_eq!((hd.width, hd.height), (1920, 1080));

    let small = gif_dimensions(640, 480, "1080p");
    assert_eq!((small.width, small.height), (640, 480));
}

#[test]
fn an_export_with_no_recording_fails_before_writing_anything() {
    let output = crate::util::test_paths::unique_temp("poratake-export-test.gif");
    let _ = std::fs::remove_file(&output);
    let mut state = VideoEditorState::default();
    state.export_settings.format = "gif".into();
    let error = run(
        Request {
            project: crate::util::test_paths::unique_temp("poratake-missing.poratake"),
            output: output.clone(),
            state,
        },
        &mut |_| {},
        &|| false,
    )
    .unwrap_err();
    assert!(error.contains("decoded"), "{error}");
    assert!(!output.exists());
}

#[test]
fn default_output_path_matches_selected_format() {
    let project = PathBuf::from("/tmp/sample.poratake");
    for (format, extension) in [
        ("mp4", "mp4"),
        ("webm", "webm"),
        ("gif", "gif"),
        ("webp", "webp"),
    ] {
        let mut state = VideoEditorState::default();
        state.export_settings.format = format.into();
        let output = default_output_path(&project, &state);
        assert_eq!(
            output.extension().and_then(|value| value.to_str()),
            Some(extension)
        );
    }
}

#[test]
fn webp_and_webm_missing_recording_fail_before_writing() {
    for (format, extension) in [("webp", "webp"), ("webm", "webm")] {
        let output = crate::util::test_paths::unique_temp(&format!(
            "poratake-export-missing-test.{extension}"
        ));
        let _ = std::fs::remove_file(&output);
        let mut state = VideoEditorState::default();
        state.export_settings.format = format.into();
        let error = run(
            Request {
                project: crate::util::test_paths::unique_temp("poratake-missing.poratake"),
                output: output.clone(),
                state,
            },
            &mut |_| {},
            &|| false,
        )
        .unwrap_err();
        assert!(error.contains("decoded"), "{error}");
        assert!(!output.exists());
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn cancelled_and_failed_exports_preserve_existing_destination_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let project = dir.path().join("source.poratake");
    std::fs::create_dir_all(&project).expect("project dir");
    let recording = project::recording_video_path(&project);
    let mut encoder = Encoder::create(
        &recording,
        Settings {
            width: 160,
            height: 120,
            frame_rate: 15,
            bitrate: 500_000,
            has_audio: false,
        },
    )
    .expect("create recording");
    let frame = vec![42u8; 160 * 120 * 4];
    for _ in 0..6 {
        encoder.write_frame(frame.clone()).expect("write frame");
    }
    encoder.finish().expect("finish recording");

    let sentinel = b"keep-existing-file";
    for (format, extension) in [
        ("mp4", "mp4"),
        ("gif", "gif"),
        ("webm", "webm"),
        ("webp", "webp"),
    ] {
        let output = dir.path().join(format!("existing.{extension}"));
        std::fs::write(&output, sentinel).expect("seed destination");
        let mut state = VideoEditorState::default();
        state.export_settings.format = format.into();
        state.export_settings.frame_rate = "15".into();
        let cancelled = std::sync::atomic::AtomicBool::new(false);
        let result = run(
            Request {
                project: project.clone(),
                output: output.clone(),
                state,
            },
            &mut |fraction| {
                if fraction > 0.0 {
                    cancelled.store(true, std::sync::atomic::Ordering::Release);
                }
            },
            &|| cancelled.load(std::sync::atomic::Ordering::Acquire),
        );
        let error = result.unwrap_err();
        assert!(error.contains("cancelled"), "{format}: {error}");
        assert_eq!(std::fs::read(&output).expect("read destination"), sentinel);
        let mut failed_state = VideoEditorState::default();
        failed_state.export_settings.format = format.into();
        let failed = run(
            Request {
                project: dir.path().join("missing.poratake"),
                output: output.clone(),
                state: failed_state,
            },
            &mut |_| {},
            &|| false,
        );
        assert!(failed.is_err(), "{format} should have failed");
        assert_eq!(std::fs::read(&output).expect("read destination"), sentinel);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .contains(".poratake-export-")
            })
            .collect();
        assert!(
            leftovers.is_empty(),
            "{format} left staging files: {leftovers:?}"
        );
    }
}
