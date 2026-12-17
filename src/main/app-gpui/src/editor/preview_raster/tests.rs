use super::*;
use tiny_skia::{BlendMode, FilterQuality, PixmapPaint, Transform};

pub(super) fn paints<'a>(annotations: &[&'a Annotation]) -> Vec<ScreenshotPaint<'a>> {
    annotations
        .iter()
        .map(|annotation| ScreenshotPaint::Annotation(annotation))
        .collect()
}

pub(super) fn begin_frame(annotations: &[&Annotation]) -> FrameKeys {
    super::begin_frame(&paints(annotations))
}

pub(super) fn patch(
    annotation: &Annotation,
    beneath: &[&Annotation],
    surface: &Surface,
    scale: f64,
) -> Option<Patch> {
    super::patch(
        ScreenshotPaint::Annotation(annotation),
        &paints(beneath),
        surface,
        scale,
    )
}

pub(super) fn image(
    keys: &FrameKeys,
    index: usize,
    annotation: &Annotation,
    beneath: &[&Annotation],
    surface: &Surface,
    scale: f64,
) -> Option<PatchImage> {
    super::image(
        keys,
        index,
        ScreenshotPaint::Annotation(annotation),
        &paints(beneath),
        surface,
        scale,
    )
}

pub(super) fn aligned_image(
    keys: &FrameKeys,
    index: usize,
    annotation: &Annotation,
    beneath: &[&Annotation],
    surface: &Surface,
    grid: SamplingGrid,
) -> Option<PatchImage> {
    super::aligned_image(
        keys,
        index,
        ScreenshotPaint::Annotation(annotation),
        &paints(beneath),
        surface,
        grid,
    )
}

pub(super) fn base_pixmap(width: u32, height: u32) -> Pixmap {
    let mut pixmap = Pixmap::new(width, height).expect("base");
    for (index, pixel) in pixmap
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let x = index as u32 % width;
        let y = index as u32 / width;
        *pixel = [
            (40 + x * 3 % 200) as u8,
            (90 + y * 5 % 150) as u8,
            (200 - (x + y) % 180) as u8,
            255,
        ];
    }
    pixmap
}

pub(super) fn to_bgra(pixmap: &Pixmap) -> Vec<u8> {
    let mut bytes = pixmap.data().to_vec();
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    bytes
}

pub(super) fn export_raster(base: &Pixmap, annotations: &[Annotation], scale: f64) -> Pixmap {
    let width = (f64::from(base.width()) * scale).round() as u32;
    let height = (f64::from(base.height()) * scale).round() as u32;
    let mut canvas = Canvas::new(width, height).expect("export canvas");
    canvas.scale(scale as f32, scale as f32);
    canvas.draw_pixmap(
        base.as_ref(),
        0.0,
        0.0,
        base.width() as f32,
        base.height() as f32,
    );
    for annotation in annotations {
        renderer::draw(&mut canvas, annotation);
    }
    canvas.into_pixmap()
}

