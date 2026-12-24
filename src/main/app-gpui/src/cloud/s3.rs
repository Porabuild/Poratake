use std::io::{self, Read};
use std::path::Path;

use crate::cloud::sigv4::{self, PresignInput, SigningInput, EMPTY_PAYLOAD_HASH, UNSIGNED_PAYLOAD};
use crate::config::schema::S3ProviderConfig;

const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
const HEAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const PRESIGNED_TTL_SECS: u64 = 7 * 24 * 60 * 60;
const MULTIPART_PART_SIZE: usize = 8 * 1024 * 1024;
const MULTIPART_THRESHOLD: u64 = MULTIPART_PART_SIZE as u64;
const MAX_MULTIPART_PARTS: u32 = 10_000;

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
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(key.len());
    for byte in key.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char);
            }
            other => {
                out.push('%');
                out.push(HEX[(other >> 4) as usize] as char);
                out.push(HEX[(other & 0x0f) as usize] as char);
            }
        }
    }
    out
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

fn finalize_url(
    config: &S3ProviderConfig,
    key: &str,
    explicit_acl: Option<&str>,
) -> anyhow::Result<String> {
    if explicit_acl.is_none() && config.custom_domain.trim().is_empty() {
        presigned_get_url(config, key, PRESIGNED_TTL_SECS)
    } else {
        Ok(public_url(config, key))
    }
}

fn sign_request(
    config: &S3ProviderConfig,
    parsed: &Endpoint<'_>,
    method: &str,
    canonical_uri: &str,
    canonical_query: &str,
    payload_hash: &str,
    extra_headers: &[(String, String)],
) -> sigv4::SignedRequest {
    let amz_date = sigv4::amz_date(chrono::Utc::now());
    sigv4::sign(SigningInput {
        method,
        host: parsed.host,
        canonical_uri,
        canonical_query,
        region: config.region.trim(),
        access_key_id: config.access_key_id.trim(),
        secret_access_key: config.secret_access_key.trim(),
        payload_hash,
        amz_date: &amz_date,
        extra_headers,
    })
}

fn request_url(parsed: &Endpoint<'_>, canonical_uri: &str, query: &str) -> String {
    if query.is_empty() {
        format!("{}://{}{canonical_uri}", parsed.scheme, parsed.host)
    } else {
        format!("{}://{}{canonical_uri}?{query}", parsed.scheme, parsed.host)
    }
}

fn unescape_xml(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn escape_xml_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open_prefix = format!("<{tag}");
    let close_tag = format!("</{tag}>");
    let mut search = xml;
    while let Some(start) = search.find(&open_prefix) {
        let after_name = &search[start + open_prefix.len()..];
        let next = after_name.as_bytes().first().copied();
        if !matches!(next, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')) {
            search = after_name;
            continue;
        }
        let open_end = after_name.find('>')?;
        let content_start = &after_name[open_end + 1..];
        let close_pos = content_start.find(&close_tag)?;
        let value = unescape_xml(content_start[..close_pos].trim());
        return (!value.is_empty()).then_some(value);
    }
    None
}

fn complete_multipart_xml(parts: &[(u32, String)]) -> String {
    use std::fmt::Write as _;

    let mut xml = String::from("<CompleteMultipartUpload>");
    for (part_number, etag) in parts {
        let escaped = escape_xml_text(etag);
        let _ = write!(
            xml,
            "<Part><PartNumber>{part_number}</PartNumber><ETag>{escaped}</ETag></Part>"
        );
    }
    xml.push_str("</CompleteMultipartUpload>");
    xml
}

fn read_part(reader: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0usize;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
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
    let mut extra_headers = vec![("content-type".to_string(), content_type.to_string())];
    let explicit_acl = acl_header(config);
    if let Some(acl) = explicit_acl {
        extra_headers.push(("x-amz-acl".to_string(), acl.to_string()));
    }

    let signed = sign_request(
        config,
        &parsed,
        "PUT",
        &canonical_uri,
        "",
        UNSIGNED_PAYLOAD,
        &extra_headers,
    );

    let agent = super::build_agent(TIMEOUT);
    let url = request_url(&parsed, &canonical_uri, "");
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

    finalize_url(config, &key, explicit_acl)
}

