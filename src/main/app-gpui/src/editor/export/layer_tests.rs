use super::*;
use crate::editor::wallpaper::preset;

#[test]
fn rounded_corners_clip_the_image() {
    let mut settings = WallpaperSettings::default();
    settings.set_gradient(preset("slate"));
    settings.padding = 10.0;
    settings.corners = 30.0;

    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        60,
        60,
        image::Rgba([255, 0, 0, 255]),
    ));
    let composed = compose(Some(&base), 60, 60, &[], &settings, 1.0);
    // The image's own corner is cut away, its centre is not.
    assert_ne!(composed.get_pixel(11, 11).0[0], 255);
    assert_eq!(composed.get_pixel(40, 40).0, [255, 0, 0, 255]);
}

#[test]
fn rounded_corners_clip_annotations_and_redactions() {
    let mut settings = WallpaperSettings::default();
    settings.set_gradient(preset("slate"));
    settings.padding = 10.0;
    settings.corners = 30.0;
    let annotations = vec![
        Annotation::Rectangle {
            id: "fill".into(),
            x: 0.0,
            y: 0.0,
            width: 60.0,
            height: 60.0,
            stroke: "#00ff00".into(),
            stroke_width: 1.0,
            fill: Some("#00ff00".into()),
        },
        Annotation::Redact {
            id: "blackout".into(),
            x: 0.0,
            y: 0.0,
            width: 24.0,
            height: 24.0,
            style: "blackout".into(),
            intensity: 5.0,
        },
    ];
    for alpha in [128, 255] {
        let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            60,
            60,
            image::Rgba([255, 0, 0, alpha]),
        ));
        let clean = compose(Some(&base), 60, 60, &[], &settings, 1.0);
        let annotated = compose(Some(&base), 60, 60, &annotations, &settings, 1.0);
        assert_eq!(annotated.get_pixel(10, 10), clean.get_pixel(10, 10));
        assert_eq!(annotated.get_pixel(30, 30).0, [0, 0, 0, 255]);
        assert_eq!(annotated.get_pixel(40, 40).0, [0, 255, 0, 255]);
    }
}

#[test]
fn an_attached_layer_widens_the_composition() {
    use crate::editor::layers::{Edge, ImageLayer};

    let attached = crate::util::test_paths::unique_temp("poratake-layer-test.png");
    let side = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        50,
        50,
        image::Rgba([0, 0, 255, 255]),
    ));
    side.save(&attached).expect("write");

    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        100,
        100,
        image::Rgba([255, 0, 0, 255]),
    ));
    let composed = compose_with_layers(
        Some(&base),
        100,
        100,
        &[],
        &WallpaperSettings::default(),
        &[ImageLayer {
            id: "a".into(),
            image_url: attached.to_string_lossy().to_string(),
            natural_width: 50.0,
            natural_height: 50.0,
            edge: Edge::Right,
        }],
        1.0,
    );

    // The side image is scaled to the capture's height and placed beside it.
    assert_eq!(composed.dimensions(), (200, 100));
    assert_eq!(composed.get_pixel(50, 50).0, [255, 0, 0, 255]);
    assert_eq!(composed.get_pixel(150, 50).0, [0, 0, 255, 255]);
    let _ = std::fs::remove_file(&attached);
}