pub(super) fn preview_raster(base: &Pixmap, annotations: &[Annotation], scale: f64) -> Pixmap {
    let width = (f64::from(base.width()) * scale).round() as u32;
    let height = (f64::from(base.height()) * scale).round() as u32;
    let mut canvas = Canvas::new(width, height).expect("preview canvas");
    canvas.scale(scale as f32, scale as f32);
    canvas.draw_pixmap(
        base.as_ref(),
        0.0,
        0.0,
        base.width() as f32,
        base.height() as f32,
    );
    let mut composed = canvas.into_pixmap();

    let bgra = to_bgra(base);
    let surface = Surface {
        image_id: None,
        width: base.width(),
        height: base.height(),
        offset_x: 0.0,
        offset_y: 0.0,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: Some(&bgra),
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    let paint = PixmapPaint {
        opacity: 1.0,
        blend_mode: BlendMode::Source,
        quality: FilterQuality::Nearest,
    };
    let refs: Vec<&Annotation> = annotations.iter().collect();
    let all_paints = paints(&refs);
    let keys = begin_frame(&refs);
    for (index, annotation) in annotations.iter().enumerate() {
        assert!(is_rasterized(annotation));
        assert!(fingerprint(
            &keys,
            index,
            all_paints[index],
            &all_paints[..index],
            &surface,
            scale,
            0.,
        )
        .is_some());
        let patch = patch(annotation, &refs[..index], &surface, scale).expect("patch");
        composed.draw_pixmap(
            (patch.x * scale).round() as i32,
            (patch.y * scale).round() as i32,
            patch.pixmap.as_ref(),
            &paint,
            Transform::identity(),
            None,
        );
    }
    composed
}

pub(super) fn assert_matches(base: &Pixmap, annotations: &[Annotation], scale: f64) {
    let exported = export_raster(base, annotations, scale);
    let previewed = preview_raster(base, annotations, scale);
    assert_eq!(exported.width(), previewed.width());
    assert_eq!(exported.height(), previewed.height());
    for (index, (left, right)) in exported
        .data()
        .iter()
        .zip(previewed.data().iter())
        .enumerate()
    {
        let delta = (*left as i32 - *right as i32).abs();
        assert!(
            delta <= 1,
            "channel {index} differs by {delta} at scale {scale}"
        );
    }
}

pub(super) fn pen(stroke_width: f64) -> Annotation {
    Annotation::Pen {
        id: "pen-1".into(),
        points: vec![
            12.0, 20.0, 24.0, 34.0, 41.0, 28.0, 58.0, 47.0, 74.0, 33.0, 92.0, 52.0,
        ],
        stroke: "#ff3b30".into(),
        stroke_width,
    }
}

pub(super) fn highlight() -> Annotation {
    Annotation::Highlight {
        id: "highlight-1".into(),
        points: vec![10.0, 70.0, 40.0, 64.0, 70.0, 78.0, 100.0, 66.0],
        fill: "#ffd60a".into(),
        opacity: 0.4,
        stroke_width: 18.0,
    }
}

pub(super) fn number() -> Annotation {
    Annotation::Number {
        id: "number-1".into(),
        x: 60.0,
        y: 40.0,
        value: 3.0,
        display_value: "3".into(),
        fill: "#0a84ff".into(),
        size: "medium".into(),
    }
}

pub(super) fn text(rotation: Option<f64>) -> Annotation {
    Annotation::Text {
        id: "text-1".into(),
        x: 18.0,
        y: 30.0,
        text: "Preview".into(),
        fill: "#ffffff".into(),
        font_size: 22.0,
        font_family: Some("mono".into()),
        background_color: Some("#1c1c1e".into()),
        background_opacity: None,
        background_padding: None,
        background_radius: None,
        rotation,
    }
}

#[test]
fn aligned_output_tiles_cover_the_single_patch_without_seams() {
    let base = base_pixmap(120, 90);
    let image = render_image(&base);
    let surface = Surface {
        image_id: Some(image.id),
        width: 120,
        height: 90,
        offset_x: 0.,
        offset_y: 0.,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: image.as_bytes(0),
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    let grid = SamplingGrid {
        origin: (100.25, 50.75),
        stage_bounds: (100.25, 50.75, 150., 112.5),
        viewport: Some((100., 50., 150., 113.)),
        stage_size: (120., 90.),
        offset: (0., 0.),
        zoom: 1.25,
        dpi: 1.,
    };
    for style in ["pixelate", "blur"] {
        let annotation = Annotation::Redact {
            id: style.into(),
            x: 0.,
            y: 0.,
            width: 120.,
            height: 90.,
            style: style.into(),
            intensity: 2.,
        };
        let paint = ScreenshotPaint::Annotation(&annotation);
        let keys = super::begin_frame(&[paint]);
        let full = super::aligned_image(&keys, 0, paint, &[], &surface, grid).unwrap();
        let tiles =
            super::aligned_images_with_limit(&keys, 0, paint, &[], &surface, grid, 400.).unwrap();
        let repeated =
            super::aligned_images_with_limit(&keys, 0, paint, &[], &surface, grid, 400.).unwrap();
        assert!(tiles.len() > 1);
        let size = full.image.size(0);
        let width = u32::from(size.width) as usize;
        let height = u32::from(size.height) as usize;
        let source = full.image.as_bytes(0).unwrap().as_chunks::<4>().0;
        let mut coverage = vec![false; width * height];
        for (tile, cached) in tiles.iter().zip(&repeated) {
            assert!(Arc::ptr_eq(&tile.image, &cached.image));
            let size = tile.image.size(0);
            let tile_width = u32::from(size.width) as usize;
            let tile_height = u32::from(size.height) as usize;
            let x = ((tile.x - full.x) * f64::from(grid.zoom * grid.dpi)).round() as usize;
            let y = ((tile.y - full.y) * f64::from(grid.zoom * grid.dpi)).round() as usize;
            let pixels = tile.image.as_bytes(0).unwrap().as_chunks::<4>().0;
            for row in 0..tile_height {
                for column in 0..tile_width {
                    let index = (y + row) * width + x + column;
                    assert!(!coverage[index]);
                    coverage[index] = true;
                    assert_eq!(
                        pixels[row * tile_width + column],
                        source[index],
                        "{style}, pixel {index}"
                    );
                }
            }
        }
        assert!(coverage.into_iter().all(|covered| covered));
    }
}

#[test]
fn transparent_source_redactions_match_the_export_pixels() {
    let rgba = image::RgbaImage::from_fn(64, 48, |x, y| {
        image::Rgba([
            if (x / 3 + y / 5) % 2 == 0 { 24 } else { 224 },
            (y % 32 * 6) as u8,
            80,
            ((x + y * 3) % 256) as u8,
        ])
    });
    let mut bgra = rgba.clone();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let source = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        bgra
    )]));
    let surface = Surface {
        image_id: Some(source.id),
        width: 64,
        height: 48,
        offset_x: 0.,
        offset_y: 0.,
        source_is_composed: false,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: source.as_bytes(0),
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    for style in ["pixelate", "blur"] {
        let annotation = Annotation::Redact {
            id: style.into(),
            x: 0.,
            y: 0.,
            width: 64.,
            height: 48.,
            style: style.into(),
            intensity: 5.,
        };
        let mut expected = Canvas::new(64, 48).unwrap();
        let image = crate::editor::export::from_rgba(&rgba).unwrap();
        expected.draw_pixmap(image.as_ref(), 0., 0., 64., 48.);
        renderer::draw_screenshot(&mut expected, &annotation, 1.);
        let actual = patch(&annotation, &[], &surface, 1.).unwrap();
        assert_eq!(actual.pixmap.data(), expected.pixmap().data(), "{style}");
    }
}

