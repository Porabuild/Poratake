use crate::cloud::sigv4::{self, PresignInput, SigningInput, EMPTY_PAYLOAD_HASH, UNSIGNED_PAYLOAD};
use crate::config::schema::S3ProviderConfig;

const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
const HEAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const PRESIGNED_TTL_SECS: u64 = 7 * 24 * 60 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Endpoint<'a> {
    scheme: &'a str,
    host: &'a str,
    base_path: &'a str,
}

fn strip_ascii_prefix<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let head = input.as_bytes().get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix.as_bytes()) {
        return None;
    }
    input.get(prefix.len()..)
}

fn parse_endpoint(endpoint: &str) -> Endpoint<'_> {
    let trimmed = endpoint.trim().trim_end_matches('/');
    let (scheme, rest) = if let Some(rest) = strip_ascii_prefix(trimmed, "http://") {
        ("http", rest)
    } else if let Some(rest) = strip_ascii_prefix(trimmed, "https://") {
        ("https", rest)
    } else {
        ("https", trimmed)
    };
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    match rest.find('/') {
        Some(index) => {
            let host = &rest[..index];
            let base_path = rest[index..].trim_end_matches('/');
            Endpoint {
                scheme,
                host,
                base_path,
            }
        }
        None => Endpoint {
            scheme,
            host: rest,
            base_path: "",
        },
    }
}

fn is_virtual_hosted(host: &str, bucket: &str) -> bool {
    let bucket = bucket.trim();
    let hostname = host.split(':').next().unwrap_or(host);
    let host_bytes = hostname.as_bytes();
    let bucket_bytes = bucket.as_bytes();
    !bucket_bytes.is_empty()
        && host_bytes
            .get(..bucket_bytes.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(bucket_bytes))
        && host_bytes.get(bucket_bytes.len()) == Some(&b'.')
}

fn base_url(endpoint: &str) -> String {
    let parsed = parse_endpoint(endpoint);
    format!("{}://{}{}", parsed.scheme, parsed.host, parsed.base_path)
}

fn bucket_uri(parsed: &Endpoint<'_>, bucket: &str) -> String {
    let bucket = bucket.trim();
    if is_virtual_hosted(parsed.host, bucket) {
        if parsed.base_path.is_empty() {
            "/".to_string()
        } else {
            parsed.base_path.to_string()
        }
    } else {
        format!(
            "{}/{}",
            parsed.base_path,
            encode_key(bucket.trim_matches('/'))
        )
    }
}

fn object_uri(parsed: &Endpoint<'_>, bucket: &str, key: &str) -> String {
    let encoded_key = encode_key(key.trim_start_matches('/'));
    if is_virtual_hosted(parsed.host, bucket) {
        format!("{}/{encoded_key}", parsed.base_path)
    } else {
        format!(
            "{}/{}/{encoded_key}",
            parsed.base_path,
            encode_key(bucket.trim().trim_matches('/'))
        )
    }
}

pub fn public_url(config: &S3ProviderConfig, key: &str) -> String {
    let encoded_key = encode_key(key.trim_start_matches('/'));
    if !config.custom_domain.trim().is_empty() {
        let domain = base_url(&config.custom_domain);
        return format!("{domain}/{encoded_key}");
    }
    let parsed = parse_endpoint(&config.endpoint);
    format!(
        "{}://{}{}",
        parsed.scheme,
        parsed.host,
        object_uri(&parsed, &config.bucket, key)
    )
}

pub fn object_key(config: &S3ProviderConfig, filename: &str) -> String {
    if config.path_prefix.trim().is_empty() {
        filename.to_string()
    } else {
        format!("{}{filename}", config.path_prefix)
    }
}

