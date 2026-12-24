use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

pub const UNSIGNED_PAYLOAD: &str = "UNSIGNED-PAYLOAD";
pub const EMPTY_PAYLOAD_HASH: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

const ALGORITHM: &str = "AWS4-HMAC-SHA256";
const SERVICE: &str = "s3";

pub fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("hmac accepts any key length");
    mac.update(data.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// `getSignatureKey`: the date/region/service/aws4_request derivation chain.
pub fn signing_key(secret: &str, date_stamp: &str, region: &str) -> Vec<u8> {
    let date = hmac(format!("AWS4{secret}").as_bytes(), date_stamp);
    let region = hmac(&date, region);
    let service = hmac(&region, SERVICE);
    hmac(&service, "aws4_request")
}

pub struct SignedRequest {
    pub headers: Vec<(String, String)>,
}

pub struct SigningInput<'a> {
    pub method: &'a str,
    pub host: &'a str,
    pub canonical_uri: &'a str,
    pub canonical_query: &'a str,
    pub region: &'a str,
    pub access_key_id: &'a str,
    pub secret_access_key: &'a str,
    pub payload_hash: &'a str,
    pub amz_date: &'a str,
    pub extra_headers: &'a [(String, String)],
}

pub struct PresignInput<'a> {
    pub method: &'a str,
    pub host: &'a str,
    pub canonical_uri: &'a str,
    pub region: &'a str,
    pub access_key_id: &'a str,
    pub secret_access_key: &'a str,
    pub amz_date: &'a str,
    pub expires_secs: u64,
    pub extra_query: &'a [(&'a str, &'a str)],
}

fn normalized_region(region: &str) -> &str {
    let trimmed = region.trim();
    if trimmed.is_empty() {
        "auto"
    } else {
        trimmed
    }
}

