use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use poratake_daemon_common::tesseract::is_language_code;

const TESSDATA_FAST_BASE_URL: &str =
    "https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/4.1.0";
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
const MIN_TRAINEDDATA_BYTES: u64 = 1024;
const PART_EXTENSION: &str = "part";

static DOWNLOAD_GUARD: Mutex<()> = Mutex::new(());

pub fn traineddata_file_name(code: &str) -> Result<String, String> {
    if !is_language_code(code) {
        return Err(format!("invalid OCR language code: {code}"));
    }
    Ok(format!("{code}.traineddata"))
}

fn download_url_with_base(base_url: &str, code: &str) -> Result<String, String> {
    let file_name = traineddata_file_name(code)?;
    let trimmed = base_url.trim().trim_end_matches('/');
    Ok(format!("{trimmed}/{file_name}"))
}

fn is_allowed_download_url(url: &str) -> bool {
    if let Some(rest) = url.strip_prefix("https://") {
        return !rest.is_empty() && !rest.starts_with('/');
    }
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    authority == "127.0.0.1"
        || authority == "localhost"
        || authority
            .strip_prefix("127.0.0.1:")
            .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
        || authority
            .strip_prefix("localhost:")
            .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
}

pub fn is_language_installed(code: &str, tessdata_dirs: &[PathBuf]) -> bool {
    let Ok(file_name) = traineddata_file_name(code) else {
        return false;
    };
    tessdata_dirs
        .iter()
        .any(|directory| directory.join(&file_name).is_file())
}

pub fn ensure_languages(
    languages: &[String],
    tessdata_dirs: &[PathBuf],
    user_dir: &Path,
) -> Result<(), String> {
    ensure_languages_from_base_url(TESSDATA_FAST_BASE_URL, languages, tessdata_dirs, user_dir)
}

pub fn ensure_languages_from_base_url(
    base_url: &str,
    languages: &[String],
    tessdata_dirs: &[PathBuf],
    user_dir: &Path,
) -> Result<(), String> {
    let mut errors = Vec::new();
    for code in languages {
        if is_language_installed(code, tessdata_dirs) {
            continue;
        }
        if let Err(error) = download_language_from_base_url(base_url, code, user_dir) {
            errors.push(format!("{code}: {error}"));
        }
    }
    if errors.is_empty() {
        return Ok(());
    }
    Err(errors.join("; "))
}

pub fn download_language_from_base_url(
    base_url: &str,
    code: &str,
    directory: &Path,
) -> Result<PathBuf, String> {
    let file_name = traineddata_file_name(code)?;
    let url = download_url_with_base(base_url, code)?;
    if !is_allowed_download_url(&url) {
        return Err("OCR download URL must use HTTPS".to_string());
    }
    let _guard = DOWNLOAD_GUARD
        .lock()
        .map_err(|_| "OCR download lock poisoned".to_string())?;
    let target = directory.join(&file_name);
    if target.is_file() {
        return Ok(target);
    }
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("could not create {}: {error}", directory.display()))?;

    let partial = directory.join(format!(
        "{file_name}.{PART_EXTENSION}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&partial);

    let agent = ureq::Agent::config_builder()
        .https_only(url.starts_with("https://"))
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .build()
        .new_agent();
    let mut response = agent
        .get(&url)
        .header("User-Agent", "Poratake")
        .call()
        .map_err(|error| format!("request failed: {error}"))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("unexpected HTTP status {status}"));
    }

    let result = stream_verified_payload(&mut response.body_mut().as_reader(), &partial);
    if let Err(error) = result {
        let _ = std::fs::remove_file(&partial);
        return Err(error);
    }

    if let Err(error) = std::fs::rename(&partial, &target) {
        let _ = std::fs::remove_file(&partial);
        return Err(format!("could not finalize {}: {error}", target.display()));
    }
    Ok(target)
}

fn stream_verified_payload(reader: &mut dyn Read, partial: &Path) -> Result<(), String> {
    let mut file = std::fs::File::create(partial)
        .map_err(|error| format!("could not create partial file: {error}"))?;
    let mut buffer = [0u8; 64 * 1024];
    let mut written: u64 = 0;
    let mut checked_header = false;

    loop {
        let count = reader
            .read(&mut buffer)
            .map_err(|error| format!("download read failed: {error}"))?;
        if count == 0 {
            break;
        }
        if !checked_header {
            checked_header = true;
            if looks_like_html(&buffer[..count]) {
                return Err("download returned HTML instead of traineddata".to_string());
            }
        }
        file.write_all(&buffer[..count])
            .map_err(|error| format!("download write failed: {error}"))?;
        written = written.saturating_add(count as u64);
    }

    file.flush()
        .map_err(|error| format!("download flush failed: {error}"))?;
    if written < MIN_TRAINEDDATA_BYTES {
        return Err(format!(
            "downloaded traineddata too small ({written} bytes)"
        ));
    }
    Ok(())
}