#[test]
fn bounded_redaction_replay_matches_a_full_resolution_patch() {
    let base = base_pixmap(120, 90);
    let bgra = to_bgra(&base);
    let surface = Surface {
        image_id: None,
        width: 120,
        height: 90,
        offset_x: 0.,
        offset_y: 0.,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: Some(&bgra),
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    for styles in [
        ["pixelate", "blur"],
        ["blur", "pixelate"],
        ["pixelate", "pixelate"],
    ] {
        let annotations: Vec<_> = styles
            .iter()
            .enumerate()
            .map(|(index, style)| Annotation::Redact {
                id: index.to_string(),
                x: -1.,
                y: -1.,
                width: 122.,
                height: 92.,
                style: (*style).into(),
                intensity: 1.,
            })
            .collect();
        let paints = renderer::screenshot_paints(annotations.iter());
        for scale in [0.4, 0.75, 1.25] {
            let width = (120. * scale) as u32;
            let height = (90. * scale) as u32;
            let sampling = AlignedSampling {
                left: 0.,
                top: 0.,
                x0: 0.,
                y0: 0.,
                scale_x: scale,
                scale_y: scale,
                offset: (0., 0.),
                matte: None,
            };
            let patch = super::patch_padded(
                paints[1],
                &paints[..1],
                &surface,
                1.,
                (1. / scale).ceil() + 2.,
            )
            .unwrap();
            let mut expected = image::RgbaImage::new(width, height);
            sampling.sample(&mut expected, &patch, (0, 0, width, height));
            let mut tiled = image::RgbaImage::new(width, height);
            sampling
                .compose_tiles(&mut tiled, paints[1], &paints[..1], &surface, 2500.)
                .unwrap();
            assert_eq!(tiled.as_raw(), expected.as_raw(), "{styles:?} at {scale}");
        }
    }
}

#[test]
fn bounded_redaction_replay_preserves_transparency_and_offsets() {
    let mut bgra = to_bgra(&base_pixmap(120, 90));
    for (index, pixel) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        pixel[3] = ((index * 17) % 256) as u8;
    }
    for (offset_x, offset_y) in [(7., 13.), (2.5, 4.5)] {
        let surface = Surface {
            image_id: None,
            width: 120,
            height: 90,
            offset_x,
            offset_y,
            source_is_composed: true,
            align_to_composition_grid: false,
            native_scale: 1.,
            rounded_clip: None,
            pixels: Some(&bgra),
            matte: None,
            matte_image: None,
            composite_backdrop: false,
        };
        let annotations = [
            Annotation::Rectangle {
                id: "shape".into(),
                x: 17.25,
                y: 11.75,
                width: 65.,
                height: 49.,
                stroke: "#ff0000".into(),
                stroke_width: 3.,
                fill: Some("#00ff00".into()),
            },
            Annotation::Redact {
                id: "pixelate".into(),
                x: -offset_x - 1.,
                y: -offset_y - 1.,
                width: 122.,
                height: 92.,
                style: "pixelate".into(),
                intensity: 2.,
            },
            Annotation::Redact {
                id: "blur".into(),
                x: -offset_x - 1.,
                y: -offset_y - 1.,
                width: 122.,
                height: 92.,
                style: "blur".into(),
                intensity: 1.,
            },
        ];
        let paints = renderer::screenshot_paints(annotations.iter());
        for scale in [0.4, 1.25] {
            let width = (120. * scale) as u32;
            let height = (90. * scale) as u32;
            let sampling = AlignedSampling {
                left: 0.,
                top: 0.,
                x0: 0.,
                y0: 0.,
                scale_x: scale,
                scale_y: scale,
                offset: (offset_x, offset_y),
                matte: Some([28, 32, 36]),
            };
            let patch = super::patch_padded(
                paints[2],
                &paints[..2],
                &surface,
                1.,
                (1. / scale).ceil() + 2.,
            )
            .unwrap();
            let mut expected = image::RgbaImage::new(width, height);
            sampling.sample(&mut expected, &patch, (0, 0, width, height));
            let mut tiled = image::RgbaImage::new(width, height);
            sampling
                .compose_tiles(&mut tiled, paints[2], &paints[..2], &surface, 2500.)
                .unwrap();
            assert_eq!(
                tiled.as_raw(),
                expected.as_raw(),
                "offset ({offset_x}, {offset_y}) at {scale}"
            );
        }
    }
}

