use super::tests::{aligned_image, base_pixmap, begin_frame, image, patch, to_bgra};
use super::*;
use tiny_skia::{BlendMode, FilterQuality, PixmapPaint, Transform};

#[test]
fn aligned_blur_cache_tracks_the_image_and_sampling_grid() {
    let first = render_image(&base_pixmap(180, 140));
    let mut other = base_pixmap(180, 140);
    other.fill(tiny_skia::Color::from_rgba8(180, 200, 220, 255));
    let second = render_image(&other);
    let annotation = Annotation::Redact {
        id: "blur".into(),
        x: 20.,
        y: 20.,
        width: 80.,
        height: 60.,
        style: "blur".into(),
        intensity: 2.,
    };
    let surface = Surface {
        image_id: Some(first.id),
        width: 180,
        height: 140,
        offset_x: 0.,
        offset_y: 0.,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: first.as_bytes(0),
        matte: Some([240, 240, 240]),
        matte_image: None,
        composite_backdrop: false,
    };
    let grid = SamplingGrid {
        origin: (100., 50.),
        stage_bounds: (100., 50., 270., 210.),
        viewport: None,
        stage_size: (180., 140.),
        offset: (0., 0.),
        zoom: 1.5,
        dpi: 1.,
    };
    let keys = begin_frame(&[&annotation]);
    let first_patch = aligned_image(&keys, 0, &annotation, &[], &surface, grid).unwrap();
    let repeated = aligned_image(&keys, 0, &annotation, &[], &surface, grid).unwrap();
    assert!(Arc::ptr_eq(&first_patch.image, &repeated.image));
    let viewport = SamplingGrid {
        viewport: Some((150., 90., 36., 32.)),
        ..grid
    };
    let clipped = aligned_image(&keys, 0, &annotation, &[], &surface, viewport).unwrap();
    assert!(clipped.width < first_patch.width);
    let full_size = first_patch.image.size(0);
    let clipped_size = clipped.image.size(0);
    let full_width = u32::from(full_size.width) as usize;
    let clipped_width = u32::from(clipped_size.width) as usize;
    let clipped_height = u32::from(clipped_size.height) as usize;
    let x = ((clipped.x - first_patch.x) * f64::from(grid.zoom * grid.dpi)).round() as usize;
    let y = ((clipped.y - first_patch.y) * f64::from(grid.zoom * grid.dpi)).round() as usize;
    let full_pixels = first_patch.image.as_bytes(0).unwrap().as_chunks::<4>().0;
    let clipped_pixels = clipped.image.as_bytes(0).unwrap().as_chunks::<4>().0;
    for row in 0..clipped_height {
        assert_eq!(
            &clipped_pixels[row * clipped_width..(row + 1) * clipped_width],
            &full_pixels[(row + y) * full_width + x..(row + y) * full_width + x + clipped_width],
        );
    }
    let shifted_viewport = aligned_image(
        &keys,
        0,
        &annotation,
        &[],
        &surface,
        SamplingGrid {
            viewport: Some((160., 90., 36., 32.)),
            ..grid
        },
    )
    .unwrap();
    assert!(!Arc::ptr_eq(&clipped.image, &shifted_viewport.image));
    assert!(shifted_viewport.x > clipped.x);
    let shifted = aligned_image(
        &keys,
        0,
        &annotation,
        &[],
        &surface,
        SamplingGrid {
            origin: (101., 51.),
            stage_bounds: (101., 51., 270., 210.),
            ..grid
        },
    )
    .unwrap();
    assert!(Arc::ptr_eq(&first_patch.image, &shifted.image));
    let resized = aligned_image(
        &keys,
        0,
        &annotation,
        &[],
        &surface,
        SamplingGrid {
            stage_bounds: (100., 50., 271., 210.),
            ..grid
        },
    )
    .unwrap();
    assert!(!Arc::ptr_eq(&first_patch.image, &resized.image));
    let scaled_grid = SamplingGrid {
        origin: (100., 50.4),
        stage_bounds: (100., 50.4, 216., 168.),
        zoom: 1.2,
        dpi: 1.25,
        ..grid
    };
    let scaled = aligned_image(&keys, 0, &annotation, &[], &surface, scaled_grid).unwrap();
    let moved_grid = SamplingGrid {
        origin: (100.8, 51.2),
        stage_bounds: (100.8, 51.2, 216., 168.),
        ..scaled_grid
    };
    let moved = aligned_image(&keys, 0, &annotation, &[], &surface, moved_grid).unwrap();
    assert!(Arc::ptr_eq(&scaled.image, &moved.image));
    CACHE.with(|cache| cache.borrow_mut().clear());
    let rebuilt = aligned_image(&keys, 0, &annotation, &[], &surface, moved_grid).unwrap();
    assert_eq!(scaled.image.as_bytes(0), rebuilt.image.as_bytes(0));
    assert_eq!((scaled.x, scaled.y), (rebuilt.x, rebuilt.y));
    let negative_grid = SamplingGrid {
        origin: (-100., -50.4),
        stage_bounds: (-100., -50.4, 216., 168.),
        ..scaled_grid
    };
    let negative = aligned_image(&keys, 0, &annotation, &[], &surface, negative_grid).unwrap();
    let moved_negative_grid = SamplingGrid {
        origin: (-100.8, -51.2),
        stage_bounds: (-100.8, -51.2, 216., 168.),
        ..negative_grid
    };
    let moved_negative =
        aligned_image(&keys, 0, &annotation, &[], &surface, moved_negative_grid).unwrap();
    assert!(Arc::ptr_eq(&negative.image, &moved_negative.image));
    CACHE.with(|cache| cache.borrow_mut().clear());
    let rebuilt_negative =
        aligned_image(&keys, 0, &annotation, &[], &surface, moved_negative_grid).unwrap();
    assert_eq!(
        negative.image.as_bytes(0),
        rebuilt_negative.image.as_bytes(0)
    );
    assert_eq!(
        (negative.x, negative.y),
        (rebuilt_negative.x, rebuilt_negative.y)
    );
    let fractional_grid = SamplingGrid {
        origin: (80., 80.),
        stage_bounds: (80., 80., 131.36, 102.2),
        zoom: 0.73,
        dpi: 1.25,
        ..grid
    };
    let before = aligned_image(&keys, 0, &annotation, &[], &surface, fractional_grid).unwrap();
    let after = aligned_image(
        &keys,
        0,
        &annotation,
        &[],
        &surface,
        SamplingGrid {
            origin: (80.25, 80.),
            stage_bounds: (80.25, 80., 131.36, 102.2),
            ..fractional_grid
        },
    )
    .unwrap();
    assert!(!Arc::ptr_eq(&before.image, &after.image));
    let other_surface = Surface {
        image_id: Some(second.id),
        pixels: second.as_bytes(0),
        ..surface
    };
    let other_patch = aligned_image(&keys, 0, &annotation, &[], &other_surface, grid).unwrap();
    assert_ne!(first_patch.image.as_bytes(0), other_patch.image.as_bytes(0));

    let mut earlier = Annotation::Rectangle {
        id: "earlier".into(),
        x: 32.,
        y: 30.,
        width: 20.,
        height: 20.,
        stroke: "#ff0000".into(),
        stroke_width: 1.,
        fill: Some("#ff0000".into()),
    };
    let keys = begin_frame(&[&earlier, &annotation]);
    let red = aligned_image(&keys, 1, &annotation, &[&earlier], &surface, grid).unwrap();
    if let Annotation::Rectangle { stroke, fill, .. } = &mut earlier {
        *stroke = "#00ff00".into();
        *fill = Some("#00ff00".into());
    }
    let keys = begin_frame(&[&earlier, &annotation]);
    let green = aligned_image(&keys, 1, &annotation, &[&earlier], &surface, grid).unwrap();
    assert_ne!(red.image.as_bytes(0), green.image.as_bytes(0));
}