#[test]
fn attached_images_each_keep_their_own_inset_without_padding() {
    use crate::editor::layers::{Edge, ImageLayer};

    let attached = crate::util::test_paths::unique_temp("poratake-inset-layer.png");
    let mut side = RgbaImage::from_pixel(60, 60, image::Rgba([20, 40, 200, 255]));
    side.put_pixel(30, 30, image::Rgba([240, 220, 20, 255]));
    side.put_pixel(0, 40, image::Rgba([240, 20, 40, 0]));
    side.save(&attached).unwrap();
    let mut base = RgbaImage::from_pixel(60, 60, image::Rgba([20, 180, 40, 255]));
    base.put_pixel(30, 30, image::Rgba([240, 20, 40, 255]));
    let base = image::DynamicImage::ImageRgba8(base);
    let settings = WallpaperSettings {
        inset: 6.0,
        ..WallpaperSettings::default()
    };
    let annotations = [
        Annotation::Rectangle {
            id: "inset-annotation".into(),
            x: 5.0,
            y: 5.0,
            width: 10.0,
            height: 10.0,
            stroke: "#ff00ff".into(),
            stroke_width: 1.0,
            fill: Some("#ff00ff".into()),
        },
        Annotation::Rectangle {
            id: "inset-edge-annotation".into(),
            x: 55.0,
            y: 20.0,
            width: 25.0,
            height: 10.0,
            stroke: "#ff00ff".into(),
            stroke_width: 1.0,
            fill: Some("#ff00ff".into()),
        },
    ];
    let output = compose_with_layers(
        Some(&base),
        60,
        60,
        &annotations,
        &settings,
        &[ImageLayer {
            id: "right".into(),
            image_url: attached.to_string_lossy().into_owned(),
            natural_width: 60.0,
            natural_height: 60.0,
            edge: Edge::Right,
        }],
        1.0,
    );
    assert_eq!(output.dimensions(), (144, 72));
    assert_eq!(output.get_pixel(2, 36).0, [20, 180, 40, 255]);
    assert_eq!(output.get_pixel(74, 50).0, [20, 40, 200, 255]);
    assert_eq!(output.get_pixel(36, 36).0, [240, 20, 40, 255]);
    assert_eq!(output.get_pixel(108, 36).0, [240, 220, 20, 255]);
    assert_eq!(output.get_pixel(78, 46).0, [20, 40, 200, 255]);
    assert_eq!(output.get_pixel(16, 16).0, [255, 0, 255, 255]);
    assert_eq!(output.get_pixel(8, 8).0, [20, 180, 40, 255]);
    assert_eq!(output.get_pixel(80, 31).0, [255, 0, 255, 255]);
    for (edge, dimensions, primary, layer) in [
        (Edge::Left, (144, 72), (74, 36), (2, 36)),
        (Edge::Top, (72, 144), (36, 74), (36, 2)),
        (Edge::Bottom, (72, 144), (36, 2), (36, 74)),
    ] {
        let output = compose_with_layers(
            Some(&base),
            60,
            60,
            &[],
            &settings,
            &[ImageLayer {
                id: "edge".into(),
                image_url: attached.to_string_lossy().into_owned(),
                natural_width: 60.0,
                natural_height: 60.0,
                edge,
            }],
            1.0,
        );
        assert_eq!(output.dimensions(), dimensions);
        assert_eq!(output.get_pixel(primary.0, primary.1).0, [20, 180, 40, 255]);
        assert_eq!(output.get_pixel(layer.0, layer.1).0, [20, 40, 200, 255]);
    }
    let _ = std::fs::remove_file(&attached);
}

#[test]
fn attached_images_each_keep_their_own_rounded_corners() {
    use crate::editor::layers::{Edge, ImageLayer};
    use crate::editor::wallpaper::GradientOption;

    let attached = crate::util::test_paths::unique_temp("poratake-rounded-layer.png");
    RgbaImage::from_pixel(60, 60, image::Rgba([0, 0, 255, 255]))
        .save(&attached)
        .unwrap();
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        60,
        60,
        image::Rgba([255, 0, 0, 255]),
    ));
    let settings = WallpaperSettings {
        gradient: Some(GradientOption {
            id: "solid".into(),
            colors: vec!["#2468ac".into()],
            angle: 0.0,
        }),
        padding: 10.0,
        spacing: 20.0,
        corners: 20.0,
        ..WallpaperSettings::default()
    };
    let output = compose_with_layers(
        Some(&base),
        60,
        60,
        &[],
        &settings,
        &[ImageLayer {
            id: "right".into(),
            image_url: attached.to_string_lossy().to_string(),
            natural_width: 60.0,
            natural_height: 60.0,
            edge: Edge::Right,
        }],
        1.0,
    );
    let _ = std::fs::remove_file(&attached);
    assert_eq!(output.dimensions(), (160, 80));
    assert_eq!(output.get_pixel(40, 40).0, [255, 0, 0, 255]);
    assert_eq!(output.get_pixel(120, 40).0, [0, 0, 255, 255]);
    assert_eq!(output.get_pixel(69, 10).0, [36, 104, 172, 255]);
    assert_eq!(output.get_pixel(90, 10).0, [36, 104, 172, 255]);
}

