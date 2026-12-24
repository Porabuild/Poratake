use super::*;
use herogpui::test::TestWindowExt;

#[test]
fn opaque_png_save_can_use_the_source_and_matches_the_composition() {
    for alpha in [255, 128] {
        let source = image::RgbaImage::from_fn(33, 25, |x, y| {
            image::Rgba([x as u8 * 7, y as u8 * 9, 140, alpha])
        });
        let snapshot = || ScreenshotComposition {
            base_image: Some(Arc::new(BaseImage::new(source.clone()))),
            width: 33,
            height: 25,
            annotations: Vec::new(),
            extra_annotations: Vec::new(),
            wallpaper: Default::default(),
            layers: Vec::new(),
            scale: 2.0,
        };
        assert_eq!(snapshot().opaque_png_source().is_some(), alpha == 255);
        let composed = crate::render::images::encode_srgb_png(&snapshot().render()).unwrap();
        let actual = image::load_from_memory(
            &snapshot()
                .encode(crate::render::images::ImageOutputFormat::Png)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(actual, image::load_from_memory(&composed).unwrap());

        let mut framed = snapshot();
        framed.wallpaper.padding = 5.0;
        assert!(framed.opaque_png_source().is_none());
    }
}

#[test]
fn jpeg_save_matches_the_png_based_encoding() {
    let base = Arc::new(BaseImage::new(image::RgbaImage::from_fn(32, 24, |x, y| {
        image::Rgba([x as u8 * 8, y as u8 * 10, 140, (x + y) as u8 * 4])
    })));
    let snapshot = || ScreenshotComposition {
        base_image: Some(base.clone()),
        width: 32,
        height: 24,
        annotations: Vec::new(),
        extra_annotations: Vec::new(),
        wallpaper: Default::default(),
        layers: Vec::new(),
        scale: 1.0,
    };
    let png = snapshot()
        .encode(crate::render::images::ImageOutputFormat::Png)
        .unwrap();
    let rgb = image::load_from_memory(&png).unwrap().into_rgb8();
    let mut expected = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut expected, 92)
        .encode_image(&rgb)
        .unwrap();
    assert_eq!(
        snapshot()
            .encode(crate::render::images::ImageOutputFormat::Jpeg)
            .unwrap(),
        expected
    );
}

#[test]
fn webp_save_round_trips_the_composition_and_preserves_alpha() {
    let base = Arc::new(BaseImage::new(image::RgbaImage::from_fn(24, 18, |x, y| {
        image::Rgba([
            x as u8 * 10,
            y as u8 * 12,
            140,
            if x < 12 { 255 } else { 128 },
        ])
    })));
    let snapshot = || ScreenshotComposition {
        base_image: Some(base.clone()),
        width: 24,
        height: 18,
        annotations: Vec::new(),
        extra_annotations: Vec::new(),
        wallpaper: Default::default(),
        layers: Vec::new(),
        scale: 1.0,
    };
    let rendered = snapshot().render();
    let webp = snapshot()
        .encode(crate::render::images::ImageOutputFormat::Webp)
        .unwrap();
    let decoded = crate::render::images::decode(&webp).unwrap().into_rgba8();
    assert_eq!(decoded, rendered);
}

#[test]
fn blackout_patch_covers_fractional_extents_and_clips_to_image() {
    let source = BaseImage::new(image::RgbaImage::from_pixel(
        32,
        24,
        image::Rgba([255, 255, 255, 255]),
    ));
    for (rect, expected) in [
        ((8.8, 3.8, 12.3, 12.3), (8, 3, 14, 14)),
        ((21.1, 16.1, -12.3, -12.3), (8, 3, 14, 14)),
        ((-2.5, 3.8, 12.3, 12.3), (0, 3, 10, 14)),
        ((28.8, 20.8, 12.3, 12.3), (28, 20, 4, 4)),
    ] {
        assert_eq!(redact_patch_bounds((32, 24), rect), Some(expected));
        let patch = render_redact_patch(&source, rect, "blackout", 5., 1.).unwrap();
        assert!(patch
            .image
            .as_bytes(0)
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [0, 0, 0, 255]));
    }
    assert!(render_redact_patch(&source, (8.8, 3.8, 0., 4.), "blackout", 5., 1.).is_none());
    assert!(render_redact_patch(&source, (8.8, 3.8, 4., 0.), "blackout", 5., 1.).is_none());
}

#[cfg(windows)]
#[herogpui::test]
fn screenshot_save_failure_is_visible_to_the_user(cx: &mut gpui::TestAppContext) {
    let notifications = crate::system::notification::capture_for_test();
    let error = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected failure");
    cx.update(|cx| {
        crate::editor::window::state::report_screenshot_save_failure(
            cx,
            std::path::Path::new("capture.png"),
            &error,
        );
    });
    assert_eq!(&*notifications.borrow(), &["Screenshot Save Failed"]);
}

#[herogpui::test]
fn oversized_tiles_follow_edits_and_backdrop_retirement(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("long.png");
    image::RgbaImage::from_pixel(17_000, 4, image::Rgba([220, 40, 60, 128]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(&source_path, window, cx);
        editor.file_path.clear();
        editor
    });
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            let old: Vec<_> = editor
                .image_tiles
                .iter()
                .map(|tile| tile.image.id)
                .collect();
            assert_eq!(old.len(), 3);
            editor.crop = Some((100., 0., 5_000., 4.));
            editor.apply_crop(cx);
            assert!(editor.image_tiles.is_empty());
            assert!(old.iter().all(|id| editor
                .retired_preview_edges
                .iter()
                .any(|image| image.id == *id)));
            assert_eq!(editor.image_width, 5_000.);
            editor.undo(cx);
            assert_eq!(editor.image_width, 17_000.);
            assert_eq!(editor.image_tiles.len(), 3);
            assert!(editor
                .image_tiles
                .iter()
                .all(|tile| !old.contains(&tile.image.id)));
            assert_eq!(
                editor
                    .base_image
                    .as_ref()
                    .unwrap()
                    .to_rgba8()
                    .get_pixel(0, 0)
                    .0,
                [220, 40, 60, 128]
            );
            editor.backdrop_tiles =
                crate::editor::image_tiles::create(editor.image.as_ref().unwrap());
            let backdrop_ids: Vec<_> = editor
                .backdrop_tiles
                .iter()
                .map(|tile| tile.image.id)
                .collect();
            assert_eq!(backdrop_ids.len(), 3);
            let matte = Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                image::Frame::new(image::RgbaImage::new(1, 1))
            ]));
            let matte_id = matte.id;
            editor.rounded_matte = Some(matte);
            editor.retire_backdrop();
            assert!(editor.backdrop_tiles.is_empty());
            assert!(editor.rounded_matte.is_none());
            assert!(editor
                .retired_preview_edges
                .iter()
                .any(|image| image.id == matte_id));
            assert!(backdrop_ids.iter().all(|id| editor
                .retired_preview_edges
                .iter()
                .any(|image| image.id == *id)));
        });
    });
}

#[herogpui::test]
fn simple_backdrop_refreshes_when_source_changes_at_same_size(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([240, 80, 64, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(&source_path, window, cx);
        editor.file_path.clear();
        editor
    });
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.wallpaper.padding = 20.;
            editor.refresh_backdrop(cx);
        });
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(16));
    cx.settle();
    let original = cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(editor.backdrop_composite);
        editor.backdrop.as_ref().unwrap().id
    });
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            let base = BaseImage::new(image::RgbaImage::from_pixel(
                8,
                8,
                image::Rgba([64, 80, 240, 255]),
            ));
            editor.image = Some(base.render_image());
            editor.base_image = Some(Arc::new(base));
            editor.refresh_backdrop(cx);
        });
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(16));
    cx.settle();
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(editor.backdrop_composite);
        assert_ne!(editor.backdrop.as_ref().unwrap().id, original);
    });
}

#[herogpui::test]
fn a_backdrop_render_coalesces_changes_that_arrive_while_it_runs(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([240, 80, 64, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(&source_path, window, cx);
        editor.file_path.clear();
        editor
    });
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.wallpaper.padding = 20.;
            editor.refresh_backdrop(cx);
            assert!(editor.backdrop_in_flight);
            assert!(!editor.backdrop_pending);
            editor.wallpaper.padding = 40.;
            editor.refresh_backdrop(cx);
            assert!(editor.backdrop_pending);
        });
    });
    for _ in 0..8 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.settle();
        if !cx.update(|_, cx| editor.read(cx).backdrop_in_flight) {
            break;
        }
    }
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(!editor.backdrop_in_flight);
        assert!(!editor.backdrop_pending);
        let expected = (8.0 + 40.0 * editor.native_scale * 2.0).round() as u32;
        let size = editor.backdrop.as_ref().unwrap().size(0);
        assert_eq!(u32::from(size.width), expected);
        assert_eq!(u32::from(size.height), expected);
    });
}

#[herogpui::test]
fn backdrop_renders_immediately_without_debounce_timer(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(16, 12, image::Rgba([40, 120, 220, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(&source_path, window, cx);
        editor.file_path.clear();
        editor
    });
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor
                .wallpaper
                .set_gradient(crate::editor::wallpaper::preset("crimson-wave"));
            editor.wallpaper.padding = 24.;
            editor.refresh_backdrop(cx);
            editor.sync_snapshot(cx);
            assert!(matches!(
                editor.snapshot.borrow().live_background,
                LiveBackground::Image { cover: true, .. }
            ));
        });
    });
    cx.settle();
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(!editor.backdrop_in_flight);
        assert!(editor.backdrop.is_some());
    });
}

#[herogpui::test]
fn geometry_and_inset_drag_keeps_live_background_and_inset_color_without_blank_frame(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(24, 18, image::Rgba([24, 180, 96, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(&source_path, window, cx);
        editor.file_path.clear();
        editor
    });
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor
                .wallpaper
                .set_gradient(crate::editor::wallpaper::preset("crimson-wave"));
            editor.wallpaper.padding = 30.;
            editor.refresh_backdrop(cx);
        });
    });
    cx.settle();
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.wallpaper.padding = 60.;
            editor.wallpaper.inset = 20.;
            editor.wallpaper.corners = 32.;
            editor.wallpaper.shadow = 80.;
            editor.refresh_backdrop(cx);
            editor.sync_snapshot(cx);
            let snapshot = editor.snapshot.borrow();
            assert!(snapshot.backdrop.is_none());
            assert!(matches!(
                snapshot.live_background,
                LiveBackground::Image { cover: true, .. }
            ));
            assert_eq!(snapshot.inset_color.as_deref(), Some("#18b460"));
        });
    });
    cx.settle();
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(editor.backdrop.is_some());
        assert!(!editor.backdrop_in_flight);
    });
}

