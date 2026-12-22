use super::*;
use crate::editor::wallpaper::preset;

#[test]
fn a_blackout_redaction_paints_the_whole_region() {
    let mut canvas = RgbaImage::from_pixel(8, 8, image::Rgba([255, 255, 255, 255]));
    redact_region(&mut canvas, (2, 2, 4, 4), "blackout", 5.0, 1.0);
    assert_eq!(canvas.get_pixel(3, 3).0, [0, 0, 0, 255]);
    assert_eq!(canvas.get_pixel(0, 0).0, [255, 255, 255, 255]);
}

#[test]
fn screenshot_redactions_filter_earlier_annotations_in_order() {
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        60,
        40,
        image::Rgba([255, 255, 255, 255]),
    ));
    let shape = Annotation::Rectangle {
        id: "shape".into(),
        x: 16.,
        y: 10.,
        width: 2.,
        height: 20.,
        stroke: "#ff0000".into(),
        stroke_width: 1.,
        fill: Some("#ff0000".into()),
    };
    for style in ["blackout", "pixelate", "blur"] {
        let redact = Annotation::Redact {
            id: style.into(),
            x: 10.,
            y: 5.,
            width: 30.,
            height: 30.,
            style: style.into(),
            intensity: 5.,
        };
        let compose_order = |annotations: &[Annotation]| {
            compose(
                Some(&base),
                60,
                40,
                annotations,
                &WallpaperSettings::default(),
                1.,
            )
        };
        let filtered = compose_order(&[shape.clone(), redact.clone()]);
        let above = compose_order(&[redact, shape.clone()]);
        let filtered_pixel = filtered.get_pixel(17, 20).0;
        let above_pixel = above.get_pixel(17, 20).0;
        assert_eq!(above_pixel, [255, 0, 0, 255], "{style}");
        if style == "blackout" {
            assert_eq!(filtered_pixel, [0, 0, 0, 255]);
        } else {
            assert!(filtered_pixel[1] > 0, "{style}: {filtered_pixel:?}");
        }
    }
}

#[test]
fn overlapping_annotations_respect_composition_order() {
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        100,
        80,
        image::Rgba([64, 128, 192, 255]),
    ));
    let shape = Annotation::Rectangle {
        id: "shape".into(),
        x: 30.,
        y: 20.,
        width: 24.,
        height: 24.,
        stroke: "#ff00ff".into(),
        stroke_width: 1.,
        fill: Some("#ff00ff".into()),
    };
    let blur = Annotation::Redact {
        id: "blur".into(),
        x: 20.,
        y: 15.,
        width: 40.,
        height: 40.,
        style: "blur".into(),
        intensity: 2.,
    };
    let blackout = Annotation::Redact {
        id: "blackout".into(),
        x: 32.,
        y: 22.,
        width: 20.,
        height: 20.,
        style: "blackout".into(),
        intensity: 2.,
    };
    let highlight = Annotation::Highlight {
        id: "highlight".into(),
        points: vec![25., 30., 55., 30.],
        fill: "#ffff00".into(),
        opacity: 0.5,
        stroke_width: 10.,
    };
    for (annotations, expected, corner) in [
        (vec![shape.clone(), blur.clone()], [208, 31, 240, 255], None),
        (vec![blur, shape.clone()], [255, 0, 255, 255], None),
        (
            vec![shape.clone(), blackout.clone()],
            [0, 0, 0, 255],
            Some([0, 0, 0, 255]),
        ),
        (
            vec![blackout.clone(), shape.clone()],
            [255, 0, 255, 255],
            Some([255, 0, 255, 255]),
        ),
        (
            vec![highlight.clone(), shape.clone()],
            [255, 0, 255, 255],
            None,
        ),
        (vec![shape, highlight.clone()], [255, 0, 127, 255], None),
        (
            vec![highlight.clone(), blackout.clone()],
            [0, 0, 0, 255],
            None,
        ),
        (vec![blackout, highlight], [0, 0, 0, 255], None),
    ] {
        let output = compose(
            Some(&base),
            100,
            80,
            &annotations,
            &WallpaperSettings::default(),
            1.,
        );
        let actual = output.get_pixel(40, 30).0;
        assert!(
            actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
            "{annotations:?}: {actual:?} vs {expected:?}"
        );
        if let Some(expected) = corner {
            let actual = output.get_pixel(32, 22).0;
            assert!(
                actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
                "{annotations:?}: corner {actual:?} vs {expected:?}"
            );
        }
    }
}

