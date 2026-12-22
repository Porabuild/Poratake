use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use gpui::RenderImage;
use herogpui::gpui;
use tiny_skia::Pixmap;

#[cfg(test)]
use super::hash::hash_of;
use super::{PatchImage, CACHE_TTL_FRAMES, DRAG_CACHE_TTL_FRAMES};
#[cfg(test)]
use crate::render::annotations::ScreenshotPaint;

pub(super) struct Entry {
    pub(super) patch: PatchImage,
    pub(super) frame: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum LayerBacking {
    Transparent,
    Effects,
    Image,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerSlot {
    Committed,
    Below,
    Selected,
    Draft,
    Above,
}

pub(super) struct CompositeEntry {
    pub(super) pixmap: Pixmap,
    pub(super) image: Arc<RenderImage>,
    pub(super) device_x: f64,
    pub(super) device_y: f64,
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
    pub(super) scale: f64,
    pub(super) surface_key: u64,
    pub(super) paint_hashes: Vec<u64>,
    pub(super) content_hash: u64,
    pub(super) frame: u64,
}

pub(super) struct SpriteEntry {
    pub(super) image: Arc<RenderImage>,
    pub(super) local_x: f64,
    pub(super) local_y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
    pub(super) frame: u64,
}

thread_local! {
    pub(super) static CACHE: RefCell<HashMap<u64, Entry>> = RefCell::new(HashMap::new());
    pub(super) static SPRITE_CACHE: RefCell<HashMap<u64, SpriteEntry>> = RefCell::new(HashMap::new());
    pub(super) static DRAG_CACHE: RefCell<HashMap<u64, Entry>> = RefCell::new(HashMap::new());
    pub(super) static COMPOSITE_CACHE: RefCell<HashMap<(Option<gpui::ImageId>, LayerSlot), CompositeEntry>> =
        RefCell::new(HashMap::new());
    pub(super) static RETIRED_IMAGES: RefCell<Vec<Arc<RenderImage>>> = const { RefCell::new(Vec::new()) };
    pub(super) static FRAME: Cell<u64> = const { Cell::new(0) };
}

pub fn advance_frame() {
    FRAME.with(|frame| frame.set(frame.get().wrapping_add(1)));
}

#[cfg(test)]
pub struct FrameKeys {
    pub(super) hashes: Vec<u64>,
}

#[cfg(test)]
pub fn begin_frame(visible: &[ScreenshotPaint<'_>]) -> FrameKeys {
    advance_frame();
    let hashes: Vec<u64> = visible.iter().map(|paint| hash_of(paint)).collect();
    FrameKeys { hashes }
}

pub fn clear_cache() {
    CACHE.with(|cache| cache.borrow_mut().clear());
    SPRITE_CACHE.with(|cache| cache.borrow_mut().clear());
    DRAG_CACHE.with(|cache| cache.borrow_mut().clear());
    COMPOSITE_CACHE.with(|cache| cache.borrow_mut().clear());
    RETIRED_IMAGES.with(|retired| retired.borrow_mut().clear());
}

fn evict_stale_entries(
    cache: &mut HashMap<u64, Entry>,
    frame: u64,
    ttl: u64,
    out: &mut Vec<Arc<RenderImage>>,
) {
    let stale: Vec<u64> = cache
        .iter()
        .filter(|(_, entry)| frame.saturating_sub(entry.frame) >= ttl)
        .map(|(key, _)| *key)
        .collect();
    for key in stale {
        if let Some(entry) = cache.remove(&key) {
            out.push(entry.patch.image);
        }
    }
}

pub fn end_frame(window: &mut gpui::Window) {
    let frame = FRAME.with(|frame| frame.get());
    let mut evicted: Vec<Arc<RenderImage>> = Vec::new();
    RETIRED_IMAGES.with(|retired| evicted.extend(retired.borrow_mut().drain(..)));
    CACHE.with(|cache| {
        evict_stale_entries(
            &mut cache.borrow_mut(),
            frame,
            CACHE_TTL_FRAMES,
            &mut evicted,
        );
    });
    DRAG_CACHE.with(|cache| {
        evict_stale_entries(
            &mut cache.borrow_mut(),
            frame,
            DRAG_CACHE_TTL_FRAMES,
            &mut evicted,
        );
    });
    SPRITE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let stale: Vec<u64> = cache
            .iter()
            .filter(|(_, entry)| frame.saturating_sub(entry.frame) >= CACHE_TTL_FRAMES)
            .map(|(key, _)| *key)
            .collect();
        for key in stale {
            if let Some(entry) = cache.remove(&key) {
                evicted.push(entry.image);
            }
        }
    });
    COMPOSITE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let stale: Vec<(Option<gpui::ImageId>, LayerSlot)> = cache
            .iter()
            .filter(|(_, entry)| frame.saturating_sub(entry.frame) >= CACHE_TTL_FRAMES)
            .map(|(key, _)| *key)
            .collect();
        for key in stale {
            if let Some(entry) = cache.remove(&key) {
                evicted.push(entry.image);
            }
        }
    });
    for image in evicted {
        let _ = window.drop_image(image);
    }
}

pub fn clear(window: &mut gpui::Window) {
    let mut evicted: Vec<Arc<RenderImage>> = Vec::new();
    RETIRED_IMAGES.with(|retired| evicted.extend(retired.borrow_mut().drain(..)));
    CACHE.with(|cache| {
        evicted.extend(
            cache
                .borrow_mut()
                .drain()
                .map(|(_, entry)| entry.patch.image),
        );
    });
    DRAG_CACHE.with(|cache| {
        evicted.extend(
            cache
                .borrow_mut()
                .drain()
                .map(|(_, entry)| entry.patch.image),
        );
    });
    SPRITE_CACHE.with(|cache| {
        evicted.extend(cache.borrow_mut().drain().map(|(_, entry)| entry.image));
    });
    COMPOSITE_CACHE.with(|cache| {
        evicted.extend(cache.borrow_mut().drain().map(|(_, entry)| entry.image));
    });
    for image in evicted {
        let _ = window.drop_image(image);
    }
}

pub(super) use crate::editor::export::render_image;