#[herogpui::test]
fn noise_drag_preserves_backdrop_and_converges_without_clock_advance(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(16, 16, image::Rgba([80, 90, 100, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(&source_path, window, cx);
        editor.file_path.clear();
        editor
    });
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor
                .wallpaper
                .set_gradient(crate::editor::wallpaper::preset("ocean"));
            editor.wallpaper.padding = 20.;
            editor.refresh_backdrop(cx);
        });
    });
    cx.settle();
    let before = cx.update(|_, cx| editor.read(cx).backdrop.clone().unwrap());
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.wallpaper.noise = 35.;
            editor.refresh_backdrop(cx);
            assert!(editor
                .backdrop
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &before)));
            editor.wallpaper.noise = 70.;
            editor.refresh_backdrop(cx);
            assert!(editor
                .backdrop
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &before)));
            assert!(editor.backdrop_pending);
        });
    });
    cx.settle();
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(!editor.backdrop_in_flight);
        assert!(!editor.backdrop_pending);
        let final_backdrop = editor.backdrop.as_ref().unwrap();
        assert_ne!(final_backdrop.id, before.id);
        assert_eq!(
            editor.rendered_backdrop_key.as_ref().map(|key| key.0.noise),
            Some(70.)
        );
    });
}

#[herogpui::test]
fn zoom_backdrop_replacement_drops_previous_atlas_image(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(1200, 900, image::Rgba([64, 112, 192, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(&source_path, window, cx);
        editor.file_path.clear();
        editor
    });
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        editor.update(cx, |editor, cx| {
            editor.set_zoom(2.0, cx);
            cx.notify();
        });
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    let first_image = cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        let image = editor.read(cx).zoom_backdrop.as_ref().unwrap().image();
        assert!(window.has_image_atlas_entry(&image));
        image
    });
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.set_zoom(2.5, cx);
            cx.notify();
        });
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    let second_image = cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        assert!(!window.has_image_atlas_entry(&first_image));
        let image = editor.read(cx).zoom_backdrop.as_ref().unwrap().image();
        assert!(window.has_image_atlas_entry(&image));
        image
    });
    assert!(!Arc::ptr_eq(&first_image, &second_image));
}

#[cfg(target_os = "macos")]
#[herogpui::test]
fn oversized_rounded_backdrop_refreshes_when_source_changes(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(17_000, 8, image::Rgba([240, 80, 64, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(&source_path, window, cx);
        editor.file_path.clear();
        editor
    });
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.wallpaper.padding = 20.;
            editor.wallpaper.corners = 4.;
            editor.refresh_backdrop(cx);
        });
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(16));
    cx.settle();
    let original = cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(editor.rounded_matte.is_some());
        editor.backdrop.as_ref().unwrap().id
    });
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            let base = BaseImage::new(image::RgbaImage::from_pixel(
                17_000,
                8,
                image::Rgba([64, 80, 240, 255]),
            ));
            editor.replace_image(base.render_image());
            editor.base_image = Some(Arc::new(base));
            editor.refresh_backdrop(cx);
        });
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(16));
    cx.settle();
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(editor.rounded_matte.is_some());
        assert_ne!(editor.backdrop.as_ref().unwrap().id, original);
    });
}

#[herogpui::test]
fn reset_zoom_button_accepts_a_pointer_press(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::new(320, 240).save(&source).unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(source.to_str().unwrap(), window, cx);
        editor.file_path.clear();
        editor
    });
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.apply_option_for_test(EditorOption::Zoom(1.5), cx);
        });
        window.refresh();
    });
    cx.settle();
    assert_eq!(cx.update(|_, app| editor.read(app).zoom), 1.5);
    let bounds = cx.expect("zoom-reset-button");
    assert_eq!(bounds.size.width, px(chrome::ZOOM_RESET_MIN));
    let center_y = bounds.center().y;

    cx.click_at(gpui::point(bounds.left() + px(2.0), center_y));

    assert_eq!(cx.update(|_, app| editor.read(app).zoom), 1.0);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.apply_option_for_test(EditorOption::Zoom(1.5), cx);
        });
        window.refresh();
    });
    cx.settle();
    cx.click_at(gpui::point(bounds.right() - px(2.0), center_y));
    assert_eq!(cx.update(|_, app| editor.read(app).zoom), 1.0);
}

#[herogpui::test]
fn background_image_picker_ignores_cancel_and_superseded_drafts(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([240, 80, 64, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        EditorWindow::from_file(&source_path, window, cx)
    });
    editor.update(cx, |editor, cx| editor.open_background_editor(None, cx));

    let generation = cx.update(|_, app| editor.read(app).background_editor_generation);
    let preview = render_image_from_base(&image::DynamicImage::ImageRgba8(
        image::RgbaImage::from_pixel(8, 8, image::Rgba([240, 80, 64, 255])),
    ));
    editor.update(cx, |editor, cx| {
        editor.background_picker_open = true;
        editor.finish_background_image_picker(generation, None, None, cx);
        assert!(!editor.background_picker_open);
        assert!(editor
            .background_editor
            .as_ref()
            .unwrap()
            .image_url
            .is_none());

        editor.background_picker_open = true;
        editor.open_background_editor(None, cx);
        editor.finish_background_image_picker(
            generation,
            Some(source_path.clone()),
            Some(preview.clone()),
            cx,
        );
        assert!(!editor.background_picker_open);
        assert!(editor
            .background_editor
            .as_ref()
            .unwrap()
            .image_url
            .is_none());

        let generation = editor.background_editor_generation;
        editor.background_picker_open = true;
        editor.finish_background_image_picker(
            generation,
            Some(source_path.clone()),
            Some(preview.clone()),
            cx,
        );
        let draft = editor.background_editor.as_ref().unwrap();
        assert_eq!(draft.image_url.as_deref(), Some(source_path.as_str()));
        assert!(draft.preview.is_some());
        assert!(!editor.background_picker_open);
    });
}

#[herogpui::test]
fn background_image_picker_keeps_replacement_draft_until_preview_load_finishes(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([240, 80, 64, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store.clone()));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        EditorWindow::from_file(&source_path, window, cx)
    });
    editor.update(cx, |editor, cx| {
        let mut draft = BackgroundDraft::new(
            Some("existing".into()),
            BACKGROUND_DEFAULT_COLORS
                .iter()
                .map(|color| color.to_string())
                .collect(),
            135.0,
            cx,
        );
        draft.draft_type = BackgroundDraftType::Image;
        draft.image_url = Some("old-image.png".into());
        editor.background_editor = Some(draft);
        editor.background_picker_open = true;
        let generation = editor.background_editor_generation;

        editor.save_background_editor(cx);

        assert!(editor.background_picker_open);
        assert_eq!(
            editor
                .background_editor
                .as_ref()
                .and_then(|draft| draft.image_url.as_deref()),
            Some("old-image.png")
        );
        assert!(store.get().wallpaper.custom_backgrounds.is_empty());

        let preview = render_image_from_base(&image::DynamicImage::ImageRgba8(
            image::RgbaImage::from_pixel(8, 8, image::Rgba([240, 80, 64, 255])),
        ));
        editor.finish_background_image_picker(
            generation,
            Some(source_path.clone()),
            Some(preview),
            cx,
        );
        assert!(!editor.background_picker_open);

        editor.save_background_editor(cx);
        assert_eq!(
            store
                .get()
                .wallpaper
                .custom_backgrounds
                .iter()
                .find(|background| background.id == "existing")
                .and_then(|background| match &background.data {
                    crate::config::schema::CustomBackgroundData::Image { data } => {
                        Some(data.image_url.as_str())
                    }
                    _ => None,
                }),
            Some(source_path.as_str())
        );
    });
}

#[herogpui::test]
fn editor_copy_publishes_the_requested_composition(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(160, 100, image::Rgba([72, 104, 224, 255]))
        .save(&path)
        .unwrap();
    let path = path.to_str().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, config.clone()));

    for close_on_copy in [false, true] {
        config.update(|config| config.screenshot.close_on_copy = close_on_copy);
        let (handle, expected) = cx.update(|cx| {
            use crate::system::clipboard::ClipboardService;
            ClipboardService::write_text(cx, String::new());
            assert!(crate::open_editor_with_state(
                cx,
                path,
                Some(Default::default())
            ));
            let handle = cx
                .windows()
                .into_iter()
                .find_map(|handle| handle.downcast::<EditorWindow>())
                .unwrap();
            let expected = handle
                .update(cx, |editor, window, cx| {
                    editor.wallpaper.padding = 20.;
                    let expected = editor.export_png().unwrap();
                    editor.copy_to_clipboard(window, cx);
                    assert!(editor.copy_pending);
                    assert!(ClipboardService::read_image(cx).is_none());
                    editor.wallpaper.padding = 40.;
                    expected
                })
                .unwrap();
            (handle, expected)
        });

        cx.run_until_parked();
        cx.update(|cx| {
            let copied = crate::system::clipboard::ClipboardService::read_image(cx).unwrap();
            assert_eq!(copied.bytes, expected);
            if close_on_copy {
                assert!(handle.update(cx, |_, _, _| ()).is_err());
            } else {
                handle
                    .update(cx, |editor, window, _| {
                        assert!(!editor.copy_pending);
                        assert!(editor.is_copied);
                        window.remove_window();
                    })
                    .unwrap();
            }
        });
    }
}

#[herogpui::test]
fn cloud_upload_sends_the_requested_composition(cx: &mut gpui::TestAppContext) {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let url = format!("http://{address}/screenshot.png");
    let response_url = url.clone();
    let receiver = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut request = BufReader::new(stream);
        let mut line = String::new();
        request.read_line(&mut line).unwrap();
        assert!(line.starts_with("POST /upload "));
        let mut length = None;
        loop {
            line.clear();
            assert!(request.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("Content-Length") {
                    length = Some(value.trim().parse().unwrap());
                }
            }
        }
        let mut payload = vec![0; length.unwrap()];
        request.read_exact(&mut payload).unwrap();
        write!(
            request.get_mut(),
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_url}",
            response_url.len(),
        )
        .unwrap();
        payload
    });

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.png");
    image::RgbaImage::from_pixel(160, 100, image::Rgba([72, 104, 224, 255]))
        .save(&path)
        .unwrap();
    let path = path.to_str().unwrap();
    let config = Arc::new(
        crate::config::store::ConfigStore::load_at(dir.path().join("config.json")).unwrap(),
    );
    config.update(|config| {
        config.cloud.enabled = true;
        config.cloud.active_provider = "rest".into();
        config.cloud.rest.url = format!("http://{address}/upload");
        config.cloud.rest.response_is_plain_text = true;
    });
    let (handle, expected) = cx.update(|cx| {
        crate::state::set_test_state(cx, config);
        assert!(crate::open_editor_with_state(
            cx,
            path,
            Some(Default::default())
        ));
        let handle = cx
            .windows()
            .into_iter()
            .find_map(|handle| handle.downcast::<EditorWindow>())
            .unwrap();
        let expected = handle
            .update(cx, |editor, _, cx| {
                editor.wallpaper.padding = 20.;
                let expected = editor.export_png().unwrap();
                editor.upload_to_cloud(cx);
                assert_eq!(editor.cloud_upload, crate::cloud::UploadState::Uploading);
                editor.wallpaper.padding = 40.;
                expected
            })
            .unwrap();
        (handle, expected)
    });
    cx.run_until_parked();
    handle
        .update(cx, |editor, _, _| {
            assert_eq!(editor.cloud_upload, crate::cloud::UploadState::Success);
        })
        .unwrap();
    cx.update(|cx| {
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(url.as_str())
        );
    });
    let payload = receiver.join().unwrap();
    assert!(payload.windows(expected.len()).any(|part| part == expected));
}