pub fn upload_file(
    config: &S3ProviderConfig,
    filename: &str,
    content_type: &str,
    path: &Path,
) -> anyhow::Result<String> {
    if let Some(field) = missing_field(config) {
        anyhow::bail!("the S3 {field} is not configured");
    }
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    if size <= MULTIPART_THRESHOLD {
        let mut bytes = Vec::with_capacity(size as usize);
        file.read_to_end(&mut bytes)?;
        return upload(config, filename, content_type, bytes);
    }
    upload_multipart_reader(
        config,
        filename,
        content_type,
        &mut file,
        MULTIPART_PART_SIZE,
    )
}

fn create_multipart_upload(
    agent: &ureq::Agent,
    config: &S3ProviderConfig,
    parsed: &Endpoint<'_>,
    canonical_uri: &str,
    content_type: &str,
    explicit_acl: Option<&str>,
) -> anyhow::Result<String> {
    let query = sigv4::canonical_query_string(&[("uploads", "")]);
    let mut extra_headers = vec![("content-type".to_string(), content_type.to_string())];
    if let Some(acl) = explicit_acl {
        extra_headers.push(("x-amz-acl".to_string(), acl.to_string()));
    }
    let signed = sign_request(
        config,
        parsed,
        "POST",
        canonical_uri,
        &query,
        EMPTY_PAYLOAD_HASH,
        &extra_headers,
    );
    let url = request_url(parsed, canonical_uri, &query);
    let mut response = apply_signed_headers(agent.post(&url), &signed.headers)
        .send(&[][..])
        .map_err(|error| anyhow::anyhow!("S3 multipart create failed: {error}"))?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().unwrap_or_default();
    if !(200..300).contains(&status) {
        anyhow::bail!(
            "S3 multipart create failed: {status} - {}",
            text.chars().take(200).collect::<String>()
        );
    }
    extract_xml_tag(&text, "UploadId")
        .ok_or_else(|| anyhow::anyhow!("S3 multipart create response missing UploadId"))
}

fn upload_part(
    agent: &ureq::Agent,
    config: &S3ProviderConfig,
    parsed: &Endpoint<'_>,
    canonical_uri: &str,
    upload_id: &str,
    part_number: u32,
    bytes: &[u8],
) -> anyhow::Result<String> {
    let part_text = part_number.to_string();
    let query = sigv4::canonical_query_string(&[
        ("partNumber", part_text.as_str()),
        ("uploadId", upload_id),
    ]);
    let signed = sign_request(
        config,
        parsed,
        "PUT",
        canonical_uri,
        &query,
        UNSIGNED_PAYLOAD,
        &[],
    );
    let url = request_url(parsed, canonical_uri, &query);
    let mut response = apply_signed_headers(agent.put(&url), &signed.headers)
        .send(bytes)
        .map_err(|error| anyhow::anyhow!("S3 part {part_number} upload failed: {error}"))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let text = response.body_mut().read_to_string().unwrap_or_default();
        anyhow::bail!(
            "S3 part {part_number} upload failed: {status} - {}",
            text.chars().take(200).collect::<String>()
        );
    }
    response
        .headers()
        .get("etag")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("S3 part {part_number} response missing ETag"))
}

fn complete_multipart_upload(
    agent: &ureq::Agent,
    config: &S3ProviderConfig,
    parsed: &Endpoint<'_>,
    canonical_uri: &str,
    upload_id: &str,
    parts: &[(u32, String)],
) -> anyhow::Result<()> {
    let query = sigv4::canonical_query_string(&[("uploadId", upload_id)]);
    let body = complete_multipart_xml(parts);
    let payload_hash = sigv4::sha256_hex(body.as_bytes());
    let extra_headers = vec![("content-type".to_string(), "application/xml".to_string())];
    let signed = sign_request(
        config,
        parsed,
        "POST",
        canonical_uri,
        &query,
        &payload_hash,
        &extra_headers,
    );
    let url = request_url(parsed, canonical_uri, &query);
    let mut response = apply_signed_headers(agent.post(&url), &signed.headers)
        .send(body.as_bytes())
        .map_err(|error| anyhow::anyhow!("S3 multipart complete failed: {error}"))?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().unwrap_or_default();
    if !(200..300).contains(&status) || text.contains("<Error>") {
        anyhow::bail!(
            "S3 multipart complete failed: {status} - {}",
            text.chars().take(200).collect::<String>()
        );
    }
    Ok(())
}

