use std::ffi::OsString;
use std::path::Path;

use crate::contract::OcrRecognizeResult;
pub use crate::contract::normalize_ocr_box;
use crate::process::ProcessOutput;

const LSTM_ENGINE_MODE: &str = "1";
const SPARSE_TEXT_SEGMENTATION: &str = "11";
const TSV_HEADER_PREFIX: &str = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\t";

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

pub fn tsv_recognition_args(languages: &[String], tessdata: Option<&Path>) -> Vec<OsString> {
    let mut args = recognition_args(languages, tessdata);
    args.extend([
        "-c".into(),
        "tessedit_create_tsv=1".into(),
        "-c".into(),
        "tessedit_create_txt=0".into(),
    ]);
    args
}

pub fn parse_tsv_output(stdout: &[u8], image_width: u32, image_height: u32) -> OcrRecognizeResult {
    let decoded = String::from_utf8_lossy(stdout);
    let mut lines = decoded.lines().map(|line| line.trim_end_matches('\r'));
    let Some(header) = lines.next() else {
        return OcrRecognizeResult::default();
    };
    if !header.starts_with(TSV_HEADER_PREFIX) {
        return OcrRecognizeResult {
            text: recognized_text(stdout),
            boxes: Vec::new(),
        };
    }

    let mut grouped_lines: Vec<((i32, i32, i32, i32), Vec<String>)> = Vec::new();
    let mut boxes = Vec::new();

    for row in lines {
        let mut columns = row.splitn(12, '\t');
        let (
            Some(level),
            Some(page_num),
            Some(block_num),
            Some(par_num),
            Some(line_num),
            Some(word_num),
            Some(left),
            Some(top),
            Some(width),
            Some(height),
            Some(conf),
            Some(text),
        ) = (
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
        )
        else {
            continue;
        };
        if level.trim() != "5" {
            continue;
        }
        let Ok(word_index) = word_num.trim().parse::<i32>() else {
            continue;
        };
        if word_index <= 0 {
            continue;
        }
        let word = text.trim();
        if word.is_empty() {
            continue;
        }
        let key = (
            page_num.trim().parse::<i32>().unwrap_or(0),
            block_num.trim().parse::<i32>().unwrap_or(0),
            par_num.trim().parse::<i32>().unwrap_or(0),
            line_num.trim().parse::<i32>().unwrap_or(0),
        );
        if grouped_lines.last().is_some_and(|(last, _)| *last == key) {
            if let Some((_, words)) = grouped_lines.last_mut() {
                words.push(word.to_string());
            }
        } else {
            grouped_lines.push((key, vec![word.to_string()]));
        }

        let (Ok(x), Ok(y), Ok(w), Ok(h)) = (
            left.trim().parse::<f64>(),
            top.trim().parse::<f64>(),
            width.trim().parse::<f64>(),
            height.trim().parse::<f64>(),
        ) else {
            continue;
        };
        let confidence = conf
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| *value >= 0.0)
            .map(|value| (value / 100.0).clamp(0.0, 1.0));
        if let Some(ocr_box) = normalize_ocr_box(
            x,
            y,
            w,
            h,
            image_width,
            image_height,
            word.to_string(),
            confidence,
        ) {
            boxes.push(ocr_box);
        }
    }

    let joined_text = grouped_lines
        .into_iter()
        .map(|(_, words)| words.join(" "))
        .collect::<Vec<_>>()
        .join("\n");

    OcrRecognizeResult {
        text: joined_text,
        boxes,
    }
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

    #[test]
    fn tsv_recognition_args_enable_tsv_and_disable_txt_without_config_files() {
        let args = tsv_recognition_args(&["eng".into()], None);
        assert!(args.ends_with(
            &["-c", "tessedit_create_tsv=1", "-c", "tessedit_create_txt=0"].map(OsString::from)
        ));
    }

    #[test]
    fn parse_tsv_output_groups_lines_normalizes_boxes_and_falls_back_cleanly() {
        let tsv = concat!(
            "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\r\n",
            "4\t1\t1\t1\t1\t0\t10\t20\t80\t20\t-1\t\r\n",
            "5\t1\t1\t1\t1\t1\t10\t20\t30\t20\t96.5\tHello\r\n",
            "5\t1\t1\t1\t1\t2\t50\t20\t40\t20\t-1\tworld\r\n",
            "5\t1\t1\t1\t1\t3\t90\t20\t5\t20\t80\t   \r\n",
            "5\t1\t1\t2\t1\t1\t20\t60\t60\t20\t88.0\tLine2\r\n",
        );
        let parsed = parse_tsv_output(tsv.as_bytes(), 200, 100);
        assert_eq!(parsed.text, "Hello world\nLine2");
        assert_eq!(parsed.boxes.len(), 3);
        assert_eq!(parsed.boxes[0].text, "Hello");
        assert!((parsed.boxes[0].x - 0.05).abs() < 1e-12);
        assert!((parsed.boxes[0].y - 0.2).abs() < 1e-12);
        assert!((parsed.boxes[0].width - 0.15).abs() < 1e-12);
        assert!((parsed.boxes[0].height - 0.2).abs() < 1e-12);
        assert_eq!(parsed.boxes[0].confidence, Some(0.965));
        assert_eq!(parsed.boxes[1].confidence, None);
        assert_eq!(parsed.boxes[2].text, "Line2");

        let plain = parse_tsv_output(b"Hello\n  world\n\x0c", 200, 100);
        assert_eq!(plain.text, "Hello\n  world");
        assert!(plain.boxes.is_empty());
    }
}