#[herogpui::test]
fn wallpaper_export_matches_polish_at_two_x(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(1600, 1000, image::Rgba([240, 80, 64, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        window.set_scale_factor(2.);
        let mut editor = EditorWindow::from_file(source.to_str().unwrap(), window, cx);
        editor.file_path.clear();
        editor.wallpaper.padding = 50.;
        editor.wallpaper.corners = 12.;
        editor
    });
    let bytes = cx.update(|_, cx| editor.read(cx).export_png().unwrap());
    assert_eq!(
        image::load_from_memory(&bytes)
            .unwrap()
            .to_rgba8()
            .dimensions(),
        (1800, 1200)
    );
}

#[herogpui::test]
fn reopening_framed_balanced_layers_restores_crop_and_inset(cx: &mut gpui::TestAppContext) {
    use crate::editor::layers::{Edge, ImageLayer};

    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_fn(100, 80, |x, y| {
        if (30..80).contains(&x) && (25..65).contains(&y) {
            image::Rgba([64, 112, 192, 255])
        } else if (10..90).contains(&x) && (10..70).contains(&y) {
            image::Rgba([235, 235, 235, 255])
        } else {
            image::Rgba([255, 255, 255, 255])
        }
    })
    .save(&source)
    .unwrap();
    let attached = directory.path().join("top.png");
    image::RgbaImage::from_pixel(40, 20, image::Rgba([240, 80, 64, 255]))
        .save(&attached)
        .unwrap();
    let attached_right = directory.path().join("right.png");
    image::RgbaImage::from_pixel(30, 40, image::Rgba([72, 192, 112, 255]))
        .save(&attached_right)
        .unwrap();
    let mut wallpaper = crate::editor::wallpaper::WallpaperSettings {
        balance: true,
        inset: 4.0,
        spacing: 5.0,
        ..crate::editor::wallpaper::WallpaperSettings::default()
    };
    wallpaper.window_frame.style = "windows-dark".into();
    let persisted = PersistedEditorState {
        annotations: vec![Annotation::Rectangle {
            id: "balance-probe".into(),
            x: 35.0,
            y: 30.0,
            width: 10.0,
            height: 10.0,
            stroke: "#ff00ff".into(),
            stroke_width: 2.0,
            fill: None,
        }],
        extra_annotations: Vec::new(),
        wallpaper,
        layers: vec![
            ImageLayer {
                id: "top".into(),
                image_url: attached.to_string_lossy().into_owned(),
                natural_width: 40.0,
                natural_height: 20.0,
                edge: Edge::Top,
            },
            ImageLayer {
                id: "right".into(),
                image_url: attached_right.to_string_lossy().into_owned(),
                natural_width: 30.0,
                natural_height: 40.0,
                edge: Edge::Right,
            },
        ],
    };
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, move |window, cx| {
        window.set_scale_factor(1.0);
        let mut editor = EditorWindow::from_file_with_state(&source_path, persisted, window, cx);
        editor.file_path.clear();
        editor
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(16));
    cx.settle();

    let (crop, content_size, inset_color, exported, selected) = cx.update(|_, cx| {
        let editor = editor.read(cx);
        let bounds = editor.bounds.borrow().unwrap();
        let point = to_canvas_point(
            gpui::point(
                bounds.origin.x + px(35.0 * editor.zoom),
                bounds.origin.y + px(30.0 * editor.zoom),
            ),
            Some(bounds),
            editor.zoom,
        );
        (
            editor.balance_crop,
            editor.content_size(),
            editor.inset_color.clone(),
            editor.export_png().unwrap(),
            editor.annotation_at(point),
        )
    });
    assert_eq!(crop, Some((20.0, 15.0, 10.0, 5.0)));
    assert_eq!(inset_color.as_deref(), Some("#ebebeb"));
    assert_eq!(content_size, (131.0, 192.0));
    assert_eq!(selected.as_deref(), Some("balance-probe"));
    assert_eq!(
        image::load_from_memory(&exported)
            .unwrap()
            .to_rgba8()
            .dimensions(),
        (131, 192)
    );
}

#[herogpui::test]
fn pointer_updates_schedule_a_frame_and_keep_every_stroke_sample(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::new(320, 240).save(&source).unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(source.to_str().unwrap(), window, cx);
        editor.file_path.clear();
        editor.tool = Tool::Pen;
        editor
    });
    cx.settle();
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.start_stroke(point(10., 10.), false, window, cx);
            editor.queue_pointer_update(point(20., 20.), false, window, cx);
            editor.queue_pointer_update(point(30., 30.), false, window, cx);
            assert!(editor.pointer_update_scheduled);
        })
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    cx.update(|_, cx| editor.update(cx, |editor, cx| {
        assert!(!editor.pointer_update_scheduled);
        editor.finish_stroke(cx);
        assert!(matches!(&editor.history.current()[0], Annotation::Pen { points, .. } if points == &[10., 10., 20., 20., 30., 30.]));
    }));
}

#[herogpui::test]
fn selection_and_resize_keep_redo_until_an_annotation_changes(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::new(320, 240).save(&source).unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(source.to_str().unwrap(), window, cx);
        editor.file_path.clear();
        editor.tool = Tool::Select;
        editor
    });
    let original = Annotation::Rectangle {
        id: "rectangle".into(),
        x: 20.,
        y: 20.,
        width: 80.,
        height: 80.,
        stroke: "#ff00ff".into(),
        stroke_width: 2.,
        fill: Some("#ff00ff".into()),
    };
    let mut later = original.clone();
    later.translate(5., 0.);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            let mut results = Vec::new();
            for resize in [false, true] {
                editor.history = annotations::AnnotationHistory::new(vec![original.clone()]);
                editor.history.push(vec![later.clone()]);
                assert!(editor.history.undo());
                editor.selected_annotations = if resize {
                    vec!["rectangle".into()]
                } else {
                    Vec::new()
                };
                let point = if resize { point(100., 100.) } else { point(60., 60.) };
                editor.start_stroke(point, false, window, cx);
                assert_eq!(editor.selected_annotations, ["rectangle"]);
                if resize {
                    assert!(editor.resize_state.is_some() && editor.move_origin.is_none());
                    editor.resize_selected(point);
                } else {
                    assert!(editor.move_origin.is_some() && editor.resize_state.is_none());
                    editor.move_selected(point);
                }
                editor.finish_stroke(cx);
                results.push((
                    editor.history.can_redo(),
                    editor.history.len(),
                    editor.history.current() == [original.clone()],
                ));
                if editor.history.can_redo() {
                    assert!(editor.history.redo());
                    assert_eq!(editor.history.current(), std::slice::from_ref(&later));
                    assert!(editor.history.undo());
                }
            }
            assert_eq!(results, [(true, 2, true), (true, 2, true)]);

            for option in [
                EditorOption::Color("#ff00ff".into()),
                EditorOption::StrokeWidth(2.),
                EditorOption::ShapeFillMode("filled".into()),
            ] {
                editor.history = annotations::AnnotationHistory::new(vec![original.clone()]);
                editor.history.push(vec![later.clone()]);
                assert!(editor.history.undo());
                editor.selected_annotations = vec!["rectangle".into()];
                editor.apply_option_to_selection(&option, cx);
                assert!(editor.history.can_redo());
                assert_eq!(editor.history.current(), std::slice::from_ref(&original));
                assert!(editor.history.redo());
                assert_eq!(editor.history.current(), std::slice::from_ref(&later));
            }
            let mut other = original.clone();
            if let Annotation::Rectangle { id, x, stroke, fill, .. } = &mut other {
                *id = "other".into();
                *x = 120.;
                *stroke = "#00ff00".into();
                *fill = Some("#00ff00".into());
            }
            editor.history =
                annotations::AnnotationHistory::new(vec![original.clone(), other.clone()]);
            editor.history.push(vec![later.clone(), other.clone()]);
            assert!(editor.history.undo());
            editor.selected_annotations = vec!["rectangle".into(), "other".into()];
            editor.apply_option_to_selection(&EditorOption::Color("#ff00ff".into()), cx);
            let mut recolored_other = other.clone();
            recolored_other.apply_option(&EditorOption::Color("#ff00ff".into()));
            assert_eq!(editor.history.current(), [original.clone(), recolored_other]);
            assert!(!editor.history.can_redo());
            assert!(editor.history.undo());
            assert_eq!(editor.history.current(), [original.clone(), other]);

            results.clear();
            for (resize, start, away) in [
                (false, point(60., 60.), point(70., 70.)),
                (true, point(20., 20.), point(30., 30.)),
                (true, point(100., 20.), point(110., 30.)),
                (true, point(20., 100.), point(30., 110.)),
                (true, point(100., 100.), point(110., 110.)),
            ] {
                editor.history = annotations::AnnotationHistory::new(vec![original.clone()]);
                editor.history.push(vec![later.clone()]);
                assert!(editor.history.undo());
                editor.selected_annotations = if resize {
                    vec!["rectangle".into()]
                } else {
                    Vec::new()
                };
                editor.start_stroke(start, false, window, cx);
                assert_eq!(editor.selected_annotations, ["rectangle"]);
                if resize {
                    assert!(editor.resize_state.is_some() && editor.move_origin.is_none());
                    editor.resize_selected(away);
                    editor.resize_selected(start);
                } else {
                    assert!(editor.move_origin.is_some() && editor.resize_state.is_none());
                    editor.move_selected(away);
                    editor.move_selected(start);
                }
                editor.finish_stroke(cx);
                results.push((
                    editor.history.can_redo(),
                    editor.history.len(),
                    editor.history.current() == [original.clone()],
                ));
                if editor.history.can_redo() {
                    assert!(editor.history.redo());
                    assert_eq!(editor.history.current(), std::slice::from_ref(&later));
                    assert!(editor.history.undo());
                }
            }
            assert_eq!(results, [(true, 2, true); 5]);

            let limited = Annotation::Circle {
                id: "small-circle".into(),
                x: 100.,
                y: 100.,
                radius: 5.,
                stroke: "#ff00ff".into(),
                stroke_width: 2.,
                fill: None,
            };
            let mut larger = limited.clone();
            if let Annotation::Circle { radius, .. } = &mut larger {
                *radius = 10.;
            }
            editor.history = annotations::AnnotationHistory::new(vec![limited.clone()]);
            editor.history.push(vec![larger.clone()]);
            assert!(editor.history.undo());
            editor.selected_annotations = vec!["small-circle".into()];
            editor.begin_resize(ResizeHandle::BottomRight, point(104., 104.));
            assert!(editor.resize_state.is_some());
            editor.resize_selected(point(103., 103.));
            editor.finish_stroke(cx);
            assert!(editor.history.can_redo());
            assert_eq!(editor.history.current(), std::slice::from_ref(&limited));
            editor.begin_resize(ResizeHandle::BottomRight, point(104., 104.));
            editor.resize_selected(point(103., 103.));
            editor.resize_selected(point(104., 104.));
            editor.finish_stroke(cx);
            assert!(editor.history.can_redo());
            assert_eq!(editor.history.current(), [limited]);
            assert!(editor.history.redo());
            assert_eq!(editor.history.current(), [larger]);

            editor.history = annotations::AnnotationHistory::new(vec![original.clone()]);
            editor.history.push(vec![later.clone()]);
            assert!(editor.history.undo());
            editor.selected_annotations = vec!["rectangle".into()];
            editor.editor_state_write_task = None;
            editor.start_stroke(point(60., 60.), false, window, cx);
            assert!(!editor.snapshot.borrow().moving);
            assert!(editor.editor_state_write_task.is_none());
            editor.move_selected(point(70., 65.));
            editor.sync_interactive_snapshot();
            assert!(editor.snapshot.borrow().moving);
            assert!(editor.editor_state_write_task.is_none());
            editor.move_selected(point(72., 70.));
            editor.sync_interactive_snapshot();
            assert!(editor.snapshot.borrow().moving);
            editor.finish_stroke(cx);
            assert!(!editor.snapshot.borrow().moving);
            let mut moved = original.clone();
            moved.translate(12., 10.);
            assert_eq!(editor.history.current(), [moved.clone()]);
            assert!(!editor.history.can_redo());
            assert!(editor.history.undo());
            assert_eq!(editor.history.current(), std::slice::from_ref(&original));
            assert!(editor.history.redo());
            assert_eq!(editor.history.current(), [moved.clone()]);

            editor.start_stroke(point(72., 70.), false, window, cx);
            editor.queue_pointer_update(point(77., 75.), false, window, cx);
            editor.undo(cx);
            assert!(editor.move_origin.is_none());
            assert!(!editor.pointer_update_scheduled);
            assert_eq!(editor.history.current(), [moved.clone()]);
            let mut moved_again = moved.clone();
            moved_again.translate(5., 5.);
            editor.redo(cx);
            assert_eq!(editor.history.current(), [moved_again]);
            editor.undo(cx);
            assert_eq!(editor.history.current(), [moved.clone()]);

            editor.start_stroke(point(112., 110.), false, window, cx);
            editor.resize_selected(point(122., 120.));
            editor.finish_stroke(cx);
            assert!(matches!(editor.history.current(), [Annotation::Rectangle { width, height, .. }] if *width == 90. && *height == 90.));
            assert!(editor.history.undo());
            assert_eq!(editor.history.current(), [moved.clone()]);
            assert!(editor.history.redo());
            assert!(matches!(editor.history.current(), [Annotation::Rectangle { width, height, .. }] if *width == 90. && *height == 90.));

            editor.history = annotations::AnnotationHistory::new(vec![original.clone()]);
            editor.selected_annotations.clear();
            editor.start_stroke(point(60., 60.), false, window, cx);
            editor.queue_pointer_update(point(66., 63.), false, window, cx);
            editor.apply_option_to_selection(&EditorOption::Color("#00ff00".into()), cx);
            let mut moved_for_option = original.clone();
            moved_for_option.translate(6., 3.);
            let mut recolored = moved_for_option.clone();
            recolored.apply_option(&EditorOption::Color("#00ff00".into()));
            assert_eq!(editor.history.current(), [recolored]);
            assert!(editor.history.undo());
            assert_eq!(editor.history.current(), [moved_for_option]);
            assert!(editor.history.undo());
            assert_eq!(editor.history.current(), std::slice::from_ref(&original));
        });
    });
}

