#[cfg(any(target_os = "linux", all(unix, test)))]
mod downloader;
#[cfg(target_os = "linux")]
mod engine;
#[cfg(any(target_os = "linux", all(unix, test)))]
mod languages;

#[cfg(target_os = "linux")]
pub use engine::{export_to_daemon, is_available};

#[cfg(target_os = "linux")]
pub fn request_languages() -> Vec<String> {
    let Some(engine) = engine::engine() else {
        return Vec::new();
    };
    let locale = languages::system_locale();
    let automatic = languages::automatic(locale.as_deref());
    let preferred: Vec<String> = automatic.iter().map(|code| (*code).to_string()).collect();
    if let Err(error) = downloader::ensure_languages(
        &preferred,
        &engine.tessdata_dirs,
        &engine::user_tessdata_dir(),
    ) {
        eprintln!("[ocr] failed to fetch tessdata language(s): {error}");
    }
    let installed = poratake_daemon_common::tesseract::installed_languages(&engine.tessdata_dirs);
    languages::installed_selection(&automatic, &installed)
}

#[cfg(not(target_os = "linux"))]
pub fn request_languages() -> Vec<String> {
    Vec::new()
}
