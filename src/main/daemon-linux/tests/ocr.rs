#![cfg(target_os = "linux")]

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Command, Stdio};

const FAKE_TESSERACT: &str = r#"#!/bin/sh
printf '%s\n' "$@" > "$0.args"
cat > "$0.stdin"
printf 'Poratake\n\n  OCR on Linux \n\f'
"#;

struct TestDirectory(std::path::PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("poratake-linux-ocr-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(path.join("tessdata")).expect("create OCR test directory");
        Self(path)
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.0.join(name)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn send(stdin: &mut std::process::ChildStdin, value: serde_json::Value) {
    writeln!(stdin, "{value}").expect("write daemon request");
    stdin.flush().expect("flush daemon request");
}

fn read(reader: &mut BufReader<std::process::ChildStdout>) -> serde_json::Value {
    let mut line = String::new();
    reader.read_line(&mut line).expect("read daemon response");
    serde_json::from_str(&line).expect("parse daemon response")
}

#[test]
fn headless_daemon_recognizes_text_with_the_configured_engine() {
    let directory = TestDirectory::new();
    let tesseract = directory.path("tesseract");
    std::fs::write(&tesseract, FAKE_TESSERACT).expect("write fake Tesseract");
    std::fs::set_permissions(&tesseract, std::fs::Permissions::from_mode(0o755))
        .expect("make fake Tesseract executable");
    let tessdata = directory.path("tessdata");
    std::fs::write(tessdata.join("eng.traineddata"), b"").expect("write English data");
    let image_path = directory.path("capture.png");
    image::GrayImage::from_raw(2, 1, vec![0, 255])
        .expect("image dimensions")
        .save(&image_path)
        .expect("write capture");

    let mut child = Command::new(env!("CARGO_BIN_EXE_poratake-daemon-linux"))
        .args(["--session", "headless"])
        .env("PORATAKE_TESSERACT_PATH", &tesseract)
        .env("PORATAKE_TESSDATA_DIRS", &tessdata)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn Linux daemon");
    let mut stdin = child.stdin.take().expect("daemon stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("daemon stdout"));
    assert_eq!(read(&mut reader)["data"]["backend"], "headless");

    send(
        &mut stdin,
        serde_json::json!({
            "id": "recognize",
            "module": "ocr",
            "method": "recognize",
            "params": { "imagePath": image_path, "languages": ["eng"] }
        }),
    );
    let response = read(&mut reader);
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["result"]["text"], "Poratake\n  OCR on Linux");
    assert_eq!(
        std::fs::read(directory.path("tesseract.stdin")).expect("engine input"),
        b"P5\n2 1\n255\n\x00\xff"
    );
    let args = std::fs::read_to_string(directory.path("tesseract.args")).expect("engine args");
    assert!(args.contains("--psm\n11\n"), "{args}");
    assert!(args.contains("-l\neng\n"), "{args}");

    send(
        &mut stdin,
        serde_json::json!({
            "id": "missing-language",
            "module": "ocr",
            "method": "recognize",
            "params": { "imagePath": image_path, "languages": ["jpn"] }
        }),
    );
    let response = read(&mut reader);
    assert_eq!(response["success"], false);
    assert_eq!(response["error"]["code"], "OCR_FAILED");

    send(
        &mut stdin,
        serde_json::json!({"id": "quit", "module": "system", "method": "quit"}),
    );
    assert_eq!(read(&mut reader)["success"], true);
    drop(stdin);
    assert!(child.wait().expect("wait for daemon").success());
}
