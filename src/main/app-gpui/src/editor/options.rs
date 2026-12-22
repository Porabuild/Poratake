use std::rc::Rc;

use gpui::{App, CursorStyle, SharedString, Window};
use herogpui::gpui;

pub use crate::editor::effects::{ExtraTool, MagnifierShape};
use crate::ui::colors::Tool;

pub const THICKNESS_OPTIONS: [(f64, f32); 5] = [
    (1.0, 2.0),
    (3.0, 4.0),
    (8.0, 6.0),
    (13.0, 8.0),
    (21.0, 10.0),
];

pub const ARROW_STYLES: [(&str, &str); 4] = [
    ("standard", "Standard"),
    ("curved", "Curved"),
    ("double", "Double"),
    ("double-curved", "Double Curved"),
];

pub const HIGHLIGHT_OPACITIES: [f64; 5] = [0.2, 0.3, 0.4, 0.5, 0.6];

pub const NUMBER_STYLES: [(&str, &str); 4] = [
    ("numeric", "1, 2, 3, 4"),
    ("alpha-upper", "A, B, C, D"),
    ("roman", "I, II, III, IV"),
    ("alpha-lower", "a, b, c, d"),
];

pub const NUMBER_SIZES: [(&str, &str); 3] =
    [("small", "Small"), ("medium", "Medium"), ("large", "Large")];

pub const NUMBER_START_VALUES: [f64; 10] = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];

pub const REDACT_STYLES: [(&str, &str, &str); 3] = [
    ("pixelate", "Pixelate", "grid-3x3"),
    ("blur", "Blur", "droplets"),
    ("blackout", "Black Out", "square"),
];

pub const REDACT_INTENSITIES: [f64; 10] = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];

pub const SHAPE_FILL_MODES: [(&str, &str); 2] = [("outline", "Outline"), ("filled", "Filled")];

pub const FONT_SIZES: [f64; 11] = [
    12.0, 16.0, 20.0, 28.0, 32.0, 40.0, 48.0, 64.0, 72.0, 84.0, 92.0,
];

pub const FONT_FAMILIES: [(&str, &str); 4] = [
    (crate::editor::annotations::DEFAULT_TEXT_FONT, "Sans"),
    ("serif", "Serif"),
    ("mono", "Mono"),
    ("comic", "Comic"),
];

pub const SPOTLIGHT_OPACITIES: [(f64, &str); 4] =
    [(0.35, "35%"), (0.58, "58%"), (0.75, "75%"), (0.88, "88%")];

pub const SPOTLIGHT_RADII: [(f64, &str); 4] = [
    (0.0, "Sharp"),
    (8.0, "8 px"),
    (12.0, "12 px"),
    (24.0, "24 px"),
];

pub const MAGNIFIER_ZOOMS: [(f64, &str); 4] =
    [(1.5, "1.5x"), (2.0, "2.0x"), (2.5, "2.5x"), (3.0, "3.0x")];

pub const MIN_ZOOM: f32 = 0.25;
pub const MAX_ZOOM: f32 = 4.0;
pub const ZOOM_STEP: f32 = 0.1;

#[derive(Clone, Debug, PartialEq)]
pub enum EditorOption {
    Tool(Tool),
    Color(SharedString),
    StrokeWidth(f64),
    ArrowStyle(SharedString),
    HighlightOpacity(f64),
    HighlightColor(SharedString),
    NumberStyle(SharedString),
    NumberSize(SharedString),
    NumberStartValue(f64),
    TextBackground(bool),
    TextFontSize(f64),
    TextFontFamily(SharedString),
    RedactStyle(SharedString),
    RedactIntensity(f64),
    ShapeFillMode(SharedString),
    WallpaperGradient(SharedString),
    WallpaperPadding(f64),
    WallpaperCorners(f64),
    WallpaperShadow(f64),
    WallpaperAspectRatio(SharedString),
    WallpaperFrame(SharedString),
    WallpaperBalance(bool),
    WallpaperBlur(f64),
    WallpaperNoise(f64),
    WallpaperInset(f64),
    /// The gap between the capture and the images attached to its edges.
    WallpaperSpacing(f64),
    /// Loads the desktop wallpaper through the daemon.
    WallpaperUseDesktop,
    /// Clears both the gradient and the background image.
    WallpaperClear,
    WallpaperCustom(SharedString),
    WallpaperDeleteCustom(SharedString),
    WallpaperApplyPreset(SharedString),
    WallpaperPresetDraftOpen,
    WallpaperPresetDraftCancel,
    WallpaperSavePreset,
    WallpaperDeletePreset,
    WallpaperToggleDefaultPreset,
    /// Opens the gradient authoring panel, blank or loaded from a saved
    /// custom background — the `BackgroundEditor` flow.
    WallpaperEditorOpen(Option<SharedString>),
    WallpaperEditorClose,
    WallpaperEditorColor(usize, SharedString),
    WallpaperEditorAddColor,
    WallpaperEditorRemoveColor(usize),
    WallpaperEditorActiveColor(usize),
    WallpaperEditorPickColor(SharedString),
    WallpaperEditorAngle(f64),
    WallpaperEditorTab(SharedString),
    WallpaperEditorPickImage,
    WallpaperEditorSave,
    ExtraTool(ExtraTool),
    SpotlightOpacity(f64),
    SpotlightRadius(f64),
    MagnifierZoom(f64),
    MagnifierShape(MagnifierShape),
    Zoom(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorAction {
    CaptureToggle,
    Undo,
    Redo,
    Copy,
    Save,
    CloudUpload,
    Pin,
    AutoRedact,
}

pub type OptionHandler = Rc<dyn Fn(EditorOption, &mut Window, &mut App)>;
pub type ActionHandler = Rc<dyn Fn(EditorAction, &mut Window, &mut App)>;

#[derive(Clone)]
pub struct EditorHandlers {
    pub on_option: OptionHandler,
    pub on_action: ActionHandler,
}

impl EditorHandlers {
    pub fn option(&self, value: EditorOption) -> impl Fn(&mut Window, &mut App) + 'static {
        let handler = self.on_option.clone();
        move |window, cx| handler(value.clone(), window, cx)
    }

    pub fn action(&self, value: EditorAction) -> impl Fn(&mut Window, &mut App) + 'static {
        let handler = self.on_action.clone();
        move |window, cx| handler(value, window, cx)
    }
}