#[test]
fn redactions_sample_the_composited_wallpaper_and_inset() {
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 80, |x, y| {
        if (30..70).contains(&x) && (20..60).contains(&y) {
            image::Rgba([220, 70, 90, 128])
        } else {
            image::Rgba([40, 120, 180, 255])
        }
    }));
    for (background, inset, x) in [(true, 0., 32.), (false, 8., 32.), (true, 8., -5.)] {
        let mut settings = WallpaperSettings::default();
        settings.set_gradient(background.then(|| preset("ocean").unwrap()));
        settings.padding = 12.;
        settings.inset = inset;
        let annotations = [
            Annotation::Rectangle {
                id: "before".into(),
                x: 37.,
                y: 26.,
                width: 16.,
                height: 16.,
                stroke: "#ff00ff".into(),
                stroke_width: 1.,
                fill: Some("#ff00ff".into()),
            },
            Annotation::Redact {
                id: "blur".into(),
                x,
                y: 22.,
                width: 40.,
                height: 30.,
                style: "blur".into(),
                intensity: 2.,
            },
        ];
        let unannotated = compose(Some(&base), 100, 80, &[], &settings, 1.);
        let mut expected = Canvas::from_pixmap(from_rgba(&unannotated).unwrap());
        let (_, (offset_x, offset_y, _, _)) =
            crate::editor::wallpaper::layout(&settings, 100., 80., 1., false);
        expected.translate(offset_x.round() as f32, offset_y.round() as f32);
        annotation_renderer::draw_all_screenshot(&mut expected, &annotations, 1.);
        let expected = to_rgba(expected.pixmap());
        let actual = compose(Some(&base), 100, 80, &annotations, &settings, 1.);
        let changed = actual
            .pixels()
            .zip(expected.pixels())
            .filter(|(actual, expected)| actual != expected)
            .count();
        assert_eq!(changed, 0, "background {background}, inset {inset}, x {x}");
    }
}

#[test]
fn occluded_backdrop_and_cached_pixmap_match_full_composition_exactly() {
    use base64::Engine;

    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(240, 180, |x, y| {
        image::Rgba([((x * 5) & 255) as u8, ((y * 7) & 255) as u8, 180, 255])
    }));
    let wall = RgbaImage::from_fn(320, 240, |x, y| {
        image::Rgba([
            ((x * 3) & 255) as u8,
            ((y * 11) & 255) as u8,
            ((x + y) & 255) as u8,
            255,
        ])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(wall)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let data_url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png.into_inner())
    );
    let (primary, opaque) = gradient::premultiply_dynamic_image(&base).unwrap();
    assert!(opaque);

    for (corners, shadow, inset, use_svg) in [
        (0.0, 0.0, 0.0, false),
        (24.0, 0.0, 0.0, false),
        (16.0, 50.0, 0.0, false),
        (12.0, 30.0, 10.0, false),
        (0.0, 0.0, 0.0, true),
        (20.0, 40.0, 0.0, true),
    ] {
        let mut settings = WallpaperSettings {
            padding: 40.0,
            corners,
            shadow,
            inset,
            ..WallpaperSettings::default()
        };
        if use_svg {
            settings.set_gradient(preset("violet-dune"));
        } else {
            settings.set_background_image(Some(data_url.clone()));
        }
        let occluded = compose_wallpaper(&primary, true, &settings, 1.0, None, false, 1.0);
        let full = compose_wallpaper(&primary, false, &settings, 1.0, None, false, 1.0);
        let w = full.width() as usize;
        for (idx, (a, b)) in occluded
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .zip(full.data().as_chunks::<4>().0.iter())
            .enumerate()
        {
            assert!(
                a.iter().zip(b.iter()).all(|(x, y)| x.abs_diff(*y) <= 1),
                "mismatch for corners={corners} shadow={shadow} inset={inset} svg={use_svg} at ({}, {}): occluded={a:?} vs full={b:?}",
                idx % w,
                idx / w
            );
        }

        let exported = compose(Some(&base), 240, 180, &[], &settings, 1.0);
        let inset_color = (inset > 0.0)
            .then(|| {
                crate::render::color_detection::dominant_inset_color(
                    primary.as_ref(),
                    crate::render::color_detection::ContentBounds::default(),
                )
            })
            .flatten();
        let ((w, h), _) = crate::editor::wallpaper::layout(&settings, 240.0, 180.0, 1.0, false);
        let (w, h) = (w.round() as u32, h.round() as u32);
        let a = render_backdrop(
            &settings,
            w,
            h,
            240.0,
            180.0,
            inset_color.clone(),
            &[],
            Some(&base),
            1.0,
            [24, 24, 27],
        )
        .unwrap();
        let b = render_backdrop_cached(
            &settings,
            w,
            h,
            240.0,
            180.0,
            inset_color,
            &[],
            Some(&base),
            Some((&primary, true)),
            None,
            1.0,
            [24, 24, 27],
            false,
            1.0,
        )
        .unwrap();
        let (uncached, cached) = (a.0.as_bytes(0).unwrap(), b.backdrop.as_bytes(0).unwrap());
        assert_eq!(uncached.len(), cached.len());
        assert!(
            uncached
                .iter()
                .zip(cached)
                .all(|(x, y)| x.abs_diff(*y) <= 1),
            "cached backdrop mismatch for corners={corners} shadow={shadow} inset={inset} svg={use_svg}"
        );
        assert_eq!(a.2, b.composite);
        if b.composite {
            let mut preview_rgba = b.backdrop.as_bytes(0).unwrap().to_vec();
            for pixel in preview_rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            assert!(
                preview_rgba
                    .iter()
                    .zip(exported.as_raw().iter())
                    .all(|(x, y)| x.abs_diff(*y) <= 1),
                "preview/export mismatch for corners={corners} shadow={shadow} inset={inset} svg={use_svg}"
            );
        }
    }
}