fn abort_multipart_upload(
    config: &S3ProviderConfig,
    parsed: &Endpoint<'_>,
    canonical_uri: &str,
    upload_id: &str,
) {
    let query = sigv4::canonical_query_string(&[("uploadId", upload_id)]);
    let signed = sign_request(
        config,
        parsed,
        "DELETE",
        canonical_uri,
        &query,
        EMPTY_PAYLOAD_HASH,
        &[],
    );
    let url = request_url(parsed, canonical_uri, &query);
    let agent = super::build_agent(HEAD_TIMEOUT);
    let _ = apply_signed_headers(agent.delete(&url), &signed.headers).call();
}

fn upload_multipart_reader(
    config: &S3ProviderConfig,
    filename: &str,
    content_type: &str,
    reader: &mut impl Read,
    part_size: usize,
) -> anyhow::Result<String> {
    if let Some(field) = missing_field(config) {
        anyhow::bail!("the S3 {field} is not configured");
    }
    if part_size == 0 {
        anyhow::bail!("invalid S3 multipart chunk size");
    }

    let parsed = parse_endpoint(&config.endpoint);
    let key = object_key(config, filename);
    let canonical_uri = object_uri(&parsed, &config.bucket, &key);
    let explicit_acl = acl_header(config);
    let agent = super::build_agent(TIMEOUT);

    let upload_id = create_multipart_upload(
        &agent,
        config,
        &parsed,
        &canonical_uri,
        content_type,
        explicit_acl,
    )?;

    let finish = (|| -> anyhow::Result<()> {
        let mut buffer = vec![0u8; part_size];
        let mut parts = Vec::new();
        let mut part_number = 0u32;

        loop {
            let filled = read_part(reader, &mut buffer)?;
            if filled == 0 {
                break;
            }
            part_number += 1;
            if part_number > MAX_MULTIPART_PARTS {
                anyhow::bail!("S3 upload exceeded maximum part count ({MAX_MULTIPART_PARTS})");
            }
            let etag = upload_part(
                &agent,
                config,
                &parsed,
                &canonical_uri,
                &upload_id,
                part_number,
                &buffer[..filled],
            )?;
            parts.push((part_number, etag));
        }

        if parts.is_empty() {
            anyhow::bail!("S3 multipart upload read zero bytes");
        }

        complete_multipart_upload(&agent, config, &parsed, &canonical_uri, &upload_id, &parts)
    })();

    if let Err(error) = finish {
        abort_multipart_upload(config, &parsed, &canonical_uri, &upload_id);
        return Err(error);
    }

    finalize_url(config, &key, explicit_acl)
}

