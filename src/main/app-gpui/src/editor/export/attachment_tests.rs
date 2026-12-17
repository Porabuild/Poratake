use super::*;

#[test]
fn framed_unequal_top_attachment_matches_per_image_electron_layout() {
    use crate::editor::layers::{Edge, ImageLayer};

    let directory = tempfile::tempdir().unwrap();
    let attachment = directory.path().join("top-attachment.png");
    RgbaImage::from_pixel(40, 20, image::Rgba([240, 80, 64, 255]))
        .save(&attachment)
        .unwrap();
    let right_attachment = directory.path().join("right-attachment.png");
    RgbaImage::from_pixel(30, 40, image::Rgba([72, 192, 112, 255]))
        .save(&right_attachment)
        .unwrap();
    let layers = [
        ImageLayer {
            id: "top".into(),
            image_url: attachment.to_string_lossy().into_owned(),
            natural_width: 40.0,
            natural_height: 20.0,
            edge: Edge::Top,
        },
        ImageLayer {
            id: "right".into(),
            image_url: right_attachment.to_string_lossy().into_owned(),
            natural_width: 30.0,
            natural_height: 40.0,
            edge: Edge::Right,
        },
    ];
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        80,
        60,
        image::Rgba([64, 112, 192, 255]),
    ));
    let annotations = [Annotation::Redact {
        id: "primary-mask".into(),
        x: 10.0,
        y: 10.0,
        width: 5.0,
        height: 5.0,
        style: "blackout".into(),
        intensity: 5.0,
    }];
    let mut settings = WallpaperSettings::default();
    settings.window_frame.style = "windows-dark".into();

    let exported = compose_with_layers(Some(&base), 80, 60, &annotations, &settings, &layers, 1.0);

    let title_bar = 28;
    let primary_frame_height = 60 + title_bar;
    let layer_frame_height = (20 + title_bar) * 2;
    assert_eq!(
        exported.dimensions(),
        (119, primary_frame_height + layer_frame_height),
        "Electron lays out each image's title bar before scaling top and side attachments"
    );
    assert_eq!(
        exported.get_pixel(40, title_bar + 10).0,
        [240, 80, 64, 255],
        "the top image starts below its own title bar"
    );
    assert_eq!(
        exported.get_pixel(40, layer_frame_height + 10).0,
        [32, 32, 32, 255],
        "the primary image has its own title bar after the attachment frame"
    );
    assert_eq!(
        exported
            .get_pixel(40, layer_frame_height + title_bar + 10)
            .0,
        [64, 112, 192, 255],
        "the primary image starts below its own title bar"
    );
    assert_eq!(
        exported
            .get_pixel(85, layer_frame_height + title_bar + 10)
            .0,
        [72, 192, 112, 255],
        "the unequal right attachment matches the primary frame height"
    );
    assert_eq!(
        exported
            .get_pixel(12, layer_frame_height + title_bar + 12)
            .0,
        [0, 0, 0, 255],
        "primary annotations remain positioned in the framed image content"
    );

    let preview = render_backdrop(
        &settings,
        exported.width(),
        exported.height(),
        80.0,
        60.0,
        None,
        &layers,
        Some(&base),
        1.0,
        [24, 24, 27],
    )
    .unwrap()
    .0;
    let mut preview_pixels = preview.as_bytes(0).unwrap().to_vec();
    for pixel in preview_pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let preview = RgbaImage::from_raw(exported.width(), exported.height(), preview_pixels).unwrap();
    assert_eq!(
        preview.get_pixel(40, title_bar + 30).0,
        exported.get_pixel(40, title_bar + 30).0,
        "the attachment preview must match its exported pixels below the title bar"
    );
    assert_eq!(
        preview.get_pixel(85, layer_frame_height + title_bar + 10).0,
        exported
            .get_pixel(85, layer_frame_height + title_bar + 10)
            .0,
        "the side attachment preview must match its exported pixels"
    );
}

