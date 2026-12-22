//! Project service, worker processes, cache and CLI
//! against the real `qoob3d` binary (docs/requirements/agent.md §2, §2.1,
//! §3.1, §4; envelope and qmesh from docs/requirements/project-app.md;
//! ADR-0053), and the service hardening (§6.1: AG-HD-01, 02, 03, 06,
//! 10; ADR-0055). Every test names its requirement IDs.
//!
//! Test projects use only simple primitives (`box`, `cylinder`, `move`), so
//! every volume and bounding box is derived by hand next to the assertion.
//! Volumes of boxes and cylinders are exact in OCCT up to rounding; `VOL` =
//! 1e-6 relative is the same margin as the R1 kernel tests. Meshes are f32:
//! coordinates up to 40 mm round to < 4e-6 mm, so `F32_POS` = 1e-4 mm.
//!
//! Processes: every test owns its service through `support::Service`, whose
//! drop sends `/shutdown` and kills the service and its workers if they
//! linger; `support::Project` stops what is left and removes the folder
//! (helpers shared through `common/agent.rs`). The read-only checks share
//! one built project in `built_project_*`.

#[path = "common/builds.rs"]
mod builds;
#[path = "common/inspect.rs"]
mod inspect;
#[path = "common/agent.rs"]
mod support;

use std::collections::BTreeSet;
use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use builds::WAIT_S;
use inspect::assert_vec;
use qoob3d_core::qmesh;
use qoob3d_project::client;
use serde_json::{Value, json};
use support::{
    BIN, Project, START, Service, VOL, alive, assert_rel, assert_rel_f64, cli, exchange, kill,
    service_json, service_token, wait_until, workers_of,
};

const F32_POS: f64 = 1e-4;

// ===========================================================================
// Test projects
// ===========================================================================

/// A = box(a_size, 10, 10) with a_size = 20 → 20·10·10 = 2000 mm³,
/// bbox x ±10, y ±5, z 0..10.
const PART_A: &str = "part(\"A\", #{}, |deps| box(value(\"a_size\"), 10, 10));\n";
/// B = A moved by 30 in x → 2000 mm³, bbox x 20..40, y ±5, z 0..10.
const PART_B: &str = "part(\"B\", #{ depends: [\"A\"] }, |deps| deps[\"A\"].move(30, 0, 0));\n";
/// C = form::make() = box(4, 4, 4) → 64 mm³.
const PART_C: &str = "import \"lib/form\" as form;\npart(\"C\", #{}, |deps| form::make());\n";
const LIB_FORM: &str = "fn make() { box(4, 4, 4) }\n";
/// D = cylinder(10, 5) → π·5²·5 = 125π mm³, bbox x/y ±5, z 0..5.
const PART_D: &str = "part(\"D\", #{}, |deps| cylinder(10, 5));\n";
const VALUES: &str = "\
[a_size]
value = 20
source = \"test drawing\"
status = \"assumption\"

[unused_width]
value = 5
source = \"caliper\"
status = \"measured\"
";

/// Normal = box(10, 20, 30) → 6000 mm³.
const NORMAL: &str = "part(\"Normal\", #{}, |deps| box(10, 20, 30));\n";

/// Runs forever without hitting the operation limit (AG-SC-02, default 50 M):
/// 16 B doubled 14 times = 256 KiB; each loop iteration copies 512 KiB with a
/// handful of Rhai operations, so 50 M operations are minutes away and only
/// the time limit (worker kill, AG-PJ-05) stops it.
const ENDLESS: &str = "\
part(\"Endless\", #{}, |deps| {
    let s = \"0123456789abcdef\";
    for i in 0..14 { s += s; }
    loop { let t = s + s; }
});
";

/// Grows to 1200 · 512 KiB = 600 MiB resident (bounded, so a missed poll
/// cannot eat the machine), then idles like [`ENDLESS`]. With
/// `memory_mb = 300` only the memory limit can end it before `time_s = 30`.
const HOG: &str = "\
part(\"Hog\", #{}, |deps| {
    let s = \"0123456789abcdef\";
    for i in 0..14 { s += s; }
    let a = [];
    for i in 0..1200 { a.push(s + s); }
    loop { let t = s + s; }
});
";

/// Runtime error at line 3: `    let b = box(0, 10, 10);` → `box` starts at
/// column 13 (4 spaces + `let b = ` = 12 characters before it, 1-based).
const BAD: &str = "\
part(\"Bad\", #{}, |deps| {
    let a = box(10, 10, 10);
    let b = box(0, 10, 10);
    b
});
";

impl Project {
    /// The four-part project of acceptance R2: A, B (depends on A), C
    /// (imports lib/form.rhai), D independent, plus values.
    fn abcd(name: &str) -> Self {
        let p = Self::new(name, "[workers]\ncount = 2\n");
        p.write("parts/a.rhai", PART_A)
            .write("parts/b.rhai", PART_B)
            .write("parts/c.rhai", PART_C)
            .write("lib/form.rhai", LIB_FORM)
            .write("parts/d.rhai", PART_D)
            .write("values/dims.toml", VALUES);
        p
    }
}

// ===========================================================================
// Service
// ===========================================================================

impl Service {
    /// As [`Service::start`] with the service limited to `kib` KiB of
    /// address space (`ulimit -v`, inherited by its workers): a script that
    /// allocates without bound makes the service fail instead of exhausting
    /// the machine. `exec` keeps the pid, so `service.json` names the child.
    /// Where the shell cannot set the limit (macOS) the service runs without.
    fn start_capped(p: &Project, kib: u64) -> Self {
        let mut command = Command::new("sh");
        let script = format!("ulimit -v {kib} 2>/dev/null; exec \"$0\" serve \"$1\"");
        support::isolated(&mut command, &p.dir).arg("-c").arg(script).arg(BIN).arg(&p.dir);
        Self::start_with(p, &mut command)
    }

    /// `POST /build` with `wait_s = 0` → the job id (§3.1).
    fn start_job(&self, parts: Option<&[&str]>) -> Value {
        let result = self.post("/build", &json!({"parts": parts, "wait_s": 0})).ok();
        let state = result["state"].as_str().unwrap_or_default();
        assert!(["running", "queued"].contains(&state), "wait_s 0 returns a job: {result}");
        assert!(result["job"].is_u64() || result["job"].is_string(), "job id: {result}");
        result["job"].clone()
    }

