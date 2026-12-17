use super::*;
use crate::editor::wallpaper::preset;

#[test]
fn pure_background_cache_evicts_stale_sizes_on_resize() {
    let mut cache = PureBackgroundCache::new();
    let settings = WallpaperSettings {
        gradient: preset("crimson-wave"),
        ..Default::default()
    };
    for step in 0..30u32 {
        let width = 64 + step * 2;
        let height = 48 + step * 2;
        let key = pure_background_key(&settings, width, height, 0.0);
        let pixmap = Arc::new(Pixmap::new(width, height).unwrap());
        cache.insert(key, pixmap);
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.bytes, (width * height * 4) as usize);
    }
    let noise_key = pure_background_key(&settings, 122, 106, 40.0);
    cache.insert(noise_key, Arc::new(Pixmap::new(122, 106).unwrap()));
    assert_eq!(cache.entries.len(), 2);
    cache.clear();
    assert_eq!(cache.entries.len(), 0);
    assert_eq!(cache.bytes, 0);
}

#[test]
fn blurred_translucent_background_keeps_its_alpha() {
    for alpha in [0, 64, 128, 255] {
        let settings = WallpaperSettings {
            gradient: Some(crate::editor::wallpaper::GradientOption {
                id: "test".into(),
                colors: vec![format!("#204060{alpha:02x}"), format!("#e0c080{alpha:02x}")],
                angle: 0.,
            }),
            background_blur: 40.,
            ..Default::default()
        };
        let mut canvas = Canvas::new(64, 64).unwrap();
        paint_backdrop(&mut canvas, &settings, 64., 64.);
        assert!(canvas
            .pixmap()
            .pixels()
            .iter()
            .all(|pixel| pixel.alpha() <= alpha));
        assert_eq!(canvas.pixmap().pixel(32, 32).unwrap().alpha(), alpha);
        if alpha == 128 {
            let mut sharp = Canvas::new(64, 64).unwrap();
            let mut unblurred_settings = settings.clone();
            unblurred_settings.background_blur = 0.;
            paint_backdrop(&mut sharp, &unblurred_settings, 64., 64.);
            assert_ne!(canvas.pixmap().data(), sharp.pixmap().data());
        }
    }
}

#[test]
fn blurred_image_background_uses_expanded_cover_geometry() {
    use base64::Engine;

    let source = RgbaImage::from_fn(64, 48, |x, y| {
        let shade = if (x / 16 + y / 16) % 2 == 0 { 0 } else { 255 };
        image::Rgba([shade, shade, shade, 255])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(source)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let settings = WallpaperSettings {
        background_image: Some(format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes.into_inner())
        )),
        background_blur: 40.,
        ..Default::default()
    };
    let mut canvas = Canvas::new(320, 180).unwrap();
    paint_backdrop(&mut canvas, &settings, 320., 180.);
    for (x, y, expected) in [(40, 0, 47), (80, 0, 210), (40, 90, 210), (80, 90, 42)] {
        let actual = canvas.pixmap().pixel(x, y).unwrap().red();
        assert!(
            actual.abs_diff(expected) <= 8,
            "{x},{y}: {actual} vs {expected}"
        );
    }
}

#[test]
fn image_wallpaper_scaling_matches_high_quality_canvas_samples() {
    use base64::Engine;

    let source = RgbaImage::from_fn(64, 48, |x, y| {
        image::Rgba([
            ((x * 37 + y * 3) % 256) as u8,
            ((y * 53 + x * 5) % 256) as u8,
            ((x * 11 + y * 7) % 256) as u8,
            ((x * 19 + y * 17) % 256) as u8,
        ])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(source)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let settings = WallpaperSettings {
        background_image: Some(format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes.into_inner())
        )),
        ..Default::default()
    };
    let mut canvas = Canvas::new(320, 180).unwrap();
    canvas.translate(-40., -40.);
    paint_background_source(&mut canvas, &settings, 400., 260.);
    let output = to_rgba(canvas.pixmap());
    for (x, y, expected) in [
        (40, 0, [240, 34, 202, 135]),
        (100, 30, [89, 84, 84, 143]),
        (160, 90, [222, 131, 98, 244]),
        (120, 120, [200, 94, 219, 193]),
    ] {
        let actual = output.get_pixel(x, y).0;
        assert!(
            actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 4),
            "{x},{y}: {actual:?} vs {expected:?}"
        );
    }
}