#[herogpui::test]
fn desktop_wallpaper_selection_reuses_cached_source_without_daemon_roundtrip(
    cx: &mut gpui::TestAppContext,
) {
    if !crate::system::capabilities::is_supported(
        crate::system::capabilities::Feature::DesktopWallpaper,
    ) {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(32, 24, image::Rgba([40, 80, 120, 255]))
        .save(&source)
        .unwrap();
    let wallpaper_file = directory.path().join("desktop.png");
    image::RgbaImage::from_pixel(64, 48, image::Rgba([200, 60, 40, 255]))
        .save(&wallpaper_file)
        .unwrap();
    let wallpaper_path = wallpaper_file.to_string_lossy().into_owned();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(&source_path, window, cx);
        editor.file_path.clear();
        editor
            .background_previews
            .set_desktop(Some(wallpaper_path.clone()), None);
        editor
    });
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.apply_option(EditorOption::WallpaperUseDesktop, cx);
            assert_eq!(
                editor.wallpaper.background_image.as_deref(),
                Some(wallpaper_path.as_str())
            );
            assert_eq!(editor.wallpaper.padding, 50.0);
            editor.refresh_backdrop(cx);
        });
    });
    cx.settle();
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(editor.backdrop.is_some());
        assert!(editor.base_pixmap.is_some());
    });
}

#[herogpui::test]
fn selecting_through_a_pen_gap_moves_the_visible_lower_annotation(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::new(160, 120).save(&source).unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(source.to_str().unwrap(), window, cx);
        editor.file_path.clear();
        editor.tool = Tool::Select;
        editor.history = annotations::AnnotationHistory::new(vec![
            Annotation::Rectangle {
                id: "lower-fill".into(),
                x: 40.0,
                y: 40.0,
                width: 20.0,
                height: 20.0,
                stroke: "#ff0000".into(),
                stroke_width: 2.0,
                fill: Some("#ff0000".into()),
            },
            Annotation::Pen {
                id: "top-u-stroke".into(),
                points: vec![10.0, 10.0, 110.0, 10.0, 110.0, 110.0, 10.0, 110.0],
                stroke: "#000000".into(),
                stroke_width: 8.0,
            },
        ]);
        editor.sync_snapshot(cx);
        editor
    });
    cx.settle();

    let screen_point = |cx: &mut gpui::VisualTestContext, image_x: f32, image_y: f32| {
        cx.update(|_, app| {
            let editor = editor.read(app);
            let bounds = editor.bounds.borrow().unwrap();
            gpui::point(
                bounds.origin.x + px(image_x * editor.zoom),
                bounds.origin.y + px(image_y * editor.zoom),
            )
        })
    };
    let start = screen_point(cx, 50.0, 50.0);
    let end = screen_point(cx, 60.0, 55.0);
    cx.simulate_mouse_move(start, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(end, Some(gpui::MouseButton::Left), gpui::Modifiers::none());
    cx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.settle();

    let (selected, lower_position, top_points) = cx.update(|_, app| {
        let editor = editor.read(app);
        let lower = editor
            .history
            .current()
            .iter()
            .find(|annotation| annotation.id() == "lower-fill")
            .unwrap();
        let top = editor
            .history
            .current()
            .iter()
            .find(|annotation| annotation.id() == "top-u-stroke")
            .unwrap();
        let Annotation::Rectangle { x, y, .. } = lower else {
            panic!("lower annotation changed type")
        };
        let Annotation::Pen { points, .. } = top else {
            panic!("top annotation changed type")
        };
        (
            editor.selected_annotations.clone(),
            (*x, *y),
            points.clone(),
        )
    });
    assert_eq!(selected, ["lower-fill"]);
    assert_eq!(lower_position, (50.0, 45.0));
    assert_eq!(
        top_points,
        [10.0, 10.0, 110.0, 10.0, 110.0, 110.0, 10.0, 110.0]
    );

    let top_stroke = screen_point(cx, 60.0, 10.0);
    cx.simulate_mouse_move(top_stroke, None, gpui::Modifiers::none());
    cx.simulate_click(top_stroke, gpui::Modifiers::none());
    cx.settle();
    assert_eq!(
        cx.update(|_, app| editor.read(app).selected_annotations.clone()),
        ["top-u-stroke"]
    );
}

#[herogpui::test]
fn overlapping_highlight_selects_above_circle_without_mutating_saved_pixels(
    cx: &mut gpui::TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::new(160, 120).save(&source).unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(source.to_str().unwrap(), window, cx);
        editor.file_path.clear();
        editor.tool = Tool::Select;
        editor.history = annotations::AnnotationHistory::new(vec![
            Annotation::Circle {
                id: "lower-circle".into(),
                x: 80.0,
                y: 60.0,
                radius: 30.0,
                stroke: "#ff0000".into(),
                stroke_width: 2.0,
                fill: Some("#ff0000".into()),
            },
            Annotation::Highlight {
                id: "top-highlight".into(),
                points: vec![30.0, 60.0, 130.0, 60.0],
                fill: "#0000ff".into(),
                opacity: 0.5,
                stroke_width: 20.0,
            },
        ]);
        editor.sync_snapshot(cx);
        editor
    });
    cx.settle();

    let screen_point = |cx: &mut gpui::VisualTestContext, image_x: f32, image_y: f32| {
        cx.update(|_, app| {
            let editor = editor.read(app);
            let bounds = editor.bounds.borrow().unwrap();
            gpui::point(
                bounds.origin.x + px(image_x * editor.zoom),
                bounds.origin.y + px(image_y * editor.zoom),
            )
        })
    };
    let initial = cx.update(|_, app| {
        let editor = editor.read(app);
        (
            editor.history.current().to_vec(),
            editor.export_png().unwrap(),
        )
    });

    let overlap = screen_point(cx, 80.0, 60.0);
    cx.simulate_mouse_move(overlap, None, gpui::Modifiers::none());
    cx.simulate_click(overlap, gpui::Modifiers::none());
    cx.settle();
    assert_eq!(
        cx.update(|_, app| editor.read(app).selected_annotations.clone()),
        ["top-highlight"]
    );

    let circle_only = screen_point(cx, 80.0, 44.0);
    cx.simulate_mouse_move(circle_only, None, gpui::Modifiers::none());
    cx.simulate_click(circle_only, gpui::Modifiers::none());
    cx.settle();
    assert_eq!(
        cx.update(|_, app| editor.read(app).selected_annotations.clone()),
        ["lower-circle"]
    );

    let final_state = cx.update(|_, app| {
        let editor = editor.read(app);
        (
            editor.history.current().to_vec(),
            editor.export_png().unwrap(),
        )
    });
    assert_eq!(final_state.0, initial.0);
    assert_eq!(final_state.1, initial.1);
}

fn point(x: f32, y: f32) -> Point {
    Point { x, y }
}

fn resize_state(handle: ResizeHandle) -> ResizeState {
    ResizeState {
        handle,
        start: point(0.0, 0.0),
        last: point(0.0, 0.0),
        original: None,
        anchor: None,
        initial_drag: None,
        initial_font_size: None,
        initial_size: None,
        center: None,
        initial_rotation: None,
        start_angle: None,
    }
}

