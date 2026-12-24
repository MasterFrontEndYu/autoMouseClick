//! Optional action log written when "Log actions" is enabled.
//!
//! Each job appends a few short timestamped lines (start, finish/stop/failure) instead of one
//! line per injected click. That keeps long or very fast jobs from flooding the disk while still
//! leaving a record of what ran, when, and with which result. Writes run on a small background
//! thread so a slow or locked log file cannot stall the interface, and the file rotates to one
//! backup (`actions.log.1`) before it grows past `MAX_LOG_BYTES`.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::mpsc::Sender;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cpui::{Waker, t};

use crate::clock::{self, LocalNow};

/// Maximum size of the current `actions.log` before it is rotated to `actions.log.1`.
const MAX_LOG_BYTES: u64 = 1024 * 1024;
/// Maximum number of queued lines before the UI thread refuses more without blocking.
const QUEUE_CAPACITY: usize = 64;
/// How long shutdown waits for queued log lines to be flushed before detaching the writer.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);

/// Where the action log lives: next to `settings.ini` in the application data directory.
pub fn file_path() -> PathBuf {
    crate::config::Settings::file_path().with_file_name("actions.log")
}

/// Appends one timestamped line, creating the log directory when needed. Rotates the current
/// file to `<path>.1` when adding the line would exceed [`MAX_LOG_BYTES`].
#[cfg(test)]
pub fn append_line(path: &Path, message: &str) -> io::Result<()> {
    append_line_with_limit(path, message, MAX_LOG_BYTES)
}

#[cfg(test)]
fn append_line_with_limit(path: &Path, message: &str, limit: u64) -> io::Result<()> {
    let line = format!("{} {message}\n", timestamp());
    append_preformatted_with_limit(path, &line, limit)
}

/// Appends a line whose timestamp was taken when the event happened (when the UI queued it),
/// not when a possibly backlogged writer thread gets around to it.
fn append_preformatted(path: &Path, line: &str) -> io::Result<()> {
    append_preformatted_with_limit(path, line, MAX_LOG_BYTES)
}