#[test]
fn source_canvas_matches_drawing_onto_an_empty_canvas() {
    let (width, height) = (256, 64);
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([(x * 37) as u8, (y * 51) as u8, (x ^ y) as u8, x as u8])
    }));
    let source = from_dynamic_image(&base).unwrap();
    let annotation = Annotation::Rectangle {
        id: "overlay".into(),
        x: 72.5,
        y: 14.25,
        width: 108.5,
        height: 25.25,
        stroke: "#da243b".into(),
        stroke_width: 2.0,
        fill: Some("#2a859b80".into()),
    };
    for annotations in [&[][..], std::slice::from_ref(&annotation)] {
        let mut previous = Canvas::new(width, height).unwrap();
        previous.draw_pixmap(source.as_ref(), 0.0, 0.0, width as f32, height as f32);
        annotation_renderer::draw_all_screenshot(&mut previous, annotations, 1.0);
        let actual = compose_with_layers(
            Some(&base),
            width,
            height,
            annotations,
            &WallpaperSettings::default(),
            &[],
            1.0,
        );
        assert_eq!(actual, to_rgba(previous.pixmap()));
    }
}

#[test]
fn borrowed_border_samples_match_premultiplied_images() {
    use crate::render::color_detection;

    for border_alpha in [0, 1, 127, 128, 254, 255] {
        for content_alpha in [127, 128, 199, 255] {
            let source = RgbaImage::from_fn(56, 64, |x, y| {
                if (17..36).contains(&x) && (19..39).contains(&y) {
                    image::Rgba([42, 111, 183, content_alpha])
                } else {
                    image::Rgba([181, 182, 183, border_alpha])
                }
            });
            let old_pixmap = from_rgba(&source).unwrap();
            let borrowed = balance_bounds(&source);
            assert_eq!(
                borrowed,
                balance_pixmap(old_pixmap.as_ref()),
                "border alpha {border_alpha}, content alpha {content_alpha}",
            );
            for crop in [
                color_detection::ContentBounds::default(),
                color_detection::ContentBounds {
                    top: 19,
                    right: 20,
                    bottom: 25,
                    left: 17,
                },
            ] {
                assert_eq!(
                    color_detection::dominant_inset_color_rgba(&source, crop),
                    color_detection::dominant_inset_color(old_pixmap.as_ref(), crop),
                    "border alpha {border_alpha}, content alpha {content_alpha}, crop {crop:?}",
                );
            }
            if border_alpha == 255 && content_alpha == 255 {
                assert_eq!(
                    borrowed.unwrap(),
                    crate::render::color_detection::ContentBounds {
                        top: 9,
                        right: 10,
                        bottom: 15,
                        left: 7,
                    }
                );
            }
        }
    }
}

#[test]
fn converts_dynamic_rgba_and_rgb_sources_identically() {
    let rgba = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(256, 1, |x, _| {
        image::Rgba([x as u8, 255 - x as u8, 80, x as u8])
    }));
    let rgb = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(256, 1, |x, _| {
        image::Rgb([x as u8, 255 - x as u8, 80])
    }));
    for source in [rgba, rgb] {
        let actual = from_dynamic_image(&source).unwrap();
        let expected = from_rgba(&source.to_rgba8()).unwrap();
        assert_eq!(actual.data(), expected.data());
    }
}

#[test]
fn tiled_preview_shadow_matches_the_full_rasterizer() {
    let cases = (0..40u32).map(|index| {
        (
            1 + (index * 103) % 900,
            1 + (index * 137) % 600,
            ((index * 47) % 401) as f32,
            [1.0, 10.0, 50.0, 100.0, 200.0, 300.0][index as usize % 6],
            (index * 11) % 60,
        )
    });
    for (width, height, radius, strength, padding) in [
        (640, 360, 24.0, 50.0, 40),
        (1170, 452, 279.0, 100.0, 13),
        (15_534, 10, 0.0, 300.0, 13),
    ]
    .into_iter()
    .chain(cases)
    {
        let shadow = image_shadow(strength).unwrap();
        let mut expected = Canvas::new(width + padding * 2, height + padding * 2).unwrap();
        let mut actual = Canvas::new(width + padding * 2, height + padding * 2).unwrap();
        let background = Color::from_rgba8(36, 104, 172, 255);
        expected.fill_all(background);
        actual.fill_all(background);
        let path = rounded_rect_path(
            padding as f32,
            padding as f32,
            width as f32,
            height as f32,
            radius,
        )
        .unwrap();
        expected.set_shadow(Some(shadow));
        expected.fill_path(&path, Color::WHITE, FillRule::Winding);
        paint_rounded_shadow(
            &mut actual,
            (padding as f32, padding as f32, width as f32, height as f32),
            radius,
            shadow,
            Color::WHITE,
        )
        .unwrap();
        assert!(
            expected
                .pixmap()
                .data()
                .iter()
                .zip(actual.pixmap().data())
                .all(|(expected, actual)| expected.abs_diff(*actual) <= 2),
            "{width}x{height}, radius {radius}, shadow {strength}, padding {padding}"
        );
    }
}