#[test]
fn annotations_remain_above_attached_images_and_shadows() {
    use crate::editor::layers::{Edge, ImageLayer};
    use crate::editor::wallpaper::GradientOption;

    let attached = crate::util::test_paths::unique_temp("poratake-annotation-layer.png");
    RgbaImage::from_pixel(60, 60, image::Rgba([0, 0, 255, 255]))
        .save(&attached)
        .unwrap();
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        60,
        60,
        image::Rgba([255, 0, 0, 255]),
    ));
    let settings = WallpaperSettings {
        gradient: Some(GradientOption {
            id: "solid".into(),
            colors: vec!["#2468ac".into()],
            angle: 0.0,
        }),
        padding: 20.0,
        shadow: 50.0,
        ..WallpaperSettings::default()
    };
    let annotations = [Annotation::Rectangle {
        id: "edge".into(),
        x: 50.0,
        y: 20.0,
        width: 20.0,
        height: 20.0,
        stroke: "#ff00ff".into(),
        stroke_width: 1.0,
        fill: Some("#ff00ff".into()),
    }];
    let layer = ImageLayer {
        id: "right".into(),
        image_url: attached.to_string_lossy().to_string(),
        natural_width: 60.0,
        natural_height: 60.0,
        edge: Edge::Right,
    };
    let output = compose_with_layers(
        Some(&base),
        60,
        60,
        &annotations,
        &settings,
        std::slice::from_ref(&layer),
        1.0,
    );
    let plain = compose_with_layers(
        Some(&base),
        60,
        60,
        &annotations,
        &WallpaperSettings::default(),
        std::slice::from_ref(&layer),
        1.0,
    );
    let _ = std::fs::remove_file(&attached);
    assert_eq!(output.get_pixel(78, 50).0, [255, 0, 255, 255]);
    assert_eq!(output.get_pixel(85, 50).0, [255, 0, 255, 255]);
    assert_eq!(output.get_pixel(95, 50).0, [0, 0, 255, 255]);
    assert_eq!(plain.get_pixel(58, 30).0, [255, 0, 255, 255]);
    assert_eq!(plain.get_pixel(65, 30).0, [255, 0, 255, 255]);
    assert_eq!(plain.get_pixel(75, 30).0, [0, 0, 255, 255]);
}

