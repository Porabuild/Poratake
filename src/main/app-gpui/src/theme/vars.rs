use gpui::{App, Hsla};
use herogpui::gpui;

use crate::theme::color::{
    contrast_ratio, derive_muted_color, mix_parsed, mix_srgb, relative_luminance, Srgba,
};
use crate::theme::presets::{
    get_theme_preset, AppThemePreset, ThemeMode, ThemeVariant, DEFAULT_THEME_ID, DESTRUCTIVE,
};

const MUTED_BG_FLOOR: f32 = 4.5;
const MUTED_PANEL_FLOOR: f32 = 4.0;
const STATUS_TEXT_FLOOR: f32 = 4.5;
const MUTED_MIN_FRACTION: f32 = 0.30;
const MUTED_MAX_FRACTION: f32 = 0.85;
const PLACEHOLDER_FLOOR: f32 = 5.0;
const FIELD_TINT_DARK: f32 = 0.065;
const FIELD_TINT_LIGHT: f32 = 0.075;
const CONTENT_SURFACE_CONTRAST_FLOOR: f32 = 9.0;
#[cfg(test)]
const ACCENT_FOREGROUND_FLOOR: f32 = 4.5;

#[derive(Clone, Debug)]
pub struct ThemeVars {
    pub background: Hsla,
    pub foreground: Hsla,
    pub surface: Hsla,
    pub content_surface_fill: Hsla,
    pub surface_secondary: Hsla,
    pub surface_tertiary: Hsla,
    pub overlay: Hsla,
    pub muted: Hsla,
    pub scrollbar: Hsla,
    pub default: Hsla,
    pub accent: Hsla,
    pub accent_foreground: Hsla,
    pub accent_hover: Hsla,
    pub field_background: Hsla,
    pub field_foreground: Hsla,
    pub field_placeholder: Hsla,
    pub field_border: Hsla,
    pub segment: Hsla,
    pub border: Hsla,
    pub separator: Hsla,
    pub hairline_soft: Hsla,
    pub hairline: Hsla,
    pub hairline_strong: Hsla,
    pub popover_surface: Hsla,
    pub sidebar_background: Hsla,
    pub sidebar_row_hover: Hsla,
    pub sidebar_row_active: Hsla,
    pub content_background: Hsla,
    pub row_hover: Hsla,
    pub row_active: Hsla,
    pub popover: Hsla,
    pub popover_foreground: Hsla,
    pub primary: Hsla,
    pub primary_foreground: Hsla,
    pub muted_background: Hsla,
    pub muted_foreground: Hsla,
    pub ring: Hsla,
    pub destructive: Hsla,
    pub default_foreground: Hsla,
    pub danger: Hsla,
    pub danger_foreground: Hsla,
    pub danger_text: Hsla,
    pub success_text: Hsla,
}

impl Default for ThemeVars {
    fn default() -> Self {
        Self::resolve(
            &get_theme_preset(DEFAULT_THEME_ID).dark,
            ThemeMode::Dark,
            false,
        )
    }
}

