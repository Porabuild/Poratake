use super::vars::ThemeVars;
use herogpui::gpui;
use herogpui::theme::{
    ButtonStyle, ComponentColor, ComponentTheme, ComponentThemes, MenuStyle, PopoverStyle,
    SelectStyle, SliderStyle, SwitchStyle, TabsStyle, TextFieldStyle, TooltipStyle,
};
use herogpui::{Color, FieldVariant, Variant};

fn app_shadow(alpha: f32) -> gpui::BoxShadow {
    gpui::BoxShadow {
        color: gpui::hsla(0.0, 0.0, 0.0, alpha),
        offset: gpui::point(gpui::px(0.0), gpui::px(20.0)),
        blur_radius: gpui::px(60.0),
        spread_radius: gpui::px(0.0),
        inset: false,
    }
}

const SURFACE_SHADOW_ALPHA: f32 = 0.08;
const OVERLAY_SHADOW_ALPHA: f32 = 0.2;
pub(crate) const TRAY_MENU_ROW_HEIGHT: f32 = 24.0;
const TRAY_MENU_ROW_PADDING_Y: f32 = 2.0;
const TRAY_MENU_SEPARATOR_INSET: f32 = 15.0;
const SELECT_TRIGGER_PADDING_Y: f32 = 8.0;
const COMPACT_SELECT_PADDING_Y: f32 = 4.0;
const MENU_MIN_WIDTH: f32 = 128.0;
const MENU_MAX_HEIGHT: f32 = 420.0;
pub(crate) const MENU_PANEL_PADDING: f32 = 6.0;
pub(crate) const MENU_ROW_HEIGHT: f32 = 36.0;
const TABS_LIST_PADDING: f32 = 3.0;

struct ButtonWashes {
    neutral_bg: gpui::Hsla,
    neutral_hover: gpui::Hsla,
    neutral_pressed: gpui::Hsla,
    ghost_hover: gpui::Hsla,
    ghost_pressed: gpui::Hsla,
}

fn button_washes(vars: &ThemeVars, dark: bool) -> ButtonWashes {
    let base = if dark {
        vars.foreground
    } else {
        gpui::hsla(0.0, 0.0, 0.0, 1.0)
    };
    if dark {
        return ButtonWashes {
            neutral_bg: base.opacity(0.12),
            neutral_hover: base.opacity(0.17),
            neutral_pressed: base.opacity(0.20),
            ghost_hover: base.opacity(0.09),
            ghost_pressed: base.opacity(0.13),
        };
    }
    ButtonWashes {
        neutral_bg: base.opacity(0.11),
        neutral_hover: base.opacity(0.16),
        neutral_pressed: base.opacity(0.20),
        ghost_hover: base.opacity(0.08),
        ghost_pressed: base.opacity(0.12),
    }
}

fn neutral_button_style(washes: &ButtonWashes) -> ButtonStyle {
    ButtonStyle::default()
        .background(ComponentColor::Literal(washes.neutral_bg))
        .hover_bg(ComponentColor::Literal(washes.neutral_hover))
        .pressed_bg(ComponentColor::Literal(washes.neutral_pressed))
        .foreground(ComponentColor::Foreground)
        .hover_foreground(ComponentColor::Foreground)
        .pressed_foreground(ComponentColor::Foreground)
}

