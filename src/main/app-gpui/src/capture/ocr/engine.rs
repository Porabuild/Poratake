use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use poratake_daemon_common::tesseract::{
    find_binary_on_path, installed_languages, reported_tessdata_dir, Engine, BINARY_ENV, ENGLISH,
};

const BUNDLED_DIRECTORY: &str = "binaries/tesseract";
const BINARY_NAME: &str = "tesseract";
const BUNDLED_TESSDATA: &str = "tessdata";

static ENGINE: OnceLock<Engine> = OnceLock::new();

pub(super) fn user_tessdata_dir() -> PathBuf {
    crate::config::store::config_dir().join("tessdata")
}

pub fn engine() -> Option<&'static Engine> {
    if let Some(engine) = ENGINE.get() {
        return Some(engine);
    }
    let resolved = resolve()?;
    Some(ENGINE.get_or_init(|| resolved))
}

pub fn is_available() -> bool {
    engine().is_some_and(|engine| installed_languages(&engine.tessdata_dirs).contains(ENGLISH))
}

pub fn export_to_daemon(command: &mut Command) {
    if let Some(engine) = engine() {
        engine.export_to(command);
    }
}

fn resolve() -> Option<Engine> {
    let binary = binary_path()?;
    let engine_tessdata = engine_tessdata_dir(&binary)?;
    Some(Engine {
        binary,
        tessdata_dirs: vec![user_tessdata_dir(), engine_tessdata],
    })
}

fn binary_path() -> Option<PathBuf> {
    std::env::var_os(BINARY_ENV)
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| crate::util::resources::native_binary_path(BUNDLED_DIRECTORY, BINARY_NAME))
        .or_else(find_binary_on_path)
}

fn engine_tessdata_dir(binary: &Path) -> Option<PathBuf> {
    bundled_tessdata_dir(binary).or_else(|| reported_tessdata_dir(binary))
}

fn bundled_tessdata_dir(binary: &Path) -> Option<PathBuf> {
    Some(binary.parent()?.join(BUNDLED_TESSDATA)).filter(|directory| directory.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_language_data_sits_beside_the_engine() {
        let directory = tempfile::tempdir().expect("temp directory");
        let binary = directory.path().join(BINARY_NAME);
        std::fs::write(&binary, b"").expect("engine");

        assert_eq!(bundled_tessdata_dir(&binary), None);

        std::fs::create_dir(directory.path().join(BUNDLED_TESSDATA)).expect("tessdata");
        assert_eq!(
            bundled_tessdata_dir(&binary),
            Some(directory.path().join(BUNDLED_TESSDATA))
        );
    }
}
