use std::io::Read;

use crate::config::schema::RestProviderConfig;

const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

fn parse_path_segments(path: &str) -> Option<Vec<(String, bool)>> {
    let trimmed = path.trim();
    let trimmed = trimmed
        .strip_prefix("$.")
        .or_else(|| trimmed.strip_prefix('$'))
        .unwrap_or(trimmed);
    if trimmed.is_empty() {
        return None;
    }

    let mut segments = Vec::new();
    let chars = trimmed.as_bytes();
    let mut index = 0;

    while index < chars.len() {
        match chars[index] {
            b'.' => {
                index += 1;
            }
            b'[' => {
                index += 1;
                if index >= chars.len() {
                    return None;
                }
                let quote = match chars[index] {
                    b'\'' | b'"' => {
                        let q = chars[index];
                        index += 1;
                        Some(q)
                    }
                    _ => None,
                };
                let start = index;
                let mut end = index;
                let mut closed = false;
                while index < chars.len() {
                    let ch = chars[index];
                    if let Some(q) = quote {
                        if ch == q {
                            end = index;
                            index += 1;
                            closed = true;
                            break;
                        }
                    } else if ch == b']' {
                        end = index;
                        closed = true;
                        break;
                    }
                    index += 1;
                }
                if !closed || index >= chars.len() || chars[index] != b']' {
                    return None;
                }
                let key = &trimmed[start..end];
                index += 1;
                if !key.is_empty() {
                    segments.push((key.to_string(), quote.is_some()));
                }
            }
            _ => {
                let start = index;
                while index < chars.len() && chars[index] != b'.' && chars[index] != b'[' {
                    index += 1;
                }
                let segment = trimmed[start..index].trim();
                if !segment.is_empty() {
                    segments.push((segment.to_string(), false));
                }
            }
        }
    }

    (!segments.is_empty()).then_some(segments)
}

pub fn value_at_path<'a>(
    source: &'a serde_json::Value,
    path: &str,
) -> Option<&'a serde_json::Value> {
    let segments = parse_path_segments(path)?;
    let mut current = source;
    for (segment, quoted) in segments {
        current = match current {
            serde_json::Value::Array(items) if !quoted => {
                items.get(segment.parse::<usize>().ok()?)?
            }
            serde_json::Value::Object(map) => map.get(&segment)?,
            _ => return None,
        };
    }
    Some(current)
}

pub fn extract_url(body: &str, config: &RestProviderConfig) -> anyhow::Result<String> {
    let trimmed = body.trim();

    if config.response_is_plain_text {
        if trimmed.is_empty() {
            anyhow::bail!("Response body is empty");
        }
        return Ok(trimmed.to_string());
    }

    let path = config.response_url_path.trim();
    if path.is_empty() {
        anyhow::bail!("Response URL path is not configured");
    }

    let parsed: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|_| anyhow::anyhow!("Response is not valid JSON"))?;
    let value = value_at_path(&parsed, path)
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("URL not found at path \"{path}\" in response"))?;
    Ok(value.to_string())
}

struct ExactLength<R> {
    inner: R,
    remaining: u64,
}

impl<R: Read> Read for ExactLength<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let limit = self.remaining.min(buffer.len() as u64) as usize;
        if limit == 0 {
            return Ok(0);
        }
        let count = self.inner.read(&mut buffer[..limit])?;
        if count == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        self.remaining -= count as u64;
        Ok(count)
    }
}

fn strip_header_crlf(value: &str) -> String {
    value
        .chars()
        .filter(|&ch| ch != '\r' && ch != '\n')
        .collect()
}

fn escape_quoted_header_value(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\r' | '\n' => {}
            '\\' | '"' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            _ => escaped.push(ch),
        }
    }
    escaped
}

pub fn multipart_body(
    boundary: &str,
    field_name: &str,
    filename: &str,
    content_type: &str,
    payload: impl Read,
    payload_length: u64,
) -> (impl Read, u64) {
    let boundary = strip_header_crlf(boundary);
    let field_name = escape_quoted_header_value(field_name);
    let filename = escape_quoted_header_value(filename);
    let content_type = strip_header_crlf(content_type);
    let header = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{field_name}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
    );
    let footer = format!("\r\n--{boundary}--\r\n");

    let length = header.len() as u64 + payload_length + footer.len() as u64;
    let body = std::io::Cursor::new(header)
        .chain(ExactLength {
            inner: payload,
            remaining: payload_length,
        })
        .chain(std::io::Cursor::new(footer));
    (body, length)
}

