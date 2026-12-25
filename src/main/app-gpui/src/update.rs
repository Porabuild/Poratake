use std::sync::{Arc, Mutex};

use crate::system::tray::UpdateStatus;

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
        artifact: Artifact,
        sha512: String,
        notes: Option<String>,
    },
    Downloading {
        version: String,
        progress: f32,
        notes: Option<String>,
    },
    Ready {
        version: String,
        installer: std::path::PathBuf,
        notes: Option<String>,
    },
    Error {
        message: String,
    },
    Unsupported,
}

impl Status {
    pub fn initial() -> Self {
        if installer_suffix().is_empty() || !install_directory_is_writable() {
            Self::Unsupported
        } else {
            Self::Idle
        }
    }

    pub fn text(&self) -> &'static str {
        match self {
            Self::Checking => "Checking for updates...",
            Self::Available { .. } => "Update available",
            Self::Downloading { .. } => "Downloading update...",
            Self::Ready { .. } => "Update ready to install",
            Self::Error { .. } => "Update check failed",
            Self::UpToDate => "You are up to date",
            Self::Unsupported => "Automatic updates are not available for this installation",
            Self::Idle => "Check for updates",
        }
    }

    /// `getStatusIcon`. `Checking` and `Downloading` render as a spinner
    /// instead, so they have no entry here.
    pub fn icon(&self) -> &'static str {
        match self {
            Self::Available { .. } => "download",
            Self::UpToDate | Self::Ready { .. } => "check-circle",
            Self::Error { .. } | Self::Unsupported => "alert-circle",
            Self::Idle | Self::Checking | Self::Downloading { .. } => "refresh-cw",
        }
    }

    /// `Loader2` spins for both of the in-flight states.
    pub fn spins(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading { .. })
    }

    /// The `Check` button shows for `idle`, `up_to_date` and `error`.
    pub fn shows_check_button(&self) -> bool {
        matches!(self, Self::Idle | Self::UpToDate | Self::Error { .. })
    }

    /// The version card shows for `available` and `ready`.
    pub fn version(&self) -> Option<&str> {
        match self {
            Self::Available { version, .. }
            | Self::Downloading { version, .. }
            | Self::Ready { version, .. } => Some(version),
            _ => None,
        }
    }

    pub fn notes(&self) -> Option<&str> {
        match self {
            Self::Available { notes, .. } | Self::Ready { notes, .. } => notes.as_deref(),
            _ => None,
        }
    }
}

/// Shared so the check can run off the UI thread and publish its result.
pub type Shared = Arc<Mutex<UpdateCell>>;

/// The shared updater cell: the latest status plus the tray row it was last
/// published as, so the menu rebuilds only when the row actually changes.
#[derive(Clone, Debug)]
pub struct UpdateCell {
    status: Status,
    published: UpdateStatus,
}

impl Default for UpdateCell {
    fn default() -> Self {
        Self {
            status: Status::initial(),
            published: UpdateStatus::Idle,
        }
    }
}

impl UpdateCell {
    pub fn status(&self) -> Status {
        self.status.clone()
    }

    pub fn publish(&mut self, status: Status) {
        self.status = status;
    }

    pub fn take_tray_refresh(&mut self) -> Option<UpdateStatus> {
        if matches!(self.status, Status::Error { .. }) {
            return None;
        }
        let mapped = UpdateStatus::from_status(&self.status);
        let same = match (&self.published, &mapped) {
            (UpdateStatus::Downloading(previous), UpdateStatus::Downloading(next)) => {
                previous / 10 == next / 10
            }
            (UpdateStatus::Available(_), UpdateStatus::Downloading(percent)) => *percent < 10,
            (previous, next) => previous == next,
        };
        if same {
            return None;
        }
        self.published = mapped.clone();
        Some(mapped)
    }
}

/// The interval skips while a download is running or an installer is ready —
/// `startPeriodicUpdateChecks` — plus while a check is already in flight, so a
/// manual click and the timer never fetch the feed twice. Platforms with no
/// installer stay `unsupported` and never hit the feed.
pub fn should_auto_check(status: &Status) -> bool {
    !matches!(
        status,
        Status::Downloading { .. } | Status::Ready { .. } | Status::Checking | Status::Unsupported
    )
}

/// The status main-thread callers render or map — `initial` without a cell,
/// which only happens in headless tests that never installed one.
pub fn current_status(cx: &gpui::App) -> Status {
    cx.try_global::<crate::state::UpdateState>()
        .and_then(|state| state.0.lock().ok())
        .map(|cell| cell.status())
        .unwrap_or_else(Status::initial)
}

pub fn sync_tray_status(cx: &mut gpui::App) {
    let status = {
        let Some(state) = cx.try_global::<crate::state::UpdateState>() else {
            return;
        };
        let Ok(mut cell) = state.0.lock() else {
            return;
        };
        if cell.take_tray_refresh().is_none() {
            return;
        }
        cell.status()
    };
    let (Some(service), Some(bridge)) = (crate::state::try_state(cx), crate::state::try_native(cx))
    else {
        return;
    };
    let config = service.config.get();
    bridge.send(crate::system::native::NativeCommand::RebuildMenu(
        crate::system::tray::TrayMenuState::from_config(&config, &status)
            .with_click_through_pin(crate::windows::pin::any_click_through(cx))
            .into(),
    ));
}

const INITIAL_CHECK_DELAY_SECS: u64 = 3;
const CHECK_INTERVAL_SECS: u64 = 30 * 60;

pub fn path_is_packaged(exe: &std::path::Path) -> bool {
    if exe
        .components()
        .any(|component| component.as_os_str() == "target")
    {
        return false;
    }
    if !cfg!(target_os = "macos") {
        return true;
    }
    exe.ancestors()
        .any(|ancestor| ancestor.extension().is_some_and(|ext| ext == "app"))
}

pub fn dev_update_forced() -> bool {
    std::env::var("PORATAKE_DEV_UPDATE_VERSION").is_ok_and(|value| !value.trim().is_empty())
}

pub fn auto_check_enabled(packaged: bool, dev_forced: bool) -> bool {
    (packaged || dev_forced) && install_directory_is_writable()
}

#[cfg(target_os = "linux")]
fn install_directory_is_writable() -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;

    let Ok(executable) = std::env::current_exe() else {
        return false;
    };
    let Some(directory) = executable.parent() else {
        return false;
    };
    let Ok(path) = CString::new(directory.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(not(target_os = "linux"))]
fn install_directory_is_writable() -> bool {
    true
}

pub fn spawn_auto_check(cx: &mut gpui::App) {
    let packaged = std::env::current_exe().is_ok_and(|exe| path_is_packaged(&exe));
    if !auto_check_enabled(packaged, dev_update_forced()) {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(INITIAL_CHECK_DELAY_SECS))
            .await;
        auto_check_once(cx).await;
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(CHECK_INTERVAL_SECS))
                .await;
            auto_check_once(cx).await;
        }
    })
    .detach();
}

async fn auto_check_once(cx: &mut gpui::AsyncApp) {
    let should: bool = cx.update(|cx| {
        let Some(state) = cx.try_global::<crate::state::UpdateState>() else {
            return false;
        };
        let Ok(mut cell) = state.0.lock() else {
            return false;
        };
        if !should_auto_check(&cell.status()) {
            return false;
        }
        cell.publish(Status::Checking);
        true
    });
    if !should {
        return;
    }
    let result = cx
        .background_executor()
        .spawn(async move { check(crate::product::VERSION) })
        .await;
    cx.update(|cx| publish_check(result, cx));
}

