use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use gpui::{App, Subscription, Window};
use herogpui::components::InputState;
use herogpui::{gpui, AppContext};

use crate::editor::annotations::{Annotation, Point, ResizeHandle};
use crate::editor::base_image::BaseImage;
use crate::editor::effects::{ExtraAnnotation, ExtraHandle};

pub(super) fn finish_delete_file(
    editor: &mut super::EditorWindow,
    path: &Path,
    window: &mut Window,
    cx: &mut App,
) {
    let (history_update_error, backup_warning) = match crate::history_store::delete_path(
        path,
        crate::history_store::HistoryItemType::Screenshot,
    ) {
        crate::history_store::DeleteOutcome::Deleted => (None, None),
        crate::history_store::DeleteOutcome::DeletedWithBackupWarning(path) => (None, Some(path)),
        crate::history_store::DeleteOutcome::HistoryPersistenceFailed(error) => (Some(error), None),
        crate::history_store::DeleteOutcome::SourceDeletionFailed
        | crate::history_store::DeleteOutcome::HistoryUnavailable
        | crate::history_store::DeleteOutcome::NotFound => {
            crate::windows::toast::Toast::show(
                cx,
                "Delete failed",
                "The screenshot could not be deleted",
            );
            return;
        }
    };
    let notify = crate::state::state(cx)
        .config
        .get()
        .general
        .show_deletion_notifications;
    editor.close_window(false, window);
    if let Some(path) = backup_warning {
        crate::windows::toast::Toast::show(
            cx,
            "History recovery copy remains",
            format!("Could not remove the saved recovery copy at {path}"),
        );
    } else if let Some(error) = history_update_error {
        crate::windows::toast::Toast::show(
            cx,
            "History update failed",
            format!(
                "The screenshot was deleted, but its history entry may return after restart: {error}"
            ),
        );
    } else if notify {
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_string();
        cx.defer(move |cx| {
            crate::windows::toast::Toast::show(cx, "Screenshot deleted", name);
        });
    }
}

pub(super) fn report_screenshot_save_failure(
    cx: &mut App,
    path: &Path,
    error: &dyn std::fmt::Display,
) {
    let message = format!("{}: {error}", path.display());
    eprintln!("[editor] screenshot save failed: {message}");
    crate::windows::toast::Toast::show(cx, "Screenshot Save Failed", message);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UndoScope {
    Annotations,
    Extras,
    Both,
}

#[derive(Clone, Default, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersistedEditorState {
    #[serde(default)]
    pub(super) annotations: Vec<Annotation>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        rename = "extraAnnotations"
    )]
    pub(super) extra_annotations: Vec<ExtraAnnotation>,
    #[serde(default)]
    pub(super) wallpaper: crate::editor::wallpaper::WallpaperSettings,
    #[serde(default)]
    pub(super) layers: Vec<crate::editor::layers::ImageLayer>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPersistedEditorState {
    #[serde(default)]
    annotations: Vec<serde_json::Value>,
    #[serde(default)]
    extra_annotations: Vec<ExtraAnnotation>,
    #[serde(default)]
    wallpaper: crate::editor::wallpaper::WallpaperSettings,
    #[serde(default)]
    layers: Vec<crate::editor::layers::ImageLayer>,
}

impl<'de> serde::Deserialize<'de> for PersistedEditorState {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = RawPersistedEditorState::deserialize(deserializer)?;
        let mut annotations = Vec::new();
        let mut extra_annotations = raw.extra_annotations;
        for item in raw.annotations {
            if let Ok(extra) = serde_json::from_value::<ExtraAnnotation>(item.clone()) {
                extra_annotations.push(extra);
            } else if let Ok(annotation) = serde_json::from_value::<Annotation>(item) {
                annotations.push(annotation);
            }
        }
        Ok(Self {
            annotations,
            extra_annotations,
            wallpaper: raw.wallpaper,
            layers: raw.layers,
        })
    }
}

impl PersistedEditorState {
    pub(crate) fn load_for_screenshot(path: &str) -> Self {
        crate::history_store::editor_state_for_path(std::path::Path::new(path))
            .and_then(|state| serde_json::from_value(state).ok())
            .unwrap_or_default()
    }