fn append_preformatted_with_limit(path: &Path, line: &str, limit: u64) -> io::Result<()> {
    // The size check, rotation and append form one transaction. Without a lock, two app
    // instances rotating at the same time can delete each other's fresh backup.
    let _lock = lock_log()?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    match fs::metadata(path) {
        Ok(metadata)
            if metadata.len() > 0 && metadata.len().saturating_add(line.len() as u64) > limit =>
        {
            rotate(path)?;
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(line.as_bytes())
}

#[cfg(not(windows))]
static LOCAL_LOG_LOCK: Mutex<()> = Mutex::new(());

/// Held for the whole check-size/rotate/append sequence. On Windows this is a named mutex so
/// other instances of the app are excluded too; Windows mutexes are recursive for the owning
/// thread, so a single logger never blocks itself.
struct LogLock {
    #[cfg(windows)]
    handle: windows::Win32::Foundation::HANDLE,
    #[cfg(not(windows))]
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl Drop for LogLock {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            use windows::Win32::Foundation::CloseHandle;
            use windows::Win32::System::Threading::ReleaseMutex;
            // SAFETY: this guard owns a handle to the mutex it acquired in `lock_log`.
            unsafe {
                let _ = ReleaseMutex(self.handle);
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(windows)]
fn lock_log() -> io::Result<LogLock> {
    use windows::Win32::Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{CreateMutexW, INFINITE, WaitForSingleObject};
    use windows::core::PCWSTR;

    let name: Vec<u16> = "Local\\autoMouseClick-action-log\0"
        .encode_utf16()
        .collect();
    // SAFETY: the NUL-terminated name outlives the call.
    let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
        .map_err(|error| io::Error::other(error.to_string()))?;
    // SAFETY: `handle` is a valid mutex handle owned by this guard.
    let wait = unsafe { WaitForSingleObject(handle, INFINITE) };
    if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
        Ok(LogLock { handle })
    } else {
        // SAFETY: the wait failed, so this thread does not own the mutex; release only the handle.
        unsafe {
            let _ = CloseHandle(handle);
        }
        Err(io::Error::other(format!(
            "could not lock the action log: wait returned {wait:?}"
        )))
    }
}

#[cfg(not(windows))]
fn lock_log() -> io::Result<LogLock> {
    Ok(LogLock {
        _guard: LOCAL_LOG_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
    })
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".1");
    PathBuf::from(name)
}

fn rotate(path: &Path) -> io::Result<()> {
    let backup = backup_path(path);
    match fs::remove_file(&backup) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    match fs::rename(path, &backup) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(())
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

#[derive(Debug)]
enum Command {
    Line(String),
    #[cfg(test)]
    Flush(Sender<()>),
}

/// Background writer owned by the interface. Log lines are queued in order on the UI thread;
/// the worker writes them and reports each outcome back so the UI can show a write failure.
pub struct ActionLog {
    path: PathBuf,
    commands: Option<mpsc::SyncSender<Command>>,
    results: Receiver<Result<(), String>>,
    waker: Arc<Mutex<Option<Waker>>>,
    worker: Option<JoinHandle<()>>,
    spawn_error: Option<String>,
}

impl ActionLog {
    pub fn new(path: PathBuf) -> Self {
        let (command_sender, commands) = mpsc::sync_channel::<Command>(QUEUE_CAPACITY);
        let (result_sender, results) = mpsc::channel();
        let waker: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let worker_path = path.clone();
        let worker_waker = Arc::clone(&waker);

        let spawned = thread::Builder::new()
            .name("auto-mouse-action-log".to_owned())
            .spawn(move || {
                while let Ok(command) = commands.recv() {
                    match command {
                        Command::Line(line) => {
                            let result = append_preformatted(&worker_path, &line)
                                .map_err(|error| error.to_string());
                            let _ = result_sender.send(result);
                            if let Ok(waker) = worker_waker.lock()
                                && let Some(waker) = waker.as_ref()
                            {
                                waker.wake();
                            }
                        }
                        #[cfg(test)]
                        Command::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            });

        match spawned {
            Ok(worker) => Self {
                path,
                commands: Some(command_sender),
                results,
                waker,
                worker: Some(worker),
                spawn_error: None,
            },
            Err(error) => Self {
                path,
                commands: None,
                results,
                waker,
                worker: None,
                spawn_error: Some(error.to_string()),
            },
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Sets the waker used to wake the UI when a background write finishes.
    pub fn set_waker(&self, waker: Waker) {
        if let Ok(mut slot) = self.waker.lock() {
            *slot = Some(waker);
        }
    }

    /// Queues one line in order. An error here means the writer could not even accept the line;
    /// write failures for accepted lines arrive through [`Self::take_results`].
    pub fn append(&self, message: impl Into<String>) -> Result<(), String> {
        if let Some(error) = &self.spawn_error {
            return Err(error.clone());
        }
        let Some(commands) = &self.commands else {
            return Err(t!("error-log-writer-unavailable").to_string());
        };
        let line = format!("{} {}\n", timestamp(), message.into());
        match commands.try_send(Command::Line(line)) {
            Ok(()) => Ok(()),
            Err(mpsc::TrySendError::Full(_)) => Err(t!("error-log-queue-full").to_string()),
            Err(mpsc::TrySendError::Disconnected(_)) => {
                Err(t!("error-log-writer-stopped").to_string())
            }
        }
    }

    /// Drains completed write outcomes since the last call, in write order.
    pub fn take_results(&self) -> Vec<Result<(), String>> {
        self.results.try_iter().collect()
    }

    /// Waits until all lines queued before this call have been written. Mostly useful for tests
    /// and deterministic shutdown; dropping the writer also drains its queue.
    #[cfg(test)]
    pub fn flush(&self) {
        let Some(commands) = &self.commands else {
            return;
        };
        let (done_sender, done) = mpsc::channel();
        if commands.send(Command::Flush(done_sender)).is_ok() {
            let _ = done.recv();
        }
    }
}

impl Drop for ActionLog {
    fn drop(&mut self) {
        // Dropping the sender closes the queue; the worker drains every line already queued
        // before exiting. Waiting is bounded so a stalled disk or locked file cannot keep the
        // UI thread from exiting.
        self.commands.take();
        if let Some(worker) = self.worker.take()
            && !crate::threading::join_with_timeout(worker, SHUTDOWN_TIMEOUT)
        {
            eprintln!(
                "The action log writer did not stop within {SHUTDOWN_TIMEOUT:?}; detaching it"
            );
        }
    }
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

    #[test]
    fn the_log_rotates_to_one_backup_before_exceeding_the_limit() {
        let path = unique_path("action-log-rotate");
        let message = "job finished completed=1234567890";
        // One timestamped line is 58 bytes, so the first line fits and the second rotates.
        let limit = 70;
        append_line_with_limit(&path, message, limit).unwrap();
        append_line_with_limit(&path, message, limit).unwrap();

        let backup = backup_path(&path);
        let current = fs::read_to_string(&path).unwrap();
        let previous = fs::read_to_string(&backup).unwrap();
        assert_eq!(current.lines().count(), 1);
        assert_eq!(previous.lines().count(), 1);
        assert!(current.trim_end().ends_with(message));
        assert!(previous.trim_end().ends_with(message));

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn queued_lines_are_written_in_order_by_the_background_writer() {
        let path = unique_path("action-log-async");
        let log = ActionLog::new(path.clone());
        log.append("job started mode=left-click").unwrap();
        log.append("job finished completed=3").unwrap();
        log.flush();

        let results = log.take_results();
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(Result::is_ok));

        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" job started mode=left-click"));
        assert!(lines[1].ends_with(" job finished completed=3"));

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn dropping_the_writer_drains_queued_lines_before_returning() {
        let path = unique_path("action-log-drop");
        {
            let log = ActionLog::new(path.clone());
            log.append("job started mode=left-click").unwrap();
            log.append("job stopped completed=1").unwrap();
        }

        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" job started mode=left-click"));
        assert!(lines[1].ends_with(" job stopped completed=1"));

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_full_queue_is_rejected_without_blocking_the_caller() {
        let _language = crate::i18n::test_support::english();
        let path = unique_path("action-log-full");
        let (command_sender, _commands) = mpsc::sync_channel::<Command>(QUEUE_CAPACITY);
        let (_result_sender, results) = mpsc::channel();
        let log = ActionLog {
            path,
            commands: Some(command_sender),
            results,
            waker: Arc::new(Mutex::new(None)),
            worker: None,
            spawn_error: None,
        };
        for index in 0..QUEUE_CAPACITY {
            log.append(format!("line {index}")).unwrap();
        }

        assert_eq!(
            log.append("overflow").unwrap_err(),
            "The action log queue is full."
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_queued_line_keeps_the_timestamp_from_when_it_was_queued() {
        let path = unique_path("action-log-queued-time");
        let log = ActionLog::new(path.clone());
        let before = timestamp();
        log.append("job started mode=left-click").unwrap();
        // Give a writer that stamps lines late plenty of time to fall behind the event.
        std::thread::sleep(Duration::from_millis(80));
        log.flush();
        let after = timestamp();

        let text = fs::read_to_string(&path).unwrap();
        let line = text.lines().next().unwrap();
        let stamped = &line[..23];
        assert!(
            stamped >= before.as_str() && stamped < after.as_str(),
            "the line should carry the enqueue time ({before}..{after}), got {stamped}"
        );

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn appending_waits_for_the_shared_action_log_lock() {
        let path = unique_path("action-log-lock");
        let lock = lock_log().unwrap();
        let (done_sender, done) = mpsc::channel();
        let worker_path = path.clone();
        let worker = thread::spawn(move || {
            append_line(&worker_path, "job started mode=left-click").unwrap();
            let _ = done_sender.send(());
        });

        assert!(
            done.recv_timeout(Duration::from_millis(80)).is_err(),
            "an append from another thread must wait while the log lock is held"
        );
        drop(lock);
        done.recv_timeout(Duration::from_secs(2))
            .expect("the append should proceed once the lock is released");
        worker.join().unwrap();

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