    /// Polls `GET /job/<id>` every 50 ms until a final state; the job and
    /// the time it was first seen final.
    fn wait_job(&self, id: &Value, timeout: Duration) -> (Value, Instant) {
        let deadline = Instant::now() + timeout;
        loop {
            let job = self.get(&format!("/job/{}", job_path(id))).ok();
            let state = job["state"].as_str().unwrap_or_default().to_owned();
            if ["done", "failed", "cancelled"].contains(&state.as_str()) {
                return (job, Instant::now());
            }
            assert!(Instant::now() < deadline, "job {id} still {state} after {timeout:?}: {job}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn job_path(id: &Value) -> String {
    id.as_str().map_or_else(|| id.to_string(), str::to_owned)
}

// ===========================================================================
// Result helpers
// ===========================================================================

fn names(list: &Value) -> BTreeSet<String> {
    list.as_array()
        .unwrap_or_else(|| panic!("expected a list of names: {list}"))
        .iter()
        .map(|n| n.as_str().unwrap_or_else(|| panic!("name {n}")).to_owned())
        .collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

/// `(built, cached)` of a build result.
fn built_cached(result: &Value) -> (BTreeSet<String>, BTreeSet<String>) {
    (names(&result["built"]), names(&result["cached"]))
}

/// `{name: part}` of `/status` `result.parts`.
fn status_parts(status: &Value) -> std::collections::BTreeMap<String, Value> {
    status["parts"]
        .as_array()
        .unwrap_or_else(|| panic!("status without parts: {status}"))
        .iter()
        .map(|p| (p["name"].as_str().unwrap_or_default().to_owned(), p.clone()))
        .collect()
}

fn states(status: &Value) -> std::collections::BTreeMap<String, String> {
    status_parts(status)
        .into_iter()
        .map(|(n, p)| (n, p["state"].as_str().unwrap_or_default().to_owned()))
        .collect()
}

fn key_of(status: &Value, part: &str) -> String {
    let parts = status_parts(status);
    let p = parts.get(part).unwrap_or_else(|| panic!("no part {part} in {status}"));
    p["key"].as_str().unwrap_or_else(|| panic!("{part} has no key: {p}")).to_owned()
}

fn is_sha256_hex(key: &str) -> bool {
    key.len() == 64 && key.chars().all(|c| c.is_ascii_hexdigit())
}

/// A built part in a build result: state, volume, bbox, valid, duration (§3.1).
fn assert_built(result: &Value, part: &str, state: &str, volume: f64, bbox: ([f64; 3], [f64; 3])) {
    let p = &result["parts"][part];
    assert_eq!(p["state"], json!(state), "{part}: {p}");
    assert_rel(&p["volume"], volume, VOL, &format!("volume of {part}"));
    assert_vec(&p["bbox"]["min"], bbox.0, 1e-6, &format!("bbox.min of {part}"));
    assert_vec(&p["bbox"]["max"], bbox.1, 1e-6, &format!("bbox.max of {part}"));
    let size = [bbox.1[0] - bbox.0[0], bbox.1[1] - bbox.0[1], bbox.1[2] - bbox.0[2]];
    assert_vec(&p["bbox"]["size"], size, 1e-6, &format!("bbox.size of {part}"));
    assert_eq!(p["valid"], json!(true), "{part}: {p}");
    // The FDM gate: the cached mesh, which STL and 3MF are exported from, is closed.
    assert_eq!(p["watertight"], json!(true), "{part}: {p}");
    assert!(p["duration_s"].as_f64().is_some_and(|d| d >= 0.0), "{part}: {p}");
    assert!(p.get("error").is_none_or(Value::is_null), "{part}: {p}");
}

fn error_kind(result: &Value, part: &str) -> String {
    let p = &result["parts"][part];
    assert_eq!(p["state"], json!("failed"), "{part}: {p}");
    p["error"]["kind"]
        .as_str()
        .unwrap_or_else(|| panic!("{part} without error kind: {p}"))
        .to_owned()
}

const A_BOX: ([f64; 3], [f64; 3]) = ([-10.0, -5.0, 0.0], [10.0, 5.0, 10.0]);
const B_BOX: ([f64; 3], [f64; 3]) = ([20.0, -5.0, 0.0], [40.0, 5.0, 10.0]);
const C_BOX: ([f64; 3], [f64; 3]) = ([-2.0, -2.0, 0.0], [2.0, 2.0, 4.0]);
const D_BOX: ([f64; 3], [f64; 3]) = ([-5.0, -5.0, 0.0], [5.0, 5.0, 5.0]);
const D_VOLUME: f64 = 125.0 * std::f64::consts::PI;

// ===========================================================================
// Mesh and file checks
// ===========================================================================

/// Volume (divergence theorem, Σ v1·(v2×v3)/6) and bbox of a binary STL,
/// parsed here independently of the writer.
fn stl_volume_bbox(bytes: &[u8]) -> (f64, [f64; 3], [f64; 3]) {
    assert!(bytes.len() >= 84, "STL shorter than its header");
    let n = u32::from_le_bytes(bytes[80..84].try_into().expect("4 bytes")) as usize;
    assert_eq!(bytes.len(), 84 + 50 * n, "binary STL size for {n} triangles");
    assert!(n >= 12, "a box has at least 12 triangles, got {n}");
    let f = |o: usize| f64::from(f32::from_le_bytes(bytes[o..o + 4].try_into().expect("4 bytes")));
    let (mut vol, mut lo, mut hi) = (0.0, [f64::MAX; 3], [f64::MIN; 3]);
    for t in 0..n {
        let base = 84 + 50 * t + 12;
        let v: Vec<[f64; 3]> = (0..3)
            .map(|k| [f(base + 12 * k), f(base + 12 * k + 4), f(base + 12 * k + 8)])
            .collect();
        let cross = [
            v[1][1] * v[2][2] - v[1][2] * v[2][1],
            v[1][2] * v[2][0] - v[1][0] * v[2][2],
            v[1][0] * v[2][1] - v[1][1] * v[2][0],
        ];
        vol += (v[0][0] * cross[0] + v[0][1] * cross[1] + v[0][2] * cross[2]) / 6.0;
        for p in &v {
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
    }
    (vol, lo, hi)
}

/// Bounding box of qmesh positions.
fn qmesh_bbox(bytes: &[u8]) -> ([f64; 3], [f64; 3]) {
    let mesh = qmesh::read(bytes).unwrap_or_else(|e| panic!("invalid qmesh: {e:?}"));
    assert!(!mesh.faces.indices.is_empty(), "qmesh without triangles");
    assert!(!mesh.edges.points.is_empty(), "qmesh without edges (§2.1: edges included)");
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for p in &mesh.faces.positions {
        for i in 0..3 {
            lo[i] = lo[i].min(f64::from(p[i]));
            hi[i] = hi[i].max(f64::from(p[i]));
        }
    }
    (lo, hi)
}

/// Linear deflection of the cached/served meshes (§2.1: 0.01 mm).
const DEFLECTION: f64 = 0.01;
/// Axes along which a part's surface is curved; planar axes need no deflection allowance.
const FLAT: [bool; 3] = [false; 3];
/// Cylinder with axis Z: curved in x and y, planar caps in z.
const CYL_Z: [bool; 3] = [true, true, false];

/// Mesh bbox against the exact bbox. Vertices lie on the exact surface, so
/// the mesh bbox lies inside the exact one (up to f32 rounding, `F32_POS`).
/// On planar axes the extremes are vertices, so both sides match to
/// `F32_POS`; on curved axes the extreme may fall between vertices, and the
/// chord there is at most the deflection away from the surface.
fn assert_box(
    got: ([f64; 3], [f64; 3]),
    want: ([f64; 3], [f64; 3]),
    curved: [bool; 3],
    what: &str,
) {
    for (i, is_curved) in curved.into_iter().enumerate() {
        let inward = if is_curved { DEFLECTION + F32_POS } else { F32_POS };
        let (lo, hi) = (got.0[i] - want.0[i], want.1[i] - got.1[i]);
        assert!(
            lo > -F32_POS && lo < inward && hi > -F32_POS && hi < inward,
            "{what}: bbox {got:?}, expected {want:?} (axis {i}, inward tolerance {inward})"
        );
    }
}

// ===========================================================================
// R2 acceptance (agent.md §4)
// ===========================================================================

/// Builds `part` of the running service and checks it is built (worker pool usable).
fn assert_normal_builds(s: &Service) {
    let r = s.build(Some(&["Normal"]));
    let p = &r["parts"]["Normal"];
    assert!(["built", "cached"].contains(&p["state"].as_str().unwrap_or_default()), "{r}");
    // box(10, 20, 30) = 6000 mm³.
    assert_rel(&p["volume"], 6000.0, VOL, "volume of Normal");
}

#[test]
fn ag_pj_05_ag_sv_01_endless_part_is_killed_after_the_time_limit_while_status_answers() {
    // §4 R2: time_s = 3 → killed after 3–5 s; /status < 100 ms on each of 20 polls.
    let p = Project::new("time", "[limits]\ntime_s = 3\n[workers]\ncount = 2\n");
    p.write("parts/endless.rhai", ENDLESS).write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    let t0 = Instant::now();
    let job = s.start_job(Some(&["Endless"]));
    let mut running_polls = 0;
    for i in 0..20 {
        let t = Instant::now();
        let r = s
            .try_request("GET", "/status", None, Duration::from_secs(1))
            .unwrap_or_else(|e| panic!("poll {i}: {e}"));
        let took = t.elapsed();
        assert!(took < Duration::from_millis(100), "poll {i}: /status took {took:?}");
        let status = r.ok();
        let jobs = status["jobs"].as_array().cloned().unwrap_or_default();
        if jobs.iter().any(|j| j["id"] == job && j["state"] == json!("running")) {
            running_polls += 1;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // 20 polls take < 3 s, i.e. they ran while the job was running.
    assert!(running_polls >= 10, "the job was reported running in only {running_polls} polls");
    let (done, at) = s.wait_job(&job, Duration::from_secs(15));
    let took = at - t0;
    assert!(took >= Duration::from_secs(3), "killed before the limit: {took:?}");
    assert!(took <= Duration::from_secs(5), "killed too late: {took:?}");
    assert_eq!(error_kind(&done["result"], "Endless"), "time_limit", "{done}");
    assert_eq!(states(&s.status())["Endless"], "failed");
    assert_normal_builds(&s);
    assert_eq!(s.status()["workers"]["count"], json!(2), "the killed worker was replaced");
}

#[test]
fn ag_pj_05_memory_limit_kills_a_growing_part_within_ten_seconds() {
    // §4 R2 (5): RSS polled every 0.2 s; 600 MiB > memory_mb = 300.
    let p =
        Project::new("memory", "[limits]\ntime_s = 30\nmemory_mb = 300\n[workers]\ncount = 1\n");
    p.write("parts/hog.rhai", HOG).write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    let t0 = Instant::now();
    let job = s.start_job(Some(&["Hog"]));
    let (done, at) = s.wait_job(&job, Duration::from_secs(20));
    assert!(at - t0 <= Duration::from_secs(10), "memory limit took {:?}", at - t0);
    assert_eq!(error_kind(&done["result"], "Hog"), "memory_limit", "{done}");
    // The service survived (it never runs builds itself) and builds again.
    assert_normal_builds(&s);
}

#[test]
fn ag_pj_05_script_error_names_file_line_column_and_the_pool_stays_usable() {
    // §4 R2 (6). An unknown value id is a script error too (AG-PJ-03).
    let p = Project::new("script-error", "[workers]\ncount = 1\n");
    p.write("parts/bad.rhai", BAD)
        .write("parts/unknown.rhai", "part(\"Unknown\", #{}, |deps| box(value(\"nope\"), 1, 1));\n")
        .write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    let r = s.build(None);
    assert_eq!(error_kind(&r, "Bad"), "script");
    let e = &r["parts"]["Bad"]["error"];
    assert_eq!(e["file"], json!("parts/bad.rhai"), "{e}");
    assert_eq!((e["line"].as_u64(), e["column"].as_u64()), (Some(3), Some(13)), "{e}");
    assert_eq!(error_kind(&r, "Unknown"), "script");
    let msg = r["parts"]["Unknown"]["error"]["message"].as_str().unwrap_or_default();
    assert!(msg.contains("nope"), "the error names the unknown value: {msg}");
    // Other parts are unaffected, and after the errors a change still builds.
    assert!(names(&r["built"]).contains("Normal"), "{r}");
    p.write("parts/normal.rhai", &format!("{NORMAL}// changed\n"));
    assert_eq!(built_cached(&s.build(Some(&["Normal"]))).0, set(&["Normal"]));
    let st = s.status();
    assert_eq!(states(&st)["Bad"], "failed");
    let bad = &status_parts(&st)["Bad"];
    assert!(bad["error"].is_object(), "status carries the error: {bad}");
}

#[test]
fn ag_pj_05_crashed_worker_is_reported_as_crash_and_replaced() {
    // §4 R2 (7): a worker killed from outside (SIGKILL, portable) is a crash
    // for the service: it did not kill it for a limit.
    let p = Project::new("crash", "[limits]\ntime_s = 60\n[workers]\ncount = 2\n");
    p.write("parts/endless.rhai", ENDLESS).write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    let job = s.start_job(Some(&["Endless"]));
    let running = wait_until(Duration::from_secs(10), || {
        let st = s.status();
        let jobs = st["jobs"].as_array().cloned().unwrap_or_default();
        jobs.iter().any(|j| j["id"] == job && j["state"] == json!("running"))
            && !s.workers().is_empty()
    });
    assert!(running, "job never ran in a worker");
    std::thread::sleep(Duration::from_millis(500));
    let victims = s.workers();
    for pid in &victims {
        kill(*pid, "KILL");
    }
    let (done, _) = s.wait_job(&job, Duration::from_secs(10));
    assert_eq!(error_kind(&done["result"], "Endless"), "crash", "{done}");
    assert_normal_builds(&s);
    let now = s.workers();
    assert!(!now.is_empty(), "workers were replaced");
    assert!(now.iter().all(|w| !victims.contains(w)), "old {victims:?}, now {now:?}");
    assert_eq!(s.status()["workers"]["count"], json!(2));
}

/// Changes a project file and builds all parts; returns `(built, cached)`.
fn change_and_build(
    s: &Service,
    p: &Project,
    rel: &str,
    text: &str,
) -> (BTreeSet<String>, BTreeSet<String>) {
    p.write(rel, text);
    built_cached(&s.build(None))
}

#[test]
fn ag_pj_04_changes_rebuild_exactly_the_changed_parts_and_dependents() {
    // §4 R2 (2) and (3).
    let p = Project::abcd("incremental");
    let s = Service::start(&p);
    let all = set(&["A", "B", "C", "D"]);
    assert_eq!(built_cached(&s.build(None)), (all.clone(), set(&[])), "first build");
    let t = Instant::now();
    let r = s.build(None);
    let took = t.elapsed();
    assert_eq!(built_cached(&r), (set(&[]), all.clone()), "second build");
    assert!(took < Duration::from_millis(500), "fully cached build took {took:?}");
    assert_built(&r, "B", "cached", 2000.0, B_BOX);
    let keys0 = s.status();

    // A's file: A, and B through its dependency key.
    let a2 = PART_A.replace("10, 10)", "10, 12)");
    assert_eq!(change_and_build(&s, &p, "parts/a.rhai", &a2), (set(&["A", "B"]), set(&["C", "D"])));
    // B = A' moved: 20·10·12 = 2400 mm³.
    let r = s.build(None);
    assert_rel(&r["parts"]["B"]["volume"], 2400.0, VOL, "B after A");
    assert_eq!(key_of(&s.status(), "C"), key_of(&keys0, "C"));
    assert_ne!(key_of(&s.status(), "B"), key_of(&keys0, "B"));

    // The imported module: exactly C (box(4, 4, 5) = 80 mm³).
    let form2 = "fn make() { box(4, 4, 5) }\n";
    assert_eq!(
        change_and_build(&s, &p, "lib/form.rhai", form2),
        (set(&["C"]), set(&["A", "B", "D"]))
    );

    // A value A read: status first shows A and B outdated, then both rebuild.
    p.write("values/dims.toml", &VALUES.replace("value = 20", "value = 21"));
    let st = states(&s.status());
    assert_eq!((st["A"].as_str(), st["B"].as_str()), ("outdated", "outdated"), "{st:?}");
    assert_eq!((st["C"].as_str(), st["D"].as_str()), ("current", "current"), "{st:?}");
    assert_eq!(built_cached(&s.build(None)), (set(&["A", "B"]), set(&["C", "D"])));

    // A value nobody read: nothing.
    let keys1 = s.status();
    let unread = VALUES.replace("value = 20", "value = 21").replace("value = 5", "value = 6");
    p.write("values/dims.toml", &unread);
    assert!(states(&s.status()).values().all(|v| v == "current"), "unread value changes nothing");
    assert_eq!(built_cached(&s.build(None)), (set(&[]), all.clone()));
    for part in ["A", "B", "C", "D"] {
        assert_eq!(key_of(&s.status(), part), key_of(&keys1, part), "key of {part}");
    }

    // Rewriting D with identical bytes (new mtime only) changes nothing: keys hash bytes.
    assert_eq!(change_and_build(&s, &p, "parts/d.rhai", PART_D), (set(&[]), all));
}

#[test]
fn ag_pj_03_value_without_source_is_an_error_naming_the_file() {
    // §4 R2 (4), AG-SV-02 exit code 1.
    let p = Project::new("no-source", "");
    p.write("parts/normal.rhai", NORMAL)
        .write("values/bad.toml", "[wall]\nvalue = 1.2\nstatus = \"measured\"\n");
    let _s = Service::start(&p);
    for args in [&["values"][..], &["build", "--wait", "30"][..]] {
        let out = cli(&p.dir, args, Duration::from_secs(60));
        assert_eq!(out.code, Some(1), "qoob3d {args:?}: {}", out.stdout);
        let env = out.envelope();
        assert!(env["ok"].is_boolean(), "{env}");
        assert!(out.stdout.contains("bad.toml"), "{args:?} must name the file: {}", out.stdout);
        assert!(out.stdout.contains("wall"), "{args:?} must name the id: {}", out.stdout);
    }
}

// ===========================================================================
// AG-PJ-02: declarations, load errors
// ===========================================================================

#[test]
fn ag_pj_02_several_parts_per_file_with_dependencies() {
    // M2 = M1 moved up by 10 + a 2 mm cube on top:
    // M1 = box(10, 10, 10) = 1000, M2 = 1000 + 8 = 1008 mm³ (touching union).
    let p = Project::new("multi", "");
    p.write(
        "parts/multi.rhai",
        "part(\"M1\", #{ material: \"PLA\", color: \"white\" }, |deps| box(10, 10, 10));\n\
         part(\"M2\", #{ depends: [\"M1\"] }, |deps| deps[\"M1\"].move(0, 0, 10) + box(2, 2, 2).move(0, 0, 20));\n",
    );
    let s = Service::start(&p);
    // Discovery runs in a worker (ADR-0055): wait until M1 and M2 are known.
    s.wait_discovery();
    let st = s.status();
    let parts = status_parts(&st);
    assert_eq!(parts.keys().cloned().collect::<BTreeSet<_>>(), set(&["M1", "M2"]));
    for part in parts.values() {
        assert_eq!(part["file"], json!("parts/multi.rhai"), "{part}");
        assert_eq!(part["state"], json!("never_built"), "{part}");
        assert!(part["key"].is_null(), "no key before the first build: {part}");
    }
    let r = s.build(None);
    assert_built(&r, "M1", "built", 1000.0, ([-5.0, -5.0, 0.0], [5.0, 5.0, 10.0]));
    assert_built(&r, "M2", "built", 1008.0, ([-5.0, -5.0, 10.0], [5.0, 5.0, 22.0]));
    let st = s.status();
    for part in ["M1", "M2"] {
        assert_eq!(states(&st)[part], "current");
        assert!(is_sha256_hex(&key_of(&st, part)));
    }
}

/// Builds all parts of a project with a load error; the answer must not be
/// a success and must name `words`.
fn assert_load_error(tag: &str, files: &[(&str, &str)], words: &[&str]) {
    let p = Project::new(tag, "");
    for (rel, text) in files {
        p.write(rel, text);
    }
    let s = Service::start(&p);
    let r = s.post("/build", &json!({"parts": null, "wait_s": WAIT_S}));
    let v = r.envelope();
    let failed = v["result"]["parts"]
        .as_object()
        .is_some_and(|m| m.values().any(|p| p["state"] == json!("failed")));
    assert!(v["ok"] == json!(false) || failed, "{tag}: load error reported as success: {v}");
    for w in words {
        assert!(r.text().contains(w), "{tag}: the error must name {w}: {v}");
    }
}

#[test]
fn ag_pj_02_unknown_dependency_is_a_load_error_naming_the_parts() {
    let b = "part(\"B\", #{ depends: [\"Ghost\"] }, |deps| box(1, 1, 1));\n";
    assert_load_error("unknown-dep", &[("parts/b.rhai", b)], &["B", "Ghost"]);
}

#[test]
fn ag_pj_02_cycle_is_a_load_error_naming_the_parts() {
    let x = "part(\"Alpha\", #{ depends: [\"Gamma\"] }, |deps| box(1, 1, 1));\n\
             part(\"Beta\", #{ depends: [\"Alpha\"] }, |deps| box(1, 1, 1));\n";
    let y = "part(\"Gamma\", #{ depends: [\"Beta\"] }, |deps| box(1, 1, 1));\n";
    assert_load_error(
        "cycle",
        &[("parts/x.rhai", x), ("parts/y.rhai", y)],
        &["Alpha", "Beta", "Gamma"],
    );
}

#[test]
fn ag_pj_02_duplicate_names_are_a_load_error() {
    let lid = "part(\"Lid\", #{}, |deps| box(1, 1, 1));\n";
    assert_load_error("duplicate", &[("parts/a.rhai", lid), ("parts/b.rhai", lid)], &["Lid"]);
}

// ===========================================================================
// Built project: read-only checks on one service
// ===========================================================================

#[test]
fn built_project_status_mesh_cache_and_export() {
    let p = Project::abcd("built");
    let s = Service::start(&p);
    let r = s.build(None);
    assert_built(&r, "A", "built", 2000.0, A_BOX);
    assert_built(&r, "B", "built", 2000.0, B_BOX);
    assert_built(&r, "C", "built", 64.0, C_BOX);
    assert_built(&r, "D", "built", D_VOLUME, D_BOX);
    let st = s.status();
    check_status_shape(&st);
    check_cache_files(&p, &st);
    check_mesh_endpoint(&s, &st);
    check_live_client(&p, &st);
    check_not_found(&s);
    check_export(&s, &p);
}

/// AG-SV-01, §3.1: `{project, parts: [{name, file, state, key}], jobs, workers}`.
fn check_status_shape(st: &Value) {
    assert_eq!(st["project"], json!("built"));
    let parts = status_parts(st);
    let files: Vec<(&str, &str)> = vec![
        ("A", "parts/a.rhai"),
        ("B", "parts/b.rhai"),
        ("C", "parts/c.rhai"),
        ("D", "parts/d.rhai"),
    ];
    assert_eq!(parts.len(), 4, "{st}");
    for (name, file) in files {
        let part = &parts[name];
        assert_eq!(part["file"], json!(file), "{part}");
        assert_eq!(part["state"], json!("current"), "{part}");
        assert!(is_sha256_hex(part["key"].as_str().unwrap_or_default()), "{part}");
    }
    assert!(st["jobs"].is_array(), "{st}");
    for j in st["jobs"].as_array().into_iter().flatten() {
        assert!(j.get("id").is_some() && j["state"].is_string(), "job entry {j}");
    }
    assert_eq!(st["workers"]["count"], json!(2), "[workers] count = 2: {st}");
    assert!(st["workers"]["busy"].as_u64().is_some_and(|b| b <= 2), "{st}");
}

/// §2.1: `.qoob3d/cache/<part>/<key>.{brep,qmsh,json}` with the listed JSON keys.
fn check_cache_files(p: &Project, st: &Value) {
    for (part, volume, bbox, curved) in [
        ("A", 2000.0, A_BOX, FLAT),
        ("B", 2000.0, B_BOX, FLAT),
        ("C", 64.0, C_BOX, FLAT),
        ("D", D_VOLUME, D_BOX, CYL_Z),
    ] {
        let key = key_of(st, part);
        let base = p.path(&format!(".qoob3d/cache/{part}/{key}"));
        let brep = std::fs::read(base.with_extension("brep")).expect("cache .brep");
        assert!(!brep.is_empty(), "{part}.brep is empty");
        let qmsh = std::fs::read(base.with_extension("qmsh")).expect("cache .qmsh");
        assert_box(qmesh_bbox(&qmsh), bbox, curved, &format!("cached mesh of {part}"));
        let text = std::fs::read_to_string(base.with_extension("json")).expect("cache .json");
        let j: Value = serde_json::from_str(&text).expect("cache json");
        assert_rel(&j["volume"], volume, VOL, &format!("cached volume {part}"));
        for k in ["min", "max", "size"] {
            assert!(j["bbox"][k].is_array(), "{part}: bbox.{k} in {j}");
        }
        assert_eq!(j["valid"], json!(true), "{part}: {j}");
        assert_eq!(j["solids"], json!(1), "{part}: one solid: {j}");
        assert_eq!(j["watertight"], json!(true), "{part}: {j}");
        assert!(j["duration_s"].as_f64().is_some_and(|d| d >= 0.0), "{part}: {j}");
        assert!(j["warnings"].is_array(), "{part}: {j}");
        let reads = j["values_read"].to_string();
        assert!(!j["values_read"].is_null(), "{part}: values_read missing: {j}");
        // Only A calls value("a_size"); nobody reads unused_width.
        assert_eq!(reads.contains("a_size"), part == "A", "{part}: values_read {reads}");
        assert!(!reads.contains("unused_width"), "{part}: values_read {reads}");
    }
}

/// WA-PR-02: qmesh body, `application/octet-stream`, `X-Qoob3d-Key` = status key.
fn check_mesh_endpoint(s: &Service, st: &Value) {
    for (part, bbox, curved) in
        [("A", A_BOX, FLAT), ("B", B_BOX, FLAT), ("C", C_BOX, FLAT), ("D", D_BOX, CYL_Z)]
    {
        let r = s.get(&format!("/mesh/{part}"));
        assert_eq!(r.code, 200, "/mesh/{part}: {}", r.text());
        let ct = r.header("content-type").unwrap_or_default();
        assert!(ct.starts_with("application/octet-stream"), "{part}: {ct}");
        assert_eq!(r.header("x-qoob3d-key"), Some(key_of(st, part)), "{part}");
        assert_box(qmesh_bbox(&r.body), bbox, curved, &format!("mesh of {part}"));
    }
    // The cylinder D is tessellated to 0.01 mm: no vertex is outside r = 5.
    let mesh = qmesh::read(&s.get("/mesh/D").body).expect("qmesh of D");
    for p in &mesh.faces.positions {
        let r = f64::from(p[0]).hypot(f64::from(p[1]));
        assert!(r <= 5.0 + F32_POS, "vertex outside the cylinder: r = {r}");
    }
}

/// The W1 client (client.rs) talks to the real service.
fn check_live_client(p: &Project, st: &Value) {
    let dir = client::ProjectDir::open(&p.dir).expect("project dir");
    let client = client::Client::connect(&dir, &[BIN.to_owned()], START).expect("connect");
    let parts = client.status().expect("status via the W1 client");
    assert!(parts.iter().all(|part| part.state == client::PartState::Current), "{parts:?}");
    let mesh = client.mesh("B").expect("mesh via the W1 client");
    assert_eq!(mesh.key, key_of(st, "B"));
}

/// Envelope on every endpoint, also for errors (AG-SV-01).
fn check_not_found(s: &Service) {
    for path in ["/mesh/Nope", "/job/999999999", "/no/such/endpoint"] {
        let r = s.get(path);
        assert_eq!(r.code, 404, "{path}: {}", r.text());
        assert_eq!(r.envelope()["ok"], json!(false), "{path}");
    }
    let r = s.post("/build", &json!({"parts": ["Nope"], "wait_s": 5}));
    let v = r.envelope();
    assert_eq!(v["ok"], json!(false), "unknown part: {v}");
    assert!(r.text().contains("Nope"), "{v}");
}

/// §3.1 `/export`: `out/<part>.<ext>`; STL volume by an own parser, 3MF by `unzip -t`.
fn check_export(s: &Service, p: &Project) {
    s.post("/export", &json!({"parts": ["A", "C"], "format": "stl"})).ok();
    let (vol, lo, hi) = stl_volume_bbox(&std::fs::read(p.path("out/A.stl")).expect("out/A.stl"));
    // f32 vertices of a planar box: rel. error ~1e-7 per coordinate.
    assert_rel_f64(vol, 2000.0, 1e-5, "STL volume of A");
    assert_box((lo, hi), A_BOX, FLAT, "STL bbox of A");
    let (vol, ..) = stl_volume_bbox(&std::fs::read(p.path("out/C.stl")).expect("out/C.stl"));
    assert_rel_f64(vol, 64.0, 1e-5, "STL volume of C");

    s.post("/export", &json!({"parts": ["A"], "format": "3mf"})).ok();
    let path = p.path("out/A.3mf");
    let t = Command::new("unzip").arg("-t").arg(&path).output().expect("unzip installed");
    assert!(t.status.success(), "unzip -t: {}", String::from_utf8_lossy(&t.stdout));
    let model = Command::new("unzip")
        .arg("-p")
        .arg(&path)
        .arg("3D/3dmodel.model")
        .output()
        .expect("unzip -p");
    let model = String::from_utf8_lossy(&model.stdout);
    assert_eq!(model.matches("<object ").count(), 1, "one object per part:\n{model}");

    s.post("/export", &json!({"parts": ["A"], "format": "step"})).ok();
    let step = p.read("out/A.step");
    assert!(step.starts_with("ISO-10303-21;"), "STEP header: {}", &step[..step.len().min(80)]);

    let r = s.post("/export", &json!({"parts": ["A"], "format": "obj"}));
    assert_eq!(r.envelope()["ok"], json!(false), "unknown format is an error");
}

// ===========================================================================
// AG-SV-01: jobs
// ===========================================================================

#[test]
fn ag_sv_01_job_lifecycle_with_progress() {
    let p = Project::abcd("job");
    let s = Service::start(&p);
    let job = s.start_job(None);
    let mut last_done = 0;
    let deadline = Instant::now() + Duration::from_secs(60);
    let final_job = loop {
        let j = s.get(&format!("/job/{}", job_path(&job))).ok();
        assert_eq!(j["id"], job, "{j}");
        let state = j["state"].as_str().unwrap_or_default().to_owned();
        assert!(["queued", "running", "done"].contains(&state.as_str()), "{j}");
        let (done, total) = (j["progress"]["done"].as_u64(), j["progress"]["total"].as_u64());
        assert_eq!(total, Some(4), "four parts to build: {j}");
        let done = done.unwrap_or_else(|| panic!("progress.done: {j}"));
        assert!(done >= last_done && done <= 4, "progress {last_done} → {done}");
        last_done = done;
        if state == "done" {
            break j;
        }
        assert!(Instant::now() < deadline, "job not done: {j}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(final_job["progress"]["done"], json!(4));
    let result = &final_job["result"];
    assert_eq!(built_cached(result).0, set(&["A", "B", "C", "D"]), "{final_job}");
    let st = s.status();
    let jobs = st["jobs"].as_array().cloned().unwrap_or_default();
    assert!(jobs.iter().any(|j| j["id"] == job && j["state"] == json!("done")), "{st}");
}

#[test]
fn ag_sv_01_cancel_stops_a_running_job() {
    let p = Project::new("cancel", "[limits]\ntime_s = 60\n[workers]\ncount = 1\n");
    p.write("parts/endless.rhai", ENDLESS).write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    let job = s.start_job(Some(&["Endless"]));
    std::thread::sleep(Duration::from_millis(500));
    s.post(&format!("/job/{}/cancel", job_path(&job)), &json!({})).ok();
    let (j, _) = s.wait_job(&job, Duration::from_secs(5));
    assert_eq!(j["state"], json!("cancelled"), "{j}");
    // With one worker, Normal only builds if the endless script was stopped.
    assert_normal_builds(&s);
    assert_eq!(s.status()["workers"]["busy"], json!(0));
    assert_ne!(states(&s.status())["Endless"], "current");
}

// ===========================================================================
// AG-SV-01: service lifecycle
// ===========================================================================

#[test]
fn ag_sv_01_shutdown_removes_service_json_and_stops_all_workers() {
    let p = Project::new("shutdown", "[workers]\ncount = 2\n");
    p.write("parts/normal.rhai", NORMAL);
    let mut s = Service::start(&p);
    assert_normal_builds(&s);
    let workers = s.workers();
    assert!(!workers.is_empty(), "workers stay warm after a build (§2.1)");
    let r = s
        .try_request("POST", "/shutdown", Some(&json!({})), Duration::from_secs(5))
        .expect("/shutdown");
    r.ok();
    let child = s.child.as_mut().expect("own child");
    let exited =
        wait_until(Duration::from_secs(10), || child.try_wait().is_ok_and(|x| x.is_some()));
    assert!(exited, "serve did not exit after /shutdown");
    let status = child.wait().expect("exit status");
    assert!(status.success(), "serve exit status {status}");
    assert!(!p.path(".qoob3d/service.json").exists(), "service.json removed on exit");
    let gone = wait_until(Duration::from_secs(5), || workers.iter().all(|w| !alive(*w)));
    assert!(gone, "worker processes left behind: {workers:?}");
}

#[test]
fn ag_sv_01_one_service_per_folder() {
    let p = Project::new("single", "");
    p.write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    let before = service_json(&p.dir);
    let mut second = Command::new(BIN)
        .arg("serve")
        .arg(&p.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn second serve");
    let exited =
        wait_until(Duration::from_secs(10), || second.try_wait().is_ok_and(|x| x.is_some()));
    if !exited {
        second.kill().ok();
        second.wait().ok();
    }
    assert!(exited, "a second service for the same folder must not stay running");
    assert_eq!(service_json(&p.dir), before, "service.json still names the first service");
    s.status();
}

#[test]
fn ag_sv_01_stale_service_json_does_not_block_a_new_service() {
    let p = Project::new("stale", "");
    p.write("parts/normal.rhai", NORMAL);
    // A pid that has exited and a port nobody listens on.
    let mut dead = Command::new("true").spawn().expect("spawn true");
    let dead_pid = dead.id();
    dead.wait().expect("wait true");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("port")
        .port();
    p.write(".qoob3d/service.json", &format!("{{\"port\": {port}, \"pid\": {dead_pid}}}"));
    let s = Service::start(&p);
    assert_ne!(s.port, port);
    assert_normal_builds(&s);
}

// ===========================================================================
// AG-PJ-05 / §2.1: worker protocol
// ===========================================================================

fn send(stdin: &mut ChildStdin, request: &Value) {
    writeln!(stdin, "{request}").expect("write request");
    stdin.flush().expect("flush request");
}

#[test]
fn ag_pj_05_worker_answers_one_json_line_per_job_and_stays_warm() {
    let p = Project::abcd("worker");
    let mut w = Command::new(BIN)
        .arg("worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn qoob3d worker");
    let mut stdin = w.stdin.take().expect("stdin");
    let (tx, lines) = mpsc::channel();
    let out = BufReader::new(w.stdout.take().expect("stdout"));
    std::thread::spawn(move || {
        for line in out.lines().map_while(Result::ok) {
            tx.send(line).ok();
        }
    });
    let dir = p.dir.display().to_string();
    for (job, part) in [(1, "D"), (2, "A")] {
        send(&mut stdin, &json!({"job": job, "dir": dir, "part": part, "deps": {}}));
        let line = lines.recv_timeout(Duration::from_secs(60)).unwrap_or_else(|e| {
            w.kill().ok();
            panic!("no answer to job {job}: {e}")
        });
        let v: Value =
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"));
        assert_eq!(v["job"], json!(job), "the answer names its job: {v}");
        assert!(w.try_wait().is_ok_and(|s| s.is_none()), "worker stays warm after job {job}");
    }
    drop(stdin);
    let exited = wait_until(Duration::from_secs(5), || w.try_wait().is_ok_and(|s| s.is_some()));
    if !exited {
        w.kill().ok();
    }
    w.wait().ok();
    assert!(exited, "the worker ends when its stdin closes");
    assert!(lines.recv_timeout(Duration::from_millis(200)).is_err(), "exactly one line per job");
}

// ===========================================================================
// AG-SV-02: CLI
// ===========================================================================

#[test]
fn ag_sv_02_cli_starts_the_service_on_demand_and_prints_envelopes() {
    let p = Project::abcd("cli");
    assert!(service_json(&p.dir).is_none());
    let t = Duration::from_secs(90);
    let out = cli(&p.dir, &["status"], t);
    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    assert_eq!(out.envelope()["ok"], json!(true));
    let s = Service::attach(&p);
    let first = service_json(&p.dir);

    let all = set(&["A", "B", "C", "D"]);
    let out = cli(&p.dir, &["build", "--wait", "60"], t);
    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    assert_eq!(built_cached(&out.envelope()["result"]), (all.clone(), set(&[])));
    let out = cli(&p.dir, &["build", "--wait", "60"], t);
    assert_eq!(built_cached(&out.envelope()["result"]), (set(&[]), all));
    let out = cli(&p.dir, &["build", "D", "--wait", "60"], t);
    assert_eq!(out.code, Some(0), "{}", out.stdout);
    assert!(out.envelope()["result"]["parts"]["D"].is_object());

    let out = cli(&p.dir, &["export", "A", "--format", "stl"], t);
    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    out.envelope();
    let (vol, ..) = stl_volume_bbox(&std::fs::read(p.path("out/A.stl")).expect("out/A.stl"));
    assert_rel_f64(vol, 2000.0, 1e-5, "CLI STL volume of A");

    let out = cli(&p.dir, &["values"], t);
    assert_eq!(out.code, Some(0), "{}", out.stdout);
    assert_eq!(out.envelope()["ok"], json!(true));
    assert!(out.stdout.contains("a_size") && out.stdout.contains("unused_width"), "{}", out.stdout);

    assert_eq!(service_json(&p.dir), first, "every CLI call used the same service");
    p.write("parts/bad.rhai", BAD);
    let out = cli(&p.dir, &["build", "--wait", "60"], t);
    assert_eq!(out.code, Some(1), "a failed part gives exit 1: {}", out.stdout);
    assert_eq!(out.envelope()["result"]["parts"]["Bad"]["state"], json!("failed"));
    drop(s);
}

// ===========================================================================
// R5 hardening (agent.md §6.1): AG-HD-01, 02, 03, 06, 10
// ===========================================================================

/// The kind of the load error in a `/status` answer, whichever way the
/// envelope carries it (`result.error` as in §3.1 or the envelope's `error`).
fn load_error_kind(v: &Value) -> Option<&str> {
    v["result"]["error"]["kind"].as_str().or_else(|| v["error"]["kind"].as_str())
}

#[test]
fn ag_hd_01_a_time_limit_out_of_range_never_hangs_the_job_queue() {
    // AG-HD-01: `time_s = inf` and `1e20` are config errors naming the field,
    // and "no config value can panic the service or a job thread". Before
    // R5 both values loaded and the job thread died converting them to a
    // duration; the queue then never answered again.
    //
    // A panic inside a job thread ("fails that job with kind `crash` and
    // returns the worker to the pool") cannot be provoked from outside once
    // the config is validated; that half of the requirement needs a unit
    // test next to the job runner (see the report of the test author).
    let p = Project::new("hd-01", "[limits]\ntime_s = inf\n[workers]\ncount = 1\n");
    p.write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    for value in ["inf", "1e20"] {
        p.config(&format!("[limits]\ntime_s = {value}\n[workers]\ncount = 1\n"));
        // The build must be refused or fail, at once: `wait_s` = 10 bounds
        // the answer, so a hanging job shows as a running job, not as a
        // hanging test.
        let build = json!({"parts": null, "wait_s": 10});
        let r = s
            .try_request("POST", "/build", Some(&build), Duration::from_secs(30))
            .unwrap_or_else(|e| panic!("time_s = {value}: /build did not answer: {e}"));
        let v = r.envelope();
        assert_ne!(v["result"]["state"], json!("running"), "time_s = {value}: the job hangs: {v}");
        let failed = v["result"]["parts"]
            .as_object()
            .is_some_and(|m| m.values().any(|part| part["state"] == json!("failed")));
        assert!(v["ok"] == json!(false) || failed, "time_s = {value} was accepted: {v}");
        assert!(r.text().contains("time_s"), "time_s = {value}: the error names the field: {v}");
        // The service answers and reports the config error.
        let st = s.get("/status");
        assert_eq!(st.code, 200);
        assert!(
            st.text().contains("time_s"),
            "time_s = {value}: /status names the field: {}",
            st.text()
        );
    }
    // With a valid file the same service builds: nothing is stuck.
    p.config("[limits]\ntime_s = 60\n[workers]\ncount = 1\n");
    assert_normal_builds(&s);
    assert_eq!(s.status()["workers"]["busy"], json!(0));
}

/// Address-space cap for services that are fed a memory bomb: 4 000 000 KiB
/// (about 3.8 GiB). With the limit of AG-HD-02 missing, the bomb fails the
/// service at the cap instead of exhausting the machine.
const BOMB_CAP_KIB: u64 = 4_000_000;

/// AG-HD-02: 16 B doubled 40 times = 16 TiB at the top level of a file.
const STRING_BOMB: &str = "\
let s = \"0123456789abcdef\";
for i in 0..40 { s += s; }
";
/// One element doubled 40 times = 2^40 elements.
const ARRAY_BOMB: &str = "\
let a = [0];
for i in 0..40 { a += a; }
";

/// Starts a (capped) service on a project whose file `rel` is `source` and
/// expects it alive, with `/status` reporting the load error of that file.
fn assert_bomb_is_a_load_error(tag: &str, rel: &str, source: &str) {
    let p = Project::new(tag, "[workers]\ncount = 1\n");
    p.write("parts/normal.rhai", NORMAL).write(rel, source);
    // `start_capped` already needs an answer to `/status`.
    let s = Service::start_capped(&p, BOMB_CAP_KIB);
    // Discovery runs in a worker (ADR-0055): the first answers may come
    // before it has finished. Every poll stays within the 100 ms budget;
    // the load error naming the file follows within 10 s.
    wait_for_load_error(&s, rel, &["load"], Duration::from_secs(10));
    // From then on every answer carries it.
    for round in 0..3 {
        let t = Instant::now();
        let r = s
            .try_request("GET", "/status", None, Duration::from_secs(10))
            .unwrap_or_else(|e| panic!("{rel}, round {round}: /status: {e}\n{}", s.log()));
        // Crossing a size limit costs a handful of operations.
        assert!(t.elapsed() < Duration::from_secs(5), "{rel}: /status took {:?}", t.elapsed());
        assert_eq!(r.code, 200, "{rel}: {}", r.text());
        let v = r.envelope();
        assert!(r.text().contains(rel), "{rel}: /status names the file: {v}");
        assert_eq!(load_error_kind(&v), Some("load"), "{rel}: a load error: {v}");
    }
    assert!(alive(s.pid), "{rel}: the service died");
    // Without the bomb the same service builds the project.
    std::fs::remove_file(p.path(rel)).expect("remove the bomb");
    assert_normal_builds(&s);
}

#[test]
fn ag_hd_02_a_string_bomb_at_the_top_level_of_a_part_file_is_a_load_error() {
    // "A part file whose top level doubles a string 40 times leaves the
    // service alive and `/status` answering with the load error naming the
    // file." The part declared after the loop is never reached.
    let source = format!("{STRING_BOMB}part(\"Bomb\", #{{}}, |deps| box(1, 1, 1));\n");
    assert_bomb_is_a_load_error("hd-02-string", "parts/bomb.rhai", &source);
}

#[test]
fn ag_hd_02_an_array_bomb_at_the_top_level_of_a_part_file_is_a_load_error() {
    // "array 10000 elements": the same bomb with an array, also when the
    // loop is the last statement of the file and nothing reads the array.
    assert_bomb_is_a_load_error("hd-02-array", "parts/bomb.rhai", ARRAY_BOMB);
}

#[test]
fn ag_hd_02_a_string_bomb_in_a_check_file_is_a_load_error() {
    // "Declaration discovery in the service (`PartMode::Declare` and check
    // discovery)": check files are evaluated by the service as well.
    let source = format!("{STRING_BOMB}check(\"late\", || {{ expect(true, \"never\"); }});\n");
    assert_bomb_is_a_load_error("hd-02-check", "checks/bomb.rhai", &source);
}

/// The errors anywhere in a `/status` answer: every JSON object with a
/// string `kind` and a `message`, as `(kind, text of the object)`. ADR-0055
/// reports load errors per file; where in the answer is not specified.
fn status_errors(v: &Value, out: &mut Vec<(String, String)>) {
    match v {
        Value::Object(map) => {
            if let (Some(kind), true) =
                (map.get("kind").and_then(Value::as_str), map.contains_key("message"))
            {
                out.push((kind.to_owned(), v.to_string()));
            }
            for child in map.values() {
                status_errors(child, out);
            }
        }
        Value::Array(list) => {
            for child in list {
                status_errors(child, out);
            }
        }
        _ => {}
    }
}

/// Polls `/status` every 50 ms until it reports an error of one of `kinds`
/// that names the file `rel`, for at most `within`. Every poll must be
/// answered within 100 ms (AG-SV-01; ADR-0055: "`/status` must not wait for
/// discovery longer than its 100 ms budget"). Returns the kind found.
fn wait_for_load_error(s: &Service, rel: &str, kinds: &[&str], within: Duration) -> String {
    load_error_within(s, rel, kinds, within, Duration::from_millis(100))
}

/// As [`wait_for_load_error`] with `budget` per `/status` answer, for tests
/// whose subject is not the latency of `/status`.
fn load_error_within(
    s: &Service,
    rel: &str,
    kinds: &[&str],
    within: Duration,
    budget: Duration,
) -> String {
    let deadline = Instant::now() + within;
    let mut polls = 0;
    loop {
        let t = Instant::now();
        let r = s
            .try_request("GET", "/status", None, Duration::from_secs(5))
            .unwrap_or_else(|e| panic!("{rel}, poll {polls}: /status: {e}\n{}", s.log()));
        let took = t.elapsed();
        assert!(took < budget, "{rel}, poll {polls}: /status took {took:?}");
        assert_eq!(r.code, 200, "{rel}, poll {polls}: {}", r.text());
        let v = r.envelope();
        let mut errors = Vec::new();
        status_errors(&v, &mut errors);
        let found =
            errors.iter().find(|(kind, text)| kinds.contains(&kind.as_str()) && text.contains(rel));
        if let Some((kind, _)) = found {
            return kind.clone();
        }
        assert!(
            Instant::now() < deadline,
            "{rel}: no load error ({kinds:?}) after {within:?} and {polls} polls: {v}\n{}",
            s.log()
        );
        polls += 1;
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn ag_hd_02_discovery_stops_after_a_million_operations() {
    // "`max_operations` 1000000" for discovery: 2 000 000 loop iterations
    // (at least one operation each) at the top level never reach the part
    // declaration; a worker run (50 000 000, AG-SC-02) would.
    //
    // ADR-0055: discovery runs in a worker, so the service is up at once
    // (`Service::start` needs an answer to `/status` within a second) and
    // the load error follows; with linear measuring cost a million
    // operations take about a second in a debug build, 10 s is generous.
    let p = Project::new("hd-02-ops", "[workers]\ncount = 1\n");
    p.write("parts/normal.rhai", NORMAL).write(
        "parts/slow.rhai",
        "let n = 0;\nfor i in 0..2000000 { n += 1; }\npart(\"Late\", #{}, |deps| box(1, 1, 1));\n",
    );
    let s = Service::start(&p);
    wait_for_load_error(&s, "parts/slow.rhai", &["load", "limit"], Duration::from_secs(10));
    let r = s.get("/status");
    assert!(
        !r.text().contains("\"Late\""),
        "the part after the loop is not declared: {}",
        r.text()
    );
    assert!(alive(s.pid));
}

/// HTTP status of a hand-written request: `host` as `Host` header (none if
/// `None`), `headers` verbatim. POST carries the body `{}`.
fn status_code(
    port: u16,
    method: &str,
    path: &str,
    host: Option<&str>,
    headers: &[(&str, &str)],
) -> u16 {
    let mut request = format!("{method} {path} HTTP/1.1\r\n");
    if let Some(host) = host {
        request.push_str(&format!("Host: {host}\r\n"));
    }
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    let body = if method == "POST" { "{}" } else { "" };
    request.push_str(&format!(
        "Connection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    ));
    exchange(port, &request, Duration::from_secs(10))
        .unwrap_or_else(|e| panic!("{method} {path} (Host {host:?}, {headers:?}): {e}"))
        .code
}

#[test]
fn ag_hd_03_requests_need_the_token_and_a_local_host_and_no_origin() {
    // AG-HD-03 (ADR-0055): "The service writes a random token (32 hex
    // characters) into `service.json` and requires it in the header
    // `X-Qoob3d-Token` on every request; requests carrying an `Origin`
    // header, or whose `Host` is not `127.0.0.1:<port>` or
    // `localhost:<port>`, are refused with 403 before routing."
    let p = Project::abcd("hd-03");
    let s = Service::start(&p);
    let token = service_token(&p.dir).expect("service.json has a token");
    assert_eq!(token.len(), 32, "32 hex characters: {token:?}");
    assert!(token.chars().all(|c| c.is_ascii_hexdigit()), "32 hex characters: {token:?}");
    // The file still carries port and pid (project-app.md §1).
    assert_eq!(service_json(&p.dir), Some((s.port, s.pid)));

    let port = s.port;
    let local = format!("127.0.0.1:{port}");
    let name = format!("localhost:{port}");
    let good = [("X-Qoob3d-Token", token.as_str())];
    // The premise: with token and local host the service answers.
    assert_eq!(status_code(port, "GET", "/status", Some(&local), &good), 200);
    assert_eq!(status_code(port, "GET", "/status", Some(&name), &good), 200, "Host localhost");
    // Header names are case-insensitive (RFC 9110 §5.1).
    let lower = [("x-qoob3d-token", token.as_str())];
    assert_eq!(status_code(port, "GET", "/status", Some(&local), &lower), 200);

    // No token, an empty one, a wrong one (one character changed, a prefix,
    // 32 zeros): 403 on every endpoint, also on unknown ones ("before
    // routing": not 404, not 400).
    let flipped = if token.starts_with('0') { "1" } else { "0" };
    let wrong = format!("{flipped}{}", &token[1..]);
    let zeros = "0".repeat(32);
    let bad_tokens: [Option<&str>; 5] =
        [None, Some(""), Some(wrong.as_str()), Some(&token[..31]), Some(zeros.as_str())];
    let endpoints = [
        ("GET", "/status"),
        ("GET", "/mesh/A"),
        ("GET", "/tasks"),
        ("GET", "/no/such/endpoint"),
        ("POST", "/build"),
        ("POST", "/run"),
        ("POST", "/task"),
        ("POST", "/save"),
        ("POST", "/shutdown"),
    ];
    for bad in bad_tokens {
        let headers: Vec<(&str, &str)> = bad.iter().map(|t| ("X-Qoob3d-Token", *t)).collect();
        for (method, path) in endpoints {
            let code = status_code(port, method, path, Some(&local), &headers);
            assert_eq!(code, 403, "{method} {path} with token {bad:?}");
        }
    }
    // The token in the query or in another header is no token.
    let query = format!("/status?token={token}");
    assert_eq!(status_code(port, "GET", &query, Some(&local), &[]), 403);
    let other = [("Authorization", token.as_str())];
    assert_eq!(status_code(port, "GET", "/status", Some(&local), &other), 403);

    // An `Origin` header marks a request from a web page: refused although
    // the token is right, whatever the origin says.
    for origin in ["http://evil.example", "null", local.as_str(), "http://localhost:3000", ""] {
        let headers = [("X-Qoob3d-Token", token.as_str()), ("Origin", origin)];
        for (method, path) in [("GET", "/status"), ("POST", "/build"), ("POST", "/shutdown")] {
            let code = status_code(port, method, path, Some(&local), &headers);
            assert_eq!(code, 403, "{method} {path} with Origin {origin:?}");
        }
    }

    // A foreign `Host` (DNS rebinding): refused although the token is right.
    let other_port = format!("127.0.0.1:{}", if port == 65535 { 65534 } else { port + 1 });
    let rebound = format!("evil.example:{port}");
    let suffix = format!("127.0.0.1:{port}.evil.example");
    let hosts = [
        "evil.example",
        rebound.as_str(),
        other_port.as_str(),
        "127.0.0.1",
        "localhost",
        suffix.as_str(),
    ];
    for host in hosts {
        let code = status_code(port, "GET", "/status", Some(host), &good);
        assert_eq!(code, 403, "Host {host:?}");
    }
    // No `Host` at all is not a local host either.
    assert_eq!(status_code(port, "GET", "/status", None, &good), 403, "no Host header");

    // None of the refused requests reached a route: nothing was built, no
    // task was created, and the refused /shutdown did not stop the service.
    // Discovery runs in a worker (ADR-0055): wait for it, so `states` lists
    // A..D and the check below is not vacuously true on an empty list.
    s.wait_discovery();
    let st = s.status();
    assert_eq!(states(&st).len(), 4, "A, B, C and D are listed: {st}");
    assert!(states(&st).values().all(|v| v == "never_built"), "a refused /build ran: {st}");
    assert_eq!(st["jobs"].as_array().map(Vec::len), Some(0), "a refused request made a job: {st}");
    assert!(!p.path("tasks").exists(), "a refused POST /task created a task");
    assert!(alive(s.pid));
}

#[test]
fn ag_hd_03_the_token_is_random_per_start() {
    // "a random token": two services never share one, and a restart of the
    // same project gets a new one (ADR-0055: "generates a random token per
    // start"). 32 hex characters are 128 bits; equal tokens by chance are
    // impossible in practice.
    let (p1, p2) = (Project::new("hd-03-a", ""), Project::new("hd-03-b", ""));
    let first = Service::start(&p1);
    let second = Service::start(&p2);
    let t1 = service_token(&p1.dir).expect("token of the first service");
    let t2 = service_token(&p2.dir).expect("token of the second service");
    assert_ne!(t1, t2, "two services share a token");
    // A token opens only its own service.
    let host = format!("127.0.0.1:{}", second.port);
    let foreign = [("X-Qoob3d-Token", t1.as_str())];
    assert_eq!(status_code(second.port, "GET", "/status", Some(&host), &foreign), 403);

    // Drop shuts the first service down and waits for it.
    drop(first);
    assert!(service_json(&p1.dir).is_none(), "the first service stopped");
    let again = Service::start(&p1);
    let t3 = service_token(&p1.dir).expect("token after the restart");
    assert_ne!(t3, t1, "the restarted service reuses its token");
    again.status();
}

#[test]
fn ag_hd_03_cli_and_app_client_send_the_token() {
    // "The app client, CLI and MCP send the token." (MCP: every test of
    // tests/mcp.rs runs against a service that requires it.)
    let p = Project::abcd("hd-03-clients");
    let s = Service::start(&p);
    assert!(service_token(&p.dir).is_some(), "the service requires a token");
    let before = service_json(&p.dir);

    let out = cli(&p.dir, &["build", "--wait", "60"], Duration::from_secs(90));
    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    assert_eq!(built_cached(&out.envelope()["result"]).0, set(&["A", "B", "C", "D"]));
    let out = cli(&p.dir, &["status"], Duration::from_secs(90));
    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    assert_eq!(out.envelope()["ok"], json!(true));
    // A client that is refused must not "repair" the situation by starting
    // a second service.
    assert_eq!(service_json(&p.dir), before, "the CLI used the running service");

    check_live_client(&p, &s.status());
    assert_eq!(service_json(&p.dir), before, "the app client used the running service");
}

/// V imports its module through a variable: line 3 is
/// `    import m as form;`, `import` at column 5, its path `m` at column 12.
const PART_VAR_IMPORT: &str = "\
part(\"V\", #{}, |deps| {
    let m = \"lib/form\";
    import m as form;
    form::make()
});
";

#[test]
fn ag_hd_06_import_through_a_variable_is_a_script_error_never_a_stale_part() {
    // AG-HD-06: "`import` with a non-literal path is refused with a script
    // error at its position." The scan for the cache key reads literal
    // paths only; before R5 such a part built, its key ignored the module,
    // and after a change of the module `/status` still said `current` and
    // `/build` served the old geometry from the cache.
    let p = Project::new("hd-06", "[workers]\ncount = 1\n");
    p.write("parts/v.rhai", PART_VAR_IMPORT)
        .write("lib/form.rhai", LIB_FORM)
        .write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    s.build(None);
    // form::make() becomes box(4, 4, 5) = 80 mm³ instead of 64 mm³.
    p.write("lib/form.rhai", "fn make() { box(4, 4, 5) }\n");
    let st = s.status();
    let r = s.build(None);
    let v = &r["parts"]["V"];
    if let Some(volume) = v["volume"].as_f64() {
        assert_rel_f64(volume, 80.0, VOL, "V is served with stale geometry (the old module)");
    }
    if states(&st)["V"] == "current" {
        let measured = s.post("/measure", &json!({"a": "V"})).envelope();
        let volume = measured["result"]["volume"].as_f64().unwrap_or(f64::NAN);
        assert_rel_f64(volume, 80.0, VOL, "V is `current` with stale geometry (the old module)");
    }

    // The requirement itself: a script error at the import.
    assert_eq!(error_kind(&r, "V"), "script", "{r}");
    let e = &v["error"];
    assert_eq!(e["file"], json!("parts/v.rhai"), "{e}");
    assert_eq!(e["line"].as_u64(), Some(3), "{e}");
    // Column of the statement or of its path expression (7 further).
    assert!([Some(5), Some(12)].contains(&e["column"].as_u64()), "{e}");
    assert_eq!(states(&s.status())["V"], "failed");
    // Other parts are unaffected.
    assert_normal_builds(&s);
}

#[test]
fn ag_hd_06_import_through_a_variable_at_the_top_level_is_a_load_error_with_position() {
    // The same at the top level of a part file, which discovery evaluates:
    // the error names the file and the line of the import (line 2).
    let p = Project::new("hd-06-top", "[workers]\ncount = 1\n");
    p.write(
        "parts/top.rhai",
        "let m = \"lib/form\";\nimport m as form;\npart(\"T\", #{}, |deps| form::make());\n",
    )
    .write("lib/form.rhai", LIB_FORM);
    let s = Service::start(&p);
    // Discovery runs in a worker (ADR-0055): poll until its answer is in.
    wait_for_load_error(&s, "parts/top.rhai", &["load"], Duration::from_secs(10));
    let r = s.get("/status");
    let v = r.envelope();
    assert!(r.text().contains("parts/top.rhai"), "/status names the file: {v}");
    assert!(r.text().contains("line 2") || r.text().contains("\"line\":2"), "and the line: {v}");
    let parts = v["result"]["parts"].as_array().cloned().unwrap_or_default();
    assert!(!parts.iter().any(|part| part["state"] == json!("current")), "{v}");
    let r = s.post("/build", &json!({"parts": null, "wait_s": WAIT_S}));
    let v = r.envelope();
    let built = v["result"]["built"].as_array().is_some_and(|b| !b.is_empty());
    assert!(!built, "a part with a non-literal import was built: {v}");
}

#[test]
fn ag_hd_06_changing_a_module_resolved_inside_a_module_rebuilds_the_part() {
    // "Changing any resolved module rebuilds the part": P imports lib/shape,
    // whose function imports lib/dims when it runs. P = box(W, 4, 4) with
    // W = 4 → 64 mm³; W = 6 → 96 mm³.
    let p = Project::new("hd-06-nested", "[workers]\ncount = 1\n");
    p.write(
        "parts/p.rhai",
        "import \"lib/shape\" as shape;\npart(\"P\", #{}, |deps| shape::make());\n",
    )
    .write(
        "lib/shape.rhai",
        "fn make() {\n    import \"lib/dims\" as dims;\n    box(dims::W, 4, 4)\n}\n",
    )
    .write("lib/dims.rhai", "export const W = 4;\n")
    .write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    let r = s.build(None);
    assert_built(&r, "P", "built", 64.0, ([-2.0, -2.0, 0.0], [2.0, 2.0, 4.0]));
    assert_eq!(built_cached(&s.build(None)), (set(&[]), set(&["Normal", "P"])));
    let key = key_of(&s.status(), "P");

    p.write("lib/dims.rhai", "export const W = 6;\n");
    assert_eq!(states(&s.status())["P"], "outdated", "the module P resolved changed");
    let r = s.build(None);
    assert_eq!(built_cached(&r), (set(&["P"]), set(&["Normal"])));
    assert_built(&r, "P", "built", 96.0, ([-3.0, -2.0, 0.0], [3.0, 2.0, 4.0]));
    assert_ne!(key_of(&s.status(), "P"), key);
}

#[test]
fn ag_hd_10_status_lists_at_most_the_20_newest_jobs_with_their_kind() {
    // AG-HD-10: "`/status` lists at most the 20 newest jobs, each with
    // `kind` (`build`, `check`, `run`)". 25 builds, then one check run and
    // one throwaway script: 27 jobs at least.
    let p = Project::new("hd-10", "[workers]\ncount = 1\n");
    p.write("parts/normal.rhai", NORMAL).write(
        "checks/normal.rhai",
        "check(\"normal_volume\", || {\n    \
         expect_near(part(\"Normal\").volume(), 6000, 0.001, \"volume\");\n});\n",
    );
    let s = Service::start(&p);
    for _ in 0..25 {
        s.build(Some(&["Normal"]));
    }
    let jobs = s.status()["jobs"].as_array().cloned().expect("jobs");
    assert_eq!(jobs.len(), 20, "25 builds were made, the 20 newest are listed");
    assert!(jobs.iter().all(|j| j["kind"] == json!("build")), "{jobs:?}");

    let checked = s.post("/check", &json!({"names": null, "wait_s": WAIT_S})).ok();
    assert_eq!(checked["passed"].as_u64(), Some(1), "{checked}");
    s.post("/run", &json!({"source": "print(1);", "wait_s": WAIT_S})).ok();
    let st = s.status();
    let jobs = st["jobs"].as_array().cloned().expect("jobs");
    assert_eq!(jobs.len(), 20, "{st}");
    let mut kinds = std::collections::BTreeMap::new();
    for j in &jobs {
        assert!(j.get("id").is_some() && j["state"].is_string(), "job entry {j}");
        let kind = j["kind"].as_str().unwrap_or_else(|| panic!("job without kind: {j}"));
        assert!(["build", "check", "run"].contains(&kind), "kind of {j}");
        *kinds.entry(kind.to_owned()).or_insert(0) += 1;
    }
    // The newest jobs are the check and the script; they pushed old builds out.
    assert_eq!(kinds.get("run"), Some(&1), "the newest job is listed: {st}");
    assert!(kinds.get("check").is_some_and(|n| *n >= 1), "the check job is listed: {st}");
    assert!(kinds.get("build").is_some_and(|n| *n <= 18), "old builds were dropped: {st}");
    let ids: BTreeSet<String> = jobs.iter().map(|j| j["id"].to_string()).collect();
    assert_eq!(ids.len(), jobs.len(), "no job twice: {st}");
}

// ===========================================================================
// ADR-0055: declaration discovery runs in a worker
// ===========================================================================

/// A top level that never ends. Rhai counts operations, so discovery stops
/// it at 1 000 000 (AG-HD-02) unless the time limit comes first.
const ENDLESS_TOP_LEVEL: &str = "loop {}\n";

/// A project with one normal part whose service runs; the file `rel` with
/// `source` is written afterwards, as an agent would.
fn service_then_file(tag: &str, extra: &str, rel: &str, source: &str) -> (Project, Service) {
    let p = Project::new(tag, extra);
    p.write("parts/normal.rhai", NORMAL);
    let s = Service::start_capped(&p, BOMB_CAP_KIB);
    // Discovery runs in a worker (ADR-0055): the first `/status` after the
    // start may not list `Normal` yet.
    s.wait_discovery();
    assert_eq!(states(&s.status())["Normal"], "never_built");
    p.write(rel, source);
    (p, s)
}

#[test]
fn discovery_an_endless_top_level_never_blocks_the_service() {
    // ADR-0055: "The service never evaluates user scripts. Declaration
    // discovery of part and check files is a worker request … under the
    // project's time limit". `/status` answers within 100 ms on every poll
    // from the moment the file exists, and reports the file's load error
    // (operation limit or time limit, whichever comes first) within 10 s;
    // `time_s` = 2.
    let limits = "[limits]\ntime_s = 2\n[workers]\ncount = 2\n";
    let (p, s) =
        service_then_file("adr-56-endless", limits, "parts/endless.rhai", ENDLESS_TOP_LEVEL);
    let before = service_json(&p.dir);
    let kinds = ["load", "limit", "time_limit"];
    wait_for_load_error(&s, "parts/endless.rhai", &kinds, Duration::from_secs(10));
    // The same service process, still answering; its workers are usable.
    assert!(alive(s.pid), "the service died");
    assert_eq!(service_json(&p.dir), before, "the service was restarted");
    assert_eq!(s.status()["workers"]["count"], json!(2));
    // The same for a check file.
    p.write("checks/endless.rhai", ENDLESS_TOP_LEVEL);
    wait_for_load_error(&s, "checks/endless.rhai", &kinds, Duration::from_secs(10));
    assert!(alive(s.pid), "the service died");
}

#[test]
fn discovery_a_file_that_does_not_load_fails_only_itself() {
    // ADR-0055: "A worker crash or limit during discovery fails only that
    // file; the service stays up". The normal part next to the endless
    // file is listed and builds (box(10, 20, 30) = 6000 mm³). The latency
    // of `/status` is the subject of the test above, not of this one.
    let limits = "[limits]\ntime_s = 2\n[workers]\ncount = 2\n";
    let (_p, s) =
        service_then_file("adr-56-beside", limits, "parts/endless.rhai", ENDLESS_TOP_LEVEL);
    let kinds = ["load", "limit", "time_limit"];
    let (within, patient) = (Duration::from_secs(10), Duration::from_secs(5));
    load_error_within(&s, "parts/endless.rhai", &kinds, within, patient);
    let st = s.status();
    assert!(status_parts(&st).contains_key("Normal"), "the other file's part is listed: {st}");
    assert_normal_builds(&s);
    assert_eq!(states(&s.status())["Normal"], "current");
    // The broken file is still reported after the build.
    load_error_within(&s, "parts/endless.rhai", &kinds, within, patient);
}

/// Grows memory where the staged size measurement does not look: 150 000
/// cheap iterations first (the measuring stages double, so late stages are
/// hundreds of thousands of operations apart), then 80 000 map entries with
/// a fresh string of 32 769 bytes each (below the 65536 of AG-HD-02):
/// 80 000 * 32 KiB = 2.4 GiB if nothing stops it, far above `memory_mb` =
/// 300. Bounded by the operation limit, and the service runs capped.
const MEMORY_BETWEEN_MEASUREMENTS: &str = "\
let x = 0;
for i in 0..150000 { x += 1; }
let s = \"0123456789abcdef\";
for i in 0..11 { s += s; }
let m = #{};
for i in 0..80000 { m[`k${i}`] = s + \"x\"; }
part(\"Late\", #{}, |deps| box(1, 1, 1));
";

#[test]
fn discovery_memory_grown_during_discovery_is_a_load_error_of_that_file() {
    // ADR-0055: "memory that grows between two measurements is stopped by
    // the worker's memory limit and reported as that file's load error
    // (`memory_limit`)"; a measurement that still catches it gives `limit`.
    // Either way: the service process itself never holds that memory, it
    // answers `/status` within 100 ms throughout and stays alive.
    let limits = "[limits]\ntime_s = 30\nmemory_mb = 300\n[workers]\ncount = 2\n";
    let (p, s) = service_then_file(
        "adr-56-memory",
        limits,
        "parts/hungry.rhai",
        MEMORY_BETWEEN_MEASUREMENTS,
    );
    let before = service_json(&p.dir);
    let kinds = ["load", "limit", "memory_limit"];
    wait_for_load_error(&s, "parts/hungry.rhai", &kinds, Duration::from_secs(15));
    assert!(alive(s.pid), "the service died");
    assert_eq!(service_json(&p.dir), before, "the service was restarted");
    let st = s.status();
    assert!(!st.to_string().contains("\"Late\""), "the part after the loop is not declared: {st}");
    // The worker that was stopped is replaced: the other part builds.
    assert_normal_builds(&s);
}

// ===========================================================================
// §3.1: `discovering` in /status and `POST /discover` (ADR-0055)
// ===========================================================================

/// M1 and M2 (depends on M1) in one file.
const PART_MULTI: &str = "\
part(\"M1\", #{}, |deps| box(10, 10, 10));
part(\"M2\", #{ depends: [\"M1\"] }, |deps| deps[\"M1\"].move(0, 0, 10));
";
/// Line 2 lacks the closing parenthesis of `part(`: a syntax error.
const PART_BROKEN: &str = "// a broken part file\npart(\"Broken\", #{}, |deps| box(1, 1, 1);\n";
const CHECK_NORMAL: &str = "\
check(\"normal_volume\", || {
    expect_near(part(\"Normal\").volume(), 6000, 0.001, \"volume\");
});
";
/// A top level of 200 000 loop iterations before its part: about 800 000
/// operations in declare mode (4 per iteration, the limit of AG-HD-02 is
/// 1 000 000 at 250 000 iterations; `script_hardening.rs` measures this),
/// so discovery takes a noticeable fraction of a second.
fn slow_part(name: &str) -> String {
    format!(
        "let x = 0;\nfor i in 0..200000 {{ x += 1; }}\npart(\"{name}\", #{{}}, |deps| box(1, 1, 1));\n"
    )
}

/// `{file: entry}` of the `files` of a `/discover` answer.
fn discovered(result: &Value) -> std::collections::BTreeMap<String, Value> {
    result["files"]
        .as_array()
        .unwrap_or_else(|| panic!("/discover without files: {result}"))
        .iter()
        .map(|f| (f["file"].as_str().unwrap_or_default().to_owned(), f.clone()))
        .collect()
}

/// Names in a list of declarations: `[{name, …}]` or plain strings.
fn declared_names(list: &Value) -> BTreeSet<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e["name"].as_str().or_else(|| e.as_str()).map(str::to_owned))
        .collect()
}

/// A project with a normal part, a file with two parts, a broken part
/// file, a check file and a module nobody imports.
fn discover_project(tag: &str) -> Project {
    let p = Project::new(tag, "[workers]\ncount = 2\n");
    p.write("parts/normal.rhai", NORMAL)
        .write("parts/multi.rhai", PART_MULTI)
        .write("parts/broken.rhai", PART_BROKEN)
        .write("checks/normal.rhai", CHECK_NORMAL)
        .write("lib/form.rhai", LIB_FORM);
    p
}

#[test]
fn discover_waits_for_chosen_files_and_reports_declarations_or_errors() {
    // §3.1: "`POST /discover {"files": [..]|null, "wait_s": f64}` waits up
    // to `wait_s` for the discovery of those part and check files →
    // `{"files": [{file, state: "declared"|"failed"|"discovering", parts?:
    // [{name, depends}], checks?: [..], error?}], "discovering": [..]}`".
    let p = discover_project("discover");
    let s = Service::start(&p);
    let chosen = json!({"files": ["parts/multi.rhai", "parts/broken.rhai"], "wait_s": 10});
    let r = s.post("/discover", &chosen).ok();
    assert_eq!(r["discovering"], json!([]), "nothing is left after the wait: {r}");
    let files = discovered(&r);
    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["parts/broken.rhai", "parts/multi.rhai"],
        "exactly the chosen files: {r}"
    );
    let multi = &files["parts/multi.rhai"];
    assert_eq!(multi["state"], json!("declared"), "{multi}");
    assert_eq!(declared_names(&multi["parts"]), set(&["M1", "M2"]), "{multi}");
    let parts = multi["parts"].as_array().cloned().unwrap_or_default();
    let depends = |name: &str| {
        let part = parts.iter().find(|part| part["name"] == json!(name));
        part.map(|part| part["depends"].clone()).unwrap_or_default()
    };
    assert_eq!((depends("M1"), depends("M2")), (json!([]), json!(["M1"])), "{multi}");
    assert!(multi.get("error").is_none_or(Value::is_null), "{multi}");

    let broken = &files["parts/broken.rhai"];
    assert_eq!(broken["state"], json!("failed"), "{broken}");
    let error = &broken["error"];
    assert!(error["message"].as_str().is_some_and(|m| !m.is_empty()), "{broken}");
    // The syntax error is on line 2.
    let line_named = error["line"].as_u64() == Some(2) || error.to_string().contains("line 2");
    assert!(line_named, "the error names line 2: {broken}");
    assert!(
        declared_names(&broken["parts"]).is_empty(),
        "a failed file declares nothing: {broken}"
    );
}

#[test]
fn discover_null_covers_all_part_and_check_files() {
    // "`null` = all": every `parts/*.rhai` and `checks/*.rhai`, not the
    // modules in `lib/`.
    let p = discover_project("discover-all");
    let s = Service::start(&p);
    let r = s.post("/discover", &json!({"files": null, "wait_s": 10})).ok();
    assert_eq!(r["discovering"], json!([]), "{r}");
    let files = discovered(&r);
    let expected =
        ["checks/normal.rhai", "parts/broken.rhai", "parts/multi.rhai", "parts/normal.rhai"];
    assert_eq!(files.keys().map(String::as_str).collect::<Vec<_>>(), expected, "{r}");
    for (file, state) in [
        ("checks/normal.rhai", "declared"),
        ("parts/broken.rhai", "failed"),
        ("parts/multi.rhai", "declared"),
        ("parts/normal.rhai", "declared"),
    ] {
        assert_eq!(files[file]["state"], json!(state), "{file}: {r}");
    }
    assert_eq!(declared_names(&files["parts/normal.rhai"]["parts"]), set(&["Normal"]));
    let check = &files["checks/normal.rhai"];
    assert_eq!(declared_names(&check["checks"]), set(&["normal_volume"]), "{check}");
    // `/status` agrees: the parts of the files that load, one load error.
    let st = s.status();
    assert_eq!(st["discovering"], json!([]), "{st}");
    let listed: BTreeSet<String> = status_parts(&st).into_keys().collect();
    assert_eq!(listed, set(&["M1", "M2", "Normal"]), "{st}");
    let errors = st["load_errors"].as_array().cloned().unwrap_or_default();
    assert_eq!(errors.len(), 1, "{st}");
    assert_eq!(errors[0]["file"], json!("parts/broken.rhai"), "{st}");
}

#[test]
fn discover_of_files_that_are_no_part_or_check_files_answers_at_once() {
    // The requirement speaks of "those part and check files". What a filter
    // that names something else gets is not specified (an error or an
    // empty list); it must not wait, must not report such a file as
    // declared, and must leave nothing in `discovering`.
    let p = discover_project("discover-filter");
    let s = Service::start(&p);
    for files in [
        json!(["lib/form.rhai"]),
        json!(["qoob3d.toml"]),
        json!(["parts/no-such-file.rhai"]),
        json!(["../outside.rhai"]),
        json!([]),
    ] {
        let t = Instant::now();
        let r = s.post("/discover", &json!({"files": files, "wait_s": 10}));
        let took = t.elapsed();
        assert!(took < Duration::from_secs(5), "{files}: /discover waited {took:?}");
        let v = r.envelope();
        if v["ok"] == json!(true) {
            let result = &v["result"];
            assert_eq!(result["discovering"], json!([]), "{files}: {v}");
            for entry in discovered(result).values() {
                assert_ne!(entry["state"], json!("declared"), "{files}: {v}");
                assert_ne!(entry["state"], json!("discovering"), "{files}: {v}");
            }
        }
    }
    // Nothing chosen: nothing reported.
    let none = s.post("/discover", &json!({"files": [], "wait_s": 10})).ok();
    assert_eq!(none["files"], json!([]), "{none}");
    // The service is unimpressed.
    assert_normal_builds(&s);
}

#[test]
fn status_lists_files_under_discovery_and_drops_them_once_known() {
    // §3.1: "`/status` never waits for discovery: `"discovering": [files]`
    // lists the part and check files whose declarations are not known yet
    // (… a new file has no parts yet)."
    let p = Project::new("discovering", "[workers]\ncount = 2\n");
    p.write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    s.post("/discover", &json!({"files": null, "wait_s": 10})).ok();
    assert_eq!(s.status()["discovering"], json!([]), "everything is known");

    // A new file that takes a while: the very next answer cannot know it.
    p.write("parts/slow.rhai", &slow_part("Slow"));
    let st = s.status();
    assert_eq!(st["discovering"], json!(["parts/slow.rhai"]), "{st}");
    let listed: BTreeSet<String> = status_parts(&st).into_keys().collect();
    assert_eq!(listed, set(&["Normal"]), "a new file has no parts yet: {st}");

    // `wait_s` = 0 does not wait either: the file is still being discovered.
    let r = s.post("/discover", &json!({"files": ["parts/slow.rhai"], "wait_s": 0})).ok();
    let files = discovered(&r);
    if files["parts/slow.rhai"]["state"] != json!("declared") {
        assert_eq!(files["parts/slow.rhai"]["state"], json!("discovering"), "{r}");
        assert_eq!(r["discovering"], json!(["parts/slow.rhai"]), "{r}");
    }

    // Once known it leaves the list and its part appears.
    let mut last = Value::Null;
    let known = wait_until(Duration::from_secs(10), || {
        last = s.status();
        last["discovering"] == json!([])
    });
    assert!(known, "parts/slow.rhai is still being discovered: {last}");
    let parts = status_parts(&last);
    assert_eq!(parts.keys().cloned().collect::<BTreeSet<_>>(), set(&["Normal", "Slow"]), "{last}");
    assert_eq!(parts["Slow"]["state"], json!("never_built"), "{last}");
    assert_eq!(last["load_errors"], json!([]), "{last}");

    // A changed file is discovered again; its earlier part stays listed.
    p.write("parts/slow.rhai", &format!("{}// changed\n", slow_part("Slow")));
    let st = s.status();
    assert_eq!(st["discovering"], json!(["parts/slow.rhai"]), "{st}");
    assert_eq!(states(&st)["Slow"], "outdated", "earlier parts are `outdated`: {st}");
    let r = s.post("/discover", &json!({"files": ["parts/slow.rhai"], "wait_s": 10})).ok();
    assert_eq!(discovered(&r)["parts/slow.rhai"]["state"], json!("declared"), "{r}");
    assert_eq!(s.status()["discovering"], json!([]));
}

#[test]
fn cli_status_waits_for_discovery_and_lists_a_freshly_written_part() {
    // §3.1: "`qoob3d status` waits up to 10 s for it before asking
    // `/status`": right after writing a part file the CLI answer is settled.
    let p = Project::new("cli-settled", "[workers]\ncount = 2\n");
    p.write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    p.write("parts/slow.rhai", &slow_part("Fresh")).write("parts/broken.rhai", PART_BROKEN);
    let out = cli(&p.dir, &["status"], Duration::from_secs(60));
    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    let st = out.envelope()["result"].clone();
    assert_eq!(st["discovering"], json!([]), "the CLI answer is settled: {st}");
    let listed: BTreeSet<String> = status_parts(&st).into_keys().collect();
    assert_eq!(listed, set(&["Fresh", "Normal"]), "{st}");
    let errors = st["load_errors"].as_array().cloned().unwrap_or_default();
    assert!(errors.iter().any(|e| e["file"] == json!("parts/broken.rhai")), "{st}");
    drop(s);
}

// ===========================================================================
// AG-SC-24: files read by import_step / import_mesh are inputs of the part
// ===========================================================================

/// Binary STL of an axis-aligned box from `min` (80-byte header, u32 count,
/// per triangle zero normal, three f32 corners, u16), written here
/// independently of any reader. Corner index x + 2y + 4z; quads
/// counter-clockwise from outside (z=min [0,2,3,1]: (0,1,0)×(1,1,0) =
/// (0,0,−1), …).
fn box_stl(min: [f64; 3], size: [f64; 3]) -> Vec<u8> {
    let corner = |i: usize| -> [f32; 3] {
        let bit = |k: usize| if (i >> k) & 1 == 1 { 1.0 } else { 0.0 };
        // STL stores f32; the dimensions here are exact in f32.
        [0, 1, 2].map(|k| (min[k] + bit(k) * size[k]) as f32)
    };
    let quads =
        [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    let mut out = vec![0u8; 80];
    out.extend_from_slice(&12u32.to_le_bytes());
    for q in quads {
        for t in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
            out.extend_from_slice(&[0u8; 12]);
            for f in t.into_iter().flat_map(corner) {
                out.extend_from_slice(&f.to_le_bytes());
            }
            out.extend_from_slice(&[0u8; 2]);
        }
    }
    out
}

/// A STEP file of `box(x, y, z)` written by the kernel (AG-SC-14).
fn box_step(x: u32, y: u32, z: u32) -> Vec<u8> {
    let dir = std::env::temp_dir().join(format!("qoob3d-sc24-step-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create STEP dir");
    let path = dir.join(format!("box-{x}-{y}-{z}.step"));
    let source = format!("show(box({x}, {y}, {z}), \"b\");");
    let out = qoob3d_kernel::script::run(&source, &qoob3d_kernel::script::RunOptions::default())
        .unwrap_or_else(|e| panic!("{source}: {e}"));
    qoob3d_kernel::script::export_step(&out.shapes, &path).expect("write STEP");
    let bytes = std::fs::read(&path).expect("read STEP");
    std::fs::remove_file(&path).ok();
    std::fs::remove_dir(&dir).ok();
    bytes
}

fn put_bytes(p: &Project, rel: &str, bytes: &[u8]) {
    let path = p.path(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
    std::fs::write(path, bytes).expect("write imported file");
}

/// Replaces `rel` by a new file (write beside it, then rename over it).
fn replace_bytes(p: &Project, rel: &str, bytes: &[u8]) {
    let tmp = p.path(&format!("{rel}.incoming"));
    std::fs::write(&tmp, bytes).expect("write replacement");
    std::fs::rename(&tmp, p.path(rel)).expect("rename over");
}

fn files_read(result: &Value, part: &str) -> Value {
    result["parts"][part]["files_read"].clone()
}

/// The part failed and its error names `file`.
fn failed_naming(result: &Value, part: &str, file: &str) {
    let p = &result["parts"][part];
    assert_eq!(p["state"], json!("failed"), "{part}: {p}");
    assert!(p["error"].to_string().contains(file), "{part}: the error names {file}: {p}");
}

/// The import part, its dependent `Q` (moved by 100 in x) and `Normal`.
fn import_project(name: &str, part: &str, call: &str) -> Project {
    let p = Project::new(name, "[workers]\ncount = 1\n");
    p.write("parts/p.rhai", &format!("part(\"{part}\", #{{}}, |deps| {call});\n"))
        .write(
            "parts/q.rhai",
            &format!("part(\"Q\", #{{ depends: [\"{part}\"] }}, |deps| deps[\"{part}\"].move(100, 0, 0));\n"),
        )
        .write("parts/normal.rhai", NORMAL);
    p
}

#[test]
fn ag_sc_24_a_changed_replaced_or_removed_stl_rebuilds_its_part_and_the_dependents() {
    // P = import_mesh of box 40 × 30 × 10 at x ±20, y ±15, z 0..10:
    // 12 000 mm³; Q = P moved +100 in x. Then 40 × 30 × 20 (24 000 mm³),
    // then 40 × 30 × 5 (6000 mm³), then the file is gone.
    let p = import_project("sc-24-stl", "P", "import_mesh(\"lib/block.stl\")");
    put_bytes(&p, "lib/block.stl", &box_stl([-20.0, -15.0, 0.0], [40.0, 30.0, 10.0]));
    let s = Service::start(&p);
    let r = s.build(None);
    assert_built(&r, "P", "built", 12000.0, ([-20.0, -15.0, 0.0], [20.0, 15.0, 10.0]));
    assert_built(&r, "Q", "built", 12000.0, ([80.0, -15.0, 0.0], [120.0, 15.0, 10.0]));
    assert_eq!(files_read(&r, "P"), json!(["lib/block.stl"]), "project-relative: {r}");
    let q = files_read(&r, "Q");
    assert!(q.is_null() || q == json!([]), "Q reads no file itself: {r}");
    assert_eq!(built_cached(&s.build(None)), (set(&[]), set(&["Normal", "P", "Q"])));
    let key = key_of(&s.status(), "P");

    // The same bytes again (new mtime only): the key hashes bytes, nothing rebuilds.
    put_bytes(&p, "lib/block.stl", &box_stl([-20.0, -15.0, 0.0], [40.0, 30.0, 10.0]));
    assert!(states(&s.status()).values().all(|v| v == "current"), "same bytes");
    assert_eq!(built_cached(&s.build(None)), (set(&[]), set(&["Normal", "P", "Q"])));

    // Changed in place: P and its dependent Q are stale, Normal is not.
    put_bytes(&p, "lib/block.stl", &box_stl([-20.0, -15.0, 0.0], [40.0, 30.0, 20.0]));
    let st = states(&s.status());
    assert_eq!((st["P"].as_str(), st["Q"].as_str()), ("outdated", "outdated"), "{st:?}");
    assert_eq!(st["Normal"], "current", "{st:?}");
    let r = s.build(None);
    assert_eq!(built_cached(&r), (set(&["P", "Q"]), set(&["Normal"])));
    assert_built(&r, "P", "built", 24000.0, ([-20.0, -15.0, 0.0], [20.0, 15.0, 20.0]));
    assert_ne!(key_of(&s.status(), "P"), key, "the bytes of the file enter the key");

    // Replaced by another file under the same name.
    replace_bytes(&p, "lib/block.stl", &box_stl([-20.0, -15.0, 0.0], [40.0, 30.0, 5.0]));
    assert_eq!(states(&s.status())["P"], "outdated", "replaced file");
    let r = s.build(None);
    assert_eq!(built_cached(&r), (set(&["P", "Q"]), set(&["Normal"])));
    assert_built(&r, "P", "built", 6000.0, ([-20.0, -15.0, 0.0], [20.0, 15.0, 5.0]));

    // Removed: stale, and the rebuild fails naming the file.
    std::fs::remove_file(p.path("lib/block.stl")).expect("remove");
    assert_eq!(states(&s.status())["P"], "outdated", "removed file");
    let r = s.build(None);
    failed_naming(&r, "P", "lib/block.stl");
    assert_eq!(r["parts"]["Normal"]["state"], json!("cached"), "{r}");
}

#[test]
fn ag_sc_24_a_changed_3mf_rebuilds_its_part() {
    // First the Bambu Studio fixture (qoob3d-core/tests/fixtures/README.md:
    // 12 000 + 2760 mm³; x 80..120, y 74.00003..125.99998, z 0..15 from the
    // transforms in the file), then a stored 3MF of one box 10³ at the
    // origin (1000 mm³).
    let p = import_project("sc-24-3mf", "C", "import_mesh(\"lib/clip.3mf\")");
    let fixture: &[u8] = include_bytes!("../../qoob3d-core/tests/fixtures/bambu_two_objects.3mf");
    put_bytes(&p, "lib/clip.3mf", fixture);
    let s = Service::start(&p);
    let r = s.build(None);
    assert_built(&r, "C", "built", 14760.0, ([80.0, 74.00003, 0.0], [120.0, 125.99998, 15.0]));
    assert_eq!(files_read(&r, "C"), json!(["lib/clip.3mf"]), "{r}");

    let model = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<model unit=\"millimeter\" \
        xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\"><resources>\
        <object id=\"1\" type=\"model\"><mesh><vertices>\
        <vertex x=\"0\" y=\"0\" z=\"0\"/><vertex x=\"10\" y=\"0\" z=\"0\"/>\
        <vertex x=\"0\" y=\"10\" z=\"0\"/><vertex x=\"10\" y=\"10\" z=\"0\"/>\
        <vertex x=\"0\" y=\"0\" z=\"10\"/><vertex x=\"10\" y=\"0\" z=\"10\"/>\
        <vertex x=\"0\" y=\"10\" z=\"10\"/><vertex x=\"10\" y=\"10\" z=\"10\"/>\
        </vertices><triangles>\
        <triangle v1=\"0\" v2=\"2\" v3=\"3\"/><triangle v1=\"0\" v2=\"3\" v3=\"1\"/>\
        <triangle v1=\"4\" v2=\"5\" v3=\"7\"/><triangle v1=\"4\" v2=\"7\" v3=\"6\"/>\
        <triangle v1=\"0\" v2=\"1\" v3=\"5\"/><triangle v1=\"0\" v2=\"5\" v3=\"4\"/>\
        <triangle v1=\"2\" v2=\"6\" v3=\"7\"/><triangle v1=\"2\" v2=\"7\" v3=\"3\"/>\
        <triangle v1=\"0\" v2=\"4\" v3=\"6\"/><triangle v1=\"0\" v2=\"6\" v3=\"2\"/>\
        <triangle v1=\"1\" v2=\"3\" v3=\"7\"/><triangle v1=\"1\" v2=\"7\" v3=\"5\"/>\
        </triangles></mesh></object></resources><build><item objectid=\"1\"/></build></model>\n";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Relationships \
        xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Target=\"/3D/3dmodel.model\" Id=\"rel0\" \
        Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/></Relationships>\n";
    let types = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Types \
        xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" \
        ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"model\" \
        ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/></Types>\n";
    let cube = qoob3d_core::export::zip_store(&[
        ("[Content_Types].xml", types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("3D/3dmodel.model", model.as_bytes()),
    ]);
    put_bytes(&p, "lib/clip.3mf", &cube);
    let st = states(&s.status());
    assert_eq!((st["C"].as_str(), st["Q"].as_str()), ("outdated", "outdated"), "{st:?}");
    let r = s.build(None);
    assert_eq!(built_cached(&r), (set(&["C", "Q"]), set(&["Normal"])));
    assert_built(&r, "C", "built", 1000.0, ([0.0; 3], [10.0; 3]));
}

#[test]
fn ag_sc_24_a_changed_or_removed_step_file_rebuilds_its_part() {
    // Regression: a changed STEP file did not make the part stale.
    // S = import_step of box(10, 20, 30): 6000 mm³, x ±5, y ±10, z 0..30;
    // then box(10, 20, 40): 8000 mm³, z 0..40; then the file is gone.
    let p = import_project("sc-24-step", "S", "import_step(\"lib/block.step\")");
    put_bytes(&p, "lib/block.step", &box_step(10, 20, 30));
    let s = Service::start(&p);
    let r = s.build(None);
    assert_built(&r, "S", "built", 6000.0, ([-5.0, -10.0, 0.0], [5.0, 10.0, 30.0]));
    assert_eq!(built_cached(&s.build(None)), (set(&[]), set(&["Normal", "Q", "S"])));

    put_bytes(&p, "lib/block.step", &box_step(10, 20, 40));
    let st = states(&s.status());
    assert_eq!((st["S"].as_str(), st["Q"].as_str()), ("outdated", "outdated"), "{st:?}");
    let r = s.build(None);
    assert_eq!(built_cached(&r), (set(&["Q", "S"]), set(&["Normal"])));
    assert_built(&r, "S", "built", 8000.0, ([-5.0, -10.0, 0.0], [5.0, 10.0, 40.0]));
    assert_eq!(files_read(&r, "S"), json!(["lib/block.step"]), "{r}");

    std::fs::remove_file(p.path("lib/block.step")).expect("remove");
    assert_eq!(states(&s.status())["S"], "outdated", "removed STEP file");
    failed_naming(&s.build(None), "S", "lib/block.step");
}

// ===========================================================================
// AG-PJ-06, AG-SV-09: print pose and kits (findings 2.3 and 3.7 of the
// Damen 5009 project: every printed part was a second part that only
// turned the first one, and 18 parts came as 18 files)
// ===========================================================================

#[test]
fn ag_sv_09_export_writes_the_print_pose_and_whole_kits() {
    let p = Project::new("print-pose", "");
    // A wedge standing on its point when modelled: a 10 × 20 × 30 box with
    // its print pose upside down; B prints twice as it is modelled.
    p.write(
        "parts/kit.rhai",
        "part(\"A\", #{ pose: #{ rotate: [\"x\", 180] } }, |deps| box(10, 20, 30).move(0, 0, 5));\n\
         part(\"B\", #{ pose: #{ count: 2 } }, |deps| box(30, 30, 4).move(50, 0, 0));\n",
    );
    let s = Service::start(&p);
    let r = s.post("/export", &json!({"parts": ["A", "B"], "format": "stl"}));
    let v = r.ok();
    assert_eq!(v["files"], json!(["out/A.stl", "out/B.stl"]), "{v}");
    let details = v["details"].as_array().expect("details");
    assert_eq!(details[0]["watertight"], json!(true), "{v}");
    assert_eq!(details[0]["triangles"], json!(12), "{v}");
    assert_eq!(details[1]["count"], json!(2), "{v}");
    // Upside down and on the bed, centred: z ∈ [0, 30], x ∈ [−5, 5], y ∈ [−10, 10].
    let (vol, lo, hi) = stl_volume_bbox(&std::fs::read(p.path("out/A.stl")).expect("A.stl"));
    assert_rel_f64(vol, 6000.0, 1e-5, "A keeps its volume when it turns");
    assert_box((lo, hi), ([-5.0, -10.0, 0.0], [5.0, 10.0, 30.0]), FLAT, "A in its print pose");

    // A kit: one file, B twice, arranged in a row on a 200 mm bed.
    let r = s.post(
        "/export",
        &json!({"parts": ["A", "B"], "format": "3mf", "kit": "all", "bed_mm": 200}),
    );
    let v = r.ok();
    assert_eq!(v["files"], json!(["out/all.3mf"]), "{v}");
    let kit = &v["details"][0];
    assert_eq!(kit["objects"].as_array().map(Vec::len), Some(3), "A and B twice: {v}");
    // Footprints 10 + 5 + 30 + 5 + 30 = 80 wide, 30 deep.
    assert_eq!(kit["footprint"], json!([80.0, 30.0]), "{v}");
    assert_eq!(kit["fits_one_bed"], json!(true), "{v}");
    let model = Command::new("unzip")
        .arg("-p")
        .arg(p.path("out/all.3mf"))
        .arg("3D/3dmodel.model")
        .output()
        .expect("unzip -p");
    let model = String::from_utf8_lossy(&model.stdout);
    assert_eq!(model.matches("<object ").count(), 3, "one object per copy:\n{model}");

    let bad = s.post("/export", &json!({"parts": ["A"], "format": "step", "kit": "all"}));
    assert_eq!(bad.envelope()["ok"], json!(false), "a STEP kit is refused");
    let bad = s.post("/export", &json!({"parts": ["A"], "format": "stl", "kit": "../x"}));
    assert_eq!(bad.envelope()["ok"], json!(false), "a kit name is a plain file name");
}

// ===========================================================================
// AG-PJ-07, AG-SV-10: colours and the kit as a slicer project (a kit of 20
// objects came as one grey file that fits no bed: the plates and the
// filaments had to be set up by hand in the slicer)
// ===========================================================================

/// `unzip -p FILE ENTRY` as text: the independent ZIP reader (ADR-0013).
fn unzipped(file: &std::path::Path, entry: &str) -> String {
    let out = Command::new("unzip").arg("-p").arg(file).arg(entry).output().expect("unzip -p");
    assert!(out.status.success(), "unzip -p {} {entry}", file.display());
    String::from_utf8_lossy(&out.stdout).into_owned()
}

const HOUSE: &str = "\
part(\"Walls\", #{ color: \"#F4F4F4\" }, |deps| cut(box(40, 20, 20), [box(2, 12, 8).move(-1, 4, 6)]));\n\
part(\"Windows\", #{ color: \"#202020\", print_with: \"Walls\" }, |deps| box(2, 12, 8).move(-1, 4, 6));\n\
part(\"Roof\", #{ color: \"#C0392B\", pose: #{ rotate: [\"x\", 180] } }, |deps| box(44, 24, 3).move(-2, -2, 20));\n\
part(\"Chimney\", #{ color: \"#c0392b\", pose: #{ count: 2 } }, |deps| box(4, 4, 10).move(30, 8, 23));\n";

#[test]
fn ag_sv_10_a_project_has_one_colour_per_plate_or_multi_colour_objects() {
    let p = Project::new("slicer-project", "");
    p.write("parts/house.rhai", HOUSE);
    let s = Service::start(&p);
    let all = json!(["Walls", "Windows", "Roof", "Chimney"]);
    // One colour per plate: every part its own object, three colours, three plates.
    let r = s.post("/export", &json!({"parts": all, "format": "3mf", "project": "house"}));
    let v = r.ok();
    assert_eq!(v["files"], json!(["out/house.3mf"]), "{v}");
    let d = &v["details"][0];
    let colors: Vec<&str> = d["filaments"]
        .as_array()
        .expect("filaments")
        .iter()
        .filter_map(|f| f["color"].as_str())
        .collect();
    assert_eq!(colors, ["#F4F4F4", "#202020", "#C0392B"], "one filament per colour: {v}");
    assert_eq!(d["filaments"][2]["parts"], json!(["Roof", "Chimney"]), "{v}");
    let plates = d["plates"].as_array().expect("plates");
    assert_eq!(plates.len(), 3, "{v}");
    for (i, plate) in plates.iter().enumerate() {
        assert_eq!(plate["filaments"], json!([i + 1]), "plate {} prints in one colour: {v}", i + 1);
    }
    assert_eq!(plates[2]["objects"], json!(["Roof", "Chimney 1", "Chimney 2"]), "{v}");
    assert!(
        d["objects"].as_array().expect("objects").iter().all(|o| o["watertight"] == json!(true))
    );
    assert_eq!(d["warnings"], json!([]), "{v}");

    // The status reports what the parts declare (the export waited for discovery).
    let st = s.status();
    let part = |name: &str| {
        st["parts"].as_array().expect("parts").iter().find(|q| q["name"] == name).cloned()
    };
    assert_eq!(part("Walls").expect("Walls")["color"], json!("#F4F4F4"), "{st}");
    assert_eq!(part("Windows").expect("Windows")["print_with"], json!("Walls"), "{st}");

    // Multi-colour: the windows print inside the walls on a plate with two
    // filaments; the red parts keep a plate of their own.
    let r = s.post(
        "/export",
        &json!({"parts": all, "format": "3mf", "project": "house-ams", "multicolor": true}),
    );
    let v = r.ok();
    let d = &v["details"][0];
    assert_eq!(d["plates"].as_array().map(Vec::len), Some(2), "{v}");
    assert_eq!(d["plates"][0]["filaments"], json!([1, 2]), "{v}");
    assert_eq!(d["plates"][0]["objects"], json!(["Walls"]), "{v}");
    assert_eq!(d["plates"][1]["filaments"], json!([3]), "{v}");
    let walls = &d["objects"][0];
    assert_eq!(walls["object"], json!("Walls"), "{v}");
    let inside: Vec<(&str, u64)> = walls["parts"]
        .as_array()
        .expect("parts")
        .iter()
        .filter_map(|q| Some((q["part"].as_str()?, q["filament"].as_u64()?)))
        .collect();
    assert_eq!(inside, [("Walls", 1), ("Windows", 2)], "{v}");
    assert_eq!(d["objects"].as_array().map(Vec::len), Some(4), "walls, roof, two chimneys: {v}");

    // The file: readable by an independent ZIP reader, in Bambu Studio's layout.
    let file = p.path("out/house-ams.3mf");
    let test = Command::new("unzip").arg("-t").arg(&file).output().expect("unzip -t");
    assert!(test.status.success(), "{}", String::from_utf8_lossy(&test.stdout));
    let settings = unzipped(&file, "Metadata/model_settings.config");
    assert_eq!(settings.matches("<plate>").count(), 2, "{settings}");
    assert_eq!(settings.matches("<object ").count(), 4, "{settings}");
    assert_eq!(settings.matches("<part ").count(), 5, "{settings}");
    let first = unzipped(&file, "3D/Objects/object_1.model");
    assert_eq!(first.matches("<object ").count(), 2, "walls and windows in one file");
    // Posed together: the windows keep their place in the wall (z from 6 up).
    assert!(first.contains("z=\"6\"") && first.contains("z=\"14\""), "{first}");
}

#[test]
fn ag_sv_10_what_cannot_be_a_project_is_refused_with_the_reason() {
    let p = Project::new("slicer-project-refused", "");
    p.write("parts/house.rhai", HOUSE);
    let s = Service::start(&p);
    let all = json!(["Walls", "Windows", "Roof", "Chimney"]);
    for (body, why) in [
        (
            json!({"parts": ["Windows"], "format": "3mf", "project": "x", "multicolor": true}),
            "Windows prints with Walls, which is not among the exported parts",
        ),
        (json!({"parts": all, "format": "stl", "project": "x"}), "format 3mf"),
        (json!({"parts": all, "format": "3mf", "project": "../x"}), "plain file name"),
        (
            json!({"parts": all, "format": "3mf", "project": "x", "printer": "nope"}),
            "no slicer project for printer \"nope\"",
        ),
        (json!({"parts": all, "format": "3mf", "project": "x", "bed_mm": 200}), "bed_mm"),
    ] {
        let bad = s.post("/export", &body);
        let e = bad.envelope();
        assert_eq!(e["ok"], json!(false), "{body}");
        let message = e["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains(why), "{body}: {message}");
    }
}

#[test]
fn ag_sv_10_plates_follow_the_bed_of_the_printer() {
    let p = Project::new("slicer-project-bed", "");
    // Four plates of 150 mm: two fit a 256 mm bed side by side, none of them
    // shares the 180 mm bed of the A1 mini.
    p.write(
        "parts/plates.rhai",
        "part(\"Plate\", #{ color: \"#808080\", pose: #{ count: 4 } }, |deps| box(150, 100, 2));\n\
         part(\"Beam\", #{ color: \"#808080\" }, |deps| box(300, 10, 10));\n\
         part(\"Mast\", #{ color: \"#808080\" }, |deps| box(400, 10, 10));\n",
    );
    let s = Service::start(&p);
    let export = |printer: &str, parts: Value| {
        let body = json!({"parts": parts, "format": "3mf", "project": "p", "printer": printer});
        s.post("/export", &body).ok()["details"][0].clone()
    };
    let big = export("bambu-lab-p1s", json!(["Plate"]));
    assert_eq!(big["bed"], json!([256.0, 256.0]), "{big}");
    assert_eq!(big["plates"].as_array().map(Vec::len), Some(2), "two per plate: {big}");
    let mini = export("bambu-lab-a1-mini", json!(["Plate"]));
    assert_eq!(mini["bed"], json!([180.0, 180.0]), "{mini}");
    assert_eq!(mini["plates"].as_array().map(Vec::len), Some(4), "one per plate: {mini}");
    // A part longer than the bed's diagonal fits at no turn (AG-SV-11): it is
    // written as posed, alone on its plate, and reported.
    let long = export("bambu-lab-p1s", json!(["Mast"]));
    assert_eq!(long["objects"][0]["fits"], json!(false), "{long}");
    assert!(long["objects"][0]["turned_deg"].is_null(), "{long}");
    let warning = long["warnings"][0].as_str().unwrap_or_default();
    assert!(warning.contains("Mast (400 x 10 mm) is larger than the bed"), "{long}");
    assert!(warning.contains("fits at no turn"), "{long}");
}

/// The bed of the P1S is 256 x 256 mm with a zone of 18 x 28 mm at its
/// front left corner that stays empty: 246 x 246 mm of room, 228 mm beside
/// the zone and 218 mm behind it.
#[test]
fn ag_sv_11_what_the_corner_of_the_bed_is_in_the_way_of_is_turned() {
    let p = Project::new("turn-beside-the-corner", "");
    p.write(
        "parts/plates.rhai",
        "part(\"Wide\", #{ color: \"#808080\" }, |deps| box(240, 220, 2));\n\
         part(\"Deep\", #{ color: \"#808080\" }, |deps| box(220, 240, 2));\n\
         part(\"Disc\", #{ color: \"#808080\" }, |deps| cylinder(240, 2));\n\
         part(\"Square\", #{ color: \"#808080\" }, |deps| box(240, 240, 2));\n",
    );
    let s = Service::start(&p);
    let export = |part: &str| {
        let body = json!({"parts": [part], "format": "3mf", "project": part,
            "printer": "bambu-lab-p1s"});
        s.post("/export", &body).ok()["details"][0].clone()
    };
    let deep = export("Deep");
    assert_eq!(deep["objects"][0]["fits"], json!(true), "beside the zone: {deep}");
    assert!(deep["objects"][0]["turned_deg"].is_null(), "{deep}");
    // 240 mm have no room beside the zone and 220 mm none behind it, but a
    // quarter turn makes it the plate above.
    let wide = export("Wide");
    assert_eq!(wide["objects"][0]["fits"], json!(true), "{wide}");
    assert_eq!(wide["objects"][0]["turned_deg"], json!(90.0), "{wide}");
    assert_eq!(wide["objects"][0]["size"], deep["objects"][0]["size"], "{wide}");
    assert_eq!(wide["warnings"], json!([]), "{wide}");
    // The box of the disc covers the zone, the disc does not: its nearest
    // point to the corner is 128 · √2 − 120 = 61 mm away.
    let disc = export("Disc");
    assert_eq!(disc["objects"][0]["fits"], json!(true), "{disc}");
    assert!(disc["objects"][0]["turned_deg"].is_null(), "a disc needs no turn: {disc}");
    // The square covers the zone at every turn.
    let square = export("Square");
    assert_eq!(square["objects"][0]["fits"], json!(false), "{square}");
    let warning = square["warnings"][0].as_str().unwrap_or_default();
    assert!(warning.contains("Square (240 x 240 mm)"), "{square}");
    assert!(warning.contains("18 x 28 mm") && warning.contains("fits at no turn"), "{square}");
}

#[test]
fn ag_sv_11_export_turns_what_is_longer_than_the_bed() {
    let p = Project::new("turn-to-fit", "");
    // 300 mm on a 256 mm bed: too long along x and y, but the diagonal of
    // the bed is 362 mm. The plate fits as it is.
    p.write(
        "parts/long.rhai",
        "part(\"Beam\", #{ color: \"#808080\" }, |deps| box(300, 10, 10));\n\
         part(\"Plate\", #{ color: \"#808080\" }, |deps| box(150, 100, 2));\n",
    );
    let s = Service::start(&p);
    // By symmetry a thin beam has the most room on a diagonal of a square:
    // its footprint is then (300 + 10) / √2 = 219.2 mm in x and in y.
    let diagonal = (300.0 + 10.0) / std::f64::consts::SQRT_2;
    let on_a_diagonal = |object: &Value, what: &str| {
        let deg = object["turned_deg"].as_f64().unwrap_or(f64::NAN);
        assert!(deg == 45.0 || deg == 135.0, "{what}: turned by {deg}: {object}");
    };

    // A slicer project: the beam is turned, alone on its plate, and fits.
    let body = json!({"parts": ["Beam", "Plate"], "format": "3mf", "project": "p"});
    let v = s.post("/export", &body).ok()["details"][0].clone();
    let objects = v["objects"].as_array().expect("objects");
    let named = |name: &str| {
        objects.iter().find(|o| o["object"] == json!(name)).unwrap_or_else(|| panic!("{name}: {v}"))
    };
    let (beam, plate) = (named("Beam"), named("Plate"));
    on_a_diagonal(beam, "the beam of the slicer project");
    assert_eq!(beam["fits"], json!(true), "{v}");
    for k in 0..2 {
        let size = beam["size"][k].as_f64().unwrap_or(f64::NAN);
        assert_rel_f64(size, diagonal, 1e-4, "footprint of the turned beam");
    }
    assert!(plate["turned_deg"].is_null(), "what fits is not turned: {v}");
    assert_ne!(beam["plate"], plate["plate"], "a turned object has its plate for itself: {v}");
    assert_eq!(v["warnings"].as_array().map(Vec::len), Some(0), "nothing to warn about: {v}");

    // A kit: the same turn, and the file holds the turned beam.
    let body = json!({"parts": ["Beam"], "format": "stl", "kit": "kit", "bed_mm": 256});
    let v = s.post("/export", &body).ok();
    let kit = &v["details"][0];
    on_a_diagonal(&kit["objects"][0], "the beam of the kit");
    assert_eq!(kit["fits_one_bed"], json!(true), "{v}");
    let (vol, lo, hi) = stl_volume_bbox(&std::fs::read(p.path("out/kit.stl")).expect("kit.stl"));
    assert_rel_f64(vol, 30_000.0, 1e-5, "the beam keeps its volume when it turns");
    for k in 0..2 {
        assert_rel_f64(hi[k] - lo[k], diagonal, 1e-4, "extent of the beam in the kit file");
    }
    assert!(lo[2].abs() < 1e-4 && (hi[2] - 10.0).abs() < 1e-4, "still on the bed: {lo:?} {hi:?}");

    // A single part has no bed: it is written as posed.
    let v = s.post("/export", &json!({"parts": ["Beam"], "format": "stl"})).ok();
    assert!(v["details"][0]["turned_deg"].is_null(), "{v}");
    let (_, lo, hi) = stl_volume_bbox(&std::fs::read(p.path("out/Beam.stl")).expect("Beam.stl"));
    assert_rel_f64(hi[0] - lo[0], 300.0, 1e-5, "a single part is not turned");
}

/// Where Bambu Studio is installed (`QOOB3D_BAMBU_STUDIO` or the macOS app):
/// the program and its `profiles/BBL` folder.
fn bambu_studio() -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let program = std::env::var_os("QOOB3D_BAMBU_STUDIO").map_or_else(
        || std::path::PathBuf::from("/Applications/BambuStudio.app/Contents/MacOS/BambuStudio"),
        std::path::PathBuf::from,
    );
    let profiles = std::env::var_os("QOOB3D_BAMBU_PROFILES").map_or_else(
        || program.parent().map(|p| p.join("../Resources/profiles/BBL")).unwrap_or_default(),
        std::path::PathBuf::from,
    );
    (program.exists() && profiles.is_dir()).then_some((program, profiles))
}

/// A system preset of Bambu Studio with its `inherits` and `include` chain
/// folded in: the command line loads only complete presets.
fn flat_preset(
    profiles: &std::path::Path,
    kind: &str,
    name: &str,
) -> serde_json::Map<String, Value> {
    let path = profiles.join(kind).join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let own: serde_json::Map<String, Value> = serde_json::from_str(&text).expect("preset JSON");
    let mut flat = serde_json::Map::new();
    if let Some(parent) = own.get("inherits").and_then(Value::as_str).filter(|p| !p.is_empty()) {
        flat = flat_preset(profiles, kind, parent);
    }
    for include in own.get("include").and_then(Value::as_array).into_iter().flatten() {
        let included = flat_preset(profiles, kind, include.as_str().unwrap_or_default());
        let own_keys =
            ["name", "type", "from", "instantiation", "setting_id", "inherits", "include"];
        flat.extend(included.into_iter().filter(|(k, _)| !own_keys.contains(&k.as_str())));
    }
    flat.extend(own);
    flat.remove("include");
    flat.insert("inherits".into(), json!(""));
    flat.insert("from".into(), json!("system"));
    flat
}

/// The independent verifier (ADR-0013): Bambu Studio itself loads the
/// project with its own presets, keeps the plates and slices every plate
/// in the filaments the project names. Skipped where it is not installed.
#[test]
fn ag_sv_10_bambu_studio_keeps_the_plates_and_slices_the_filaments() {
    use qoob3d_core::export::bambu::PRESETS;
    let Some((program, profiles)) = bambu_studio() else {
        eprintln!("Bambu Studio not found: the project is not loaded in a slicer");
        return;
    };
    // The names the project relies on are presets of this installation, and
    // the process and the filament are meant for the printer.
    for presets in PRESETS {
        let printer = presets.printer_name();
        assert!(
            profiles.join("machine").join(format!("{printer}.json")).exists(),
            "{}: Bambu Studio has no printer preset {printer:?}",
            presets.id
        );
        for (kind, name) in [
            ("process", presets.process_name()),
            ("filament", presets.filament_name()),
            ("filament", presets.translucent_name()),
        ] {
            let file = profiles.join(kind).join(format!("{name}.json"));
            assert!(file.exists(), "{}: Bambu Studio has no {kind} preset {name:?}", presets.id);
            let compatible = flat_preset(&profiles, kind, &name)["compatible_printers"].clone();
            let listed = compatible.as_array().is_some_and(|c| c.contains(&json!(printer)));
            assert!(listed, "{}: {kind} preset {name:?} is not for {printer:?}", presets.id);
        }
    }

    let p = Project::new("slicer-project-bambu", "");
    p.write("parts/house.rhai", HOUSE);
    let s = Service::start(&p);
    let all = json!(["Walls", "Windows", "Roof", "Chimney"]);
    let p1s = PRESETS.iter().find(|q| q.id == "bambu-lab-p1s").expect("the P1S");
    let mut settings = Vec::new();
    for (kind, name) in [
        ("machine", p1s.printer_name()),
        ("process", p1s.process_name()),
        ("filament", p1s.filament_name()),
    ] {
        let file = p.path(&format!("out/{kind}.json"));
        std::fs::create_dir_all(file.parent().expect("out")).expect("out/");
        let preset = Value::Object(flat_preset(&profiles, kind, &name));
        std::fs::write(&file, preset.to_string()).expect("write the preset");
        settings.push(file.display().to_string());
    }
    let filaments = vec![settings[2].clone(); 3].join(";");

    for (name, multicolor, plates) in [
        ("apart", false, vec![vec![1], vec![2], vec![3]]),
        ("together", true, vec![vec![1, 2], vec![3]]),
    ] {
        let body =
            json!({"parts": all, "format": "3mf", "project": name, "multicolor": multicolor});
        s.post("/export", &body).ok();
        let sliced = p.path(&format!("out/{name}-sliced.3mf"));
        let run = Command::new(&program)
            .args(["--debug", "1", "--load-settings"])
            .arg(format!("{};{}", settings[0], settings[1]))
            .arg("--load-filaments")
            .arg(&filaments)
            .args(["--slice", "0", "--export-3mf"])
            .arg(&sliced)
            .arg(p.path(&format!("out/{name}.3mf")))
            .output()
            .expect("run Bambu Studio");
        assert!(
            run.status.success(),
            "{name}: Bambu Studio refused the project:\n{}{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        // One <plate> block per plate, each with the filaments it used.
        let info = unzipped(&sliced, "Metadata/slice_info.config");
        let used: Vec<Vec<u64>> = info
            .split("<plate>")
            .skip(1)
            .map(|plate| {
                plate
                    .split("<filament id=\"")
                    .skip(1)
                    .filter_map(|f| f.split('"').next()?.parse().ok())
                    .collect()
            })
            .collect();
        assert_eq!(
            used, plates,
            "{name}: filaments per plate as Bambu Studio sliced them:\n{info}"
        );
        for color in ["#F4F4F4", "#202020", "#C0392B"] {
            assert!(info.contains(&format!("color=\"{color}\"")), "{name}: {color} in\n{info}");
        }
        // Every object is on the plate the project put it on.
        let kept = unzipped(&sliced, "Metadata/model_settings.config");
        let per_plate: Vec<usize> = kept
            .split("<plate>")
            .skip(1)
            .map(|plate| plate.matches("<model_instance>").count())
            .collect();
        let expected = if multicolor { vec![1, 3] } else { vec![1, 1, 3] };
        assert_eq!(per_plate, expected, "{name}: objects per plate:\n{kept}");
    }
}

// ===========================================================================
// AG-PJ-10, AG-SV-13: translucent parts
// ===========================================================================

/// Walls with a window of smoked glass that prints inside them, and a lamp
/// in the same colour, opaque.
const BRIDGE: &str = "\
part(\"Walls\", #{ color: \"#F4F4F4\" }, |deps| cut(box(40, 20, 20), [box(2, 12, 8).move(-1, 4, 6)]));\n\
part(\"Glass\", #{ color: \"#303a4280\", print_with: \"Walls\" }, |deps| box(2, 12, 8).move(-1, 4, 6));\n\
part(\"Lamp\", #{ color: \"#303A42\" }, |deps| box(4, 4, 10).move(50, 0, 0));\n";

#[test]
fn ag_sv_13_a_translucent_colour_is_a_filament_of_its_own() {
    let p = Project::new("slicer-translucent", "");
    p.write("parts/bridge.rhai", BRIDGE);
    let s = Service::start(&p);
    let all = json!(["Walls", "Glass", "Lamp"]);
    let r = s.post("/export", &json!({"parts": all, "format": "3mf", "project": "bridge"}));
    let v = r.ok();
    let d = &v["details"][0];
    let filaments = d["filaments"].as_array().expect("filaments");
    let of = |key: &str| filaments.iter().map(|f| f[key].clone()).collect::<Vec<_>>();
    // The same colour, opaque and translucent, is two filaments.
    assert_eq!(of("color"), [json!("#F4F4F4"), json!("#303A4280"), json!("#303A42")], "{v}");
    assert_eq!(of("translucent"), [json!(false), json!(true), json!(false)], "{v}");
    assert_eq!(
        of("preset"),
        [
            json!("Bambu PLA Basic @BBL P1S 0.4 nozzle"),
            json!("Bambu PLA Translucent @BBL X1C"),
            json!("Bambu PLA Basic @BBL P1S 0.4 nozzle")
        ],
        "{v}"
    );
    assert_eq!(d["plates"].as_array().map(Vec::len), Some(3), "a plate per filament: {v}");
    // The material is a guess: the export says so, once.
    let warnings = d["warnings"].as_array().expect("warnings");
    assert_eq!(warnings.len(), 1, "{v}");
    let warning = warnings[0].as_str().unwrap_or_default();
    for word in ["filament 2 (#303A4280)", "Bambu PLA Translucent @BBL X1C", "slicer"] {
        assert!(warning.contains(word), "{word} in {warning}");
    }

    // The status reports the colour with its opacity.
    let st = s.status();
    let glass = st["parts"].as_array().expect("parts").iter().find(|q| q["name"] == "Glass");
    assert_eq!(glass.expect("Glass")["color"], json!("#303A4280"), "{st}");

    // The file names both for the slicer; another printer has its own preset.
    let settings: Value = serde_json::from_str(&unzipped(
        &p.path("out/bridge.3mf"),
        "Metadata/project_settings.config",
    ))
    .expect("JSON");
    assert_eq!(settings["filament_colour"], json!(["#F4F4F4", "#303A4280", "#303A42"]));
    assert_eq!(settings["filament_settings_id"][1], json!("Bambu PLA Translucent @BBL X1C"));
    let body = json!({"parts": all, "format": "3mf", "project": "a1", "printer": "bambu-lab-a1"});
    let r = s.post("/export", &body);
    let preset = &r.ok()["details"][0]["filaments"][1]["preset"];
    assert_eq!(preset, &json!("Bambu PLA Translucent @BBL A1"));
}

/// The independent verifier (ADR-0013): Bambu Studio loads the project
/// with its translucent filament and slices the window in it. Skipped
/// where it is not installed.
#[test]
fn ag_sv_13_bambu_studio_slices_the_translucent_filament() {
    use qoob3d_core::export::bambu::PRESETS;
    let Some((program, profiles)) = bambu_studio() else {
        eprintln!("Bambu Studio not found: the project is not loaded in a slicer");
        return;
    };
    let p = Project::new("slicer-translucent-bambu", "");
    p.write("parts/bridge.rhai", BRIDGE);
    let s = Service::start(&p);
    let body = json!({"parts": ["Walls", "Glass", "Lamp"], "format": "3mf", "project": "bridge",
        "multicolor": true});
    s.post("/export", &body).ok();
    let p1s = PRESETS.iter().find(|q| q.id == "bambu-lab-p1s").expect("the P1S");
    let preset = |kind: &str, name: String, file: &str| {
        let file = p.path(&format!("out/{file}.json"));
        let preset = Value::Object(flat_preset(&profiles, kind, &name));
        std::fs::write(&file, preset.to_string()).expect("write the preset");
        file.display().to_string()
    };
    let machine = preset("machine", p1s.printer_name(), "machine");
    let process = preset("process", p1s.process_name(), "process");
    let basic = preset("filament", p1s.filament_name(), "basic");
    let translucent = preset("filament", p1s.translucent_name(), "translucent");
    let sliced = p.path("out/bridge-sliced.3mf");
    let run = Command::new(&program)
        .args(["--debug", "1", "--load-settings"])
        .arg(format!("{machine};{process}"))
        .arg("--load-filaments")
        .arg(format!("{basic};{translucent};{basic}"))
        .args(["--slice", "0", "--export-3mf"])
        .arg(&sliced)
        .arg(p.path("out/bridge.3mf"))
        .output()
        .expect("run Bambu Studio");
    assert!(
        run.status.success(),
        "Bambu Studio refused the project:\n{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    // The walls' plate used both filaments, the glass in its colour.
    let info = unzipped(&sliced, "Metadata/slice_info.config");
    let first = info.split("<plate>").nth(1).expect("a plate");
    assert_eq!(first.matches("<filament id=\"").count(), 2, "{info}");
    assert!(info.contains("color=\"#303A4280\""), "the glass in\n{info}");
    let kept: Value =
        serde_json::from_str(&unzipped(&sliced, "Metadata/project_settings.config")).expect("JSON");
    assert_eq!(kept["filament_colour"], json!(["#F4F4F4", "#303A4280", "#303A42"]), "{kept}");
    assert_eq!(kept["filament_settings_id"][1], json!(p1s.translucent_name()), "{kept}");
}

#[test]
fn ag_pj_06_a_wrong_pose_option_is_a_load_error_naming_the_part() {
    let p = Project::new("print-pose-error", "");
    p.write("parts/bad.rhai", "part(\"A\", #{ pose: #{ turn: 1 } }, |deps| box(1, 1, 1));\n");
    let s = Service::start(&p);
    // `/status` never waits for discovery (ADR-0055): let the file be read first.
    let _ = s.request("POST", "/discover", Some(&json!({"files": null, "wait_s": 20})));
    let st = s.status();
    let text = st.to_string();
    assert!(text.contains("pose has the unknown key \\\"turn\\\""), "{text}");
}

// ===========================================================================
// WS-PRE: service prerequisites of the workbench (docs/requirements/workspace.md §1)
// ===========================================================================

/// Bytes of padding behind the triangles of [`padded_cube_stl`]: what a
/// large imported file costs to read and hash (the Damen 5009 project
/// imports 66 MB of STEP and STL files).
const STL_PADDING: usize = 16 << 20;

/// A binary STL of the cube 0..10 in x, y and z (12 triangles, wound
/// counter-clockwise seen from outside, so 1000 mm³), followed by
/// [`STL_PADDING`] zero bytes. The header counts 12 triangles, and the
/// reader ignores the bytes behind them (`import/stl.rs`); the header does
/// not start with "solid", so it is read as binary.
fn padded_cube_stl() -> Vec<u8> {
    const L: f32 = 10.0;
    let quads: [[[f32; 3]; 4]; 6] = [
        [[0.0, 0.0, 0.0], [0.0, L, 0.0], [L, L, 0.0], [L, 0.0, 0.0]],
        [[0.0, 0.0, L], [L, 0.0, L], [L, L, L], [0.0, L, L]],
        [[0.0, 0.0, 0.0], [L, 0.0, 0.0], [L, 0.0, L], [0.0, 0.0, L]],
        [[0.0, L, 0.0], [0.0, L, L], [L, L, L], [L, L, 0.0]],
        [[0.0, 0.0, 0.0], [0.0, 0.0, L], [0.0, L, L], [0.0, L, 0.0]],
        [[L, 0.0, 0.0], [L, L, 0.0], [L, L, L], [L, 0.0, L]],
    ];
    let mut bytes = vec![0u8; 80];
    bytes.extend_from_slice(&12u32.to_le_bytes());
    for q in quads {
        for t in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
            bytes.extend_from_slice(&[0u8; 12]);
            for corner in t {
                for c in corner {
                    bytes.extend_from_slice(&c.to_le_bytes());
                }
            }
            bytes.extend_from_slice(&[0u8; 2]);
        }
    }
    bytes.resize(bytes.len() + STL_PADDING, 0);
    bytes
}

/// `S1` … `S4`, each depending on the one before, so they build one after
/// another; each counts to `n` before it builds a 1 mm cube. 6 000 000
/// iterations stay below the 50 M operations of AG-SC-02 and take a few
/// tenths of a second, so the chain keeps a worker busy for about a second.
fn slow_parts_counting(n: u64) -> String {
    (1..=4)
        .map(|i| {
            let depends =
                if i == 1 { String::new() } else { format!("depends: [\"S{}\"] ", i - 1) };
            format!(
                "part(\"S{i}\", #{{ {depends}}}, |deps| {{\n    let x = 0;\n    \
                 for i in 0..{n} {{ x += 1; }}\n    box(1, 1, 1)\n}});\n"
            )
        })
        .collect()
}

#[test]
fn ws_pre_01_status_answers_within_100_ms_with_120_parts_while_a_build_and_a_check_run() {
    // WS-PRE-01: "`/status` answers within 100 ms (AG-SV-01) with 120 parts,
    // while a build and a check run. The file hashes behind the cache keys
    // are memoised by path, size and modification time and computed outside
    // the service lock; no request waits for hashing." The finding behind it
    // (Damen 5009): every `/status` hashed every imported file of every part
    // while holding the service lock. Here 120 parts import one 16 MiB STL,
    // so hashing it per part and poll would cost about 2 GB per `/status`.
    let p = Project::new("ws-pre-01", "[limits]\ntime_s = 60\n[workers]\ncount = 2\n");
    std::fs::create_dir_all(p.path("lib")).expect("create lib");
    std::fs::write(p.path("lib/cube.stl"), padded_cube_stl()).expect("write the STL");
    let names: Vec<String> = (0..120).map(|i| format!("P{i:03}")).collect();
    for name in &names {
        let file = format!("parts/{}.rhai", name.to_lowercase());
        p.write(
            &file,
            &format!("part(\"{name}\", #{{}}, |deps| import_mesh(\"lib/cube.stl\"));\n"),
        );
    }
    p.write("parts/slow.rhai", &slow_parts_counting(1)).write(
        "checks/cube.rhai",
        "check(\"cube_volume\", || {\n    \
         expect_near(part(\"P000\").volume(), 1000, 0.001, \"volume\");\n});\n",
    );
    let s = Service::start(&p);
    s.post("/discover", &json!({"files": null, "wait_s": 60})).ok();
    let first = s.build(None);
    let failed: Vec<&String> = first["parts"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, r)| r["state"] != "built" && r["state"] != "cached")
        .map(|(name, _)| name)
        .collect();
    assert!(failed.is_empty(), "the first build failed for {failed:?}: {first}");

    // A slow build and a check behind it; `/status` meanwhile.
    p.write("parts/slow.rhai", &slow_parts_counting(6_000_000));
    s.post("/build", &json!({"parts": null, "wait_s": 0})).ok();
    s.post("/check", &json!({"names": null, "wait_s": 0})).ok();
    let mut busy_polls = 0;
    let mut slowest = Duration::ZERO;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let t = Instant::now();
        let r = s
            .try_request("GET", "/status", None, Duration::from_secs(30))
            .unwrap_or_else(|e| panic!("poll {busy_polls}: /status: {e}\n{}", s.log()));
        let took = t.elapsed();
        slowest = slowest.max(took);
        let st = r.ok();
        assert_eq!(status_parts(&st).len(), 124, "every part is listed: {st}");
        assert!(st["hashing"].is_array(), "large files hashed in the background: {st}");
        let busy = st["jobs"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|j| j["state"] == "running" || j["state"] == "queued");
        if !busy {
            break;
        }
        assert!(took < Duration::from_millis(100), "poll {busy_polls}: /status took {took:?}");
        busy_polls += 1;
        assert!(Instant::now() < deadline, "the jobs did not finish within 60 s: {st}");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(busy_polls >= 10, "only {busy_polls} polls saw the jobs running (slowest {slowest:?})");
    let st = s.status();
    let not_current: Vec<(String, String)> =
        states(&st).into_iter().filter(|(_, state)| state != "current").collect();
    assert!(not_current.is_empty(), "after the jobs: {not_current:?}");
    let checks = st["checks"].as_array().cloned().unwrap_or_default();
    assert!(
        checks.iter().any(|c| c["name"] == "cube_volume" && c["state"] == "passed"),
        "the check ran: {st}"
    );
}

#[test]
fn ws_pre_03_a_busy_service_is_reported_as_busy_and_never_started_twice() {
    // WS-PRE-03: "while the process in `service.json` is alive and holds
    // `service.lock`, the client starts no second service and reports kind
    // `busy` after its timeout instead of 'did not come up'". The finding
    // behind it (Damen 5009): a service that did not answer `/status` in
    // time made the client start another one every 20 s. A stopped process
    // (SIGSTOP) is alive and keeps its lock, and its port accepts
    // connections that nobody answers.
    let p = Project::new("ws-pre-03", "");
    p.write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    let marker = p.root.join("starts.txt");
    // Every start through this command leaves a line in `marker`.
    let cmd = vec![
        "/bin/sh".to_owned(),
        "-c".to_owned(),
        format!("echo start >> '{}'; exec '{BIN}' \"$@\"", marker.display()),
        "sh".to_owned(),
    ];
    let project = client::ProjectDir::open(&p.dir).expect("project");
    kill(s.pid, "STOP");
    let started = Instant::now();
    let connected = client::Client::connect(&project, &cmd, Duration::from_secs(3));
    let waited = started.elapsed();
    kill(s.pid, "CONT");
    let error = match connected {
        Ok(_) => panic!("a stopped service answered"),
        Err(e) => e,
    };
    assert_eq!(client::error_kind(&error), "busy", "{error:#}");
    let message = format!("{error:#}");
    assert!(message.contains("busy") && message.contains(&s.pid.to_string()), "{message}");
    assert!(waited >= Duration::from_secs(3), "reported after its timeout, not before: {waited:?}");
    assert!(!marker.exists(), "a second service was started for a busy one");
    // The service goes on as before.
    assert_eq!(service_json(&p.dir).map(|(_, pid)| pid), Some(s.pid));
    s.status();
}

/// `.qoob3d/summary.json` of `p`, if it exists; it must always be complete
/// JSON (written atomically).
fn summary(p: &Project) -> Option<Value> {
    let text = std::fs::read_to_string(p.path(".qoob3d/summary.json")).ok()?;
    Some(serde_json::from_str(&text).unwrap_or_else(|e| panic!("summary.json: {e}: {text}")))
}

/// Waits up to 10 s until the summary holds `want` at `path` (a JSON
/// pointer); the last summary.
fn summary_until(p: &Project, path: &str, want: &Value) -> Value {
    let mut last = None;
    let found = wait_until(Duration::from_secs(10), || {
        last = summary(p);
        last.as_ref().and_then(|v| v.pointer(path)) == Some(want)
    });
    assert!(found, "summary {path} = {want} not reached: {last:?}");
    last.unwrap_or_default()
}

#[test]
fn ws_pre_04_the_service_keeps_a_summary_file_of_its_states() {
    // WS-PRE-04: "The service writes `.qoob3d/summary.json` atomically
    // whenever part, check, job or load-error states change (at most twice
    // per second): {project, updated, parts: {current, outdated, failed,
    // never_built}, checks: {passed, failed, stale, never_run},
    // jobs_running, load_errors}". `load_errors` counts the files that do
    // not load, like the other counts.
    let p = Project::new("ws-pre-04", "[workers]\ncount = 2\n");
    p.write("parts/normal.rhai", NORMAL).write(
        "checks/normal.rhai",
        "check(\"normal_volume\", || {\n    \
         expect_near(part(\"Normal\").volume(), 6000, 0.001, \"volume\");\n});\n",
    );
    let s = Service::start(&p);
    let first = summary_until(&p, "/parts/never_built", &json!(1));
    assert_eq!(first["project"], json!("ws-pre-04"), "{first}");
    for (group, keys) in [
        ("parts", ["current", "outdated", "failed", "never_built"]),
        ("checks", ["passed", "failed", "stale", "never_run"]),
    ] {
        for key in keys {
            assert!(first[group][key].is_u64(), "{group}.{key} is a count: {first}");
        }
    }
    assert_eq!(first["checks"]["never_run"], json!(1), "{first}");
    assert_eq!(first["jobs_running"], json!(0), "{first}");
    assert_eq!(first["load_errors"], json!(0), "{first}");
    let updated = first["updated"].as_str().unwrap_or_default().to_owned();
    assert!(
        updated.len() == 24 && updated.ends_with('Z') && updated.as_bytes()[10] == b'T',
        "updated as YYYY-MM-DDTHH:MM:SS.mmmZ: {updated:?}"
    );

    s.post("/check", &json!({"names": null, "wait_s": WAIT_S})).ok();
    let checked = summary_until(&p, "/checks/passed", &json!(1));
    assert_eq!(checked["parts"]["current"], json!(1), "{checked}");
    assert_ne!(checked["updated"], first["updated"], "{checked}");

    // A file change with nobody asking: the part is outdated, its check stale.
    p.write("parts/normal.rhai", "part(\"Normal\", #{}, |deps| box(10, 20, 31));\n");
    let changed = summary_until(&p, "/parts/outdated", &json!(1));
    assert_eq!(changed["checks"]["stale"], json!(0), "the check read the old build: {changed}");
    p.write("parts/broken.rhai", PART_BROKEN);
    summary_until(&p, "/load_errors", &json!(1));
    std::fs::remove_file(p.path("parts/broken.rhai")).expect("remove");
    summary_until(&p, "/load_errors", &json!(0));

    // A running job, and at most two writes per second meanwhile.
    p.write("parts/slow.rhai", &slow_parts_counting(6_000_000));
    s.post("/build", &json!({"parts": null, "wait_s": 0})).ok();
    let mut seen: Vec<String> = Vec::new();
    let mut running = false;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let v = summary(&p).unwrap_or_default();
        running |= v["jobs_running"] == json!(1);
        let at = v["updated"].as_str().unwrap_or_default().to_owned();
        if seen.last() != Some(&at) {
            seen.push(at);
        }
        if running && v["jobs_running"] == json!(0) {
            break;
        }
        assert!(Instant::now() < deadline, "the build did not end: {v}");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(running, "the summary showed the running job");
    // `updated` is UTC with milliseconds: its seconds of the day.
    let seconds = |t: &str| -> f64 {
        let hms = &t[11..23];
        let h: f64 = hms[0..2].parse().expect("hours");
        let m: f64 = hms[3..5].parse().expect("minutes");
        let s: f64 = hms[6..].parse().expect("seconds");
        h * 3600.0 + m * 60.0 + s
    };
    for pair in seen.windows(2) {
        let gap = seconds(&pair[1]) - seconds(&pair[0]);
        assert!(gap >= 0.45 || gap < 0.0, "two writes {gap} s apart: {seen:?}");
    }
    assert!(seen.len() >= 2, "the running and the finished job were written: {seen:?}");
    drop(s);
    let last = summary(&p).expect("summary.json stays after shutdown for the overview");
    assert_eq!(last["jobs_running"], json!(0), "{last}");
}

/// Waits up to `within` for the service process of `s` to end.
fn service_exits(s: &mut Service, within: Duration) -> bool {
    let child = s.child.as_mut().expect("a spawned service");
    wait_until(within, || child.try_wait().is_ok_and(|status| status.is_some()))
}

#[test]
fn ws_pre_05_an_idle_service_stops_and_a_polling_client_keeps_it_alive() {
    // WS-PRE-05: "the service exits after `[service] idle_min` minutes
    // without requests and without jobs; it removes `service.json` as today.
    // A polling app keeps it alive." 0.01 min = 0.6 s.
    let p = Project::new("ws-pre-05", "[service]\nidle_min = 0.01\n[workers]\ncount = 1\n");
    p.write("parts/normal.rhai", NORMAL);
    let mut s = Service::start(&p);
    // Polled every 0.3 s for 3 s: alive throughout.
    let polled = Instant::now();
    while polled.elapsed() < Duration::from_secs(3) {
        s.status();
        std::thread::sleep(Duration::from_millis(300));
    }
    assert!(alive(s.pid), "a polled service stopped");
    // A job that runs longer than twice the idle time (the watcher looks
    // every idle time, so a wrong stop would come within two): alive while
    // it runs. Reading summary.json is no request (WS-PRE-04).
    p.write("parts/slow.rhai", &slow_parts_counting(15_000_000));
    s.post("/build", &json!({"parts": null, "wait_s": 0})).ok();
    let started = Instant::now();
    let mut seen_running = false;
    loop {
        let running = summary(&p).is_some_and(|v| v["jobs_running"] == json!(1));
        seen_running |= running;
        if seen_running && !running {
            break;
        }
        if !alive(s.pid) {
            // summary.json follows its counts up to 0.5 s late (WS-PRE-04),
            // so it may still show the job after it ended and the idle time
            // passed: whether the job was cut off, the summary written at
            // shutdown tells below.
            assert!(seen_running, "the service stopped before the job ran: {:?}", summary(&p));
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "the build did not end");
        std::thread::sleep(Duration::from_millis(50));
    }
    let ran = started.elapsed();
    assert!(
        ran > Duration::from_millis(1500),
        "the job ran longer than twice the idle time: {ran:?}"
    );
    // Without requests and jobs it stops, and removes service.json.
    assert!(service_exits(&mut s, Duration::from_secs(10)), "the idle service still runs");
    assert!(!p.path(".qoob3d/service.json").exists(), "service.json was left behind");
    // A service that stopped while the job ran cancelled it.
    let last = summary(&p).expect("summary.json written at shutdown");
    assert_eq!(last["parts"]["current"], json!(5), "the job was cut off: {last}");
}

/// A client that hangs with its connection open, in the middle of a large
/// answer, is given up: it does not keep the service alive.
#[test]
fn ws_pre_05_a_client_that_stops_reading_does_not_keep_the_service() {
    use std::io::{Read as _, Write as _};
    let p = Project::new("ws-pre-05-stalled", "[service]\nidle_min = 0.05\n[workers]\ncount = 1\n");
    p.write("parts/normal.rhai", NORMAL);
    let mut s = Service::start(&p);
    s.post("/build", &json!({"parts": null, "wait_s": 60})).ok();
    // The cached mesh, made larger than what the sockets buffer.
    let folder = std::fs::read_dir(p.path(".qoob3d/cache/Normal")).expect("the cache");
    let mesh = folder
        .filter_map(|e| Some(e.ok()?.path()))
        .find(|path| path.extension().is_some_and(|e| e == "qmsh"))
        .expect("the cached mesh");
    let file = std::fs::File::options().write(true).open(&mesh).expect("open the mesh");
    file.set_len(64 << 20).expect("a large mesh");
    let service: Value = serde_json::from_str(
        &std::fs::read_to_string(p.path(".qoob3d/service.json")).expect("service.json"),
    )
    .expect("json");
    let port = service["port"].as_u64().expect("port");
    let token = service["token"].as_str().expect("token");
    let mut stalled = std::net::TcpStream::connect(format!("127.0.0.1:{port}")).expect("connect");
    write!(
        stalled,
        "GET /mesh/Normal HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Qoob3d-Token: {token}\r\n\r\n"
    )
    .expect("ask");
    let mut head = [0; 12];
    stalled.read_exact(&mut head).expect("the answer begins");
    assert_eq!(&head, b"HTTP/1.1 200");
    // 10 s without progress, more than once while the last buffers fill.
    assert!(service_exits(&mut s, Duration::from_secs(60)), "the hanging client keeps it alive");
    drop(stalled);
}

/// A request that needs a worker but is no job (`/measure`) can wait for a
/// slot longer than the idle time: the service answers it before it stops.
#[test]
fn ws_pre_05_a_service_that_answers_a_request_is_not_idle() {
    let p = Project::new("ws-pre-05-answer", "[service]\nidle_min = 0.01\n[workers]\ncount = 1\n");
    p.write("parts/normal.rhai", NORMAL);
    let runtime = p.path("runtime");
    std::fs::create_dir_all(&runtime).expect("runtime folder");
    std::fs::write(runtime.join("budget.json"), r#"{"max_busy_workers": 1}"#).expect("budget");
    let mut s = service_sharing(&p, &runtime);
    s.post("/build", &json!({"parts": null, "wait_s": 60})).ok();
    // Another service holds the only slot for five times the idle time.
    let held = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(runtime.join("slot-0.lock"))
        .expect("the lock file");
    held.lock().expect("hold the slot");
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        held.unlock().expect("free the slot");
    });
    let answer = s.post("/measure", &json!({"a": "Normal"}));
    release.join().expect("the other service");
    answer.ok();
    assert!(service_exits(&mut s, Duration::from_secs(10)), "idle afterwards, it stops");
}

/// `qoob3d serve` of `p` with the runtime folder `runtime` (WS-PRE-06).
fn service_sharing(p: &Project, runtime: &std::path::Path) -> Service {
    let mut command = Command::new(BIN);
    command.arg("serve").arg(&p.dir).env("QOOB3D_RUNTIME_DIR", runtime);
    Service::start_with(p, &mut command)
}

/// `(workers busy, slots held, a job waits for a slot)` of a service.
fn slot_use(s: &Service) -> (u64, u64, bool) {
    let st = s.status();
    let waiting = st["jobs"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|j| j["state"] == "queued" && j["reason"] == json!("waiting for a worker slot"));
    let busy = st["workers"]["busy"].as_u64().unwrap_or_default();
    (busy, st["workers"]["slots"]["held"].as_u64().unwrap_or(u64::MAX), waiting)
}

/// Polls both services until their jobs are finished; at no poll do they
/// use more than one worker together. Returns whether `b` was seen waiting.
fn one_worker_between(a: &Service, b: &Service) -> bool {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut b_waited = false;
    loop {
        let (busy_a, held_a, _) = slot_use(a);
        let (busy_b, held_b, waiting_b) = slot_use(b);
        assert!(busy_a + busy_b <= 1, "{busy_a} + {busy_b} busy workers with a budget of 1");
        assert!(held_a + held_b <= 1, "{held_a} + {held_b} slots held with a budget of 1");
        b_waited |= waiting_b;
        let idle = |s: &Service| {
            let st = s.status();
            st["jobs"].as_array().into_iter().flatten().all(|j| {
                ["done", "failed", "cancelled"].contains(&j["state"].as_str().unwrap_or_default())
            })
        };
        if idle(a) && idle(b) {
            return b_waited;
        }
        assert!(Instant::now() < deadline, "the jobs did not finish");
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn ws_pre_06_two_services_share_one_worker_slot_and_a_dead_service_frees_its_own() {
    // WS-PRE-06: "at most `max_busy_workers` workers run jobs at the same
    // time across all project services of the user, coordinated by slot lock
    // files in a per-user runtime folder. A job waiting for a slot is
    // `queued` with the reason `waiting for a worker slot` in `/status`; a
    // crashed service frees its slots (the OS releases the locks)." The
    // budget comes from `budget.json` in that folder.
    let a = Project::new("ws-pre-06-a", "[workers]\ncount = 2\n");
    let b = Project::new("ws-pre-06-b", "[workers]\ncount = 2\n");
    let runtime = a.root.join("shared-runtime");
    std::fs::create_dir_all(&runtime).expect("runtime folder");
    std::fs::write(runtime.join("budget.json"), r#"{"max_busy_workers": 1}"#).expect("budget");
    a.write("parts/slow.rhai", &slow_parts_counting(6_000_000));
    b.write("parts/slow.rhai", &slow_parts_counting(6_000_000));
    let sa = service_sharing(&a, &runtime);
    let mut sb = service_sharing(&b, &runtime);
    for s in [&sa, &sb] {
        s.post("/discover", &json!({"files": null, "wait_s": 20})).ok();
        assert_eq!(s.status()["workers"]["slots"]["budget"], json!(1));
    }
    // A builds; B's build waits for the slot until A is done.
    sa.post("/build", &json!({"parts": null, "wait_s": 0})).ok();
    assert!(wait_until(Duration::from_secs(10), || slot_use(&sa).1 == 1), "A took no slot");
    sb.post("/build", &json!({"parts": null, "wait_s": 0})).ok();
    assert!(one_worker_between(&sa, &sb), "B's job was never shown waiting for a slot");
    for s in [&sa, &sb] {
        let st = s.status();
        assert!(states(&st).values().all(|v| v == "current"), "both built: {st}");
    }

    // A dies holding the slot: B gets it.
    a.write("parts/slow.rhai", &slow_parts_counting(6_000_001));
    b.write("parts/slow.rhai", &slow_parts_counting(6_000_001));
    for s in [&sa, &sb] {
        s.post("/discover", &json!({"files": null, "wait_s": 20})).ok();
    }
    sa.post("/build", &json!({"parts": null, "wait_s": 0})).ok();
    assert!(wait_until(Duration::from_secs(10), || slot_use(&sa).1 == 1), "A took no slot");
    sb.post("/build", &json!({"parts": null, "wait_s": 0})).ok();
    assert!(wait_until(Duration::from_secs(10), || slot_use(&sb).2), "B does not wait");
    kill(sa.pid, "KILL");
    let built = wait_until(Duration::from_secs(30), || {
        states(&sb.status()).values().all(|v| v == "current")
    });
    assert!(built, "B never got the slot of the dead service: {}", sb.status());
    assert!(sb.shutdown(), "B stops");
}

/// The nice value of process `pid`.
fn nice_of(pid: u32) -> i32 {
    let out = Command::new("ps").args(["-o", "ni=", "-p", &pid.to_string()]).output();
    let text = String::from_utf8_lossy(&out.expect("run ps").stdout).trim().to_owned();
    text.parse().unwrap_or_else(|e| panic!("nice of {pid}: {text:?} ({e})"))
}

#[test]
fn ws_pre_01_workers_run_at_a_lower_priority_than_their_service() {
    // WS-PRE-01 under load (ADR-0055): OCCT keeps every core busy during a
    // build; workers at nice 10 leave the CPU to the service, so `/status`
    // still answers at once.
    let p = Project::new("ws-pre-01-nice", "[workers]\ncount = 2\n");
    p.write("parts/normal.rhai", NORMAL);
    let s = Service::start(&p);
    let done = s.post("/build", &json!({"parts": null, "wait_s": WAIT_S})).envelope();
    assert_eq!(done["result"]["parts"]["Normal"]["state"], json!("built"), "{done}");
    let workers = workers_of(s.pid);
    assert!(!workers.is_empty(), "no warm workers after the build");
    assert_eq!(nice_of(s.pid), nice_of(std::process::id()), "the service keeps its priority");
    for worker in workers {
        assert_eq!(nice_of(worker), nice_of(std::process::id()) + 10, "worker {worker}");
    }
}

// ===========================================================================
// WS-PRE-07: a service never outlives its executable
// ===========================================================================

/// Puts a copy of the `qoob3d` under test at `path` the way a build or an
/// update does: a new file under the old name, written now. The bytes are
/// the same, so the kernel fingerprint and with it the cache keys stay.
fn install_program(path: &std::path::Path) {
    let new = path.with_extension("new");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create the program folder");
    std::fs::copy(BIN, &new).expect("copy qoob3d");
    let file = std::fs::File::options().write(true).open(&new).expect("open the copy");
    file.set_modified(std::time::SystemTime::now()).expect("set the modification time");
    drop(file);
    std::fs::rename(&new, path).expect("put the program in place");
}

/// The command that starts the service of `p` from `program`, as
/// `QOOB3D_SERVICE_CMD` would give it, with the runtime folder of the test
/// (`support::isolated`).
fn service_cmd(p: &Project, program: &std::path::Path) -> Vec<String> {
    let runtime = p.root.join("runtime");
    let script =
        format!("QOOB3D_RUNTIME_DIR='{}' exec '{}' \"$@\"", runtime.display(), program.display());
    vec!["/bin/sh".to_owned(), "-c".to_owned(), script, "sh".to_owned()]
}

#[test]
fn ws_pre_07_a_service_makes_room_when_its_executable_was_replaced() {
    // WS-PRE-07: "A service and its workers are one build. When another
    // file took the place of the executable, the service starts no worker
    // from it; it stops as soon as no job and no request runs, and the next
    // client starts the new program. The cache stays." The finding behind
    // it (2026-12-10): after a new build of qoob3d the running service went
    // on with workers of the new program; their cache keys carried another
    // kernel fingerprint, so every part was `outdated` right after its
    // build, no check ran and nothing could be saved.
    let p = Project::new("ws-pre-07", "[workers]\ncount = 1\n");
    p.write("parts/slow.rhai", &slow_parts_counting(15_000_000));
    let program = p.root.join("bin/qoob3d");
    install_program(&program);
    let mut command = Command::new(&program);
    support::isolated(&mut command, &p.dir).arg("serve").arg(&p.dir);
    let mut s = Service::start_with(&p, &mut command);
    s.wait_discovery();

    // The executable is replaced while a job runs: the job ends as it
    // would have, with the worker of the service's own build. The build
    // request waits for the job, since the service may stop right after
    // it; reading summary.json is no request (WS-PRE-04).
    let all = set(&["S1", "S2", "S3", "S4"]);
    let done = std::thread::scope(|scope| {
        let build = scope.spawn(|| s.build(None));
        let running = || summary(&p).is_some_and(|v| v["jobs_running"] == json!(1));
        assert!(wait_until(Duration::from_secs(20), running), "the build never ran");
        install_program(&program);
        build.join().expect("the build request")
    });
    assert_eq!(built_cached(&done), (all.clone(), set(&[])), "{done}\nlog:\n{}", s.log());
    let key = |part: &str| done["parts"][part]["key"].as_str().expect("key").to_owned();

    // Then it stops by itself and leaves nothing behind.
    let old = s.pid;
    assert!(
        service_exits(&mut s, Duration::from_secs(10)),
        "the service outlives its executable\nlog:\n{}",
        s.log()
    );
    assert!(!p.path(".qoob3d/service.json").exists(), "service.json was left behind");
    assert!(workers_of(old).is_empty(), "workers of the stopped service still run");

    // The next client starts the new program, and what was built stays.
    let project = client::ProjectDir::open(&p.dir).expect("project");
    client::Client::connect(&project, &service_cmd(&p, &program), START).expect("a new service");
    let next = Service::attach(&p);
    assert_ne!(next.pid, old, "a new service process");
    next.wait_discovery();
    let after = next.status();
    assert!(states(&after).values().all(|v| v == "current"), "the cache was lost: {after}");
    for part in ["S1", "S2", "S3", "S4"] {
        assert_eq!(key_of(&after, part), key(part), "key of {part}");
    }
    assert_eq!(built_cached(&next.build(None)), (set(&[]), all));
}

#[test]
fn ws_pre_07_a_client_starts_the_service_anew_when_it_stops_meanwhile() {
    // WS-PRE-07 on the client's side (and WS-PRE-03): a service that is
    // stopping still holds `service.lock` and no longer answers; a client
    // that connects then waits for it to go and starts the next one,
    // instead of reporting the gone service as busy. The stopping service
    // here is this test: its pid in `service.json`, the lock held, and a
    // port that accepts and never answers. After 1.5 s it is gone.
    let p = Project::new("ws-pre-07-client", "[workers]\ncount = 1\n");
    p.write("parts/normal.rhai", NORMAL);
    let data = p.path(".qoob3d");
    std::fs::create_dir_all(&data).expect("create .qoob3d");
    let lock = std::fs::File::create(data.join("service.lock")).expect("create service.lock");
    lock.lock().expect("hold service.lock");
    let silent = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind a port");
    let port = silent.local_addr().expect("address").port();
    let me = std::process::id();
    let service_file = data.join("service.json");
    let info = json!({"port": port, "pid": me, "token": "0".repeat(32)});
    std::fs::write(&service_file, info.to_string()).expect("write service.json");
    let stopping = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        std::fs::remove_file(&service_file).expect("remove service.json");
        drop(lock);
        drop(silent);
    });

    let project = client::ProjectDir::open(&p.dir).expect("project");
    let started = Instant::now();
    let connected = client::Client::connect(&project, &service_cmd(&p, BIN.as_ref()), START);
    let waited = started.elapsed();
    stopping.join().expect("the stopping service");
    let client = connected.unwrap_or_else(|e| panic!("no service after {waited:?}: {e:#}"));
    assert!(waited >= Duration::from_millis(1400), "connected to a stopping service: {waited:?}");
    let (_, pid) = service_json(&p.dir).expect("service.json of the new service");
    assert_ne!(pid, me, "a new service process");
    assert!(alive(pid), "the new service runs");
    client.status().expect("the new service answers");
}

#[test]
fn ws_pre_08_a_renamed_project_folder_gets_a_service_of_its_own() {
    // WS-PRE-08: "A service belongs to the folder it was started in. When
    // that folder is renamed or moved, the service answers no request any
    // more and stops, also with jobs running; the next client at the new
    // place starts a new one." The finding behind it (2026-12-11): the
    // folder of all projects was renamed; `service.json` moved along, so
    // every client at the new place went on talking to the old service,
    // which looked for the project at the old path. A restart of the app
    // did not help.
    let mut p = Project::new("ws-pre-08", "[workers]\ncount = 1\n");
    p.write("parts/normal.rhai", NORMAL);
    let mut s = Service::start(&p);
    s.wait_discovery();
    let built = s.build(None);
    assert_eq!(built_cached(&built), (set(&["Normal"]), set(&[])), "{built}");

    let old_dir = p.dir.clone();
    p.dir = p.root.join("renamed");
    std::fs::rename(&old_dir, &p.dir).expect("rename the project folder");
    // Asked at once, so this does not wait for the service to notice.
    let project = client::ProjectDir::open(&p.dir).expect("project");
    client::Client::connect(&project, &service_cmd(&p, BIN.as_ref()), START).expect("a service");
    let next = Service::attach(&p);
    assert_ne!(next.pid, s.pid, "the service of the old folder still answers");
    assert!(
        service_exits(&mut s, Duration::from_secs(10)),
        "the service of the old folder stays\nlog:\n{}",
        s.log()
    );

    // The project is whole at its new place, and nothing is at the old one.
    next.wait_discovery();
    let status = next.status();
    assert_eq!(states(&status).get("Normal").map(String::as_str), Some("current"), "{status}");
    assert_eq!(service_json(&p.dir).map(|(_, pid)| pid), Some(next.pid), "service.json");
    assert!(!old_dir.exists(), "the old folder came back");
}

#[test]
fn ws_pre_08_a_service_whose_folder_moved_stops_and_leaves_the_old_place_alone() {
    // WS-PRE-08: nobody asks the service here; and another folder took the
    // old name, whose files are not the service's to write or remove.
    let mut p = Project::new("ws-pre-08-alone", "[workers]\ncount = 1\n");
    p.write("parts/slow.rhai", &slow_parts_counting(15_000_000));
    let mut s = Service::start(&p);
    s.wait_discovery();
    s.request("POST", "/build", Some(&json!({"parts": null, "wait_s": 0})));

    let old_dir = p.dir.clone();
    p.dir = p.root.join("renamed");
    std::fs::rename(&old_dir, &p.dir).expect("rename the project folder");
    let other = old_dir.join(".qoob3d/service.json");
    std::fs::create_dir_all(old_dir.join(".qoob3d")).expect("another folder of the old name");
    std::fs::write(&other, "{}").expect("write its service.json");

    assert!(
        service_exits(&mut s, Duration::from_secs(10)),
        "the service stays although its folder moved\nlog:\n{}",
        s.log()
    );
    assert_eq!(std::fs::read_to_string(&other).expect("read it"), "{}", "service.json");
    assert!(!old_dir.join(".qoob3d/summary.json").exists(), "a summary at the old place");
    assert!(workers_of(s.pid).is_empty(), "workers of the stopped service still run");
}