#[test]
fn large_screenshot_shadows_survive_export_and_png_reopen() {
    for (horizontal, radius) in [(true, 0.0), (false, 0.0), (true, 24.0), (false, 24.0)] {
        let settings = WallpaperSettings {
            padding: 40.0,
            corners: radius,
            shadow: 50.0,
            ..WallpaperSettings::default()
        };
        let (width, height) = if horizontal {
            (17_000, 100)
        } else {
            (100, 17_000)
        };
        let (reference_width, reference_height) = if horizontal {
            (1_200, 100)
        } else {
            (100, 1_200)
        };
        let make_image = |width, height| {
            image::DynamicImage::ImageRgba8(RgbaImage::from_fn(width, height, |x, y| {
                image::Rgba([
                    200,
                    30,
                    60,
                    if (x / 20 + y / 20) % 3 == 0 { 128 } else { 255 },
                ])
            }))
        };
        let mut reference = Canvas::new(reference_width + 80, reference_height + 80).unwrap();
        let path = rounded_rect_path(
            40.0,
            40.0,
            reference_width as f32,
            reference_height as f32,
            radius as f32,
        )
        .unwrap();
        reference.set_shadow(image_shadow(settings.shadow));
        reference.fill_path(&path, Color::WHITE, FillRule::Winding);
        let reference = to_rgba(reference.pixmap());
        let base = make_image(width, height);
        let output = compose(Some(&base), width, height, &[], &settings, 1.0);
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(output.clone())
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let reopened = image::load_from_memory(png.get_ref()).unwrap().to_rgba8();
        assert_eq!(reopened, output);
        let (_, tiles, composite) = render_backdrop(
            &settings,
            output.width(),
            output.height(),
            f64::from(width),
            f64::from(height),
            None,
            &[],
            Some(&base),
            1.0,
            [24, 24, 27],
        )
        .unwrap();
        assert!(composite);
        assert!(!tiles.is_empty());
        let mut preview = RgbaImage::new(output.width(), output.height());
        for tile in tiles {
            let mut pixels = tile.image.as_bytes(0).unwrap().to_vec();
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            let size = tile.image.size(0);
            let pixels =
                RgbaImage::from_raw(size.width.into(), size.height.into(), pixels).unwrap();
            let interior = image::imageops::crop_imm(
                &pixels,
                tile.inset_x,
                tile.inset_y,
                tile.width,
                tile.height,
            );
            image::imageops::replace(
                &mut preview,
                &interior.to_image(),
                tile.x.into(),
                tile.y.into(),
            );
        }
        let mut expected = RgbaImage::from_pixel(
            output.width(),
            output.height(),
            image::Rgba([24, 24, 27, 255]),
        );
        image::imageops::overlay(&mut expected, &reopened, 0, 0);
        for y in 0..output.height() {
            for x in 0..output.width() {
                let near_left = (40..40 + radius as u32 + 2).contains(&x);
                let near_right = (40 + width - radius as u32 - 2..40 + width).contains(&x);
                let near_top = (40..40 + radius as u32 + 2).contains(&y);
                let near_bottom = (40 + height - radius as u32 - 2..40 + height).contains(&y);
                let tolerance =
                    if radius > 0.0 && (near_left || near_right) && (near_top || near_bottom) {
                        3
                    } else {
                        2
                    };
                assert!(
                    preview
                        .get_pixel(x, y)
                        .0
                        .iter()
                        .zip(expected.get_pixel(x, y).0)
                        .all(|(actual, expected)| actual.abs_diff(expected) <= tolerance),
                    "preview differs at {x},{y}, horizontal {horizontal}, radius {radius}: {:?} vs {:?}",
                    preview.get_pixel(x, y).0,
                    expected.get_pixel(x, y).0
                );
            }
        }
        let center = if horizontal {
            (output.width() / 2, 35)
        } else {
            (35, output.height() / 2)
        };
        assert!(output.get_pixel(center.0, center.1).0[3] > 0);
        for cross in 0..40 {
            let (actual, expected) = if horizontal {
                ((output.width() / 2, cross), (reference.width() / 2, cross))
            } else {
                (
                    (cross, output.height() / 2),
                    (cross, reference.height() / 2),
                )
            };
            assert!(
                output
                    .get_pixel(actual.0, actual.1)
                    .0
                    .iter()
                    .zip(reference.get_pixel(expected.0, expected.1).0)
                    .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                "middle shadow differs, horizontal {horizontal}, radius {radius}, {cross}"
            );
        }
        for cross in 0..180 {
            for distance in 0..200 {
                let points = if horizontal {
                    [
                        ((distance, cross), (distance, cross)),
                        (
                            (output.width() - 1 - distance, cross),
                            (reference.width() - 1 - distance, cross),
                        ),
                    ]
                } else {
                    [
                        ((cross, distance), (cross, distance)),
                        (
                            (cross, output.height() - 1 - distance),
                            (cross, reference.height() - 1 - distance),
                        ),
                    ]
                };
                for (actual, expected) in points {
                    if (40..40 + width).contains(&actual.0) && (40..40 + height).contains(&actual.1)
                    {
                        continue;
                    }
                    assert!(
                        output
                            .get_pixel(actual.0, actual.1)
                            .0
                            .iter()
                            .zip(reference.get_pixel(expected.0, expected.1).0)
                            .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                        "horizontal {horizontal}, {actual:?}, {expected:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn large_inset_and_framed_shadows_match_smaller_exports() {
    for (style, inset, corners, shadow, horizontal) in [
        ("none", 6.0, 0.0, 50.0, true),
        ("none", 6.0, 0.0, 50.0, false),
        ("none", 6.0, 24.0, 50.0, true),
        ("none", 6.0, 24.0, 50.0, false),
        ("windows-dark", 0.0, 0.0, 50.0, true),
        ("windows-dark", 0.0, 0.0, 50.0, false),
        ("macos-light", 0.0, 0.0, 50.0, true),
        ("macos-light", 0.0, 0.0, 50.0, false),
        ("windows-dark", 0.0, 0.0, 0.0, true),
        ("windows-dark", 0.0, 0.0, 0.0, false),
    ] {
        let mut settings = WallpaperSettings {
            padding: 40.0,
            shadow,
            inset,
            corners,
            ..WallpaperSettings::default()
        };
        settings.window_frame.style = style.into();
        let (width, height) = if horizontal {
            (17_000, 100)
        } else {
            (100, 17_000)
        };
        let (reference_width, reference_height) = if horizontal {
            (1_200, 100)
        } else {
            (100, 1_200)
        };
        let make_image = |width, height| {
            image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
                width,
                height,
                image::Rgba([200, 30, 60, 255]),
            ))
        };
        let source = make_image(width, height);
        let output = compose(Some(&source), width, height, &[], &settings, 1.0);
        let title_height = crate::render::window_frame::title_bar_height(style, 1.0) as u32;
        let mut reference = Canvas::new(
            reference_width + 80 + inset as u32 * 2,
            reference_height + title_height + 80 + inset as u32 * 2,
        )
        .unwrap();
        let radius = if style == "none" {
            corners as f32
        } else {
            crate::render::window_frame::corner_radius(style) as f32
        };
        let path = rounded_rect_path(
            40.0,
            40.0,
            reference_width as f32 + inset as f32 * 2.0,
            (reference_height + title_height) as f32 + inset as f32 * 2.0,
            radius,
        )
        .unwrap();
        reference.set_shadow(image_shadow(settings.shadow));
        reference.fill_path(&path, Color::WHITE, FillRule::Winding);
        let reference = to_rgba(reference.pixmap());
        let shadow_y = 35;
        if shadow > 0.0 {
            assert!(reference.get_pixel(reference.width() / 2, shadow_y).0[3] > 0);
            assert!(
                output.get_pixel(output.width() / 2, shadow_y).0[3] > 0,
                "missing shadow for {style}, inset {inset}, horizontal {horizontal}"
            );
        }
        for y in 0..shadow_y + 1 {
            assert!(
                output
                    .get_pixel(output.width() / 2, y)
                    .0
                    .iter()
                    .zip(reference.get_pixel(reference.width() / 2, y).0)
                    .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                "shadow differs for {style}, inset {inset}, horizontal {horizontal}, y {y}"
            );
        }
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(output.clone())
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        assert_eq!(
            image::load_from_memory(png.get_ref()).unwrap().to_rgba8(),
            output
        );
        let inset_color = if inset > 0.0 {
            let pixels = from_rgba(&source.to_rgba8()).unwrap();
            crate::render::color_detection::dominant_inset_color(
                pixels.as_ref(),
                crate::render::color_detection::ContentBounds::default(),
            )
        } else {
            None
        };
        assert_eq!(inset_color.is_some(), inset > 0.0);
        let (preview, tiles, composite) = render_backdrop(
            &settings,
            output.width(),
            output.height(),
            f64::from(width),
            f64::from(height),
            inset_color,
            &[],
            Some(&source),
            1.0,
            [24, 24, 27],
        )
        .unwrap();
        let mut pixels = preview.as_bytes(0).unwrap().to_vec();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let pixels = RgbaImage::from_raw(output.width(), output.height(), pixels).unwrap();
        let mut actual = RgbaImage::from_pixel(
            output.width(),
            output.height(),
            image::Rgba([24, 24, 27, 255]),
        );
        image::imageops::overlay(&mut actual, &pixels, 0, 0);
        let mut expected = RgbaImage::from_pixel(
            output.width(),
            output.height(),
            image::Rgba([24, 24, 27, 255]),
        );
        image::imageops::overlay(&mut expected, &output, 0, 0);
        assert!(composite);
        assert!(!tiles.is_empty());
        for (x, y) in [
            (40, 40),
            (45, 45),
            (55, 42),
            (42, 55),
            (output.width() - 41, 40),
            (40, output.height() - 41),
            (output.width() - 41, output.height() - 41),
        ] {
            let tile = tiles
                .iter()
                .find(|tile| {
                    (tile.x..tile.x + tile.width).contains(&x)
                        && (tile.y..tile.y + tile.height).contains(&y)
                })
                .unwrap();
            let bytes = tile.image.as_bytes(0).unwrap();
            let stride = u32::from(tile.image.size(0).width);
            let offset =
                (((y - tile.y + tile.inset_y) * stride + x - tile.x + tile.inset_x) * 4) as usize;
            let pixel = [
                bytes[offset + 2],
                bytes[offset + 1],
                bytes[offset],
                bytes[offset + 3],
            ];
            assert!(pixel
                .iter()
                .zip(expected.get_pixel(x, y).0)
                .all(|(actual, expected)| actual.abs_diff(expected) <= 2));
        }
        for y in 0..shadow_y + 1 {
            let x = output.width() / 2;
            assert!(
                actual
                    .get_pixel(x, y)
                    .0
                    .iter()
                    .zip(expected.get_pixel(x, y).0)
                    .all(|(actual, expected)| actual.abs_diff(expected) <= 2),
                "preview shadow differs for {style}, inset {inset}, horizontal {horizontal}, y {y}"
            );
        }
    }
}

#[test]
fn converts_premultiplied_pixels_across_all_alpha_values() {
    let source = RgbaImage::from_fn(256, 256, |x, y| {
        image::Rgba([x as u8, (255 - x) as u8, (x ^ y) as u8, y as u8])
    });
    let pixmap = from_rgba(&source).unwrap();
    let restored = to_rgba(&pixmap);
    for (original, actual) in source.pixels().zip(restored.pixels()) {
        let alpha = u32::from(original.0[3]);
        let mut expected = [0, 0, 0, original.0[3]];
        if alpha != 0 {
            for (channel, value) in original.0[..3].iter().enumerate() {
                let premultiplied = u32::from(*value) * alpha / 255;
                expected[channel] = ((premultiplied * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
        assert_eq!(actual.0, expected);
    }
}

#[test]
fn round_trips_rgba_through_a_pixmap() {
    let mut source = RgbaImage::new(2, 1);
    source.put_pixel(0, 0, image::Rgba([200, 100, 50, 255]));
    source.put_pixel(1, 0, image::Rgba([10, 20, 30, 128]));
    let pixmap = from_rgba(&source).expect("pixmap");
    let restored = to_rgba(&pixmap);
    assert_eq!(restored.get_pixel(0, 0).0, [200, 100, 50, 255]);
    let second = restored.get_pixel(1, 0).0;
    assert_eq!(second[3], 128);
    assert!((second[0] as i32 - 10).abs() <= 2, "{second:?}");
}

#[test]
fn composed_rgba_reuses_the_pixmap_storage_with_the_same_pixels() {
    let source = RgbaImage::from_raw(
        3,
        1,
        vec![200, 100, 50, 255, 10, 20, 30, 128, 40, 50, 60, 0],
    )
    .unwrap();
    let pixmap = from_rgba(&source).unwrap();
    let allocation = pixmap.data().as_ptr();
    let expected = to_rgba(&pixmap);
    let actual = into_rgba(pixmap);
    assert_eq!(actual.as_raw().as_ptr(), allocation);
    assert_eq!(actual, expected);
}

#[test]
fn wallpaper_grows_the_export_canvas() {
    let mut settings = WallpaperSettings::default();
    settings.set_gradient(preset("ocean"));
    settings.padding = 20.0;

    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        40,
        30,
        image::Rgba([255, 0, 0, 255]),
    ));
    let composed = compose(Some(&base), 40, 30, &[], &settings, 1.0);
    assert_eq!(composed.dimensions(), (80, 70));
    assert_eq!(composed.get_pixel(40, 35).0, [255, 0, 0, 255]);
    assert_ne!(composed.get_pixel(2, 2).0, [255, 0, 0, 255]);
}

#[test]
fn fitted_wallpaper_rasters_keep_the_composition_geometry() {
    let mut settings = WallpaperSettings::default();
    settings.set_gradient(preset("ocean"));
    settings.padding = 8.0;
    settings.corners = 4.0;
    settings.shadow = 20.0;
    let mut source = Pixmap::new(120, 80).unwrap();
    source.fill(Color::from_rgba8(200, 40, 50, 255));
    let full = compose_wallpaper(&source, true, &settings, 1.0, None, false, 1.0);
    let dimensions = (full.width(), full.height());
    let scale = preview_backdrop_scale(&settings, dimensions, &[], 0.5);
    let preview = compose_wallpaper(&source, true, &settings, 1.0, None, false, scale);
    assert_eq!((preview.width() * 2, preview.height() * 2), dimensions);
    assert_eq!(full.pixel(64, 48), preview.pixel(32, 24));
    assert_ne!(preview.pixel(0, 0), preview.pixel(32, 24));
    assert_eq!(preview_backdrop_scale(&settings, dimensions, &[], 1.0), 1.0);
    settings.noise = 1.0;
    assert_eq!(preview_backdrop_scale(&settings, dimensions, &[], 0.5), 1.0);
}

#[test]
fn translucent_wallpaper_keeps_its_alpha_in_the_saved_image() {
    use base64::Engine as _;

    let background = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        64,
        64,
        image::Rgba([32, 96, 160, 128]),
    ));
    let mut bytes = std::io::Cursor::new(Vec::new());
    background
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let source = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes.get_ref())
    );
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        100,
        80,
        image::Rgba([240, 80, 64, 255]),
    ));
    for scale in [1.25, 2.] {
        for image_background in [false, true] {
            let mut settings = WallpaperSettings::default();
            if image_background {
                settings.set_background_image(Some(source.clone()));
            } else {
                settings.set_gradient(Some(crate::editor::wallpaper::GradientOption {
                    id: "alpha-background".into(),
                    colors: vec!["#2060a080".into(), "#2060a080".into()],
                    angle: 0.,
                }));
            }
            settings.padding = 20.;
            let saved = compose(Some(&base), 100, 80, &[], &settings.for_scale(scale), scale);
            assert_eq!(saved.get_pixel(0, 0).0[3], 128);
        }
    }
}

#[test]
fn an_inactive_wallpaper_leaves_the_image_alone() {
    let base =
        image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 255])));
    let composed = compose(Some(&base), 8, 8, &[], &WallpaperSettings::default(), 1.0);
    assert_eq!(composed.dimensions(), (8, 8));
    assert_eq!(composed.get_pixel(4, 4).0, [1, 2, 3, 255]);
}
