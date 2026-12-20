use crate::video::composition::wallpaper;
use crate::windows::video_editor::styles::VideoWallpaperSettings;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisualLook {
    pub id: &'static str,
    pub name: &'static str,
    pub enabled: bool,
    pub gradient_id: Option<&'static str>,
    pub colors: &'static [&'static str],
    pub angle: f64,
    pub padding: f64,
    pub corners: f64,
    pub shadow: f64,
    pub aspect_ratio: Option<(f64, f64)>,
}

pub const VISUAL_LOOKS: [VisualLook; 5] = [
    VisualLook {
        id: "clean",
        name: "Clean",
        enabled: true,
        gradient_id: Some("look-clean"),
        colors: &["#f8fafc", "#e2e8f0"],
        angle: 135.0,
        padding: 80.0,
        corners: 14.0,
        shadow: 80.0,
        aspect_ratio: Some((16.0, 9.0)),
    },
    VisualLook {
        id: "studio-dark",
        name: "Studio Dark",
        enabled: true,
        gradient_id: Some("look-studio-dark"),
        colors: &["#1e293b", "#0f172a"],
        angle: 135.0,
        padding: 100.0,
        corners: 16.0,
        shadow: 150.0,
        aspect_ratio: Some((16.0, 9.0)),
    },
    VisualLook {
        id: "vibrant",
        name: "Vibrant",
        enabled: true,
        gradient_id: Some("look-vibrant"),
        colors: &["#6366f1", "#a855f7", "#ec4899"],
        angle: 135.0,
        padding: 100.0,
        corners: 18.0,
        shadow: 120.0,
        aspect_ratio: Some((16.0, 9.0)),
    },
    VisualLook {
        id: "minimal",
        name: "Minimal",
        enabled: false,
        gradient_id: None,
        colors: &[],
        angle: 0.0,
        padding: 0.0,
        corners: 0.0,
        shadow: 0.0,
        aspect_ratio: None,
    },
    VisualLook {
        id: "cinema",
        name: "Cinema",
        enabled: true,
        gradient_id: Some("look-cinema"),
        colors: &["#111827", "#030712"],
        angle: 180.0,
        padding: 120.0,
        corners: 12.0,
        shadow: 90.0,
        aspect_ratio: Some((16.0, 9.0)),
    },
];

impl VisualLook {
    pub fn apply(&self, wallpaper: &mut VideoWallpaperSettings) {
        wallpaper.enabled = self.enabled;
        wallpaper.background_image = None;
        wallpaper.gradient = self.gradient_id.map(|id| {
            serde_json::json!({
                "id": id,
                "colors": self.colors,
                "angle": self.angle,
            })
        });
        wallpaper.padding = self.padding;
        wallpaper.corners = self.corners;
        wallpaper.shadow = self.shadow;
        wallpaper.aspect_ratio = self.aspect_ratio.map(|(width, height)| {
            serde_json::json!({
                "name": format!("{}:{}", width as i32, height as i32),
                "width": width,
                "height": height,
            })
        });
    }

    pub fn matches(&self, settings: &VideoWallpaperSettings) -> bool {
        if !self.enabled {
            return !settings.enabled;
        }
        if !settings.enabled || settings.background_image.is_some() {
            return false;
        }
        if (settings.padding - self.padding).abs() >= 0.5
            || (settings.corners - self.corners).abs() >= 0.5
            || (settings.shadow - self.shadow).abs() >= 0.5
        {
            return false;
        }
        let ratio_matches = match (wallpaper::aspect_ratio(settings), self.aspect_ratio) {
            (Some(actual), Some((width, height))) => {
                (actual.width - width).abs() < 0.001 && (actual.height - height).abs() < 0.001
            }
            (None, None) => true,
            _ => false,
        };
        if !ratio_matches {
            return false;
        }
        let Some(gradient) = wallpaper::gradient_option(settings) else {
            return false;
        };
        Some(gradient.id.as_str()) == self.gradient_id
            && (gradient.angle - self.angle).abs() < 0.01
            && gradient.colors.len() == self.colors.len()
            && gradient
                .colors
                .iter()
                .zip(self.colors.iter())
                .all(|(actual, expected)| actual.eq_ignore_ascii_case(expected))
    }
}

