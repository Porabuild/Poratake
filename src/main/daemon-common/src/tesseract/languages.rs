use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub const ENGLISH: &str = "eng";

const TRAINEDDATA_EXTENSION: &str = "traineddata";
const MAX_LANGUAGE_CODE_LENGTH: usize = 32;

pub fn is_language_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= MAX_LANGUAGE_CODE_LENGTH
        && code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub fn traineddata_file(directory: &Path, code: &str) -> PathBuf {
    directory.join(format!("{code}.{TRAINEDDATA_EXTENSION}"))
}

pub fn installed_languages(directories: &[PathBuf]) -> BTreeSet<String> {
    directories
        .iter()
        .filter_map(|directory| std::fs::read_dir(directory).ok())
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().and_then(|extension| extension.to_str()) == Some(TRAINEDDATA_EXTENSION)
                && path.is_file()
        })
        .filter_map(|path| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|code| is_language_code(code))
                .map(str::to_string)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tesseract::test_support::TempDirectory;

    #[test]
    fn accepts_tessdata_codes_and_rejects_paths() {
        for code in ["eng", "chi_sim", "srp_latn", "Latin"] {
            assert!(is_language_code(code), "{code}");
        }
        for code in [
            "",
            "../eng",
            "eng.traineddata",
            "eng+rus",
            "script/Latin",
            "é",
        ] {
            assert!(!is_language_code(code), "{code}");
        }
        assert!(!is_language_code(&"a".repeat(MAX_LANGUAGE_CODE_LENGTH + 1)));
    }

    #[test]
    fn lists_languages_across_every_directory() {
        let user = TempDirectory::new("installed-user");
        let bundled = TempDirectory::new("installed-bundled");
        user.write("rus.traineddata");
        user.write("notes.txt");
        user.write("bad.name.traineddata");
        bundled.write("eng.traineddata");
        bundled.write("rus.traineddata");
        std::fs::create_dir(bundled.path().join("deu.traineddata")).expect("directory");

        let installed = installed_languages(&[
            user.path().to_path_buf(),
            bundled.path().to_path_buf(),
            PathBuf::from("/nonexistent/poratake-tessdata"),
        ]);

        assert_eq!(
            installed.into_iter().collect::<Vec<_>>(),
            vec!["eng".to_string(), "rus".to_string()]
        );
    }
}
