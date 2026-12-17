pub fn decode_file_url(raw: &str) -> Option<String> {
    let stripped = raw.strip_prefix("file://")?;
    let decoded = percent_decode(stripped)?;
    let (host, path) = split_file_authority(&decoded)?;
    if path.split(['/', '\\']).any(|segment| segment == "..") {
        return None;
    }
    if cfg!(windows) {
        return windows_file_path(host, path);
    }
    if !host.is_empty() {
        return None;
    }
    if path.starts_with('/') {
        return Some(path.to_string());
    }
    (!path.is_empty()).then(|| format!("/{path}"))
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[index + 1..index + 3])
            && let Ok(decoded) = u8::from_str_radix(hex, 16)
        {
            out.push(decoded);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(out).ok()
}

fn split_file_authority(decoded: &str) -> Option<(&str, &str)> {
    if decoded.starts_with('/') {
        return Some(("", decoded));
    }
    let (host, path) = decoded.split_once('/')?;
    if is_windows_drive(host) {
        return Some(("", decoded));
    }
    if host.eq_ignore_ascii_case("localhost") {
        return Some(("", path));
    }
    remote_file_host(host).then_some((host, path))
}

fn is_windows_drive(host: &str) -> bool {
    let bytes = host.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn remote_file_host(host: &str) -> bool {
    !host.is_empty()
        && !host.contains("..")
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.')
}

fn windows_file_path(host: &str, path: &str) -> Option<String> {
    if !host.is_empty() {
        return Some(format!("\\\\{host}\\{}", path.replace('/', "\\")));
    }
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
        return Some(trimmed.replace('/', "\\"));
    }
    if path.starts_with('/') {
        return Some(path.to_string());
    }
    (!path.is_empty()).then(|| format!("/{path}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_file_urls_without_treating_the_host_as_a_relative_path() {
        assert_eq!(
            windows_file_path("", "/Users/test/My Captures/shot 1.png").as_deref(),
            Some("/Users/test/My Captures/shot 1.png")
        );
        assert_eq!(
            windows_file_path("", "tmp/test.poratake").as_deref(),
            Some("/tmp/test.poratake")
        );
        assert_eq!(
            decode_file_url("file:///tmp/Poratake%20Shot.png").as_deref(),
            Some("/tmp/Poratake Shot.png")
        );
        assert_eq!(decode_file_url("https://example.com/a.png"), None);
        if cfg!(windows) {
            assert_eq!(
                decode_file_url("file://localhost/C:/tmp/shot.png").as_deref(),
                Some("C:\\tmp\\shot.png")
            );
            assert_eq!(
                decode_file_url("file://server/share/clip.mp4").as_deref(),
                Some("\\\\server\\share\\clip.mp4")
            );
            assert_eq!(
                decode_file_url("file:///C:/Shots/a.png").as_deref(),
                Some("C:\\Shots\\a.png")
            );
        } else {
            assert_eq!(
                decode_file_url("file://localhost/tmp/shot.png").as_deref(),
                Some("/tmp/shot.png")
            );
            assert_eq!(decode_file_url("file://server/share/clip.mp4"), None);
        }
    }

    #[test]
    fn rejects_path_traversal_including_percent_encoded_segments() {
        for raw in [
            "file://localhost../.ssh/id_rsa",
            "file:///tmp/../secret",
            "file:///tmp/%2e%2e/secret",
            "file://localhost/%2E%2E/.ssh/id_rsa",
            "file:///tmp/..%5csecret",
            "file://localhost/..",
            "file:///C:/Shots/../secret.png",
        ] {
            assert_eq!(decode_file_url(raw), None, "{raw}");
        }
        assert_eq!(
            decode_file_url("file:///tmp/my..shot.png").as_deref(),
            Some("/tmp/my..shot.png")
        );
    }
}