    pub(super) fn to_json_value(&self) -> Option<serde_json::Value> {
        let dir = crate::config::store::config_dir().join("editor-assets");
        self.to_json_value_in(&dir)
    }

    fn to_json_value_in(&self, dir: &Path) -> Option<serde_json::Value> {
        let mut wallpaper = self.wallpaper.clone();
        if let Some(source) = wallpaper.background_image.as_deref() {
            if let Some(stored) = persist_editor_asset_source_in(source, dir) {
                wallpaper.background_image = Some(stored);
            }
        }
        let mut layers = self.layers.clone();
        for layer in &mut layers {
            if let Some(stored) = persist_editor_asset_source_in(&layer.image_url, dir) {
                layer.image_url = stored;
            }
        }
        serde_json::to_value(PersistedEditorState {
            annotations: self.annotations.clone(),
            extra_annotations: self.extra_annotations.clone(),
            wallpaper,
            layers,
        })
        .ok()
    }
}

pub(super) struct EditorStateWriter {
    pub(super) revision: AtomicU64,
    pub(super) persisted: parking_lot::Mutex<Option<PersistedEditorState>>,
}

impl EditorStateWriter {
    pub(super) fn next_revision(&self) -> u64 {
        self.revision
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1)
    }

    pub(super) fn write(&self, path: &Path, state: PersistedEditorState, revision: u64) -> bool {
        let mut persisted = self.persisted.lock();
        if self.revision.load(Ordering::Relaxed) != revision || persisted.as_ref() == Some(&state) {
            return true;
        }
        let Some(value) = state.to_json_value() else {
            return false;
        };
        if !crate::history_store::update_editor_state_by_path(path, value) {
            return false;
        }
        *persisted = Some(state);
        true
    }
}

pub(super) struct PreCropState {
    pub(super) base_image: Arc<BaseImage>,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) annotations: Vec<Annotation>,
    pub(super) extra_annotations: Vec<ExtraAnnotation>,
}

