use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::connection::{connect_or_absent_with_timeout, ConnectResult};
use crate::ClientError;

// Shutdown may spend five seconds bounding a foreground shell, five seconds
// waiting for the next accepted lifecycle hook, and two seconds joining
// background tasks. Leave additional margin for endpoint cleanup and scheduler
// contention. A stopping server that still owns a socket file touches its
// mtime each time a lifecycle hook finishes, and that restarts this bound: a
// long drain that advances is waited for, a stuck one is still reported.
const SERVER_ENDPOINT_CLEANUP_TIMEOUT: Duration = Duration::from_secs(15);
// One poll accounts for at most this much of the socket-file wait: a stretch
// in which this client could not run (stopped, starved) is not time the server
// spent without progress, as the server counts its own hook grace.
#[cfg(unix)]
const SERVER_ENDPOINT_CLEANUP_MAX_STEP: Duration = Duration::from_millis(100);
const SERVER_ENDPOINT_PROBE_TIMEOUT: Duration = Duration::from_millis(50);
const SERVER_ENDPOINT_CLEANUP_MIN_POLL: Duration = Duration::from_millis(1);
const SERVER_ENDPOINT_CLEANUP_MAX_POLL: Duration = Duration::from_millis(10);

/// Waits until a stopped RMUX server has released its local endpoint.
///
/// Filesystem Unix sockets are considered released only after their pathname
/// is removed. Linux abstract sockets and Windows named pipes are probed with
/// bounded connections. A deadline is reported as an error rather than being
/// mistaken for a successful `kill-server`.
pub fn wait_for_server_endpoint_cleanup(endpoint: &Path) -> Result<(), ClientError> {
    wait_for_server_endpoint_cleanup_with(
        endpoint,
        SERVER_ENDPOINT_CLEANUP_TIMEOUT,
        SERVER_ENDPOINT_PROBE_TIMEOUT,
    )
}

fn wait_for_server_endpoint_cleanup_with(
    endpoint: &Path,
    cleanup_timeout: Duration,
    probe_timeout: Duration,
) -> Result<(), ClientError> {
    #[cfg(unix)]
    if !endpoint.as_os_str().is_empty() {
        return wait_for_filesystem_endpoint_cleanup(endpoint, cleanup_timeout);
    }

    let deadline = Instant::now() + cleanup_timeout;
    let mut next_poll = SERVER_ENDPOINT_CLEANUP_MIN_POLL;
    loop {
        match connect_or_absent_with_timeout(endpoint, probe_timeout) {
            Ok(ConnectResult::Absent) => return Ok(()),
            Ok(ConnectResult::Connected(connection)) => drop(connection),
            Err(error) if shutdown_probe_error_is_transient(&error) => {}
            Err(error) => return Err(error),
        }

        let now = Instant::now();
        if now >= deadline {
            return Err(cleanup_timeout_error(endpoint));
        }
        std::thread::sleep(next_poll.min(deadline.saturating_duration_since(now)));
        next_poll = (next_poll + next_poll).min(SERVER_ENDPOINT_CLEANUP_MAX_POLL);
    }
}

