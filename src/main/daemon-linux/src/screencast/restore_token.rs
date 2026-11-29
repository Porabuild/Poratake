use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use poratake_daemon_common::platform::CONFIG_DIR_ENV;

use super::source::SourceKind;

const TOKEN_FILE_MODE: u32 = 0o600;
const MAX_TOKEN_LENGTH: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreTokens {
    directory: Option<PathBuf>,
}

impl RestoreTokens {
    pub fn new(directory: Option<PathBuf>) -> Self {
        Self { directory }
    }

    pub fn from_env() -> Self {
        Self::new(
            std::env::var_os(CONFIG_DIR_ENV)
                .filter(|directory| !directory.is_empty())
                .map(PathBuf::from),
        )
    }

    pub fn load(&self, kind: SourceKind) -> io::Result<Option<String>> {
        let Some(path) = self.path(kind) else {
            return Ok(None);
        };
        let token = match fs::read_to_string(&path) {
            Ok(token) => token,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => String::new(),
            Err(error) => return Err(error),
        };
        if is_valid_token(&token) {
            return Ok(Some(token));
        }
        remove_if_present(&path)?;
        Ok(None)
    }

    pub fn store(&self, kind: SourceKind, token: Option<&str>) -> io::Result<()> {
        let Some(path) = self.path(kind) else {
            return Ok(());
        };
        match token.filter(|token| is_valid_token(token)) {
            Some(token) => write_atomically(&path, token),
            None => remove_if_present(&path),
        }
    }

    fn path(&self, kind: SourceKind) -> Option<PathBuf> {
        self.directory
            .as_ref()
            .map(|directory| directory.join(format!("screencast-{}.token", kind.id())))
    }
}

fn is_valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAX_TOKEN_LENGTH
        && token.bytes().all(|byte| byte.is_ascii_graphic())
}

fn write_atomically(path: &Path, token: &str) -> io::Result<()> {
    let directory = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "restore token path has no directory",
        )
    })?;
    fs::create_dir_all(directory)?;
    let mut staging = path.as_os_str().to_owned();
    staging.push(format!(".{}.tmp", std::process::id()));
    let staging = PathBuf::from(staging);
    write_private(&staging, token)
        .and_then(|()| fs::rename(&staging, path))
        .inspect_err(|_| {
            let _ = remove_if_present(&staging);
        })
}

fn write_private(path: &Path, token: &str) -> io::Result<()> {
    remove_if_present(path)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(TOKEN_FILE_MODE)
        .open(path)?;
    file.write_all(token.as_bytes())?;
    file.sync_all()
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    struct ScratchDirectory(PathBuf);

    impl ScratchDirectory {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "poratake-restore-token-{name}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            Self(path)
        }

        fn tokens(&self) -> RestoreTokens {
            RestoreTokens::new(Some(self.0.clone()))
        }

        fn entries(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .expect("list scratch directory")
                .map(|entry| {
                    entry
                        .expect("read entry")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for ScratchDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path)
            .expect("token metadata")
            .permissions()
            .mode()
            & 0o777
    }

    #[test]
    fn stores_a_private_token_in_a_created_directory() {
        let scratch = ScratchDirectory::new("private");
        let tokens = scratch.tokens();

        tokens
            .store(
                SourceKind::Monitor,
                Some("5d1f3a2c-7e1b-4c55-9b1e-2f0a8d6c3b47"),
            )
            .expect("store token");

        assert_eq!(
            tokens.load(SourceKind::Monitor).expect("load token"),
            Some("5d1f3a2c-7e1b-4c55-9b1e-2f0a8d6c3b47".into())
        );
        assert_eq!(mode(&scratch.0.join("screencast-monitor.token")), 0o600);
        assert_eq!(scratch.entries(), vec!["screencast-monitor.token"]);
    }

    #[test]
    fn replaces_a_token_atomically_and_tightens_old_permissions() {
        let scratch = ScratchDirectory::new("replace");
        let tokens = scratch.tokens();
        let path = scratch.0.join("screencast-monitor.token");
        fs::create_dir_all(&scratch.0).expect("create directory");
        fs::write(&path, "old-token").expect("write old token");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("loosen mode");

        tokens
            .store(SourceKind::Monitor, Some("new-token"))
            .expect("replace token");

        assert_eq!(fs::read_to_string(&path).expect("read token"), "new-token");
        assert_eq!(mode(&path), 0o600);
        assert_eq!(scratch.entries(), vec!["screencast-monitor.token"]);
    }

    #[test]
    fn keeps_separate_tokens_per_source_kind() {
        let scratch = ScratchDirectory::new("kinds");
        let tokens = scratch.tokens();

        tokens
            .store(SourceKind::Monitor, Some("monitor-token"))
            .expect("store monitor");
        tokens
            .store(SourceKind::Window, Some("window-token"))
            .expect("store window");

        assert_eq!(
            tokens.load(SourceKind::Monitor).expect("load monitor"),
            Some("monitor-token".into())
        );
        assert_eq!(
            tokens.load(SourceKind::Window).expect("load window"),
            Some("window-token".into())
        );
    }

    #[test]
    fn forgets_a_token_when_the_portal_returns_none() {
        let scratch = ScratchDirectory::new("forget");
        let tokens = scratch.tokens();
        tokens
            .store(SourceKind::Monitor, Some("spent-token"))
            .expect("store token");

        tokens
            .store(SourceKind::Monitor, None)
            .expect("forget token");
        tokens
            .store(SourceKind::Monitor, None)
            .expect("forget a missing token");

        assert_eq!(tokens.load(SourceKind::Monitor).expect("load"), None);
        assert!(scratch.entries().is_empty());
    }

    #[test]
    fn discards_a_corrupt_token_file() {
        let scratch = ScratchDirectory::new("corrupt");
        let tokens = scratch.tokens();
        let path = scratch.0.join("screencast-monitor.token");
        fs::create_dir_all(&scratch.0).expect("create directory");
        fs::write(&path, "token with spaces\n").expect("write corrupt token");

        assert_eq!(tokens.load(SourceKind::Monitor).expect("load"), None);
        assert!(!path.exists());

        fs::write(&path, [0xff, 0xfe]).expect("write binary token");
        assert_eq!(tokens.load(SourceKind::Monitor).expect("load"), None);
        assert!(!path.exists());
    }

    #[test]
    fn refuses_to_persist_an_invalid_token() {
        let scratch = ScratchDirectory::new("invalid");
        let tokens = scratch.tokens();
        tokens
            .store(SourceKind::Monitor, Some("valid-token"))
            .expect("store token");

        tokens
            .store(SourceKind::Monitor, Some(""))
            .expect("drop invalid token");

        assert_eq!(tokens.load(SourceKind::Monitor).expect("load"), None);
    }

    #[test]
    fn persists_nothing_without_a_config_directory() {
        let tokens = RestoreTokens::new(None);
        tokens
            .store(SourceKind::Monitor, Some("token"))
            .expect("no-op store");
        assert_eq!(tokens.load(SourceKind::Monitor).expect("load"), None);
    }
}
