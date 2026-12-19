use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    div, list, point, prelude::*, px, uniform_list, AnyWindowHandle, Context, InputEvent,
    ListAlignment, ListState, Modifiers, Render, ScrollDelta, ScrollEvent, ScrollHandle,
    ScrollSource, TouchPhase, UniformListScrollHandle, Window,
};
use herogpui::gpui;

fn dispatch_scroll(
    cx: &mut gpui::TestAppContext,
    window: AnyWindowHandle,
    position: gpui::Point<gpui::Pixels>,
    delta: ScrollDelta,
    modifiers: Modifiers,
) {
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            ScrollEvent {
                position,
                delta,
                modifiers,
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }
            .to_platform_input(),
            cx,
        );
        window.draw(cx).clear(cx);
    })
    .unwrap();
}

fn pump_frames(cx: &mut gpui::TestAppContext, window: AnyWindowHandle, max_frames: usize) -> usize {
    let mut ran_frames = 0;
    for _ in 0..max_frames {
        cx.executor().advance_clock(Duration::from_millis(16));
        let ran = cx
            .update_window(window, |_, window, cx| window.simulate_next_frame(cx))
            .unwrap();
        if ran == 0 {
            break;
        }
        ran_frames += 1;
        cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
    }
    ran_frames
}

fn window_line_height(cx: &mut gpui::TestAppContext, window: AnyWindowHandle) -> gpui::Pixels {
    cx.update_window(window, |_, window, _| window.line_height())
        .unwrap()
}

#[herogpui::test]
fn nested_div_scrolls_inner_first_then_chains_to_outer(cx: &mut gpui::TestAppContext) {
    struct Nested {
        outer: ScrollHandle,
        inner: ScrollHandle,
    }

    impl Render for Nested {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("outer")
                .w(px(200.0))
                .h(px(200.0))
                .overflow_y_scroll()
                .track_scroll(&self.outer)
                .child(
                    div()
                        .id("inner")
                        .w(px(200.0))
                        .h(px(150.0))
                        .overflow_y_scroll()
                        .track_scroll(&self.inner)
                        .child(div().w_full().h(px(300.0))),
                )
                .child(div().w_full().h(px(400.0)))
        }
    }

    let outer = ScrollHandle::new();
    let inner = ScrollHandle::new();
    let window: AnyWindowHandle = cx
        .add_window({
            let outer = outer.clone();
            let inner = inner.clone();
            move |_, _| Nested { outer, inner }
        })
        .into();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-80.0))),
        Modifiers::none(),
    );
    assert_eq!(inner.offset().y, px(-80.0));
    assert_eq!(outer.offset().y, px(0.0));

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-120.0))),
        Modifiers::none(),
    );
    assert_eq!(inner.offset().y, px(-150.0));
    assert_eq!(outer.offset().y, px(0.0));

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
        Modifiers::none(),
    );
    assert_eq!(inner.offset().y, px(-150.0));
    assert_eq!(outer.offset().y, px(-60.0));

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(50.0))),
        Modifiers::none(),
    );
    assert_eq!(inner.offset().y, px(-100.0));
    assert_eq!(outer.offset().y, px(-60.0));

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(120.0))),
        Modifiers::none(),
    );
    assert_eq!(inner.offset().y, px(0.0));
    assert_eq!(outer.offset().y, px(-60.0));

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(40.0))),
        Modifiers::none(),
    );
    assert_eq!(inner.offset().y, px(0.0));
    assert_eq!(outer.offset().y, px(-20.0));
}

#[herogpui::test]
fn non_scrollable_inner_div_chains_immediately_to_outer(cx: &mut gpui::TestAppContext) {
    struct Nested {
        outer: ScrollHandle,
        inner: ScrollHandle,
    }

    impl Render for Nested {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("outer")
                .w(px(200.0))
                .h(px(200.0))
                .overflow_y_scroll()
                .track_scroll(&self.outer)
                .child(
                    div()
                        .id("inner")
                        .w(px(200.0))
                        .h(px(150.0))
                        .overflow_y_scroll()
                        .track_scroll(&self.inner)
                        .child(div().w_full().h(px(100.0))),
                )
                .child(div().w_full().h(px(400.0)))
        }
    }

    let outer = ScrollHandle::new();
    let inner = ScrollHandle::new();
    let window: AnyWindowHandle = cx
        .add_window({
            let outer = outer.clone();
            let inner = inner.clone();
            move |_, _| Nested { outer, inner }
        })
        .into();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();

    assert_eq!(inner.max_offset().y, px(0.0));
    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-70.0))),
        Modifiers::none(),
    );
    assert_eq!(inner.offset().y, px(0.0));
    assert_eq!(outer.offset().y, px(-70.0));
}