#[test]
fn corner_resize_keeps_the_anchor_and_signed_extent() {
    let mut rect = Annotation::Rectangle {
        id: "rect-1".into(),
        x: 10.0,
        y: 10.0,
        width: 100.0,
        height: 50.0,
        stroke: "#000".into(),
        stroke_width: 2.0,
        fill: None,
    };
    let mut state = resize_state(ResizeHandle::BottomRight);
    state.anchor = Some((10.0, 10.0));
    state.initial_drag = Some((110.0, 60.0));
    apply_resize(
        &mut rect,
        &state,
        20.0,
        10.0,
        20.0,
        10.0,
        point(130.0, 70.0),
    );
    assert!(matches!(
        rect,
        Annotation::Rectangle { x, y, width, height, .. }
        if x == 10.0 && y == 10.0 && width == 120.0 && height == 60.0
    ));

    let mut state = resize_state(ResizeHandle::TopLeft);
    state.anchor = Some((110.0, 60.0));
    state.initial_drag = Some((10.0, 10.0));
    apply_resize(
        &mut rect,
        &state,
        150.0,
        0.0,
        150.0,
        0.0,
        point(160.0, 10.0),
    );
    assert!(matches!(
        rect,
        Annotation::Rectangle { x, width, .. } if x == 110.0 && width == 50.0
    ));
}

#[test]
fn circle_resize_grows_the_radius_with_a_floor() {
    let mut circle = Annotation::Circle {
        id: "circle-1".into(),
        x: 50.0,
        y: 50.0,
        radius: 20.0,
        stroke: "#000".into(),
        stroke_width: 2.0,
        fill: None,
    };
    let state = resize_state(ResizeHandle::BottomRight);
    apply_resize(&mut circle, &state, 6.0, 4.0, 6.0, 4.0, point(0.0, 0.0));
    assert!(matches!(circle, Annotation::Circle { radius, .. } if radius == 25.0));
    apply_resize(
        &mut circle,
        &state,
        -100.0,
        -100.0,
        -100.0,
        -100.0,
        point(0.0, 0.0),
    );
    assert!(matches!(circle, Annotation::Circle { radius, .. } if radius == 5.0));
}

#[test]
fn segment_endpoints_and_arrow_bend_follow_the_pointer() {
    let mut line = Annotation::Line {
        id: "line-1".into(),
        points: [0.0, 0.0, 10.0, 10.0],
        stroke: "#000".into(),
        stroke_width: 2.0,
    };
    let state = resize_state(ResizeHandle::End);
    apply_resize(&mut line, &state, 5.0, -5.0, 5.0, -5.0, point(0.0, 0.0));
    assert!(matches!(
        line,
        Annotation::Line { points, .. } if points == [0.0, 0.0, 15.0, 5.0]
    ));

    let mut arrow = Annotation::Arrow {
        id: "arrow-1".into(),
        points: [0.0, 0.0, 10.0, 0.0],
        stroke: "#000".into(),
        stroke_width: 2.0,
        arrow_style: None,
        bend_offset: None,
    };
    let state = resize_state(ResizeHandle::Bend);
    apply_resize(&mut arrow, &state, 3.0, 4.0, 3.0, 4.0, point(0.0, 0.0));
    assert!(matches!(
        arrow,
        Annotation::Arrow { bend_offset: Some(offset), .. }
        if offset.x == 3.0 && offset.y == 4.0
    ));
}

#[test]
fn text_resize_scales_the_font_and_rotate_sets_the_angle() {
    let mut text = Annotation::Text {
        id: "text-1".into(),
        x: 0.0,
        y: 0.0,
        text: "hi".into(),
        font_size: 16.0,
        fill: "#000".into(),
        font_family: None,
        background_color: None,
        background_opacity: None,
        background_padding: None,
        background_radius: None,
        rotation: None,
    };
    let mut state = resize_state(ResizeHandle::BottomRight);
    state.initial_font_size = Some(16.0);
    state.initial_size = Some((100.0, 50.0));
    apply_resize(&mut text, &state, 50.0, 0.0, 50.0, 0.0, point(0.0, 0.0));
    assert!(matches!(text, Annotation::Text { font_size, .. } if font_size == 24.0));

    let mut state = resize_state(ResizeHandle::Rotate);
    state.center = Some((50.0, 25.0));
    state.initial_rotation = Some(0.0);
    state.start_angle = Some(-std::f64::consts::FRAC_PI_2);
    apply_resize(&mut text, &state, 0.0, 0.0, 0.0, 0.0, point(100.0, 25.0));
    assert!(matches!(
        text,
        Annotation::Text { rotation: Some(angle), .. } if (angle - 90.0).abs() < 1e-9
    ));
}

#[test]
fn shape_builders_keep_the_selected_fill() {
    let filled = Some("#ff0000".to_string());
    let rectangle = build_shape(
        Tool::Rectangle,
        "rect".into(),
        point(0.0, 0.0),
        point(10.0, 20.0),
        "#ff0000",
        4.0,
        filled.clone(),
    );
    assert!(matches!(rectangle, Annotation::Rectangle { fill, .. } if fill == filled));
    let circle = build_shape(
        Tool::Circle,
        "circle".into(),
        point(0.0, 0.0),
        point(10.0, 0.0),
        "#ff0000",
        4.0,
        filled.clone(),
    );
    assert!(matches!(circle, Annotation::Circle { fill, .. } if fill == filled));
}

#[test]
fn shape_builders_stay_unfilled_in_outline_mode() {
    let rectangle = build_shape(
        Tool::Rectangle,
        "rect".into(),
        point(0.0, 0.0),
        point(10.0, 20.0),
        "#ff0000",
        4.0,
        None,
    );
    assert!(matches!(
        rectangle,
        Annotation::Rectangle { fill: None, .. }
    ));
}

#[test]
fn segment_builder_keeps_the_selected_arrow_style() {
    let arrow = build_segment(
        Tool::Arrow,
        "arrow".into(),
        point(0.0, 0.0),
        point(10.0, 10.0),
        "#00ff00",
        4.0,
        Some("double-curved".to_string()),
    );
    assert!(
        matches!(arrow, Annotation::Arrow { arrow_style, bend_offset: None, .. } if arrow_style.as_deref() == Some("double-curved"))
    );
}

#[test]
fn crop_rect_normalizes_backwards_drags() {
    assert_eq!(
        normalize_crop_rect((120.0, 100.0, -40.0, -30.0)),
        (80.0, 70.0, 40.0, 30.0)
    );
    assert_eq!(
        normalize_crop_rect((10.0, 20.0, 30.0, 40.0)),
        (10.0, 20.0, 30.0, 40.0)
    );
}

#[test]
fn crop_handles_hit_their_corners() {
    let rect = (10.0, 20.0, 100.0, 60.0);
    assert_eq!(
        crop_handle_at(rect, point(10.0, 20.0), 8.0),
        Some(CropCorner::TopLeft)
    );
    assert_eq!(
        crop_handle_at(rect, point(110.0, 80.0), 8.0),
        Some(CropCorner::BottomRight)
    );
    assert_eq!(crop_handle_at(rect, point(60.0, 50.0), 8.0), None);
    assert!(point_in_crop_rect(rect, point(60.0, 50.0)));
    assert!(!point_in_crop_rect(rect, point(200.0, 50.0)));
}

#[test]
fn crop_resize_clamps_to_min_size_and_image_bounds() {
    let rect = resize_crop_rect(
        (10.0, 10.0, 100.0, 100.0),
        CropCorner::BottomRight,
        1000.0,
        1000.0,
        200.0,
        150.0,
    );
    assert_eq!(rect, (10.0, 10.0, 190.0, 140.0));

    let rect = resize_crop_rect(
        (10.0, 10.0, 100.0, 100.0),
        CropCorner::TopLeft,
        95.0,
        95.0,
        200.0,
        200.0,
    );
    assert_eq!(rect, (90.0, 90.0, 20.0, 20.0));
}