impl ThemeVars {
    pub fn resolve(variant: &ThemeVariant, mode: ThemeMode, reduced_transparency: bool) -> Self {
        let dark = matches!(mode, ThemeMode::Dark);
        let bg_srgb = Srgba::parse(variant.bg);
        let surface_srgb = Srgba::parse(variant.surface);
        let fg_srgb = Srgba::parse(variant.fg);
        let accent_srgb = Srgba::parse(variant.accent);
        let accent_fg_srgb = Srgba::parse(variant.accent_fg);
        let border_anchor = Srgba::parse(variant.border);
        let sidebar_srgb = Srgba::parse(variant.sidebar);
        let content_srgb = variant.content.map(Srgba::parse).unwrap_or(bg_srgb);

        let tinted_panel = mix_srgb(fg_srgb, surface_srgb, if dark { 0.06 } else { 0.085 });
        let readable_panel =
            if contrast_ratio(fg_srgb, tinted_panel) >= CONTENT_SURFACE_CONTRAST_FLOOR {
                tinted_panel
            } else {
                surface_srgb
            };
        let content_surface_fill = if dark {
            mix_srgb(Srgba::from_hex("#000000"), readable_panel, 0.05)
        } else {
            readable_panel
        }
        .to_hsla();
        let content_surface_srgb = Srgba::from_hsla(content_surface_fill);

        let field_tint = if dark {
            FIELD_TINT_DARK
        } else {
            FIELD_TINT_LIGHT
        };
        let overlay_approx = mix_srgb(fg_srgb, surface_srgb, if dark { 0.02 } else { 0.07 });
        let muted_srgb = derive_muted_color(
            fg_srgb,
            &[
                (bg_srgb, MUTED_BG_FLOOR),
                (content_srgb, MUTED_BG_FLOOR),
                (surface_srgb, MUTED_PANEL_FLOOR),
                (content_surface_srgb, MUTED_BG_FLOOR),
                (sidebar_srgb, MUTED_PANEL_FLOOR),
            ],
            MUTED_MIN_FRACTION,
            MUTED_MAX_FRACTION,
        );
        let field_placeholder_srgb = derive_muted_color(
            fg_srgb,
            &[
                (
                    mix_srgb(fg_srgb, content_srgb, field_tint),
                    PLACEHOLDER_FLOOR,
                ),
                (
                    mix_srgb(fg_srgb, content_surface_srgb, field_tint),
                    PLACEHOLDER_FLOOR,
                ),
                (
                    mix_srgb(fg_srgb, overlay_approx, field_tint),
                    PLACEHOLDER_FLOOR,
                ),
                (content_surface_srgb, PLACEHOLDER_FLOOR),
            ],
            MUTED_MIN_FRACTION,
            1.0,
        );

        let field_border = if dark {
            mix_parsed(border_anchor, 84.0, fg_srgb).to_hsla()
        } else {
            mix_parsed(border_anchor, 72.0, surface_srgb).to_hsla()
        };
        let border_srgb = if dark {
            mix_parsed(border_anchor, 90.0, fg_srgb)
        } else {
            mix_parsed(border_anchor, 72.0, surface_srgb)
        };
        let border = border_srgb.to_hsla();

        let default_surface_srgb =
            mix_parsed(surface_srgb, if dark { 86.0 } else { 82.0 }, fg_srgb);
        let default_surface = default_surface_srgb.to_hsla();
        let accent_hover_target = if relative_luminance(accent_fg_srgb) > 0.5 {
            Srgba::from_hex("#000000")
        } else {
            Srgba::from_hex("#ffffff")
        };

        let snow = Srgba::parse("oklch(0.9911 0 0)");
        let eclipse = Srgba::parse("oklch(0.2103 0.0059 285.89)");
        let (default_foreground_srgb, danger_srgb) = if dark {
            (snow, Srgba::parse("oklch(0.6532 0.2328 25.74)"))
        } else {
            (eclipse, Srgba::parse("oklch(0.594 0.1967 24.63)"))
        };
        let danger_foreground = snow;
        let (danger_text, success_text) = if dark {
            ("#f87171", "#4ade80")
        } else {
            ("#b91c1c", "#166534")
        };
        let status_text = |hex| {
            readable_text_color(
                Srgba::from_hex(hex),
                fg_srgb,
                &[bg_srgb, content_srgb, content_surface_srgb, surface_srgb],
            )
            .to_hsla()
        };

        let background = bg_srgb.to_hsla();
        let foreground = fg_srgb.to_hsla();
        let surface = surface_srgb.to_hsla();
        let overlay = mix_parsed(surface_srgb, if dark { 98.0 } else { 93.0 }, fg_srgb).to_hsla();
        let muted = muted_srgb.to_hsla();
        let accent = accent_srgb.to_hsla();
        let accent_foreground = accent_fg_srgb.to_hsla();
        let sidebar_background = sidebar_srgb.to_hsla();
        let hairline_soft = foreground.opacity(0.03);
        let hairline = foreground.opacity(0.09);
        let hairline_strong = foreground.opacity(0.15);
        let popover_surface = match (reduced_transparency, dark) {
            (true, _) => overlay,
            (false, true) => overlay.opacity(0.94),
            (false, false) => overlay.opacity(0.96),
        };
        let sidebar_row_hover = foreground.opacity(if dark { 0.035 } else { 0.06 });
        let sidebar_row_active = if dark {
            let minimum = mix_srgb(fg_srgb, sidebar_srgb, 0.075);
            if contrast_ratio(sidebar_srgb, content_surface_srgb)
                >= contrast_ratio(sidebar_srgb, minimum)
            {
                content_surface_fill
            } else {
                minimum.to_hsla()
            }
        } else {
            foreground.opacity(0.11)
        };
        let row_active = foreground.opacity(if dark { 0.18 } else { 0.11 });
        let segment = if dark { row_active } else { gpui::white() };

        Self {
            background,
            foreground,
            surface,
            content_surface_fill,
            surface_secondary: mix_parsed(surface_srgb, 92.0, fg_srgb).to_hsla(),
            surface_tertiary: mix_parsed(surface_srgb, 85.0, fg_srgb).to_hsla(),
            overlay,
            muted,
            scrollbar: muted.opacity(0.60),
            default: default_surface,
            accent,
            accent_foreground,
            accent_hover: mix_parsed(accent_srgb, 90.0, accent_hover_target).to_hsla(),
            field_background: foreground.opacity(field_tint),
            field_foreground: foreground,
            field_placeholder: field_placeholder_srgb.to_hsla(),
            field_border,
            segment,
            border,
            separator: foreground.opacity(0.06),
            hairline_soft,
            hairline,
            hairline_strong,
            popover_surface,
            sidebar_background,
            sidebar_row_hover,
            sidebar_row_active,
            content_background: content_srgb.to_hsla(),
            row_hover: foreground.opacity(0.06),
            row_active,
            popover: overlay,
            popover_foreground: foreground,
            primary: accent,
            primary_foreground: accent_foreground,
            muted_background: content_surface_fill,
            muted_foreground: muted,
            ring: accent.opacity(0.52),
            destructive: Srgba::parse(DESTRUCTIVE).to_hsla(),
            default_foreground: default_foreground_srgb.to_hsla(),
            danger: danger_srgb.to_hsla(),
            danger_foreground: danger_foreground.to_hsla(),
            danger_text: status_text(danger_text),
            success_text: status_text(success_text),
        }
    }

