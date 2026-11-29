use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::languages::traineddata_file;

static NEXT_MERGED_VIEW: AtomicUsize = AtomicUsize::new(0);
const MERGED_VIEW_ATTEMPTS: usize = 16;

pub enum TessdataView {
    EngineDefault,
    Directory(PathBuf),
    Merged(MergedTessdata),
}

impl TessdataView {
    pub fn select(languages: &[String], directories: &[PathBuf]) -> Result<Self, String> {
        if directories.is_empty() {
            return Ok(Self::EngineDefault);
        }
        let mut sources = Vec::with_capacity(languages.len());
        for language in languages {
            let directory = directories
                .iter()
                .find(|directory| traineddata_file(directory, language).is_file())
                .ok_or_else(|| format!("Language data for '{language}' is not installed"))?;
            sources.push((language.as_str(), directory.as_path()));
        }
        let Some(&(_, first)) = sources.first() else {
            return Err("No recognition language was requested".into());
        };
        if sources.iter().all(|&(_, directory)| directory == first) {
            return Ok(Self::Directory(first.to_path_buf()));
        }
        MergedTessdata::create(&sources).map(Self::Merged)
    }

    pub fn directory(&self) -> Option<&Path> {
        match self {
            Self::EngineDefault => None,
            Self::Directory(directory) => Some(directory),
            Self::Merged(merged) => Some(&merged.0),
        }
    }
}

pub struct MergedTessdata(PathBuf);

impl MergedTessdata {
    fn create(sources: &[(&str, &Path)]) -> Result<Self, String> {
        let merged = Self(create_private_directory()?);
        for &(language, directory) in sources {
            std::os::unix::fs::symlink(
                traineddata_file(directory, language),
                traineddata_file(&merged.0, language),
            )
            .map_err(|error| format!("Failed to link language data for '{language}': {error}"))?;
        }
        Ok(merged)
    }
}

impl Drop for MergedTessdata {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn create_private_directory() -> Result<PathBuf, String> {
    use std::os::unix::fs::DirBuilderExt as _;

    let root = std::env::temp_dir();
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    for _ in 0..MERGED_VIEW_ATTEMPTS {
        let path = root.join(format!(
            "poratake-tessdata-{}-{}",
            std::process::id(),
            NEXT_MERGED_VIEW.fetch_add(1, Ordering::Relaxed)
        ));
        match builder.create(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("Failed to prepare language data: {error}")),
        }
    }
    Err("Failed to prepare language data: no free temporary directory".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tesseract::test_support::TempDirectory;

    fn codes(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn defers_to_the_engine_when_no_directories_are_known() {
        let view = TessdataView::select(&codes(&["eng"]), &[]).expect("engine default");
        assert!(matches!(view, TessdataView::EngineDefault));
        assert_eq!(view.directory(), None);
    }

    #[test]
    fn uses_one_directory_when_it_holds_every_language() {
        let user = TempDirectory::new("view-user");
        let bundled = TempDirectory::new("view-bundled");
        bundled.write("eng.traineddata");
        bundled.write("rus.traineddata");
        let directories = [user.path().to_path_buf(), bundled.path().to_path_buf()];

        let view = TessdataView::select(&codes(&["rus", "eng"]), &directories).expect("view");

        assert!(matches!(view, TessdataView::Directory(_)));
        assert_eq!(view.directory(), Some(bundled.path()));
    }

    #[test]
    fn prefers_the_earlier_directory_for_a_duplicated_language() {
        let user = TempDirectory::new("view-override-user");
        let bundled = TempDirectory::new("view-override-bundled");
        user.write("eng.traineddata");
        bundled.write("eng.traineddata");
        let directories = [user.path().to_path_buf(), bundled.path().to_path_buf()];

        let view = TessdataView::select(&codes(&["eng"]), &directories).expect("view");

        assert_eq!(view.directory(), Some(user.path()));
    }

    #[test]
    fn links_languages_from_several_directories_into_one_view() {
        let user = TempDirectory::new("view-merge-user");
        let bundled = TempDirectory::new("view-merge-bundled");
        user.write_bytes("rus.traineddata", b"russian");
        bundled.write_bytes("eng.traineddata", b"english");
        let directories = [user.path().to_path_buf(), bundled.path().to_path_buf()];

        let view = TessdataView::select(&codes(&["rus", "eng"]), &directories).expect("view");
        let merged = view.directory().expect("merged directory").to_path_buf();

        assert!(matches!(view, TessdataView::Merged(_)));
        assert_eq!(
            std::fs::read(merged.join("rus.traineddata")).expect("rus"),
            b"russian"
        );
        assert_eq!(
            std::fs::read(merged.join("eng.traineddata")).expect("eng"),
            b"english"
        );
        drop(view);
        assert!(!merged.exists());
    }

    #[test]
    fn reports_a_language_that_is_not_installed() {
        let bundled = TempDirectory::new("view-missing");
        bundled.write("eng.traineddata");

        let error = TessdataView::select(&codes(&["eng", "jpn"]), &[bundled.path().to_path_buf()])
            .err()
            .expect("missing language");

        assert_eq!(error, "Language data for 'jpn' is not installed");
    }
}
