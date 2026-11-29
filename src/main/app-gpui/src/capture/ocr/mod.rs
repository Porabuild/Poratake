#[cfg(target_os = "linux")]
mod engine;
#[cfg(any(test, target_os = "linux"))]
mod languages;

#[cfg(target_os = "linux")]
pub use engine::{export_to_daemon, is_available};

#[cfg(target_os = "linux")]
pub fn request_languages() -> Vec<String> {
    let Some(engine) = engine::engine() else {
        return Vec::new();
    };
    let installed = poratake_daemon_common::tesseract::installed_languages(&engine.tessdata_dirs);
    let locale = languages::system_locale();
    languages::installed_selection(&languages::automatic(locale.as_deref()), &installed)
}

#[cfg(not(target_os = "linux"))]
pub fn request_languages() -> Vec<String> {
    Vec::new()
}