#[test]
fn pen_previews_as_it_exports() {
    let base = base_pixmap(140, 110);
    assert_matches(&base, &[pen(6.0)], 1.0);
    assert_matches(&base, &[pen(2.0)], 1.0);
}

#[test]
fn cached_shapes_keep_each_editors_capture_pixels() {
    let mut first = base_pixmap(180, 140);
    let mut second = first.clone();
    first.fill(tiny_skia::Color::from_rgba8(20, 40, 80, 255));
    second.fill(tiny_skia::Color::from_rgba8(180, 200, 220, 255));
    let first = render_image(&first);
    let second = render_image(&second);
    let annotation = Annotation::Rectangle {
        id: "ann-1".into(),
        x: 20.,
        y: 20.,
        width: 80.,
        height: 60.,
        stroke: "#f43f5e".into(),
        stroke_width: 3.,
        fill: None,
    };
    let first_surface = Surface {
        image_id: Some(first.id),
        width: 180,
        height: 140,
        offset_x: 0.0,
        offset_y: 0.0,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: first.as_bytes(0),
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    let second_surface = Surface {
        image_id: Some(second.id),
        pixels: second.as_bytes(0),
        ..first_surface
    };
    let keys = begin_frame(&[&annotation]);
    let first_patch = image(&keys, 0, &annotation, &[], &first_surface, 1.).unwrap();
    let repeated = image(&keys, 0, &annotation, &[], &first_surface, 1.).unwrap();
    let second_patch = image(&keys, 0, &annotation, &[], &second_surface, 1.).unwrap();
    assert!(Arc::ptr_eq(&first_patch.image, &repeated.image));
    assert_ne!(
        first_patch.image.as_bytes(0),
        second_patch.image.as_bytes(0)
    );
}

#[test]
fn framed_attachment_rectangle_patch_matches_composed_export() {
    use crate::editor::layers::{Edge, ImageLayer};

    let directory = tempfile::tempdir().unwrap();
    let top_path = directory.path().join("top.png");
    image::RgbaImage::from_pixel(80, 24, image::Rgba([240, 80, 64, 255]))
        .save(&top_path)
        .unwrap();
    let right_path = directory.path().join("right.png");
    image::RgbaImage::from_pixel(30, 60, image::Rgba([72, 192, 112, 255]))
        .save(&right_path)
        .unwrap();
    let layers = [
        ImageLayer {
            id: "top".into(),
            image_url: top_path.to_string_lossy().into_owned(),
            natural_width: 80.0,
            natural_height: 24.0,
            edge: Edge::Top,
        },
        ImageLayer {
            id: "right".into(),
            image_url: right_path.to_string_lossy().into_owned(),
            natural_width: 30.0,
            natural_height: 60.0,
            edge: Edge::Right,
        },
    ];
    let base = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        160,
        120,
        image::Rgba([64, 112, 192, 255]),
    ));
    let annotation = Annotation::Rectangle {
        id: "rectangle".into(),
        x: 38.0,
        y: 36.0,
        width: 20.0,
        height: 20.0,
        stroke: "#f43f5e".into(),
        stroke_width: 3.0,
        fill: Some("#f0c040".into()),
    };
    let mut wallpaper = crate::editor::wallpaper::WallpaperSettings::default();
    wallpaper.window_frame.style = "windows-dark".into();
    let export = crate::editor::export::compose_with_layers(
        Some(&base),
        160,
        120,
        std::slice::from_ref(&annotation),
        &wallpaper,
        &layers,
        1.0,
    );
    let backdrop = crate::editor::export::compose_with_layers(
        Some(&base),
        160,
        120,
        &[],
        &wallpaper,
        &layers,
        1.0,
    );
    assert_eq!(export.dimensions(), (210, 252));

    let title_bar = crate::render::window_frame::title_bar_height("windows-dark", 1.0);
    let group = crate::editor::layers::compute_with_title_bar(
        160.0,
        120.0,
        &layers,
        wallpaper.spacing.max(0.0),
        wallpaper.layer_inset(true),
        title_bar,
    );
    let (_, (x, y, _, _)) =
        crate::editor::wallpaper::layout(&wallpaper, group.width, group.height, 1.0, true);
    let primary_origin = (
        x.round() + group.primary.x + wallpaper.layer_inset(true),
        y.round() + group.primary.y + title_bar + wallpaper.layer_inset(true),
    );
    let mut backdrop_bgra = backdrop.as_raw().to_vec();
    for pixel in backdrop_bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let surface = Surface {
        image_id: None,
        width: backdrop.width(),
        height: backdrop.height(),
        offset_x: primary_origin.0,
        offset_y: primary_origin.1,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.0,
        rounded_clip: None,
        pixels: Some(&backdrop_bgra),
        matte: Some([18, 18, 20]),
        matte_image: None,
        composite_backdrop: false,
    };
    let preview = patch(&annotation, &[], &surface, 1.0).unwrap();
    let mut mismatches = Vec::new();
    for y in 0..preview.pixmap.height() {
        for x in 0..preview.pixmap.width() {
            let actual = preview.pixmap.pixel(x, y).unwrap();
            let export_x = (primary_origin.0 + preview.x + f64::from(x)) as u32;
            let export_y = (primary_origin.1 + preview.y + f64::from(y)) as u32;
            let expected = export.get_pixel(export_x, export_y).0;
            let actual = [actual.red(), actual.green(), actual.blue(), actual.alpha()];
            if actual != expected {
                mismatches.push((x, y, actual, expected));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "CPU patch differs from the framed export: {mismatches:?}"
    );
}

#[test]
fn zero_padding_framed_attachment_redaction_patches_match_export() {
    use crate::editor::layers::{Edge, ImageLayer};

    let directory = tempfile::tempdir().unwrap();
    let attachment_path = directory.path().join("right.png");
    image::RgbaImage::from_pixel(30, 60, image::Rgba([72, 192, 112, 255]))
        .save(&attachment_path)
        .unwrap();
    let layers = [ImageLayer {
        id: "right".into(),
        image_url: attachment_path.to_string_lossy().into_owned(),
        natural_width: 30.0,
        natural_height: 60.0,
        edge: Edge::Right,
    }];
    let base = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        160,
        120,
        image::Rgba([64, 112, 192, 255]),
    ));
    let annotations = [
        Annotation::Rectangle {
            id: "shape".into(),
            x: 138.0,
            y: 36.0,
            width: 40.0,
            height: 20.0,
            stroke: "#f43f5e".into(),
            stroke_width: 3.0,
            fill: Some("#f0c040".into()),
        },
        Annotation::Redact {
            id: "blackout".into(),
            x: 152.0,
            y: 42.0,
            width: 20.0,
            height: 12.0,
            style: "blackout".into(),
            intensity: 5.0,
        },
    ];
    let mut wallpaper = crate::editor::wallpaper::WallpaperSettings::default();
    wallpaper.window_frame.style = "windows-dark".into();
    let export = crate::editor::export::compose_with_layers(
        Some(&base),
        160,
        120,
        &annotations,
        &wallpaper,
        &layers,
        1.0,
    );
    let (backdrop, _, composite) = crate::editor::export::render_backdrop(
        &wallpaper,
        export.width(),
        export.height(),
        160.0,
        120.0,
        None,
        &layers,
        Some(&base),
        1.0,
        [18, 18, 20],
    )
    .unwrap();
    assert!(composite);
    let title_bar = crate::render::window_frame::title_bar_height("windows-dark", 1.0);
    let group = crate::editor::layers::compute_with_title_bar(
        160.0,
        120.0,
        &layers,
        wallpaper.spacing.max(0.0),
        wallpaper.layer_inset(true),
        title_bar,
    );
    let (_, (x, y, _, _)) =
        crate::editor::wallpaper::layout(&wallpaper, group.width, group.height, 1.0, true);
    let primary_origin = (
        x.round() + group.primary.x + wallpaper.layer_inset(true),
        y.round() + group.primary.y + title_bar + wallpaper.layer_inset(true),
    );
    let mut backdrop_rgba = backdrop.as_bytes(0).unwrap().to_vec();
    for pixel in backdrop_rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let mut backdrop_bgra = backdrop_rgba.clone();
    for pixel in backdrop_bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let surface = Surface {
        image_id: None,
        width: export.width(),
        height: export.height(),
        offset_x: primary_origin.0,
        offset_y: primary_origin.1,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.0,
        rounded_clip: None,
        pixels: Some(&backdrop_bgra),
        matte: Some([18, 18, 20]),
        matte_image: None,
        composite_backdrop: false,
    };
    let operations = renderer::screenshot_paints(annotations.iter());
    let seam_sample = (
        (primary_origin.0 + 162.0) as u32,
        (primary_origin.1 + 48.0) as u32,
    );
    let seam_offset = ((seam_sample.1 * export.width() + seam_sample.0) * 4) as usize;
    assert_eq!(
        &backdrop_rgba[seam_offset..seam_offset + 4],
        &[72, 192, 112, 255]
    );
    let backdrop_rgba =
        image::RgbaImage::from_raw(export.width(), export.height(), backdrop_rgba).unwrap();
    let mut preview = crate::editor::export::from_rgba(&backdrop_rgba).unwrap();
    let paint = PixmapPaint {
        opacity: 1.0,
        blend_mode: BlendMode::Source,
        quality: FilterQuality::Nearest,
    };
    let mut touched = vec![false; export.as_raw().len() / 4];
    for (index, operation) in operations.iter().enumerate() {
        let patch = super::patch(*operation, &operations[..index], &surface, 1.0).unwrap();
        let patch_x = (primary_origin.0 + patch.x).round() as i32;
        let patch_y = (primary_origin.1 + patch.y).round() as i32;
        for y in 0..patch.pixmap.height() {
            for x in 0..patch.pixmap.width() {
                let output_x = patch_x + x as i32;
                let output_y = patch_y + y as i32;
                if output_x >= 0
                    && output_y >= 0
                    && output_x < export.width() as i32
                    && output_y < export.height() as i32
                {
                    touched[(output_y as u32 * export.width() + output_x as u32) as usize] = true;
                }
            }
        }
        preview.draw_pixmap(
            patch_x,
            patch_y,
            patch.pixmap.as_ref(),
            &paint,
            Transform::identity(),
            None,
        );
    }
    let preview_rgba = crate::editor::export::to_rgba(&preview);
    for (pixel_index, (&is_touched, (actual, expected))) in touched
        .iter()
        .zip(
            preview_rgba
                .as_raw()
                .as_chunks::<4>()
                .0
                .iter()
                .zip(export.as_raw().as_chunks::<4>().0),
        )
        .enumerate()
    {
        if is_touched {
            for (channel, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                assert!(
                    actual.abs_diff(*expected) <= 2,
                    "zero-padding framed attachment pixel {pixel_index}, channel {channel}: {actual} vs {expected}"
                );
            }
        }
    }
    assert_eq!(
        export.get_pixel(seam_sample.0, seam_sample.1).0,
        [0, 0, 0, 255]
    );
    assert_eq!(
        preview_rgba.get_pixel(seam_sample.0, seam_sample.1).0,
        [0, 0, 0, 255]
    );
}