#[herogpui::test]
fn crop_drag_creates_moves_and_resizes_via_pointer(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("crop-drag.png");
    image::RgbaImage::from_pixel(300, 200, image::Rgba([60, 80, 100, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(&source_path, window, cx);
        editor.file_path.clear();
        editor.set_tool(Tool::Crop, cx);
        editor.set_zoom(1.0, cx);
        editor
    });
    cx.settle();

    let (origin, zoom) = cx.update(|_, cx| {
        let state = editor.read(cx);
        (
            state
                .bounds
                .borrow()
                .expect("canvas bounds recorded")
                .origin,
            state.zoom,
        )
    });
    let at = |x: f32, y: f32| gpui::point(origin.x + px(x * zoom), origin.y + px(y * zoom));

    cx.simulate_mouse_down(
        at(20.0, 20.0),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        at(120.0, 100.0),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        at(120.0, 100.0),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.settle();
    let created = cx.update(|_, cx| editor.read(cx).crop);
    assert_eq!(created, Some((20.0, 20.0, 100.0, 80.0)));

    cx.simulate_mouse_down(
        at(70.0, 60.0),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        at(100.0, 85.0),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        at(100.0, 85.0),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.settle();
    let moved = cx.update(|_, cx| editor.read(cx).crop);
    assert_eq!(moved, Some((50.0, 45.0, 100.0, 80.0)));

    cx.simulate_mouse_down(
        at(150.0, 125.0),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        at(200.0, 155.0),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        at(200.0, 155.0),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.settle();
    let resized = cx.update(|_, cx| editor.read(cx).crop);
    assert_eq!(resized, Some((50.0, 45.0, 150.0, 110.0)));

    cx.simulate_mouse_down(
        at(5.0, 5.0),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        at(5.0, 5.0),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.settle();
    let dismissed = cx.update(|_, cx| editor.read(cx).crop);
    assert_eq!(dismissed, None);

    cx.simulate_mouse_down(
        at(30.0, 30.0),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        at(110.0, 90.0),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        at(110.0, 90.0),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.settle();
    assert!(cx.update(|_, cx| editor.read(cx).crop.is_some()));
    cx.update(|_, cx| editor.update(cx, |e, cx| e.set_tool(Tool::Pen, cx)));
    assert_eq!(cx.update(|_, cx| editor.read(cx).crop), None);
}

#[test]
fn dropped_images_attach_to_the_nearest_edge() {
    use crate::editor::layers::Edge;

    let bounds = gpui::Bounds {
        origin: gpui::point(px(0.0), px(0.0)),
        size: gpui::size(px(400.0), px(400.0)),
    };
    assert_eq!(
        drop_edge_for_point(gpui::point(px(200.0), px(10.0)), bounds),
        Edge::Top
    );
    assert_eq!(
        drop_edge_for_point(gpui::point(px(200.0), px(390.0)), bounds),
        Edge::Bottom
    );
    assert_eq!(
        drop_edge_for_point(gpui::point(px(10.0), px(200.0)), bounds),
        Edge::Left
    );
    assert_eq!(
        drop_edge_for_point(gpui::point(px(390.0), px(200.0)), bounds),
        Edge::Right
    );
}

#[test]
fn only_decodable_images_light_up_the_drop_zone() {
    assert!(is_image_path(std::path::Path::new("shot.PNG")));
    assert!(is_image_path(std::path::Path::new("shot.jpeg")));
    assert!(is_image_path(std::path::Path::new("shot.gif")));
    assert!(is_image_path(std::path::Path::new("shot.webp")));
    assert!(!is_image_path(std::path::Path::new("notes.txt")));
    assert!(!is_image_path(std::path::Path::new("no-extension")));
}

fn open_text_test_editor(
    cx: &mut gpui::TestAppContext,
) -> (
    tempfile::TempDir,
    gpui::Entity<EditorWindow>,
    &mut gpui::VisualTestContext,
) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(400, 300, image::Rgba([40, 80, 140, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, visual) = herogpui::test::open_window(cx, |window, cx| {
        let mut editor = EditorWindow::from_file(&source_path, window, cx);
        editor.file_path.clear();
        editor.tool = Tool::Text;
        editor.text_background = false;
        editor.text_font_size = 24.0;
        editor.color_hex = "#ff3300".into();
        editor.sync_snapshot(cx);
        editor
    });
    visual.settle();
    (directory, editor, visual)
}

fn canvas_screen_point(
    editor: &gpui::Entity<EditorWindow>,
    visual: &mut gpui::VisualTestContext,
    x: f32,
    y: f32,
) -> gpui::Point<Pixels> {
    visual.update(|_, app| {
        let editor = editor.read(app);
        let bounds = editor.bounds.borrow().expect("canvas bounds");
        gpui::point(
            bounds.left() + px(x * editor.zoom),
            bounds.top() + px(y * editor.zoom),
        )
    })
}

#[herogpui::test]
fn text_tool_click_stays_open_after_mouse_up_grows_on_typing_and_commits_on_enter(
    cx: &mut gpui::TestAppContext,
) {
    let (_dir, editor, visual) = open_text_test_editor(cx);

    let click = canvas_screen_point(&editor, visual, 60.0, 50.0);
    visual.simulate_mouse_move(click, None, gpui::Modifiers::none());
    visual.simulate_click(click, gpui::Modifiers::none());
    visual.settle();

    let empty_bounds = visual
        .debug_bounds("inline-text-editor")
        .expect("inline text editor must remain open after mouse up");
    assert!(visual.update(|_, app| {
        let ed = editor.read(app);
        ed.text_editor.is_some() && ed.draft.is_some()
    }));

    visual.simulate_keystrokes("h e l l o space w o r l d");
    visual.settle();

    let typed_bounds = visual
        .debug_bounds("inline-text-editor")
        .expect("inline text editor stays mounted while typing");
    assert!(typed_bounds.size.width > empty_bounds.size.width);

    visual.simulate_keystrokes("enter");
    visual.settle();

    assert!(visual.debug_bounds("inline-text-editor").is_none());
    visual.update(|_, app| {
        let ed = editor.read(app);
        assert!(ed.text_editor.is_none());
        assert!(ed.draft.is_none());
        let annotations = ed.history.current();
        assert_eq!(annotations.len(), 1);
        match &annotations[0] {
            Annotation::Text {
                text,
                font_size,
                fill,
                background_color,
                ..
            } => {
                assert_eq!(text, "hello world");
                assert_eq!(*font_size, 24.0);
                assert_eq!(fill, "#ff3300");
                assert!(background_color.is_none());
            }
            other => panic!("expected text annotation, got {other:?}"),
        }
    });
}

#[herogpui::test]
fn clicking_inside_keeps_editing_and_clicking_outside_commits_without_spawning_new_box(
    cx: &mut gpui::TestAppContext,
) {
    let (_dir, editor, visual) = open_text_test_editor(cx);

    let start = canvas_screen_point(&editor, visual, 60.0, 50.0);
    visual.simulate_click(start, gpui::Modifiers::none());
    visual.settle();

    visual.simulate_keystrokes("a b c");
    visual.settle();

    let box_bounds = visual
        .debug_bounds("inline-text-editor")
        .expect("inline text editor bounds");
    let inside = box_bounds.center();
    visual.simulate_click(inside, gpui::Modifiers::none());
    visual.settle();
    assert!(visual.debug_bounds("inline-text-editor").is_some());
    assert!(visual.update(|_, app| editor.read(app).text_editor.is_some()));

    let outside = canvas_screen_point(&editor, visual, 300.0, 220.0);
    visual.simulate_click(outside, gpui::Modifiers::none());
    visual.settle();

    assert!(visual.debug_bounds("inline-text-editor").is_none());
    visual.update(|_, app| {
        let ed = editor.read(app);
        assert!(ed.text_editor.is_none());
        assert_eq!(ed.history.current().len(), 1);
        assert!(matches!(
            &ed.history.current()[0],
            Annotation::Text { text, .. } if text == "abc"
        ));
    });
}

#[herogpui::test]
fn live_text_options_update_active_draft_and_scale_box_height(cx: &mut gpui::TestAppContext) {
    let (_dir, editor, visual) = open_text_test_editor(cx);

    let click = canvas_screen_point(&editor, visual, 40.0, 40.0);
    visual.simulate_click(click, gpui::Modifiers::none());
    visual.settle();
    visual.simulate_keystrokes("b i g");
    visual.settle();

    let small_bounds = visual
        .debug_bounds("inline-text-editor")
        .expect("initial inline text bounds");

    visual.update(|_, app| {
        editor.update(app, |ed, cx| {
            ed.apply_option(EditorOption::TextFontSize(72.0), cx);
            ed.apply_option(EditorOption::Color("#00ff88".into()), cx);
            ed.apply_option(EditorOption::TextFontFamily("mono".into()), cx);
            ed.apply_option(EditorOption::TextBackground(true), cx);
            ed.sync_snapshot(cx);
            cx.notify();
        });
    });
    visual.settle();

    let big_bounds = visual
        .debug_bounds("inline-text-editor")
        .expect("scaled inline text bounds");
    assert!(big_bounds.size.height > small_bounds.size.height * 2.0);
    assert!(big_bounds.size.width > small_bounds.size.width * 2.0);

    visual.update(|_, app| {
        editor.update(app, |ed, cx| ed.commit_text(cx));
    });
    visual.settle();

    visual.update(|_, app| {
        let ed = editor.read(app);
        assert_eq!(ed.history.current().len(), 1);
        match &ed.history.current()[0] {
            Annotation::Text {
                text,
                font_size,
                fill,
                font_family,
                background_color,
                ..
            } => {
                assert_eq!(text, "big");
                assert_eq!(*font_size, 72.0);
                assert_eq!(fill, "#00ff88");
                assert_eq!(font_family.as_deref(), Some("mono"));
                assert!(background_color.is_some());
            }
            other => panic!("expected text annotation, got {other:?}"),
        }
    });
}

#[herogpui::test]
fn reediting_existing_text_does_not_duplicate_and_escape_restores_original(
    cx: &mut gpui::TestAppContext,
) {
    let (_dir, editor, visual) = open_text_test_editor(cx);

    let click = canvas_screen_point(&editor, visual, 80.0, 80.0);
    visual.simulate_click(click, gpui::Modifiers::none());
    visual.settle();
    visual.simulate_keystrokes("o n e");
    visual.settle();
    visual.simulate_keystrokes("enter");
    visual.settle();

    let hit = canvas_screen_point(&editor, visual, 90.0, 90.0);
    visual.simulate_click(hit, gpui::Modifiers::none());
    visual.settle();
    assert!(visual.debug_bounds("inline-text-editor").is_some());
    assert_eq!(
        visual.update(|_, app| editor.read(app).history.current().len()),
        1
    );

    visual.simulate_keystrokes("t w o");
    visual.settle();
    visual.simulate_keystrokes("escape");
    visual.settle();

    assert!(visual.debug_bounds("inline-text-editor").is_none());
    visual.update(|_, app| {
        let ed = editor.read(app);
        assert_eq!(ed.history.current().len(), 1);
        assert!(matches!(
            &ed.history.current()[0],
            Annotation::Text { text, .. } if text == "one"
        ));
    });

    visual.simulate_click(hit, gpui::Modifiers::none());
    visual.settle();
    visual.simulate_keystrokes("enter");
    visual.settle();
    visual.update(|window, app| {
        let ed = editor.read(app);
        assert!(ed.focus_handle.is_focused(window));
        assert_eq!(ed.history.current().len(), 1);
        assert!(ed.history.can_undo());
    });
    visual.update(|_, app| {
        editor.update(app, |ed, cx| ed.undo(cx));
    });
    visual.settle();
    assert_eq!(
        visual.update(|_, app| editor.read(app).history.current().len()),
        0
    );
    visual.update(|_, app| {
        editor.update(app, |ed, cx| ed.redo(cx));
    });
    visual.settle();

    visual.simulate_click(hit, gpui::Modifiers::none());
    visual.settle();
    visual.simulate_keystrokes("space t w o");
    visual.settle();
    visual.update(|_, app| {
        editor.update(app, |ed, cx| ed.set_tool(Tool::Select, cx));
    });
    visual.settle();

    visual.update(|_, app| {
        let ed = editor.read(app);
        assert!(ed.text_editor.is_none());
        assert_eq!(ed.history.current().len(), 1);
        assert!(matches!(
            &ed.history.current()[0],
            Annotation::Text { text, .. } if text == "one two"
        ));
    });
}

#[herogpui::test]
fn delete_file_waits_for_an_explicit_confirmation(cx: &mut gpui::TestAppContext) {
    const CHILD: &str = "PORATAKE_TEST_EDITOR_DELETE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let directory = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "editor::window::tests::delete_file_waits_for_an_explicit_confirmation",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("RUST_BACKTRACE", "1")
            .env(crate::config::store::CONFIG_DIR_ENV, directory.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let profile = crate::config::store::config_dir();
    let store =
        Arc::new(crate::config::store::ConfigStore::load_at(profile.join("config.json")).unwrap());
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source = profile.join("Delete Me.png");
    image::RgbaImage::new(32, 24).save(&source).unwrap();
    let source_path = source.to_string_lossy().into_owned();
    let notifications = crate::system::notification::capture_for_test();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        EditorWindow::from_file(&source_path, window, cx)
    });

    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.delete_file(window, cx);
            editor.delete_file(window, cx);
            assert!(editor.confirmation.is_some());
        });
    });
    cx.click("confirmation-cancel");
    cx.run_until_parked();
    assert!(source.is_file());
    cx.update(|_, cx| {
        editor.update(cx, |editor, _| assert!(editor.confirmation.is_none()));
    });

    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| editor.delete_file(window, cx));
    });
    let confirm = cx.expect("confirmation-confirm").center();
    cx.simulate_mouse_move(confirm, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(confirm, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(confirm, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(!source.exists());
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert_eq!(&*notifications.borrow(), &["Screenshot deleted"]);
}

#[herogpui::test]
fn a_rerun_upload_keeps_its_outcome_for_the_full_display_time(cx: &mut gpui::TestAppContext) {
    use crate::cloud::UploadState;
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("upload.png");
    image::RgbaImage::from_pixel(4, 4, image::Rgba([20, 40, 60, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    store.update(|config| {
        config.cloud.enabled = true;
        config.cloud.active_provider = "rest".into();
        config.cloud.rest.url = "http://127.0.0.1:9/upload".into();
        config.cloud.rest.response_is_plain_text = true;
    });
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        EditorWindow::from_file(&source_path, window, cx)
    });
    let upload = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.upload_to_cloud(cx)));
        cx.run_until_parked();
    };
    let outcome =
        |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| editor.read(cx).cloud_upload);

    upload(cx);
    assert_eq!(outcome(cx), UploadState::Error);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(1500));
    upload(cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(1000));
    assert_eq!(outcome(cx), UploadState::Error);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(1100));
    assert_eq!(outcome(cx), UploadState::Idle);
}