fn component_themes(vars: &ThemeVars, dark: bool) -> ComponentThemes {
    let washes = button_washes(vars, dark);
    let overlay_hover = vars.foreground.opacity(if dark { 0.10 } else { 0.08 });
    let overlay_pressed = vars.foreground.opacity(if dark { 0.14 } else { 0.12 });
    ComponentThemes::default()
        .tooltip(
            ComponentTheme::new(
                TooltipStyle::default()
                    .radius(gpui::px(crate::ui::chrome::POPOVER_RADIUS))
                    .background(ComponentColor::Literal(vars.popover_surface))
                    .foreground(ComponentColor::Foreground),
            )
            .recipe(
                "native",
                TooltipStyle::default()
                    .close_delay_ms(0)
                    .offset(gpui::px(8.)),
            )
            .recipe(
                "appkit-hover",
                TooltipStyle::default().delay_ms(0).close_delay_ms(0),
            ),
        )
        .popover(ComponentTheme::new(
            PopoverStyle::default()
                .radius(gpui::px(crate::ui::chrome::POPOVER_RADIUS))
                .background(ComponentColor::Literal(vars.popover_surface))
                .foreground(ComponentColor::Foreground),
        ))
        .tabs(
            ComponentTheme::new(
                TabsStyle::default()
                    .indicator_shadow(false)
                    .hover_fill(false)
                    .list_padding(gpui::px(TABS_LIST_PADDING))
                    .text_size(gpui::px(crate::ui::chrome::TEXT_XS)),
            )
            .recipe(
                "segmented",
                TabsStyle::default()
                    .radius(gpui::px(crate::ui::chrome::RADIUS_3XL))
                    .list_bg(ComponentColor::FieldBackground)
                    .indicator_bg(ComponentColor::Literal(vars.segment))
                    .indicator_shadow(false)
                    .list_padding(gpui::px(TABS_LIST_PADDING)),
            ),
        )
        .slider(ComponentTheme::new(
            SliderStyle::default().radius(gpui::px(9999.0)),
        ))
        .switch(ComponentTheme::new(
            SwitchStyle::default().radius(gpui::px(9999.0)),
        ))
        .select(
            ComponentTheme::new(
                SelectStyle::default()
                    .variant(FieldVariant::Primary)
                    .row_hover_bg(ComponentColor::Literal(vars.row_hover))
                    .padding_y(gpui::px(SELECT_TRIGGER_PADDING_Y))
                    .trigger_text_size(gpui::px(14.0))
                    .panel_gap(gpui::px(0.0))
                    .radius(gpui::px(crate::ui::chrome::POPOVER_RADIUS)),
            )
            .recipe(
                "compact",
                SelectStyle::default()
                    .height(gpui::px(28.0))
                    .padding_x(gpui::px(8.0))
                    .padding_y(gpui::px(COMPACT_SELECT_PADDING_Y))
                    .trigger_text_size(gpui::px(12.0))
                    .row_height(gpui::px(28.0))
                    .row_padding_x(gpui::px(8.0))
                    .row_padding_y(gpui::px(2.0))
                    .row_text_size(gpui::px(12.0))
                    .panel_padding(gpui::px(4.0)),
            )
            .recipe(
                "tool-popover",
                SelectStyle::default()
                    .height(gpui::px(24.0))
                    .padding_x(gpui::px(8.0))
                    .padding_y(gpui::px(0.0))
                    .trigger_text_size(gpui::px(12.0))
                    .row_height(gpui::px(24.0))
                    .row_padding_x(gpui::px(crate::ui::chrome::TOOL_POPOVER_ROW_PAD))
                    .row_padding_y(gpui::px(0.0))
                    .row_text_size(gpui::px(12.0))
                    .panel_padding(gpui::px(crate::ui::chrome::TOOL_POPOVER_PANEL_PAD))
                    .panel_gap(gpui::px(0.0)),
            )
            .recipe(
                "toolbar",
                SelectStyle::default()
                    .height(gpui::px(28.0))
                    .padding_x(gpui::px(8.0))
                    .padding_y(gpui::px(0.0))
                    .panel_padding(gpui::px(6.0))
                    .panel_gap(gpui::px(4.0))
                    .panel_min_width(gpui::px(64.0))
                    .radius(gpui::px(crate::ui::chrome::RADIUS_3XL)),
            ),
        )
        .menu(
            ComponentTheme::new(
                MenuStyle::default()
                    .panel_min_width(gpui::px(MENU_MIN_WIDTH))
                    .panel_max_height(gpui::px(MENU_MAX_HEIGHT))
                    .panel_gap(gpui::px(0.0))
                    .panel_padding(gpui::px(MENU_PANEL_PADDING))
                    .row_height(gpui::px(MENU_ROW_HEIGHT))
                    .row_padding_x(gpui::px(10.0))
                    .row_padding_y(gpui::px(6.0))
                    .row_text_size(gpui::px(14.0))
                    .row_gap(gpui::px(12.0))
                    .radius(gpui::px(crate::ui::chrome::POPOVER_RADIUS)),
            )
            .recipe(
                "compact",
                MenuStyle::default()
                    .panel_padding(gpui::px(4.0))
                    .row_height(gpui::px(TRAY_MENU_ROW_HEIGHT))
                    .row_padding_x(gpui::px(8.0))
                    .row_padding_y(gpui::px(TRAY_MENU_ROW_PADDING_Y))
                    .row_text_size(gpui::px(12.0))
                    .row_gap(gpui::px(8.0))
                    .separator_inset(gpui::px(TRAY_MENU_SEPARATOR_INSET)),
            )
            .recipe(
                "accent",
                MenuStyle::default()
                    .row_hover_bg(ComponentColor::Role(Color::Accent))
                    .row_hover_foreground(ComponentColor::RoleForeground(Color::Accent)),
            )
            .recipe(
                "neutral",
                MenuStyle::default().row_hover_bg(ComponentColor::Literal(vars.row_hover)),
            ),
        )
        .button(
            ComponentTheme::new(ButtonStyle::default())
                .recipe(
                    "compact",
                    ButtonStyle::default().size(herogpui::Size::Sm).style(|el| {
                        use gpui::Styled;
                        el.h(gpui::px(28.0))
                            .px(gpui::px(10.0))
                            .text_size(gpui::px(12.0))
                            .line_height(gpui::px(16.0))
                    }),
                )
                .recipe("neutral", neutral_button_style(&washes))
                .recipe(
                    "ghost",
                    ButtonStyle::default()
                        .hover_bg(ComponentColor::Literal(washes.ghost_hover))
                        .pressed_bg(ComponentColor::Literal(washes.ghost_pressed))
                        .foreground(ComponentColor::Foreground)
                        .hover_foreground(ComponentColor::Foreground)
                        .pressed_foreground(ComponentColor::Foreground),
                )
                .recipe(
                    "field",
                    ButtonStyle::default()
                        .background(ComponentColor::FieldBackground)
                        .hover_bg(ComponentColor::Literal(vars.foreground.opacity(0.09)))
                        .pressed_bg(ComponentColor::Literal(vars.foreground.opacity(0.12)))
                        .foreground(ComponentColor::FieldForeground),
                )
                .recipe(
                    "muted-action",
                    ButtonStyle::default()
                        .foreground(ComponentColor::Muted)
                        .hover_foreground(ComponentColor::Foreground)
                        .hover_bg(ComponentColor::Literal(washes.ghost_hover))
                        .pressed_bg(ComponentColor::Literal(washes.ghost_pressed)),
                )
                .recipe(
                    "overlay-trigger",
                    ButtonStyle::default()
                        .size(herogpui::Size::Sm)
                        .foreground(ComponentColor::Literal(vars.foreground.opacity(0.85)))
                        .hover_foreground(ComponentColor::Foreground)
                        .hover_bg(ComponentColor::Literal(overlay_hover))
                        .pressed_bg(ComponentColor::Literal(overlay_pressed))
                        .radius(gpui::px(crate::ui::chrome::OVERLAY_BUTTON_RADIUS))
                        .style(|el| {
                            use gpui::Styled;
                            el.h(gpui::px(crate::ui::chrome::OVERLAY_BUTTON_SIZE))
                                .w(gpui::px(48.0))
                                .px(gpui::px(6.0))
                                .gap(gpui::px(4.0))
                        }),
                )
                .recipe(
                    "overlay-disabled",
                    ButtonStyle::default().style(|el| {
                        use gpui::Styled;
                        el.opacity(0.35)
                    }),
                )
                .recipe(
                    "overlay-trigger-tinted",
                    ButtonStyle::default()
                        .foreground(ComponentColor::Role(Color::Accent))
                        .hover_foreground(ComponentColor::Role(Color::Accent)),
                )
                .recipe(
                    "video-aspect",
                    ButtonStyle::default()
                        .size(herogpui::Size::Sm)
                        .radius(gpui::px(crate::ui::chrome::VIDEO_ASPECT_RADIUS))
                        .background(ComponentColor::FieldBackground)
                        .foreground(ComponentColor::Muted)
                        .hover_bg(ComponentColor::Role(Color::Accent))
                        .hover_foreground(ComponentColor::RoleForeground(Color::Accent))
                        .pressed_bg(ComponentColor::Role(Color::Accent))
                        .pressed_foreground(ComponentColor::RoleForeground(Color::Accent))
                        .style(|el| {
                            use gpui::Styled;
                            el.h(gpui::px(28.0))
                                .px(gpui::px(8.0))
                                .text_size(gpui::px(12.0))
                                .line_height(gpui::px(16.0))
                        }),
                )
                .recipe(
                    "video-aspect-selected",
                    ButtonStyle::default()
                        .background(ComponentColor::Role(Color::Accent))
                        .foreground(ComponentColor::RoleForeground(Color::Accent)),
                )
                .recipe(
                    "muted",
                    ButtonStyle::default()
                        .foreground(ComponentColor::Muted)
                        .hover_foreground(ComponentColor::Foreground)
                        .hover_bg(ComponentColor::Literal(washes.ghost_hover))
                        .pressed_bg(ComponentColor::Literal(washes.ghost_pressed)),
                )
                .recipe("settings-secondary", neutral_button_style(&washes))
                .recipe(
                    "danger",
                    ButtonStyle::default()
                        .variant(Variant::Outline)
                        .foreground(ComponentColor::Foreground)
                        .hover_foreground(ComponentColor::Foreground)
                        .hover_bg(ComponentColor::Literal(washes.ghost_hover))
                        .pressed_bg(ComponentColor::Literal(washes.ghost_pressed)),
                )
                .recipe(
                    "danger-text",
                    ButtonStyle::default()
                        .foreground(ComponentColor::Literal(vars.danger_text))
                        .hover_foreground(ComponentColor::Literal(vars.danger_text))
                        .pressed_foreground(ComponentColor::Literal(vars.danger_text)),
                )
                .recipe(
                    "overlay",
                    ButtonStyle::default()
                        .foreground(ComponentColor::Literal(vars.foreground.opacity(0.85)))
                        .hover_foreground(ComponentColor::Foreground)
                        .hover_bg(ComponentColor::Literal(overlay_hover))
                        .pressed_bg(ComponentColor::Literal(overlay_pressed))
                        .radius(gpui::px(crate::ui::chrome::OVERLAY_BUTTON_RADIUS)),
                )
                .recipe(
                    "preview",
                    ButtonStyle::default()
                        .radius(gpui::px(crate::ui::chrome::PREVIEW_CONTROL / 2.0)),
                )
                .recipe(
                    "preview-pill",
                    ButtonStyle::default()
                        .radius(gpui::px(crate::ui::chrome::PREVIEW_PILL_HEIGHT / 2.0)),
                ),
        )
        .text_field(
            ComponentTheme::new(
                TextFieldStyle::default()
                    .height(gpui::px(36.0))
                    .text_size(gpui::px(14.0)),
            )
            .recipe(
                "search",
                TextFieldStyle::default()
                    .height(gpui::px(32.0))
                    .padding_x(gpui::px(10.0))
                    .text_size(gpui::px(14.0)),
            )
            .recipe(
                "compact",
                TextFieldStyle::default()
                    .height(gpui::px(28.0))
                    .text_size(gpui::px(12.0)),
            ),
        )
}