    pub fn for_preset(
        preset: &AppThemePreset,
        mode: ThemeMode,
        reduced_transparency: bool,
    ) -> Self {
        let variant = match mode {
            ThemeMode::Light => &preset.light,
            _ => &preset.dark,
        };
        Self::resolve(variant, mode, reduced_transparency)
    }
}

fn readable_text_color(color: Srgba, foreground: Srgba, backgrounds: &[Srgba]) -> Srgba {
    const MIX_STEPS: u8 = 20;
    (0..=MIX_STEPS)
        .map(|step| mix_srgb(foreground, color, f32::from(step) / f32::from(MIX_STEPS)))
        .find(|candidate| {
            backgrounds
                .iter()
                .all(|background| contrast_ratio(*candidate, *background) >= STATUS_TEXT_FLOOR)
        })
        .unwrap_or(foreground)
}

pub struct ActiveTheme(ThemeVars);

impl gpui::Global for ActiveTheme {}

struct ActiveMode(ThemeMode);

impl gpui::Global for ActiveMode {}

struct ActiveReducedTransparency(bool);

impl gpui::Global for ActiveReducedTransparency {}

pub fn init_theme(cx: &mut App, appearance_mode: ThemeMode, theme_id: &str) {
    let reduced_transparency = crate::system::reduced_transparency::enabled();
    install_theme(cx, appearance_mode, theme_id, reduced_transparency);
}