#[test]
fn persisted_state_deserializes_mixed_and_separate_extra_annotations() {
    let mixed_json = serde_json::json!({
        "annotations": [
            {
                "type": "rectangle",
                "id": "r1",
                "x": 10.0,
                "y": 10.0,
                "width": 50.0,
                "height": 40.0,
                "stroke": "#ff0000",
                "strokeWidth": 2.0
            },
            {
                "type": "spotlight",
                "id": "s1",
                "x": 20.0,
                "y": 20.0,
                "width": 80.0,
                "height": 60.0
            },
            {
                "type": "callout",
                "id": "c1",
                "x": 100.0,
                "y": 30.0,
                "width": 140.0,
                "height": 50.0,
                "tipX": 85.0,
                "tipY": 95.0,
                "text": "API token",
                "fill": "#18181b",
                "stroke": "#ffffff"
            }
        ]
    });
    let state: PersistedEditorState = serde_json::from_value(mixed_json).unwrap();
    assert_eq!(state.annotations.len(), 1);
    assert_eq!(state.extra_annotations.len(), 2);

    let serialized = state.to_json_value().unwrap();
    let round_tripped: PersistedEditorState = serde_json::from_value(serialized).unwrap();
    assert_eq!(round_tripped.annotations, state.annotations);
    assert_eq!(round_tripped.extra_annotations, state.extra_annotations);
}

#[herogpui::test]
fn extra_tools_draw_resize_apply_options_and_interleave_undo_redo(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("extras.png");
    image::RgbaImage::from_pixel(200, 160, image::Rgba([180, 180, 180, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        EditorWindow::from_file(&source_path, window, cx)
    });

    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.apply_option_for_test(
                EditorOption::ExtraTool(crate::editor::effects::ExtraTool::Spotlight),
                cx,
            );
            assert_eq!(
                editor.extra_tool,
                Some(crate::editor::effects::ExtraTool::Spotlight)
            );
            assert!(editor.tool_options_state().extra_tool.is_some());

            editor.start_stroke(point(20.0, 20.0), false, window, cx);
            editor.extend_stroke(point(100.0, 80.0));
            editor.finish_stroke(cx);
            assert_eq!(editor.extra_history.current().len(), 1);

            editor.apply_option_for_test(EditorOption::SpotlightOpacity(0.75), cx);
            assert!(matches!(
                editor.extra_history.current()[0],
                crate::editor::effects::ExtraAnnotation::Spotlight { dim_opacity, .. }
                    if (dim_opacity - 0.75).abs() < 0.01
            ));

            editor.apply_option_for_test(
                EditorOption::ExtraTool(crate::editor::effects::ExtraTool::Magnifier),
                cx,
            );
            editor.start_stroke(point(110.0, 30.0), false, window, cx);
            editor.extend_stroke(point(170.0, 90.0));
            editor.finish_stroke(cx);
            assert_eq!(editor.extra_history.current().len(), 2);

            editor.apply_option_for_test(EditorOption::Tool(Tool::Rectangle), cx);
            assert_eq!(editor.extra_tool, None);
            editor.start_stroke(point(10.0, 100.0), false, window, cx);
            editor.extend_stroke(point(60.0, 140.0));
            editor.finish_stroke(cx);
            assert_eq!(editor.history.current().len(), 1);

            editor.undo(cx);
            assert_eq!(editor.history.current().len(), 0);
            assert_eq!(editor.extra_history.current().len(), 2);

            editor.undo(cx);
            assert_eq!(editor.extra_history.current().len(), 1);

            editor.redo(cx);
            assert_eq!(editor.extra_history.current().len(), 2);

            editor.redo(cx);
            assert_eq!(editor.history.current().len(), 1);
        });
    });
}

#[test]
fn extra_composition_exports_cleanly_and_bypasses_opaque_png_fast_path() {
    let base = Arc::new(BaseImage::new(image::RgbaImage::from_pixel(
        100,
        80,
        image::Rgba([220, 220, 220, 255]),
    )));
    let extras = vec![
        crate::editor::effects::ExtraAnnotation::Spotlight {
            id: "s1".into(),
            x: 20.0,
            y: 20.0,
            width: 40.0,
            height: 40.0,
            radius: 0.0,
            dim_opacity: 0.6,
        },
        crate::editor::effects::ExtraAnnotation::Callout {
            id: "c1".into(),
            x: 50.0,
            y: 10.0,
            width: 45.0,
            height: 30.0,
            tip_x: 40.0,
            tip_y: 55.0,
            text: "Hi".into(),
            fill: "#18181b".into(),
            stroke: "#ffffff".into(),
            text_color: "#ffffff".into(),
            font_size: 12.0,
            stroke_width: 2.0,
            radius: 6.0,
        },
    ];
    let composition = ScreenshotComposition {
        base_image: Some(base),
        width: 100,
        height: 80,
        annotations: Vec::new(),
        extra_annotations: extras,
        wallpaper: Default::default(),
        layers: Vec::new(),
        scale: 1.0,
    };
    assert!(composition.opaque_png_source().is_none());
    let rendered = composition.render();
    assert!(rendered.get_pixel(5, 5).0[0] < 120);
    assert_eq!(rendered.get_pixel(30, 30).0[0], 220);
}

#[herogpui::test]
fn auto_redact_detection_pushes_undoable_redact_annotations(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("ocr-test.png");
    image::RgbaImage::from_pixel(400, 200, image::Rgba([255, 255, 255, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        EditorWindow::from_file(&source_path, window, cx)
    });
    let boxes = vec![
        poratake_daemon_common::contract::OcrBox {
            x: 0.1,
            y: 0.2,
            width: 0.4,
            height: 0.1,
            text: "alice@example.com".into(),
            confidence: Some(0.99),
        },
        poratake_daemon_common::contract::OcrBox {
            x: 0.1,
            y: 0.5,
            width: 0.3,
            height: 0.1,
            text: "Public status ok".into(),
            confidence: Some(0.99),
        },
    ];
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            let width = f64::from(editor.image_width);
            let height = f64::from(editor.image_height);
            let style = editor.redact_style.clone();
            let intensity = editor.redact_intensity;
            let added = crate::editor::auto_redact::detect_redactions(
                &boxes,
                width,
                height,
                &style,
                intensity,
                &mut || editor.annotation_id(),
            );
            assert_eq!(added.len(), 1);
            editor.push_annotations(added, cx);
            assert_eq!(editor.history.current().len(), 1);
            editor.undo(cx);
            assert_eq!(editor.history.current().len(), 0);
            editor.redo(cx);
            assert_eq!(editor.history.current().len(), 1);
        });
    });
}