#[test]
fn composite_tiles_reconstruct_a_two_dimensional_translucent_image() {
    let source = RgbaImage::from_fn(19, 19, |x, y| {
        image::Rgba([
            (x * 11) as u8,
            (y * 11) as u8,
            96,
            if (x + y) % 2 == 0 { 128 } else { 255 },
        ])
    });
    let composite = from_rgba(&source).unwrap();
    let tiles = composite_tiles(&composite, [240, 240, 240], 8).unwrap();
    assert_eq!(tiles.len(), 9);
    assert_eq!(
        (
            tiles[4].x,
            tiles[4].y,
            tiles[4].width,
            tiles[4].height,
            tiles[4].inset_x,
            tiles[4].inset_y
        ),
        (
            8,
            8,
            8,
            8,
            crate::editor::image_tiles::TILE_OVERLAP,
            crate::editor::image_tiles::TILE_OVERLAP
        )
    );
    let mut expected = composite.clone();
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(240, 240, 240, 255);
    paint.blend_mode = tiny_skia::BlendMode::DestinationOver;
    expected.fill_rect(
        tiny_skia::Rect::from_xywh(0., 0., 19., 19.).unwrap(),
        &paint,
        tiny_skia::Transform::identity(),
        None,
    );
    let expected = to_rgba(&expected);
    let mut assembled = RgbaImage::new(19, 19);
    for tile in tiles {
        let bytes = tile.image.as_bytes(0).unwrap();
        let stride = u32::from(tile.image.size(0).width) as usize * 4;
        for y in 0..tile.height {
            for x in 0..tile.width {
                let index = (y + tile.inset_y) as usize * stride + (x + tile.inset_x) as usize * 4;
                assembled.put_pixel(
                    tile.x + x,
                    tile.y + y,
                    image::Rgba([
                        bytes[index + 2],
                        bytes[index + 1],
                        bytes[index],
                        bytes[index + 3],
                    ]),
                );
            }
        }
    }
    assert_eq!(assembled, expected);
}

#[test]
fn zero_padding_keeps_corner_and_shadow_effects() {
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        60,
        60,
        image::Rgba([255, 0, 0, 255]),
    ));
    let settings = WallpaperSettings {
        corners: 20.0,
        ..WallpaperSettings::default()
    };
    let rounded = compose(Some(&base), 60, 60, &[], &settings, 1.0);
    assert_eq!(rounded.dimensions(), (60, 60));
    assert_eq!(rounded.get_pixel(0, 0).0, [0, 0, 0, 0]);
    assert_eq!(rounded.get_pixel(30, 30).0, [255, 0, 0, 255]);

    let attached = crate::util::test_paths::unique_temp("poratake-zero-padding-layer.png");
    RgbaImage::from_pixel(60, 60, image::Rgba([0, 0, 255, 255]))
        .save(&attached)
        .unwrap();
    let layered = compose_with_layers(
        Some(&base),
        60,
        60,
        &[],
        &settings,
        &[crate::editor::layers::ImageLayer {
            id: "right".into(),
            image_url: attached.to_string_lossy().into_owned(),
            natural_width: 60.0,
            natural_height: 60.0,
            edge: crate::editor::layers::Edge::Right,
        }],
        1.0,
    );
    let _ = std::fs::remove_file(&attached);
    assert_eq!(layered.dimensions(), (120, 60));
    assert_eq!(layered.get_pixel(59, 0).0, [0, 0, 0, 0]);
    assert_eq!(layered.get_pixel(60, 0).0, [0, 0, 0, 0]);
    assert_eq!(layered.get_pixel(90, 30).0, [0, 0, 255, 255]);

    let transparent =
        image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(60, 60, image::Rgba([0, 0, 0, 0])));
    let settings = WallpaperSettings {
        shadow: 50.0,
        ..WallpaperSettings::default()
    };
    let shadowed = compose(Some(&transparent), 60, 60, &[], &settings, 1.0);
    assert_eq!(shadowed.dimensions(), (60, 60));
    let center = shadowed.get_pixel(30, 30).0;
    assert_eq!(&center[..3], &[0, 0, 0]);
    assert!(center[3] > 0);
}

