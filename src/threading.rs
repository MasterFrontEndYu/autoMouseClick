//! Small thread helpers shared by the hotkey listener and the key recorder.

use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
#[cfg(windows)]
use std::sync::mpsc::Receiver;

/// Waits up to `timeout` for `thread` to finish and joins it when it does. Returns `false` when
/// the thread is still running at the deadline; its handle is then dropped and the thread is
/// detached so the UI thread never blocks indefinitely on a stuck worker.
pub fn join_with_timeout(thread: JoinHandle<()>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if thread.is_finished() {
            let _ = thread.join();
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(2)));
    }
}

/// Posts a plain message to a worker thread's queue without blocking.
#[cfg(windows)]
pub fn post_thread_message(thread_id: u32, message: u32) -> Result<(), String> {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;

    // SAFETY: posting a plain message to a thread id has no pointer preconditions.
    unsafe { PostThreadMessageW(thread_id, message, WPARAM(0), LPARAM(0)) }
        .map_err(|error| error.to_string())
}

/// Why a worker thread did not report its id before the startup deadline.
#[cfg(windows)]
pub enum StartError {
    /// The worker reported an initialization error.
    Failed(String),
    /// The worker exited without reporting anything.
    Stopped,
    /// The worker missed the deadline and has been asked to stop.
    TimedOut,
}

/// Waits for a newly spawned worker to publish its thread id. On any failure the thread is
/// joined with the same timeout; a timed-out worker is canceled, asked to quit its message loop
/// when its id is already known, and given one last chance to exit. `on_timeout` releases
/// resources the caller owns (such as an installed hook) before the final join.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
pub fn await_worker_start(
    thread: JoinHandle<()>,
    ready: Receiver<Result<u32, String>>,
    thread_id: &AtomicU32,
    canceled: &AtomicBool,
    timeout: Duration,
    stop_message: u32,
    worker_name: &str,
    on_timeout: impl FnOnce(),
) -> Result<(u32, JoinHandle<()>), StartError> {
    match ready.recv_timeout(timeout) {
        Ok(Ok(thread_id)) => Ok((thread_id, thread)),
        Ok(Err(error)) => {
            if !join_with_timeout(thread, timeout) {
                eprintln!("The {worker_name} did not exit after a failed start; detaching it");
            }
            Err(StartError::Failed(error))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            if !join_with_timeout(thread, timeout) {
                eprintln!("The {worker_name} did not report ready; detaching it");
            }
            Err(StartError::Stopped)
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            // The worker may still publish its id or acquire resources after this point. Ask
            // it to exit and wake its queue when it already has one, then never block the UI
            // waiting for a stuck thread.
            canceled.store(true, Ordering::SeqCst);
            drop(ready);
            let thread_id = thread_id.load(Ordering::SeqCst);
            if thread_id != 0 {
                let _ = post_thread_message(thread_id, stop_message);
            }
            on_timeout();
            if !join_with_timeout(thread, timeout) {
                eprintln!(
                    "The {worker_name} did not become ready within {timeout:?}; detaching it"
                );
            }
            Err(StartError::TimedOut)
        }
    }
}
#[cfg(test)]
#[path = "threading_tests.rs"]
mod tests;