#[test]
fn preview_raster_extras_layer_matches_export_composition() {
    use crate::editor::effects::{ExtraAnnotation, MagnifierShape};
    use crate::editor::preview_raster::{self, Surface};
    use crate::render::annotations as renderer;
    use crate::render::annotations::ScreenshotPaint;
    use crate::render::canvas::Canvas;

    let mut raw = image::RgbaImage::new(120, 90);
    for (x, y, pixel) in raw.enumerate_pixels_mut() {
        let r = ((x * 3) % 256) as u8;
        let g = ((y * 5) % 256) as u8;
        let b = (((x + y) * 2) % 256) as u8;
        *pixel = image::Rgba([r, g, b, 255]);
    }
    let base = Arc::new(BaseImage::new(raw));
    let rect = Annotation::Rectangle {
        id: "r1".into(),
        x: 16.0,
        y: 16.0,
        width: 28.0,
        height: 22.0,
        stroke: "#ef4444".into(),
        fill: Some("#22c55e".into()),
        stroke_width: 2.0,
    };
    let extras = vec![
        ExtraAnnotation::Spotlight {
            id: "s1".into(),
            x: 12.0,
            y: 12.0,
            width: 36.0,
            height: 30.0,
            radius: 4.0,
            dim_opacity: 0.55,
        },
        ExtraAnnotation::Magnifier {
            id: "m1".into(),
            x: 20.0,
            y: 18.0,
            width: 32.0,
            height: 32.0,
            zoom_factor: 2.0,
            stroke: "#ffffff".into(),
            stroke_width: 2.0,
            shape: MagnifierShape::Circle,
        },
        ExtraAnnotation::Callout {
            id: "c1".into(),
            x: 56.0,
            y: 44.0,
            width: 52.0,
            height: 30.0,
            tip_x: 34.0,
            tip_y: 34.0,
            text: "Zoom".into(),
            fill: "#18181b".into(),
            stroke: "#ffffff".into(),
            text_color: "#ffffff".into(),
            font_size: 11.0,
            stroke_width: 2.0,
            radius: 6.0,
        },
    ];
    let annotations = vec![rect.clone()];
    let composition = ScreenshotComposition {
        base_image: Some(base.clone()),
        width: 120,
        height: 90,
        annotations,
        extra_annotations: extras.clone(),
        wallpaper: Default::default(),
        layers: Vec::new(),
        scale: 1.0,
    };
    let expected = composition.render();

    preview_raster::clear_cache();
    preview_raster::advance_frame();
    let render_image = base.render_image();
    let surface = Surface {
        image_id: Some(render_image.id),
        width: 120,
        height: 90,
        offset_x: 0.0,
        offset_y: 0.0,
        source_is_composed: false,
        align_to_composition_grid: false,
        native_scale: 1.0,
        rounded_clip: None,
        pixels: render_image.as_bytes(0),
        matte: None,
        matte_image: None,
        composite_backdrop: false,
    };
    let paints = vec![ScreenshotPaint::Annotation(&rect)];
    let patch = preview_raster::extras_layer(
        None,
        &paints,
        &extras,
        None,
        None,
        (0.0, 0.0, 120.0, 90.0),
        0.0,
        &surface,
        (0.0, 0.0, 120.0, 90.0),
        false,
    )
    .expect("extras_layer should produce a patch");

    let (mut canvas_pixmap, _) = base.premultiplied().expect("premultiplied base");
    let mut canvas = Canvas::from_pixmap(canvas_pixmap);
    renderer::draw_screenshot_paint(&mut canvas, paints[0], 1.0);
    canvas_pixmap = canvas.into_pixmap();

    let patch_bytes = patch.image.as_bytes(0).expect("patch image bytes");
    let patch_size = patch.image.size(0);
    let pw = u32::from(patch_size.width);
    let ph = u32::from(patch_size.height);
    let px0 = patch.x.round() as i32;
    let py0 = patch.y.round() as i32;
    let dst_w = canvas_pixmap.width() as i32;
    let dst_h = canvas_pixmap.height() as i32;
    let dst = canvas_pixmap.data_mut();
    for row in 0..ph as i32 {
        let dy = py0 + row;
        if !(0..dst_h).contains(&dy) {
            continue;
        }
        for col in 0..pw as i32 {
            let dx = px0 + col;
            if !(0..dst_w).contains(&dx) {
                continue;
            }
            let src_off = ((row as usize) * (pw as usize) + (col as usize)) * 4;
            let dst_off = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 4;
            let sb = patch_bytes[src_off] as f32;
            let sg = patch_bytes[src_off + 1] as f32;
            let sr = patch_bytes[src_off + 2] as f32;
            let sa = patch_bytes[src_off + 3] as f32 / 255.0;
            let inv = 1.0 - sa;
            dst[dst_off] = (sr * sa + dst[dst_off] as f32 * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            dst[dst_off + 1] = (sg * sa + dst[dst_off + 1] as f32 * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            dst[dst_off + 2] = (sb * sa + dst[dst_off + 2] as f32 * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            dst[dst_off + 3] = ((sa * 255.0) + dst[dst_off + 3] as f32 * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
    }

    let got = canvas_pixmap.take();
    let exp = expected.as_raw();
    let mut max_diff = 0u8;
    for i in 0..got.len() {
        let diff = got[i].abs_diff(exp[i]);
        if diff > max_diff {
            max_diff = diff;
        }
    }
    assert!(
        max_diff <= 2,
        "preview extras_layer drifted from export by {max_diff}"
    );
}

#[herogpui::test]
fn persist_editor_state_tracks_extra_annotations(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("extra-persist.png");
    image::RgbaImage::from_pixel(200, 160, image::Rgba([255, 255, 255, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, visual) = herogpui::test::open_window(cx, |window, cx| {
        EditorWindow::from_file(&source_path, window, cx)
    });
    visual.update(|_, app| {
        editor.update(app, |editor, cx| {
            let spotlight = crate::editor::effects::ExtraAnnotation::Spotlight {
                id: "sp-persist".into(),
                x: 20.0,
                y: 20.0,
                width: 80.0,
                height: 60.0,
                radius: 8.0,
                dim_opacity: 0.5,
            };
            editor.push_extras(vec![spotlight.clone()], cx);
            editor.sync_snapshot(cx);
            let requested = editor
                .requested_editor_state
                .as_ref()
                .expect("persist_editor_state must update requested_editor_state");
            assert_eq!(requested.extra_annotations, vec![spotlight]);
        });
    });
}

#[herogpui::test]
fn commit_active_text_commits_callout_and_stroke_width_before_crop(cx: &mut gpui::TestAppContext) {
    let (_dir, editor, visual) = open_text_test_editor(cx);
    visual.update(|window, app| {
        editor.update(app, |editor, cx| {
            let callout = crate::editor::effects::ExtraAnnotation::Callout {
                id: "ann-1".into(),
                x: 30.0,
                y: 30.0,
                width: 140.0,
                height: 48.0,
                tip_x: 20.0,
                tip_y: 90.0,
                text: String::new(),
                fill: "#18181b".into(),
                stroke: "#ffffff".into(),
                text_color: String::new(),
                font_size: 15.0,
                stroke_width: 2.0,
                radius: 8.0,
            };
            editor.push_extras(vec![callout], cx);
            editor.selected_annotations = vec!["ann-1".into()];
            editor.begin_callout_reedit("ann-1", window, cx);
            assert!(editor.callout_text_editor.is_some());
            if let Some((_, field)) = &editor.callout_text_editor {
                let field = field.clone();
                field.update(cx, |state, _| {
                    state.insert_str("Callout note");
                });
            }
            editor.apply_option(EditorOption::StrokeWidth(5.0), cx);
            assert!(matches!(
                editor.draft_extra.as_ref(),
                Some(crate::editor::effects::ExtraAnnotation::Callout { stroke_width, .. })
                    if (*stroke_width - 5.0).abs() < 0.01
            ));
            editor.commit_active_text(cx);
            assert!(editor.callout_text_editor.is_none());
            assert!(editor.draft_extra.is_none());
            assert!(matches!(
                editor.extra_history.current(),
                [crate::editor::effects::ExtraAnnotation::Callout {
                    text,
                    stroke_width,
                    ..
                }] if text == "Callout note" && (*stroke_width - 5.0).abs() < 0.01
            ));

            editor.begin_callout_reedit("ann-1", window, cx);
            if let Some((_, field)) = &editor.callout_text_editor {
                let field = field.clone();
                field.update(cx, |state, _| {
                    state.select_all();
                    state.insert_str("Cropped note");
                });
            }
            editor.crop = Some((10.0, 10.0, 260.0, 200.0));
            editor.apply_crop(cx);
            assert!(editor.callout_text_editor.is_none());
            assert!(matches!(
                editor.extra_history.current(),
                [crate::editor::effects::ExtraAnnotation::Callout { text, .. }]
                    if text == "Cropped note"
            ));
        });
    });
}

#[test]
fn spotlight_rounded_corner_parity_between_preview_and_export() {
    use crate::editor::effects::ExtraAnnotation;
    use crate::editor::preview_raster::{self, Surface};
    use crate::editor::wallpaper::{GradientOption, WallpaperSettings};

    let raw = image::RgbaImage::from_pixel(100, 80, image::Rgba([210, 210, 210, 255]));
    let base = Arc::new(BaseImage::new(raw));
    let mut wallpaper = WallpaperSettings::default();
    wallpaper.set_gradient(Some(GradientOption {
        id: "solid".into(),
        colors: vec!["#204080".into(), "#204080".into()],
        angle: 0.0,
    }));
    wallpaper.padding = 20.0;
    wallpaper.corners = 18.0;
    wallpaper.shadow = 1.0;

    let extras = vec![
        ExtraAnnotation::Spotlight {
            id: "s1".into(),
            x: 30.0,
            y: 25.0,
            width: 40.0,
            height: 30.0,
            radius: 4.0,
            dim_opacity: 0.6,
        },
        ExtraAnnotation::Callout {
            id: "c1".into(),
            x: 2.0,
            y: 25.0,
            width: 50.0,
            height: 28.0,
            tip_x: -14.0,
            tip_y: 39.0,
            text: "Tip".into(),
            fill: "#ef4444".into(),
            stroke: "#ef4444".into(),
            text_color: "#ffffff".into(),
            font_size: 12.0,
            stroke_width: 2.0,
            radius: 6.0,
        },
    ];

    let mut uncomposited_wallpaper = wallpaper.clone();
    assert!(crate::editor::export::composites_primary_backdrop(
        &wallpaper,
        &[]
    ));
    let exported = ScreenshotComposition {
        base_image: Some(base.clone()),
        width: 100,
        height: 80,
        annotations: Vec::new(),
        extra_annotations: extras.clone(),
        wallpaper,
        layers: Vec::new(),
        scale: 1.0,
    }
    .render();
    let corner_px = exported.get_pixel(20, 20).0;
    assert!(
        corner_px[2] > 100,
        "rounded capture corner should keep backdrop color, not spotlight dim: {corner_px:?}"
    );
    let outside_tail = exported.get_pixel(14, 59).0;
    assert!(
        outside_tail[0] > 140,
        "callout tail outside rounded corner must not be clipped: {outside_tail:?}"
    );

    uncomposited_wallpaper.shadow = 0.0;
    assert!(!crate::editor::export::composites_primary_backdrop(
        &uncomposited_wallpaper,
        &[]
    ));
    let exported_clipped = ScreenshotComposition {
        base_image: Some(base.clone()),
        width: 100,
        height: 80,
        annotations: Vec::new(),
        extra_annotations: extras.clone(),
        wallpaper: uncomposited_wallpaper,
        layers: Vec::new(),
        scale: 1.0,
    }
    .render();
    assert_eq!(exported_clipped.get_pixel(14, 59).0, [32, 64, 128, 255]);

    preview_raster::clear_cache();
    preview_raster::advance_frame();
    let render_image = base.render_image();
    let surface = Surface {
        image_id: Some(render_image.id),
        width: 100,
        height: 80,
        offset_x: 0.0,
        offset_y: 0.0,
        source_is_composed: false,
        align_to_composition_grid: false,
        native_scale: 1.0,
        rounded_clip: None,
        pixels: render_image.as_bytes(0),
        matte: None,
        matte_image: None,
        composite_backdrop: true,
    };
    let patch = preview_raster::extras_layer(
        None,
        &[],
        &extras,
        None,
        None,
        (0.0, 0.0, 100.0, 80.0),
        18.0,
        &surface,
        (-20.0, -20.0, 120.0, 100.0),
        false,
    )
    .expect("extras_layer patch");
    let size = patch.image.size(0);
    let pw = u32::from(size.width) as i32;
    let bytes = patch.image.as_bytes(0).unwrap();
    let sample_alpha = |ix: f64, iy: f64| -> u8 {
        let col = (ix - patch.x).round() as i32;
        let row = (iy - patch.y).round() as i32;
        let offset = ((row * pw + col) * 4 + 3) as usize;
        bytes[offset]
    };
    assert_eq!(sample_alpha(0.0, 0.0), 0);
    assert!(sample_alpha(-6.0, 39.0) > 0);
}

#[test]
fn auto_redact_skips_matching_existing_redact_bounds() {
    let existing = vec![Annotation::Redact {
        id: "r1".into(),
        x: 100.0,
        y: 50.0,
        width: -80.0,
        height: 20.0,
        style: "pixelate".into(),
        intensity: 5.0,
    }];
    let duplicate = Annotation::Redact {
        id: "r2".into(),
        x: 21.5,
        y: 49.0,
        width: 79.5,
        height: 21.0,
        style: "blackout".into(),
        intensity: 3.0,
    };
    let distinct = Annotation::Redact {
        id: "r3".into(),
        x: 30.0,
        y: 50.0,
        width: 80.0,
        height: 20.0,
        style: "pixelate".into(),
        intensity: 5.0,
    };
    assert!(super::options_actions::has_matching_redact(
        &existing, &duplicate
    ));
    assert!(!super::options_actions::has_matching_redact(
        &existing, &distinct
    ));
}

#[herogpui::test]
fn every_tool_fits_the_toolbar_and_a_drag_area_at_the_minimum_width(cx: &mut gpui::TestAppContext) {
    use crate::ui::chrome::{EDITOR_MIN_HEIGHT, EDITOR_MIN_WIDTH};
    let button = herogpui::components::Size::Sm.icon_control_size();

    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("capture.png");
    image::RgbaImage::from_pixel(200, 140, image::Rgba([220, 40, 60, 255]))
        .save(&source)
        .unwrap();
    let store = Arc::new(
        crate::config::store::ConfigStore::load_at(directory.path().join("config.json")).unwrap(),
    );
    cx.update(|cx| crate::state::set_test_state(cx, store));
    let source_path = source.to_string_lossy().into_owned();
    let (editor, cx) = herogpui::test::open_window(cx, |window, cx| {
        EditorWindow::from_file(&source_path, window, cx)
    });
    cx.simulate_resize(gpui::size(px(EDITOR_MIN_WIDTH), px(EDITOR_MIN_HEIGHT)));
    for tool in [
        Tool::Pen,
        Tool::Highlight,
        Tool::Rectangle,
        Tool::Arrow,
        Tool::Text,
        Tool::Number,
        Tool::Redact,
    ] {
        cx.update(|_, cx| {
            editor.update(cx, |editor, cx| {
                editor.tool = tool;
                cx.notify();
            })
        });
        cx.settle();
        let spare = cx.expect("editor-title-drag").size.width;
        assert!(
            spare >= button,
            "{tool:?} leaves {spare:?} to drag the window"
        );
    }
}