fn install_theme(
    cx: &mut App,
    appearance_mode: ThemeMode,
    theme_id: &str,
    reduced_transparency: bool,
) {
    let preset = get_theme_preset(theme_id);
    let vars = ThemeVars::for_preset(preset, appearance_mode, reduced_transparency);
    cx.set_global(ActiveTheme(vars.clone()));
    cx.set_global(ActiveMode(appearance_mode));
    cx.set_global(ActiveReducedTransparency(reduced_transparency));
    let dark = matches!(appearance_mode, ThemeMode::Dark);
    herogpui::theme::set_theme(super::bridge::to_herogpui(&vars, dark), cx);
}

pub fn update_theme(cx: &mut App, appearance_mode: ThemeMode, theme_id: &str) {
    init_theme(cx, appearance_mode, theme_id);
    cx.refresh_windows();
}

pub fn sync_reduced_transparency(cx: &mut App, theme_id: &str, reduced_transparency: bool) {
    let applied = cx
        .try_global::<ActiveReducedTransparency>()
        .is_some_and(|active| active.0);
    if applied == reduced_transparency {
        return;
    }
    install_theme(cx, active_mode(cx), theme_id, reduced_transparency);
    cx.refresh_windows();
}

pub fn active_theme(cx: &App) -> ThemeVars {
    cx.try_global::<ActiveTheme>()
        .map(|theme| theme.0.clone())
        .unwrap_or_default()
}