#[test]
fn screenshot_blur_matches_electron_over_wallpaper_and_inset() {
    use crate::editor::wallpaper::GradientOption;

    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 80, |x, y| {
        if (30..70).contains(&x) && (20..60).contains(&y) {
            image::Rgba([220, 70, 90, 128])
        } else {
            image::Rgba([40, 120, 180, 255])
        }
    }));
    let cases = [
        (
            true,
            0.,
            32.,
            [
                (32, [96, 99, 150, 255]),
                (40, [121, 90, 135, 255]),
                (50, [127, 87, 131, 255]),
                (71, [77, 106, 159, 255]),
            ],
        ),
        (
            false,
            8.,
            32.,
            [
                (32, [98, 104, 152, 255]),
                (40, [122, 97, 139, 255]),
                (50, [129, 95, 135, 255]),
                (71, [78, 109, 161, 255]),
            ],
        ),
        (
            true,
            8.,
            -5.,
            [
                (-5, [38, 115, 178, 255]),
                (0, [39, 118, 179, 255]),
                (26, [70, 112, 165, 255]),
                (34, [105, 103, 148, 255]),
            ],
        ),
    ];
    for (background, inset, x, samples) in cases {
        let mut settings = WallpaperSettings::default();
        settings.set_gradient(background.then(|| GradientOption {
            id: "solid".into(),
            colors: vec!["#2468ac".into()],
            angle: 0.,
        }));
        settings.padding = 12.;
        settings.inset = inset;
        let annotation = Annotation::Redact {
            id: "blur".into(),
            x,
            y: 22.,
            width: 40.,
            height: 30.,
            style: "blur".into(),
            intensity: 2.,
        };
        let actual = compose(Some(&base), 100, 80, &[annotation], &settings, 1.);
        let offset = (12. + inset) as i32;
        for (sample_x, expected) in samples {
            let pixel = actual
                .get_pixel((offset + sample_x) as u32, (offset + 37) as u32)
                .0;
            assert!(
                pixel.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 3),
                "background {background}, inset {inset}, x {sample_x}: {pixel:?} vs {expected:?}"
            );
        }
    }
}

