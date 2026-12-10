//! Pool of warm `qoob3d worker` processes (AG-PJ-05, agent.md §2.1,
//! ADR-0053). A job takes an idle worker, sends one request line and waits
//! for the answer while it watches the limits every [`POLL`]: wall-clock
//! time, resident memory and cancellation. A worker that exceeds a limit is
//! killed, one that dies on its own is a crash; both are replaced, so the
//! pool keeps its size. A worker that is too large after its job is replaced
//! as well (recycling, AG-PF-03). A job thread that panics while it holds a
//! worker gives it up through [`Lease`], so the pool never shrinks (AG-HD-01).
//!
//! Workers are only ever started from the program the service itself runs
//! ([`Program`], WS-PRE-07): once another file has taken its place, the pool
//! starts no worker any more and [`Pool::replaced`] tells the service to
//! make room for a new one.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use qoob3d_core::project::Limits;

use crate::worker::{ANSWER_MARK, Answer, ErrorKind, PartError, Request};

#[cfg(test)]
mod tests;

/// Interval of the limit checks (§2.1: memory polled every 0.2 s).
const POLL: Duration = Duration::from_millis(200);

/// Why a worker cannot be started or had once the executable was replaced.
const REPLACED: &str = "the qoob3d executable was replaced while the service ran (an update or a \
                        new build), and a worker of another build is never started; the service \
                        stops when its jobs have ended and the next request starts the new one: \
                        run this again";

/// The executable of the service and of its workers, as it was when the
/// service started (WS-PRE-07). A build or an update puts a new file under
/// the same name; a worker started from it would be another program than
/// the service that reads its answers, with other cache keys.
struct Program {
    path: PathBuf,
    /// `None`: it could not be read at the start.
    stamp: Option<Stamp>,
}

/// Size and modification time of a file. Not its inode: cargo copies the
/// built program into place on every run, and that copy keeps both.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: SystemTime,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        Some(Self { size: meta.len(), modified: meta.modified().ok()? })
    }
}

impl Program {
    fn at(path: PathBuf) -> Self {
        let stamp = Stamp::of(&path);
        Self { path, stamp }
    }

    /// The file under the name is no longer the one of the start (or gone).
    fn replaced(&self) -> bool {
        Stamp::of(&self.path) != self.stamp
    }
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    answers: Receiver<Answer>,
}

impl Worker {
    /// Starts a worker of `program`.
    ///
    /// # Errors
    /// The process did not start, or the executable was replaced (WS-PRE-07).
    fn spawn(program: &Program) -> std::io::Result<Self> {
        if program.replaced() {
            return Err(std::io::Error::other(REPLACED));
        }
        let mut child = Command::new(&program.path)
            .arg("worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        // Replaced between the look and the start: this child may be of
        // either build, so it is not used.
        if program.replaced() {
            child.kill().ok();
            child.wait().ok();
            return Err(std::io::Error::other(REPLACED));
        }
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no worker stdin"))?;
        let stdout =
            child.stdout.take().ok_or_else(|| std::io::Error::other("no worker stdout"))?;
        let (tx, answers) = mpsc::channel();
        let pid = child.id();
        std::thread::Builder::new().name(format!("qoob3d-worker-{pid}")).spawn(move || {
            let mut out = BufReader::new(stdout);
            let mut line = Vec::new();
            // Bytes, not `lines()`: OCCT may print something that is not UTF-8.
            while out.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                let text = String::from_utf8_lossy(&line);
                let answer =
                    text.find(ANSWER_MARK).and_then(|i| serde_json::from_str(&text[i..]).ok());
                if let Some(answer) = answer {
                    if tx.send(answer).is_err() {
                        break;
                    }
                } else {
                    tracing::debug!(pid, "worker output: {}", text.trim_end());
                }
                line.clear();
            }
        })?;
        Ok(Self { child, stdin, answers })
    }

    /// Kills (if still running) and reaps the process.
    fn end(mut self) -> Option<ExitStatus> {
        self.child.kill().ok();
        self.child.wait().ok()
    }
}

