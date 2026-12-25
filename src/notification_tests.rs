use super::*;

#[test]
fn a_notification_enters_and_closes_six_seconds_after_it_was_shown() {
    let mut notification = Notification::new(
        "Something failed".to_owned(),
        NotificationKind::Error,
        Duration::ZERO,
    );
    assert_eq!(notification.deadline(), Duration::from_secs(6));

    let start = notification.motion(Duration::ZERO, 20.0);
    assert_eq!(start.opacity, 0.0);
    assert_eq!(start.offset, 20.0);
    assert!(start.animating);

    let entered = notification.motion(ENTER_DURATION, 20.0);
    assert_eq!(entered.opacity, 1.0);
    assert_eq!(entered.offset, 0.0);
    assert!(!entered.animating);

    notification.advance(Duration::from_millis(5_999));
    assert!(!notification.closing());
    notification.advance(Duration::from_secs(6));
    assert!(notification.closing());
    assert!(!notification.finished(Duration::from_secs(6)));
    assert!(notification.finished(Duration::from_secs(6) + EXIT_DURATION));

    let leaving = notification.motion(Duration::from_secs(6) + EXIT_DURATION / 2, 20.0);
    assert!(leaving.offset > 0.0 && leaving.offset < 20.0);
    assert!(leaving.opacity > 0.0 && leaving.opacity < 1.0);
}

#[test]
fn closing_by_hand_uses_the_same_short_exit_animation() {
    let mut notification = Notification::new(
        "Dismiss me".to_owned(),
        NotificationKind::Error,
        Duration::ZERO,
    );
    let clicked_at = Duration::from_secs(1);
    notification.closing_at = Some(clicked_at);
    assert!(notification.closing());
    assert!(!notification.finished(clicked_at + EXIT_DURATION / 2));
    assert!(notification.finished(clicked_at + EXIT_DURATION));
}