fn boundary() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or_default();
    format!("----PoratakeBoundary{nanos:032x}")
}

fn apply_custom_headers<B>(
    mut request: ureq::RequestBuilder<B>,
    headers: &[crate::config::schema::RestHeader],
) -> ureq::RequestBuilder<B> {
    for header in headers {
        if header.key.trim().is_empty() {
            continue;
        }
        request = request.header(header.key.trim(), &header.value);
    }
    request
}

pub fn upload(
    config: &RestProviderConfig,
    filename: &str,
    content_type: &str,
    payload: impl Read,
    payload_length: u64,
) -> anyhow::Result<String> {
    if config.url.trim().is_empty() {
        anyhow::bail!("the upload URL is not configured");
    }
    let field_name = if config.file_field_name.trim().is_empty() {
        "file"
    } else {
        config.file_field_name.trim()
    };

    let boundary = boundary();
    let (mut body, body_length) = multipart_body(
        &boundary,
        field_name,
        filename,
        content_type,
        payload,
        payload_length,
    );

    let agent = super::build_agent(TIMEOUT);
    let request = apply_custom_headers(
        agent
            .post(&config.url)
            .header(
                "Content-Type",
                &format!("multipart/form-data; boundary={boundary}"),
            )
            .header("Content-Length", body_length),
        &config.headers,
    );

    let mut response = request
        .send(ureq::SendBody::from_reader(&mut body))
        .map_err(|error| anyhow::anyhow!("upload failed: {error}"))?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().unwrap_or_default();
    if !(200..300).contains(&status) {
        anyhow::bail!(
            "Upload failed: {status} - {}",
            text.chars().take(200).collect::<String>()
        );
    }
    extract_url(&text, config)
}