#[test]
fn framed_balanced_attachments_crop_before_layout_and_match_preview() {
    use crate::editor::layers::{Edge, ImageLayer};

    let directory = tempfile::tempdir().unwrap();
    let top_path = directory.path().join("top.png");
    RgbaImage::from_pixel(40, 20, image::Rgba([240, 80, 64, 255]))
        .save(&top_path)
        .unwrap();
    let right_path = directory.path().join("right.png");
    RgbaImage::from_pixel(30, 40, image::Rgba([72, 192, 112, 255]))
        .save(&right_path)
        .unwrap();
    let layers = [
        ImageLayer {
            id: "top".into(),
            image_url: top_path.to_string_lossy().into_owned(),
            natural_width: 40.0,
            natural_height: 20.0,
            edge: Edge::Top,
        },
        ImageLayer {
            id: "right".into(),
            image_url: right_path.to_string_lossy().into_owned(),
            natural_width: 30.0,
            natural_height: 40.0,
            edge: Edge::Right,
        },
    ];
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 80, |x, y| {
        if (30..80).contains(&x) && (25..65).contains(&y) {
            image::Rgba([64, 112, 192, 255])
        } else if (10..90).contains(&x) && (10..70).contains(&y) {
            image::Rgba([235, 235, 235, 255])
        } else {
            image::Rgba([255, 255, 255, 255])
        }
    }));
    let bounds = balance_bounds(&base.to_rgba8()).unwrap();
    assert_eq!(
        bounds,
        crate::render::color_detection::ContentBounds {
            top: 15,
            right: 10,
            bottom: 5,
            left: 20,
        }
    );
    let base_pixmap = from_rgba(&base.to_rgba8()).unwrap();
    let uncropped_inset = crate::render::color_detection::dominant_inset_color(
        base_pixmap.as_ref(),
        crate::render::color_detection::ContentBounds::default(),
    );
    let cropped_inset =
        crate::render::color_detection::dominant_inset_color(base_pixmap.as_ref(), bounds);
    assert_eq!(uncropped_inset.as_deref(), Some("#ffffff"));
    assert_eq!(cropped_inset.as_deref(), Some("#ebebeb"));
    assert_ne!(uncropped_inset, cropped_inset);
    let annotations = [Annotation::Redact {
        id: "balanced-mask".into(),
        x: 35.0,
        y: 30.0,
        width: 5.0,
        height: 5.0,
        style: "blackout".into(),
        intensity: 5.0,
    }];
    let mut settings = WallpaperSettings {
        balance: true,
        inset: 4.0,
        spacing: 5.0,
        ..WallpaperSettings::default()
    };
    settings.window_frame.style = "windows-dark".into();

    let exported = compose_with_layers(Some(&base), 100, 80, &annotations, &settings, &layers, 1.0);
    assert_eq!(exported.dimensions(), (131, 192));
    assert_eq!(exported.get_pixel(2, 135).0, [235, 235, 235, 255]);
    assert_eq!(exported.get_pixel(40, 42).0, [240, 80, 64, 255]);
    assert_eq!(exported.get_pixel(20, 140).0, [64, 112, 192, 255]);
    assert_eq!(exported.get_pixel(90, 140).0, [72, 192, 112, 255]);
    assert_eq!(exported.get_pixel(20, 144).0, [0, 0, 0, 255]);

    let preview = render_backdrop(
        &settings,
        exported.width(),
        exported.height(),
        100.0,
        80.0,
        Some("#ebebeb".into()),
        &layers,
        Some(&base),
        1.0,
        [24, 24, 27],
    )
    .unwrap()
    .0;
    let mut preview_pixels = preview.as_bytes(0).unwrap().to_vec();
    for pixel in preview_pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let preview = RgbaImage::from_raw(exported.width(), exported.height(), preview_pixels).unwrap();
    for (x, y) in [(2, 135), (40, 42), (20, 140), (90, 140)] {
        assert_eq!(
            preview.get_pixel(x, y).0,
            exported.get_pixel(x, y).0,
            "balanced preview/export pixel at {x},{y}"
        );
    }
}