#[test]
fn shadowed_rounded_corners_have_no_white_fringe_and_stay_smooth() {
    let dark_image = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        160,
        120,
        image::Rgba([24, 24, 30, 255]),
    ));
    let mut without_shadow = WallpaperSettings {
        gradient: Some(crate::editor::wallpaper::GradientOption {
            id: "black".into(),
            colors: vec!["#000000".into()],
            angle: 0.0,
        }),
        padding: 39.0,
        corners: 49.0,
        shadow: 0.0,
        ..WallpaperSettings::default()
    };
    let mut with_shadow = without_shadow.clone();
    with_shadow.shadow = 73.0;

    let plain = compose(Some(&dark_image), 160, 120, &[], &without_shadow, 1.0);
    let shadowed = compose(Some(&dark_image), 160, 120, &[], &with_shadow, 1.0);
    assert_eq!(shadowed, plain);
    for pixel in shadowed.pixels() {
        assert!(
            pixel.0[0] <= 24 && pixel.0[1] <= 24 && pixel.0[2] <= 30,
            "unexpected bright artifact pixel: {:?}",
            pixel.0
        );
    }

    without_shadow.gradient = Some(crate::editor::wallpaper::GradientOption {
        id: "mid".into(),
        colors: vec!["#607080".into()],
        angle: 0.0,
    });
    with_shadow.gradient = without_shadow.gradient.clone();
    let shadowed_colored = compose(Some(&dark_image), 160, 120, &[], &with_shadow, 1.0);
    for pixel in shadowed_colored.pixels() {
        assert!(
            pixel.0[0] <= 0x60 && pixel.0[1] <= 0x70 && pixel.0[2] <= 0x80,
            "unexpected white fringe over colored wallpaper: {:?}",
            pixel.0
        );
    }

    with_shadow.gradient = None;
    let shadowed_transparent = compose(Some(&dark_image), 160, 120, &[], &with_shadow, 1.0);
    for pixel in shadowed_transparent.pixels() {
        assert!(
            pixel.0[0] <= 26 && pixel.0[1] <= 26 && pixel.0[2] <= 32,
            "unexpected bright fringe over transparent backdrop: {:?}",
            pixel.0
        );
    }
    assert!(shadowed_transparent.get_pixel(39 + 80, 39 + 120 + 5).0[3] > 0);
}

#[test]
fn rounded_inset_corners_larger_than_inset_have_no_inset_fringe() {
    let mut raw = RgbaImage::from_pixel(120, 120, image::Rgba([255, 255, 255, 255]));
    for y in 0..50 {
        for x in 0..50 {
            raw.put_pixel(x, y, image::Rgba([20, 20, 24, 255]));
        }
    }
    let base = image::DynamicImage::ImageRgba8(raw);
    let settings = WallpaperSettings {
        gradient: Some(crate::editor::wallpaper::GradientOption {
            id: "black".into(),
            colors: vec!["#000000".into()],
            angle: 0.0,
        }),
        padding: 20.0,
        inset: 6.0,
        corners: 40.0,
        shadow: 60.0,
        ..WallpaperSettings::default()
    };
    let output = compose(Some(&base), 120, 120, &[], &settings, 1.0);
    for y in 26..50 {
        for x in 26..50 {
            let pixel = output.get_pixel(x, y).0;
            assert!(
                pixel[0] <= 20 && pixel[1] <= 20 && pixel[2] <= 24,
                "inset fringe at ({x},{y}): {pixel:?}"
            );
        }
    }
}

#[test]
fn an_inset_lays_the_image_on_a_band_of_its_own_edge_colour() {
    let mut base = RgbaImage::from_pixel(60, 60, image::Rgba([10, 200, 10, 255]));
    // A distinct centre keeps the edge colour unambiguous.
    base.put_pixel(30, 30, image::Rgba([255, 255, 255, 255]));
    let base = image::DynamicImage::ImageRgba8(base);
    for (padding, background) in [(0, false), (20, true)] {
        let mut settings = WallpaperSettings::default();
        if background {
            settings.set_gradient(preset("slate"));
        }
        settings.padding = padding as f64;
        settings.inset = 6.0;
        let composed = compose(Some(&base), 60, 60, &[], &settings, 1.0);
        assert_eq!(composed.dimensions(), (72 + padding * 2, 72 + padding * 2));
        assert_eq!(
            composed.get_pixel(padding + 3, padding + 30).0,
            [10, 200, 10, 255]
        );
        assert_eq!(
            composed.get_pixel(padding + 36, padding + 36).0,
            [255, 255, 255, 255]
        );
    }
}