pub fn publish_check(result: Status, cx: &mut gpui::App) {
    if let Some(state) = cx.try_global::<crate::state::UpdateState>() {
        if let Ok(mut cell) = state.0.lock() {
            cell.publish(result);
        }
    }
    sync_update_surfaces(cx);
    start_download(cx);
}

/// Moves `Available` into `Downloading` at 0% and returns the artifact to
/// fetch. `None` when nothing is waiting or a download is already running.
pub fn begin_download(cell: &mut UpdateCell) -> Option<(String, Artifact, String, Option<String>)> {
    let Status::Available {
        version,
        artifact,
        sha512,
        notes,
    } = cell.status()
    else {
        return None;
    };
    cell.publish(Status::Downloading {
        version: version.clone(),
        progress: 0.0,
        notes: notes.clone(),
    });
    Some((version, artifact, sha512, notes))
}

/// Starts the fetch for a waiting `Available`. It syncs the tray but leaves
/// repainting About to the caller, because the About window's own button
/// reaches this from inside that window's update, where that repaint is not
/// allowed. App-level callers pair it with `notify_about_status_changed`.
pub fn start_download(cx: &mut gpui::App) {
    let Some(state) = cx.try_global::<crate::state::UpdateState>() else {
        return;
    };
    let shared = state.0.clone();
    let Some((version, artifact, sha512, notes)) = shared
        .lock()
        .ok()
        .and_then(|mut cell| begin_download(&mut cell))
    else {
        return;
    };
    sync_tray_status(cx);

    let (progress_tx, progress_rx) = smol::channel::bounded::<()>(1);
    let progress_cell = shared.clone();
    let result_cell = shared;
    let ui_notify = cx.spawn(async move |cx| {
        while progress_rx.recv().await.is_ok() {
            let downloading = cx.update(|cx| {
                let downloading = matches!(current_status(cx), Status::Downloading { .. });
                if downloading {
                    sync_update_surfaces(cx);
                }
                downloading
            });
            if !downloading {
                break;
            }
        }
    });
    ui_notify.detach();

    cx.spawn(async move |cx| {
        let version_for_progress = version.clone();
        let notes_for_progress = notes.clone();
        let last_percent = std::sync::atomic::AtomicU32::new(u32::MAX);
        let result = cx
            .background_executor()
            .spawn(async move {
                let on_progress = move |fraction: f32| {
                    let percent = (fraction * 100.0).round() as u32;
                    let prev = last_percent.swap(percent, std::sync::atomic::Ordering::Relaxed);
                    if prev == percent {
                        return;
                    }
                    if let Ok(mut cell) = progress_cell.lock() {
                        cell.publish(Status::Downloading {
                            version: version_for_progress.clone(),
                            progress: fraction,
                            notes: notes_for_progress.clone(),
                        });
                    }
                    let _ = progress_tx.try_send(());
                };
                #[cfg(target_os = "windows")]
                if artifact.url.is_empty() {
                    if let Some(outcome) = download_velopack(on_progress) {
                        return outcome;
                    }
                    return Err("Velopack update session is no longer available".to_string());
                }
                download(&artifact, &sha512, on_progress)
            })
            .await;
        cx.update(|cx| {
            if let Ok(mut cell) = result_cell.lock() {
                cell.publish(match result {
                    Ok(installer) => Status::Ready {
                        version,
                        installer,
                        notes,
                    },
                    Err(message) => Status::Error { message },
                });
            }
            sync_update_surfaces(cx);
        });
    })
    .detach();
}

/// A cell change published at app level reaches both surfaces that mirror it:
/// the tray row and an open About page.
fn sync_update_surfaces(cx: &mut gpui::App) {
    sync_tray_status(cx);
    notify_about_status_changed(cx);
}

/// The `update:status-changed` broadcast for the one window that renders the
/// status: repaint About when it is open. Must not run while the settings
/// window is being updated — GPUI aborts on the nested update, and the
/// registry's liveness probe would forget the window.
fn notify_about_status_changed(cx: &mut gpui::App) {
    use crate::windows::registry::{self, WindowKind};
    use crate::windows::settings::SettingsWindow;

    if let Some(handle) = registry::handle(WindowKind::Settings, cx) {
        if let Some(settings) = handle.downcast::<SettingsWindow>() {
            let _ = settings.update(cx, |_, _, cx| cx.notify());
        }
    }
}

const OWNER: &str = "Porabuild";
const REPOSITORY: &str = "Poratake";

fn latest_release_url() -> String {
    format!("https://api.github.com/repos/{OWNER}/{REPOSITORY}/releases/latest")
}

/// `tag_name` with a leading `v` removed, which is how the tags are written.
pub fn version_from_tag(tag: &str) -> &str {
    tag.strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SemVer<'a> {
    core: Vec<u64>,
    pre: Option<Vec<&'a str>>,
}

fn parse_semver(value: &str) -> Option<SemVer<'_>> {
    let trimmed = version_from_tag(value.trim());
    if trimmed.is_empty() {
        return None;
    }
    let (without_build, _) = trimmed.split_once('+').unwrap_or((trimmed, ""));
    let (core_str, pre_str) = match without_build.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (without_build, None),
    };
    let mut core = Vec::new();
    for part in core_str.split('.') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        core.push(part.parse::<u64>().ok()?);
    }
    if core.is_empty() {
        return None;
    }
    let pre = match pre_str {
        Some(raw) => {
            if raw.is_empty() {
                return None;
            }
            let mut ids = Vec::new();
            for id in raw.split('.') {
                if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return None;
                }
                ids.push(id);
            }
            Some(ids)
        }
        None => None,
    };
    Some(SemVer { core, pre })
}

fn compare_numeric_identifiers(left: &str, right: &str) -> std::cmp::Ordering {
    let left_trimmed = left.trim_start_matches('0');
    let right_trimmed = right.trim_start_matches('0');
    left_trimmed
        .len()
        .cmp(&right_trimmed.len())
        .then_with(|| left_trimmed.cmp(right_trimmed))
}

fn compare_prerelease_identifier(left: &str, right: &str) -> std::cmp::Ordering {
    let left_num = left.bytes().all(|b| b.is_ascii_digit());
    let right_num = right.bytes().all(|b| b.is_ascii_digit());
    match (left_num, right_num) {
        (true, true) => compare_numeric_identifiers(left, right),
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (false, false) => left.cmp(right),
    }
}

impl Ord for SemVer<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let max_core = self.core.len().max(other.core.len());
        for index in 0..max_core {
            let left = self.core.get(index).copied().unwrap_or(0);
            let right = other.core.get(index).copied().unwrap_or(0);
            let ord = left.cmp(&right);
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        match (&self.pre, &other.pre) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(left), Some(right)) => {
                for (l, r) in left.iter().zip(right.iter()) {
                    let ord = compare_prerelease_identifier(l, r);
                    if ord != std::cmp::Ordering::Equal {
                        return ord;
                    }
                }
                left.len().cmp(&right.len())
            }
        }
    }
}

impl PartialOrd for SemVer<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (Some(candidate), Some(current)) = (parse_semver(candidate), parse_semver(current)) else {
        return false;
    };
    candidate > current
}

