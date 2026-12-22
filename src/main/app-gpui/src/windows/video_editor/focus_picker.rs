use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    canvas, div, prelude::*, px, AnyElement, BorderStyle, Bounds, Context, MouseButton,
    MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels, Styled,
};
use herogpui::gpui;

use crate::theme::vars::ThemeVars;
use crate::windows::video_editor::drawing_overlay::{contain_rect, to_composition, Rect};
use crate::windows::video_editor::model::FocusPoint;
use crate::windows::video_editor::VideoEditorWindow;

const PICKER_HEIGHT: f32 = 120.0;
const MARKER_SIZE: f32 = 14.0;
const MARKER_BORDER: f32 = 2.0;
const NORMALIZED_SIZE: (f64, f64) = (1.0, 1.0);

fn image_rect(bounds: Bounds<Pixels>, image_size: Option<(f64, f64)>) -> Option<Rect> {
    let container = Rect::from_bounds(bounds);
    let size = image_size.unwrap_or((f64::from(container.width), f64::from(container.height)));
    contain_rect(container, size)
}

fn marker_bounds(image: Rect, focus: FocusPoint) -> Bounds<Pixels> {
    Bounds::centered_at(
        gpui::point(
            px(image.x + image.width * focus.x as f32),
            px(image.y + image.height * focus.y as f32),
        ),
        gpui::size(px(MARKER_SIZE), px(MARKER_SIZE)),
    )
}

pub fn render(
    view: &VideoEditorWindow,
    focus: FocusPoint,
    theme: &ThemeVars,
    cx: &mut Context<VideoEditorWindow>,
) -> AnyElement {
    let frame = view.preview_image();
    let image_size = frame.as_ref().map(|image| {
        let size = image.size(0);
        (f64::from(size.width.0), f64::from(size.height.0))
    });
    let content = Rc::new(Cell::new(None::<Rect>));

    let surface = crate::ui::primitives::content_surface(theme)
        .id("zoom-focus-picker")
        .debug_selector(|| "zoom-focus-picker".into())
        .relative()
        .w_full()
        .h(px(PICKER_HEIGHT))
        .overflow_hidden()
        .cursor_crosshair();

    let surface = match frame {
        Some(image) => surface.child(
            gpui::img(image)
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ObjectFit::Contain),
        ),
        None => surface.child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .text_color(theme.muted_foreground)
                .child("No frame yet"),
        ),
    };

    let marker_fill = theme.accent.opacity(0.6);
    let laid_out = content.clone();
    let surface = surface.child(
        canvas(
            move |bounds, _window, _cx| {
                let image = image_rect(bounds, image_size);
                laid_out.set(image);
                image
            },
            move |_, image, window, _cx| {
                let Some(image) = image else {
                    return;
                };
                window.paint_quad(gpui::quad(
                    marker_bounds(image, focus),
                    px(MARKER_SIZE / 2.0),
                    marker_fill,
                    px(MARKER_BORDER),
                    crate::ui::colors::white(0.9),
                    BorderStyle::default(),
                ));
            },
        )
        .absolute()
        .inset_0()
        .size_full(),
    );

    let pick = move |this: &mut VideoEditorWindow,
                     position: gpui::Point<Pixels>,
                     cx: &mut Context<VideoEditorWindow>| {
        let position = (f32::from(position.x), f32::from(position.y));
        let Some(point) = content
            .get()
            .and_then(|image| to_composition(position, image, NORMALIZED_SIZE))
        else {
            return;
        };
        this.set_zoom_focus_point(f64::from(point.x), f64::from(point.y), cx);
    };

    surface
        .on_mouse_down(MouseButton::Left, {
            let pick = pick.clone();
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                pick(this, event.position, cx);
            })
        })
        .on_mouse_move(
            cx.listener(move |this, event: &MouseMoveEvent, _window, cx| {
                if event.dragging() {
                    pick(this, event.position, cx);
                }
            }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_sits_on_the_picked_point_of_a_letterboxed_image() {
        let bounds = Bounds::new(
            gpui::point(px(10.0), px(20.0)),
            gpui::size(px(300.0), px(120.0)),
        );
        for size in [(1920.0, 1080.0), (1080.0, 1920.0), (3000.0, 200.0)] {
            let image = image_rect(bounds, Some(size)).unwrap();
            for (x, y) in [(0.0, 0.0), (0.25, 0.75), (1.0, 1.0)] {
                let center = marker_bounds(image, FocusPoint { x, y }).center();
                let picked = to_composition(
                    (f32::from(center.x), f32::from(center.y)),
                    image,
                    NORMALIZED_SIZE,
                )
                .unwrap();
                assert!(
                    (f64::from(picked.x) - x).abs() < 1e-4,
                    "{size:?} {picked:?}"
                );
                assert!(
                    (f64::from(picked.y) - y).abs() < 1e-4,
                    "{size:?} {picked:?}"
                );
            }
        }
        let portrait = image_rect(bounds, Some((1080.0, 1920.0))).unwrap();
        assert_eq!((portrait.x, portrait.width), (126.25, 67.5));
    }

    #[herogpui::test]
    fn clicks_map_to_the_visible_image(cx: &mut gpui::TestAppContext) {
        use crate::windows::video_editor::model::ZoomSegment;
        use crate::windows::video_editor::sidebar::SidebarTab;
        use herogpui::test::TestWindowExt;
        use std::sync::Arc;

        let directory = tempfile::tempdir().unwrap();
        let config = Arc::new(
            crate::config::store::ConfigStore::load_at(directory.path().join("config.json"))
                .unwrap(),
        );
        cx.update(|cx| crate::state::set_test_state(cx, config));
        let (editor, cx) = cx.add_window_view(|_, cx| {
            let mut editor = VideoEditorWindow::new_for_test(None, cx);
            editor.state.zoom_segments = vec![ZoomSegment {
                id: "zoom".into(),
                end_time: 2.0,
                zoom_level: 2.0,
                target_mode: Some("manual".into()),
                ..Default::default()
            }];
            editor.selected_clip = Some("zoom".into());
            editor.preview_image = Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                image::Frame::new(image::RgbaImage::new(90, 160))
            ])));
            editor.open_tab_for_test(SidebarTab::Zoom, cx);
            editor
        });
        cx.simulate_resize(gpui::size(px(1200.0), px(900.0)));
        cx.settle();

        let picker = cx.expect("zoom-focus-picker");
        let image_width = f32::from(picker.size.height) * 90.0 / 160.0;
        for (offset, expected) in [(-0.25, 0.25), (0.0, 0.5), (0.25, 0.75), (1.5, 1.0)] {
            let position = picker.center() + gpui::point(px(image_width * offset), px(0.0));
            cx.simulate_click(position, gpui::Modifiers::none());
            cx.settle();
            let focus = cx.read(|cx| {
                editor
                    .read(cx)
                    .selected_zoom_segment()
                    .and_then(|segment| segment.focus_point)
                    .unwrap()
            });
            assert!((focus.x - expected).abs() < 0.02, "{offset}: {focus:?}");
            assert!((focus.y - 0.5).abs() < 0.02, "{offset}: {focus:?}");
        }
    }
}