#[herogpui::test]
fn three_level_nested_scroll_chains_from_deepest_to_outermost(cx: &mut gpui::TestAppContext) {
    struct ThreeLevel {
        outer: ScrollHandle,
        middle: ScrollHandle,
        inner: ScrollHandle,
    }

    impl Render for ThreeLevel {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("outer")
                .w(px(200.0))
                .h(px(200.0))
                .overflow_y_scroll()
                .track_scroll(&self.outer)
                .child(
                    div()
                        .id("middle")
                        .w(px(200.0))
                        .h(px(160.0))
                        .overflow_y_scroll()
                        .track_scroll(&self.middle)
                        .child(
                            div()
                                .id("inner")
                                .w(px(200.0))
                                .h(px(120.0))
                                .overflow_y_scroll()
                                .track_scroll(&self.inner)
                                .child(div().w_full().h(px(180.0))),
                        )
                        .child(div().w_full().h(px(200.0))),
                )
                .child(div().w_full().h(px(300.0)))
        }
    }

    let outer = ScrollHandle::new();
    let middle = ScrollHandle::new();
    let inner = ScrollHandle::new();
    let window: AnyWindowHandle = cx
        .add_window({
            let outer = outer.clone();
            let middle = middle.clone();
            let inner = inner.clone();
            move |_, _| ThreeLevel {
                outer,
                middle,
                inner,
            }
        })
        .into();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
        Modifiers::none(),
    );
    assert_eq!(inner.offset().y, px(-60.0));
    assert_eq!(middle.offset().y, px(0.0));
    assert_eq!(outer.offset().y, px(0.0));

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-160.0))),
        Modifiers::none(),
    );
    assert_eq!(inner.offset().y, px(-60.0));
    assert_eq!(middle.offset().y, px(-160.0));
    assert_eq!(outer.offset().y, px(0.0));

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-50.0))),
        Modifiers::none(),
    );
    assert_eq!(inner.offset().y, px(-60.0));
    assert_eq!(middle.offset().y, px(-160.0));
    assert_eq!(outer.offset().y, px(-50.0));
}

#[herogpui::test]
fn nested_list_scrolls_before_chaining_to_outer_div(cx: &mut gpui::TestAppContext) {
    struct NestedList {
        outer: ScrollHandle,
        list_state: ListState,
    }

    impl Render for NestedList {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("outer")
                .w(px(200.0))
                .h(px(200.0))
                .overflow_y_scroll()
                .track_scroll(&self.outer)
                .child(
                    list(self.list_state.clone(), |_, _, _| {
                        div().w_full().h(px(50.0)).into_any_element()
                    })
                    .w_full()
                    .h(px(100.0)),
                )
                .child(div().w_full().h(px(400.0)))
        }
    }

    let outer = ScrollHandle::new();
    let list_state = ListState::new(4, ListAlignment::Top, px(0.0)).measure_all();
    let window: AnyWindowHandle = cx
        .add_window({
            let outer = outer.clone();
            let list_state = list_state.clone();
            move |_, _| NestedList { outer, list_state }
        })
        .into();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
        Modifiers::none(),
    );
    assert_eq!(list_state.scroll_px_offset_for_scrollbar().y, px(-60.0));
    assert_eq!(outer.offset().y, px(0.0));

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
        Modifiers::none(),
    );
    assert_eq!(list_state.scroll_px_offset_for_scrollbar().y, px(-100.0));
    assert_eq!(outer.offset().y, px(0.0));

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-50.0))),
        Modifiers::none(),
    );
    assert_eq!(list_state.scroll_px_offset_for_scrollbar().y, px(-100.0));
    assert_eq!(outer.offset().y, px(-50.0));
}