pub fn active_mode(cx: &App) -> ThemeMode {
    cx.try_global::<ActiveMode>()
        .map(|mode| mode.0)
        .unwrap_or(ThemeMode::Dark)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SELECTED_TAB_FLOOR: f32 = 1.1;
    use crate::theme::color::{
        contrast_ratio, derive_muted_color, mix_parsed, mix_srgb, relative_luminance, Srgba,
    };
    use crate::theme::presets::{
        get_theme_preset, ThemeMode, ThemeVariant, APP_THEME_PRESETS, DEFAULT_THEME_ID,
    };

    fn assert_apply_variant(preset_id: &str, variant: &ThemeVariant, mode: ThemeMode) {
        let vars = ThemeVars::resolve(variant, mode, false);
        let dark = matches!(mode, ThemeMode::Dark);
        let bg_srgb = Srgba::parse(variant.bg);
        let surface_srgb = Srgba::parse(variant.surface);
        let fg_srgb = Srgba::parse(variant.fg);
        let sidebar_srgb = Srgba::parse(variant.sidebar);
        let content_srgb = variant.content.map(Srgba::parse).unwrap_or(bg_srgb);
        let content_surface_srgb = Srgba::from_hsla(vars.content_surface_fill);
        let muted_srgb = Srgba::from_hsla(vars.muted);
        let placeholder_srgb = Srgba::from_hsla(vars.field_placeholder);
        let field_tint = if dark {
            FIELD_TINT_DARK
        } else {
            FIELD_TINT_LIGHT
        };

        assert_eq!(vars.background, bg_srgb.to_hsla(), "{preset_id} background");
        assert_eq!(vars.foreground, fg_srgb.to_hsla(), "{preset_id} foreground");
        assert_eq!(vars.surface, surface_srgb.to_hsla(), "{preset_id} surface");
        assert_eq!(
            vars.surface_secondary,
            mix_parsed(surface_srgb, 92.0, fg_srgb).to_hsla(),
            "{preset_id} surface-secondary"
        );
        assert_eq!(
            vars.surface_tertiary,
            mix_parsed(surface_srgb, 85.0, fg_srgb).to_hsla(),
            "{preset_id} surface-tertiary"
        );
        let expected_overlay =
            mix_parsed(surface_srgb, if dark { 98.0 } else { 93.0 }, fg_srgb).to_hsla();
        assert_eq!(vars.overlay, expected_overlay, "{preset_id} overlay");
        assert_eq!(vars.popover, expected_overlay, "{preset_id} popover");
        assert_eq!(
            vars.popover_surface,
            expected_overlay.opacity(if dark { 0.94 } else { 0.96 }),
            "{preset_id} popover-surface"
        );
        assert_eq!(
            ThemeVars::resolve(variant, mode, true).popover_surface,
            expected_overlay,
            "{preset_id} reduced-transparency popover-surface"
        );
        assert_eq!(
            vars.default,
            mix_parsed(surface_srgb, if dark { 86.0 } else { 82.0 }, fg_srgb).to_hsla(),
            "{preset_id} default"
        );
        assert_eq!(
            vars.field_background,
            vars.foreground.opacity(field_tint),
            "{preset_id} field-background"
        );
        assert_eq!(
            vars.field_foreground, vars.foreground,
            "{preset_id} field-foreground"
        );
        assert_eq!(
            vars.hairline_soft,
            vars.foreground.opacity(0.03),
            "{preset_id} hairline-soft"
        );
        assert_eq!(
            vars.hairline,
            vars.foreground.opacity(0.09),
            "{preset_id} hairline"
        );
        assert_eq!(
            vars.hairline_strong,
            vars.foreground.opacity(0.15),
            "{preset_id} hairline-strong"
        );
        assert_eq!(
            vars.separator,
            vars.foreground.opacity(0.06),
            "{preset_id} separator"
        );
        assert_eq!(
            vars.row_hover,
            vars.foreground.opacity(0.06),
            "{preset_id} row-hover"
        );
        assert_eq!(
            vars.row_active,
            vars.foreground.opacity(if dark { 0.18 } else { 0.11 }),
            "{preset_id} row-active"
        );
        assert_eq!(
            vars.sidebar_row_hover,
            vars.foreground.opacity(if dark { 0.035 } else { 0.06 }),
            "{preset_id} sidebar-row-hover"
        );
        let expected_sidebar_active = if dark {
            let minimum = mix_srgb(fg_srgb, sidebar_srgb, 0.075);
            if contrast_ratio(sidebar_srgb, content_surface_srgb)
                >= contrast_ratio(sidebar_srgb, minimum)
            {
                vars.content_surface_fill
            } else {
                minimum.to_hsla()
            }
        } else {
            vars.foreground.opacity(0.11)
        };
        assert_eq!(
            vars.sidebar_row_active, expected_sidebar_active,
            "{preset_id} sidebar-row-active"
        );
        assert_eq!(
            vars.muted_background, vars.content_surface_fill,
            "{preset_id} muted-background"
        );
        assert_eq!(
            vars.muted_foreground, vars.muted,
            "{preset_id} muted-foreground"
        );
        assert_eq!(
            vars.scrollbar,
            vars.muted.opacity(0.60),
            "{preset_id} scrollbar"
        );
        let expected_segment = if dark { vars.row_active } else { gpui::white() };
        assert_eq!(vars.segment, expected_segment, "{preset_id} segment");

        for (role, color) in [("danger", vars.danger_text), ("success", vars.success_text)] {
            for background in [bg_srgb, content_srgb, content_surface_srgb, surface_srgb] {
                let ratio = contrast_ratio(Srgba::from_hsla(color), background);
                assert!(
                    ratio >= STATUS_TEXT_FLOOR,
                    "{preset_id} {mode:?} {role} text: {ratio}"
                );
            }
        }
        assert!(
            contrast_ratio(muted_srgb, bg_srgb) >= MUTED_BG_FLOOR - 1e-3,
            "{preset_id} {mode:?} muted/bg contrast"
        );
        assert!(
            contrast_ratio(muted_srgb, content_srgb) >= MUTED_BG_FLOOR - 1e-3,
            "{preset_id} {mode:?} muted/content contrast"
        );
        assert!(
            contrast_ratio(muted_srgb, content_surface_srgb) >= MUTED_BG_FLOOR - 1e-3,
            "{preset_id} {mode:?} muted/content-surface contrast"
        );
        assert!(
            contrast_ratio(muted_srgb, surface_srgb) >= MUTED_PANEL_FLOOR - 1e-3,
            "{preset_id} {mode:?} muted/surface contrast"
        );
        assert!(
            contrast_ratio(muted_srgb, sidebar_srgb) >= MUTED_PANEL_FLOOR - 1e-3,
            "{preset_id} {mode:?} muted/sidebar contrast"
        );
        assert!(
            contrast_ratio(fg_srgb, muted_srgb) >= 1.9,
            "{preset_id} {mode:?} fg/muted visual hierarchy gap"
        );

        assert!(
            contrast_ratio(
                Srgba::parse(variant.accent),
                Srgba::parse(variant.accent_fg)
            ) >= ACCENT_FOREGROUND_FLOOR,
            "{preset_id} {mode:?} accent/accent-foreground contrast"
        );

        let field_on_content = mix_srgb(fg_srgb, content_srgb, field_tint);
        let field_on_panel = mix_srgb(fg_srgb, content_surface_srgb, field_tint);
        let field_on_surface = mix_srgb(fg_srgb, surface_srgb, field_tint);
        for (name, bg) in [
            ("field-content", field_on_content),
            ("field-panel", field_on_panel),
            ("field-surface", field_on_surface),
            ("content-surface", content_surface_srgb),
        ] {
            assert!(
                contrast_ratio(placeholder_srgb, bg) >= MUTED_BG_FLOOR - 1e-3,
                "{preset_id} {mode:?} placeholder/{name} contrast"
            );
        }

        let surf_lum = relative_luminance(surface_srgb);
        let sec_lum = relative_luminance(Srgba::from_hsla(vars.surface_secondary));
        let tert_lum = relative_luminance(Srgba::from_hsla(vars.surface_tertiary));
        if dark {
            assert!(
                tert_lum > sec_lum && sec_lum > surf_lum,
                "{preset_id} dark surfaces must step lighter toward foreground"
            );
        } else {
            assert!(
                tert_lum < sec_lum && sec_lum < surf_lum,
                "{preset_id} light surfaces must step darker toward foreground"
            );
        }
    }

    #[test]
    fn resolve_satisfies_poracode_tokens_and_wcag_contrast_for_every_preset() {
        for preset in APP_THEME_PRESETS {
            assert_apply_variant(preset.id, &preset.light, ThemeMode::Light);
            assert_apply_variant(preset.id, &preset.dark, ThemeMode::Dark);
            assert_eq!(
                ThemeVars::for_preset(preset, ThemeMode::Light, false).background,
                Srgba::parse(preset.light.bg).to_hsla()
            );
            assert_eq!(
                ThemeVars::for_preset(preset, ThemeMode::Dark, false).accent,
                Srgba::parse(preset.dark.accent).to_hsla()
            );
        }
        assert_eq!(APP_THEME_PRESETS.len(), 13);
        assert_eq!(APP_THEME_PRESETS[0].id, DEFAULT_THEME_ID);
        assert_eq!(get_theme_preset("missing").id, DEFAULT_THEME_ID);
    }

    #[herogpui::test]
    fn changing_reduced_transparency_rebuilds_the_active_theme(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            herogpui::init(cx);
            install_theme(cx, ThemeMode::Light, "nord", false);
            let translucent = active_theme(cx);
            assert_eq!(
                translucent.popover_surface,
                translucent.overlay.opacity(0.96)
            );

            sync_reduced_transparency(cx, "nord", true);
            let opaque = active_theme(cx);
            assert_eq!(opaque.popover_surface, translucent.overlay);
            assert_eq!(opaque.accent, translucent.accent);
            assert_eq!(active_mode(cx), ThemeMode::Light);

            sync_reduced_transparency(cx, "nord", false);
            assert_eq!(
                active_theme(cx).popover_surface,
                translucent.popover_surface
            );
        });
    }

    #[test]
    fn default_poracode_content_surface_fill_matches_poracode_reference() {
        let preset = get_theme_preset(DEFAULT_THEME_ID);
        let dark = ThemeVars::resolve(&preset.dark, ThemeMode::Dark, false);
        assert_eq!(
            dark.content_surface_fill,
            Srgba::from_hex("#1b1b20").to_hsla()
        );
        let light = ThemeVars::resolve(&preset.light, ThemeMode::Light, false);
        let light_panel = Srgba::from_hsla(light.content_surface_fill);
        let reference_light = Srgba::from_hex("#e7e7e9");
        assert!((light_panel.r - reference_light.r).abs() <= 1.0 / 255.0 + 1e-4);
        assert!((light_panel.g - reference_light.g).abs() <= 1.0 / 255.0 + 1e-4);
        assert!((light_panel.b - reference_light.b).abs() <= 1.0 / 255.0 + 1e-4);
    }

    #[test]
    fn muted_derivation_matches_direct_color_math() {
        let preset = get_theme_preset(DEFAULT_THEME_ID);
        let dark = ThemeVars::resolve(&preset.dark, ThemeMode::Dark, false);
        let expected = derive_muted_color(
            Srgba::parse(preset.dark.fg),
            &[
                (Srgba::parse(preset.dark.bg), MUTED_BG_FLOOR),
                (Srgba::parse(preset.dark.content.unwrap()), MUTED_BG_FLOOR),
                (Srgba::parse(preset.dark.surface), MUTED_PANEL_FLOOR),
                (Srgba::from_hex("#1b1b20"), MUTED_BG_FLOOR),
                (Srgba::parse(preset.dark.sidebar), MUTED_PANEL_FLOOR),
            ],
            MUTED_MIN_FRACTION,
            MUTED_MAX_FRACTION,
        );
        assert_eq!(dark.muted, expected.to_hsla());
    }

    #[test]
    fn theme_preset_catalog_matches_poracode() {
        let default = get_theme_preset("default");
        assert_eq!(default.label, "Poracode");
        assert_eq!(default.light.bg, "#f1f1f4");
        assert_eq!(default.light.surface, "#fafafb");
        assert_eq!(default.light.fg, "#18181b");
        assert_eq!(default.light.accent, "#5f6cd9");
        assert_eq!(default.light.accent_fg, "#ffffff");
        assert_eq!(default.light.border, "#cacace");
        assert_eq!(default.light.sidebar, "#ececef");
        assert_eq!(default.light.content, Some("#f6f6f9"));
        assert_eq!(default.dark.bg, "#070709");
        assert_eq!(default.dark.surface, "#0e0e14");
        assert_eq!(default.dark.fg, "#fafafa");
        assert_eq!(default.dark.accent, "#8892ef");
        assert_eq!(default.dark.accent_fg, "#0a0a12");
        assert_eq!(default.dark.border, "#24242e");
        assert_eq!(default.dark.sidebar, "#0e0e14");
        assert_eq!(default.dark.content, Some("#0b0b11"));
        assert_eq!(
            get_theme_preset("poracode-legacy").light.accent_fg,
            "#000000"
        );
        let ids: Vec<&str> = APP_THEME_PRESETS.iter().map(|preset| preset.id).collect();
        assert_eq!(
            ids,
            vec![
                "default",
                "poracode-legacy",
                "catppuccin",
                "github",
                "one",
                "dracula",
                "nord",
                "tokyo-night",
                "gruvbox",
                "solarized",
                "rose-pine",
                "everforest",
                "monokai",
            ]
        );
    }

    #[test]
    fn selected_tab_stands_out_from_its_tray_on_every_surface() {
        let over = |top: Hsla, below: Srgba| mix_srgb(Srgba::from_hsla(top), below, top.a);
        for preset in APP_THEME_PRESETS {
            for (variant, mode) in [
                (&preset.dark, ThemeMode::Dark),
                (&preset.light, ThemeMode::Light),
            ] {
                let vars = ThemeVars::resolve(variant, mode, false);
                for surface in [
                    vars.overlay,
                    vars.content_background,
                    vars.muted_background,
                    vars.background,
                ] {
                    let tray = over(vars.field_background, Srgba::from_hsla(surface));
                    let ratio = contrast_ratio(over(vars.segment, tray), tray);
                    assert!(
                        ratio >= SELECTED_TAB_FLOOR,
                        "{} {mode:?} over {surface:?}: {ratio}",
                        preset.id
                    );
                }
            }
        }
    }

    #[test]
    fn overlay_prompts_stay_readable_over_any_screen_content() {
        use crate::ui::chrome::{OVERLAY_PROMPT_FILL, OVERLAY_PROMPT_MUTED};

        for preset in APP_THEME_PRESETS {
            for (variant, mode) in [
                (&preset.dark, ThemeMode::Dark),
                (&preset.light, ThemeMode::Light),
            ] {
                let vars = ThemeVars::resolve(variant, mode, false);
                let background = Srgba::from_hsla(vars.background);
                let foreground = Srgba::from_hsla(vars.foreground);
                for screen in ["#000000", "#ffffff"].map(Srgba::parse) {
                    let pill = mix_srgb(background, screen, OVERLAY_PROMPT_FILL);
                    let muted = mix_srgb(foreground, pill, OVERLAY_PROMPT_MUTED);
                    let ratio = contrast_ratio(muted, pill);
                    assert!(
                        ratio >= 4.5,
                        "{} {mode:?} over {screen:?}: {ratio}",
                        preset.id
                    );
                }
            }
        }
    }

    #[test]
    fn active_states_exceed_hover_and_segment_stays_above_hover_on_every_preset() {
        let over = |top: Hsla, below: Srgba| mix_srgb(Srgba::from_hsla(top), below, top.a);
        for preset in APP_THEME_PRESETS {
            for (variant, mode, dark) in [
                (&preset.dark, ThemeMode::Dark, true),
                (&preset.light, ThemeMode::Light, false),
            ] {
                let vars = ThemeVars::resolve(variant, mode, false);
                let sidebar = Srgba::from_hsla(vars.sidebar_background);
                let sidebar_active_contrast =
                    contrast_ratio(over(vars.sidebar_row_active, sidebar), sidebar);
                let sidebar_hover_contrast =
                    contrast_ratio(over(vars.sidebar_row_hover, sidebar), sidebar);
                assert!(
                    sidebar_active_contrast > sidebar_hover_contrast,
                    "{} {mode:?} sidebar active ({sidebar_active_contrast}) <= hover ({sidebar_hover_contrast})",
                    preset.id
                );
                for surface in [
                    vars.background,
                    vars.content_background,
                    vars.content_surface_fill,
                    vars.surface,
                    vars.overlay,
                ] {
                    let base = Srgba::from_hsla(surface);
                    let active_contrast = contrast_ratio(over(vars.row_active, base), base);
                    let hover_contrast = contrast_ratio(over(vars.row_hover, base), base);
                    assert!(
                        active_contrast > hover_contrast,
                        "{} {mode:?} row active ({active_contrast}) <= hover ({hover_contrast})",
                        preset.id
                    );
                    if dark {
                        let tray = over(vars.field_background, base);
                        let segment_lum = relative_luminance(over(vars.segment, tray));
                        let hover_lum = relative_luminance(over(vars.row_hover, tray));
                        assert!(
                            segment_lum > hover_lum,
                            "{} {mode:?} segment ({segment_lum}) <= hover ({hover_lum})",
                            preset.id
                        );
                    }
                }
            }
        }
    }
}