pub fn to_herogpui(vars: &ThemeVars, dark: bool) -> herogpui::theme::Theme {
    let base = if dark {
        herogpui::theme::Theme::dark()
    } else {
        herogpui::theme::Theme::light()
    };
    let mut theme = herogpui::theme::Theme::builder("poratake", base)
        .radius(gpui::px(2.0))
        .field_radius(gpui::px(6.0))
        .cursor_interactive(gpui::CursorStyle::Arrow)
        .tooltip_delay_ms(150)
        .background(vars.background)
        .foreground(vars.foreground)
        .muted(vars.muted)
        .border(vars.border)
        .separator(vars.separator)
        .surface(vars.surface, vars.foreground)
        .surface_levels(vars.surface_secondary, vars.surface_tertiary)
        .overlay(vars.overlay, vars.foreground)
        .segment(vars.segment, vars.foreground)
        .role(Color::Default, vars.default, vars.default_foreground)
        .role(Color::Accent, vars.accent, vars.accent_foreground)
        .accent_hover(vars.accent_hover)
        .role(Color::Danger, vars.danger, vars.danger_foreground)
        .field(vars.field_background, vars.field_foreground)
        .field_placeholder(vars.field_placeholder)
        .field_border(vars.field_border)
        .components(component_themes(vars, dark))
        .build();

    theme.colors.scrollbar = vars.scrollbar;
    theme.layout.surface_shadow = vec![app_shadow(SURFACE_SHADOW_ALPHA)];
    theme.layout.overlay_shadow = vec![app_shadow(OVERLAY_SHADOW_ALPHA)];
    theme.layout.field_shadow = Vec::new();
    theme.layout.overlay_hairline = None;
    theme.appearance = if dark {
        herogpui::theme::Appearance::Dark
    } else {
        herogpui::theme::Appearance::Light
    };

    theme
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::presets::{get_theme_preset, APP_THEME_PRESETS, DEFAULT_THEME_ID};
    use crate::theme::vars::ThemeVars;
    use gpui::px;
    use herogpui::gpui;

    #[test]
    fn the_app_radius_override_reaches_herogpui() {
        let vars = ThemeVars::for_preset(
            get_theme_preset(DEFAULT_THEME_ID),
            crate::theme::presets::ThemeMode::Dark,
            false,
        );
        let theme = to_herogpui(&vars, true);
        let layout = &theme.layout;

        assert_eq!(layout.radius, px(2.0), "base.css: --radius: 0.125rem");
        assert_eq!(
            layout.field_radius,
            px(6.0),
            "base.css: --field-radius: calc(var(--radius) * 3)"
        );
        // The audited scale that `--radius: 2px` produces.
        assert_eq!(layout.radius_sm(), px(1.0));
        assert_eq!(layout.radius_md(), px(1.5));
        assert_eq!(layout.radius_lg(), px(2.0));
        assert_eq!(layout.radius_xl(), px(3.0));
        assert_eq!(layout.radius_2xl(), px(4.0));
        assert_eq!(layout.radius_3xl(), px(6.0));
        assert_eq!(layout.radius_4xl(), px(8.0));
    }

    /// Every colour the app resolves explicitly must reach HeroGPUI unchanged,
    /// or a swap would repaint the surface with HeroUI's stock palette.
    #[test]
    fn the_app_tokens_reach_herogpui_for_every_preset() {
        for preset in APP_THEME_PRESETS {
            for (variant, dark) in [(&preset.dark, true), (&preset.light, false)] {
                let vars = ThemeVars::resolve(
                    variant,
                    if dark {
                        crate::theme::presets::ThemeMode::Dark
                    } else {
                        crate::theme::presets::ThemeMode::Light
                    },
                    false,
                );
                let theme = to_herogpui(&vars, dark);
                let colors = &theme.colors;
                let id = preset.id;

                assert_eq!(colors.background, vars.background, "{id} background");
                assert_eq!(colors.foreground, vars.foreground, "{id} foreground");
                assert_eq!(colors.muted, vars.muted, "{id} muted");
                assert_eq!(colors.border, vars.border, "{id} border");
                assert_eq!(colors.separator, vars.separator, "{id} separator");
                assert_eq!(colors.surface.background, vars.surface, "{id} surface");
                assert_eq!(
                    colors.surface_secondary, vars.surface_secondary,
                    "{id} surface-secondary"
                );
                assert_eq!(
                    colors.surface_tertiary, vars.surface_tertiary,
                    "{id} surface-tertiary"
                );
                assert_eq!(colors.overlay.background, vars.overlay, "{id} overlay");
                assert_eq!(colors.segment.background, vars.segment, "{id} segment");
                assert_eq!(colors.default.color, vars.default, "{id} default");
                assert_eq!(
                    colors.default.foreground, vars.default_foreground,
                    "{id} default-foreground"
                );
                assert_eq!(colors.accent.color, vars.accent, "{id} accent");
                assert_eq!(
                    colors.accent.foreground, vars.accent_foreground,
                    "{id} accent-foreground"
                );
                assert_eq!(colors.danger.color, vars.danger, "{id} danger");
                assert_eq!(
                    colors.field.background, vars.field_background,
                    "{id} field-background"
                );
                assert_eq!(
                    colors.field.foreground, vars.field_foreground,
                    "{id} field-foreground"
                );
                assert_eq!(
                    colors.field.placeholder, vars.field_placeholder,
                    "{id} field-placeholder"
                );
                assert_eq!(colors.field.border, vars.field_border, "{id} field-border");
                assert_eq!(colors.scrollbar, vars.scrollbar, "{id} scrollbar");
                assert_eq!(colors.focus, vars.accent, "{id} focus ring");
                assert_eq!(theme.is_dark(), dark, "{id} appearance");
            }
        }
    }

    #[test]
    fn the_app_layout_shadows_reach_herogpui() {
        for dark in [true, false] {
            let vars = ThemeVars::for_preset(
                get_theme_preset(DEFAULT_THEME_ID),
                if dark {
                    crate::theme::presets::ThemeMode::Dark
                } else {
                    crate::theme::presets::ThemeMode::Light
                },
                false,
            );
            let theme = to_herogpui(&vars, dark);
            let surface = &theme.layout.surface_shadow;
            let overlay = &theme.layout.overlay_shadow;
            assert!(
                theme.layout.field_shadow.is_empty(),
                "translucent fields must not show a shadow through their fill"
            );

            assert_eq!(surface.len(), 1, "one drop, not HeroUI's stack");
            assert_eq!(surface[0].offset.y, px(20.0));
            assert_eq!(surface[0].blur_radius, px(60.0));
            assert_eq!(surface[0].color.a, 0.08);
            assert_eq!(overlay.len(), 1);
            assert_eq!(overlay[0].color.a, 0.2);
            assert_eq!(theme.layout.overlay_hairline, None);
        }
        assert!(
            herogpui::theme::LayoutTheme::dark()
                .overlay_hairline
                .is_some(),
            "stock dark still draws the hairline; the app is the one dropping it"
        );
    }

    #[test]
    fn field_rings_use_the_full_opacity_accent() {
        let vars = ThemeVars::for_preset(
            get_theme_preset(DEFAULT_THEME_ID),
            crate::theme::presets::ThemeMode::Dark,
            false,
        );
        let theme = to_herogpui(&vars, true);

        assert_eq!(theme.colors.focus, vars.accent);
        assert_ne!(theme.colors.focus, vars.ring);
    }

    #[test]
    fn the_apps_accent_hover_reaches_herogpui() {
        for preset in APP_THEME_PRESETS {
            for (variant, dark) in [(&preset.dark, true), (&preset.light, false)] {
                let vars = ThemeVars::resolve(
                    variant,
                    if dark {
                        crate::theme::presets::ThemeMode::Dark
                    } else {
                        crate::theme::presets::ThemeMode::Light
                    },
                    false,
                );
                let theme = to_herogpui(&vars, dark);

                assert_eq!(
                    theme.colors.accent.hover(),
                    vars.accent_hover,
                    "{} accent hover",
                    preset.id
                );
                assert_ne!(
                    vars.accent_hover,
                    herogpui::theme::RoleColor::new(vars.accent, vars.accent_foreground).hover(),
                    "{} the derived mix is the divergence the role hover fixes",
                    preset.id
                );
            }
        }
    }

    #[test]
    fn the_primary_variant_hovers_on_the_apps_accent_without_a_recipe() {
        let vars = ThemeVars::for_preset(
            get_theme_preset(DEFAULT_THEME_ID),
            crate::theme::presets::ThemeMode::Dark,
            false,
        );
        let theme = to_herogpui(&vars, true);

        assert_eq!(theme.colors.accent.hover(), vars.accent_hover);
        assert!(
            theme
                .components
                .button
                .resolve(&["primary".into()])
                .variant
                .is_none(),
            "the primary recipe is gone; Variant::Primary carries the accent hover"
        );
    }

    #[test]
    fn the_tray_separator_runs_on_the_appkit_inset() {
        let vars = ThemeVars::for_preset(
            get_theme_preset(DEFAULT_THEME_ID),
            crate::theme::presets::ThemeMode::Dark,
            false,
        );
        let theme = to_herogpui(&vars, true);
        let compact = theme.components.menu.resolve(&["compact".into()]);

        assert_eq!(compact.separator_inset, Some(px(TRAY_MENU_SEPARATOR_INSET)));
        assert_eq!(
            compact.separator_thickness, None,
            "the stock hairline is already AppKit's 1pt, so the theme leaves it"
        );
        const APPKIT_SEPARATOR_THICKNESS: f32 = 1.0;
        assert_eq!(
            theme.layout.border_width,
            px(APPKIT_SEPARATOR_THICKNESS),
            "the unset thickness falls back to the layout hairline, already 1pt"
        );
        assert_eq!(
            theme.components.menu.resolve(&[]).separator_inset,
            None,
            "only the tray opts out of HeroUI's proportional rule"
        );
    }

    #[test]
    fn the_select_trigger_carries_the_references_vertical_padding() {
        let vars = ThemeVars::for_preset(
            get_theme_preset(DEFAULT_THEME_ID),
            crate::theme::presets::ThemeMode::Dark,
            false,
        );
        let theme = to_herogpui(&vars, true);
        let select = theme.components.select.resolve(&[]);

        assert_eq!(select.padding_y, Some(px(SELECT_TRIGGER_PADDING_Y)));

        const TRIGGER_LINE_HEIGHT: f32 = 20.0;
        const TRIGGER_MIN_HEIGHT: f32 = 36.0;
        let single = (TRIGGER_LINE_HEIGHT + 2.0 * SELECT_TRIGGER_PADDING_Y).max(TRIGGER_MIN_HEIGHT);
        let double =
            (2.0 * TRIGGER_LINE_HEIGHT + 2.0 * SELECT_TRIGGER_PADDING_Y).max(TRIGGER_MIN_HEIGHT);
        assert_eq!(single, 36.0, "a single-line value keeps the field height");
        assert_eq!(double, 56.0, "a two-line value grows the way `py-2` does");

        let compact = theme.components.select.resolve(&["compact".into()]);
        assert_eq!(
            compact.padding_y,
            Some(px(COMPACT_SELECT_PADDING_Y)),
            "the compact trigger is a fixed 28pt, so it takes the padding that fits it"
        );
        assert_eq!(
            compact.height.map(f32::from),
            Some(TRIGGER_LINE_HEIGHT + 2.0 * COMPACT_SELECT_PADDING_Y)
        );
        assert_eq!(select.trigger_text_size, Some(px(14.0)));
        assert_eq!(select.panel_gap, Some(px(0.0)));
        assert_eq!(
            theme
                .components
                .select
                .resolve(&["toolbar".into()])
                .panel_gap,
            Some(px(4.0))
        );
        let text_field = theme.components.text_field.resolve(&[]);
        assert_eq!(text_field.height, Some(px(36.0)));
        assert_eq!(text_field.text_size, Some(px(14.0)));
    }

    /// A theme published by the bridge must be buildable without a `TestApp` —
    /// `init_theme` runs on the real startup path, so a panic here is a launch
    /// failure rather than a rendering one.
    #[test]
    fn the_bridge_does_not_panic_on_an_unknown_preset() {
        // `get_theme_preset` falls back to the default for an unknown id.
        let vars = ThemeVars::for_preset(
            get_theme_preset("does-not-exist"),
            crate::theme::presets::ThemeMode::Light,
            false,
        );
        let theme = to_herogpui(&vars, false);
        assert_eq!(theme.id.as_ref(), "poratake");
    }

    #[test]
    fn the_app_cursor_override_reaches_herogpui() {
        let vars = ThemeVars::for_preset(
            get_theme_preset(DEFAULT_THEME_ID),
            crate::theme::presets::ThemeMode::Dark,
            false,
        );
        let theme = to_herogpui(&vars, true);

        assert_eq!(theme.layout.cursor_interactive, gpui::CursorStyle::Arrow);
        assert_eq!(
            herogpui::theme::LayoutTheme::light().cursor_interactive,
            gpui::CursorStyle::PointingHand,
            "stock HeroGPUI still points; the app is the one opting out"
        );
    }

    #[test]
    fn tooltips_open_on_the_renderers_delay() {
        let vars = ThemeVars::for_preset(
            get_theme_preset(DEFAULT_THEME_ID),
            crate::theme::presets::ThemeMode::Dark,
            false,
        );
        let theme = to_herogpui(&vars, true);

        assert_eq!(theme.layout.tooltip_delay_ms, 150);
        assert_eq!(
            herogpui::theme::LayoutTheme::light().tooltip_delay_ms,
            1500,
            "the renderer's 150ms is an override of HeroUI's default, not the default"
        );
        assert_eq!(theme.layout.tooltip_close_delay_ms, 500);
    }

    #[test]
    fn the_tray_menu_rows_run_on_the_appkit_pitch() {
        let vars = ThemeVars::for_preset(
            get_theme_preset(DEFAULT_THEME_ID),
            crate::theme::presets::ThemeMode::Dark,
            false,
        );
        let theme = to_herogpui(&vars, true);
        let compact = theme.components.menu.resolve(&["compact".into()]);

        assert_eq!(compact.row_height, Some(px(TRAY_MENU_ROW_HEIGHT)));
        assert_eq!(compact.row_padding_y, Some(px(TRAY_MENU_ROW_PADDING_Y)));
        assert_eq!(compact.panel_gap, Some(px(0.0)));

        const MENU_ROW_LINE_HEIGHT: f32 = 20.0;
        let drawn = TRAY_MENU_ROW_HEIGHT.max(MENU_ROW_LINE_HEIGHT + 2.0 * TRAY_MENU_ROW_PADDING_Y);
        assert_eq!(drawn, 24.0, "AppKit runs tray items on a 24pt pitch");

        assert_eq!(
            theme.components.menu.resolve(&[]).row_height,
            Some(px(36.0)),
            "only the tray opts into the compact pitch"
        );
    }

    #[test]
    fn component_defaults_live_on_the_theme() {
        let vars = ThemeVars::for_preset(
            get_theme_preset(DEFAULT_THEME_ID),
            crate::theme::presets::ThemeMode::Dark,
            false,
        );
        let theme = to_herogpui(&vars, true);
        let slider = theme.components.slider.resolve(&[]);
        assert_eq!(slider.radius, Some(gpui::px(9999.0)));
        let select = theme.components.select.resolve(&[]);
        assert_eq!(select.variant, Some(FieldVariant::Primary));
        assert_eq!(
            select.row_hover_bg,
            Some(ComponentColor::Literal(vars.row_hover))
        );
        let compact = theme.components.select.resolve(&["compact".into()]);
        assert_eq!(compact.height, Some(gpui::px(28.0)));
        assert_eq!(compact.variant, Some(FieldVariant::Primary));
        let menu = theme.components.menu.resolve(&[]);
        assert_eq!(menu.panel_gap, Some(gpui::px(0.0)));
        assert_eq!(menu.row_height, Some(gpui::px(36.0)));
        let compact_menu = theme.components.menu.resolve(&["compact".into()]);
        assert_eq!(
            compact_menu.row_height,
            Some(gpui::px(TRAY_MENU_ROW_HEIGHT))
        );
        assert_eq!(compact_menu.panel_gap, Some(gpui::px(0.0)));
        let accent = theme.components.menu.resolve(&["accent".into()]);
        assert_eq!(
            accent.row_hover_bg,
            Some(ComponentColor::Role(Color::Accent))
        );
        assert_eq!(
            accent.row_hover_foreground,
            Some(ComponentColor::RoleForeground(Color::Accent))
        );
        assert_eq!(accent.panel_min_width, Some(gpui::px(MENU_MIN_WIDTH)));
        assert_eq!(accent.panel_max_height, Some(gpui::px(MENU_MAX_HEIGHT)));
        let missing = theme.components.button.resolve(&["does-not-exist".into()]);
        assert!(missing.style.is_none());
        let search = theme.components.text_field.resolve(&["search".into()]);
        assert_eq!(search.height, Some(gpui::px(32.0)));
        assert_eq!(search.padding_x, Some(gpui::px(10.0)));
        assert_eq!(search.text_size, Some(gpui::px(14.0)));
        let compact_field = theme.components.text_field.resolve(&["compact".into()]);
        assert_eq!(compact_field.height, Some(gpui::px(28.0)));
        let overlay = theme.components.button.resolve(&["overlay".into()]);
        assert_eq!(
            overlay.radius,
            Some(gpui::px(crate::ui::chrome::OVERLAY_BUTTON_RADIUS))
        );
        let settings_secondary = theme
            .components
            .button
            .resolve(&["settings-secondary".into()]);
        assert_eq!(
            settings_secondary.foreground,
            Some(ComponentColor::Foreground)
        );
        assert_eq!(
            settings_secondary.hover_foreground,
            Some(ComponentColor::Foreground)
        );
        assert_eq!(
            settings_secondary.pressed_foreground,
            Some(ComponentColor::Foreground)
        );
        let danger = theme.components.button.resolve(&["danger".into()]);
        assert_eq!(danger.variant, Some(Variant::Outline));
        assert_eq!(danger.foreground, Some(ComponentColor::Foreground));
        let danger_text = theme.components.button.resolve(&["danger-text".into()]);
        assert_eq!(
            danger_text.foreground,
            Some(ComponentColor::Literal(vars.danger_text))
        );
        assert_eq!(danger_text.hover_bg, None);
        let neutral_danger = theme
            .components
            .button
            .resolve(&["neutral".into(), "danger-text".into()]);
        assert_eq!(
            neutral_danger.foreground,
            Some(ComponentColor::Literal(vars.danger_text))
        );
        assert!(neutral_danger.hover_bg.is_some());
        let preview = theme.components.button.resolve(&["preview".into()]);
        assert_eq!(
            preview.radius,
            Some(gpui::px(crate::ui::chrome::PREVIEW_CONTROL / 2.0))
        );
    }

    #[test]
    fn poracode_recipes_apply_surface_radii_and_translucent_washes() {
        let preset = get_theme_preset(DEFAULT_THEME_ID);
        for (variant, mode, dark) in [
            (&preset.dark, crate::theme::presets::ThemeMode::Dark, true),
            (
                &preset.light,
                crate::theme::presets::ThemeMode::Light,
                false,
            ),
        ] {
            let vars = ThemeVars::resolve(variant, mode, false);
            let theme = to_herogpui(&vars, dark);

            let popover = theme.components.popover.resolve(&[]);
            assert_eq!(
                popover.radius,
                Some(gpui::px(crate::ui::chrome::POPOVER_RADIUS))
            );
            assert_eq!(
                popover.background,
                Some(ComponentColor::Literal(vars.popover_surface))
            );
            assert_eq!(theme.layout.overlay_hairline, None);

            let tooltip = theme.components.tooltip.resolve(&[]);
            assert_eq!(
                tooltip.radius,
                Some(gpui::px(crate::ui::chrome::POPOVER_RADIUS))
            );
            assert_eq!(
                tooltip.background,
                Some(ComponentColor::Literal(vars.popover_surface))
            );

            let menu = theme.components.menu.resolve(&[]);
            assert_eq!(
                menu.radius,
                Some(gpui::px(crate::ui::chrome::POPOVER_RADIUS))
            );
            let neutral_menu = theme.components.menu.resolve(&["neutral".into()]);
            assert_eq!(
                neutral_menu.row_hover_bg,
                Some(ComponentColor::Literal(vars.row_hover))
            );

            let select = theme.components.select.resolve(&[]);
            assert_eq!(
                select.radius,
                Some(gpui::px(crate::ui::chrome::POPOVER_RADIUS))
            );
            assert_eq!(select.variant, Some(FieldVariant::Primary));
            assert_eq!(
                select.row_hover_bg,
                Some(ComponentColor::Literal(vars.row_hover))
            );

            let tabs = theme.components.tabs.resolve(&[]);
            assert_eq!(tabs.indicator_shadow, Some(false));
            assert_eq!(tabs.hover_fill, Some(false));
            assert_eq!(tabs.list_bg, None);
            assert_eq!(tabs.indicator_bg, None);
            let segmented = theme.components.tabs.resolve(&["segmented".into()]);
            assert_eq!(segmented.hover_fill, Some(false));
            assert_eq!(
                segmented.radius,
                Some(gpui::px(crate::ui::chrome::RADIUS_3XL))
            );
            assert_eq!(segmented.list_bg, Some(ComponentColor::FieldBackground));
            assert_eq!(
                segmented.indicator_bg,
                Some(ComponentColor::Literal(vars.segment))
            );

            let wash_base = if dark {
                vars.foreground
            } else {
                gpui::hsla(0.0, 0.0, 0.0, 1.0)
            };
            let neutral = theme.components.button.resolve(&["neutral".into()]);
            assert_eq!(
                neutral.background,
                Some(ComponentColor::Literal(wash_base.opacity(if dark {
                    0.12
                } else {
                    0.11
                })))
            );
            assert_eq!(
                neutral.hover_bg,
                Some(ComponentColor::Literal(wash_base.opacity(if dark {
                    0.17
                } else {
                    0.16
                })))
            );
            assert_eq!(
                neutral.pressed_bg,
                Some(ComponentColor::Literal(wash_base.opacity(0.20)))
            );

            let ghost = theme.components.button.resolve(&["ghost".into()]);
            assert_eq!(ghost.background, None);
            assert_eq!(
                ghost.hover_bg,
                Some(ComponentColor::Literal(wash_base.opacity(if dark {
                    0.09
                } else {
                    0.08
                })))
            );
            assert_eq!(
                ghost.pressed_bg,
                Some(ComponentColor::Literal(wash_base.opacity(if dark {
                    0.13
                } else {
                    0.12
                })))
            );

            let muted = theme.components.button.resolve(&["muted".into()]);
            assert_eq!(muted.foreground, Some(ComponentColor::Muted));
            assert_eq!(muted.hover_foreground, Some(ComponentColor::Foreground));
            assert_eq!(muted.hover_bg, ghost.hover_bg);
            assert_eq!(muted.pressed_bg, ghost.pressed_bg);

            let overlay = theme.components.button.resolve(&["overlay".into()]);
            let overlay_hover = vars.foreground.opacity(if dark { 0.10 } else { 0.08 });
            let overlay_pressed = vars.foreground.opacity(if dark { 0.14 } else { 0.12 });
            assert_eq!(
                overlay.hover_bg,
                Some(ComponentColor::Literal(overlay_hover))
            );
            assert_eq!(
                overlay.pressed_bg,
                Some(ComponentColor::Literal(overlay_pressed))
            );
            let overlay_trigger = theme.components.button.resolve(&["overlay-trigger".into()]);
            assert_eq!(
                overlay_trigger.hover_bg,
                Some(ComponentColor::Literal(overlay_hover))
            );
            assert_eq!(
                overlay_trigger.pressed_bg,
                Some(ComponentColor::Literal(overlay_pressed))
            );
            assert!(overlay_hover.a < vars.row_active.a);

            let video_aspect = theme.components.button.resolve(&["video-aspect".into()]);
            assert_eq!(
                video_aspect.background,
                Some(ComponentColor::FieldBackground)
            );

            let field = theme.components.button.resolve(&["field".into()]);
            assert_eq!(field.background, Some(ComponentColor::FieldBackground));
            assert_eq!(field.foreground, Some(ComponentColor::FieldForeground));
        }
    }

    #[herogpui::test]
    fn hovered_dark_segmented_tab_never_paints_brighter_than_selected_tab(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::theme::color::{mix_srgb, relative_luminance, Srgba};
        use gpui::{
            div, point, Context, IntoElement, Modifiers, ParentElement, Render, Styled, Window,
        };
        use herogpui::components::{TabItem, Tabs, TabsVariant};
        use herogpui::test::TestWindowExt;

        struct TabHarness;

        impl Render for TabHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let vars = crate::theme::vars::active_theme(cx);
                let tabs = Tabs::new(
                    "dark-hover-tabs",
                    vec![
                        TabItem::new("direct", "Direct"),
                        TabItem::new("studio", "Studio"),
                    ],
                    "direct",
                )
                .variant(TabsVariant::Primary)
                .recipe("segmented")
                .selected_key("direct")
                .w(px(280.0));
                crate::ui::window_root::focus_root(
                    div()
                        .size_full()
                        .bg(vars.content_background)
                        .p(px(20.0))
                        .child(tabs),
                    window,
                    cx,
                )
            }
        }

        let (_view, cx) = herogpui::test::open_window(cx, |_, _| TabHarness);
        let vars = cx.update(|_, cx| {
            herogpui::init(cx);
            herogpui::theme::set_reduce_motion(true, cx);
            let vars = ThemeVars::for_preset(
                get_theme_preset(DEFAULT_THEME_ID),
                crate::theme::presets::ThemeMode::Dark,
                false,
            );
            herogpui::theme::set_theme(to_herogpui(&vars, true), cx);
            vars
        });
        cx.settle();
        cx.simulate_mouse_move(point(px(230.0), px(36.0)), None, Modifiers::none());
        cx.settle();

        let base = Srgba::from_hsla(vars.content_background);
        let tray = mix_srgb(
            Srgba::from_hsla(vars.field_background),
            base,
            vars.field_background.a,
        );
        let selected = mix_srgb(Srgba::from_hsla(vars.segment), tray, vars.segment.a);
        let selected_lum = relative_luminance(selected);

        cx.update(|window, _| {
            let scale = window.scale_factor();
            for quad in window.painted_quads() {
                let Some(bg) = quad.background.as_solid() else {
                    continue;
                };
                if bg.a <= 0.0 {
                    continue;
                }
                let bounds = quad.bounds;
                let left = bounds.left().0 / scale;
                let right = bounds.right().0 / scale;
                let top = bounds.top().0 / scale;
                let bottom = bounds.bottom().0 / scale;
                let width = bounds.size.width.0 / scale;
                let inside_studio = left <= 230.0
                    && right >= 230.0
                    && top <= 36.0
                    && bottom >= 36.0
                    && width < 200.0;
                if !inside_studio {
                    continue;
                }
                let blended = mix_srgb(Srgba::from_hsla(bg), tray, bg.a);
                let lum = relative_luminance(blended);
                assert!(
                    lum <= selected_lum + 1e-4,
                    "hovered tab painted brighter quad {bg:?} (lum {lum} > selected {selected_lum})"
                );
            }
        });
    }

    struct ColorProbe(std::rc::Rc<std::cell::Cell<gpui::Hsla>>);

    impl gpui::Element for ColorProbe {
        type RequestLayoutState = ();
        type PrepaintState = ();

        fn id(&self) -> Option<gpui::ElementId> {
            None
        }

        fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
            None
        }

        fn request_layout(
            &mut self,
            _id: Option<&gpui::GlobalElementId>,
            _inspector_id: Option<&gpui::InspectorElementId>,
            window: &mut gpui::Window,
            cx: &mut gpui::App,
        ) -> (gpui::LayoutId, ()) {
            self.0.set(window.text_style().color);
            (window.request_layout(gpui::Style::default(), [], cx), ())
        }

        fn prepaint(
            &mut self,
            _id: Option<&gpui::GlobalElementId>,
            _inspector_id: Option<&gpui::InspectorElementId>,
            _bounds: gpui::Bounds<gpui::Pixels>,
            _state: &mut (),
            _window: &mut gpui::Window,
            _cx: &mut gpui::App,
        ) {
        }

        fn paint(
            &mut self,
            _id: Option<&gpui::GlobalElementId>,
            _inspector_id: Option<&gpui::InspectorElementId>,
            _bounds: gpui::Bounds<gpui::Pixels>,
            _req: &mut (),
            _pre: &mut (),
            _window: &mut gpui::Window,
            _cx: &mut gpui::App,
        ) {
        }
    }

    #[herogpui::test]
    fn switching_tabs_clears_hover_text_color_on_previous_active_tab(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{
            div, point, Context, Hsla, IntoElement, Modifiers, MouseButton, ParentElement, Render,
            SharedString, Styled, Window,
        };
        use herogpui::components::{TabItem, Tabs, TabsVariant};
        use herogpui::test::TestWindowExt;
        use std::cell::Cell;
        use std::rc::Rc;

        struct SwitchTabsHarness {
            selected: SharedString,
            colors: [Rc<Cell<Hsla>>; 2],
        }

        impl Render for SwitchTabsHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let vars = crate::theme::vars::active_theme(cx);
                let tabs = Tabs::new(
                    "switch-hover-tabs",
                    vec![
                        TabItem::new("direct", "Direct")
                            .trigger(ColorProbe(self.colors[0].clone())),
                        TabItem::new("studio", "Studio")
                            .trigger(ColorProbe(self.colors[1].clone())),
                    ],
                    "direct",
                )
                .variant(TabsVariant::Primary)
                .recipe("segmented")
                .selected_key(self.selected.clone())
                .full_width(true)
                .w(px(280.0))
                .on_selection_change(cx.listener(
                    |this, key: &SharedString, _, cx| {
                        this.selected = key.clone();
                        cx.notify();
                    },
                ));
                crate::ui::window_root::focus_root(
                    div()
                        .size_full()
                        .bg(vars.content_background)
                        .p(px(20.0))
                        .child(tabs),
                    window,
                    cx,
                )
            }
        }

        let colors = [
            Rc::new(Cell::new(gpui::transparent_black())),
            Rc::new(Cell::new(gpui::transparent_black())),
        ];
        let (_view, cx) = herogpui::test::open_window(cx, {
            let colors = colors.clone();
            move |_, _| SwitchTabsHarness {
                selected: "direct".into(),
                colors,
            }
        });
        let vars = cx.update(|_, cx| {
            herogpui::init(cx);
            herogpui::theme::set_reduce_motion(true, cx);
            let vars = ThemeVars::for_preset(
                get_theme_preset(DEFAULT_THEME_ID),
                crate::theme::presets::ThemeMode::Dark,
                false,
            );
            herogpui::theme::set_theme(to_herogpui(&vars, true), cx);
            vars
        });
        cx.settle();
        assert_eq!(colors[0].get(), vars.foreground);
        assert_eq!(colors[1].get(), vars.muted_foreground);

        let direct_pt = point(px(90.0), px(36.0));
        let studio_pt = point(px(230.0), px(36.0));

        cx.simulate_mouse_move(studio_pt, None, Modifiers::none());
        cx.settle();
        assert_eq!(colors[1].get(), vars.foreground);

        cx.simulate_mouse_down(studio_pt, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(studio_pt, MouseButton::Left, Modifiers::none());
        cx.settle();
        assert_eq!(colors[0].get(), vars.muted_foreground);
        assert_eq!(colors[1].get(), vars.foreground);

        cx.simulate_mouse_move(direct_pt, None, Modifiers::none());
        cx.settle();
        assert_eq!(colors[0].get(), vars.foreground);

        cx.simulate_mouse_down(direct_pt, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(direct_pt, MouseButton::Left, Modifiers::none());
        cx.settle();
        assert_eq!(colors[0].get(), vars.foreground);
        assert_eq!(colors[1].get(), vars.muted_foreground);
    }

    #[herogpui::test]
    fn re_enabling_group_hover_after_leaving_group_keeps_resting_text_color(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{div, point, prelude::*, Context, Hsla, Modifiers, Render, Styled, Window};
        use herogpui::test::TestWindowExt;
        use std::cell::Cell;
        use std::rc::Rc;

        struct GroupHoverHarness {
            enabled: bool,
            color: Rc<Cell<Hsla>>,
            muted: Hsla,
            bright: Hsla,
        }

        impl Render for GroupHoverHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let bright = self.bright;
                crate::ui::window_root::focus_root(
                    div().group("hover-grp").w(px(80.0)).h(px(30.0)).child(
                        div()
                            .id("hover-grp-child")
                            .text_color(self.muted)
                            .when(self.enabled, |el| {
                                el.group_hover("hover-grp", move |style| style.text_color(bright))
                            })
                            .child(ColorProbe(self.color.clone())),
                    ),
                    window,
                    cx,
                )
            }
        }

        let muted = gpui::hsla(0.0, 0.0, 0.5, 1.0);
        let bright = gpui::hsla(0.0, 0.0, 1.0, 1.0);
        let color = Rc::new(Cell::new(muted));
        let (view, cx) = herogpui::test::open_window(cx, {
            let color = color.clone();
            move |_, _| GroupHoverHarness {
                enabled: true,
                color,
                muted,
                bright,
            }
        });
        cx.settle();
        assert_eq!(color.get(), muted);

        cx.simulate_mouse_move(point(px(20.0), px(15.0)), None, Modifiers::none());
        cx.settle();
        assert_eq!(color.get(), bright);

        cx.update(|_, cx| {
            view.update(cx, |this, cx| {
                this.enabled = false;
                cx.notify();
            });
        });
        cx.settle();
        assert_eq!(color.get(), muted);

        cx.simulate_mouse_move(point(px(200.0), px(15.0)), None, Modifiers::none());
        cx.settle();

        cx.update(|_, cx| {
            view.update(cx, |this, cx| {
                this.enabled = true;
                cx.notify();
            });
        });
        cx.settle();
        assert_eq!(color.get(), muted);
    }
}