pub fn head_bucket(config: &S3ProviderConfig) -> anyhow::Result<()> {
    if let Some(field) = missing_field(config) {
        anyhow::bail!("the S3 {field} is not configured");
    }

    let parsed = parse_endpoint(&config.endpoint);
    let canonical_uri = bucket_uri(&parsed, &config.bucket);
    let signed = sign_request(
        config,
        &parsed,
        "HEAD",
        &canonical_uri,
        "",
        EMPTY_PAYLOAD_HASH,
        &[],
    );

    let agent = super::build_agent(HEAD_TIMEOUT);
    let url = request_url(&parsed, &canonical_uri, "");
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

    fn spawn_sequence_server(
        responses: Vec<(u16, Vec<(&'static str, &'static str)>, String)>,
    ) -> (
        String,
        std::sync::mpsc::Receiver<(String, Vec<u8>)>,
        std::thread::JoinHandle<()>,
    ) {
        use std::io::Write as _;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            for (status, extra_headers, body) in responses {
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
                let req_body = raw[header_end..header_end + content_length].to_vec();
                let _ = tx.send((head, req_body));
                let reason = match status {
                    200 => "OK",
                    204 => "No Content",
                    500 => "Internal Server Error",
                    _ => "Error",
                };
                let mut response = format!("HTTP/1.1 {status} {reason}\r\n");
                for (name, value) in extra_headers {
                    response.push_str(&format!("{name}: {value}\r\n"));
                }
                response.push_str(&format!(
                    "Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ));
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (format!("http://{addr}"), rx, handle)
    }

    #[test]
    fn extracts_xml_tags_and_builds_complete_multipart_xml() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<InitiateMultipartUploadResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
  <Bucket>shots</Bucket>
  <Key>clip.mp4</Key>
  <UploadId attr="1">  abc+def/123=&amp;tag  </UploadId>
</InitiateMultipartUploadResult>"#;
        assert_eq!(
            extract_xml_tag(xml, "UploadId"),
            Some("abc+def/123=&tag".to_string())
        );
        assert_eq!(
            extract_xml_tag("<UploadId>   </UploadId>", "UploadId"),
            None
        );
        assert_eq!(
            extract_xml_tag("<UploadIdExtra>x</UploadIdExtra>", "UploadId"),
            None
        );

        let body = complete_multipart_xml(&[
            (1, "\"etag-1\"".to_string()),
            (2, "\"etag&<2>\"".to_string()),
        ]);
        assert_eq!(
            body,
            "<CompleteMultipartUpload>\
             <Part><PartNumber>1</PartNumber><ETag>\"etag-1\"</ETag></Part>\
             <Part><PartNumber>2</PartNumber><ETag>\"etag&amp;&lt;2&gt;\"</ETag></Part>\
             </CompleteMultipartUpload>"
        );
    }

    #[test]
    fn read_part_combines_short_reads_across_boundaries() {
        struct ShortReader<'a> {
            bytes: &'a [u8],
            offset: usize,
        }

        impl Read for ShortReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.offset >= self.bytes.len() {
                    return Ok(0);
                }
                let count = 3.min(buf.len()).min(self.bytes.len() - self.offset);
                buf[..count].copy_from_slice(&self.bytes[self.offset..self.offset + count]);
                self.offset += count;
                Ok(count)
            }
        }

        let mut reader = ShortReader {
            bytes: b"abcdefghij",
            offset: 0,
        };
        let mut buf = [0u8; 4];
        assert_eq!(read_part(&mut reader, &mut buf).unwrap(), 4);
        assert_eq!(&buf, b"abcd");
        assert_eq!(read_part(&mut reader, &mut buf).unwrap(), 4);
        assert_eq!(&buf, b"efgh");
        assert_eq!(read_part(&mut reader, &mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], b"ij");
        assert_eq!(read_part(&mut reader, &mut buf).unwrap(), 0);
    }

    #[test]
    fn upload_file_uses_single_put_at_or_below_threshold() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("small.mp4");
        std::fs::write(&file, b"tiny-video").unwrap();

        let (endpoint, rx, handle) = spawn_stub_server(200, "");
        let mut cfg = config();
        cfg.endpoint = endpoint;
        cfg.acl = "public-read".into();

        let url = upload_file(&cfg, "small.mp4", "video/mp4", &file).unwrap();
        let req = rx.recv().unwrap();
        handle.join().unwrap();

        assert!(req.starts_with("PUT /shots/small.mp4 HTTP/1.1"));
        assert_eq!(url, format!("{}/shots/small.mp4", cfg.endpoint));
    }

    #[test]
    fn multipart_upload_streams_parts_and_completes() {
        let upload_id = "up+id/123=";
        let encoded_upload_id = sigv4::encode_uri_component(upload_id);
        let create_body = format!(
            "<InitiateMultipartUploadResult><UploadId>{upload_id}</UploadId></InitiateMultipartUploadResult>"
        );
        let complete_body =
            "<CompleteMultipartUploadResult></CompleteMultipartUploadResult>".into();
        let (endpoint, rx, handle) = spawn_sequence_server(vec![
            (200, vec![], create_body),
            (200, vec![("ETag", "\"etag-1\"")], String::new()),
            (200, vec![("ETag", "\"etag-2\"")], String::new()),
            (200, vec![("ETag", "\"etag-3\"")], String::new()),
            (200, vec![], complete_body),
        ]);

        let mut cfg = config();
        cfg.endpoint = endpoint;
        cfg.acl = "public-read".into();
        let payload = b"0123456789ab";
        let mut cursor = io::Cursor::new(payload.as_slice());

        let url = upload_multipart_reader(&cfg, "clip.mp4", "video/mp4", &mut cursor, 5).unwrap();
        handle.join().unwrap();

        let requests: Vec<(String, Vec<u8>)> = rx.try_iter().collect();
        assert_eq!(requests.len(), 5);
        assert!(requests[0]
            .0
            .starts_with("POST /shots/clip.mp4?uploads= HTTP/1.1"));
        let create_lower = requests[0].0.to_ascii_lowercase();
        assert!(create_lower.contains("content-type: video/mp4"));
        assert!(create_lower.contains("x-amz-acl: public-read"));

        assert!(requests[1].0.starts_with(&format!(
            "PUT /shots/clip.mp4?partNumber=1&uploadId={encoded_upload_id} HTTP/1.1"
        )));
        assert_eq!(requests[1].1, b"01234");
        assert!(requests[2].0.starts_with(&format!(
            "PUT /shots/clip.mp4?partNumber=2&uploadId={encoded_upload_id} HTTP/1.1"
        )));
        assert_eq!(requests[2].1, b"56789");
        assert!(requests[3].0.starts_with(&format!(
            "PUT /shots/clip.mp4?partNumber=3&uploadId={encoded_upload_id} HTTP/1.1"
        )));
        assert_eq!(requests[3].1, b"ab");

        assert!(requests[4].0.starts_with(&format!(
            "POST /shots/clip.mp4?uploadId={encoded_upload_id} HTTP/1.1"
        )));
        let complete_xml = String::from_utf8(requests[4].1.clone()).unwrap();
        assert_eq!(
            complete_xml,
            "<CompleteMultipartUpload>\
             <Part><PartNumber>1</PartNumber><ETag>\"etag-1\"</ETag></Part>\
             <Part><PartNumber>2</PartNumber><ETag>\"etag-2\"</ETag></Part>\
             <Part><PartNumber>3</PartNumber><ETag>\"etag-3\"</ETag></Part>\
             </CompleteMultipartUpload>"
        );
        assert_eq!(url, format!("{}/shots/clip.mp4", cfg.endpoint));
    }

    #[test]
    fn multipart_upload_aborts_when_part_upload_fails() {
        let upload_id = "abort-me";
        let create_body = format!(
            "<InitiateMultipartUploadResult><UploadId>{upload_id}</UploadId></InitiateMultipartUploadResult>"
        );
        let (endpoint, rx, handle) = spawn_sequence_server(vec![
            (200, vec![], create_body),
            (200, vec![("ETag", "\"etag-1\"")], String::new()),
            (500, vec![], "boom".into()),
            (204, vec![], String::new()),
        ]);

        let mut cfg = config();
        cfg.endpoint = endpoint;
        let payload = b"abcdefgh";
        let mut cursor = io::Cursor::new(payload.as_slice());

        let error =
            upload_multipart_reader(&cfg, "fail.mp4", "video/mp4", &mut cursor, 4).unwrap_err();
        handle.join().unwrap();

        assert!(error.to_string().contains("part 2"), "{error}");
        let requests: Vec<(String, Vec<u8>)> = rx.try_iter().collect();
        assert_eq!(requests.len(), 4);
        assert!(requests[3]
            .0
            .starts_with("DELETE /shots/fail.mp4?uploadId=abort-me HTTP/1.1"));
    }
}
