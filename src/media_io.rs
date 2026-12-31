//! Time limits for an on-demand mount or a sleeping disk. Never run a
//! filesystem call here on the UI or device callback thread.
use std::io;
use std::time::{Duration, Instant};

pub(crate) const WAKE: Duration = Duration::from_secs(45);
pub(crate) const SHOW_WAIT: Duration = Duration::from_millis(650);

fn retry_slow_failure(kind: io::ErrorKind, elapsed: Duration) -> bool {
    // KIO can return a delayed ENOENT while a mount is coming online.
    // An immediate missing file or an access denial should fail immediately.
    matches!(kind, io::ErrorKind::NotFound | io::ErrorKind::TimedOut)
        && elapsed >= Duration::from_secs(2)
        && elapsed < WAKE
}

pub(crate) fn open_with_retry<T>(
    mut op: impl FnMut() -> io::Result<T>,
    cancelled: impl Fn() -> bool,
) -> io::Result<T> {
    let start = Instant::now();
    match op() {
        Err(e) if retry_slow_failure(e.kind(), start.elapsed()) && !cancelled() => op(),
        result => result,
    }
}

#[test]
fn only_slow_transient_failures_are_retried() {
    use io::ErrorKind::*;
    assert!(retry_slow_failure(NotFound, Duration::from_secs(8)));
    assert!(!retry_slow_failure(NotFound, Duration::ZERO));
    assert!(!retry_slow_failure(
        PermissionDenied,
        Duration::from_secs(8)
    ));
    assert!(!retry_slow_failure(TimedOut, WAKE));
}
