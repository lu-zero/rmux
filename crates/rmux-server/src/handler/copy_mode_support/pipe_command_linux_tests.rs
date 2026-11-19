use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rmux_os::process_tree_test_support::HeldExit;

use super::run_pipe_command;
use crate::handler::RequestHandler;

#[tokio::test(flavor = "current_thread")]
async fn shutdown_reports_copy_pipe_descendant_held_at_exit() {
    assert_shutdown_reports_held_descendant(false).await;
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_reports_copy_pipe_descendant_held_at_exit_under_load() {
    assert_shutdown_reports_held_descendant(true).await;
}

async fn assert_shutdown_reports_held_descendant(with_load: bool) {
    let handler = RequestHandler::new();
    let marker = std::env::temp_dir().join(format!(
        "rmux-copy-pipe-held-exit-{}-{}",
        std::process::id(),
        u8::from(with_load)
    ));
    let command = format!(
        "sleep 30 & printf '%s %s' \"$$\" \"$!\" > {0}.tmp; mv {0}.tmp {0}; wait",
        marker.display()
    );
    run_pipe_command(&handler, "/bin/sh", &command, None, b"selection")
        .await
        .expect("copy-pipe starts");
    tokio::time::timeout(Duration::from_secs(2), async {
        while !marker.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("copy-pipe publishes complete process ids");
    let pids = std::fs::read_to_string(&marker).expect("read process ids");
    std::fs::remove_file(&marker).expect("remove marker");
    let pids: Vec<i32> = pids
        .split_whitespace()
        .map(|pid| pid.parse().expect("numeric pid"))
        .collect();
    let mut descendant = HeldExit::seize(pids[1]);
    let load = ControlledLoad::new(with_load);
    let shutdown = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("shutdown runtime")
            .block_on(handler.shutdown_background_tasks_and_shell_processes())
    });

    // TRACEEXIT holds this owned descendant before its exit becomes observable.
    // This freezes the scheduling window after group SIGKILL, without sleeps,
    // retries, or relying on how quickly Linux schedules the descendant.
    descendant.wait_for_exit_stop();
    let unfinished = shutdown.join().expect("join shutdown");
    let descendant_live = rmux_os::process::is_live(pids[1] as u32);
    let leader_live = rmux_os::process::is_live(pids[0] as u32);
    descendant.release();
    drop(load);
    eprintln!(
        "held copy-pipe exit: load={with_load}, leader_live={leader_live}, \
         descendant_live={descendant_live}, unfinished={unfinished:?}"
    );
    assert!(!leader_live, "the shell has already stopped");
    assert!(descendant_live, "the descendant exit must still be held");
    assert_eq!(
        unfinished,
        vec!["rmux-shell-process-tree"],
        "shutdown must not report completion while a descendant is still live"
    );
}

struct ControlledLoad {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl ControlledLoad {
    fn new(enabled: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let worker = enabled.then(|| {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::hint::black_box(1_u64.wrapping_add(1));
                    std::hint::spin_loop();
                }
            })
        });
        Self { stop, worker }
    }
}

impl Drop for ControlledLoad {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.join().expect("join controlled CPU load");
        }
    }
}