#[test]
fn rounded_inset_surrounds_the_image_with_or_without_padding() {
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(60, 60, |x, y| {
        if (20..40).contains(&x) && (20..40).contains(&y) {
            image::Rgba([255, 255, 255, 255])
        } else {
            image::Rgba([10, 200, 10, 255])
        }
    }));
    for (padding, shadow) in [(0, 0.0), (20, 50.0)] {
        let settings = WallpaperSettings {
            padding: f64::from(padding),
            inset: 6.0,
            corners: 20.0,
            shadow,
            ..WallpaperSettings::default()
        };
        let composed = compose(Some(&base), 60, 60, &[], &settings, 1.0);
        assert_eq!(composed.dimensions(), (72 + padding * 2, 72 + padding * 2));
        assert_eq!(
            composed.get_pixel(padding + 3, padding + 36).0,
            [10, 200, 10, 255]
        );
        assert_eq!(
            composed.get_pixel(padding + 36, padding + 36).0,
            [255, 255, 255, 255]
        );
        if padding == 0 {
            assert_eq!(composed.get_pixel(0, 0).0[3], 0);
        } else {
            let shadow_alpha = composed.get_pixel(padding + 36, padding - 5).0[3];
            assert!((1..255).contains(&shadow_alpha));
        }
    }
}

#[test]
fn balanced_zero_padding_preserves_unframed_effects() {
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(200, 160, |x, y| {
        if (40..160).contains(&x) && (30..130).contains(&y) {
            image::Rgba([64, 112, 192, 255])
        } else if (5..195).contains(&x) && (5..155).contains(&y) {
            image::Rgba([230, 230, 230, 255])
        } else {
            image::Rgba([255, 255, 255, 255])
        }
    }));
    for inset in [0, 8] {
        for shadow in [0., 50.] {
            let settings = WallpaperSettings {
                balance: true,
                corners: 20.,
                inset: f64::from(inset),
                shadow,
                ..WallpaperSettings::default()
            };
            let composed = compose(Some(&base), 200, 160, &[], &settings, 1.);
            assert_eq!(composed.dimensions(), (140 + inset * 2, 120 + inset * 2));
            assert_eq!(
                composed.get_pixel(70 + inset, 60 + inset).0,
                [64, 112, 192, 255]
            );
            if inset > 0 {
                assert_eq!(composed.get_pixel(4, 60 + inset).0, [230, 230, 230, 255]);
            }
            if shadow == 0. {
                assert_eq!(composed.get_pixel(0, 0).0[3], 0);
            }
        }
    }
}

#[test]
fn balanced_inset_uses_the_source_border_even_with_annotations() {
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(200, 160, |x, y| {
        if (40..160).contains(&x) && (30..130).contains(&y) {
            image::Rgba([64, 112, 192, 255])
        } else if (5..195).contains(&x) && (5..155).contains(&y) {
            image::Rgba([230, 230, 230, 255])
        } else {
            image::Rgba([255, 255, 255, 255])
        }
    }));
    let settings = WallpaperSettings {
        balance: true,
        padding: 20.0,
        inset: 8.0,
        ..WallpaperSettings::default()
    };
    let annotation = Annotation::Rectangle {
        id: "border".into(),
        x: 30.0,
        y: 20.0,
        width: 140.0,
        height: 120.0,
        stroke: "#ff00ff".into(),
        stroke_width: 3.0,
        fill: None,
    };
    let composed = compose(Some(&base), 200, 160, &[annotation], &settings, 1.0);
    assert_eq!(composed.dimensions(), (196, 176));
    assert_eq!(composed.get_pixel(23, 88).0, [230, 230, 230, 255]);
}