pub fn toggled_tool(current: Tool, requested: Tool) -> Tool {
    match (current, requested) {
        (Tool::Wallpaper, Tool::Wallpaper) => Tool::Select,
        _ => requested,
    }
}

pub fn tool_cursor(tool: Tool) -> CursorStyle {
    match tool {
        Tool::Select | Tool::Wallpaper => CursorStyle::Arrow,
        Tool::Text => CursorStyle::IBeam,
        _ => CursorStyle::Crosshair,
    }
}

pub fn thickness_bar_height(stroke_width: f64) -> f32 {
    THICKNESS_OPTIONS
        .iter()
        .find(|(width, _)| (width - stroke_width).abs() < 0.01)
        .map(|(_, height)| *height)
        .unwrap_or(4.0)
}

pub fn number_display_value(value: f64, style: &str) -> String {
    let value = value.max(1.0).round() as u32;
    match style {
        "roman" => to_roman(value),
        "alpha-upper" => to_alpha(value, true),
        "alpha-lower" => to_alpha(value, false),
        _ => value.to_string(),
    }
}

fn to_roman(mut value: u32) -> String {
    const NUMERALS: [(u32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut result = String::new();
    for (amount, numeral) in NUMERALS {
        while value >= amount {
            result.push_str(numeral);
            value -= amount;
        }
    }
    result
}

fn to_alpha(mut value: u32, uppercase: bool) -> String {
    let mut letters = Vec::new();
    while value > 0 {
        value -= 1;
        letters.push((b'A' + (value % 26) as u8) as char);
        value /= 26;
    }
    letters.reverse();
    let result: String = letters.into_iter().collect();
    if uppercase {
        result
    } else {
        result.to_ascii_lowercase()
    }
}

pub fn number_preview_glyph(style: &str) -> &'static str {
    match style {
        "alpha-upper" => "A",
        "roman" => "I",
        "alpha-lower" => "a",
        _ => "1",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_text_font_can_be_chosen_in_both_editors() {
        let image = crate::config::schema::EditorPreferences::default();
        let video = crate::windows::video_editor::styles::DrawingToolSettings::default();
        for default in [image.text_font_family, video.text_font_family] {
            assert!(
                FONT_FAMILIES.iter().any(|(key, _)| *key == default),
                "{default} is missing from the font menu"
            );
        }
    }

    #[test]
    fn formats_number_display_values_like_the_renderer() {
        assert_eq!(number_display_value(4.0, "numeric"), "4");
        assert_eq!(number_display_value(4.0, "roman"), "IV");
        assert_eq!(number_display_value(1.0, "alpha-upper"), "A");
        assert_eq!(number_display_value(27.0, "alpha-upper"), "AA");
        assert_eq!(number_display_value(2.0, "alpha-lower"), "b");
        assert_eq!(number_display_value(2024.0, "roman"), "MMXXIV");
    }

    #[test]
    fn maps_stroke_widths_to_preview_heights() {
        assert_eq!(thickness_bar_height(1.0), 2.0);
        assert_eq!(thickness_bar_height(21.0), 10.0);
        assert_eq!(thickness_bar_height(7.5), 4.0);
    }

    #[test]
    fn only_the_wallpaper_tool_toggles_itself_off() {
        assert_eq!(toggled_tool(Tool::Wallpaper, Tool::Wallpaper), Tool::Select);
        assert_eq!(toggled_tool(Tool::Select, Tool::Wallpaper), Tool::Wallpaper);
        assert_eq!(toggled_tool(Tool::Pen, Tool::Pen), Tool::Pen);
        assert_eq!(toggled_tool(Tool::Crop, Tool::Crop), Tool::Crop);
        assert_eq!(toggled_tool(Tool::Wallpaper, Tool::Pen), Tool::Pen);
    }

    #[test]
    fn every_tool_carries_the_cursor_the_renderer_sets() {
        assert_eq!(tool_cursor(Tool::Select), CursorStyle::Arrow);
        assert_eq!(tool_cursor(Tool::Wallpaper), CursorStyle::Arrow);
        assert_eq!(tool_cursor(Tool::Text), CursorStyle::IBeam);
        for tool in [
            Tool::Pen,
            Tool::Rectangle,
            Tool::Circle,
            Tool::Line,
            Tool::Arrow,
            Tool::Crop,
            Tool::Number,
            Tool::Redact,
            Tool::Highlight,
        ] {
            assert_eq!(tool_cursor(tool), CursorStyle::Crosshair);
        }
    }
}