#[test]
fn removing_a_redaction_does_not_clip_other_annotations() {
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        100,
        80,
        image::Rgba([40, 120, 180, 255]),
    ));
    let mut settings = WallpaperSettings::default();
    settings.set_gradient(preset("ocean"));
    settings.padding = 12.;
    let shape = Annotation::Rectangle {
        id: "edge".into(),
        x: -6.,
        y: 24.,
        width: 12.,
        height: 12.,
        stroke: "#ff00ff".into(),
        stroke_width: 1.,
        fill: Some("#ff00ff".into()),
    };
    let redact = Annotation::Redact {
        id: "redact".into(),
        x: 60.,
        y: 20.,
        width: 10.,
        height: 10.,
        style: "blackout".into(),
        intensity: 2.,
    };
    let without = compose(
        Some(&base),
        100,
        80,
        std::slice::from_ref(&shape),
        &settings,
        1.,
    );
    let with = compose(Some(&base), 100, 80, &[shape, redact], &settings, 1.);
    assert_eq!(without.get_pixel(9, 42).0, [255, 0, 255, 255]);
    assert_eq!(with.get_pixel(9, 42), without.get_pixel(9, 42));
}

#[test]
fn screenshot_pixelation_averages_fixed_size_blocks() {
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(30, 1, |x, _| {
        let red = match x {
            0..=7 => 10,
            8..=14 => 20,
            15..=22 => 30,
            _ => 40,
        };
        image::Rgba([red, 0, 0, 255])
    }));
    let annotation = Annotation::Redact {
        id: "pixelate".into(),
        x: 0.,
        y: 0.,
        width: 30.,
        height: 1.,
        style: "pixelate".into(),
        intensity: 5.,
    };
    let actual = compose(
        Some(&base),
        30,
        1,
        &[annotation],
        &WallpaperSettings::default(),
        1.,
    );
    for x in 0..30 {
        let expected = match x {
            0..=7 => 10,
            8..=15 => 21,
            16..=23 => 31,
            _ => 40,
        };
        assert_eq!(actual.get_pixel(x, 0).0, [expected, 0, 0, 255], "x={x}");
    }
}

#[test]
fn screenshot_pixelation_matches_electron_with_alpha_clipping_and_scale() {
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(30, 2, |x, y| {
        let red = match x {
            0..=7 => 10,
            8..=14 => 20,
            15..=22 => 30,
            _ => 40,
        };
        image::Rgba([
            red,
            if y == 0 { 100 } else { 200 },
            60,
            if x % 3 == 0 { 128 } else { 255 },
        ])
    }));
    for (start, scale, samples) in [
        (
            0.,
            1.,
            vec![
                (0, [10, 150, 60, 207]),
                (8, [21, 150, 60, 207]),
                (16, [31, 150, 59, 223]),
                (24, [40, 150, 60, 213]),
            ],
        ),
        (
            -3.,
            1.,
            vec![
                (0, [10, 150, 60, 207]),
                (8, [21, 150, 60, 207]),
                (16, [31, 150, 59, 223]),
                (24, [40, 150, 60, 213]),
                (27, [40, 100, 60, 128]),
                (29, [40, 100, 60, 255]),
            ],
        ),
        (
            0.,
            2.,
            vec![(0, [16, 150, 60, 207]), (16, [35, 150, 61, 219])],
        ),
    ] {
        let annotation = Annotation::Redact {
            id: "pixelate".into(),
            x: start,
            y: 0.,
            width: 30.,
            height: 2.,
            style: "pixelate".into(),
            intensity: 5.,
        };
        let actual = compose(
            Some(&base),
            30,
            2,
            &[annotation],
            &WallpaperSettings::default(),
            scale,
        );
        for (x, expected) in samples {
            let pixel = actual.get_pixel(x, 0).0;
            assert!(
                pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
                "x={x}, start={start}, scale={scale}: {pixel:?} vs {expected:?}"
            );
        }
    }
}

#[test]
fn shadow_strength_follows_the_renderer_curve() {
    assert!(image_shadow(0.0).is_none());
    let shadow = image_shadow(100.0).expect("shadow");
    assert_eq!(shadow.blur, 50.0);
    assert_eq!(shadow.offset_y, 15.0);
    assert!((shadow.color.alpha() - 0.5).abs() < 0.01);
}