pub fn active_look_id(settings: &VideoWallpaperSettings) -> Option<&'static str> {
    VISUAL_LOOKS
        .iter()
        .find(|look| look.matches(settings))
        .map(|look| look.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::wallpaper::{VIDEO_CORNERS_MAX, VIDEO_PADDING_MAX, VIDEO_SHADOW_MAX};
    use crate::render::canvas::Canvas;

    #[test]
    fn every_look_applies_cleanly_matches_active_id_and_stays_within_bounds() {
        assert_eq!(VISUAL_LOOKS.len(), 5);
        for (index, look) in VISUAL_LOOKS.iter().enumerate() {
            assert!(!look.id.is_empty());
            assert!(!look.name.is_empty());
            assert!(
                !VISUAL_LOOKS[..index]
                    .iter()
                    .any(|other| other.id == look.id),
                "duplicate look id {}",
                look.id
            );
            assert!((0.0..=VIDEO_PADDING_MAX).contains(&look.padding));
            assert!((0.0..=VIDEO_CORNERS_MAX).contains(&look.corners));
            assert!((0.0..=VIDEO_SHADOW_MAX).contains(&look.shadow));

            let mut settings = VideoWallpaperSettings {
                enabled: true,
                background_image: Some("/tmp/custom.png".into()),
                padding: 42.0,
                corners: 9.0,
                shadow: 17.0,
                ..VideoWallpaperSettings::default()
            };
            look.apply(&mut settings);

            assert!(settings.background_image.is_none());
            assert_eq!(active_look_id(&settings), Some(look.id));
            assert_eq!(
                VISUAL_LOOKS
                    .iter()
                    .filter(|candidate| candidate.matches(&settings))
                    .count(),
                1
            );

            let computed = wallpaper::layout(Some(&settings), 1920.0, 1080.0);
            assert!(computed.composition_width >= 1920.0);
            assert!(computed.composition_height >= 1080.0);

            if look.enabled {
                let gradient = wallpaper::gradient_option(&settings).expect("gradient");
                assert!(gradient.is_renderable());
                assert!(wallpaper::has_backdrop(Some(&settings), false));
                let ratio = wallpaper::aspect_ratio(&settings).expect("aspect ratio");
                assert_eq!((ratio.width, ratio.height), (16.0, 9.0));
                assert!(computed.shadow.is_some());

                let mut canvas = Canvas::new(160, 90).expect("canvas");
                wallpaper::render(&mut canvas, Some(&settings), 120.0, 68.0, None);
                assert_eq!(canvas.pixmap().data()[3], 255);
            } else {
                assert!(!wallpaper::has_backdrop(Some(&settings), false));
                assert_eq!(computed.composition_width, 1920.0);
                assert_eq!(computed.composition_height, 1080.0);
                assert_eq!(computed.video_x, 0.0);
                assert_eq!(computed.video_y, 0.0);
                assert_eq!(computed.video_clip_radius, 0.0);
                assert!(computed.shadow.is_none());
            }
        }
    }

    #[test]
    fn customizing_a_look_clears_active_match_and_default_matches_minimal() {
        assert_eq!(
            active_look_id(&VideoWallpaperSettings::default()),
            Some("minimal")
        );

        let mut settings = VideoWallpaperSettings::default();
        VISUAL_LOOKS[0].apply(&mut settings);
        assert_eq!(active_look_id(&settings), Some("clean"));

        settings.padding += 10.0;
        assert_eq!(active_look_id(&settings), None);

        VISUAL_LOOKS[1].apply(&mut settings);
        assert_eq!(active_look_id(&settings), Some("studio-dark"));
        settings.corners = 4.0;
        assert_eq!(active_look_id(&settings), None);

        VISUAL_LOOKS[2].apply(&mut settings);
        assert_eq!(active_look_id(&settings), Some("vibrant"));
        settings.aspect_ratio = None;
        assert_eq!(active_look_id(&settings), None);

        VISUAL_LOOKS[4].apply(&mut settings);
        assert_eq!(active_look_id(&settings), Some("cinema"));
        settings.background_image = Some("/tmp/photo.png".into());
        assert_eq!(active_look_id(&settings), None);
    }
}
