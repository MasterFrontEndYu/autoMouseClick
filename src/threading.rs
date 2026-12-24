//! Small thread helpers shared by the hotkey listener and the key recorder.

use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_finished_thread_joins_before_the_deadline() {
        let thread = thread::spawn(|| {});
        assert!(join_with_timeout(thread, Duration::from_secs(1)));
    }

    #[test]
    fn a_blocked_thread_is_detached_at_the_deadline() {
        let (release, blocked) = mpsc::channel::<()>();
        let (done_sender, done) = mpsc::channel::<()>();
        let thread = thread::spawn(move || {
            let _ = blocked.recv();
            let _ = done_sender.send(());
        });

        assert!(!join_with_timeout(thread, Duration::from_millis(30)));

        // The detached thread finishes as soon as it is released.
        release.send(()).unwrap();
        done.recv_timeout(Duration::from_secs(1)).unwrap();
    }
}
