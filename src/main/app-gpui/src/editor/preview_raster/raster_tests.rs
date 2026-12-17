use super::tests::{assert_matches, base_pixmap, highlight, number, patch, pen, text, to_bgra};
use super::*;
use tiny_skia::{BlendMode, Transform};

#[test]
fn redaction_patch_samples_the_backdrop_before_filtering() {
    let foreground =
        crate::editor::export::from_rgba(&image::RgbaImage::from_fn(100, 80, |x, y| {
            image::Rgba([
                220,
                70,
                90,
                if (30..70).contains(&x) && (20..60).contains(&y) {
                    128
                } else {
                    255
                },
            ])
        }))
        .unwrap();
    let source = render_image(&foreground);
    for transparent in [false, true] {
        let background = if transparent {
            crate::editor::export::from_rgba(&image::RgbaImage::from_fn(124, 104, |x, y| {
                image::Rgba([
                    80,
                    110,
                    150,
                    if (4..120).contains(&x) && (4..100).contains(&y) {
                        255
                    } else {
                        0
                    },
                ])
            }))
            .unwrap()
        } else {
            base_pixmap(124, 104)
        };
        let backdrop = render_image(&background);
        for matte in [[240, 240, 240], [24, 24, 27]] {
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
                matte: Some(matte),
                matte_image: Some((&backdrop, 12., 12.)),
                composite_backdrop: true,
            };
            for style in ["blur", "pixelate", "blackout"] {
                for (left, top) in [(32., 22.), (-5., 22.), (90., 22.), (32., -5.), (32., 70.)] {
                    let annotation = Annotation::Redact {
                        id: style.into(),
                        x: left,
                        y: top,
                        width: 40.,
                        height: 30.,
                        style: style.into(),
                        intensity: 2.,
                    };
                    let mut expected = Canvas::from_pixmap(background.clone());
                    expected.draw_pixmap(foreground.as_ref(), 12., 12., 100., 80.);
                    expected.translate(12., 12.);
                    renderer::draw_screenshot(&mut expected, &annotation, 1.);
                    let mut expected = expected.into_pixmap();
                    let mut paint = tiny_skia::Paint::default();
                    paint.set_color_rgba8(matte[0], matte[1], matte[2], 255);
                    paint.blend_mode = BlendMode::DestinationOver;
                    expected.fill_rect(
                        tiny_skia::Rect::from_xywh(0., 0., 124., 104.).unwrap(),
                        &paint,
                        Transform::identity(),
                        None,
                    );
                    let actual = patch(&annotation, &[], &surface, 1.).unwrap();
                    for y in 0..actual.pixmap.height() {
                        for x in 0..actual.pixmap.width() {
                            let pixel = actual.pixmap.pixel(x, y).unwrap();
                            let expected = expected
                                .pixel(
                                    (actual.x as i32 + x as i32 + 12) as u32,
                                    (actual.y as i32 + y as i32 + 12) as u32,
                                )
                                .unwrap();
                            assert!(
                                pixel.red().abs_diff(expected.red()) <= 2
                                    && pixel.green().abs_diff(expected.green()) <= 2
                                    && pixel.blue().abs_diff(expected.blue()) <= 2
                                    && pixel.alpha() == expected.alpha(),
                                "transparent {transparent}, matte {matte:?}, {style} at {left},{top}, pixel {x},{y}: {pixel:?} vs {expected:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn fractional_layout_redaction_sampling_matches_export() {
    let settings = crate::editor::wallpaper::WallpaperSettings {
        padding: 20.,
        inset: 8.,
        aspect_ratio: "4:3".into(),
        ..Default::default()
    };
    let ((width, height), (x, y, _, _)) =
        crate::editor::wallpaper::layout(&settings, 100., 80., 1., false);
    assert_ne!(x, x.round());
    let (width, height) = (width.round() as u32, height.round() as u32);
    let (snapped_x, snapped_y) = (x.round(), y.round());
    let foreground = crate::editor::export::from_rgba(&image::RgbaImage::from_pixel(
        100,
        80,
        image::Rgba([220, 70, 90, 128]),
    ))
    .unwrap();
    let background =
        crate::editor::export::from_rgba(&image::RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([
                80,
                110,
                150,
                if (33..149).contains(&x) && (20..116).contains(&y) {
                    255
                } else {
                    0
                },
            ])
        }))
        .unwrap();
    let source = render_image(&foreground);
    let backdrop = render_image(&background);
    let annotation = Annotation::Redact {
        id: "fractional-offset".into(),
        x: -12.,
        y: 22.,
        width: 40.,
        height: 30.,
        style: "blur".into(),
        intensity: 2.,
    };
    let mut expected = Canvas::from_pixmap(background);
    expected.draw_pixmap(
        foreground.as_ref(),
        snapped_x as f32,
        snapped_y as f32,
        100.,
        80.,
    );
    expected.translate(snapped_x as f32, snapped_y as f32);
    renderer::draw_screenshot(&mut expected, &annotation, 1.);
    for offset in [x, snapped_x] {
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
            matte_image: Some((&backdrop, offset, snapped_y)),
            composite_backdrop: true,
        };
        let actual = patch(&annotation, &[], &surface, 1.).unwrap();
        let mut worst = 0;
        for row in 0..actual.pixmap.height() {
            for column in 0..actual.pixmap.width() {
                let actual_pixel = actual.pixmap.pixel(column, row).unwrap();
                let expected_pixel = expected
                    .pixmap()
                    .pixel(
                        (actual.x as i32 + column as i32 + snapped_x as i32) as u32,
                        (actual.y as i32 + row as i32 + snapped_y as i32) as u32,
                    )
                    .unwrap();
                for (actual, expected) in [
                    (actual_pixel.red(), expected_pixel.red()),
                    (actual_pixel.green(), expected_pixel.green()),
                    (actual_pixel.blue(), expected_pixel.blue()),
                    (actual_pixel.alpha(), expected_pixel.alpha()),
                ] {
                    worst = worst.max(actual.abs_diff(expected));
                }
            }
        }
        assert!(worst <= 2, "offset {offset}, worst {worst}");
    }
}

#[test]
fn interior_blur_sampling_stays_within_the_patch_budget() {
    let surface = Surface {
        image_id: None,
        width: 4000,
        height: 3000,
        offset_x: 0.,
        offset_y: 0.,
        source_is_composed: true,
        align_to_composition_grid: false,
        native_scale: 2.,
        rounded_clip: None,
        pixels: None,
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    let annotation = Annotation::Redact {
        id: "large-blur".into(),
        x: 400.,
        y: 400.,
        width: 3000.,
        height: 1800.,
        style: "blur".into(),
        intensity: 10.,
    };
    let (left, top, right, bottom) = raster_bounds(&annotation, &surface, 1.).unwrap();
    assert!((right - left) * (bottom - top) < MAX_PATCH_PIXELS);
}

#[test]
fn blur_patches_sample_at_low_zoom() {
    let mut base = Pixmap::new(256, 256).unwrap();
    for y in 0..256 {
        for x in 0..256 {
            let value = if (x / 3 + y / 5) % 2 == 0 { 255 } else { 0 };
            let index = (y * 256 + x) as usize * 4;
            base.data_mut()[index..index + 4].copy_from_slice(&[value, value, value, 255]);
        }
    }
    let bgra = to_bgra(&base);
    let scale = 0.3125;
    let mut cases = (40..48)
        .map(|x| (f64::from(x), 40., f64::from(x), 48.))
        .collect::<Vec<_>>();
    cases.extend([
        (-8., 40., 0., 48.),
        (40., -8., 48., 0.),
        (236., 40., 236., 48.),
        (40., 236., 48., 236.),
        (-8., -8., 0., 0.),
        (236., 236., 236., 236.),
    ]);
    for (offset_x, offset_y) in [(0., 0.), (16., -16.)] {
        let surface = Surface {
            image_id: None,
            width: 256,
            height: 256,
            offset_x,
            offset_y,
            source_is_composed: true,
            align_to_composition_grid: false,
            native_scale: 1.25,
            rounded_clip: None,
            pixels: Some(&bgra),
            matte: None,
            matte_image: None,
            composite_backdrop: false,
        };
        for &(blur_x, blur_y, rectangle_x, rectangle_y) in &cases {
            let blur = Annotation::Redact {
                id: "blur".into(),
                x: blur_x - offset_x,
                y: blur_y - offset_y,
                width: 100.,
                height: 100.,
                style: "blur".into(),
                intensity: 1.,
            };
            let rectangle = Annotation::Rectangle {
                id: "rectangle".into(),
                x: rectangle_x - offset_x,
                y: rectangle_y - offset_y,
                width: 30.,
                height: 30.,
                stroke: "#ff00ff".into(),
                stroke_width: 1.,
                fill: None,
            };
            for later in [false, true] {
                let actual = if later {
                    patch(&rectangle, &[&blur], &surface, scale)
                } else {
                    patch(&blur, &[], &surface, scale)
                }
                .unwrap();
                let mut expected = Canvas::new(80, 80).unwrap();
                expected.scale(scale as f32, scale as f32);
                expected.draw_pixmap(base.as_ref(), 0., 0., 256., 256.);
                expected.translate(offset_x as f32, offset_y as f32);
                renderer::draw_screenshot(&mut expected, &blur, surface.native_scale);
                if later {
                    renderer::draw_screenshot(&mut expected, &rectangle, surface.native_scale);
                }
                let expected = expected.into_pixmap();
                let left = ((actual.x + offset_x) * scale).round() as u32;
                let top = ((actual.y + offset_y) * scale).round() as u32;
                for y in 0..actual.pixmap.height() {
                    for x in 0..actual.pixmap.width() {
                        let actual = actual.pixmap.pixel(x, y).unwrap();
                        let expected = expected.pixel(left + x, top + y).unwrap();
                        for (actual, expected) in [
                            (actual.red(), expected.red()),
                            (actual.green(), expected.green()),
                            (actual.blue(), expected.blue()),
                            (actual.alpha(), expected.alpha()),
                        ] {
                            assert!(
                                actual.abs_diff(expected) <= 1,
                                "later {later}, surface {offset_x},{offset_y}, blur {blur_x},{blur_y}, pixel {x},{y}: {actual} vs {expected}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn highlight_previews_as_it_exports() {
    let base = base_pixmap(140, 110);
    assert_matches(&base, &[highlight()], 1.0);
}

#[test]
fn shapes_preview_as_they_export_at_each_dpi_scale() {
    let base = base_pixmap(180, 140);
    let mut shapes = vec![
        Annotation::Rectangle {
            id: "rectangle".into(),
            x: 110.5,
            y: 95.5,
            width: -90.,
            height: -65.,
            stroke: "#f43f5e".into(),
            stroke_width: 3.,
            fill: Some("#40a08080".into()),
        },
        Annotation::Circle {
            id: "circle".into(),
            x: 85.5,
            y: 65.5,
            radius: 35.,
            stroke: "#f43f5e".into(),
            stroke_width: 3.,
            fill: None,
        },
        Annotation::Line {
            id: "line".into(),
            points: [10.5, 20.5, 150.5, 100.5],
            stroke: "#f43f5e".into(),
            stroke_width: 2.5,
        },
    ];
    for style in ["standard", "double", "curved", "double-curved"] {
        for bend_offset in [
            None,
            Some(crate::editor::annotations::Offset { x: 0., y: -100. }),
        ] {
            shapes.push(Annotation::Arrow {
                id: format!("arrow-{style}-{bend_offset:?}"),
                points: [15., 75., 155., 85.],
                stroke: "#f43f5e".into(),
                stroke_width: 4.,
                arrow_style: Some(style.into()),
                bend_offset,
            });
        }
    }
    for scale in [1., 1.25, 1.5, 2.] {
        for shape in &shapes {
            assert_matches(&base, std::slice::from_ref(shape), scale);
        }
        assert_matches(&base, &shapes, scale);
    }
}

#[test]
fn overlapping_highlights_preview_as_they_export() {
    let base = base_pixmap(140, 110);
    let mut second = highlight();
    if let Annotation::Highlight { id, points, .. } = &mut second {
        *id = "highlight-2".into();
        *points = vec![20.0, 60.0, 50.0, 80.0, 80.0, 62.0, 110.0, 84.0];
    }
    assert_matches(&base, &[highlight(), second], 1.0);
}

#[test]
fn number_badge_previews_as_it_exports() {
    let base = base_pixmap(140, 110);
    assert_matches(&base, &[number()], 1.0);
}

#[test]
fn text_previews_as_it_exports() {
    if !crate::editor::text_render::is_available() {
        return;
    }
    let base = base_pixmap(180, 110);
    assert_matches(&base, &[text(None)], 1.0);
    assert_matches(&base, &[text(Some(24.0))], 1.0);
}

#[test]
fn annotations_match_at_a_zoomed_scale() {
    if !crate::editor::text_render::is_available() {
        return;
    }
    let base = base_pixmap(140, 110);
    assert_matches(&base, &[pen(6.0)], 2.0);
    assert_matches(&base, &[highlight()], 2.0);
    assert_matches(&base, &[number()], 2.0);
    assert_matches(&base, &[text(None)], 2.0);
    assert_matches(&base, &[pen(6.0), highlight(), number(), text(None)], 2.0);
}