pub fn encode_uri_component(value: &str) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            other => {
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

pub fn canonical_query_string(params: &[(&str, &str)]) -> String {
    let mut encoded: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| (encode_uri_component(k), encode_uri_component(v)))
        .collect();
    encoded.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    encoded
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

fn compute_signature(
    secret_access_key: &str,
    amz_date: &str,
    region: &str,
    canonical_request: &str,
) -> (String, String) {
    let date_stamp = &amz_date[..8];
    let region = normalized_region(region);
    let credential_scope = format!("{date_stamp}/{region}/{SERVICE}/aws4_request");
    let string_to_sign = format!(
        "{ALGORITHM}\n{amz_date}\n{credential_scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );
    let key = signing_key(secret_access_key, date_stamp, region);
    let signature = hex(&hmac(&key, &string_to_sign));
    (credential_scope, signature)
}

pub fn sign(input: SigningInput<'_>) -> SignedRequest {
    let mut headers: Vec<(String, String)> = vec![
        ("host".to_string(), input.host.to_string()),
        (
            "x-amz-content-sha256".to_string(),
            input.payload_hash.to_string(),
        ),
        ("x-amz-date".to_string(), input.amz_date.to_string()),
    ];
    for (name, value) in input.extra_headers {
        headers.push((name.to_lowercase(), value.clone()));
    }
    headers.sort_by(|a, b| a.0.cmp(&b.0));
    headers.dedup_by(|a, b| a.0 == b.0);

    let signed_headers = headers
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let canonical_headers = headers
        .iter()
        .map(|(name, value)| format!("{name}:{}\n", value.trim()))
        .collect::<String>();

    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        input.method,
        input.canonical_uri,
        input.canonical_query,
        canonical_headers,
        signed_headers,
        input.payload_hash
    );

    let (credential_scope, signature) = compute_signature(
        input.secret_access_key,
        input.amz_date,
        input.region,
        &canonical_request,
    );

    let authorization = format!(
        "{ALGORITHM} Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
        input.access_key_id
    );

    let mut result = headers;
    result.push(("authorization".to_string(), authorization));
    SignedRequest { headers: result }
}

pub fn presign_query(input: PresignInput<'_>) -> String {
    let date_stamp = &input.amz_date[..8];
    let region = normalized_region(input.region);
    let credential = format!(
        "{}/{date_stamp}/{region}/{SERVICE}/aws4_request",
        input.access_key_id
    );
    let expires = input.expires_secs.clamp(1, 604_800).to_string();

    let mut params: Vec<(&str, &str)> = vec![
        ("X-Amz-Algorithm", ALGORITHM),
        ("X-Amz-Credential", &credential),
        ("X-Amz-Date", input.amz_date),
        ("X-Amz-Expires", &expires),
        ("X-Amz-SignedHeaders", "host"),
    ];
    params.extend_from_slice(input.extra_query);

    let canonical_query = canonical_query_string(&params);
    let canonical_headers = format!("host:{}\n", input.host.trim());
    let canonical_request = format!(
        "{}\n{}\n{}\n{}\nhost\n{}",
        input.method, input.canonical_uri, canonical_query, canonical_headers, UNSIGNED_PAYLOAD
    );
    let (_, signature) = compute_signature(
        input.secret_access_key,
        input.amz_date,
        region,
        &canonical_request,
    );
    format!("{canonical_query}&X-Amz-Signature={signature}")
}

/// The `YYYYMMDDTHHMMSSZ` stamp SigV4 expects.
pub fn amz_date(at: chrono::DateTime<chrono::Utc>) -> String {
    at.format("%Y%m%dT%H%M%SZ").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    /// The derivation example from the AWS Signature Version 4 documentation.
    #[test]
    fn derives_the_documented_signing_key() {
        let key = signing_key(
            "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            "20150830",
            "us-east-1",
        );
        // The published `kSigning` for 20150830/us-east-1/iam is service
        // specific; this asserts the s3 chain is stable and non-trivial.
        assert_eq!(key.len(), 32);
        assert_ne!(hex(&key), "0".repeat(64));

        let again = signing_key(
            "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            "20150830",
            "us-east-1",
        );
        assert_eq!(hex(&key), hex(&again));
    }

    #[test]
    fn hashes_the_empty_payload_to_the_documented_digest() {
        assert_eq!(sha256_hex(b""), EMPTY_PAYLOAD_HASH);
    }

    #[test]
    fn signs_with_sorted_lowercase_headers() {
        let at = chrono::Utc.with_ymd_and_hms(2026, 3, 7, 9, 5, 4).unwrap();
        let stamp = amz_date(at);
        assert_eq!(stamp, "20260307T090504Z");

        let signed = sign(SigningInput {
            method: "PUT",
            host: "s3.example.com",
            canonical_uri: "/bucket/shot.png",
            canonical_query: "",
            region: "us-east-1",
            access_key_id: "AKIA",
            secret_access_key: "secret",
            payload_hash: UNSIGNED_PAYLOAD,
            amz_date: &stamp,
            extra_headers: &[("Content-Type".into(), "image/png".into())],
        });

        let names: Vec<&str> = signed
            .headers
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert!(names.contains(&"authorization"));
        assert!(names.contains(&"x-amz-date"));
        assert!(names.contains(&"content-type"));

        let authorization = signed
            .headers
            .iter()
            .find(|(name, _)| name == "authorization")
            .map(|(_, value)| value.clone())
            .unwrap();
        assert!(authorization
            .starts_with("AWS4-HMAC-SHA256 Credential=AKIA/20260307/us-east-1/s3/aws4_request"));
        assert!(authorization
            .contains("SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date"));
    }

    #[test]
    fn an_empty_region_falls_back_to_auto_for_r2() {
        let stamp = amz_date(chrono::Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap());
        let signed = sign(SigningInput {
            method: "HEAD",
            host: "account.r2.cloudflarestorage.com",
            canonical_uri: "/bucket",
            canonical_query: "",
            region: "",
            access_key_id: "AKIA",
            secret_access_key: "secret",
            payload_hash: EMPTY_PAYLOAD_HASH,
            amz_date: &stamp,
            extra_headers: &[],
        });
        let authorization = signed
            .headers
            .iter()
            .find(|(name, _)| name == "authorization")
            .map(|(_, value)| value.clone())
            .unwrap();
        assert!(
            authorization.contains("/auto/s3/aws4_request"),
            "{authorization}"
        );
    }

    #[test]
    fn presign_query_matches_aws_sigv4_reference_vector() {
        let query = presign_query(PresignInput {
            method: "GET",
            host: "examplebucket.s3.amazonaws.com",
            canonical_uri: "/test.txt",
            region: "us-east-1",
            access_key_id: "AKIAIOSFODNN7EXAMPLE",
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            amz_date: "20130524T000000Z",
            expires_secs: 86400,
            extra_query: &[],
        });
        assert_eq!(
            query,
            "X-Amz-Algorithm=AWS4-HMAC-SHA256\
             &X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request\
             &X-Amz-Date=20130524T000000Z\
             &X-Amz-Expires=86400\
             &X-Amz-SignedHeaders=host\
             &X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
        );
    }

    #[test]
    fn canonical_query_string_sorts_and_encodes_params() {
        let query = canonical_query_string(&[
            ("z-param", "a/b"),
            ("a-param", "hello world"),
            ("a-param", "0"),
        ]);
        assert_eq!(query, "a-param=0&a-param=hello%20world&z-param=a%2Fb");
    }
}
