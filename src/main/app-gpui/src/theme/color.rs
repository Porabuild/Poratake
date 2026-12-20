use gpui::{rgba, Hsla};
use herogpui::gpui;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Srgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Srgba {
    pub const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    pub fn from_hex(hex: &str) -> Self {
        let hex = hex.trim();
        let hex = hex.strip_prefix('#').unwrap_or(hex);
        let (r, g, b, a) = match hex.len() {
            6 => (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
                Ok(255u8),
            ),
            8 => (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
                u8::from_str_radix(&hex[6..8], 16),
            ),
            _ => (Ok(0u8), Ok(0u8), Ok(0u8), Ok(255u8)),
        };
        let u = |v: Result<u8, _>| v.unwrap_or(0) as f32 / 255.0;
        Self {
            r: u(r),
            g: u(g),
            b: u(b),
            a: u(a),
        }
    }

    fn to_oklab(self) -> Oklab {
        let lr = srgb_to_linear(self.r);
        let lg = srgb_to_linear(self.g);
        let lb = srgb_to_linear(self.b);

        let l = 0.412_221_46 * lr + 0.536_332_55 * lg + 0.051_445_995 * lb;
        let m = 0.211_903_5 * lr + 0.680_699_5 * lg + 0.107_396_96 * lb;
        let s = 0.088_302_46 * lr + 0.281_718_85 * lg + 0.629_978_7 * lb;

        let l_ = cbrt(l);
        let m_ = cbrt(m);
        let s_ = cbrt(s);

        Oklab {
            lightness: 0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
            a: 1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
            b: 0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
            alpha: self.a,
        }
    }

    fn from_oklab(oklab: Oklab) -> Self {
        let (r, g, b) = gamut_map_oklab(oklab);
        Self {
            r,
            g,
            b,
            a: oklab.alpha.clamp(0.0, 1.0),
        }
    }

    pub fn parse(value: &str) -> Self {
        let value = value.trim();
        if value.starts_with('#') {
            return Self::from_hex(value);
        }
        if let Some(rest) = value.strip_prefix("oklch(") {
            return Self::from_oklch_str(rest.trim_end_matches(')'));
        }
        if value.starts_with("rgb") {
            return Self::from_rgb_str(value);
        }
        match value {
            "white" => Self::from_hex("#ffffff"),
            "black" => Self::from_hex("#000000"),
            "transparent" | "none" => Self::TRANSPARENT,
            _ => Self::from_hex("#000000"),
        }
    }

    /// `rgb(r g b)` / `rgba(r, g, b, a)`, with channels in 0-255 and alpha as a
    /// fraction — the shape `TEXT_BG_COLOR` and the cursor highlight use.
    fn from_rgb_str(value: &str) -> Self {
        let body = value
            .split_once('(')
            .map(|(_, rest)| rest.trim_end_matches(')'))
            .unwrap_or_default();
        let parts: Vec<f32> = body
            .split([',', '/', ' '])
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse().ok())
            .collect();
        if parts.len() < 3 {
            return Self::from_hex("#000000");
        }
        Self {
            r: (parts[0] / 255.0).clamp(0.0, 1.0),
            g: (parts[1] / 255.0).clamp(0.0, 1.0),
            b: (parts[2] / 255.0).clamp(0.0, 1.0),
            a: parts.get(3).copied().unwrap_or(1.0).clamp(0.0, 1.0),
        }
    }

    fn from_oklch_str(body: &str) -> Self {
        let body = body.split('/').map(str::trim).collect::<Vec<_>>();
        let tokens: Vec<&str> = body[0].split_whitespace().collect();
        if tokens.len() < 3 {
            return Self::from_hex("#000000");
        }
        let (Some(lightness), Some(chroma), Some(hue)) = (
            oklch_component(tokens[0], 1.0),
            oklch_component(tokens[1], OKLCH_CHROMA_REFERENCE),
            oklch_component(tokens[2], 1.0),
        ) else {
            return Self::from_hex("#000000");
        };
        let alpha = body
            .get(1)
            .and_then(|token| oklch_component(token, 1.0))
            .unwrap_or(1.0);
        Self::from_oklch(lightness, chroma, hue, alpha)
    }

    pub fn from_oklch(lightness: f32, chroma: f32, hue_degrees: f32, alpha: f32) -> Self {
        let radians = hue_degrees.to_radians();
        let oklab = Oklab {
            lightness,
            a: chroma * radians.cos(),
            b: chroma * radians.sin(),
            alpha,
        };
        Self::from_oklab(oklab)
    }

    pub fn to_gpui_rgb(self) -> gpui::Rgba {
        rgba(
            ((self.r * 255.0).round() as u32) << 24
                | ((self.g * 255.0).round() as u32) << 16
                | ((self.b * 255.0).round() as u32) << 8
                | (self.a * 255.0).round() as u32,
        )
    }

    pub fn to_hsla(self) -> Hsla {
        self.to_gpui_rgb().into()
    }

    pub fn from_hsla(color: Hsla) -> Self {
        let rgba: gpui::Rgba = color.into();
        Self {
            r: rgba.r,
            g: rgba.g,
            b: rgba.b,
            a: rgba.a,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Oklab {
    lightness: f32,
    a: f32,
    b: f32,
    alpha: f32,
}

fn oklch_component(token: &str, percentage_reference: f32) -> Option<f32> {
    if token.eq_ignore_ascii_case("none") {
        return Some(0.0);
    }
    match token.strip_suffix('%') {
        Some(value) => value
            .parse::<f32>()
            .ok()
            .map(|value| value / 100.0 * percentage_reference),
        None => token.parse::<f32>().ok(),
    }
}

const OKLCH_CHROMA_REFERENCE: f32 = 0.4;
const GAMUT_JND: f32 = 0.02;
const GAMUT_EPSILON: f32 = 0.0001;
const GAMUT_SLACK: f32 = 1e-5;

fn oklab_to_srgb(oklab: Oklab) -> (f32, f32, f32) {
    let l_ = oklab.lightness + 0.396_337_78 * oklab.a + 0.215_803_76 * oklab.b;
    let m_ = oklab.lightness - 0.105_561_346 * oklab.a - 0.063_854_17 * oklab.b;
    let s_ = oklab.lightness - 0.089_484_18 * oklab.a - 1.291_485_5 * oklab.b;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    (
        linear_to_srgb(4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s),
        linear_to_srgb(-1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s),
        linear_to_srgb(-0.0041960863 * l - 0.703_418_6 * m + 1.707_614_7 * s),
    )
}

fn in_srgb_gamut(channels: (f32, f32, f32)) -> bool {
    let inside = |value: f32| (-GAMUT_SLACK..=1.0 + GAMUT_SLACK).contains(&value);
    inside(channels.0) && inside(channels.1) && inside(channels.2)
}

fn clip_srgb(channels: (f32, f32, f32)) -> (f32, f32, f32) {
    (
        channels.0.clamp(0.0, 1.0),
        channels.1.clamp(0.0, 1.0),
        channels.2.clamp(0.0, 1.0),
    )
}

fn delta_eok(first: Oklab, second: Oklab) -> f32 {
    let lightness = first.lightness - second.lightness;
    let a = first.a - second.a;
    let b = first.b - second.b;
    (lightness * lightness + a * a + b * b).sqrt()
}

fn gamut_map_oklab(oklab: Oklab) -> (f32, f32, f32) {
    let channels = oklab_to_srgb(oklab);
    if in_srgb_gamut(channels) {
        return clip_srgb(channels);
    }
    if oklab.lightness >= 1.0 {
        return (1.0, 1.0, 1.0);
    }
    if oklab.lightness <= 0.0 {
        return (0.0, 0.0, 0.0);
    }

    let chroma = oklab.a.hypot(oklab.b);
    let hue = oklab.b.atan2(oklab.a);
    let at_chroma = |chroma: f32| Oklab {
        lightness: oklab.lightness,
        a: chroma * hue.cos(),
        b: chroma * hue.sin(),
        alpha: oklab.alpha,
    };
    let mut low = 0.0;
    let mut high = chroma;
    while high - low > GAMUT_EPSILON {
        let mid = (low + high) / 2.0;
        let candidate = at_chroma(mid);
        let channels = oklab_to_srgb(candidate);
        if in_srgb_gamut(channels) {
            low = mid;
            continue;
        }
        let clipped = clip_srgb(channels);
        let clipped_oklab = Srgba {
            r: clipped.0,
            g: clipped.1,
            b: clipped.2,
            a: 1.0,
        }
        .to_oklab();
        if delta_eok(clipped_oklab, candidate) < GAMUT_JND {
            return clipped;
        }
        high = mid;
    }
    clip_srgb(oklab_to_srgb(at_chroma(low)))
}

fn cbrt(v: f32) -> f32 {
    if v >= 0.0 {
        v.cbrt()
    } else {
        -(-v).cbrt()
    }
}

fn srgb_to_linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(channel: f32) -> f32 {
    if channel <= 0.0031308 {
        channel * 12.92
    } else {
        1.055 * channel.powf(1.0 / 2.4) - 0.055
    }
}

/// Replicates CSS `color-mix(in oklab, colorA p%, colorB)` for two
/// already-parsed colors.
pub fn mix_parsed(color_a: Srgba, percentage: f32, color_b: Srgba) -> Srgba {
    mix_parsed_weights(color_a, percentage, color_b, 100.0 - percentage)
}

/// Replicates CSS `color-mix(in oklab, colorA a%, colorB b%)`, where the two
/// percentages need not sum to 100 — CSS normalizes them, which is how tokens
/// like `--field-hover` (`X 90%, Y 2%`) resolve.
pub fn mix_parsed_weights(
    color_a: Srgba,
    percentage_a: f32,
    color_b: Srgba,
    percentage_b: f32,
) -> Srgba {
    let w1_raw = percentage_a / 100.0;
    let w2_raw = percentage_b / 100.0;
    let sum = w1_raw + w2_raw;
    let normalize = if sum <= f32::EPSILON { 0.0 } else { 1.0 / sum };
    let w1 = w1_raw * normalize;
    let w2 = w2_raw * normalize;

    let lab_a = color_a.to_oklab();
    let lab_b = color_b.to_oklab();

    // Premultiplied interpolation.
    let pm_l = lab_a.lightness * lab_a.alpha * w1 + lab_b.lightness * lab_b.alpha * w2;
    let pm_a = lab_a.a * lab_a.alpha * w1 + lab_b.a * lab_b.alpha * w2;
    let pm_b = lab_a.b * lab_a.alpha * w1 + lab_b.b * lab_b.alpha * w2;
    let out_alpha = lab_a.alpha * w1 + lab_b.alpha * w2;

    let mixed = if out_alpha <= f32::EPSILON {
        Oklab {
            lightness: 0.0,
            a: 0.0,
            b: 0.0,
            alpha: 0.0,
        }
    } else {
        Oklab {
            lightness: pm_l / out_alpha,
            a: pm_a / out_alpha,
            b: pm_b / out_alpha,
            alpha: out_alpha,
        }
    };

    Srgba::from_oklab(mixed)
}

pub fn mix_hsla(color_a: gpui::Hsla, percentage: f32, color_b: gpui::Hsla) -> gpui::Hsla {
    mix_parsed(
        Srgba::from_hsla(color_a),
        percentage,
        Srgba::from_hsla(color_b),
    )
    .to_hsla()
}

pub fn relative_luminance(color: Srgba) -> f32 {
    0.2126 * srgb_to_linear(color.r.clamp(0.0, 1.0))
        + 0.7152 * srgb_to_linear(color.g.clamp(0.0, 1.0))
        + 0.0722 * srgb_to_linear(color.b.clamp(0.0, 1.0))
}

pub fn contrast_ratio(a: Srgba, b: Srgba) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

pub fn mix_srgb(a: Srgba, b: Srgba, t: f32) -> Srgba {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Srgba {
        r: (a.r * t + b.r * inv).clamp(0.0, 1.0),
        g: (a.g * t + b.g * inv).clamp(0.0, 1.0),
        b: (a.b * t + b.b * inv).clamp(0.0, 1.0),
        a: (a.a * t + b.a * inv).clamp(0.0, 1.0),
    }
}

fn quantize_u8(color: Srgba) -> Srgba {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() / 255.0;
    Srgba {
        r: q(color.r),
        g: q(color.g),
        b: q(color.b),
        a: q(color.a),
    }
}

pub fn derive_muted_color(
    fg: Srgba,
    targets: &[(Srgba, f32)],
    min_fraction: f32,
    max_fraction: f32,
) -> Srgba {
    let Some(&(blend_to, _)) = targets.first() else {
        return fg;
    };
    let step = 0.01_f32;
    let steps = ((max_fraction - min_fraction) / step).round().max(0.0) as u32;
    for index in 0..=steps {
        let t = (min_fraction + index as f32 * step).min(max_fraction);
        let candidate = quantize_u8(mix_srgb(fg, blend_to, t));
        if targets
            .iter()
            .all(|&(bg, floor)| contrast_ratio(candidate, bg) >= floor)
        {
            return candidate;
        }
    }
    quantize_u8(mix_srgb(fg, blend_to, max_fraction))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(first: f32, second: f32, tolerance: f32) -> bool {
        (first - second).abs() <= tolerance
    }

    #[test]
    fn oklch_accepts_percentages_for_lightness_chroma_and_alpha() {
        let fraction = Srgba::parse("oklch(0.7 0.1 200)");
        let percentage = Srgba::parse("oklch(70% 0.1 200)");
        assert!(close(fraction.r, percentage.r, 1.0 / 255.0));
        assert!(close(fraction.g, percentage.g, 1.0 / 255.0));
        assert!(close(fraction.b, percentage.b, 1.0 / 255.0));

        let chroma_percentage = Srgba::parse("oklch(0.7 25% 200)");
        assert!(close(fraction.r, chroma_percentage.r, 1.0 / 255.0));
        assert!(close(fraction.b, chroma_percentage.b, 1.0 / 255.0));

        assert!(close(
            Srgba::parse("oklch(0.7 0.1 200 / 50%)").a,
            0.5,
            1.0 / 255.0
        ));
        assert!(close(
            Srgba::parse("oklch(0.7 0.1 200 / 0.5)").a,
            0.5,
            1.0 / 255.0
        ));
        assert_eq!(Srgba::parse("oklch(0.7 none 200)").a, 1.0);
    }

    #[test]
    fn an_in_gamut_colour_round_trips_untouched() {
        let original = Srgba::from_hex("#4477cc");
        let round_trip = Srgba::from_oklab(original.to_oklab());
        assert!(close(original.r, round_trip.r, 1.0 / 255.0));
        assert!(close(original.g, round_trip.g, 1.0 / 255.0));
        assert!(close(original.b, round_trip.b, 1.0 / 255.0));
    }

    #[test]
    fn an_out_of_gamut_colour_gives_up_chroma_rather_than_hue() {
        let requested = Oklab {
            lightness: 0.7,
            a: 0.4 * 30.0_f32.to_radians().cos(),
            b: 0.4 * 30.0_f32.to_radians().sin(),
            alpha: 1.0,
        };
        assert!(!in_srgb_gamut(oklab_to_srgb(requested)));

        let mapped = Srgba::from_oklab(requested).to_oklab();
        let clipped = {
            let channels = clip_srgb(oklab_to_srgb(requested));
            Srgba {
                r: channels.0,
                g: channels.1,
                b: channels.2,
                a: 1.0,
            }
            .to_oklab()
        };
        let hue_error = |result: Oklab| {
            let requested_hue = requested.b.atan2(requested.a);
            let result_hue = result.b.atan2(result.a);
            (requested_hue - result_hue).abs()
        };

        assert!(close(mapped.lightness, requested.lightness, 0.02));
        assert!(mapped.a.hypot(mapped.b) < requested.a.hypot(requested.b));
        assert!(
            hue_error(mapped) < hue_error(clipped),
            "chroma reduction holds the hue that per-channel clipping shifts"
        );
    }

    #[test]
    fn contrast_ratio_matches_wcag_endpoints() {
        let white = Srgba::from_hex("#ffffff");
        let black = Srgba::from_hex("#000000");
        assert!(close(relative_luminance(white), 1.0, 1e-6));
        assert!(close(relative_luminance(black), 0.0, 1e-6));
        assert!(close(contrast_ratio(white, black), 21.0, 1e-4));
        assert!(close(contrast_ratio(black, white), 21.0, 1e-4));
        assert!(close(contrast_ratio(white, white), 1.0, 1e-6));
        assert!(close(contrast_ratio(black, black), 1.0, 1e-6));
    }

    #[test]
    fn mix_srgb_interpolates_linearly_and_clamps() {
        let white = Srgba::from_hex("#ffffff");
        let black = Srgba::from_hex("#000000");
        assert_eq!(mix_srgb(white, black, 1.0), white);
        assert_eq!(mix_srgb(white, black, 0.0), black);
        let mid = mix_srgb(white, black, 0.5);
        assert!(close(mid.r, 0.5, 1e-6));
        assert!(close(mid.g, 0.5, 1e-6));
        assert!(close(mid.b, 0.5, 1e-6));
        assert_eq!(mix_srgb(white, black, 2.0), white);
        assert_eq!(mix_srgb(white, black, -1.0), black);
    }

    #[test]
    fn derive_muted_color_clears_all_contrast_floors() {
        let dark_fg = Srgba::from_hex("#fafafa");
        let dark_targets = [
            (Srgba::from_hex("#070709"), 4.5),
            (Srgba::from_hex("#0b0b11"), 4.5),
            (Srgba::from_hex("#0e0e14"), 4.0),
            (Srgba::from_hex("#1b1b20"), 4.5),
        ];
        let dark_muted = derive_muted_color(dark_fg, &dark_targets, 0.30, 0.85);
        for (bg, floor) in dark_targets {
            assert!(
                contrast_ratio(dark_muted, bg) >= floor,
                "dark muted missed floor {floor}"
            );
            assert!(
                contrast_ratio(Srgba::from_hsla(dark_muted.to_hsla()), bg) >= floor - 1e-4,
                "dark muted after hsla conversion missed floor {floor}"
            );
        }
        assert!(contrast_ratio(dark_fg, dark_muted) >= 1.9);

        let light_fg = Srgba::from_hex("#18181b");
        let light_targets = [
            (Srgba::from_hex("#f1f1f4"), 4.5),
            (Srgba::from_hex("#f6f6f9"), 4.5),
            (Srgba::from_hex("#fafafb"), 4.0),
            (Srgba::from_hex("#e7e7e8"), 4.5),
        ];
        let light_muted = derive_muted_color(light_fg, &light_targets, 0.30, 0.85);
        for (bg, floor) in light_targets {
            assert!(
                contrast_ratio(light_muted, bg) >= floor,
                "light muted missed floor {floor}"
            );
        }
        assert!(contrast_ratio(light_fg, light_muted) >= 1.9);

        let impossible = [(Srgba::from_hex("#808080"), 20.0)];
        let capped = derive_muted_color(dark_fg, &impossible, 0.30, 0.85);
        let expected_cap = quantize_u8(mix_srgb(dark_fg, impossible[0].0, 0.85));
        assert_eq!(capped, expected_cap);
        assert_eq!(derive_muted_color(dark_fg, &[], 0.30, 0.85), dark_fg);
    }
}