/// Percent-encodes a key the way S3 canonical URIs expect: every byte outside
/// the unreserved set, with `/` kept as a path separator.
pub fn encode_key(key: &str) -> String {
    key.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (byte as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

fn missing_field(config: &S3ProviderConfig) -> Option<&'static str> {
    if config.endpoint.trim().is_empty() {
        return Some("endpoint");
    }
    if config.bucket.trim().is_empty() {
        return Some("bucket");
    }
    if config.access_key_id.trim().is_empty() {
        return Some("access key");
    }
    if config.secret_access_key.trim().is_empty() {
        return Some("secret key");
    }
    None
}

fn apply_signed_headers<B>(
    mut request: ureq::RequestBuilder<B>,
    headers: &[(String, String)],
) -> ureq::RequestBuilder<B> {
    for (name, value) in headers {
        if name == "host" {
            continue;
        }
        request = request.header(name, value);
    }
    request
}

fn acl_header(config: &S3ProviderConfig) -> Option<&str> {
    let acl = config.acl.trim();
    if acl.is_empty() || acl == "private" {
        None
    } else {
        Some(acl)
    }
}

pub fn presigned_get_url(
    config: &S3ProviderConfig,
    key: &str,
    expires_secs: u64,
) -> anyhow::Result<String> {
    presigned_get_url_at(config, key, expires_secs, chrono::Utc::now())
}

pub fn presigned_get_url_at(
    config: &S3ProviderConfig,
    key: &str,
    expires_secs: u64,
    at: chrono::DateTime<chrono::Utc>,
) -> anyhow::Result<String> {
    if let Some(field) = missing_field(config) {
        anyhow::bail!("the S3 {field} is not configured");
    }
    let parsed = parse_endpoint(&config.endpoint);
    let canonical_uri = object_uri(&parsed, &config.bucket, key);
    let amz_date = sigv4::amz_date(at);
    let query = sigv4::presign_query(PresignInput {
        method: "GET",
        host: parsed.host,
        canonical_uri: &canonical_uri,
        region: config.region.trim(),
        access_key_id: config.access_key_id.trim(),
        secret_access_key: config.secret_access_key.trim(),
        amz_date: &amz_date,
        expires_secs,
        extra_query: &[],
    });
    Ok(format!(
        "{}://{}{canonical_uri}?{query}",
        parsed.scheme, parsed.host
    ))
}

fn classify_head_bucket_status(status: u16) -> anyhow::Result<()> {
    match status {
        200..=299 => Ok(()),
        301 | 307 | 308 => {
            anyhow::bail!("bucket check failed ({status}): verify region and endpoint")
        }
        403 => anyhow::bail!(
            "bucket check failed (403 Forbidden): verify access key, secret key, region, and bucket permissions"
        ),
        404 => anyhow::bail!(
            "bucket check failed (404 Not Found): verify bucket name and endpoint"
        ),
        _ => anyhow::bail!("bucket check failed: {status}"),
    }
}

pub fn upload(
    config: &S3ProviderConfig,
    filename: &str,
    content_type: &str,
    bytes: Vec<u8>,
) -> anyhow::Result<String> {
    if let Some(field) = missing_field(config) {
        anyhow::bail!("the S3 {field} is not configured");
    }

    let parsed = parse_endpoint(&config.endpoint);
    let key = object_key(config, filename);
    let canonical_uri = object_uri(&parsed, &config.bucket, &key);
    let amz_date = sigv4::amz_date(chrono::Utc::now());
    let mut extra_headers = vec![("content-type".to_string(), content_type.to_string())];
    let explicit_acl = acl_header(config);
    if let Some(acl) = explicit_acl {
        extra_headers.push(("x-amz-acl".to_string(), acl.to_string()));
    }

    let signed = sigv4::sign(SigningInput {
        method: "PUT",
        host: parsed.host,
        canonical_uri: &canonical_uri,
        canonical_query: "",
        region: config.region.trim(),
        access_key_id: config.access_key_id.trim(),
        secret_access_key: config.secret_access_key.trim(),
        payload_hash: UNSIGNED_PAYLOAD,
        amz_date: &amz_date,
        extra_headers: &extra_headers,
    });

    let agent = super::build_agent(TIMEOUT);
    let url = format!("{}://{}{canonical_uri}", parsed.scheme, parsed.host);
    let request = apply_signed_headers(agent.put(&url), &signed.headers);

    let mut response = request
        .send(&bytes[..])
        .map_err(|error| anyhow::anyhow!("S3 upload failed: {error}"))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let text = response.body_mut().read_to_string().unwrap_or_default();
        anyhow::bail!(
            "S3 upload failed: {status} - {}",
            text.chars().take(200).collect::<String>()
        );
    }

    if explicit_acl.is_none() && config.custom_domain.trim().is_empty() {
        presigned_get_url(config, &key, PRESIGNED_TTL_SECS)
    } else {
        Ok(public_url(config, &key))
    }
}