#[herogpui::test]
fn nested_uniform_list_scrolls_before_chaining_to_outer_div(cx: &mut gpui::TestAppContext) {
    struct NestedUniformList {
        outer: ScrollHandle,
        list_scroll: UniformListScrollHandle,
    }

    impl Render for NestedUniformList {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("outer")
                .w(px(200.0))
                .h(px(200.0))
                .overflow_y_scroll()
                .track_scroll(&self.outer)
                .child(
                    uniform_list("inner-uniform", 6, |range, _window, _cx| {
                        range.map(|_| div().w_full().h(px(40.0))).collect()
                    })
                    .w_full()
                    .h(px(120.0))
                    .track_scroll(&self.list_scroll),
                )
                .child(div().w_full().h(px(400.0)))
        }
    }

    let outer = ScrollHandle::new();
    let list_scroll = UniformListScrollHandle::new();
    let window: AnyWindowHandle = cx
        .add_window({
            let outer = outer.clone();
            let list_scroll = list_scroll.clone();
            move |_, _| NestedUniformList { outer, list_scroll }
        })
        .into();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-80.0))),
        Modifiers::none(),
    );
    assert_eq!(list_scroll.0.borrow().base_handle.offset().y, px(-80.0));
    assert_eq!(outer.offset().y, px(0.0));

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-80.0))),
        Modifiers::none(),
    );
    assert_eq!(list_scroll.0.borrow().base_handle.offset().y, px(-120.0));
    assert_eq!(outer.offset().y, px(0.0));

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-45.0))),
        Modifiers::none(),
    );
    assert_eq!(list_scroll.0.borrow().base_handle.offset().y, px(-120.0));
    assert_eq!(outer.offset().y, px(-45.0));
}

#[herogpui::test]
fn discrete_wheel_scrolls_smoothly_across_frames_and_settles(cx: &mut gpui::TestAppContext) {
    struct Scroller {
        scroll: ScrollHandle,
    }

    impl Render for Scroller {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("scroller")
                .w(px(200.0))
                .h(px(100.0))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(div().w_full().h(px(500.0)))
        }
    }

    let scroll = ScrollHandle::new();
    let window: AnyWindowHandle = cx
        .add_window({
            let scroll = scroll.clone();
            move |_, _| Scroller { scroll }
        })
        .into();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();

    let expected = -(window_line_height(cx, window) * 3.0);
    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Lines(point(0.0, -3.0)),
        Modifiers::none(),
    );
    assert_eq!(scroll.offset().y, px(0.0));

    cx.executor().advance_clock(Duration::from_millis(16));
    let ran = cx
        .update_window(window, |_, window, cx| window.simulate_next_frame(cx))
        .unwrap();
    assert!(ran > 0);
    let mid = scroll.offset().y;
    assert!(mid < px(0.0) && mid > expected, "mid was {mid:?}");

    pump_frames(cx, window, 40);
    assert_eq!(scroll.offset().y, expected);
    cx.executor().advance_clock(Duration::from_millis(16));
    let trailing = cx
        .update_window(window, |_, window, cx| window.simulate_next_frame(cx))
        .unwrap();
    assert_eq!(trailing, 0);
}

#[herogpui::test]
fn discrete_wheel_accumulates_rapid_notches_and_reverses_immediately(
    cx: &mut gpui::TestAppContext,
) {
    struct Scroller {
        scroll: ScrollHandle,
    }

    impl Render for Scroller {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("scroller")
                .w(px(200.0))
                .h(px(100.0))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(div().w_full().h(px(600.0)))
        }
    }

    let scroll = ScrollHandle::new();
    let window: AnyWindowHandle = cx
        .add_window({
            let scroll = scroll.clone();
            move |_, _| Scroller { scroll }
        })
        .into();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();

    let line_height = window_line_height(cx, window);
    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Lines(point(0.0, -3.0)),
        Modifiers::none(),
    );
    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Lines(point(0.0, -3.0)),
        Modifiers::none(),
    );
    cx.executor().advance_clock(Duration::from_millis(16));
    cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
        .unwrap();
    let mid = scroll.offset().y;
    assert!(
        mid < px(0.0) && mid > -(line_height * 6.0),
        "mid was {mid:?}"
    );

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Lines(point(0.0, 1.0)),
        Modifiers::none(),
    );
    pump_frames(cx, window, 40);
    let expected = (mid + line_height).clamp(px(-500.0), px(0.0));
    assert_eq!(scroll.offset().y, expected);
}