#[test]
fn balanced_window_frame_preserves_inset_and_annotations() {
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(200, 160, |x, y| {
        if (40..160).contains(&x) && (30..130).contains(&y) {
            image::Rgba([64, 112, 192, 255])
        } else if (5..195).contains(&x) && (5..155).contains(&y) {
            image::Rgba([230, 230, 230, 255])
        } else {
            image::Rgba([255, 255, 255, 255])
        }
    }));
    let annotation = Annotation::Rectangle {
        id: "balanced-frame-inset".into(),
        x: 70.,
        y: 70.,
        width: 20.,
        height: 20.,
        stroke: "#ff00ff".into(),
        stroke_width: 1.,
        fill: Some("#ff00ff".into()),
    };
    for style in ["macos-light", "macos-dark"] {
        for padding in [0, 20] {
            let mut settings = WallpaperSettings {
                balance: true,
                padding: f64::from(padding),
                inset: 8.,
                shadow: 50.,
                ..WallpaperSettings::default()
            };
            settings.window_frame.style = style.into();
            let composed = compose(
                Some(&base),
                200,
                160,
                std::slice::from_ref(&annotation),
                &settings,
                1.,
            );
            assert_eq!(
                composed.dimensions(),
                (156 + padding * 2, 164 + padding * 2)
            );
            assert_eq!(
                composed.get_pixel(padding + 4, padding + 76).0,
                [230, 230, 230, 255]
            );
            assert_eq!(
                composed.get_pixel(padding + 58, padding + 96).0,
                [255, 0, 255, 255]
            );
        }
    }
}

#[test]
fn a_window_frame_preserves_the_inset_around_the_image() {
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 60, |x, y| {
        if (30..70).contains(&x) && (20..40).contains(&y) {
            image::Rgba([240, 60, 80, 255])
        } else {
            image::Rgba([40, 120, 180, 255])
        }
    }));
    for (padding, style) in [(0, "macos-light"), (10, "windows-dark")] {
        let mut settings = WallpaperSettings {
            padding: f64::from(padding),
            inset: 6.0,
            ..WallpaperSettings::default()
        };
        settings.window_frame.style = style.into();
        let composed = compose(Some(&base), 100, 60, &[], &settings, 1.0);
        assert_eq!(
            composed.dimensions(),
            (112 + padding * 2, 100 + padding * 2)
        );
        assert_eq!(
            composed.get_pixel(padding + 3, padding + 58).0,
            [40, 120, 180, 255]
        );
        assert_eq!(
            composed.get_pixel(padding + 56, padding + 64).0,
            [240, 60, 80, 255]
        );
    }
    let transparent = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 60, |x, y| {
        if (30..70).contains(&x) && (20..40).contains(&y) {
            image::Rgba([240, 60, 80, 255])
        } else {
            image::Rgba([0, 0, 0, 0])
        }
    }));
    for (shadow, band) in [(0.0, [0, 0, 0, 0]), (50.0, [18, 18, 18, 255])] {
        let mut settings = WallpaperSettings {
            padding: 10.0,
            inset: 6.0,
            shadow,
            ..WallpaperSettings::default()
        };
        settings.window_frame.style = "windows-dark".into();
        let composed = compose(Some(&transparent), 100, 60, &[], &settings, 1.0);
        assert_eq!(composed.dimensions(), (132, 120));
        assert_eq!(composed.get_pixel(13, 68).0, band);
        assert_eq!(composed.get_pixel(66, 74).0, [240, 60, 80, 255]);
    }
}

#[test]
fn a_window_frame_grows_the_export_and_paints_its_chrome() {
    let mut settings = WallpaperSettings::default();
    settings.set_gradient(preset("slate"));
    settings.padding = 10.0;
    settings.window_frame.style = "windows-dark".into();

    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        100,
        60,
        image::Rgba([255, 0, 0, 255]),
    ));
    let composed = compose(Some(&base), 100, 60, &[], &settings, 1.0);
    // 28px of title bar sits between the padding and the image.
    assert_eq!(composed.dimensions(), (120, 108));
    assert_ne!(composed.get_pixel(60, 20).0, [255, 0, 0, 255]);
    assert_eq!(composed.get_pixel(60, 60).0, [255, 0, 0, 255]);
}