/// A busy worker on loan to one `run`. Dropped without `give` (an early
/// return or a panic of the job thread), the worker is replaced: its state
/// is unknown.
struct Lease<'a> {
    pool: &'a Pool,
    worker: Option<Worker>,
}

impl Lease<'_> {
    /// The worker is idle again.
    fn give(mut self) {
        if let Some(worker) = self.worker.take() {
            self.pool.give(worker);
        }
    }

    /// Ends the worker and puts a fresh one in its place.
    fn retire(mut self) -> Option<ExitStatus> {
        self.worker.take().and_then(|worker| self.pool.retire(worker))
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.pool.retire(worker);
        }
    }
}

pub(crate) struct Pool {
    program: Program,
    idle: Mutex<Vec<Worker>>,
    available: Condvar,
    /// Live workers, idle or busy.
    total: AtomicUsize,
    busy: AtomicUsize,
    closed: AtomicBool,
    /// Resident memory (MB) above which a worker is replaced after its job.
    recycle_mb: u64,
    /// Workers recycled since the start.
    recycled: AtomicUsize,
    /// Largest resident memory (MB) seen at a busy worker.
    peak_mb: AtomicU64,
}

impl Pool {
    /// Starts `count` workers of the executable `exe`.
    pub(crate) fn start(exe: PathBuf, count: usize, recycle_mb: u64) -> Self {
        let program = Program::at(exe);
        let mut idle = Vec::new();
        for _ in 0..count {
            match Worker::spawn(&program) {
                Ok(w) => idle.push(w),
                Err(e) => tracing::error!("starting a worker: {e}"),
            }
        }
        Self {
            program,
            total: AtomicUsize::new(idle.len()),
            idle: Mutex::new(idle),
            available: Condvar::new(),
            busy: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
            recycle_mb,
            recycled: AtomicUsize::new(0),
            peak_mb: AtomicU64::new(0),
        }
    }

    /// Another file took the place of the executable since the start
    /// (WS-PRE-07): no worker is started any more, and the service stops
    /// as soon as nothing runs.
    pub(crate) fn replaced(&self) -> bool {
        self.program.replaced()
    }

    /// Workers recycled since the start, for `/status` (AG-PF-03).
    pub(crate) fn recycled(&self) -> usize {
        self.recycled.load(Ordering::SeqCst)
    }

    /// Largest resident memory (MB) polled at a busy worker (AG-PF-06).
    pub(crate) fn peak_mb(&self) -> u64 {
        self.peak_mb.load(Ordering::SeqCst)
    }

    /// `(count, busy)` for `/status`.
    pub(crate) fn counts(&self) -> (usize, usize) {
        (self.total.load(Ordering::SeqCst), self.busy.load(Ordering::SeqCst))
    }

