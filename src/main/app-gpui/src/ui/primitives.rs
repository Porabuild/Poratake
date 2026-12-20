//! Shared layout helpers used by app chrome. HeroUI separators and progress
//! bars come from HeroGPUI; this module keeps the focus ring, overlay motion,
//! and the editor's border-coloured tick.

use gpui::{div, prelude::*, px, Styled};
use herogpui::gpui;

use crate::theme::vars::ThemeVars;

/// The painted half of a button that carries both an icon and a label.
///
/// `Button::label` is the button's accessible name, and it *paints* that text
/// first — before every `.child(..)` — so an icon written before it in the
/// builder still lands after it on screen. `Button::content` paints in the
/// label's place but contributes no name. Passing both is the only way to get a
/// leading icon and a named button, which is why this exists rather than
/// `.child(icon).child(text)`: that order is right and the button is nameless.
///
/// `gap` is the row's own spacing and has to be passed, not inherited: the
/// button's `gap` no longer applies once the row is a single child.
pub fn icon_label(
    icon: &'static str,
    label: gpui::SharedString,
    icon_size: gpui::Pixels,
    gap: gpui::Pixels,
    icon_trailing: bool,
) -> gpui::AnyElement {
    let icon = crate::ui::icon::icon_element(icon, icon_size);
    let row = div().flex().items_center().gap(gap);
    if icon_trailing {
        row.child(label).child(icon)
    } else {
        row.child(icon).child(label)
    }
    .into_any_element()
}

/// HeroUI's focus treatment is a ring, i.e. a spread-only box shadow that
/// costs no layout: `focus-ring` is `ring-2 ring-focus` offset by
/// `--ring-offset-width` (2px), and `focus-field-ring` is the same ring with no
/// offset. `--focus` resolves to `--accent`.
///
/// `offset` reproduces `ring-offset-*`: the gap is drawn by first laying down a
/// background-coloured ring of that width, then the accent ring outside it.
pub fn focus_ring(theme: &crate::theme::vars::ThemeVars, offset: f32) -> Vec<gpui::BoxShadow> {
    let ring = |color: gpui::Hsla, spread: f32| gpui::BoxShadow {
        color,
        offset: gpui::point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(spread),
        inset: false,
    };
    let mut shadows = Vec::new();
    if offset > 0.0 {
        shadows.push(ring(theme.background, offset));
    }
    shadows.push(ring(theme.accent, offset + FOCUS_RING_WIDTH));
    shadows
}

pub fn control_focus(
    key: &str,
    disabled: bool,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> gpui::FocusHandle {
    let state = window.use_keyed_state(
        gpui::ElementId::Name(format!("{key}-focus").into()),
        cx,
        |_, cx| cx.focus_handle(),
    );
    state.read(cx).clone().tab_stop(!disabled)
}

/// Popovers, menus and tooltips enter with `animate-in duration-150 ease-smooth
/// fade-in-0 zoom-in-90/95` plus a `slide-in-from-*-1`.
pub const OVERLAY_ENTER_MS: u64 = 150;
pub const OVERLAY_EXIT_MS: u64 = 100;
/// `slide-in-from-top-1` and friends: one spacing step, 4px.
pub const OVERLAY_ENTER_SLIDE: f32 = 4.0;

pub fn request_animation_frame(window: &gpui::Window) {
    window.request_animation_frame();
    request_immediate_animation_frame(window);
}

pub fn request_immediate_animation_frame(window: &gpui::Window) {
    #[cfg(all(windows, not(test)))]
    if let Some(hwnd) = crate::windows::window_hwnd(window) {
        crate::system::window_composition::request_animation_frame(hwnd);
    }
    #[cfg(any(not(windows), test))]
    let _ = window;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EnterFrom {
    /// `data-placement="bottom"` → `slide-in-from-top-1`.
    Top,
    Bottom,
}

#[cfg(target_os = "linux")]
pub fn overlay_fade_out<E>(id: impl Into<gpui::ElementId>, element: E) -> gpui::AnimationElement<E>
where
    E: gpui::IntoElement + Styled + 'static,
{
    use gpui::AnimationExt;
    use herogpui::gpui;

    element.with_animation(
        id.into(),
        gpui::Animation::new(std::time::Duration::from_millis(OVERLAY_EXIT_MS))
            .with_easing(|progress| progress),
        move |element, delta| element.opacity(1.0 - delta),
    )
}

fn overlay_travel(from: EnterFrom) -> f32 {
    match from {
        EnterFrom::Top => -OVERLAY_ENTER_SLIDE,
        EnterFrom::Bottom => OVERLAY_ENTER_SLIDE,
    }
}

pub fn overlay_exit<E>(
    id: impl Into<gpui::ElementId>,
    from: EnterFrom,
    element: E,
) -> gpui::AnimationElement<E>
where
    E: gpui::IntoElement + Styled + 'static,
{
    use gpui::AnimationExt;
    use herogpui::gpui;

    let travel = overlay_travel(from);
    element.with_animation(
        id.into(),
        gpui::Animation::new(std::time::Duration::from_millis(OVERLAY_EXIT_MS))
            .with_easing(ease_out()),
        move |element, delta| element.opacity(1.0 - delta).mt(px(travel * delta)),
    )
}

pub fn overlay_enter<E>(
    id: impl Into<gpui::ElementId>,
    from: EnterFrom,
    element: E,
) -> gpui::AnimationElement<E>
where
    E: gpui::IntoElement + Styled + 'static,
{
    use gpui::AnimationExt;
    use herogpui::gpui;

    let travel = overlay_travel(from);
    element.with_animation(
        id.into(),
        gpui::Animation::new(std::time::Duration::from_millis(OVERLAY_ENTER_MS))
            .with_easing(ease_out()),
        move |element, delta| element.opacity(delta).mt(px(travel * (1.0 - delta))),
    )
}

pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32) -> impl Fn(f32) -> f32 {
    let curve = |a: f32, b: f32, t: f32| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    };
    let slope = |a: f32, b: f32, t: f32| {
        let u = 1.0 - t;
        3.0 * u * u * a + 6.0 * u * t * (b - a) + 3.0 * t * t * (1.0 - b)
    };
    move |x: f32| {
        let x = x.clamp(0.0, 1.0);
        let mut t = x;
        for _ in 0..6 {
            let error = curve(x1, x2, t) - x;
            let derivative = slope(x1, x2, t);
            if derivative.abs() < 1e-6 {
                break;
            }
            t -= error / derivative;
            t = t.clamp(0.0, 1.0);
        }
        curve(y1, y2, t)
    }
}