/// Runs the check synchronously. Callers put it on a background thread.
/// Platforms with no installer suffix stay `unsupported` without touching
/// the network — the `!isSupportedPlatform` guard in `checkForUpdate`.
pub fn check(current: &str) -> Status {
    let suffix = installer_suffix();
    if suffix.is_empty() || !install_directory_is_writable() {
        return Status::Unsupported;
    }
    #[cfg(target_os = "windows")]
    if let Some(status) = check_velopack() {
        return status;
    }
    let response = api_agent()
        .get(&latest_release_url())
        .header("User-Agent", "Poratake")
        .header("Accept", "application/vnd.github+json")
        .call();

    let mut response = match response {
        Ok(response) => response,
        Err(error) => {
            return Status::Error {
                message: error.to_string(),
            }
        }
    };
    let body = match response.body_mut().read_to_string() {
        Ok(body) => body,
        Err(error) => {
            return Status::Error {
                message: error.to_string(),
            }
        }
    };
    let parsed: serde_json::Value = match serde_json::from_str(&body) {
        Ok(value) => value,
        Err(error) => {
            return Status::Error {
                message: error.to_string(),
            }
        }
    };
    let Some(tag) = parsed.get("tag_name").and_then(serde_json::Value::as_str) else {
        return Status::Error {
            message: "the latest release has no tag".to_string(),
        };
    };

    let latest = version_from_tag(tag);
    if !is_newer(latest, current) {
        return Status::UpToDate;
    }

    // `autoDownload = false` on electron-updater: the check still resolves the
    // artifact and digest here so `start_download` has nothing left to discover.
    let assets = parsed.get("assets").cloned().unwrap_or_default();
    let Some(manifest_url) = find_manifest(&assets, manifest_name()) else {
        return Status::Unsupported;
    };
    let Some(artifact) = find_installer(&assets, suffix) else {
        return Status::Error {
            message: format!("release {latest} has no installer for this platform"),
        };
    };
    let sha512 = match fetch_text(&manifest_url) {
        Ok(manifest) => match sha512_for(&manifest, &artifact.name) {
            Some(digest) => digest,
            None => {
                return Status::Error {
                    message: format!("{} has no checksum for {}", manifest_name(), artifact.name),
                }
            }
        },
        Err(error) => return Status::Error { message: error },
    };

    Status::Available {
        version: latest.to_string(),
        artifact,
        sha512,
        notes: notes_from_release(&parsed),
    }
}

fn notes_from_release(release: &serde_json::Value) -> Option<String> {
    release
        .get("body")
        .and_then(serde_json::Value::as_str)
        .map(release_notes_text)
        .filter(|notes| !notes.is_empty())
}

pub fn release_notes_text(notes: &str) -> String {
    let decoded = decode_entities(&strip_html(notes));
    let collapsed: Vec<String> = decoded
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    squash_blank_lines(&collapsed.join("\n")).trim().to_string()
}

fn starts_with_name(inner: &str, name: &str) -> bool {
    inner
        .get(..name.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name))
}

fn strip_html(notes: &str) -> String {
    const BLOCKS: [&str; 15] = [
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "p",
        "div",
        "ul",
        "ol",
        "li",
        "blockquote",
        "pre",
        "table",
        "tr",
    ];
    let mut out = String::with_capacity(notes.len());
    let mut rest = notes;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let tag = &rest[open..];
        let Some(close) = tag.find('>') else {
            out.push_str(tag);
            rest = "";
            break;
        };
        let inner = &tag[1..close];
        rest = &tag[close + 1..];
        let (closing, after_slash) = match inner.strip_prefix('/') {
            Some(after) => (true, after),
            None => (false, inner),
        };
        if closing {
            if BLOCKS
                .iter()
                .any(|block| starts_with_name(after_slash, block))
            {
                out.push('\n');
            }
            continue;
        }
        if after_slash.is_empty() || !after_slash.as_bytes()[0].is_ascii_alphanumeric() {
            continue;
        }
        if starts_with_name(after_slash, "script") || starts_with_name(after_slash, "style") {
            let opener = if starts_with_name(after_slash, "script") {
                "script"
            } else {
                "style"
            };
            if let Some(end) = find_closing_tag(rest, opener) {
                rest = end;
            }
            continue;
        }
        if starts_with_name(after_slash, "br") {
            out.push('\n');
        } else if starts_with_name(after_slash, "li") {
            out.push_str("\n- ");
        }
    }
    out.push_str(rest);
    out
}

/// Finds `</name ...>` for a `script`/`style` opener, case-insensitively, and
/// returns what follows it. `None` leaves the content in place — without its
/// closer the opener is just another stripped tag.
fn find_closing_tag<'a>(rest: &'a str, name: &str) -> Option<&'a str> {
    let mut search = rest;
    loop {
        let open = search.find("</")?;
        let mut tail = &search[open + "</".len()..];
        tail = tail.trim_start();
        if starts_with_name(tail, name) {
            let close = tail.find('>')?;
            return Some(&tail[close + 1..]);
        }
        search = &search[open + "</".len()..];
    }
}

const NAMED_ENTITIES: [(&str, char); 10] = [
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("nbsp", ' '),
    ("mdash", '\u{2014}'),
    ("ndash", '\u{2013}'),
    ("hellip", '\u{2026}'),
    ("copy", '\u{00a9}'),
];

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];
        let Some(semi) = tail.find(';') else {
            out.push_str(tail);
            rest = "";
            break;
        };
        match decode_entity_body(&tail[1..semi]) {
            Some(decoded) => {
                out.push(decoded);
                rest = &tail[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn decode_entity_body(body: &str) -> Option<char> {
    if let Some(hex) = body.strip_prefix("#x").or_else(|| body.strip_prefix("#X")) {
        if hex.is_empty() || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        return code_point_to_char(u32::from_str_radix(hex, 16).ok()?);
    }
    if let Some(dec) = body.strip_prefix('#') {
        if dec.is_empty() || !dec.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return code_point_to_char(dec.parse::<u32>().ok()?);
    }
    if body.is_empty() || !body.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return None;
    }
    NAMED_ENTITIES
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(body))
        .map(|(_, decoded)| *decoded)
}

fn code_point_to_char(code: u32) -> Option<char> {
    if code == 0 {
        return None;
    }
    char::from_u32(code)
}

/// `/\n{3,}/g` becomes a single blank line.
fn squash_blank_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut newlines = 0;
    for ch in text.chars() {
        if ch == '\n' {
            newlines += 1;
            if newlines <= 2 {
                out.push(ch);
            }
        } else {
            newlines = 0;
            out.push(ch);
        }
    }
    out
}

/// The `latest.yml` / `latest-mac.yml` / `latest-linux.yml` beside the installer.
/// Without it there is nothing to verify against, and an unverified installer
/// is not something to run.
pub fn manifest_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "latest-mac.yml"
    } else if cfg!(target_os = "linux") {
        "latest-linux.yml"
    } else {
        "latest.yml"
    }
}

pub fn find_manifest(assets: &serde_json::Value, name: &str) -> Option<String> {
    assets.as_array()?.iter().find_map(|asset| {
        (asset.get("name")?.as_str()? == name)
            .then(|| {
                asset
                    .get("browser_download_url")?
                    .as_str()
                    .map(str::to_string)
            })
            .flatten()
    })
}

