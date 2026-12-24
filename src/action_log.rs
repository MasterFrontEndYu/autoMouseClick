//! Optional action log written when "Log actions" is enabled.
//!
//! Each job appends a few short timestamped lines (start, finish/stop/failure) instead of one
//! line per injected click. That keeps long or very fast jobs from flooding the disk while still
//! leaving a record of what ran, when, and with which result.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::clock::{self, LocalNow};

/// Where the action log lives: next to `settings.ini` in the application data directory.
pub fn file_path() -> PathBuf {
    crate::config::Settings::file_path().with_file_name("actions.log")
}

/// Appends one timestamped line, creating the log directory when needed.
pub fn append_line(path: &Path, message: &str) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{} {message}", timestamp())
}

/// Quotes a value for a log line so paths and error messages containing spaces, quotes or line
/// breaks stay on one readable line.
pub fn quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

fn timestamp() -> String {
    match clock::local_now() {
        Some(now) => format_timestamp(now),
        None => {
            // The app targets Windows, so this fallback is only used by non-Windows builds and
            // tests that cannot read the local wall clock.
            let elapsed = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            format!("{}.{:03}", elapsed.as_secs(), elapsed.subsec_millis())
        }
    }
}

fn format_timestamp(now: LocalNow) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        now.year, now.month, now.day, now.hour, now.minute, now.second, now.millis
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_path(label: &str) -> PathBuf {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!(
                "autoMouseClick-{label}-{}-{elapsed}",
                std::process::id()
            ))
            .join("actions.log")
    }

    #[test]
    fn timestamps_include_date_time_and_milliseconds() {
        let now = LocalNow {
            year: 2026,
            month: 12,
            day: 24,
            hour: 9,
            minute: 5,
            second: 7,
            millis: 42,
        };
        assert_eq!(format_timestamp(now), "2026-12-24 09:05:07.042");
    }

    #[test]
    fn quoting_keeps_a_value_on_one_line() {
        assert_eq!(
            quote("C:\\Program Files\\app.exe"),
            r#""C:\\Program Files\\app.exe""#
        );
        assert_eq!(
            quote("line one\nline \"two\""),
            r#""line one\nline \"two\"""#
        );
    }

    #[test]
    fn lines_are_appended_to_a_created_directory() {
        let path = unique_path("action-log");
        append_line(&path, "job started mode=left-click").unwrap();
        append_line(&path, "job finished completed=3").unwrap();

        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" job started mode=left-click"));
        assert!(lines[1].ends_with(" job finished completed=3"));
        assert!(lines.iter().all(|line| line.len() > 24));

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