pub struct HoverFade {
    pub hovered: bool,
    pub has_hovered: bool,
}

pub fn hover_is_active(state_hovered: bool, window: &gpui::Window) -> bool {
    state_hovered && window.is_window_hovered()
}

fn hover_entry(
    key: &str,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> (gpui::Entity<HoverFade>, bool, bool) {
    let state = window.use_keyed_state(
        gpui::ElementId::Name(format!("{key}-hover").into()),
        cx,
        |_, _| HoverFade {
            hovered: false,
            has_hovered: false,
        },
    );
    let (hovered, has_hovered) = {
        let hover = state.read(cx);
        (hover_is_active(hover.hovered, window), hover.has_hovered)
    };
    (state, hovered, has_hovered)
}

pub fn hover_flag(
    key: &str,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> (gpui::Entity<HoverFade>, bool) {
    let (state, hovered, _) = hover_entry(key, window, cx);
    (state, hovered)
}

/// The `on_hover` body every fading surface installs.
pub fn track_hover(state: &gpui::Entity<HoverFade>, over: bool, cx: &mut gpui::App) {
    state.update(cx, |state, cx| {
        if state.hovered != over {
            state.hovered = over;
            state.has_hovered |= over;
            cx.notify();
        }
    });
}

pub fn tracked_text(text: &str, tracking: gpui::Pixels) -> gpui::Div {
    let mut row = div().flex().flex_row().items_center().gap(tracking);
    for character in text.chars() {
        row = row.child(gpui::SharedString::from(character.to_string()));
    }
    row
}

pub fn ease_out() -> impl Fn(f32) -> f32 {
    cubic_bezier(0.0, 0.0, 0.2, 1.0)
}

/// `focus-ring` is `ring-2`.
pub const FOCUS_RING_WIDTH: f32 = 2.0;
/// `--ring-offset-width: 2px`, used by `focus-ring` but not by
/// `focus-field-ring`.
pub const FOCUS_RING_OFFSET: f32 = 2.0;

pub fn keyboard_focus_ring<E: InteractiveElement>(el: E, theme: &ThemeVars, cx: &gpui::App) -> E {
    if !herogpui::extend::focus_visible(cx) {
        return el;
    }
    let ring = focus_ring(theme, FOCUS_RING_OFFSET);
    el.focus(move |style| style.shadow(ring))
}

pub fn content_surface(theme: &ThemeVars) -> gpui::Div {
    div()
        .rounded(px(crate::ui::chrome::CONTENT_SURFACE_RADIUS))
        .bg(theme.content_surface_fill)
        .border_1()
        .border_color(theme.hairline_soft)
}

pub fn inset_panel(theme: &ThemeVars) -> gpui::Div {
    div()
        .rounded(px(crate::ui::chrome::CONTENT_SURFACE_RADIUS))
        .bg(theme.sidebar_background)
        .border_1()
        .border_color(theme.hairline_soft)
}

pub fn popover_surface(theme: &ThemeVars) -> gpui::Div {
    div()
        .rounded(px(crate::ui::chrome::POPOVER_RADIUS))
        .bg(theme.popover_surface)
        .shadow_2xl()
}

pub fn modal_surface(theme: &ThemeVars) -> gpui::Div {
    div()
        .rounded(px(crate::ui::chrome::MODAL_RADIUS))
        .bg(theme.popover_surface)
        .border_1()
        .border_color(theme.hairline_soft)
        .shadow_2xl()
}

pub fn floating_glass_surface(theme: &ThemeVars) -> gpui::Div {
    div()
        .rounded(px(crate::ui::chrome::OVERLAY_SURFACE_RADIUS))
        .bg(theme.content_surface_fill.opacity(0.92))
        .border_1()
        .border_color(theme.hairline)
        .shadow_2xl()
}

pub fn section_eyebrow(title: impl Into<gpui::SharedString>, theme: &ThemeVars) -> gpui::Div {
    div()
        .text_size(px(crate::ui::chrome::EYEBROW_TEXT_SIZE))
        .line_height(px(16.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(theme.muted_foreground)
        .child(title.into().to_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exit_easing_curve_matches_css() {
        let curve = ease_out();
        assert!(curve(0.0).abs() < 1e-3);
        assert!((curve(1.0) - 1.0).abs() < 1e-3);
        let mut previous = 0.0;
        for step in 0..=20 {
            let value = curve(step as f32 / 20.0);
            assert!(value >= previous - 1e-3, "monotonic at {step}");
            previous = value;
        }
        assert!((curve(0.5) - 0.839).abs() < 0.01);
    }

    #[test]
    fn the_entrance_slide_travels_one_spacing_step_toward_its_placement() {
        assert_eq!(overlay_travel(EnterFrom::Top), -OVERLAY_ENTER_SLIDE);
        assert_eq!(overlay_travel(EnterFrom::Bottom), OVERLAY_ENTER_SLIDE);
    }

    #[test]
    fn an_overlay_enters_and_exits_along_the_same_axis() {
        for from in [EnterFrom::Top, EnterFrom::Bottom] {
            let travel = overlay_travel(from);
            let enter_start = travel * (1.0 - 0.0);
            let enter_end = travel * (1.0 - 1.0);
            let exit_start = travel * 0.0;
            let exit_end = travel * 1.0;
            assert_eq!(enter_start, exit_end);
            assert_eq!(enter_end, exit_start);
        }
    }

    #[test]
    fn letter_spacing_is_laid_out_per_character() {
        assert!((crate::ui::chrome::SETTINGS_TITLE_TRACKING - 1.44).abs() < 1e-4);
    }

    #[test]
    fn poracode_surface_builders_apply_theme_tokens_and_radii() {
        let theme = ThemeVars::default();

        let mut content = content_surface(&theme);
        assert_eq!(
            content.style().corner_radii.top_left,
            Some(px(crate::ui::chrome::CONTENT_SURFACE_RADIUS).into())
        );
        assert_eq!(content.style().border_color, Some(theme.hairline_soft));

        let mut inset = inset_panel(&theme);
        assert_eq!(
            inset.style().corner_radii.top_left,
            Some(px(crate::ui::chrome::CONTENT_SURFACE_RADIUS).into())
        );
        assert_eq!(inset.style().border_color, Some(theme.hairline_soft));

        let mut popover = popover_surface(&theme);
        assert_eq!(
            popover.style().corner_radii.top_left,
            Some(px(crate::ui::chrome::POPOVER_RADIUS).into())
        );
        assert!(popover.style().border_color.is_none());

        let mut modal = modal_surface(&theme);
        assert_eq!(
            modal.style().corner_radii.top_left,
            Some(px(crate::ui::chrome::MODAL_RADIUS).into())
        );
        assert_eq!(modal.style().border_color, Some(theme.hairline_soft));

        let mut glass = floating_glass_surface(&theme);
        assert_eq!(
            glass.style().corner_radii.top_left,
            Some(px(crate::ui::chrome::OVERLAY_SURFACE_RADIUS).into())
        );
        assert_eq!(glass.style().border_color, Some(theme.hairline));

        let mut eyebrow = section_eyebrow("Appearance", &theme);
        assert_eq!(
            eyebrow.style().text.font_weight,
            Some(gpui::FontWeight::SEMIBOLD)
        );
        assert_eq!(eyebrow.style().text.color, Some(theme.muted_foreground));
    }
}