fn api_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .build()
        .new_agent()
}

fn download_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(15 * 60)))
        .build()
        .new_agent()
}

fn fetch_text(url: &str) -> Result<String, String> {
    api_agent()
        .get(url)
        .header("User-Agent", "Poratake")
        .call()
        .map_err(|error| error.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_is_a_version_without_its_v() {
        assert_eq!(version_from_tag("v1.2.3"), "1.2.3");
        assert_eq!(version_from_tag("1.2.3"), "1.2.3");
    }

    #[test]
    fn versions_compare_component_by_component() {
        assert!(is_newer("0.9.6", "0.9.5"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.9.5", "0.9.5"));
        assert!(!is_newer("0.9.4", "0.9.5"));
        assert!(!is_newer("1.2", "1.2.1"));
        assert!(is_newer("1.2.1", "1.2"));
        assert!(!is_newer("nightly", "0.9.5"));
    }

    #[test]
    fn versions_follow_semver_prerelease_and_build_metadata_precedence() {
        assert!(is_newer("1.0.8", "1.0.8-rc.1"));
        assert!(!is_newer("1.0.8-rc.1", "1.0.8"));
        assert!(is_newer("1.0.8-rc.2", "1.0.8-rc.1"));
        assert!(is_newer("1.0.8-rc.10", "1.0.8-rc.2"));
        assert!(is_newer("1.0.8-beta", "1.0.8-alpha.1"));
        assert!(is_newer("1.0.8-alpha.1", "1.0.8-alpha"));
        assert!(is_newer("1.0.8-alpha", "1.0.8-1"));
        assert!(is_newer("1.0.8-10", "1.0.8-2"));
        assert!(!is_newer("1.0.8+build.2", "1.0.8+build.1"));
        assert!(!is_newer("v1.0.8+build", "1.0.8"));
        assert!(is_newer("v1.0.9+build", "1.0.8"));
        assert!(is_newer("1.0.9-alpha.1+exp.sha", "1.0.8"));
        assert!(!is_newer("1.0.8-rc.1+build.2", "1.0.8-rc.1+build.1"));
        assert!(!is_newer("1.0.8-", "1.0.8"));
        assert!(!is_newer("1.0.8-alpha..1", "1.0.8-alpha"));
    }

    #[test]
    fn check_button_is_visible_when_an_update_check_can_start() {
        assert!(Status::Idle.shows_check_button());
        assert!(Status::UpToDate.shows_check_button());
        assert!(Status::Error {
            message: String::new()
        }
        .shows_check_button());
        assert!(!Status::Checking.shows_check_button());
        assert!(!Status::Unsupported.shows_check_button());
        assert!(
            !Status::Available {
                version: "1.0.0".into(),
                artifact: Artifact {
                    name: "Poratake-1.0.0-win-x64.exe".into(),
                    url: "https://x".into(),
                    size: 1,
                },
                sha512: "AAA".into(),
                notes: None,
            }
            .shows_check_button(),
            "Check is hidden while an update is pending"
        );
    }

    #[test]
    fn release_notes_become_plain_text_like_the_reference() {
        assert_eq!(release_notes_text("a<br>b<BR/>c<br >d"), "a\nb\nc\nd");
        assert_eq!(
            release_notes_text("<ul><li>one</li><li>two</li></ul>"),
            "- one\n\n- two"
        );
        assert_eq!(
            release_notes_text("<h2>Title</h2><p>Body</p>"),
            "Title\nBody"
        );
        assert_eq!(
            release_notes_text("keep<script>var x = '</p>';</script>more"),
            "keepmore"
        );
        assert_eq!(
            release_notes_text("<style type=\"text/css\">.a{}</style>ok"),
            "ok"
        );
        assert_eq!(release_notes_text("a<script>oops"), "aoops");
        assert_eq!(release_notes_text("a</ p>b"), "ab");
        assert_eq!(
            release_notes_text("a &amp; b &LT;tag&gt; &#65;&#x42; &nbsp;x"),
            "a & b <tag> AB x"
        );
        assert_eq!(
            release_notes_text("&bogus; &amp &#0; &#xD800; &#x110000;"),
            "&bogus; &amp &#0; &#xD800; &#x110000;"
        );
        assert_eq!(release_notes_text("<a href=\"x>y\">t</a>"), "y\">t");
        assert_eq!(release_notes_text("a<brr>b"), "a\nb");
        assert_eq!(release_notes_text("a\n\n\n\nb"), "a\n\nb");
        assert_eq!(release_notes_text("5 < 10"), "5 < 10");
        assert_eq!(release_notes_text("5 < 10 > 3"), "5 3");
    }

    #[test]
    fn notes_come_from_the_release_body() {
        let release: serde_json::Value =
            serde_json::from_str(r#"{"tag_name":"v1.2.3","body":"Fixed a bug\nand another"}"#)
                .unwrap();
        assert_eq!(
            notes_from_release(&release).as_deref(),
            Some("Fixed a bug\nand another")
        );
    }

    #[test]
    fn empty_or_missing_release_bodies_have_no_notes() {
        for payload in [
            r#"{"tag_name":"v1.2.3","body":""}"#,
            r#"{"tag_name":"v1.2.3","body":"  \n  "}"#,
            r#"{"tag_name":"v1.2.3"}"#,
        ] {
            let release: serde_json::Value = serde_json::from_str(payload).unwrap();
            assert_eq!(notes_from_release(&release), None, "payload: {payload}");
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn embedded_feed_notes_win_without_a_fetch() {
        assert_eq!(
            velopack_notes("feed notes", "1.2.3").as_deref(),
            Some("feed notes")
        );
    }

    #[test]
    fn the_tray_rebuilds_on_the_electron_rule() {
        let downloading = |progress: f32| Status::Downloading {
            version: "1.0".into(),
            progress,
            notes: None,
        };

        let mut cell = UpdateCell::default();
        assert_eq!(cell.take_tray_refresh(), None);
        cell.publish(available("1.0"));
        assert_eq!(
            cell.take_tray_refresh(),
            Some(UpdateStatus::Available("1.0".into()))
        );
        assert_eq!(cell.take_tray_refresh(), None);
        cell.publish(downloading(0.05));
        assert_eq!(cell.take_tray_refresh(), None);
        cell.publish(downloading(0.12));
        assert_eq!(
            cell.take_tray_refresh(),
            Some(UpdateStatus::Downloading(12))
        );
        cell.publish(downloading(0.19));
        assert_eq!(cell.take_tray_refresh(), None);
        cell.publish(downloading(0.21));
        assert_eq!(
            cell.take_tray_refresh(),
            Some(UpdateStatus::Downloading(21))
        );
        cell.publish(Status::Ready {
            version: "1.0".into(),
            installer: std::path::PathBuf::from("installer.exe"),
            notes: None,
        });
        assert!(matches!(
            cell.take_tray_refresh(),
            Some(UpdateStatus::Ready(_))
        ));
        cell.publish(Status::Error {
            message: "boom".into(),
        });
        assert_eq!(cell.take_tray_refresh(), None);
    }

    #[test]
    fn the_interval_skips_busy_and_ready_states() {
        assert!(should_auto_check(&Status::Idle));
        assert!(should_auto_check(&Status::UpToDate));
        assert!(!should_auto_check(&Status::Unsupported));
        assert!(should_auto_check(&Status::Error {
            message: "boom".into()
        }));
        assert!(!should_auto_check(&Status::Checking));
        assert!(!should_auto_check(&Status::Downloading {
            version: "1.0".into(),
            progress: 0.5,
            notes: None,
        }));
        assert!(!should_auto_check(&Status::Ready {
            version: "1.0".into(),
            installer: std::path::PathBuf::from("installer.exe"),
            notes: None,
        }));
    }

    #[test]
    fn an_unpacked_build_never_checks_on_its_own() {
        assert!(!auto_check_enabled(false, false));
        assert!(auto_check_enabled(false, true));
        assert!(auto_check_enabled(true, false));
    }

    #[test]
    fn a_cargo_build_directory_is_not_a_packaged_app() {
        assert!(!path_is_packaged(std::path::Path::new(
            "/work/poratake/src/main/target/debug/poratake-gpui"
        )));
        assert!(!path_is_packaged(std::path::Path::new(
            "/work/poratake/src/main/target/release/poratake-gpui"
        )));
        #[cfg(target_os = "macos")]
        {
            assert!(path_is_packaged(std::path::Path::new(
                "/Applications/Poratake.app/Contents/MacOS/Poratake"
            )));
            assert!(!path_is_packaged(std::path::Path::new(
                "/opt/poratake/poratake-gpui"
            )));
        }
        #[cfg(not(target_os = "macos"))]
        assert!(path_is_packaged(std::path::Path::new(
            "C:/Program Files/Poratake/Poratake.exe"
        )));
    }

    #[test]
    fn the_resting_states_offer_the_check_button() {
        assert_eq!(Status::default(), Status::Idle);
        assert!(Status::Idle.shows_check_button());
        assert!(Status::UpToDate.shows_check_button());
        assert!(Status::Error {
            message: "boom".into()
        }
        .shows_check_button());
        assert!(!Status::Checking.shows_check_button());
        assert!(!Status::Downloading {
            version: "1.0".into(),
            progress: 0.0,
            notes: None,
        }
        .shows_check_button());
        assert!(!Status::Idle.spins());
        assert!(Status::Checking.spins());
        assert_eq!(Status::Idle.text(), "Check for updates");
        assert_eq!(Status::Idle.icon(), "refresh-cw");
    }

    #[test]
    fn begin_download_only_from_available() {
        let available = Status::Available {
            version: "1.0".into(),
            artifact: Artifact {
                name: "a".into(),
                url: "u".into(),
                size: 0,
            },
            sha512: "s".into(),
            notes: Some("notes".into()),
        };
        let mut cell = UpdateCell::default();
        assert!(begin_download(&mut cell).is_none());
        cell.publish(available);
        let started = begin_download(&mut cell).expect("available starts");
        assert_eq!(started.0, "1.0");
        assert_eq!(started.3.as_deref(), Some("notes"));
        assert!(matches!(
            cell.status(),
            Status::Downloading { progress, .. } if progress == 0.0
        ));
        assert!(begin_download(&mut cell).is_none());
    }
}

/// The release asset for this platform, and the digest `latest.yml` publishes
/// for it. Both come from the same release, which is what makes the check
/// meaningful: a tampered artifact fails against the manifest beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub name: String,
    pub url: String,
    pub size: u64,
}

pub fn installer_suffix() -> &'static str {
    if cfg!(target_os = "macos") {
        "-universal-mac.zip"
    } else if cfg!(target_os = "windows") {
        if cfg!(target_arch = "aarch64") {
            "-win-arm64.exe"
        } else {
            "-win-x64.exe"
        }
    } else if cfg!(target_os = "linux") {
        if cfg!(target_arch = "aarch64") {
            "-linux-arm64.tar.gz"
        } else {
            "-linux-x64.tar.gz"
        }
    } else {
        ""
    }
}

/// Picks the installer out of a release's assets. `None` when the release has
/// no artifact for this platform, which is a real case for a partial publish.
pub fn find_installer(assets: &serde_json::Value, suffix: &str) -> Option<Artifact> {
    assets.as_array()?.iter().find_map(|asset| {
        let name = asset.get("name")?.as_str()?;
        if !name.ends_with(suffix) {
            return None;
        }
        Some(Artifact {
            name: name.to_string(),
            url: asset.get("browser_download_url")?.as_str()?.to_string(),
            size: asset
                .get("size")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        })
    })
}

pub fn sha512_for(manifest: &str, name: &str) -> Option<String> {
    let mut current: Option<&str> = None;
    for line in manifest.lines() {
        let trimmed = line.trim_start();
        if let Some(url) = trimmed
            .strip_prefix("- url:")
            .or_else(|| trimmed.strip_prefix("url:"))
            .or_else(|| trimmed.strip_prefix("path:"))
        {
            current = Some(yaml_scalar(url));
            continue;
        }
        if let Some(digest) = trimmed.strip_prefix("sha512:") {
            if current == Some(name) {
                return Some(yaml_scalar(digest).to_string());
            }
        }
    }
    None
}

fn yaml_scalar(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        if (bytes[0] == b'\'' && bytes[trimmed.len() - 1] == b'\'')
            || (bytes[0] == b'"' && bytes[trimmed.len() - 1] == b'"')
        {
            return &trimmed[1..trimmed.len() - 1];
        }
    }
    trimmed
}

/// Constant-time-ish comparison is not the point here -- this is an integrity
/// check, not a secret -- but trimming and case are, because the manifest and
/// the computed digest are both base64 and must match exactly.
pub fn digest_matches(expected: &str, actual: &str) -> bool {
    expected.trim() == actual.trim()
}

/// The base64 sha512 of `bytes`, in the form `latest.yml` publishes.
#[cfg(test)]
pub fn digest(bytes: &[u8]) -> String {
    use base64::Engine;
    use sha2::Digest;
    let mut hasher = sha2::Sha512::new();
    hasher.update(bytes);
    base64::engine::general_purpose::STANDARD.encode(hasher.finalize())
}

/// A release waiting to be downloaded, as the tests build it. The URL is not
/// one, so a test that lets the download run fails it without any network.
#[cfg(test)]
pub fn available(version: &str) -> Status {
    Status::Available {
        version: version.into(),
        artifact: Artifact {
            name: "a".into(),
            url: "not a url".into(),
            size: 0,
        },
        sha512: "s".into(),
        notes: None,
    }
}

/// Downloads the installer, verifying it against the manifest as it goes, and
/// returns the path it was written to. Refuses to keep a file whose digest does
/// not match -- the whole point of the check is that an unverified binary is
/// never left somewhere it could be run.
pub fn download(
    artifact: &Artifact,
    expected_sha512: &str,
    on_progress: impl Fn(f32),
) -> Result<std::path::PathBuf, String> {
    use std::io::{Read, Write};

    use base64::Engine;
    use sha2::Digest;

    let mut response = download_agent()
        .get(&artifact.url)
        .header("User-Agent", "Poratake")
        .call()
        .map_err(|error| error.to_string())?;

    let total = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(artifact.size);

    let mut body = response.body_mut().as_reader();
    let path = installer_path(&artifact.name)?;
    let partial_path = path.with_extension(format!(
        "part-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos()
    ));
    let mut file = std::fs::File::create(&partial_path).map_err(|error| error.to_string())?;
    let mut hasher = sha2::Sha512::new();
    let mut downloaded = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    let result = loop {
        let read = match body.read(&mut buffer) {
            Ok(read) => read,
            Err(error) => break Err(error.to_string()),
        };
        if read == 0 {
            break Ok(());
        }
        if let Err(error) = file.write_all(&buffer[..read]) {
            break Err(error.to_string());
        }
        hasher.update(&buffer[..read]);
        downloaded += read as u64;
        if total > 0 {
            on_progress((downloaded as f32 / total as f32).clamp(0.0, 1.0));
        }
    };
    if let Err(error) = result {
        drop(file);
        let _ = std::fs::remove_file(&partial_path);
        return Err(error);
    }
    if let Err(error) = file.sync_all() {
        drop(file);
        let _ = std::fs::remove_file(&partial_path);
        return Err(error.to_string());
    }
    drop(file);

    let actual = base64::engine::general_purpose::STANDARD.encode(hasher.finalize());
    if !digest_matches(expected_sha512, &actual) {
        let _ = std::fs::remove_file(&partial_path);
        return Err("the downloaded installer does not match the published checksum".to_string());
    }

    if path.exists() {
        std::fs::remove_file(&path).map_err(|error| {
            let _ = std::fs::remove_file(&partial_path);
            error.to_string()
        })?;
    }
    std::fs::rename(&partial_path, &path).map_err(|error| {
        let _ = std::fs::remove_file(&partial_path);
        error.to_string()
    })?;

    Ok(path)
}

fn installer_path(name: &str) -> Result<std::path::PathBuf, String> {
    let path = std::path::Path::new(name);
    if name.contains(['/', '\\', ':']) || path.file_name() != Some(std::ffi::OsStr::new(name)) {
        return Err("the release asset has an invalid file name".to_string());
    }
    Ok(std::env::temp_dir().join(path))
}

pub fn launch_installer(path: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        launch_macos(path)
    }
    #[cfg(target_os = "linux")]
    {
        launch_linux(path)
    }
    #[cfg(target_os = "windows")]
    {
        if path == std::path::Path::new(VELOPACK_READY_SENTINEL) {
            return apply_velopack_update();
        }
        std::process::Command::new(path)
            .args(windows_installer_args())
            .spawn()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = path;
        Err("automatic updates are not available on this platform".to_string())
    }
}

#[cfg(target_os = "windows")]
const VELOPACK_READY_SENTINEL: &str = "__velopack_ready__";

#[cfg(target_os = "windows")]
static PENDING_VELOPACK: std::sync::OnceLock<Mutex<Option<velopack::UpdateInfo>>> =
    std::sync::OnceLock::new();

#[cfg(target_os = "windows")]
fn pending_velopack() -> &'static Mutex<Option<velopack::UpdateInfo>> {
    PENDING_VELOPACK.get_or_init(|| Mutex::new(None))
}

#[cfg(target_os = "windows")]
fn velopack_manager() -> Option<velopack::UpdateManager> {
    let repo_url = format!("https://github.com/{OWNER}/{REPOSITORY}");
    let source = velopack::sources::GithubSource::new(&repo_url, None, false);
    velopack::UpdateManager::new(source, None, None).ok()
}

/// Velopack feeds carry notes only when the packager embedded them, which the
/// release workflow has never done, so they come from the GitHub release for
/// the target tag - the same body the non-Windows check reads, and the only
/// place notes exist for already-published releases. A failed fetch leaves the
/// update without notes rather than failing the check.
#[cfg(target_os = "windows")]
fn velopack_notes(notes_markdown: &str, version: &str) -> Option<String> {
    let embedded = (!notes_markdown.trim().is_empty()).then(|| notes_markdown.to_string());
    embedded.or_else(|| fetch_release_notes(version))
}

#[cfg(target_os = "windows")]
fn fetch_release_notes(version: &str) -> Option<String> {
    let url = format!("https://api.github.com/repos/{OWNER}/{REPOSITORY}/releases/tags/v{version}");
    let payload = fetch_text(&url).ok()?;
    let release: serde_json::Value = serde_json::from_str(&payload).ok()?;
    notes_from_release(&release)
}

#[cfg(target_os = "windows")]
fn check_velopack() -> Option<Status> {
    let manager = velopack_manager()?;
    match manager.check_for_updates() {
        Ok(velopack::UpdateCheck::NoUpdateAvailable | velopack::UpdateCheck::RemoteIsEmpty) => {
            if let Ok(mut slot) = pending_velopack().lock() {
                *slot = None;
            }
            Some(Status::UpToDate)
        }
        Ok(velopack::UpdateCheck::UpdateAvailable(info)) => {
            let release = &info.TargetFullRelease;
            let notes = velopack_notes(&release.NotesMarkdown, &release.Version);
            let status = Status::Available {
                version: release.Version.clone(),
                artifact: Artifact {
                    name: release.FileName.clone(),
                    url: String::new(),
                    size: release.Size,
                },
                sha512: release.SHA256.clone(),
                notes,
            };
            if let Ok(mut slot) = pending_velopack().lock() {
                *slot = Some(*info);
            }
            Some(status)
        }
        Err(error) => Some(Status::Error {
            message: error.to_string(),
        }),
    }
}

#[cfg(target_os = "windows")]
fn download_velopack(
    on_progress: impl Fn(f32) + Send + 'static,
) -> Option<Result<std::path::PathBuf, String>> {
    let info = pending_velopack().lock().ok()?.clone()?;
    let manager = velopack_manager()?;
    let (tx, rx) = std::sync::mpsc::channel::<i16>();
    let progress_thread = std::thread::spawn(move || {
        while let Ok(percent) = rx.recv() {
            on_progress(f32::from(percent.clamp(0, 100)) / 100.0);
        }
    });
    let outcome = manager.download_updates(&info, Some(tx));
    let _ = progress_thread.join();
    Some(
        outcome
            .map(|()| std::path::PathBuf::from(VELOPACK_READY_SENTINEL))
            .map_err(|error| error.to_string()),
    )
}

#[cfg(target_os = "windows")]
fn apply_velopack_update() -> Result<(), String> {
    let info = pending_velopack()
        .lock()
        .map_err(|_| "Velopack update state is unavailable".to_string())?
        .clone()
        .ok_or_else(|| "No downloaded Velopack update is ready".to_string())?;
    let manager = velopack_manager()
        .ok_or_else(|| "Velopack updater is not available for this installation".to_string())?;
    manager
        .wait_exit_then_apply_updates(&info.TargetFullRelease, false, true, &[] as &[&str])
        .map_err(|error| error.to_string())
}

#[cfg(any(target_os = "windows", test))]
fn windows_installer_args() -> &'static [&'static str] {
    &["--silent"]
}