#[herogpui::test]
fn scroll_handle_set_offset_cancels_active_smooth_scroll(cx: &mut gpui::TestAppContext) {
    struct Scroller {
        scroll: ScrollHandle,
    }

    impl Render for Scroller {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("scroller")
                .w(px(200.0))
                .h(px(100.0))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(div().w_full().h(px(500.0)))
        }
    }

    let scroll = ScrollHandle::new();
    let window: AnyWindowHandle = cx
        .add_window({
            let scroll = scroll.clone();
            move |_, _| Scroller { scroll }
        })
        .into();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Lines(point(0.0, -3.0)),
        Modifiers::none(),
    );
    scroll.set_offset(point(px(0.0), px(-200.0)));
    pump_frames(cx, window, 10);
    assert_eq!(scroll.offset().y, px(-200.0));
}

#[herogpui::test]
fn reduce_motion_disables_smooth_wheel_interpolation(cx: &mut gpui::TestAppContext) {
    struct Scroller {
        scroll: ScrollHandle,
    }

    impl Render for Scroller {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("scroller")
                .w(px(200.0))
                .h(px(100.0))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(div().w_full().h(px(500.0)))
        }
    }

    cx.update(|cx| cx.set_reduce_motion(true));
    let scroll = ScrollHandle::new();
    let window: AnyWindowHandle = cx
        .add_window({
            let scroll = scroll.clone();
            move |_, _| Scroller { scroll }
        })
        .into();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();

    let expected = -(window_line_height(cx, window) * 3.0);
    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Lines(point(0.0, -3.0)),
        Modifiers::none(),
    );
    assert_eq!(scroll.offset().y, expected);
    cx.executor().advance_clock(Duration::from_millis(16));
    let ran = cx
        .update_window(window, |_, window, cx| window.simulate_next_frame(cx))
        .unwrap();
    assert_eq!(ran, 0);
}

#[herogpui::test]
fn nested_smooth_wheel_chains_to_outer_once_inner_target_reaches_boundary(
    cx: &mut gpui::TestAppContext,
) {
    struct Nested {
        outer: ScrollHandle,
        inner: ScrollHandle,
    }

    impl Render for Nested {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("outer")
                .w(px(200.0))
                .h(px(200.0))
                .overflow_y_scroll()
                .track_scroll(&self.outer)
                .child(
                    div()
                        .id("inner")
                        .w(px(200.0))
                        .h(px(120.0))
                        .overflow_y_scroll()
                        .track_scroll(&self.inner)
                        .child(div().w_full().h(px(170.0))),
                )
                .child(div().w_full().h(px(400.0)))
        }
    }

    let outer = ScrollHandle::new();
    let inner = ScrollHandle::new();
    let window: AnyWindowHandle = cx
        .add_window({
            let outer = outer.clone();
            let inner = inner.clone();
            move |_, _| Nested { outer, inner }
        })
        .into();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();

    let expected_outer = -(window_line_height(cx, window) * 3.0);
    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Lines(point(0.0, -3.0)),
        Modifiers::none(),
    );
    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Lines(point(0.0, -3.0)),
        Modifiers::none(),
    );
    pump_frames(cx, window, 40);
    assert_eq!(inner.offset().y, px(-50.0));
    assert_eq!(outer.offset().y, expected_outer);
}

#[herogpui::test]
fn ancestor_custom_on_scroll_still_receives_events_when_inner_scrolls(
    cx: &mut gpui::TestAppContext,
) {
    struct ZoomParent {
        inner: ScrollHandle,
        parent_saw_scroll: Rc<Cell<bool>>,
    }

    impl Render for ZoomParent {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let parent_saw_scroll = self.parent_saw_scroll.clone();
            div()
                .id("zoom-parent")
                .w(px(200.0))
                .h(px(200.0))
                .on_scroll(move |_, _, _| {
                    parent_saw_scroll.set(true);
                })
                .child(
                    div()
                        .id("inner-canvas")
                        .w_full()
                        .h_full()
                        .overflow_scroll()
                        .track_scroll(&self.inner)
                        .child(div().w(px(400.0)).h(px(400.0))),
                )
        }
    }

    let inner = ScrollHandle::new();
    let parent_saw_scroll = Rc::new(Cell::new(false));
    let window: AnyWindowHandle = cx
        .add_window({
            let inner = inner.clone();
            let parent_saw_scroll = parent_saw_scroll.clone();
            move |_, _| ZoomParent {
                inner,
                parent_saw_scroll,
            }
        })
        .into();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();

    dispatch_scroll(
        cx,
        window,
        point(px(50.0), px(50.0)),
        ScrollDelta::Pixels(point(px(0.0), px(-40.0))),
        Modifiers::control(),
    );
    assert_eq!(inner.offset().y, px(-40.0));
    assert!(parent_saw_scroll.get());
}