    /// Runs `request` on a worker within `limits`.
    ///
    /// # Errors
    /// Limit, crash, cancellation or no worker; the worker's own failures
    /// come back as an [`Answer`] with `ok: false`.
    pub(crate) fn run(
        &self,
        request: &Request,
        limits: &Limits,
        cancel: &AtomicBool,
    ) -> Result<Answer, PartError> {
        let mut lease = Lease { pool: self, worker: Some(self.take(cancel)?) };
        let Some(worker) = lease.worker.as_mut() else {
            return Err(crash(None));
        };
        let line = serde_json::to_string(request)
            .map_err(|e| PartError::new(ErrorKind::BadRequest, format!("request: {e}")))?;
        if writeln!(worker.stdin, "{line}").and_then(|()| worker.stdin.flush()).is_err() {
            return Err(crash(lease.retire()));
        }
        let start = Instant::now();
        // The config bounds `time_s` (AG-HD-01); a value that still is no
        // duration counts as no time at all.
        let time_limit = Duration::try_from_secs_f64(limits.time_s).unwrap_or(Duration::ZERO);
        loop {
            match worker.answers.recv_timeout(POLL) {
                Ok(answer) if answer.job == request.job => {
                    let rss = resident_mb(worker.child.id()).unwrap_or(0);
                    self.peak_mb.fetch_max(rss, Ordering::SeqCst);
                    if rss > self.recycle_mb {
                        tracing::info!(rss, limit = self.recycle_mb, "recycling a worker");
                        self.recycled.fetch_add(1, Ordering::SeqCst);
                        lease.retire();
                    } else {
                        lease.give();
                    }
                    return Ok(answer);
                }
                Ok(_) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(crash(lease.retire())),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let rss = resident_mb(worker.child.id());
            self.peak_mb.fetch_max(rss.unwrap_or(0), Ordering::SeqCst);
            // Dropping the lease on these returns kills and replaces the worker.
            if cancel.load(Ordering::SeqCst) {
                return Err(PartError::new(ErrorKind::Cancelled, "cancelled"));
            }
            if start.elapsed() >= time_limit {
                let message = format!("time limit of {} s exceeded, worker killed", limits.time_s);
                return Err(PartError::new(ErrorKind::TimeLimit, message));
            }
            if let Some(rss) = rss
                && rss > limits.memory_mb
            {
                let message = format!(
                    "memory limit of {} MB exceeded ({rss} MB resident), worker killed",
                    limits.memory_mb
                );
                return Err(PartError::new(ErrorKind::MemoryLimit, message));
            }
        }
    }

    /// An idle, live worker; waits while all are busy.
    fn take(&self, cancel: &AtomicBool) -> Result<Worker, PartError> {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if cancel.load(Ordering::SeqCst) || self.closed.load(Ordering::SeqCst) {
                return Err(PartError::new(ErrorKind::Cancelled, "cancelled"));
            }
            if let Some(mut w) = idle.pop() {
                self.busy.fetch_add(1, Ordering::SeqCst);
                // Killed from outside while idle: replace it before use.
                if !matches!(w.child.try_wait(), Ok(None)) {
                    drop(idle);
                    self.retire(w);
                    idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
                    continue;
                }
                return Ok(w);
            }
            if self.total.load(Ordering::SeqCst) == 0 {
                let why =
                    if self.replaced() { REPLACED } else { "no worker process could be started" };
                return Err(PartError::new(ErrorKind::Crash, why));
            }
            idle =
                self.available.wait_timeout(idle, POLL).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn give(&self, worker: Worker) {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner).push(worker);
        self.busy.fetch_sub(1, Ordering::SeqCst);
        self.available.notify_one();
    }

    /// Ends a busy worker and puts a fresh one in its place (unless closed).
    fn retire(&self, worker: Worker) -> Option<ExitStatus> {
        let status = worker.end();
        let replacement = if self.closed.load(Ordering::SeqCst) {
            None
        } else {
            Worker::spawn(&self.program)
                .map_err(|e| tracing::error!("replacing a worker: {e}"))
                .ok()
        };
        if let Some(w) = replacement {
            self.give(w);
        } else {
            self.total.fetch_sub(1, Ordering::SeqCst);
            self.busy.fetch_sub(1, Ordering::SeqCst);
            self.available.notify_all();
        }
        status
    }

    /// Stops the idle workers; busy ones end when their job sees the
    /// cancellation. Waits up to `wait` for them.
    pub(crate) fn close(&self, wait: Duration) {
        self.closed.store(true, Ordering::SeqCst);
        let idle = std::mem::take(&mut *self.idle.lock().unwrap_or_else(PoisonError::into_inner));
        self.total.fetch_sub(idle.len(), Ordering::SeqCst);
        for w in idle {
            w.end();
        }
        self.available.notify_all();
        let deadline = Instant::now() + wait;
        while self.busy.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn crash(status: Option<ExitStatus>) -> PartError {
    let how = status.map_or_else(|| "unknown status".to_owned(), |s| s.to_string());
    PartError::new(ErrorKind::Crash, format!("the worker process died ({how})"))
}

/// Resident set size of `pid` in MB (Linux: `/proc/<pid>/status`).
#[cfg(target_os = "linux")]
fn resident_mb(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024)
}

/// Resident set size of `pid` in MB (`ps -o rss=`, kB).
#[cfg(not(target_os = "linux"))]
fn resident_mb(pid: u32) -> Option<u64> {
    let out = Command::new("ps").args(["-o", "rss=", "-p", &pid.to_string()]).output().ok()?;
    let kb: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    Some(kb / 1024)
}