#[cfg(target_os = "macos")]
const MACOS_APPLY_SH: &str = r#"#!/bin/sh
pid="$1"
src="$2"
dst="$3"
staging="$4"
i=0
while kill -0 "$pid" 2>/dev/null; do
  i=$((i + 1))
  if [ "$i" -gt 300 ]; then
    exit 1
  fi
  sleep 0.2
done
xattr -dr com.apple.quarantine "$src" >/dev/null 2>&1 || true
backup="${dst}.backup.$$"
rm -rf "$backup"
if [ -e "$dst" ]; then
  if ! mv "$dst" "$backup"; then
    exit 1
  fi
fi
if ! mv "$src" "$dst"; then
  if [ -e "$backup" ]; then
    mv "$backup" "$dst" >/dev/null 2>&1 || true
  fi
  exit 1
fi
rm -rf "$backup" "$staging"
exec open "$dst"
"#;

#[cfg(any(target_os = "macos", test))]
pub fn current_app_bundle_from_exe(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    if !path_is_packaged(exe) {
        return None;
    }
    exe.ancestors()
        .find(|ancestor| ancestor.extension().is_some_and(|ext| ext == "app"))
        .map(std::path::Path::to_path_buf)
}

#[cfg(any(target_os = "macos", test))]
fn parse_team_identifier(codesign_output: &str) -> Option<String> {
    codesign_output.lines().find_map(|line| {
        let value = line.strip_prefix("TeamIdentifier=")?.trim();
        (!value.is_empty() && value != "not set").then(|| value.to_string())
    })
}

