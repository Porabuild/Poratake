use super::tests::{
    aligned_image, base_pixmap, begin_frame, highlight, image, number, patch, pen, text,
};
use super::*;

#[test]
fn a_patch_never_exceeds_the_pixel_budget() {
    let scale = fit_scale(8000.0, 8000.0, 4.0);
    assert!(8000.0 * scale * 8000.0 * scale <= MAX_PATCH_PIXELS + 1.0);
    assert_eq!(fit_scale(100.0, 100.0, 2.0), 2.0);
}

#[test]
fn long_patch_dimensions_fit_the_gpu_without_shrinking_small_targets() {
    for (width, height) in [(20000., 8.), (8., 20000.)] {
        let surface = Surface {
            image_id: None,
            width: width as u32,
            height: height as u32,
            offset_x: 0.,
            offset_y: 0.,
            source_is_composed: true,
            align_to_composition_grid: false,
            native_scale: 1.,
            rounded_clip: None,
            pixels: None,
            matte: None,
            matte_image: None,
            composite_backdrop: false,
        };
        let annotation = Annotation::Rectangle {
            id: "long".into(),
            x: 0.25,
            y: 0.25,
            width: width - 1.,
            height: height - 1.,
            stroke: "#ff00ff".into(),
            stroke_width: 1.,
            fill: None,
        };
        let image = patch(&annotation, &[], &surface, 1.).unwrap().pixmap;
        assert!(image.width() <= 16384 && image.height() <= 16384);
        assert!(image.width().max(image.height()) > 16000);
    }
    let surface = Surface {
        image_id: None,
        width: 20000,
        height: 20,
        offset_x: 0.,
        offset_y: 0.,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: None,
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    let preceding = Annotation::Redact {
        id: "long-redaction".into(),
        x: 0.,
        y: 0.,
        width: 20000.,
        height: 20.,
        style: "black".into(),
        intensity: 1.,
    };
    let current = Annotation::Redact {
        id: "small-redaction".into(),
        x: 10.,
        y: 4.,
        width: 10.,
        height: 10.,
        style: "black".into(),
        intensity: 1.,
    };
    let image = patch(&current, &[&preceding], &surface, 1.).unwrap().pixmap;
    assert_eq!((image.width(), image.height()), (10, 10));
}

#[test]
fn moving_disjoint_earlier_annotation_preserves_later_cache_entries() {
    let base = base_pixmap(320, 200);
    let source = render_image(&base);
    let surface = Surface {
        image_id: Some(source.id),
        width: 320,
        height: 200,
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
    let grid = SamplingGrid {
        origin: (0., 0.),
        stage_bounds: (0., 0., 480., 300.),
        viewport: None,
        stage_size: (320., 200.),
        offset: (0., 0.),
        zoom: 1.5,
        dpi: 1.,
    };
    let mut first = Annotation::Rectangle {
        id: "first".into(),
        x: 10.,
        y: 10.,
        width: 40.,
        height: 40.,
        stroke: "#ff0000".into(),
        stroke_width: 2.,
        fill: Some("#ff0000".into()),
    };
    let second = Annotation::Rectangle {
        id: "second".into(),
        x: 200.,
        y: 110.,
        width: 60.,
        height: 50.,
        stroke: "#00ff00".into(),
        stroke_width: 2.,
        fill: None,
    };
    let keys = begin_frame(&[&first, &second]);
    let direct_before = image(&keys, 1, &second, &[&first], &surface, 1.).unwrap();
    let aligned_before = aligned_image(&keys, 1, &second, &[&first], &surface, grid).unwrap();

    first.translate(30., 20.);
    let keys = begin_frame(&[&first, &second]);
    let direct_after = image(&keys, 1, &second, &[&first], &surface, 1.).unwrap();
    let aligned_after = aligned_image(&keys, 1, &second, &[&first], &surface, grid).unwrap();
    assert!(Arc::ptr_eq(&direct_before.image, &direct_after.image));
    assert!(Arc::ptr_eq(&aligned_before.image, &aligned_after.image));

    first.translate(170., 90.);
    let keys = begin_frame(&[&first, &second]);
    let direct_overlapped = image(&keys, 1, &second, &[&first], &surface, 1.).unwrap();
    let aligned_overlapped = aligned_image(&keys, 1, &second, &[&first], &surface, grid).unwrap();
    assert!(!Arc::ptr_eq(&direct_before.image, &direct_overlapped.image));
    assert!(!Arc::ptr_eq(
        &aligned_before.image,
        &aligned_overlapped.image
    ));
}

#[test]
fn sprite_cache_reuses_same_texture_across_translations() {
    let mut shapes = vec![
        pen(5.0),
        highlight(),
        number(),
        Annotation::Rectangle {
            id: "rect".into(),
            x: 20.,
            y: 30.,
            width: 60.,
            height: 40.,
            stroke: "#ff3b30".into(),
            stroke_width: 3.,
            fill: None,
        },
        Annotation::Circle {
            id: "circle".into(),
            x: 50.,
            y: 50.,
            radius: 24.,
            stroke: "#34c759".into(),
            stroke_width: 3.,
            fill: None,
        },
        Annotation::Line {
            id: "line".into(),
            points: [10., 15., 90., 45.],
            stroke: "#0a84ff".into(),
            stroke_width: 4.,
        },
        Annotation::Arrow {
            id: "arrow".into(),
            points: [10., 15., 90., 65.],
            stroke: "#ff9f0a".into(),
            stroke_width: 4.,
            arrow_style: Some("curved".into()),
            bend_offset: Some(crate::editor::annotations::Offset { x: 8., y: -6. }),
        },
    ];
    if crate::editor::text_render::is_available() {
        shapes.push(text(Some(15.0)));
    }

    for shape in &mut shapes {
        let before = sprite_image(shape, 1.5).expect("sprite before move");
        shape.translate(42.375, -17.625);
        let after = sprite_image(shape, 1.5).expect("sprite after move");
        assert!(
            Arc::ptr_eq(&before.image, &after.image),
            "expected sprite cache hit for {}",
            shape.kind()
        );
        assert!((after.x - before.x - 42.375).abs() < 1e-6);
        assert!((after.y - before.y + 17.625).abs() < 1e-6);
    }

    for freehand in [&mut pen(5.0), &mut highlight()] {
        let before = halo_sprite_image(freehand, 1.5, 2.0, [10, 132, 255, 204]).unwrap();
        freehand.translate(18.25, 27.75);
        let after = halo_sprite_image(freehand, 1.5, 2.0, [10, 132, 255, 204]).unwrap();
        assert!(Arc::ptr_eq(&before.image, &after.image));
        assert!((after.x - before.x - 18.25).abs() < 1e-6);
        assert!((after.y - before.y - 27.75).abs() < 1e-6);
    }
}

#[test]
fn interactive_redact_caps_large_blur_and_tracks_position() {
    let base = base_pixmap(640, 480);
    let source = render_image(&base);
    let surface = Surface {
        image_id: Some(source.id),
        width: 640,
        height: 480,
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
    let mut blur = Annotation::Redact {
        id: "blur-drag".into(),
        x: 20.,
        y: 20.,
        width: 500.,
        height: 400.,
        style: "blur".into(),
        intensity: 5.,
    };
    let keys = begin_frame(&[&blur]);
    let first = interactive_redact_image(
        &keys,
        0,
        ScreenshotPaint::Annotation(&blur),
        &[],
        &surface,
        2.0,
    )
    .unwrap();
    let size = first.image.size(0);
    assert!(
        f64::from(u32::from(size.width)) * f64::from(u32::from(size.height))
            <= MAX_INTERACTIVE_BLUR_PIXELS * 1.25
    );
    blur.translate(40., 25.);
    let keys = begin_frame(&[&blur]);
    let moved = interactive_redact_image(
        &keys,
        0,
        ScreenshotPaint::Annotation(&blur),
        &[],
        &surface,
        2.0,
    )
    .unwrap();
    assert!(!Arc::ptr_eq(&first.image, &moved.image));
    assert!((moved.x - first.x - 40.).abs() <= 2.);
    assert!((moved.y - first.y - 25.).abs() <= 2.);
}

#[test]
fn composite_layer_appends_incrementally_and_matches_export() {
    let base = base_pixmap(240, 180);
    let source = render_image(&base);
    let surface = Surface {
        image_id: Some(source.id),
        width: 240,
        height: 180,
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
    let clip = (0., 0., 240., 180.);
    let first = pen(4.0);
    let second = number();
    let third = Annotation::Redact {
        id: "pix".into(),
        x: 16.,
        y: 18.,
        width: 60.,
        height: 44.,
        style: "pixelate".into(),
        intensity: 3.,
    };
    let mut fourth = Annotation::Rectangle {
        id: "grown".into(),
        x: 150.,
        y: 110.,
        width: 60.,
        height: 50.,
        stroke: "#0a84ff".into(),
        stroke_width: 3.,
        fill: None,
    };

    let _ = super::begin_frame(&[]);
    let p1 = renderer::screenshot_paints([&first].into_iter());
    let layer1 = composite_layer(
        Some(source.id),
        LayerSlot::Committed,
        &p1,
        &surface,
        clip,
        LayerBacking::Effects,
    )
    .unwrap();
    let layer1_hit = composite_layer(
        Some(source.id),
        LayerSlot::Committed,
        &p1,
        &surface,
        clip,
        LayerBacking::Effects,
    )
    .unwrap();
    assert!(Arc::ptr_eq(&layer1.image, &layer1_hit.image));

    let p2 = renderer::screenshot_paints([&first, &second, &third].into_iter());
    let layer2 = composite_layer(
        Some(source.id),
        LayerSlot::Committed,
        &p2,
        &surface,
        clip,
        LayerBacking::Effects,
    )
    .unwrap();
    assert!(!Arc::ptr_eq(&layer1.image, &layer2.image));

    let p3 = renderer::screenshot_paints([&first, &second, &third, &fourth].into_iter());
    let layer3 = composite_layer(
        Some(source.id),
        LayerSlot::Committed,
        &p3,
        &surface,
        clip,
        LayerBacking::Effects,
    )
    .unwrap();
    assert!(layer3.width > layer2.width || layer3.height > layer2.height);

    let mut expected = Canvas::from_pixmap(base.clone());
    renderer::draw_all_screenshot(
        &mut expected,
        &[first.clone(), second.clone(), third.clone(), fourth.clone()],
        1.0,
    );
    let expected_rgba = crate::editor::export::to_rgba(expected.pixmap());
    let mut actual = Canvas::from_pixmap(base);
    let layer_bgra = layer3.image.as_bytes(0).unwrap();
    let size = layer3.image.size(0);
    let mut layer_rgba = image::RgbaImage::new(u32::from(size.width), u32::from(size.height));
    for (src, dst) in layer_bgra
        .as_chunks::<4>()
        .0
        .iter()
        .zip(layer_rgba.as_chunks_mut::<4>().0.iter_mut())
    {
        *dst = [src[2], src[1], src[0], src[3]];
    }
    let layer_pixmap = crate::editor::export::from_rgba(&layer_rgba).unwrap();
    actual.draw_pixmap(
        layer_pixmap.as_ref(),
        layer3.x as f32,
        layer3.y as f32,
        layer3.width as f32,
        layer3.height as f32,
    );
    let actual_rgba = crate::editor::export::to_rgba(actual.pixmap());
    for (index, (a, e)) in actual_rgba
        .as_raw()
        .iter()
        .zip(expected_rgba.as_raw())
        .enumerate()
    {
        assert!(
            a.abs_diff(*e) <= 2,
            "composite incremental append mismatch at channel {index}: {a} vs {e}"
        );
    }

    fourth.translate(-5., -5.);
    let _ = fourth;
}

#[test]
fn composite_layer_skips_rebuild_when_wallpaper_changes_for_strokes() {
    let first_bg = render_image(&base_pixmap(240, 180));
    let mut second_pix = base_pixmap(240, 180);
    second_pix.fill(tiny_skia::Color::from_rgba8(10, 20, 30, 255));
    let second_bg = render_image(&second_pix);
    let stroke = pen(4.0);
    let paints = renderer::screenshot_paints([&stroke].into_iter());
    let surface_a = Surface {
        image_id: Some(first_bg.id),
        width: 240,
        height: 180,
        offset_x: 0.,
        offset_y: 0.,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: first_bg.as_bytes(0),
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    let surface_b = Surface {
        image_id: Some(second_bg.id),
        pixels: second_bg.as_bytes(0),
        ..surface_a
    };
    let clip = (0., 0., 240., 180.);
    let _ = super::begin_frame(&[]);
    let a = composite_layer(
        Some(first_bg.id),
        LayerSlot::Committed,
        &paints,
        &surface_a,
        clip,
        LayerBacking::Effects,
    )
    .unwrap();
    let b = composite_layer(
        Some(first_bg.id),
        LayerSlot::Committed,
        &paints,
        &surface_b,
        clip,
        LayerBacking::Effects,
    )
    .unwrap();
    assert!(Arc::ptr_eq(&a.image, &b.image));
    let aligned = |offset_y| {
        composite_layer(
            Some(first_bg.id),
            LayerSlot::Committed,
            &paints,
            &Surface {
                align_to_composition_grid: true,
                offset_y,
                ..surface_b
            },
            clip,
            LayerBacking::Effects,
        )
        .unwrap()
    };
    let framed = aligned(0.);
    assert!(!Arc::ptr_eq(&b.image, &framed.image));
    assert!(!Arc::ptr_eq(&framed.image, &aligned(159.).image));
    let shifted = aligned(159.5);
    assert_eq!((shifted.y + 159.5).fract(), 0.);
}

#[test]
fn effect_over_layer_samples_flattened_below_strokes() {
    let base = base_pixmap(200, 160);
    let source = render_image(&base);
    let surface = Surface {
        image_id: Some(source.id),
        width: 200,
        height: 160,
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
    let stroke = Annotation::Rectangle {
        id: "bright".into(),
        x: 20.,
        y: 20.,
        width: 100.,
        height: 80.,
        stroke: "#ff0000".into(),
        stroke_width: 4.,
        fill: Some("#ff0000".into()),
    };
    let redact = Annotation::Redact {
        id: "pixelate-over".into(),
        x: 30.,
        y: 30.,
        width: 50.,
        height: 40.,
        style: "pixelate".into(),
        intensity: 4.,
    };
    let _ = super::begin_frame(&[]);
    let below = renderer::screenshot_paints([&stroke].into_iter());
    let _ = composite_layer(
        Some(source.id),
        LayerSlot::Below,
        &below,
        &surface,
        (0., 0., 200., 160.),
        LayerBacking::Effects,
    )
    .unwrap();
    let over_below = effect_over_layer(
        Some(source.id),
        Some(LayerSlot::Below),
        ScreenshotPaint::Annotation(&redact),
        &surface,
        1.0,
        true,
    )
    .unwrap();
    let pixels = over_below.image.as_bytes(0).unwrap().as_chunks::<4>().0;
    let center = pixels[pixels.len() / 2];
    assert!(center[2] > 200 && center[1] < 20 && center[0] < 20);
}

#[test]
fn image_backed_layers_match_the_export_and_stay_transparent_past_the_image() {
    let base = base_pixmap(120, 90);
    let source = render_image(&base);
    let surface = Surface {
        image_id: Some(source.id),
        width: 120,
        height: 90,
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
    let rectangle = |x: f64| Annotation::Rectangle {
        id: "edge".into(),
        x,
        y: 21.,
        width: 40.,
        height: 30.,
        stroke: "#ff0000".into(),
        stroke_width: 3.,
        fill: None,
    };
    let layer = |annotation: &Annotation, clip| {
        let _ = begin_frame(&[]);
        composite_layer(
            Some(source.id),
            LayerSlot::Committed,
            &renderer::screenshot_paints([annotation].into_iter()),
            &surface,
            clip,
            LayerBacking::Image,
        )
        .unwrap()
    };

    let inside = rectangle(20.);
    let patch = layer(&inside, (0., 0., 120., 90.));
    let mut expected = Canvas::from_pixmap(base.clone());
    renderer::draw_all_screenshot(&mut expected, std::slice::from_ref(&inside), 1.0);
    let expected = crate::editor::export::to_rgba(expected.pixmap());
    let width = patch.width as usize;
    for (index, pixel) in patch
        .image
        .as_bytes(0)
        .unwrap()
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
    {
        let x = patch.x as u32 + (index % width) as u32;
        let y = patch.y as u32 + (index / width) as u32;
        let actual = [pixel[2], pixel[1], pixel[0], pixel[3]];
        let expected = expected.get_pixel(x, y).0;
        assert_eq!(actual[3], 255);
        assert!(
            actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 1),
            "{x},{y}: {actual:?} vs {expected:?}"
        );
    }

    let outside = layer(&rectangle(-30.), (-60., -20., 140., 110.));
    let corner = &outside.image.as_bytes(0).unwrap()[..4];
    assert_eq!(corner[3], 0);
}

#[test]
fn large_redaction_layers_match_export_at_4k_and_when_scaled() {
    let width = 4096u32;
    let height = 2160u32;
    let mut base = Pixmap::new(width, height).unwrap();
    for y in 0..height {
        for x in 0..width {
            let red = if (x / 3 + y / 5).is_multiple_of(2) {
                24
            } else {
                224
            };
            let green = (y % 32 * 6) as u8;
            let offset = ((y * width + x) * 4) as usize;
            base.data_mut()[offset..offset + 4].copy_from_slice(&[red, green, 80, 255]);
        }
    }
    let source = render_image(&base);
    let surface = Surface {
        image_id: Some(source.id),
        width,
        height,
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
        let redact = Annotation::Redact {
            id: format!("large-{style}"),
            x: 0.,
            y: 0.,
            width: f64::from(width),
            height: f64::from(height),
            style: style.into(),
            intensity: 5.,
        };
        let _ = begin_frame(&[]);
        let patch = composite_layer(
            Some(source.id),
            LayerSlot::Committed,
            &renderer::screenshot_paints([&redact].into_iter()),
            &surface,
            (0., 0., f64::from(width), f64::from(height)),
            LayerBacking::Image,
        )
        .unwrap();
        let mut expected = Canvas::from_pixmap(base.clone());
        renderer::draw_all_screenshot(&mut expected, std::slice::from_ref(&redact), 1.0);
        let expected_rgba = crate::editor::export::to_rgba(expected.pixmap());
        let patch_size = patch.image.size(0);
        let pw = u32::from(patch_size.width);
        let ph = u32::from(patch_size.height);
        assert_eq!((pw, ph), (width, height));
        let patch_bytes = patch.image.as_bytes(0).unwrap();
        for sy in [0u32, 52, 516, 1028, 1540, 2052, 2159] {
            for sx in [0u32, 52, 1004, 2044, 3076, 4052, 4095] {
                let off = ((sy * pw + sx) * 4) as usize;
                let actual = [
                    patch_bytes[off + 2],
                    patch_bytes[off + 1],
                    patch_bytes[off],
                    patch_bytes[off + 3],
                ];
                let exp = expected_rgba.get_pixel(sx, sy).0;
                assert!(
                    actual.iter().zip(exp).all(|(a, e)| a.abs_diff(e) <= 1),
                    "{style} mismatch at ({sx},{sy}): actual={actual:?} expected={exp:?}"
                );
            }
        }
    }

    let (tall_w, tall_h) = (128u32, 16_640u32);
    let mut tall_base = Pixmap::new(tall_w, tall_h).unwrap();
    for y in 0..tall_h {
        for x in 0..tall_w {
            let red = if (x / 3 + y / 5).is_multiple_of(2) {
                24
            } else {
                224
            };
            let green = (y % 32 * 6) as u8;
            let offset = ((y * tall_w + x) * 4) as usize;
            tall_base.data_mut()[offset..offset + 4].copy_from_slice(&[red, green, 80, 255]);
        }
    }
    let tall_source = render_image(&tall_base);
    let tall_surface = Surface {
        image_id: Some(tall_source.id),
        width: tall_w,
        height: tall_h,
        offset_x: 0.,
        offset_y: 0.,
        source_is_composed: false,
        align_to_composition_grid: false,
        native_scale: 1.,
        rounded_clip: None,
        pixels: tall_source.as_bytes(0),
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    let tall_redact = Annotation::Redact {
        id: "tall-pixelate".into(),
        x: 0.,
        y: 0.,
        width: f64::from(tall_w),
        height: f64::from(tall_h),
        style: "pixelate".into(),
        intensity: 5.,
    };
    let _ = begin_frame(&[]);
    let tall_patch = composite_layer(
        Some(tall_source.id),
        LayerSlot::Committed,
        &renderer::screenshot_paints([&tall_redact].into_iter()),
        &tall_surface,
        (0., 0., f64::from(tall_w), f64::from(tall_h)),
        LayerBacking::Image,
    )
    .unwrap();
    let mut tall_expected = Canvas::from_pixmap(tall_base);
    renderer::draw_all_screenshot(&mut tall_expected, std::slice::from_ref(&tall_redact), 1.0);
    let tall_expected_rgba = crate::editor::export::to_rgba(tall_expected.pixmap());
    let tall_size = tall_patch.image.size(0);
    let (tpw, tph) = (u32::from(tall_size.width), u32::from(tall_size.height));
    assert!(tph < tall_h);
    let tall_bytes = tall_patch.image.as_bytes(0).unwrap();
    for sy in [55u32, 4105, 8205, 12305, 16505] {
        let py = ((f64::from(sy) + 0.5) * f64::from(tph) / f64::from(tall_h)) as u32;
        for sx in [25u32, 65, 105] {
            let px = ((f64::from(sx) + 0.5) * f64::from(tpw) / f64::from(tall_w)) as u32;
            let off = ((py * tpw + px) * 4) as usize;
            let actual = [
                tall_bytes[off + 2],
                tall_bytes[off + 1],
                tall_bytes[off],
                tall_bytes[off + 3],
            ];
            let exp = tall_expected_rgba.get_pixel(sx, sy).0;
            assert!(
                actual.iter().zip(exp).all(|(a, e)| a.abs_diff(e) <= 3),
                "scaled mismatch at ({sx},{sy}) -> ({px},{py}): actual={actual:?} expected={exp:?}"
            );
        }
    }
}