#[test]
fn anchored_preview_stroke_matches_composition_with_scale_and_clip() {
    use tiny_skia::{Color, Rect};

    let annotation = Annotation::Rectangle {
        id: "rectangle".into(),
        x: 38.0,
        y: 36.0,
        width: 20.0,
        height: 20.0,
        stroke: "#f43f5e".into(),
        stroke_width: 3.0,
        fill: Some("#f0c040".into()),
    };
    let blue = Color::from_rgba8(64, 112, 192, 255);

    for scale in [1.0_f32, 1.25, 2.0] {
        let composition_origin = (0.0, 132.0 * scale);
        let crop_origin = ((32.0 * scale).floor(), (32.0 * scale).floor());
        let clip = Rect::from_xywh(40.0, 40.0, 14.0, 10.0).unwrap();
        let mut full = Canvas::new(280, 400).unwrap();
        full.pixmap_mut().fill(blue);
        full.translate(composition_origin.0, composition_origin.1);
        full.scale(scale, scale);
        full.clip_rect(clip);
        renderer::draw_screenshot(&mut full, &annotation, 1.0);
        let full = full.into_pixmap();

        let mut patch = Canvas::new(52, 52).unwrap();
        patch.pixmap_mut().fill(blue);
        patch.translate(-crop_origin.0, -crop_origin.1);
        patch.scale(scale, scale);
        patch.set_patch_path_anchor(composition_origin, crop_origin);
        patch.clip_rect(clip);
        renderer::draw_screenshot(&mut patch, &annotation, 1.0);
        let patch = patch.into_pixmap();
        for y in 0..patch.height() {
            for x in 0..patch.width() {
                let actual = patch.pixel(x, y).unwrap();
                let expected = full
                    .pixel(
                        (composition_origin.0 + crop_origin.0) as u32 + x,
                        (composition_origin.1 + crop_origin.1) as u32 + y,
                    )
                    .unwrap();
                assert_eq!(
                    [actual.red(), actual.green(), actual.blue(), actual.alpha()],
                    [
                        expected.red(),
                        expected.green(),
                        expected.blue(),
                        expected.alpha()
                    ],
                    "scale {scale} pixel {x},{y}"
                );
            }
        }
    }
}

#[test]
fn thin_stroke_patch_keeps_the_existing_hairline_rendering() {
    let annotation = Annotation::Rectangle {
        id: "thin-rectangle".into(),
        x: 20.0,
        y: 20.0,
        width: 30.0,
        height: 24.0,
        stroke: "#f43f5e".into(),
        stroke_width: 0.5,
        fill: None,
    };
    let surface = Surface {
        image_id: None,
        width: 100,
        height: 80,
        offset_x: 0.25,
        offset_y: 0.25,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.0,
        rounded_clip: None,
        pixels: None,
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    let scale = 1.25;
    let preview = patch(&annotation, &[], &surface, scale).unwrap();
    let mut direct = Canvas::new(preview.pixmap.width(), preview.pixmap.height()).unwrap();
    direct.translate(
        -((preview.x * scale).floor() as f32),
        -((preview.y * scale).floor() as f32),
    );
    direct.scale(scale as f32, scale as f32);
    renderer::draw_screenshot(&mut direct, &annotation, 1.0);

    assert_eq!(preview.pixmap.data(), direct.into_pixmap().data());
}
