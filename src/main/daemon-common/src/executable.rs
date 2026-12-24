use std::ffi::OsStr;
use std::path::PathBuf;

pub fn resolve(override_path: Option<&OsStr>, name: &str) -> Option<PathBuf> {
    override_path
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| find_on_path(name))
}

pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_prefers_an_existing_override() {
        let override_path = std::env::temp_dir().join(format!(
            "poratake-executable-override-check-{}",
            std::process::id()
        ));
        std::fs::write(&override_path, b"").expect("write override marker");
        assert_eq!(
            resolve(Some(override_path.as_os_str()), "poratake-missing-tool").as_deref(),
            Some(override_path.as_path())
        );
        let _ = std::fs::remove_file(&override_path);
    }

    #[test]
    fn resolve_ignores_a_missing_override() {
        assert_eq!(
            resolve(
                Some(OsStr::new("/nonexistent/poratake-tool")),
                "poratake-missing-tool"
            ),
            None
        );
    }
}