pub struct BackgroundDraft {
    pub id: Option<String>,
    pub draft_type: BackgroundDraftType,
    pub colors: Vec<String>,
    pub angle: f64,
    pub active_color: Option<usize>,
    pub fields: Vec<gpui::Entity<InputState>>,
    pub image_url: Option<String>,
    pub preview: Option<Arc<gpui::RenderImage>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BackgroundDraftType {
    Gradient,
    Image,
}

impl BackgroundDraft {
    pub(super) fn new(id: Option<String>, colors: Vec<String>, angle: f64, cx: &mut App) -> Self {
        let fields = colors
            .iter()
            .map(|color| cx.new(|cx| InputState::with_value(cx, color.clone())))
            .collect();
        Self {
            id,
            draft_type: BackgroundDraftType::Gradient,
            colors,
            angle,
            active_color: None,
            fields,
            image_url: None,
            preview: None,
        }
    }
}

pub const BACKGROUND_DEFAULT_COLORS: [&str; 2] = ["#f97316", "#ec4899"];

pub const BACKGROUND_PALETTE: [&str; 16] = [
    "#ef4444", "#f97316", "#f59e0b", "#84cc16", "#22c55e", "#14b8a6", "#06b6d4", "#0ea5e9",
    "#3b82f6", "#6366f1", "#8b5cf6", "#a855f7", "#d946ef", "#ec4899", "#f43f5e", "#1e293b",
];

pub const BACKGROUND_MAX_COLORS: usize = 5;
pub const BACKGROUND_MIN_COLORS: usize = 2;

pub(super) struct ResizeState {
    pub(super) handle: ResizeHandle,
    pub(super) start: Point,
    pub(super) last: Point,
    pub(super) original: Option<Vec<Annotation>>,
    pub(super) anchor: Option<(f64, f64)>,
    pub(super) initial_drag: Option<(f64, f64)>,
    pub(super) initial_font_size: Option<f64>,
    pub(super) initial_size: Option<(f64, f64)>,
    pub(super) center: Option<(f64, f64)>,
    pub(super) initial_rotation: Option<f64>,
    pub(super) start_angle: Option<f64>,
}

pub(super) struct ExtraResizeState {
    pub(super) id: String,
    pub(super) handle: ExtraHandle,
    pub(super) start: Point,
    pub(super) last: Point,
    pub(super) original: Option<Vec<ExtraAnnotation>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CropCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum CropDrag {
    Move {
        start: Point,
        rect: (f64, f64, f64, f64),
    },
    Resize {
        corner: CropCorner,
        start: Point,
        rect: (f64, f64, f64, f64),
    },
}

pub(super) const CROP_MIN_SIZE: f64 = 20.0;

pub(super) fn persist_editor_asset_source_in(source: &str, dir: &Path) -> Option<String> {
    use base64::Engine;
    use sha2::{Digest, Sha256};

    if source.trim().is_empty() {
        return None;
    }
    let (bytes, ext) = if let Some(rest) = source.strip_prefix("data:") {
        let (meta, payload) = rest.split_once(";base64,")?;
        let mime = meta.split(';').next().unwrap_or(meta).trim();
        let ext = match mime {
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            "image/svg+xml" => "svg",
            _ => "png",
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(payload.trim())
            .ok()?;
        (bytes, ext)
    } else {
        let path = Path::new(source);
        let has_parent_dir = path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir));
        if !has_parent_dir && path.starts_with(dir) {
            return Some(source.to_string());
        }
        let bytes = std::fs::read(path).ok()?;
        let ext = match path
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("jpg" | "jpeg") => "jpg",
            Some("gif") => "gif",
            Some("webp") => "webp",
            Some("svg") => "svg",
            _ => "png",
        };
        (bytes, ext)
    };
    let hash = Sha256::digest(&bytes);
    let mut hex = String::with_capacity(64);
    for byte in hash {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    let target = dir.join(format!("{hex}.{ext}"));
    if !target.is_file() {
        std::fs::create_dir_all(dir).ok()?;
        static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = dir.join(format!("{hex}.{ext}.{}.{seq}.tmp", std::process::id()));
        std::fs::write(&tmp, &bytes).ok()?;
        if std::fs::rename(&tmp, &target).is_err() {
            let _ = std::fs::remove_file(&tmp);
            if !target.is_file() {
                return None;
            }
        }
    }
    Some(target.to_string_lossy().into_owned())
}

pub(super) fn encode_image_data_url(path: &Path, bytes: &[u8]) -> String {
    use base64::Engine;

    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    let mime = match extension.as_deref() {
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some(ext) => crate::render::images::ImageOutputFormat::from_extension(ext)
            .unwrap_or(crate::render::images::ImageOutputFormat::Png)
            .mime_type(),
        None => "image/png",
    };
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

pub(super) fn is_image_path(path: &std::path::Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp")
    )
}

pub(super) type BackdropKey = (
    crate::editor::wallpaper::WallpaperSettings,
    u32,
    u32,
    Vec<crate::editor::layers::ImageLayer>,
    f64,
    Option<[u8; 3]>,
    Option<gpui::ImageId>,
    f64,
    f64,
);

#[derive(Clone, PartialEq)]
pub(super) struct LiveBackgroundSource {
    pub(super) gradient: Option<crate::editor::wallpaper::GradientOption>,
    pub(super) background_image: Option<String>,
    pub(super) has_effects: bool,
}

impl LiveBackgroundSource {
    pub(super) fn from_wallpaper(wallpaper: &crate::editor::wallpaper::WallpaperSettings) -> Self {
        Self {
            gradient: wallpaper.gradient.clone(),
            background_image: wallpaper.background_image.clone(),
            has_effects: wallpaper.background_blur > 0.0 || wallpaper.noise > 0.0,
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct LiveBackgroundKey {
    pub(super) source: LiveBackgroundSource,
    pub(super) blur_bits: u64,
    pub(super) noise_bits: u64,
}

impl LiveBackgroundKey {
    pub(super) fn from_wallpaper(wallpaper: &crate::editor::wallpaper::WallpaperSettings) -> Self {
        Self {
            source: LiveBackgroundSource::from_wallpaper(wallpaper),
            blur_bits: wallpaper.background_blur.to_bits(),
            noise_bits: wallpaper.noise.to_bits(),
        }
    }
}

pub(super) fn backdrop_layout_changed(previous: &BackdropKey, next: &BackdropKey) -> bool {
    previous.1 != next.1
        || previous.2 != next.2
        || previous.4 != next.4
        || previous.5 != next.5
        || previous.0.window_frame.style != next.0.window_frame.style
        || previous.0.balance != next.0.balance
        || previous.0.inset != next.0.inset
        || previous.0.corners != next.0.corners
        || previous.0.shadow != next.0.shadow
        || previous.0.spacing != next.0.spacing
        || previous.3 != next.3
        || previous.6 != next.6
        || previous.7 != next.7
        || (previous.8 < 1.0 && next.8 == 1.0)
}

pub(super) fn backdrop_source_changed(previous: &BackdropKey, next: &BackdropKey) -> bool {
    previous.0.gradient != next.0.gradient || previous.0.background_image != next.0.background_image
}

pub(super) struct PresetDraft {
    pub(super) field: gpui::Entity<InputState>,
    pub(super) _subscription: Subscription,
}

pub(crate) struct PreparedScreenshot {
    pub(super) base: Arc<BaseImage>,
    pub(super) tiles: Vec<crate::editor::export::PreviewEdgeImage>,
}

impl PreparedScreenshot {
    pub(crate) fn open(path: &str) -> image::ImageResult<Self> {
        let decoded = crate::render::images::open_rgba8(path)?;
        Ok(Self::from_rgba(decoded))
    }

    pub(crate) fn from_rgba(decoded: image::RgbaImage) -> Self {
        let base = Arc::new(BaseImage::new(decoded));
        let tiles = crate::editor::image_tiles::create(&base.render_image());
        Self { base, tiles }
    }

    pub(crate) fn dimensions(&self) -> (f32, f32) {
        (self.base.width() as f32, self.base.height() as f32)
    }
}

pub(super) fn redact_patch_bounds(
    image_size: (u32, u32),
    rect: (f64, f64, f64, f64),
) -> Option<(u32, u32, u32, u32)> {
    let (image_width, image_height) = image_size;
    let (x, y, width, height) = rect;
    let (x, y, width, height) = crate::editor::annotations::normalize_rect(x, y, width, height);
    if width <= 0. || height <= 0. {
        return None;
    }
    let x0 = x.floor().max(0.0) as u32;
    let y0 = y.floor().max(0.0) as u32;
    if x0 >= image_width || y0 >= image_height {
        return None;
    }
    let w = ((x + width).ceil() - f64::from(x0))
        .max(0.0)
        .min(f64::from(image_width - x0)) as u32;
    let h = ((y + height).ceil() - f64::from(y0))
        .max(0.0)
        .min(f64::from(image_height - y0)) as u32;
    if w == 0 || h == 0 {
        return None;
    }
    Some((x0, y0, w, h))
}

pub(super) fn render_redact_patch(
    base: &BaseImage,
    rect: (f64, f64, f64, f64),
    style: &str,
    intensity: f64,
    native_scale: f64,
) -> Option<crate::editor::canvas::RedactPatch> {
    let (x0, y0, w, h) = redact_patch_bounds((base.width(), base.height()), rect)?;
    let mut patch = base.rgba_crop(x0, y0, w, h);
    crate::editor::export::redact_region(
        &mut patch,
        (0, 0, w as i64, h as i64),
        style,
        intensity,
        native_scale,
    );

    // GPUI composites in BGRA.
    for pixel in patch.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(crate::editor::canvas::RedactPatch {
        image: Arc::new(gpui::RenderImage::new(smallvec::smallvec![
            image::Frame::new(patch)
        ])),
    })
}

#[cfg(any(test, feature = "parity"))]
pub(super) fn load_editor_image(path: &str) -> Option<PreparedScreenshot> {
    match PreparedScreenshot::open(path) {
        Ok(image) => Some(image),
        Err(error) => {
            eprintln!("[editor] failed to load {path}: {error}");
            None
        }
    }
}

pub(super) fn render_image_from_base(base: &image::DynamicImage) -> Arc<gpui::RenderImage> {
    // GPUI composites in BGRA; swap channels once at decode time.
    let mut buffer = base.to_rgba8();
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Arc::new(gpui::RenderImage::new(smallvec::smallvec![
        image::Frame::new(buffer)
    ]))
}

#[derive(Default)]
pub(super) struct EditorCopyGeneration(pub(super) u64);

impl gpui::Global for EditorCopyGeneration {}

pub(super) struct ScreenshotComposition {
    pub(super) base_image: Option<Arc<BaseImage>>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) annotations: Vec<Annotation>,
    pub(super) extra_annotations: Vec<ExtraAnnotation>,
    pub(super) wallpaper: crate::editor::wallpaper::WallpaperSettings,
    pub(super) layers: Vec<crate::editor::layers::ImageLayer>,
    pub(super) scale: f64,
}

impl ScreenshotComposition {
    pub(super) fn render(self) -> image::RgbaImage {
        crate::editor::export::compose_base_with_extras(
            self.base_image
                .as_deref()
                .map(crate::editor::export::CompositionBase::Editor),
            self.width,
            self.height,
            &self.annotations,
            &self.extra_annotations,
            &self.wallpaper.for_scale(self.scale),
            &self.layers,
            self.scale,
        )
    }

    pub(super) fn encode(
        self,
        format: crate::render::images::ImageOutputFormat,
    ) -> anyhow::Result<Vec<u8>> {
        if format == crate::render::images::ImageOutputFormat::Png {
            if let Some(source) = self.opaque_png_source() {
                return source.encode_png();
            }
        }
        format.encode(&self.render())
    }

    pub(super) fn opaque_png_source(&self) -> Option<&BaseImage> {
        if !self.annotations.is_empty()
            || !self.extra_annotations.is_empty()
            || !self.layers.is_empty()
            || self.wallpaper.is_active(false)
            || self.wallpaper.for_scale(self.scale).is_active(false)
        {
            return None;
        }
        let image = self.base_image.as_deref()?;
        if image.width() == 0 || image.height() == 0 {
            return None;
        }
        image.is_opaque().then_some(image)
    }

    pub(super) fn write(
        self,
        path: &Path,
        format: crate::render::images::ImageOutputFormat,
    ) -> anyhow::Result<Option<String>> {
        let bytes = self.encode(format)?;
        #[cfg(windows)]
        let warning = crate::editor::screenshot_save::write(path, &bytes)?;
        #[cfg(unix)]
        let warning = crate::editor::screenshot_save_unix::write(path, &bytes)?;
        Ok(warning)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    #[test]
    fn persisted_editor_state_externalizes_and_deduplicates_assets() {
        let dir = tempfile::tempdir().unwrap();
        let assets = dir.path().join("editor-assets");
        let payload = vec![0xABu8; 8192];
        let encoded = base64::engine::general_purpose::STANDARD.encode(&payload);
        let data_uri = format!("data:image/png;base64,{encoded}");
        let file_src = dir.path().join("wall.png");
        std::fs::write(&file_src, &payload).unwrap();

        let state = PersistedEditorState {
            wallpaper: crate::editor::wallpaper::WallpaperSettings {
                background_image: Some(data_uri),
                ..Default::default()
            },
            layers: vec![crate::editor::layers::ImageLayer {
                id: "l1".into(),
                image_url: file_src.to_string_lossy().into_owned(),
                natural_width: 100.0,
                natural_height: 100.0,
                edge: crate::editor::layers::Edge::Right,
            }],
            ..Default::default()
        };

        let json = state.to_json_value_in(&assets).unwrap();
        let text = serde_json::to_string(&json).unwrap();
        assert!(text.len() < 4096, "json len was {}", text.len());
        let bg = json["wallpaper"]["backgroundImage"].as_str().unwrap();
        let layer = json["layers"][0]["imageUrl"].as_str().unwrap();
        assert_eq!(bg, layer);
        assert!(Path::new(bg).starts_with(&assets));
        assert_eq!(std::fs::read(bg).unwrap(), payload);
        assert_eq!(std::fs::read_dir(&assets).unwrap().count(), 1);
    }
}