#[test]
fn balanced_attachments_keep_their_individual_insets_and_corners() {
    use crate::editor::layers::{Edge, ImageLayer};

    let directory = tempfile::tempdir().unwrap();
    let attachment = directory.path().join("right.png");
    RgbaImage::from_pixel(20, 20, image::Rgba([240, 80, 64, 255]))
        .save(&attachment)
        .unwrap();
    let layers = [ImageLayer {
        id: "right".into(),
        image_url: attachment.to_string_lossy().into_owned(),
        natural_width: 20.,
        natural_height: 20.,
        edge: Edge::Right,
    }];
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 80, |x, y| {
        if (20..90).contains(&x) && (15..75).contains(&y) {
            image::Rgba([64, 112, 192, 255])
        } else {
            image::Rgba([255, 255, 255, 255])
        }
    }));
    for shadow in [0., 50.] {
        let settings = WallpaperSettings {
            balance: true,
            inset: 4.,
            corners: 12.,
            shadow,
            ..WallpaperSettings::default()
        };
        let output = compose_with_layers(Some(&base), 100, 80, &[], &settings, &layers, 1.);
        assert_eq!(output.dimensions(), (181, 83));
        assert_eq!(output.get_pixel(14, 14).0, [64, 112, 192, 255]);
        assert_eq!(output.get_pixel(122, 24).0, [240, 80, 64, 255]);
        if shadow == 0. {
            assert_eq!(output.get_pixel(0, 0).0[3], 0);
            assert_eq!(output.get_pixel(98, 0).0[3], 0);
        }
    }
}

#[test]
fn zero_padding_balanced_unframed_attachment_preview_matches_export() {
    use crate::editor::layers::{Edge, ImageLayer};

    let directory = tempfile::tempdir().unwrap();
    let attachment_path = directory.path().join("right.png");
    RgbaImage::from_fn(20, 20, |x, y| {
        if x == 0 || y == 0 || x == 19 || y == 19 {
            image::Rgba([40, 200, 64, 255])
        } else {
            image::Rgba([240, 80, 64, 255])
        }
    })
    .save(&attachment_path)
    .unwrap();
    let layers = [ImageLayer {
        id: "right".into(),
        image_url: attachment_path.to_string_lossy().into_owned(),
        natural_width: 20.0,
        natural_height: 20.0,
        edge: Edge::Right,
    }];
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_fn(100, 80, |x, y| {
        if (20..90).contains(&x) && (15..75).contains(&y) {
            image::Rgba([64, 112, 192, 255])
        } else {
            image::Rgba([255, 255, 255, 255])
        }
    }));
    assert_eq!(
        balance_bounds(&base.to_rgba8()),
        Some(crate::render::color_detection::ContentBounds {
            top: 5,
            right: 0,
            bottom: 0,
            left: 10,
        })
    );
    for (scale, inset, expected_dimensions, sample_points) in [
        (
            1.0,
            4.0,
            (181, 83),
            [(1, 20), (14, 14), (99, 20), (122, 24)],
        ),
        (
            1.25,
            5.0,
            (185, 85),
            [(1, 20), (15, 15), (101, 20), (125, 25)],
        ),
    ] {
        let settings = WallpaperSettings {
            balance: true,
            inset: 4.0,
            ..WallpaperSettings::default()
        }
        .for_scale(scale);
        assert!(settings.is_active(true));
        assert!(settings.is_active_with_layers(true));
        assert_eq!(settings.layer_inset(true), inset);
        assert!(settings.supports_edge_preview(true));

        let exported = compose_with_layers(Some(&base), 100, 80, &[], &settings, &layers, scale);
        assert_eq!(exported.dimensions(), expected_dimensions);

        let (preview, _, composite) = render_backdrop(
            &settings,
            expected_dimensions.0,
            expected_dimensions.1,
            100.0,
            80.0,
            Some("#ffffff".into()),
            &layers,
            Some(&base),
            scale,
            [24, 24, 27],
        )
        .unwrap();
        assert!(composite);
        assert_eq!(
            (
                u32::from(preview.size(0).width),
                u32::from(preview.size(0).height)
            ),
            expected_dimensions
        );
        let mut preview_pixels = preview.as_bytes(0).unwrap().to_vec();
        for pixel in preview_pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let preview =
            RgbaImage::from_raw(expected_dimensions.0, expected_dimensions.1, preview_pixels)
                .unwrap();
        let changed = exported
            .pixels()
            .zip(preview.pixels())
            .filter(|(actual, expected)| actual != expected)
            .count();
        assert_eq!(changed, 0, "balanced attachment preview/export at {scale}x");

        let [(primary_border_x, primary_border_y), (primary_content_x, primary_content_y), (layer_border_x, layer_border_y), (layer_content_x, layer_content_y)] =
            sample_points;
        assert_eq!(
            exported.get_pixel(primary_border_x, primary_border_y).0,
            [255, 255, 255, 255]
        );
        assert_eq!(
            exported.get_pixel(primary_content_x, primary_content_y).0,
            [64, 112, 192, 255]
        );
        assert_eq!(
            exported.get_pixel(layer_border_x, layer_border_y).0,
            [40, 200, 64, 255]
        );
        assert_eq!(
            exported.get_pixel(layer_content_x, layer_content_y).0,
            [240, 80, 64, 255]
        );
    }
}

