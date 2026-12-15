use std::any::Any;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::panic::Location;
use std::path::{Path, PathBuf};

const KEPT_REPORTS: usize = 10;
const PREFIX: &str = "panic-";
const EXTENSION: &str = ".log";

pub fn install() {
    install_at(crate::config::store::config_dir().join("logs"));
}

fn install_at(dir: PathBuf) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let report = render(
            thread.name().unwrap_or("unnamed"),
            &message(info.payload()),
            info.location(),
            &std::backtrace::Backtrace::force_capture().to_string(),
        );
        if let Err(error) = write(&dir, &report, chrono::Local::now()) {
            eprintln!("[crash-report] could not write a panic report: {error}");
        }
        default_hook(info);
    }));
}

fn message(payload: &(dyn Any + Send)) -> String {
    match (
        payload.downcast_ref::<&str>(),
        payload.downcast_ref::<String>(),
    ) {
        (Some(text), _) => (*text).to_owned(),
        (_, Some(text)) => text.clone(),
        _ => "a non-text panic payload".to_owned(),
    }
}

fn render(thread: &str, message: &str, location: Option<&Location>, backtrace: &str) -> String {
    let location = location.map_or_else(|| "an unknown location".to_owned(), ToString::to_string);
    format!(
        "Poratake {} panicked on thread '{thread}' at {location}:\n{message}\n\n{backtrace}\n",
        crate::product::VERSION
    )
}

fn write(dir: &Path, report: &str, at: chrono::DateTime<chrono::Local>) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let stem = format!("{PREFIX}{}", at.format("%Y%m%d-%H%M%S%.3f"));
    let mut attempt = 0_u32;
    let path = loop {
        let name = if attempt == 0 {
            format!("{stem}{EXTENSION}")
        } else {
            format!("{stem}-{attempt}{EXTENSION}")
        };
        let candidate = dir.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                file.write_all(report.as_bytes())?;
                break candidate;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    };
    prune(dir)?;
    Ok(path)
}

fn prune(dir: &Path) -> io::Result<()> {
    let mut reports: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(PREFIX) && name.ends_with(EXTENSION))
        })
        .collect();
    reports.sort();
    let excess = reports.len().saturating_sub(KEPT_REPORTS);
    reports[..excess].iter().try_for_each(fs::remove_file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn reports(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_panic_leaves_a_report_with_its_message_location_and_thread() {
        let dir = crate::util::test_paths::unique_temp("poratake-crash-report");
        let saved = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        install_at(dir.clone());
        let result = std::thread::Builder::new()
            .name("capture".into())
            .spawn(|| panic!("frame {} was empty", 7))
            .unwrap()
            .join();
        std::panic::set_hook(saved);
        assert!(result.is_err());

        let written: Vec<String> = reports(&dir)
            .iter()
            .map(|name| fs::read_to_string(dir.join(name)).unwrap())
            .collect();
        assert!(
            written.iter().any(|report| {
                report.contains("panicked on thread 'capture'")
                    && report.contains("frame 7 was empty")
                    && report.contains("crash_report.rs:")
            }),
            "{written:?}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn concurrent_panics_within_the_same_millisecond_preserve_both_reports() {
        let dir = crate::util::test_paths::unique_temp("poratake-crash-collision");
        let at = chrono::Local
            .with_ymd_and_hms(2026, 12, 15, 10, 0, 0)
            .unwrap();
        let first = write(&dir, "first panic", at).unwrap();
        let second = write(&dir, "second panic", at).unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read_to_string(&first).unwrap(), "first panic");
        assert_eq!(fs::read_to_string(&second).unwrap(), "second panic");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_the_newest_reports_are_kept() {
        let dir = crate::util::test_paths::unique_temp("poratake-crash-prune");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("unrelated.txt"), "keep").unwrap();
        let start = chrono::Local
            .with_ymd_and_hms(2026, 12, 15, 9, 59, 50)
            .unwrap();
        for second in 0..KEPT_REPORTS as i64 + 3 {
            write(&dir, "report", start + chrono::Duration::seconds(second)).unwrap();
        }

        let names = reports(&dir);
        assert_eq!(names.len(), KEPT_REPORTS + 1);
        assert!(names.contains(&"unrelated.txt".to_owned()));
        assert_eq!(names[0], "panic-20261215-095953.000.log");
        assert_eq!(names[KEPT_REPORTS - 1], "panic-20261215-100002.000.log");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_payload_without_text_is_still_reported() {
        assert_eq!(message(&"plain"), "plain");
        assert_eq!(message(&String::from("owned")), "owned");
        assert_eq!(message(&42_u8), "a non-text panic payload");
    }
}