pub fn head_bucket(config: &S3ProviderConfig) -> anyhow::Result<()> {
    if let Some(field) = missing_field(config) {
        anyhow::bail!("the S3 {field} is not configured");
    }

    let parsed = parse_endpoint(&config.endpoint);
    let canonical_uri = bucket_uri(&parsed, &config.bucket);
    let amz_date = sigv4::amz_date(chrono::Utc::now());
    let signed = sigv4::sign(SigningInput {
        method: "HEAD",
        host: parsed.host,
        canonical_uri: &canonical_uri,
        canonical_query: "",
        region: config.region.trim(),
        access_key_id: config.access_key_id.trim(),
        secret_access_key: config.secret_access_key.trim(),
        payload_hash: EMPTY_PAYLOAD_HASH,
        amz_date: &amz_date,
        extra_headers: &[],
    });

    let agent = super::build_agent(HEAD_TIMEOUT);
    let url = format!("{}://{}{canonical_uri}", parsed.scheme, parsed.host);
    let request = apply_signed_headers(agent.head(&url), &signed.headers);

    let response = request
        .call()
        .map_err(|error| anyhow::anyhow!("bucket check failed: {error}"))?;
    classify_head_bucket_status(response.status().as_u16())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> S3ProviderConfig {
        S3ProviderConfig {
            endpoint: "s3.amazonaws.com".into(),
            region: "us-east-1".into(),
            bucket: "shots".into(),
            access_key_id: "AKIA".into(),
            secret_access_key: "secret".into(),
            path_prefix: String::new(),
            custom_domain: String::new(),
            acl: "private".into(),
        }
    }

    fn spawn_stub_server(
        status: u16,
        body: &'static str,
    ) -> (
        String,
        std::sync::mpsc::Receiver<String>,
        std::thread::JoinHandle<()>,
    ) {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let header_end = loop {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break raw.len();
                }
                raw.extend_from_slice(&buf[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
            let content_length = head
                .lines()
                .find_map(|line| {
                    let (name, val) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| val.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while raw.len() < header_end + content_length {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
            }
            let _ = tx.send(head);
            let reason = match status {
                200 => "OK",
                403 => "Forbidden",
                404 => "Not Found",
                _ => "Error",
            };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        });
        (format!("http://{addr}"), rx, handle)
    }

    #[test]
    fn builds_public_urls_like_the_renderer() {
        let mut config = config();
        assert_eq!(
            public_url(&config, "a.png"),
            "https://s3.amazonaws.com/shots/a.png"
        );

        config.endpoint = "https://shots.s3.amazonaws.com".into();
        assert_eq!(
            public_url(&config, "a.png"),
            "https://shots.s3.amazonaws.com/a.png"
        );

        config.custom_domain = "https://cdn.example.com/".into();
        assert_eq!(
            public_url(&config, "a.png"),
            "https://cdn.example.com/a.png"
        );
    }

    #[test]
    fn prefixes_keys_when_configured() {
        let mut config = config();
        assert_eq!(object_key(&config, "a.png"), "a.png");
        config.path_prefix = "screenshots/".into();
        assert_eq!(object_key(&config, "a.png"), "screenshots/a.png");
    }

    #[test]
    fn percent_encodes_keys_but_keeps_separators() {
        assert_eq!(encode_key("shots/My Shot.png"), "shots/My%20Shot.png");
        assert_eq!(encode_key("a-b_c.d~e"), "a-b_c.d~e");
    }

    #[test]
    fn reports_the_first_missing_credential() {
        let mut config = config();
        assert_eq!(missing_field(&config), None);
        config.bucket = String::new();
        assert_eq!(missing_field(&config), Some("bucket"));
        config.endpoint = String::new();
        assert_eq!(missing_field(&config), Some("endpoint"));
    }

    #[test]
    fn parses_endpoint_scheme_host_base_path_and_virtual_hosting() {
        assert_eq!(
            parse_endpoint("https://s3.example.com/"),
            Endpoint {
                scheme: "https",
                host: "s3.example.com",
                base_path: "",
            }
        );
        assert_eq!(
            parse_endpoint("http://127.0.0.1:9000/s3/"),
            Endpoint {
                scheme: "http",
                host: "127.0.0.1:9000",
                base_path: "/s3",
            }
        );
        assert_eq!(base_url("s3.example.com"), "https://s3.example.com");
        assert_eq!(base_url("http://localhost:9000/"), "http://localhost:9000");
        assert!(is_virtual_hosted("shots.s3.amazonaws.com", "shots"));
        assert!(is_virtual_hosted("shots.s3.example.com:9000", "shots"));
        assert!(!is_virtual_hosted("myshots.s3.amazonaws.com", "shots"));
        assert!(!is_virtual_hosted("s3.shots.example.com", "shots"));
    }

    #[test]
    fn presigned_get_url_respects_path_style_virtual_host_and_http() {
        use chrono::TimeZone as _;

        let at = chrono::Utc.with_ymd_and_hms(2026, 3, 7, 9, 5, 4).unwrap();
        let mut config = config();
        config.endpoint = "http://127.0.0.1:9000/minio".into();
        let path_style = presigned_get_url_at(&config, "dir/My Shot.png", 604_800, at).unwrap();
        assert!(path_style.starts_with(
            "http://127.0.0.1:9000/minio/shots/dir/My%20Shot.png?X-Amz-Algorithm=AWS4-HMAC-SHA256"
        ));
        assert!(path_style.contains("X-Amz-Expires=604800"));
        assert!(path_style.contains("X-Amz-SignedHeaders=host"));
        assert!(path_style.contains("&X-Amz-Signature="));

        config.endpoint = "https://shots.s3.us-east-1.amazonaws.com".into();
        let virtual_host = presigned_get_url_at(&config, "a.png", 300, at).unwrap();
        assert!(virtual_host.starts_with(
            "https://shots.s3.us-east-1.amazonaws.com/a.png?X-Amz-Algorithm=AWS4-HMAC-SHA256"
        ));
        assert!(!virtual_host.contains("/shots/a.png"));
    }

    #[test]
    fn upload_honors_acl_and_returns_presigned_or_public_url() {
        let (endpoint, rx, handle) = spawn_stub_server(200, "");
        let mut config = config();
        config.endpoint = endpoint;
        config.region = "auto".into();
        config.acl = "private".into();

        let url = upload(&config, "shot.webp", "image/webp", b"webp".to_vec()).unwrap();
        let req = rx.recv().unwrap();
        handle.join().unwrap();
        assert!(req.starts_with("PUT /shots/shot.webp HTTP/1.1"));
        assert!(req
            .to_ascii_lowercase()
            .contains("content-type: image/webp"));
        assert!(!req.to_ascii_lowercase().contains("x-amz-acl"));
        assert!(url.contains("/shots/shot.webp?"));
        assert!(url.contains("X-Amz-Expires=604800"));

        let (endpoint, rx, handle) = spawn_stub_server(200, "");
        config.endpoint = endpoint;
        config.acl = "public-read".into();
        let url = upload(&config, "shot.png", "image/png", b"png".to_vec()).unwrap();
        let req = rx.recv().unwrap();
        handle.join().unwrap();
        let lower = req.to_ascii_lowercase();
        assert!(lower.contains("x-amz-acl: public-read"));
        assert!(lower
            .contains("signedheaders=content-type;host;x-amz-acl;x-amz-content-sha256;x-amz-date"));
        assert_eq!(url, format!("{}/shots/shot.png", config.endpoint));

        let (endpoint, _rx, handle) = spawn_stub_server(200, "");
        config.endpoint = endpoint;
        config.acl = String::new();
        config.custom_domain = "https://cdn.example.com/".into();
        let url = upload(&config, "shot.png", "image/png", b"png".to_vec()).unwrap();
        handle.join().unwrap();
        assert_eq!(url, "https://cdn.example.com/shot.png");
    }

    #[test]
    fn head_bucket_handles_custom_endpoints_and_status_codes() {
        let (endpoint, rx, handle) = spawn_stub_server(200, "");
        let mut config = config();
        config.endpoint = format!("{endpoint}/s3");
        config.region = String::new();
        assert!(head_bucket(&config).is_ok());
        let req = rx.recv().unwrap();
        handle.join().unwrap();
        assert!(req.starts_with("HEAD /s3/shots HTTP/1.1"));
        assert!(req.contains("/auto/s3/aws4_request"));

        let (endpoint, _rx, handle) = spawn_stub_server(403, "");
        config.endpoint = endpoint;
        let err = head_bucket(&config).unwrap_err().to_string();
        handle.join().unwrap();
        assert!(err.contains("403"), "{err}");

        let (endpoint, _rx, handle) = spawn_stub_server(404, "");
        config.endpoint = endpoint;
        let err = head_bucket(&config).unwrap_err().to_string();
        handle.join().unwrap();
        assert!(err.contains("404"), "{err}");

        assert!(classify_head_bucket_status(200).is_ok());
        assert!(classify_head_bucket_status(301)
            .unwrap_err()
            .to_string()
            .contains("301"));
    }

    #[test]
    fn handles_multibyte_utf8_endpoints_and_buckets_without_panicking() {
        assert_eq!(
            parse_endpoint("café.example.com"),
            Endpoint {
                scheme: "https",
                host: "café.example.com",
                base_path: "",
            }
        );
        assert_eq!(
            parse_endpoint("日本語.s3.example.com/path/"),
            Endpoint {
                scheme: "https",
                host: "日本語.s3.example.com",
                base_path: "/path",
            }
        );
        assert_eq!(
            parse_endpoint("HTTP://café.example.com/s3/"),
            Endpoint {
                scheme: "http",
                host: "café.example.com",
                base_path: "/s3",
            }
        );
        assert!(!is_virtual_hosted("ééé.s3.example.com", "aa"));
        assert!(is_virtual_hosted("café.s3.example.com:9000", "café"));
        assert!(!is_virtual_hosted("café", "café"));

        let mut utf8_config = config();
        utf8_config.endpoint = "https://日本語.example.com".into();
        utf8_config.bucket = "café".into();
        assert_eq!(
            public_url(&utf8_config, "shot.png"),
            "https://日本語.example.com/caf%C3%A9/shot.png"
        );
    }
}