#[test]
fn left_framed_attachment_matches_preview_at_fractional_scale() {
    use crate::editor::layers::{Edge, ImageLayer};

    let directory = tempfile::tempdir().unwrap();
    let attachment = directory.path().join("left.png");
    RgbaImage::from_pixel(40, 30, image::Rgba([240, 80, 64, 255]))
        .save(&attachment)
        .unwrap();
    let layers = [ImageLayer {
        id: "left".into(),
        image_url: attachment.to_string_lossy().into_owned(),
        natural_width: 40.0,
        natural_height: 30.0,
        edge: Edge::Left,
    }];
    let base = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        80,
        60,
        image::Rgba([64, 112, 192, 255]),
    ));
    let settings = WallpaperSettings {
        inset: 4.0,
        spacing: 6.0,
        ..WallpaperSettings::default()
    }
    .for_scale(1.25);
    let mut settings = settings;
    settings.window_frame.style = "macos-light".into();

    let exported = compose_with_layers(Some(&base), 80, 60, &[], &settings, &layers, 1.25);
    assert_eq!(exported.dimensions(), (168, 105));
    assert_eq!(exported.get_pixel(20, 45).0, [240, 80, 64, 255]);
    assert_eq!(exported.get_pixel(100, 45).0, [64, 112, 192, 255]);
    assert_eq!(exported.get_pixel(100, 10).0, [232, 232, 232, 255]);

    let preview = render_backdrop(
        &settings,
        exported.width(),
        exported.height(),
        80.0,
        60.0,
        None,
        &layers,
        Some(&base),
        1.25,
        [24, 24, 27],
    )
    .unwrap()
    .0;
    let mut preview_pixels = preview.as_bytes(0).unwrap().to_vec();
    for pixel in preview_pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let preview = RgbaImage::from_raw(exported.width(), exported.height(), preview_pixels).unwrap();
    for (x, y) in [(20, 45), (100, 45), (100, 10)] {
        assert_eq!(
            preview.get_pixel(x, y).0,
            exported.get_pixel(x, y).0,
            "fractional-scale left attachment preview/export pixel at {x},{y}"
        );
    }
}