#[cfg(target_os = "macos")]
fn bundle_team_identifier(bundle: &std::path::Path) -> Option<String> {
    let output = std::process::Command::new("codesign")
        .args(["-dv", "--verbose=4"])
        .arg(bundle)
        .output()
        .ok()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    parse_team_identifier(&stderr)
}

#[cfg(target_os = "macos")]
fn verify_mac_update_signature(
    staged: &std::path::Path,
    installed: &std::path::Path,
) -> Result<(), String> {
    let Some(expected_team) = bundle_team_identifier(installed) else {
        return Ok(());
    };
    let status = std::process::Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(staged)
        .status()
        .map_err(|error| error.to_string())?;
    if !status.success() {
        return Err("the macOS update failed code signature verification".to_string());
    }
    let staged_team = bundle_team_identifier(staged);
    if staged_team.as_deref() != Some(expected_team.as_str()) {
        return Err("the macOS update was not signed by the expected developer team".to_string());
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
struct StagingDirGuard(Option<std::path::PathBuf>);

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl StagingDirGuard {
    fn new(path: std::path::PathBuf) -> Self {
        Self(Some(path))
    }

    fn path(&self) -> &std::path::Path {
        self.0.as_deref().expect("staging directory still owned")
    }

    fn disarm(&mut self) -> std::path::PathBuf {
        self.0.take().expect("staging directory still owned")
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", all(test, unix)))]
fn create_private_update_dir(
    base: &std::path::Path,
    prefix: &str,
) -> Result<std::path::PathBuf, String> {
    use std::os::unix::fs::DirBuilderExt as _;
    static NEXT_DIR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    for _ in 0..32 {
        let seq = NEXT_DIR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let candidate = base.join(format!("{prefix}-{}-{seq}-{nanos}", std::process::id()));
        match std::fs::DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("failed to create a private update directory".to_string())
}

#[cfg(any(target_os = "macos", target_os = "linux", all(test, unix)))]
fn write_private_update_script(
    dir: &std::path::Path,
    contents: &str,
) -> Result<std::path::PathBuf, String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let script = dir.join("apply.sh");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&script)
        .map_err(|error| error.to_string())?;
    file.write_all(contents.as_bytes())
        .map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())?;
    Ok(script)
}

#[cfg(target_os = "macos")]
fn launch_macos(path: &std::path::Path) -> Result<(), String> {
    if path.extension().is_some_and(|ext| ext == "zip") {
        if let Some((staging, app)) = extract_mac_app(path)? {
            let mut staging_guard = StagingDirGuard::new(staging);
            if let Ok(exe) = std::env::current_exe() {
                if let Some(installed) = current_app_bundle_from_exe(&exe) {
                    verify_mac_update_signature(&app, &installed)?;
                    let script = write_private_update_script(staging_guard.path(), MACOS_APPLY_SH)?;
                    std::process::Command::new("nohup")
                        .arg("sh")
                        .arg(&script)
                        .arg(std::process::id().to_string())
                        .arg(&app)
                        .arg(&installed)
                        .arg(staging_guard.path())
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                        .map_err(|error| error.to_string())?;
                    staging_guard.disarm();
                    return Ok(());
                }
            }
            std::process::Command::new("open")
                .arg(&app)
                .spawn()
                .map_err(|error| error.to_string())?;
            staging_guard.disarm();
            return Ok(());
        }
    }
    std::process::Command::new("open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "macos")]
fn extract_mac_app(
    zip: &std::path::Path,
) -> Result<Option<(std::path::PathBuf, std::path::PathBuf)>, String> {
    let mut guard = StagingDirGuard::new(create_private_update_dir(
        &std::env::temp_dir(),
        "poratake-update",
    )?);
    let status = std::process::Command::new("ditto")
        .args(["-xk", "--"])
        .arg(zip)
        .arg(guard.path())
        .status()
        .map_err(|error| error.to_string())?;
    if !status.success() {
        return Err("failed to unpack the macOS update".to_string());
    }
    Ok(find_app_bundle(guard.path()).map(|app| (guard.disarm(), app)))
}

#[cfg(any(target_os = "macos", test))]
pub fn find_app_bundle(root: &std::path::Path) -> Option<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, depth: usize) -> Option<std::path::PathBuf> {
        if depth > 4 {
            return None;
        }
        let entries = std::fs::read_dir(dir).ok()?;
        let mut fallback = None;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "app") && path.is_dir() {
                if path.file_name().is_some_and(|name| name == "Poratake.app") {
                    return Some(path);
                }
                fallback = Some(path);
            } else if path.is_dir() {
                if let Some(found) = walk(&path, depth + 1) {
                    return Some(found);
                }
            }
        }
        fallback
    }
    walk(root, 0)
}