pub fn probe(config: &RestProviderConfig) -> anyhow::Result<()> {
    if config.url.trim().is_empty() {
        anyhow::bail!("the upload URL is not configured");
    }
    if !config.response_is_plain_text && config.response_url_path.trim().is_empty() {
        anyhow::bail!("the response URL path is not configured");
    }
    let agent = super::build_agent(std::time::Duration::from_secs(15));
    let response = apply_custom_headers(agent.head(&config.url), &config.headers)
        .call()
        .map_err(|error| anyhow::anyhow!("could not reach the endpoint: {error}"))?;
    let status = response.status().as_u16();
    if (200..300).contains(&status) || status == 405 {
        return Ok(());
    }
    anyhow::bail!("endpoint returned HTTP {status}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> RestProviderConfig {
        RestProviderConfig::default()
    }

    #[test]
    fn reads_plain_text_responses_verbatim() {
        let mut config = config();
        config.response_is_plain_text = true;
        assert_eq!(
            extract_url("  https://cdn.example.com/a.png \n", &config).unwrap(),
            "https://cdn.example.com/a.png"
        );
        assert!(extract_url("   ", &config).is_err());
    }

    #[test]
    fn walks_dotted_json_paths_with_array_indexes() {
        let body = r#"{"data":{"url":"https://x/d.png","files":[{"url":"https://x/y.png"}],"file.link":"https://x/z.png"},"items":[{"link":"https://x/i.png"}]}"#;
        let mut config = config();
        config.response_url_path = "data.url".into();
        assert_eq!(extract_url(body, &config).unwrap(), "https://x/d.png");

        config.response_url_path = "data.files.0.url".into();
        assert_eq!(extract_url(body, &config).unwrap(), "https://x/y.png");

        config.response_url_path = "data.files[0].url".into();
        assert_eq!(extract_url(body, &config).unwrap(), "https://x/y.png");

        config.response_url_path = "items[0].link".into();
        assert_eq!(extract_url(body, &config).unwrap(), "https://x/i.png");

        config.response_url_path = "$.data['file.link']".into();
        assert_eq!(extract_url(body, &config).unwrap(), "https://x/z.png");

        let root_array = r#"[{"url":"https://x/root.png"}]"#;
        config.response_url_path = "[0].url".into();
        assert_eq!(
            extract_url(root_array, &config).unwrap(),
            "https://x/root.png"
        );

        config.response_url_path = "data.missing".into();
        assert!(extract_url(body, &config).is_err());

        config.response_url_path = "data.files[0".into();
        assert!(extract_url(body, &config).is_err());
    }

    #[test]
    fn decodes_multibyte_utf8_bracketed_keys_in_json_paths() {
        let json: serde_json::Value = serde_json::from_str(
            r#"{"café":"https://x/cafe.png","nested":{"日本語":{"url":"https://x/jp.png"}}}"#,
        )
        .unwrap();
        assert_eq!(
            value_at_path(&json, "$['café']").and_then(|v| v.as_str()),
            Some("https://x/cafe.png")
        );
        assert_eq!(
            value_at_path(&json, r#"$.nested["日本語"].url"#).and_then(|v| v.as_str()),
            Some("https://x/jp.png")
        );
        assert_eq!(value_at_path(&json, "$['café"), None);
    }

    #[test]
    fn requires_a_configured_path_for_json_responses() {
        let config = config();
        assert!(extract_url("{}", &config)
            .unwrap_err()
            .to_string()
            .contains("Response URL path"));
    }

    #[test]
    fn multipart_body_wraps_the_payload() {
        let (mut reader, length) =
            multipart_body("BOUND", "file", "a.png", "image/png", &b"12345"[..], 5);
        let mut body = Vec::new();
        reader.read_to_end(&mut body).unwrap();
        assert_eq!(body.len() as u64, length);
        let text = String::from_utf8_lossy(&body);
        assert!(text.starts_with(
            "--BOUND\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\""
        ));
        assert!(text.contains("Content-Type: image/png\r\n\r\n12345\r\n--BOUND--\r\n"));
    }

    fn receive_upload(listener: std::net::TcpListener) -> (String, Vec<u8>) {
        use std::io::Write;

        let (mut stream, _) = listener.accept().unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .unwrap()
            .parse()
            .unwrap();
        let mut body = Vec::new();
        (&stream).take(length).read_to_end(&mut body).unwrap();
        if body.len() as u64 == length {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\nhttps://x/y.z")
                .unwrap();
        }
        (head, body)
    }

    #[test]
    fn uploads_stream_the_payload_with_an_exact_length() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut config = config();
        config.url = format!("http://{}/upload", listener.local_addr().unwrap());
        config.response_is_plain_text = true;
        let server = std::thread::spawn(move || receive_upload(listener));
        let payload: Vec<u8> = (0..300_000u32).map(|value| value as u8).collect();
        let url = upload(
            &config,
            "a.mp4",
            "video/mp4",
            &payload[..],
            payload.len() as u64,
        )
        .unwrap();
        assert_eq!(url, "https://x/y.z");
        let (head, body) = server.join().unwrap();
        assert_eq!(head.matches("content-length").count(), 1);
        assert!(!head.contains("transfer-encoding"));
        assert!(body
            .windows(payload.len())
            .any(|window| window == &payload[..]));
        assert!(body.ends_with(b"--\r\n"));
    }

    #[test]
    fn an_upload_that_ends_early_fails() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut config = config();
        config.url = format!("http://{}/upload", listener.local_addr().unwrap());
        config.response_is_plain_text = true;
        let server = std::thread::spawn(move || receive_upload(listener));
        assert!(upload(&config, "a.mp4", "video/mp4", &b"short"[..], 100).is_err());
        server.join().unwrap();
    }

    #[test]
    fn multipart_body_sanitizes_header_control_chars_and_quotes() {
        let payload = b"abc";
        let (mut body, length) = multipart_body(
            "bound\r\nX-Injected: 1",
            "file\"\r\nname",
            "shot\"\\test\r\nX-Evil: 2.png",
            "image/png\r\nX-Bad: 3",
            &payload[..],
            payload.len() as u64,
        );
        let mut bytes = Vec::new();
        body.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes.len() as u64, length);
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains(
            "Content-Disposition: form-data; name=\"file\\\"name\"; filename=\"shot\\\"\\\\testX-Evil: 2.png\"\r\nContent-Type: image/pngX-Bad: 3\r\n\r\nabc\r\n--boundX-Injected: 1--\r\n"
        ));
    }
}
