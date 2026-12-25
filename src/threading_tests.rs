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
