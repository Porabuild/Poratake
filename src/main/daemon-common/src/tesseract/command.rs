use std::ffi::OsString;
use std::path::Path;

use crate::process::ProcessOutput;

const LSTM_ENGINE_MODE: &str = "1";
const SPARSE_TEXT_SEGMENTATION: &str = "11";

pub fn recognition_args(languages: &[String], tessdata: Option<&Path>) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["stdin".into(), "stdout".into()];
    if let Some(directory) = tessdata {
        args.push("--tessdata-dir".into());
        args.push(directory.into());
    }
    args.extend([
        "-l".into(),
        languages.join("+").into(),
        "--oem".into(),
        LSTM_ENGINE_MODE.into(),
        "--psm".into(),
        SPARSE_TEXT_SEGMENTATION.into(),
    ]);
    args
}

pub fn recognized_text(stdout: &[u8]) -> String {
    String::from_utf8_lossy(stdout)
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim_start().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn failure_message(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Tesseract exited with {}", output.status))
}

pub fn reported_tessdata_directory(list_languages_output: &[u8]) -> Option<std::path::PathBuf> {
    let output = String::from_utf8_lossy(list_languages_output);
    let header = output.lines().next()?;
    let quoted = header.strip_prefix("List of available languages in \"")?;
    let (directory, _) = quoted.rsplit_once('"')?;
    (!directory.is_empty()).then(|| directory.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_image_from_stdin_with_sparse_lstm_recognition() {
        assert_eq!(
            recognition_args(
                &["rus".into(), "eng".into()],
                Some(Path::new("/opt/Poratake/binaries/tesseract/tessdata"))
            ),
            [
                "stdin",
                "stdout",
                "--tessdata-dir",
                "/opt/Poratake/binaries/tesseract/tessdata",
                "-l",
                "rus+eng",
                "--oem",
                "1",
                "--psm",
                "11"
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn leaves_the_data_directory_to_the_engine_when_unknown() {
        let args = recognition_args(&["eng".into()], None);
        assert!(!args.contains(&OsString::from("--tessdata-dir")));
        assert_eq!(
            args[..4],
            ["stdin", "stdout", "-l", "eng"].map(OsString::from)
        );
    }

    #[test]
    fn keeps_text_lines_and_drops_blank_lines_and_the_page_break() {
        assert_eq!(
            recognized_text(b"File  Edit \n\n  View\n\nHello, world!\n\x0c"),
            "File  Edit\n  View\nHello, world!"
        );
        assert_eq!(recognized_text(b"\n\x0c\n"), "");
        assert_eq!(recognized_text("Привет\r\n".as_bytes()), "Привет");
    }

    #[test]
    fn explains_failures_with_the_last_stderr_line() {
        let output = ProcessOutput {
            status: exit_status(1),
            stdout: Vec::new(),
            stderr: b"Error opening data file eng.traineddata\nFailed loading language 'eng'\n\n"
                .to_vec(),
        };
        assert_eq!(failure_message(&output), "Failed loading language 'eng'");

        let silent = ProcessOutput {
            status: exit_status(1),
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        assert!(failure_message(&silent).starts_with("Tesseract exited with"));
    }

    #[test]
    fn parses_the_engine_data_directory_from_the_language_list() {
        assert_eq!(
            reported_tessdata_directory(
                b"List of available languages in \"/usr/share/tesseract-ocr/5/tessdata/\" (2):\neng\nosd\n"
            ),
            Some("/usr/share/tesseract-ocr/5/tessdata/".into())
        );
        assert_eq!(reported_tessdata_directory(b"tesseract 5.5.5\n"), None);
        assert_eq!(
            reported_tessdata_directory(b"List of available languages in \"\" (0):\n"),
            None
        );
    }

    #[cfg(unix)]
    fn exit_status(code: i32) -> std::process::ExitStatus {
        use std::os::unix::process::ExitStatusExt as _;
        std::process::ExitStatus::from_raw(code << 8)
    }
}
