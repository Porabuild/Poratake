mod command;
mod languages;
mod pgm;
mod tessdata;
#[cfg(test)]
mod test_support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub use languages::{ENGLISH, installed_languages, is_language_code};
pub use pgm::encode_pgm;

use crate::process::run_with_input;

pub const BINARY_ENV: &str = "PORATAKE_TESSERACT_PATH";
pub const TESSDATA_DIRS_ENV: &str = "PORATAKE_TESSDATA_DIRS";
pub const RECOGNITION_TIMEOUT: Duration = Duration::from_secs(25);

const BINARY_NAME: &str = "tesseract";
const LANGUAGE_LIST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Engine {
    pub binary: PathBuf,
    pub tessdata_dirs: Vec<PathBuf>,
}

impl Engine {
    pub fn from_env() -> Option<Self> {
        let binary =
            crate::executable::resolve(std::env::var_os(BINARY_ENV).as_deref(), BINARY_NAME)?;
        let tessdata_dirs = std::env::var_os(TESSDATA_DIRS_ENV)
            .map(|value| std::env::split_paths(&value).collect())
            .unwrap_or_default();
        Some(Self {
            binary,
            tessdata_dirs,
        })
    }

    pub fn export_to(&self, command: &mut Command) {
        command.env(BINARY_ENV, &self.binary);
        if let Ok(directories) = std::env::join_paths(&self.tessdata_dirs) {
            command.env(TESSDATA_DIRS_ENV, directories);
        }
    }

    pub fn recognize(&self, languages: &[String], image: &[u8]) -> Result<String, String> {
        let view = tessdata::TessdataView::select(languages, &self.tessdata_dirs)?;
        let mut process = Command::new(&self.binary);
        process.args(command::recognition_args(languages, view.directory()));
        let output = run_with_input(&mut process, image, RECOGNITION_TIMEOUT)
            .map_err(|error| format!("Tesseract {error}"))?;
        if !output.status.success() {
            return Err(command::failure_message(&output));
        }
        Ok(command::recognized_text(&output.stdout))
    }
}

pub fn find_binary_on_path() -> Option<PathBuf> {
    crate::executable::find_on_path(BINARY_NAME)
}

pub fn reported_tessdata_dir(binary: &Path) -> Option<PathBuf> {
    let output = run_with_input(
        Command::new(binary).arg("--list-langs"),
        b"",
        LANGUAGE_LIST_TIMEOUT,
    )
    .ok()?;
    if !output.status.success() {
        return None;
    }
    command::reported_tessdata_directory(&output.stdout).filter(|directory| directory.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_support::TempDirectory;

    const FAKE_TESSERACT: &str = r#"#!/bin/sh
if [ "$1" = "--list-langs" ]; then
  printf 'List of available languages in "%s" (1):\neng\n' "$POR_TEST_TESSDATA"
  exit 0
fi
printf '%s\n' "$@" > "$0.args"
cat > "$0.stdin"
printf 'Hello\n\n  world \n\f'
"#;

    fn engine(directory: &TempDirectory, script: &str, tessdata_dirs: Vec<PathBuf>) -> Engine {
        Engine {
            binary: directory.executable("tesseract", script),
            tessdata_dirs,
        }
    }

    #[test]
    fn recognizes_a_greymap_through_the_engine_process() {
        let directory = TempDirectory::new("engine-recognize");
        let tessdata = TempDirectory::new("engine-recognize-data");
        tessdata.write("eng.traineddata");
        let engine = engine(
            &directory,
            FAKE_TESSERACT,
            vec![tessdata.path().to_path_buf()],
        );
        let image = encode_pgm(2, 1, &[0, 255]).expect("greymap");

        let text = engine
            .recognize(&["eng".into()], &image)
            .expect("recognized text");

        assert_eq!(text, "Hello\n  world");
        assert_eq!(
            std::fs::read(directory.path().join("tesseract.stdin")).expect("stdin"),
            image
        );
        let args = std::fs::read_to_string(directory.path().join("tesseract.args")).expect("args");
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            vec![
                "stdin",
                "stdout",
                "--tessdata-dir",
                tessdata.path().to_str().expect("utf-8 path"),
                "-l",
                "eng",
                "--oem",
                "1",
                "--psm",
                "11"
            ]
        );
    }

    #[test]
    fn reports_engine_failures_with_its_explanation() {
        let directory = TempDirectory::new("engine-failure");
        let engine = engine(
            &directory,
            "#!/bin/sh\ncat >/dev/null\necho 'Failed loading language eng' >&2\nexit 1\n",
            Vec::new(),
        );

        assert_eq!(
            engine.recognize(&["eng".into()], b"P5\n1 1\n255\n\0"),
            Err("Failed loading language eng".into())
        );
    }

    #[test]
    fn reports_missing_language_data_before_starting_the_engine() {
        let directory = TempDirectory::new("engine-missing-language");
        let tessdata = TempDirectory::new("engine-missing-language-data");
        let engine = engine(
            &directory,
            FAKE_TESSERACT,
            vec![tessdata.path().to_path_buf()],
        );

        assert_eq!(
            engine.recognize(&["eng".into()], b""),
            Err("Language data for 'eng' is not installed".into())
        );
        assert!(!directory.path().join("tesseract.args").exists());
    }

    #[test]
    fn reports_an_engine_that_cannot_start() {
        let engine = Engine {
            binary: PathBuf::from("/nonexistent/poratake-tesseract"),
            tessdata_dirs: Vec::new(),
        };

        let error = engine
            .recognize(&["eng".into()], b"")
            .expect_err("missing engine");

        assert!(
            error.starts_with("Tesseract failed to start the process"),
            "{error}"
        );
    }

    #[test]
    fn exports_the_engine_location_to_a_child_process() {
        let engine = Engine {
            binary: PathBuf::from("/opt/Poratake/binaries/tesseract/tesseract"),
            tessdata_dirs: vec![
                PathBuf::from("/home/user/.config/poratake/tessdata"),
                PathBuf::from("/opt/Poratake/binaries/tesseract/tessdata"),
            ],
        };
        let mut command = Command::new("true");
        engine.export_to(&mut command);
        let environment: Vec<_> = command.get_envs().collect();

        assert!(environment.contains(&(
            std::ffi::OsStr::new(BINARY_ENV),
            Some(std::ffi::OsStr::new(
                "/opt/Poratake/binaries/tesseract/tesseract"
            ))
        )));
        assert!(environment.contains(&(
            std::ffi::OsStr::new(TESSDATA_DIRS_ENV),
            Some(std::ffi::OsStr::new(
                "/home/user/.config/poratake/tessdata:/opt/Poratake/binaries/tesseract/tessdata"
            ))
        )));
    }

    #[test]
    fn reads_the_data_directory_an_engine_reports() {
        let directory = TempDirectory::new("engine-reported");
        let tessdata = TempDirectory::new("engine-reported-data");
        let script = FAKE_TESSERACT.replace(
            "$POR_TEST_TESSDATA",
            tessdata.path().to_str().expect("utf-8 path"),
        );
        let binary = directory.executable("tesseract", &script);

        assert_eq!(
            reported_tessdata_dir(&binary).as_deref(),
            Some(tessdata.path())
        );
    }
}