fn looks_like_html(prefix: &[u8]) -> bool {
    let trimmed = prefix
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .map(|offset| &prefix[offset..])
        .unwrap_or(&[]);
    let lower: Vec<u8> = trimmed
        .iter()
        .take(16)
        .map(u8::to_ascii_lowercase)
        .collect();
    lower.starts_with(b"<!doctype") || lower.starts_with(b"<html")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn serve_once(status: &str, body: Vec<u8>) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let address = listener.local_addr().expect("server addr");
        let status_line = status.to_string();
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0u8; 1024];
                let _ = stream.read(&mut request);
                let headers = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(headers.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        (format!("http://{address}"), handle)
    }

    #[test]
    fn validates_language_codes_and_builds_tessdata_fast_urls() {
        assert_eq!(
            download_url_with_base(TESSDATA_FAST_BASE_URL, "deu").expect("valid url"),
            "https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/4.1.0/deu.traineddata"
        );
        assert_eq!(
            download_url_with_base(TESSDATA_FAST_BASE_URL, "chi_sim").expect("valid script url"),
            "https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/4.1.0/chi_sim.traineddata"
        );
        assert!(download_url_with_base(TESSDATA_FAST_BASE_URL, "../etc/passwd").is_err());
        assert!(download_url_with_base(TESSDATA_FAST_BASE_URL, "").is_err());
        assert!(download_url_with_base(TESSDATA_FAST_BASE_URL, "eng.traineddata").is_err());
    }

    #[test]
    fn skips_download_when_language_is_already_installed() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("fra.traineddata"), b"existing").expect("seed file");
        let user_dir = tempfile::tempdir().expect("user dir");

        ensure_languages(
            &["fra".into()],
            &[dir.path().to_path_buf()],
            user_dir.path(),
        )
        .expect("cached language should not trigger network request");
        ensure_languages_from_base_url(
            "http://127.0.0.1:9",
            &["fra".into()],
            &[dir.path().to_path_buf()],
            user_dir.path(),
        )
        .expect("cached language should not trigger network request");
        assert!(!user_dir.path().join("fra.traineddata").exists());
    }

    #[test]
    fn downloads_traineddata_atomically_into_user_directory() {
        let payload = vec![0xAB_u8; 2048];
        let (base_url, handle) = serve_once("200 OK", payload.clone());
        let user_dir = tempfile::tempdir().expect("user dir");

        ensure_languages_from_base_url(&base_url, &["deu".into()], &[], user_dir.path())
            .expect("download should succeed");
        handle.join().expect("server thread");

        let saved = user_dir.path().join("deu.traineddata");
        assert_eq!(std::fs::read(&saved).expect("saved traineddata"), payload);
        let entries: Vec<_> = std::fs::read_dir(user_dir.path())
            .expect("read dir")
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn rejects_html_truncated_and_http_error_responses_without_leaving_files() {
        for (status, body) in [
            ("404 Not Found", b"not found".to_vec()),
            ("200 OK", b"<html><body>error</body></html>".repeat(64)),
            ("200 OK", vec![1u8; 32]),
        ] {
            let (base_url, handle) = serve_once(status, body);
            let user_dir = tempfile::tempdir().expect("user dir");

            let error = download_language_from_base_url(&base_url, "spa", user_dir.path())
                .expect_err("invalid response should fail");
            handle.join().expect("server thread");
            assert!(!error.is_empty());
            assert!(std::fs::read_dir(user_dir.path())
                .expect("read dir")
                .next()
                .is_none());
        }
    }

    #[test]
    fn rejects_non_https_urls_outside_loopback() {
        for base_url in [
            "http://example.com/tessdata",
            "http://127.0.0.1.evil.com/tessdata",
            "http://localhost.evil.com:8080/tessdata",
            "http://localhost@evil.com/tessdata",
            "ftp://example.com/tessdata",
        ] {
            let user_dir = tempfile::tempdir().expect("user dir");
            let error = download_language_from_base_url(base_url, "deu", user_dir.path())
                .expect_err("non-HTTPS remote URL should fail validation");
            assert!(error.contains("HTTPS"), "{error}");
            assert!(std::fs::read_dir(user_dir.path())
                .expect("read dir")
                .next()
                .is_none());
        }
        assert!(is_allowed_download_url(
            "https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/4.1.0/deu.traineddata"
        ));
        assert!(is_allowed_download_url(
            "http://localhost:8080/deu.traineddata"
        ));
        assert!(is_allowed_download_url(
            "http://127.0.0.1:8080/deu.traineddata"
        ));
    }
}