#[cfg(target_os = "linux")]
fn launch_linux(path: &std::path::Path) -> Result<(), String> {
    let install_dir = current_install_dir()?;
    let mut staging_guard = StagingDirGuard::new(create_private_update_dir(
        &std::env::temp_dir(),
        "poratake-update",
    )?);
    let payload = staging_guard.path().join("payload");
    std::fs::create_dir(&payload).map_err(|error| error.to_string())?;
    let status = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(path)
        .arg("-C")
        .arg(&payload)
        .status()
        .map_err(|error| error.to_string())?;
    if !status.success() {
        return Err("failed to unpack the Linux update".to_string());
    }
    if !payload.join("poratake-gpui").is_file() {
        return Err("the Linux update is missing poratake-gpui".to_string());
    }
    let script = write_private_update_script(staging_guard.path(), LINUX_APPLY_SH)?;
    std::process::Command::new("nohup")
        .arg("sh")
        .arg(&script)
        .arg(std::process::id().to_string())
        .arg(&payload)
        .arg(&install_dir)
        .arg("poratake-gpui")
        .arg(staging_guard.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    staging_guard.disarm();
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
const LINUX_APPLY_SH: &str = r#"#!/bin/sh
pid="$1"
src="$2"
dst="$3"
bin="$4"
cleanup="$5"
i=0
while kill -0 "$pid" 2>/dev/null; do
  i=$((i + 1))
  if [ "$i" -gt 300 ]; then
    exit 1
  fi
  sleep 0.2
done
cp -a "$src"/. "$dst"/ || exit 1
rm -rf "$cleanup"
exec "$dst/$bin"
"#;

#[cfg(target_os = "linux")]
fn current_install_dir() -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    exe.parent()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| "the running binary has no install directory".to_string())
}