#[test]
fn aligned_blur_declines_an_oversized_texture() {
    let annotation = Annotation::Redact {
        id: "wide".into(),
        x: 0.,
        y: 0.,
        width: 17_000.,
        height: 160.,
        style: "blur".into(),
        intensity: 2.,
    };
    let surface = Surface {
        image_id: None,
        width: 19_200,
        height: 160,
        offset_x: 0.,
        offset_y: 0.,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: Some(&[]),
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    let grid = SamplingGrid {
        origin: (0., 0.),
        stage_bounds: (0., 0., 19_200., 160.),
        viewport: None,
        stage_size: (19_200., 160.),
        offset: (0., 0.),
        zoom: 1.,
        dpi: 1.,
    };
    let keys = begin_frame(&[&annotation]);
    assert!(aligned_image(&keys, 0, &annotation, &[], &surface, grid).is_none());
}

#[test]
fn offset_layered_surface_previews_annotations_and_redactions() {
    let base = base_pixmap(180, 140);
    let annotations = vec![
        Annotation::Rectangle {
            id: "edge".into(),
            x: -10.,
            y: 20.,
            width: 55.,
            height: 35.,
            stroke: "#ff00ff".into(),
            stroke_width: 2.,
            fill: Some("#ff00ff".into()),
        },
        Annotation::Redact {
            id: "pixelate".into(),
            x: 25.,
            y: 25.,
            width: 35.,
            height: 30.,
            style: "pixelate".into(),
            intensity: 8.,
        },
        Annotation::Redact {
            id: "blur".into(),
            x: 75.,
            y: 50.,
            width: 32.,
            height: 28.,
            style: "blur".into(),
            intensity: 2.,
        },
        Annotation::Redact {
            id: "clipped".into(),
            x: -56.,
            y: -24.,
            width: 35.,
            height: 35.,
            style: "pixelate".into(),
            intensity: 5.,
        },
    ];
    let bgra = to_bgra(&base);
    let surface = Surface {
        image_id: None,
        width: base.width(),
        height: base.height(),
        offset_x: 48.,
        offset_y: 20.,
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
    let paints = renderer::screenshot_paints(annotations.iter());
    for scale in [1., 1.25, 2.] {
        let mut exported = Canvas::new((180. * scale) as u32, (140. * scale) as u32).unwrap();
        exported.scale(scale as f32, scale as f32);
        exported.draw_pixmap(base.as_ref(), 0., 0., 180., 140.);
        let mut preview = exported.pixmap().clone();
        exported.translate(surface.offset_x as f32, surface.offset_y as f32);
        renderer::draw_all_screenshot(&mut exported, &annotations, surface.native_scale);
        let exported = exported.into_pixmap();
        for (index, operation) in paints.iter().enumerate() {
            let patch = super::patch(*operation, &paints[..index], &surface, scale).unwrap();
            preview.draw_pixmap(
                ((patch.x + surface.offset_x) * scale).round() as i32,
                ((patch.y + surface.offset_y) * scale).round() as i32,
                patch.pixmap.as_ref(),
                &paint,
                Transform::identity(),
                None,
            );
        }
        for (index, (actual, expected)) in preview.data().iter().zip(exported.data()).enumerate() {
            assert!(
                actual.abs_diff(*expected) <= 1,
                "channel {index} at {scale}x differs: {actual} vs {expected}"
            );
        }
    }
}

#[test]
fn fractional_blackout_boundary_matches_export_with_composition_offsets() {
    let base = base_pixmap(80, 60);
    let bgra = to_bgra(&base);
    let annotations = [Annotation::Redact {
        id: "blackout".into(),
        x: 8.8,
        y: 3.8,
        width: 12.3,
        height: 12.3,
        style: "blackout".into(),
        intensity: 5.,
    }];
    let operations = renderer::screenshot_paints(annotations.iter());
    let paint = PixmapPaint {
        opacity: 1.,
        blend_mode: BlendMode::Source,
        quality: FilterQuality::Nearest,
    };
    for (offset_x, offset_y, scale) in [(0., 0., 1.), (5., 4., 1.), (4., 4., 1.25), (4.5, 3.5, 2.)]
    {
        let surface = Surface {
            image_id: None,
            width: base.width(),
            height: base.height(),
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
        let mut expected = Canvas::new((80. * scale) as u32, (60. * scale) as u32).unwrap();
        expected.scale(scale as f32, scale as f32);
        expected.draw_pixmap(base.as_ref(), 0., 0., 80., 60.);
        let mut actual = expected.pixmap().clone();
        expected.translate(offset_x as f32, offset_y as f32);
        for (index, operation) in operations.iter().enumerate() {
            renderer::draw_screenshot_paint(&mut expected, *operation, 1.);
            let patch = super::patch(*operation, &operations[..index], &surface, scale).unwrap();
            actual.draw_pixmap(
                ((patch.x + offset_x) * scale).round() as i32,
                ((patch.y + offset_y) * scale).round() as i32,
                patch.pixmap.as_ref(),
                &paint,
                Transform::identity(),
                None,
            );
            for (channel, (actual, expected)) in actual
                .data()
                .iter()
                .zip(expected.pixmap().data())
                .enumerate()
            {
                assert!(
                    actual.abs_diff(*expected) <= 2,
                    "operation {index}, offset ({offset_x}, {offset_y}), {scale}x, channel {channel}: {actual} vs {expected}"
                );
            }
        }
    }
}

#[test]
fn blackout_and_shape_patches_match_export_at_fractional_origins() {
    let scales: [f64; 5] = [0.73, 1., 1.25, 1.5, 2.];
    let origins = [(32.25, 22.375), (32.5, 22.5)];
    let paint = PixmapPaint {
        opacity: 1.,
        blend_mode: BlendMode::Source,
        quality: FilterQuality::Nearest,
    };
    for scale in scales {
        for &(x, y) in &origins {
            let width = (100. * scale).ceil() as u32;
            let height = (80. * scale).ceil() as u32;
            let mut base = Pixmap::new(width, height).expect("base");
            base.fill(tiny_skia::Color::from_rgba8(64, 128, 192, 255));
            let bgra = to_bgra(&base);
            let surface = Surface {
                image_id: None,
                width,
                height,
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
            let shape = Annotation::Rectangle {
                id: "shape".into(),
                x: (x - 2.) * scale,
                y: (y - 2.) * scale,
                width: 24. * scale,
                height: 24. * scale,
                stroke: "#ff00ff".into(),
                stroke_width: scale,
                fill: Some("#ff00ff".into()),
            };
            let blackout = Annotation::Redact {
                id: "blackout".into(),
                x: x * scale,
                y: y * scale,
                width: 20. * scale,
                height: 20. * scale,
                style: "blackout".into(),
                intensity: 2.,
            };
            for (order, annotations) in [
                ("shape-blackout", vec![shape.clone(), blackout.clone()]),
                ("blackout-shape", vec![blackout.clone(), shape.clone()]),
            ] {
                let mut exported = Canvas::new(width, height).unwrap();
                exported.draw_pixmap(base.as_ref(), 0., 0., width as f32, height as f32);
                let mut preview = exported.pixmap().clone();
                renderer::draw_all_screenshot(&mut exported, &annotations, 1.);
                let operations = renderer::screenshot_paints(annotations.iter());
                for (index, operation) in operations.iter().enumerate() {
                    let patch =
                        super::patch(*operation, &operations[..index], &surface, 1.).unwrap();
                    preview.draw_pixmap(
                        patch.x.round() as i32,
                        patch.y.round() as i32,
                        patch.pixmap.as_ref(),
                        &paint,
                        Transform::identity(),
                        None,
                    );
                }
                let exported = exported.into_pixmap();
                assert_eq!(
                    (exported.width(), exported.height()),
                    (preview.width(), preview.height())
                );
                for (index, (actual, expected)) in
                    preview.data().iter().zip(exported.data()).enumerate()
                {
                    assert!(
                        actual.abs_diff(*expected) <= 2,
                        "{order}, {scale}x, origin ({x},{y}), channel {index}: {actual} vs {expected}"
                    );
                }
            }
        }
    }
}

#[test]
fn ordered_redaction_and_highlight_patches_match_export() {
    let base = base_pixmap(100, 80);
    let source = render_image(&base);
    let surface = Surface {
        image_id: Some(source.id),
        width: 100,
        height: 80,
        offset_x: 0.,
        offset_y: 0.,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: source.as_bytes(0),
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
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
    let redact = |style: &str| Annotation::Redact {
        id: style.into(),
        x: 32.,
        y: 22.,
        width: 20.,
        height: 20.,
        style: style.into(),
        intensity: 2.,
    };
    let highlight = Annotation::Highlight {
        id: "highlight".into(),
        points: vec![25., 30., 55., 30.],
        fill: "#ffff00".into(),
        opacity: 0.5,
        stroke_width: 10.,
    };
    let paint = PixmapPaint {
        opacity: 1.,
        blend_mode: BlendMode::Source,
        quality: FilterQuality::Nearest,
    };
    for annotations in [
        vec![shape.clone(), redact("blur"), highlight.clone()],
        vec![highlight.clone(), redact("pixelate"), shape.clone()],
        vec![shape.clone(), redact("blackout"), highlight.clone()],
        vec![highlight.clone(), redact("blackout"), shape.clone()],
    ] {
        for scale in [1., 1.25, 2.] {
            let mut exported = Canvas::new((100. * scale) as u32, (80. * scale) as u32).unwrap();
            exported.scale(scale as f32, scale as f32);
            exported.draw_pixmap(base.as_ref(), 0., 0., 100., 80.);
            let mut preview = exported.pixmap().clone();
            renderer::draw_all_screenshot(&mut exported, &annotations, 1.);
            let operations = renderer::screenshot_paints(annotations.iter());
            for (index, operation) in operations.iter().enumerate() {
                let patch =
                    super::patch(*operation, &operations[..index], &surface, scale).unwrap();
                preview.draw_pixmap(
                    (patch.x * scale).round() as i32,
                    (patch.y * scale).round() as i32,
                    patch.pixmap.as_ref(),
                    &paint,
                    Transform::identity(),
                    None,
                );
            }
            for (index, (actual, expected)) in preview
                .data()
                .iter()
                .zip(exported.pixmap().data())
                .enumerate()
            {
                assert!(
                    actual.abs_diff(*expected) <= 2,
                    "{annotations:?}, {scale}x, channel {index}: {actual} vs {expected}"
                );
            }
        }
    }
}

#[test]
fn offset_pixelation_matches_export_at_block_boundaries() {
    let source = image::RgbaImage::from_fn(260, 120, |x, y| {
        if x < 120 {
            image::Rgba([240, 80, 64, 255])
        } else if (130..250).contains(&x) && (10..110).contains(&y) {
            image::Rgba([64, 112, 192, 255])
        } else {
            image::Rgba([230, 230, 230, 255])
        }
    });
    let base = crate::editor::export::from_rgba(&source).unwrap();
    let bgra = to_bgra(&base);
    let surface = Surface {
        image_id: None,
        width: 260,
        height: 120,
        offset_x: 90.,
        offset_y: -20.,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: Some(&bgra),
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    let annotation = Annotation::Redact {
        id: "left".into(),
        x: 15.,
        y: 80.,
        width: 30.,
        height: 20.,
        style: "pixelate".into(),
        intensity: 5.,
    };
    let patch = patch(&annotation, &[], &surface, 1.).unwrap();
    let mut expected = Canvas::new(260, 120).unwrap();
    expected.draw_pixmap(base.as_ref(), 0., 0., 260., 120.);
    expected.translate(90., -20.);
    renderer::draw_screenshot(&mut expected, &annotation, surface.native_scale);
    let expected = expected.into_pixmap();
    let mut actual = base.clone();
    actual.draw_pixmap(
        (patch.x + surface.offset_x) as i32,
        (patch.y + surface.offset_y) as i32,
        patch.pixmap.as_ref(),
        &PixmapPaint {
            opacity: 1.,
            blend_mode: BlendMode::Source,
            quality: FilterQuality::Nearest,
        },
        Transform::identity(),
        None,
    );
    for (index, (actual, expected)) in actual.data().iter().zip(expected.data()).enumerate() {
        assert!(
            actual.abs_diff(*expected) <= 1,
            "channel {index}: {actual} vs {expected}"
        );
    }
}

#[test]
fn translucent_redaction_uses_the_export_alpha_before_the_matte() {
    let mut base = base_pixmap(100, 80);
    for y in 0..80 {
        for x in 50..100 {
            let index = (y * 100 + x) * 4;
            base.data_mut()[index..index + 4].copy_from_slice(&[20, 95, 40, 128]);
        }
    }
    let source = render_image(&base);
    let annotation = Annotation::Redact {
        id: "translucent-blur".into(),
        x: 40.,
        y: 20.,
        width: 30.,
        height: 30.,
        style: "blur".into(),
        intensity: 2.,
    };
    let surface = Surface {
        image_id: Some(source.id),
        width: 100,
        height: 80,
        offset_x: 0.,
        offset_y: 0.,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: source.as_bytes(0),
        matte: Some([240, 240, 240]),
        matte_image: None,
        composite_backdrop: false,
    };
    let mut exported = Canvas::from_pixmap(base);
    renderer::draw_screenshot(&mut exported, &annotation, surface.native_scale);
    let mut exported = exported.into_pixmap();
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(240, 240, 240, 255);
    paint.blend_mode = BlendMode::DestinationOver;
    exported.fill_rect(
        tiny_skia::Rect::from_xywh(0., 0., 100., 80.).unwrap(),
        &paint,
        Transform::identity(),
        None,
    );
    let actual = patch(&annotation, &[], &surface, 1.).unwrap();
    for y in 0..30 {
        for x in 0..30 {
            let expected = exported.pixel(x + 40, y + 20).unwrap();
            let actual = actual.pixmap.pixel(x, y).unwrap();
            assert!(actual.red().abs_diff(expected.red()) <= 1);
            assert!(actual.green().abs_diff(expected.green()) <= 1);
            assert!(actual.blue().abs_diff(expected.blue()) <= 1);
            assert_eq!(actual.alpha(), 255);
        }
    }
    let keys = begin_frame(&[&annotation]);
    let light = image(&keys, 0, &annotation, &[], &surface, 1.).unwrap();
    let dark_surface = Surface {
        matte: Some([24, 24, 27]),
        ..surface
    };
    let dark = image(&keys, 0, &annotation, &[], &dark_surface, 1.).unwrap();
    assert_ne!(light.image.id, dark.image.id);
}
