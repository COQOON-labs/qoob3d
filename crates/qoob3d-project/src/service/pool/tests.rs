//! The pool and the executable of its service (WS-PRE-07): workers are only
//! ever started from the program the service itself runs. The finding behind
//! it (2026-12-10): a service that outlived a new build of `qoob3d` started
//! its next workers from the new file; their cache keys carried another
//! kernel fingerprint than the service expected, so every part it had just
//! built was `outdated` at once.
//!
//! The executable here is a shell script, so the tests need no kernel: it
//! reads its requests and never answers.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime};

use qoob3d_core::project::Limits;

use super::Pool;
use crate::worker::{ErrorKind, Request};

/// A folder of its own for one test.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("qoob3d-pool-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).expect("create the test folder");
    dir
}

/// Writes the program `script` to `path` the way a build or an update
/// does: a new file under the old name, `age` old.
fn install(path: &Path, script: &str, age: Duration) {
    let new = path.with_extension("new");
    std::fs::write(&new, script).expect("write the program");
    std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let file = std::fs::File::options().write(true).open(&new).expect("open the program");
    file.set_modified(SystemTime::now() - age).expect("set the modification time");
    drop(file);
    std::fs::rename(&new, path).expect("put the program in place");
}

/// A worker that reads requests and never answers; when it starts it
/// leaves the file `started`.
fn silent_worker(started: &Path) -> String {
    // The shell reads by itself, so its stdout stays open and it ends when
    // its stdin closes.
    format!("#!/bin/sh\n: > '{}'\nwhile read -r line; do :; done\n", started.display())
}

/// A request no worker of these tests answers, run with no time at all:
/// the worker that got it is killed and has to be replaced.
fn run_out_of_time(pool: &Pool, dir: &Path) -> crate::worker::PartError {
    let request: Request =
        serde_json::from_value(serde_json::json!({"job": 1, "dir": dir})).expect("a request");
    let limits = Limits { time_s: 0.0, ..Limits::default() };
    match pool.run(&request, &limits, &AtomicBool::new(false)) {
        Ok(answer) => panic!("a silent worker answered: {answer:?}"),
        Err(e) => e,
    }
}

fn wait_for(path: &Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

#[test]
fn ws_pre_07_an_untouched_executable_keeps_replacing_its_workers() {
    let dir = folder("same");
    let exe = dir.join("qoob3d");
    let first = dir.join("first");
    install(&exe, &silent_worker(&first), Duration::from_secs(60));
    let pool = Pool::start(exe, 1, u64::MAX);
    assert!(wait_for(&first), "the worker started");
    assert!(!pool.replaced());
    std::fs::remove_file(&first).expect("forget the first start");

    assert_eq!(run_out_of_time(&pool, &dir).kind, ErrorKind::TimeLimit);
    assert!(wait_for(&first), "the killed worker was replaced");
    assert_eq!(pool.counts(), (1, 0));
    assert!(!pool.replaced());
    pool.close(Duration::from_secs(1));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ws_pre_07_no_worker_is_started_from_a_replaced_executable() {
    let dir = folder("replaced");
    let exe = dir.join("qoob3d");
    let (first, second) = (dir.join("first"), dir.join("second"));
    install(&exe, &silent_worker(&first), Duration::from_secs(60));
    let pool = Pool::start(exe.clone(), 1, u64::MAX);
    assert!(wait_for(&first), "the worker started");
    assert!(!pool.replaced());

    // Another build takes the place of the program.
    install(&exe, &silent_worker(&second), Duration::ZERO);
    assert!(pool.replaced(), "the pool notices the new file under its name");

    // The warm worker is of the service's build and still takes a request;
    // killed, it is not replaced by one of the other build.
    assert_eq!(run_out_of_time(&pool, &dir).kind, ErrorKind::TimeLimit);
    assert_eq!(pool.counts(), (0, 0), "no worker of the new program joined the pool");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!second.exists(), "the new program was started as a worker");

    // What still asks for a worker learns why there is none.
    let error = run_out_of_time(&pool, &dir);
    assert_eq!(error.kind, ErrorKind::Crash);
    assert!(
        error.message.contains("executable was replaced") && error.message.contains("again"),
        "{}",
        error.message
    );
    pool.close(Duration::from_secs(1));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ws_pre_07_an_executable_that_is_gone_counts_as_replaced() {
    let dir = folder("gone");
    let exe = dir.join("qoob3d");
    let first = dir.join("first");
    install(&exe, &silent_worker(&first), Duration::from_secs(60));
    let pool = Pool::start(exe.clone(), 1, u64::MAX);
    assert!(wait_for(&first), "the worker started");
    std::fs::remove_file(&exe).expect("remove the program");
    assert!(pool.replaced());
    pool.close(Duration::from_secs(1));
    std::fs::remove_dir_all(&dir).ok();
}