#[cfg(test)]
mod artifact_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_installer_is_the_exe_for_this_architecture() {
        let assets = json!([
            { "name": "Poratake-0.9.6-win-arm64.exe", "browser_download_url": "https://x/arm", "size": 1 },
            { "name": "Poratake-0.9.6-win-x64.exe", "browser_download_url": "https://x/x64", "size": 2 },
            { "name": "latest.yml", "browser_download_url": "https://x/yml", "size": 3 },
        ]);
        let found = find_installer(&assets, "-win-x64.exe").expect("the x64 installer");
        assert_eq!(found.name, "Poratake-0.9.6-win-x64.exe");
        assert_eq!(found.url, "https://x/x64");
        assert_eq!(found.size, 2);

        // A release with no artifact for this platform is a real case.
        assert!(find_installer(&assets, "-win-riscv.exe").is_none());
        assert!(find_installer(&json!([]), "-win-x64.exe").is_none());
    }

    #[test]
    fn installer_downloads_stay_in_the_temp_directory() {
        assert!(installer_path("Poratake-0.9.6-win-x64.exe").is_ok());
        assert!(installer_path("Poratake-0.9.6-linux-x64.tar.gz").is_ok());
        assert!(installer_path("../Poratake.exe").is_err());
        assert!(installer_path("C:\\Poratake.exe").is_err());
        assert_eq!(windows_installer_args(), &["--silent"]);
    }

    #[test]
    fn the_suffix_follows_the_build_configuration() {
        #[cfg(target_os = "windows")]
        {
            assert!(installer_suffix().starts_with("-win-"));
            assert!(installer_suffix().ends_with(".exe"));
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(installer_suffix(), "-universal-mac.zip");
            assert_eq!(manifest_name(), "latest-mac.yml");
        }
        #[cfg(target_os = "linux")]
        {
            assert!(installer_suffix().starts_with("-linux-"));
            assert!(installer_suffix().ends_with(".tar.gz"));
            assert_eq!(manifest_name(), "latest-linux.yml");
        }
    }

    #[test]
    fn the_manifest_is_the_electron_updater_feed_for_this_os() {
        let assets = json!([
            { "name": "latest.yml", "browser_download_url": "https://x/win", "size": 1 },
            { "name": "latest-mac.yml", "browser_download_url": "https://x/mac", "size": 2 },
            { "name": "latest-linux.yml", "browser_download_url": "https://x/linux", "size": 3 },
            { "name": "Poratake-0.9.6-universal-mac.zip", "browser_download_url": "https://x/zip", "size": 4 },
            { "name": "Poratake-0.9.6-linux-x64.tar.gz", "browser_download_url": "https://x/tgz", "size": 5 },
        ]);
        assert_eq!(
            find_manifest(&assets, "latest-mac.yml").as_deref(),
            Some("https://x/mac")
        );
        assert_eq!(
            find_manifest(&assets, "latest.yml").as_deref(),
            Some("https://x/win")
        );
        assert_eq!(
            find_manifest(&assets, "latest-linux.yml").as_deref(),
            Some("https://x/linux")
        );
        assert!(find_installer(&assets, "-universal-mac.zip").is_some());
        assert!(find_installer(&assets, "-linux-x64.tar.gz").is_some());
    }

    #[test]
    fn the_digest_comes_from_the_manifest_entry_for_that_file() {
        let manifest = "version: 0.9.6\n\
                        files:\n\
                        \x20 - url: Poratake-0.9.6-win-x64.exe\n\
                        \x20   sha512: AAAAx64\n\
                        \x20   size: 90000000\n\
                        \x20 - url: Poratake-0.9.6-win-arm64.exe\n\
                        \x20   sha512: BBBBarm\n\
                        path: Poratake-0.9.6-win-x64.exe\n\
                        sha512: AAAAx64\n";
        assert_eq!(
            sha512_for(manifest, "Poratake-0.9.6-win-x64.exe").as_deref(),
            Some("AAAAx64")
        );
        assert_eq!(
            sha512_for(manifest, "Poratake-0.9.6-win-arm64.exe").as_deref(),
            Some("BBBBarm")
        );
        assert_eq!(sha512_for(manifest, "nothing.exe"), None);

        let quoted = "files:\n\
                      \x20 - url: 'Poratake-0.9.6-linux-x64.tar.gz'\n\
                      \x20   sha512: 'CCCClinux'\n";
        assert_eq!(
            sha512_for(quoted, "Poratake-0.9.6-linux-x64.tar.gz").as_deref(),
            Some("CCCClinux")
        );
    }

    #[test]
    fn an_app_bundle_is_the_poratake_app_when_present() {
        let root = tempfile::tempdir().expect("temp dir");
        let nested = root.path().join("Poratake-0.9.6").join("Poratake.app");
        std::fs::create_dir_all(&nested).expect("app bundle");
        std::fs::create_dir_all(root.path().join("Other.app")).expect("other bundle");
        assert_eq!(
            find_app_bundle(root.path()).as_deref(),
            Some(nested.as_path())
        );
    }

    #[test]
    fn a_digest_is_the_base64_sha512_electron_builder_publishes() {
        // Known value: base64(sha512("")) .
        assert_eq!(
            digest(b""),
            "z4PhNX7vuL3xVChQ1m2AB9Yg5AULVxXcg/SpIdNs6c5H0NE8XYXysP+DGNKHfuwvY7kxvUdBeoGlODJ6+SfaPg=="
        );
        assert!(digest_matches(" abc ", "abc"));
        assert!(!digest_matches("abc", "abd"));
    }

    #[test]
    fn resolves_packaged_macos_bundle_root_and_team_id() {
        assert_eq!(
            current_app_bundle_from_exe(std::path::Path::new(
                "/Applications/Poratake.app/Contents/MacOS/poratake-gpui"
            )),
            Some(std::path::PathBuf::from("/Applications/Poratake.app"))
        );
        assert_eq!(
            current_app_bundle_from_exe(std::path::Path::new(
                "/repo/src/main/target/release/poratake-gpui"
            )),
            None
        );
        assert_eq!(
            parse_team_identifier("Identifier=com.porabuild.poratake\nTeamIdentifier=ABC123XYZ0\n")
                .as_deref(),
            Some("ABC123XYZ0")
        );
        assert!(parse_team_identifier("TeamIdentifier=not set\n").is_none());
    }

    #[test]
    fn linux_apply_script_aborts_before_deleting_staging_on_copy_failure() {
        let copy_idx = LINUX_APPLY_SH
            .find("cp -a \"$src\"/. \"$dst\"/ || exit 1")
            .expect("copy failure guard");
        let rm_idx = LINUX_APPLY_SH
            .find("rm -rf \"$cleanup\"")
            .expect("staging cleanup");
        assert!(copy_idx < rm_idx);
        assert!(LINUX_APPLY_SH.contains("cleanup=\"$5\""));
    }

    #[cfg(unix)]
    #[test]
    fn private_update_dir_and_script_use_restricted_modes() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().unwrap();
        let dir = create_private_update_dir(root.path(), "poratake-update").unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let script = write_private_update_script(&dir, "#!/bin/sh\nexit 0\n").unwrap();
        assert_eq!(
            std::fs::metadata(&script).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}