#[cfg(unix)]
fn wait_for_filesystem_endpoint_cleanup(
    endpoint: &Path,
    cleanup_timeout: Duration,
) -> Result<(), ClientError> {
    let mut wait = ObservedWait::new(Instant::now());
    let mut next_poll = SERVER_ENDPOINT_CLEANUP_MIN_POLL;
    let mut last_progress = None;
    loop {
        let progress = match std::fs::metadata(endpoint) {
            Ok(metadata) => metadata.modified().ok(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(ClientError::Io(error)),
        };
        wait.observe(Instant::now());
        if progress.is_some() && last_progress.is_some() && progress != last_progress {
            wait.restart();
        }
        last_progress = progress;
        let remaining = cleanup_timeout.saturating_sub(wait.waited);
        if remaining.is_zero() {
            return Err(cleanup_timeout_error(endpoint));
        }
        std::thread::sleep(next_poll.min(remaining));
        next_poll = (next_poll + next_poll).min(SERVER_ENDPOINT_CLEANUP_MAX_POLL);
    }
}

/// The time this client observed waiting since the server last showed progress.
#[cfg(unix)]
struct ObservedWait {
    waited: Duration,
    last_check: Instant,
}

#[cfg(unix)]
impl ObservedWait {
    fn new(now: Instant) -> Self {
        Self {
            waited: Duration::ZERO,
            last_check: now,
        }
    }

    fn observe(&mut self, now: Instant) {
        self.waited += now
            .saturating_duration_since(self.last_check)
            .min(SERVER_ENDPOINT_CLEANUP_MAX_STEP);
        self.last_check = now;
    }

    fn restart(&mut self) {
        self.waited = Duration::ZERO;
    }
}

fn cleanup_timeout_error(endpoint: &Path) -> ClientError {
    ClientError::Io(io::Error::new(
        io::ErrorKind::TimedOut,
        format!(
            "kill-server timed out waiting for the daemon endpoint '{}' to close",
            endpoint.display()
        ),
    ))
}

fn shutdown_probe_error_is_transient(error: &ClientError) -> bool {
    matches!(
        error,
        ClientError::Io(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::Interrupted
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::ConnectionReset
            )
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::{
        wait_for_server_endpoint_cleanup_with, ObservedWait, SERVER_ENDPOINT_CLEANUP_MAX_STEP,
        SERVER_ENDPOINT_PROBE_TIMEOUT,
    };
    use crate::ClientError;
    use std::path::PathBuf;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    #[test]
    fn filesystem_endpoint_cleanup_waits_for_path_removal() {
        let endpoint = unique_endpoint("wait");
        std::fs::write(&endpoint, b"occupied").expect("create endpoint marker");
        let removed_endpoint = endpoint.clone();
        let remover = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            std::fs::remove_file(removed_endpoint).expect("remove endpoint marker");
        });

        let started = Instant::now();
        wait_for_server_endpoint_cleanup_with(
            &endpoint,
            Duration::from_secs(1),
            SERVER_ENDPOINT_PROBE_TIMEOUT,
        )
        .expect("endpoint cleanup");
        remover.join().expect("endpoint remover");

        assert!(
            started.elapsed() >= Duration::from_millis(30),
            "cleanup returned before the endpoint path was removed"
        );
    }

    #[test]
    fn filesystem_endpoint_cleanup_waits_while_the_server_shows_progress() {
        let endpoint = unique_endpoint("progress");
        std::fs::write(&endpoint, b"occupied").expect("create endpoint marker");
        let stopping_server = endpoint.clone();
        let server = std::thread::spawn(move || {
            let marker = std::fs::File::options()
                .write(true)
                .open(&stopping_server)
                .expect("open endpoint marker");
            // Each touch lands well within the wait bound, even with coarse timers (macOS
            // coalesces the sleeps of a niced test), and the drain outlasts the bound threefold.
            for step in 1..=40_u64 {
                std::thread::sleep(Duration::from_millis(40));
                marker
                    .set_modified(UNIX_EPOCH + Duration::from_secs(1_000 + step))
                    .expect("show drain progress");
            }
            std::fs::remove_file(stopping_server).expect("remove endpoint marker");
        });

        let started = Instant::now();
        let waited = wait_for_server_endpoint_cleanup_with(
            &endpoint,
            Duration::from_millis(500),
            SERVER_ENDPOINT_PROBE_TIMEOUT,
        );
        server.join().expect("stopping server");

        waited.expect("a drain that keeps progressing is waited for");
        assert!(
            started.elapsed() >= Duration::from_millis(1_500),
            "cleanup returned before the endpoint path was removed"
        );
    }

    #[test]
    fn a_stretch_in_which_the_client_could_not_run_counts_as_one_step() {
        let started = Instant::now();
        let mut wait = ObservedWait::new(started);

        wait.observe(started + Duration::from_millis(10));
        assert_eq!(wait.waited, Duration::from_millis(10));
        wait.observe(started + Duration::from_secs(30));
        assert_eq!(
            wait.waited,
            Duration::from_millis(10) + SERVER_ENDPOINT_CLEANUP_MAX_STEP
        );
        wait.restart();
        assert_eq!(wait.waited, Duration::ZERO);
    }

    #[test]
    fn filesystem_endpoint_cleanup_timeout_is_an_error() {
        let endpoint = unique_endpoint("timeout");
        std::fs::write(&endpoint, b"occupied").expect("create endpoint marker");

        let error = wait_for_server_endpoint_cleanup_with(
            &endpoint,
            Duration::from_millis(20),
            SERVER_ENDPOINT_PROBE_TIMEOUT,
        )
        .expect_err("present endpoint must time out");
        let _ = std::fs::remove_file(&endpoint);

        assert!(
            matches!(
                error,
                ClientError::Io(ref io_error)
                    if io_error.kind() == std::io::ErrorKind::TimedOut
                        && io_error.to_string().contains(&endpoint.display().to_string())
            ),
            "unexpected cleanup error: {error}"
        );
    }

    fn unique_endpoint(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "rmux-endpoint-cleanup-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time after epoch")
                .as_nanos()
        ))
    }
}
