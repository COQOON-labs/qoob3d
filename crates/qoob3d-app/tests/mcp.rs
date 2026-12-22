//! The MCP server `qoob3d mcp [DIR]` over stdio against the real binary
//! (docs/requirements/agent.md §4.5 AG-MC-01..06 and the §7 acceptance;
//! §6.2 AG-TK-05..07: the agent binds parts and checks with `task_update`;
//! §6.7 AG-MC-13..16: the workspace server `qoob3d mcp --root <ROOT>`;
//! ADR-0054). Every test names its requirement IDs.
//!
//! Transport: one JSON-RPC 2.0 message per line on stdin/stdout. [`Mcp`]
//! reads stdout in a thread and waits for every answer with a timeout, so a
//! hanging server fails the test instead of blocking it. Every line that
//! arrives on stdout is checked to be a JSON-RPC message (AG-MC-01: nothing
//! but protocol messages on stdout).
//!
//! Expected numbers are derived by hand next to the assertions; tolerances:
//! `VOL` = 1e-6 relative for volumes of boxes and cylinders (as in the R1
//! kernel tests), `GAP` = 1e-4 mm for distances between cylinders (see there).
//!
//! Processes and folders: [`Mcp`] closes stdin and kills the server on drop;
//! `support::Project` stops the service the server started on demand and
//! removes the folder (see `common/agent.rs`).

#[path = "common/artifacts.rs"]
mod artifacts;
#[path = "common/inspect.rs"]
mod inspect;
#[path = "common/mcp.rs"]
mod mcp_client;
#[path = "common/agent.rs"]
mod support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use artifacts::{git, git_init, git_tracked, png_colors, png_size};
use inspect::assert_vec;
use mcp_client::{Mcp, Tool, VERSIONS, base64_decode, short};
use serde_json::{Value, json};
use support::{
    BIN, Project, Service, VOL, assert_rel, cli, service_json, stop_service, wait_until,
};

/// Smallest distance between a pin and its hole (coaxial cylinders): OCCT's
/// extrema search is good to about 1e-7 mm; 1e-4 mm is a thousandth of the
/// 0.1 mm error the acceptance test must detect.
const GAP: f64 = 1e-4;
/// Answers to protocol messages that start no work.
const QUICK: Duration = Duration::from_secs(30);
/// Answers to tool calls (service start, builds, renders on software Vulkan).
const TOOL: Duration = Duration::from_secs(120);
const CLI: Duration = Duration::from_secs(90);
const MIB: usize = 1024 * 1024;
/// The script API reference the binary must embed (AG-MC-05).
const SCRIPT_API: &str = include_str!("../../../docs/script-api.md");

// ===========================================================================
// MCP client (shared in common/mcp.rs)
// ===========================================================================

impl Mcp {
    /// `qoob3d mcp` in the project folder (AG-MC-01: DIR defaults to it).
    fn spawn_in_project(p: &Project) -> Self {
        Self::start(Command::new(BIN).arg("mcp").current_dir(&p.dir), p)
    }

    /// Closes stdin: the server must exit by itself and must not have
    /// written anything that was not read as an answer.
    fn finish(mut self) {
        drop(self.stdin.take());
        let child = &mut self.child;
        let exited =
            wait_until(Duration::from_secs(10), || child.try_wait().is_ok_and(|s| s.is_some()));
        assert!(exited, "the server does not exit when stdin closes; stderr:\n{}", self.stderr());
        let status = self.child.wait().expect("exit status");
        assert!(status.success(), "exit status {status}; stderr:\n{}", self.stderr());
        // The reader thread ends with the pipe: everything left is unexpected.
        let rest: Vec<String> = self.lines.iter().collect();
        assert!(rest.is_empty(), "unrequested output on stdout: {}", short(&rest.join("\n")));
    }
}

impl Tool {
    fn error_kind(&self) -> &str {
        self.envelope["error"]["kind"].as_str().unwrap_or_default()
    }
}

// ===========================================================================
// Test projects
// ===========================================================================

/// A = box(a_size, 10, 10) with a_size = 20 → 2000 mm³, x ∈ [−10, 10].
const PART_A: &str = "part(\"A\", #{}, |deps| box(value(\"a_size\"), 10, 10));\n";
/// B = A moved by 30 in x → x ∈ [20, 40]; gap to A = 20 − 10 = 10 mm.
const PART_B: &str = "part(\"B\", #{ depends: [\"A\"] }, |deps| deps[\"A\"].move(30, 0, 0));\n";
const VALUES: &str = "\
[a_size]
value = 20
source = \"test drawing\"
status = \"assumption\"
";
const CHECK_A: &str = "\
check(\"a_volume\", || {
    expect_near(part(\"A\").volume(), 2000, 0.001, \"volume of A\");
});
";

/// A task file as a human writes it (AG-TK-01) in `state`.
fn task_file(title: &str, state: &str) -> String {
    format!(
        "+++\ntitle = \"{title}\"\nkind = \"task\"\nstate = \"{state}\"\nparts = []\nchecks = []\n\
         created = \"2026-11-20\"\n+++\n\nThe words of the human.\n"
    )
}

/// A, B, a value, the check `a_volume` and the open task T-0001.
fn small_project(name: &str) -> Project {
    let p = Project::new(name, "");
    p.write("parts/a.rhai", PART_A)
        .write("parts/b.rhai", PART_B)
        .write("values/dims.toml", VALUES)
        .write("checks/geometry.rhai", CHECK_A)
        .write("tasks/0001-first.md", &task_file("First", "open"));
    p
}

// ===========================================================================
// AG-MC-01: protocol
// ===========================================================================

#[test]
fn ag_mc_01_initialize_answers_with_a_supported_protocol_version() {
    let p = small_project("mcp-init");
    // Each supported version is echoed; anything else gets the newest.
    let cases = [VERSIONS[0], VERSIONS[1], VERSIONS[2], "1999-01-01", "2099-12-31", ""];
    for client in cases {
        let mut mcp = Mcp::spawn(&p);
        let r = mcp.initialize(client);
        let expected = if VERSIONS.contains(&client) { client } else { "2025-06-18" };
        assert_eq!(r["protocolVersion"], json!(expected), "client {client:?}: {r}");
        assert!(r["capabilities"]["tools"].is_object(), "capability tools: {r}");
        assert!(r["capabilities"]["resources"].is_object(), "capability resources: {r}");
        assert_eq!(r["serverInfo"]["name"], json!("qoob3d"), "{r}");
        assert_eq!(r["serverInfo"]["version"], json!(env!("CARGO_PKG_VERSION")), "{r}");
        // instructions = the workflow guide (AG-MC-06), also served as a tool.
        let instructions = r["instructions"].as_str().unwrap_or_default().to_owned();
        assert!(!instructions.trim().is_empty(), "instructions: {r}");
        if client == VERSIONS[2] {
            let guide = mcp.call("guide", &json!({})).text();
            assert_eq!(instructions.trim(), guide.trim(), "instructions are the guide");
        }
        mcp.finish();
    }
}

#[test]
fn ag_mc_01_json_rpc_errors_notifications_and_clean_stdout() {
    let p = small_project("mcp-rpc");
    let mut mcp = Mcp::spawn_in_project(&p);
    mcp.initialize(VERSIONS[2]);

    // ping → empty result.
    assert_eq!(mcp.result("ping", &json!({})), json!({}));
    // Ids are echoed with their type; a request without params is fine.
    mcp.send(r#"{"jsonrpc":"2.0","id":"abc-1","method":"ping"}"#);
    let r = mcp.response(QUICK);
    assert_eq!((&r["id"], &r["result"]), (&json!("abc-1"), &json!({})), "{r}");

    // Unknown method → −32601 with the id of the request.
    let r = mcp.request("no/such/method", &json!({}), QUICK);
    assert_eq!(r["error"]["code"], json!(-32601), "{r}");
    assert!(r["error"]["message"].is_string(), "{r}");
    assert!(r.get("result").is_none(), "{r}");

    // Malformed JSON → −32700 with id null; the server keeps running.
    for garbage in ["{\"jsonrpc\": \"2.0\", \"id\": 7, \"method\": ", "not json at all", "[1, 2"] {
        mcp.send(garbage);
        let r = mcp.response(QUICK);
        assert_eq!(r["error"]["code"], json!(-32700), "{garbage:?}: {r}");
        assert!(r["id"].is_null(), "a parse error has id null: {r}");
    }

    // Notifications (no id) never get a response, known or unknown: the
    // next line on stdout is the answer to the ping after them.
    mcp.notify("notifications/initialized");
    mcp.notify("notifications/cancelled");
    mcp.notify("no/such/notification");
    assert_eq!(mcp.result("ping", &json!({})), json!({}), "only the ping is answered");

    // An unknown tool is an error of either layer and does not end the session.
    let params = json!({"name": "no_such_tool", "arguments": {}});
    let r = mcp.request("tools/call", &params, QUICK);
    assert!(r.get("error").is_some() || r["result"]["isError"] == json!(true), "{r}");
    // Missing required argument: the same.
    let r = mcp.request("tools/call", &json!({"name": "task_get", "arguments": {}}), TOOL);
    assert!(r.get("error").is_some() || r["result"]["isError"] == json!(true), "{r}");

    // DIR defaults to the working directory: the status is this project's.
    let st = mcp.call("project_status", &json!({}));
    assert_eq!(st.ok()["project"], json!("mcp-rpc"), "{}", st.envelope);
    // Every line so far was a JSON-RPC message (checked in `recv`), also
    // with a service started on demand; nothing follows after stdin closes.
    mcp.finish();
}

// ===========================================================================
// AG-MC-02: tools
// ===========================================================================

/// `(name, arguments, required arguments)` exactly as AG-MC-02 lists them
/// (`x?` = optional).
const TOOLS: [(&str, &[&str], &[&str]); 29] = [
    ("project_status", &[], &[]),
    ("guide", &[], &[]),
    ("api_reference", &["search"], &[]),
    ("task_list", &["state"], &[]),
    ("task_get", &["id"], &["id"]),
    ("task_create", &["title", "kind", "body", "parts", "checks"], &["title"]),
    // AG-TK-05: `task_update` accepts `parts` and `checks`.
    ("task_update", &["id", "state", "note", "parts", "checks"], &["id"]),
    ("file_list", &["dir"], &[]),
    ("file_read", &["path"], &["path"]),
    ("file_write", &["path", "content"], &["path", "content"]),
    // AG-MC-26: several files in one call.
    ("files_write", &["files"], &["files"]),
    ("build", &["parts", "wait_s"], &[]),
    ("job", &["id", "cancel"], &["id"]),
    ("run_script", &["source", "wait_s"], &["source"]),
    ("measure", &["a", "b"], &["a"]),
    // AG-SV-12: every pair of parts that shares volume.
    ("overlaps", &["parts", "min_mm3", "min_mm"], &[]),
    ("check", &["names", "wait_s"], &[]),
    // AG-MC-09: `render` accepts `views` (2 to 6 named views, contact sheet).
    // AG-MC-12: `render` takes a throwaway script (`source`) and a `region`.
    // AG-MC-17..19: a photo `camera`, a `section` and `thin_mm`.
    // AG-MC-22, AG-MC-23: `background`, `style` with `edge_color`, `underlay` with `opacity`.
    // AG-SC-40: `thin_edge_mm`, the strip beside sharp edges that is not measured.
    // AG-MC-28: `print_surfaces`, the faces coloured by how they print.
    (
        "render",
        &[
            "view",
            "views",
            "parts",
            "source",
            "region",
            "camera",
            "section",
            "thin_mm",
            "thin_edge_mm",
            "print_surfaces",
            "background",
            "style",
            "edge_color",
            "underlay",
            "opacity",
            "width",
            "height",
            "crop",
        ],
        &[],
    ),
    // AG-MC-29: the separate bodies of every part.
    ("bodies", &["parts", "source", "max_bodies"], &[]),
    // AG-MC-27: how the parts print in their poses.
    ("print_report", &["parts", "source", "rotate", "layer_mm", "overhang_deg", "step_mm"], &[]),
    // AG-MC-31: the poses a part could print in, best first.
    (
        "pose_candidates",
        &[
            "parts",
            "source",
            "layer_mm",
            "overhang_deg",
            "step_mm",
            "printer",
            "max",
            "picture",
            "view",
        ],
        &[],
    ),
    // AG-SV-09: `export` writes a kit into one file.
    // AG-SV-10: and a slicer project with plates and filaments.
    (
        "export",
        &["parts", "format", "from_kit", "kit", "bed_mm", "project", "multicolor", "printer"],
        &["format"],
    ),
    ("values", &[], &[]),
    ("save_state", &["message"], &["message"]),
    // AG-MC-20, AG-MC-21: the camera of a photo.
    ("photo_info", &["path"], &["path"]),
    // AG-MC-32: and its fine adjustment with lines, a start camera and k1.
    (
        "camera_solve",
        &["width", "height", "points", "lines", "start", "solve_k1", "focal_mm", "fov_deg"],
        &["width", "height"],
    ),
    // AG-MC-25: the visible edges of the model in the pixels of a photo camera.
    (
        "camera_edges",
        &[
            "camera",
            "width",
            "height",
            "parts",
            "source",
            "kinds",
            "min_px",
            "max_lines",
            "crease_deg",
            "model_points",
        ],
        &["camera"],
    ),
    // AG-MC-33: the fit sample.
    ("fit_sample", &["pin_d", "depth", "clearances", "labels"], &[]),
    // AG-KT-02: a kit of single-colour pieces as a whole.
    (
        "kit_report",
        &[
            "kit",
            "parts",
            "printer",
            "layer_mm",
            "overhang_deg",
            "step_mm",
            "multicolor",
            "overlaps",
            "slots",
        ],
        &[],
    ),
];

fn string_set(v: &Value) -> BTreeSet<String> {
    v.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_owned)).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn ag_mc_02_tools_list_names_exactly_the_tools_with_described_schemas() {
    let p = small_project("mcp-tools-list");
    let mut mcp = Mcp::open(&p);
    let listed = mcp.result("tools/list", &json!({}))["tools"].clone();
    let names: Vec<&str> =
        listed.as_array().into_iter().flatten().filter_map(|t| t["name"].as_str()).collect();
    let expected: BTreeSet<&str> = TOOLS.iter().map(|t| t.0).collect();
    assert_eq!(names.iter().copied().collect::<BTreeSet<_>>(), expected);
    assert_eq!(names.len(), TOOLS.len(), "no tool is listed twice: {names:?}");

    for (name, arguments, required) in TOOLS {
        let tool = listed.as_array().into_iter().flatten().find(|t| t["name"] == json!(name));
        let tool = tool.unwrap_or_else(|| panic!("{name} not listed"));
        let description = tool["description"].as_str().unwrap_or_default();
        assert!(description.trim().len() >= 10, "{name}: description {description:?}");
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], json!("object"), "{name}: {schema}");
        // Exactly the arguments of the requirement: no hidden `role` on
        // task_update, nothing an agent has to guess.
        let properties: BTreeSet<String> = schema["properties"]
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        assert_eq!(properties, set(arguments), "{name}: arguments");
        assert_eq!(string_set(&schema["required"]), set(required), "{name}: required");
        for argument in arguments {
            let property = &schema["properties"][argument];
            assert!(property.is_object(), "{name}.{argument}: {property}");
            let text = property["description"].as_str().unwrap_or_default();
            assert!(!text.trim().is_empty(), "{name}.{argument}: description: {property}");
        }
    }
    // AG-MC-02: the agent can never set done or rejected; the schema must
    // not offer them.
    let update =
        listed.as_array().into_iter().flatten().find(|t| t["name"] == json!("task_update"));
    let offered =
        string_set(&update.expect("task_update")["inputSchema"]["properties"]["state"]["enum"]);
    assert!(!offered.contains("done") && !offered.contains("rejected"), "{offered:?}");
    mcp.finish();
}

/// A misnamed argument used to be dropped: `pose_candidates {part: "B"}`
/// ranked all parts as if none had been asked for.
#[test]
fn ag_mc_02_an_unknown_argument_is_refused_with_the_known_ones() {
    let p = small_project("mcp-unknown-argument");
    let mut mcp = Mcp::open(&p);
    let ranked = mcp.call("pose_candidates", &json!({"part": "B"}));
    ranked.refused(&["pose_candidates", "\\\"part\\\"", "parts", "source"], "part for parts");
    assert_eq!(ranked.error_kind(), "bad_request", "{}", ranked.envelope);

    // Every tool refuses, and its schema says so beforehand. The unknown
    // name comes before a missing one: it is mostly the reason for it.
    let listed = mcp.result("tools/list", &json!({}))["tools"].clone();
    for tool in listed.as_array().into_iter().flatten() {
        let name = tool["name"].as_str().unwrap_or_default();
        let closed = &tool["inputSchema"]["additionalProperties"];
        assert_eq!(closed, &json!(false), "{name}: {closed}");
        let answer = mcp.call(name, &json!({"no_such_argument": 1}));
        answer.refused(&[name, "no_such_argument"], name);
        assert_eq!(answer.error_kind(), "bad_request", "{}", answer.envelope);
    }
    mcp.finish();
}

#[test]
fn ag_mc_02_every_tool_answers_with_the_envelope() {
    let p = small_project("mcp-tools");
    git_init(&p.dir);
    // AG-MC-01: a running service is used, not replaced.
    let s = Service::start(&p);
    // Discovery runs in a worker (ADR-0055): project_status lists A and B
    // only once it has seen their files.
    s.wait_discovery();
    let running = service_json(&p.dir);
    let mut mcp = Mcp::open(&p);
    call_information_tools(&mut mcp);
    call_file_and_task_tools(&mut mcp, &p);
    call_build_tools(&mut mcp, &p);
    call_output_tools(&mut mcp, &p);

    let called: BTreeSet<&str> = mcp.called.iter().map(String::as_str).collect();
    assert_eq!(called, TOOLS.iter().map(|t| t.0).collect(), "every tool was called");
    assert_eq!(service_json(&p.dir), running, "the server used the running service");
    // The tools work on the service's state: HTTP sees what MCP built.
    let st = s.request("GET", "/status", None).ok();
    let parts = st["parts"].as_array().cloned().unwrap_or_default();
    assert_eq!(parts.len(), 3, "A, B and the part written over MCP: {st}");
    assert!(parts.iter().all(|part| part["state"] == json!("current")), "{st}");
    mcp.finish();
}

fn call_information_tools(mcp: &mut Mcp) {
    let st = mcp.call("project_status", &json!({}));
    assert_eq!(st.ok()["project"], json!("mcp-tools"));
    let parts = st.ok()["parts"].as_array().cloned().unwrap_or_default();
    let names: BTreeSet<String> =
        parts.iter().filter_map(|p| p["name"].as_str().map(str::to_owned)).collect();
    assert_eq!(names, set(&["A", "B"]), "{}", st.envelope);
    assert!(st.ok()["checks"].is_array(), "status lists the checks: {}", st.envelope);

    assert!(!mcp.call("guide", &json!({})).text().trim().is_empty());
    assert!(mcp.call("api_reference", &json!({})).text().contains("# Script API reference"));

    // All values plus the assumptions: a_size is an assumption (VALUES).
    let values = mcp.call("values", &json!({}));
    let v = &values.ok()["values"][0];
    assert_eq!(
        (&v["id"], v["value"].as_f64()),
        (&json!("a_size"), Some(20.0)),
        "{}",
        values.envelope
    );
    assert_eq!((&v["source"], &v["status"]), (&json!("test drawing"), &json!("assumption")));
    assert_eq!(values.ok()["assumptions"], json!(["a_size"]), "{}", values.envelope);
}

fn call_file_and_task_tools(mcp: &mut Mcp, p: &Project) {
    let list = mcp.call("file_list", &json!({}));
    assert!(string_set(&list.ok()["files"]).contains("parts/a.rhai"), "{}", list.envelope);
    put_photos(p);
    let photo = mcp.call("photo_info", &json!({"path": "lib/photos/upright.jpg"}));
    assert_eq!(photo.ok()["focal_35mm"], json!(26.0), "{}", photo.envelope);
    let solved = mcp.call("camera_solve", &solve_arguments(&MARKS, &json!({"fov_deg": FOV})));
    assert!(solved.ok()["camera"]["eye"].is_array(), "{}", solved.envelope);
    let read = mcp.call("file_read", &json!({"path": "parts/a.rhai"}));
    assert_eq!(read.ok()["content"], json!(PART_A));
    // C = box(4, 4, 4) = 64 mm³.
    let part_c = "part(\"C\", #{}, |deps| box(4, 4, 4));\n";
    mcp.call("file_write", &json!({"path": "parts/c.rhai", "content": part_c})).ok();
    assert_eq!(p.read("parts/c.rhai"), part_c);
    let two = json!({"files": [{"path": "lib/notes.md", "content": "# Notes\n"},
        {"path": "parts/c.rhai", "content": part_c}]});
    let both = mcp.call("files_write", &two);
    assert_eq!(
        both.ok()["files"][1]["declared"]["parts"][0]["name"],
        json!("C"),
        "{}",
        both.envelope
    );
    assert_eq!(p.read("lib/notes.md"), "# Notes\n");

    let list = mcp.call("task_list", &json!({}));
    assert_eq!(list.ok().as_array().map(Vec::len), Some(1), "{}", list.envelope);
    assert_eq!(list.ok()[0]["id"], json!("T-0001"));
    let done = mcp.call("task_list", &json!({"state": "done"}));
    assert_eq!(done.ok(), &json!([]), "state filters the list");
    let open = mcp.call("task_list", &json!({"state": "open"}));
    assert_eq!(open.ok().as_array().map(Vec::len), Some(1));
    let shown = mcp.call("task_get", &json!({"id": "T-0001"}));
    assert!(shown.ok()["body"].as_str().is_some_and(|b| b.contains("The words of the human.")));
    assert!(shown.ok()["log"].is_array(), "{}", shown.envelope);
    mcp.call("task_get", &json!({"id": "T-0404"})).refused(&["T-0404"], "an unknown task");

    let args = json!({"title": "Second task", "kind": "idea", "body": "From the agent.",
        "parts": ["A"], "checks": ["a_volume"]});
    let created = mcp.call("task_create", &args);
    let t = created.ok();
    assert_eq!(
        (&t["id"], &t["kind"], &t["state"]),
        (&json!("T-0002"), &json!("idea"), &json!("open"))
    );
    assert_eq!(t["file"], json!("tasks/0002-second-task.md"), "{t}");
    assert!(p.read("tasks/0002-second-task.md").contains("From the agent."));

    // task_update acts as the agent: the log line says so, in the form
    // `<old> -> <new>: <note>` (AG-TK-07).
    let args = json!({"id": "T-0002", "state": "in_progress", "note": "taking it"});
    assert_eq!(mcp.call("task_update", &args).ok()["state"], json!("in_progress"));
    let file = p.read("tasks/0002-second-task.md");
    assert!(file.contains("state = \"in_progress\""), "{file}");
    let line = " agent: open -> in_progress: taking it";
    assert!(file.lines().any(|l| l.starts_with("- ") && l.ends_with(line)), "{file}");
}

fn call_build_tools(mcp: &mut Mcp, p: &Project) {
    // wait_s = 0 on unbuilt parts answers with a job (§3.1); `job` polls it.
    let started = mcp.call("build", &json!({"wait_s": 0}));
    let id = started.ok()["job"].clone();
    assert!(id.is_u64() || id.is_string(), "a job id: {}", started.envelope);
    let mut job = Value::Null;
    let finished = wait_until(Duration::from_secs(60), || {
        job = mcp.call("job", &json!({"id": id})).ok().clone();
        ["done", "failed", "cancelled"].contains(&job["state"].as_str().unwrap_or_default())
    });
    assert!(finished && job["state"] == json!("done"), "{job}");
    assert_eq!(string_set(&job["result"]["built"]), set(&["A", "B", "C"]), "{job}");
    mcp.call("job", &json!({"id": 999_999_999})).refused(&[], "an unknown job");

    // Everything is cached now; A = box(20, 10, 10) = 2000 mm³.
    let built = mcp.call("build", &json!({"parts": ["A"], "wait_s": 60}));
    assert_eq!(built.ok()["parts"]["A"]["state"], json!("cached"), "{}", built.envelope);
    assert_rel(&built.ok()["parts"]["A"]["volume"], 2000.0, VOL, "volume of A");
    assert!(p.path(".qoob3d/cache/A").is_dir(), "the cache of the project was used");

    let source = "show(part(\"A\").move(0, 0, 5), \"lifted\");\nprint(\"hi\");\n";
    let run = mcp.call("run_script", &json!({"source": source, "wait_s": 60}));
    assert_eq!(run.ok()["printed"], json!(["hi"]), "{}", run.envelope);
    let shape = &run.ok()["shapes"][0];
    assert_eq!(shape["name"], json!("lifted"));
    assert_rel(&shape["volume"], 2000.0, VOL, "volume of the lifted A");
    // A lifted by 5: centre of the box at z = 5 + 5.
    assert_vec(&shape["center"], [0.0, 0.0, 10.0], 1e-6, "centre of the lifted A");
    let bad = mcp.call("run_script", &json!({"source": "box(0, 1, 1);"}));
    bad.refused(&[], "a failing script");
    assert_eq!((bad.error_kind(), bad.envelope["error"]["line"].as_u64()), ("script", Some(1)));

    // A ends at x = 10, B starts at x = 20.
    let m = mcp.call("measure", &json!({"a": "A", "b": "B"}));
    assert_rel(&m.ok()["volume"], 2000.0, VOL, "volume of A");
    assert_rel(&m.ok()["distance"], 10.0, 1e-6, "distance A to B");
    assert_eq!(m.ok()["common_volume"].as_f64(), Some(0.0), "{}", m.envelope);
    let single = mcp.call("measure", &json!({"a": "C"}));
    assert_rel(&single.ok()["volume"], 64.0, VOL, "volume of C");
    mcp.call("measure", &json!({"a": "Nope"})).refused(&["Nope"], "an unknown part");
    // B stands apart; C (4 x 4 x 4 at the origin) is inside A.
    let shared = mcp.call("overlaps", &json!({}));
    assert_eq!(shared.ok()["parts"], json!(["A", "B", "C"]), "{}", shared.envelope);
    let found = &shared.ok()["overlaps"];
    assert_eq!(found.as_array().map(Vec::len), Some(1), "{}", shared.envelope);
    assert_eq!((&found[0]["a"], &found[0]["b"]), (&json!("A"), &json!("C")), "{found}");
    assert_rel(&found[0]["volume_mm3"], 64.0, VOL, "all of C");

    let checked = mcp.call("check", &json!({"wait_s": 60}));
    let r = checked.ok();
    assert_eq!((r["passed"].as_u64(), r["failed"].as_u64()), (Some(1), Some(0)), "{r}");
    let named = mcp.call("check", &json!({"names": ["a_volume"]}));
    assert_eq!(named.ok()["checks"][0]["state"], json!("passed"), "{}", named.envelope);
}

fn call_output_tools(mcp: &mut Mcp, p: &Project) {
    let render =
        mcp.call("render", &json!({"view": "top", "parts": ["A"], "width": 160, "height": 120}));
    assert!(render.ok()["path"].is_string(), "{}", render.envelope);

    // A = box 20 x 10 x 10 seen from the front: the outline of its face.
    let camera = json!({"eye": [0, -200, 5], "target": [0, 0, 5], "fov_deg": 30});
    let edges = mcp.call("camera_edges", &json!({"camera": camera, "parts": ["A"]}));
    assert_eq!(edges.ok()["lines"].as_array().map(Vec::len), Some(1), "{}", edges.envelope);
    assert_eq!(edges.ok()["lines"][0]["part"], json!("A"), "{}", edges.envelope);

    let bodies = mcp.call("bodies", &json!({"parts": ["A"]}));
    assert_eq!(bodies.ok()["parts"][0]["bodies"], json!(1), "{}", bodies.envelope);

    // A lies on its 20 x 10 face.
    let report = mcp.call("print_report", &json!({"parts": ["A"]}));
    assert_eq!(report.ok()["parts"][0]["surface"]["bed_mm2"], json!(200.0), "{}", report.envelope);
    let poses = mcp.call("pose_candidates", &json!({"parts": ["A"], "max": 1}));
    assert_eq!(poses.ok()["parts"][0]["candidates"][0]["rank"], json!(1), "{}", poses.envelope);
    // A refusal is an envelope too; the project keeps its parts.
    let fit = mcp.call("fit_sample", &json!({"pin_d": 0}));
    assert_eq!(fit.error_kind(), "bad_request", "{}", fit.envelope);
    let kit = mcp.call("kit_report", &json!({"kit": 3}));
    assert_eq!(kit.error_kind(), "bad_request", "{}", kit.envelope);

    let export = mcp.call("export", &json!({"parts": ["A"], "format": "stl"}));
    export.ok();
    // Binary STL: 80 bytes header, u32 triangle count n, 50 bytes per
    // triangle; a box has at least 12 triangles.
    let stl = std::fs::read(p.path("out/A.stl")).expect("out/A.stl");
    assert!(stl.len() >= 84, "STL shorter than its header");
    let n = u32::from_le_bytes([stl[80], stl[81], stl[82], stl[83]]) as usize;
    assert!(
        n >= 12 && stl.len() == 84 + 50 * n,
        "binary STL with {n} triangles, {} bytes",
        stl.len()
    );
    mcp.call("export", &json!({"parts": ["A"], "format": "obj"})).refused(&[], "an unknown format");

    // All checks are green: save_state commits.
    let saved = mcp.call("save_state", &json!({"message": "All tools called"}));
    let commit = saved.ok()["commit"].as_str().unwrap_or_default().to_owned();
    let head = git(&p.dir, &["rev-parse", "HEAD"]).expect("a commit exists");
    assert!(commit.len() >= 7 && head.starts_with(&commit), "commit {commit:?} is HEAD {head}");
    assert_eq!(git(&p.dir, &["log", "-1", "--format=%s"]).as_deref(), Ok("All tools called"));
}

/// Calls `task_update` and expects a refusal on either protocol layer.
fn update_must_fail(mcp: &mut Mcp, arguments: &Value) {
    let params = json!({"name": "task_update", "arguments": arguments});
    let r = mcp.request("tools/call", &params, TOOL);
    assert!(
        r.get("error").is_some() || r["result"]["isError"] == json!(true),
        "task_update {arguments} must be refused: {r}"
    );
}

#[test]
fn ag_mc_02_task_update_can_never_set_done_or_rejected() {
    // One task in every state; ADR-0054: `done` is never set over MCP.
    let from = ["open", "in_progress", "blocked", "review", "done", "rejected"];
    let p = Project::new("mcp-roles", "");
    let files: Vec<String> = (1..=from.len()).map(|n| format!("tasks/{n:04}-state.md")).collect();
    for (file, state) in files.iter().zip(from) {
        p.write(file, &task_file("State", state));
    }
    let mut mcp = Mcp::open(&p);
    for (n, (file, state)) in files.iter().zip(from).enumerate() {
        let id = format!("T-{:04}", n + 1);
        let before = p.read(file);
        for target in ["done", "rejected"] {
            if target == state {
                continue;
            }
            let plain =
                mcp.call("task_update", &json!({"id": id, "state": target, "note": "sure"}));
            plain.refused(&[id.as_str(), target], &format!("{state} → {target} over MCP"));
            // Claiming to be the human does not help.
            update_must_fail(&mut mcp, &json!({"id": id, "state": target, "role": "human"}));
            update_must_fail(
                &mut mcp,
                &json!({"id": id, "state": target, "role": "human", "note": "n"}),
            );
            assert_eq!(p.read(file), before, "{file} changed by a refused update");
        }
        // The human's decisions are final for the agent.
        if ["done", "rejected"].contains(&state) {
            mcp.call("task_update", &json!({"id": id, "state": "in_progress"}))
                .refused(&[id.as_str()], "reopening a decided task over MCP");
            assert_eq!(p.read(file), before);
        }
    }
    // What the agent may do still works: open → in_progress, review → in_progress.
    for id in ["T-0001", "T-0004"] {
        let moved = mcp.call("task_update", &json!({"id": id, "state": "in_progress"}));
        assert_eq!(moved.ok()["state"], json!("in_progress"), "{}", moved.envelope);
    }
    assert!(p.read(&files[0]).contains("state = \"in_progress\""));
    mcp.finish();
}

#[test]
fn ag_tk_05_task_update_binds_parts_and_checks_while_open_or_in_progress() {
    // AG-TK-05: "MCP `task_update` accept[s] `parts` and `checks` (replace
    // the lists …)" while the task is `open` or `in_progress`. One task in
    // every state, written by the human without any binding.
    let from = ["open", "in_progress", "blocked", "review", "done", "rejected"];
    let p = Project::new("mcp-bind", "");
    let files: Vec<String> = (1..=from.len()).map(|n| format!("tasks/{n:04}-state.md")).collect();
    for (file, state) in files.iter().zip(from) {
        p.write(file, &task_file("State", state));
    }
    let mut mcp = Mcp::open(&p);
    for (n, (file, state)) in files.iter().zip(from).enumerate() {
        let id = format!("T-{:04}", n + 1);
        let before = p.read(file);
        // Unknown names are accepted at binding time (they fail the gate later).
        let args = json!({"id": id, "parts": ["Hook", "Crane column"], "checks": ["load"]});
        let bound = mcp.call("task_update", &args);
        if ["open", "in_progress"].contains(&state) {
            let t = bound.ok();
            assert_eq!(t["parts"], json!(["Hook", "Crane column"]), "{state}: {t}");
            assert_eq!(t["checks"], json!(["load"]), "{state}: {t}");
            assert_eq!(t["state"], json!(state), "binding is no state change: {t}");
            let shown = mcp.call("task_get", &json!({"id": id}));
            assert_eq!(shown.ok()["parts"], json!(["Hook", "Crane column"]), "{state}");
            assert_eq!(shown.ok()["checks"], json!(["load"]), "{state}");
            // The human's words stay.
            let file = p.read(file);
            assert!(file.contains("\n\nThe words of the human.\n"), "{file}");
            assert!(file.contains("title = \"State\"\nkind = \"task\""), "{file}");
        } else {
            bound.refused(&[id.as_str(), state], &format!("binding in state {state}"));
            assert_eq!(p.read(file), before, "{file} changed by a refused binding");
        }
    }
    // Replace, not merge; one list alone leaves the other; an empty list clears.
    let t = mcp.call("task_update", &json!({"id": "T-0001", "parts": ["Plate"]})).ok().clone();
    assert_eq!((&t["parts"], &t["checks"]), (&json!(["Plate"]), &json!(["load"])), "{t}");
    let t = mcp.call("task_update", &json!({"id": "T-0001", "checks": []})).ok().clone();
    assert_eq!((&t["parts"], &t["checks"]), (&json!(["Plate"]), &json!([])), "{t}");
    // Binding and taking the task in one call.
    let args = json!({"id": "T-0001", "state": "in_progress", "checks": ["fit"], "note": "mine"});
    let t = mcp.call("task_update", &args).ok().clone();
    assert_eq!((&t["state"], &t["checks"]), (&json!("in_progress"), &json!(["fit"])), "{t}");
    // Wrong types are refused, nothing is bound.
    update_must_fail(&mut mcp, &json!({"id": "T-0002", "parts": "Hook"}));
    update_must_fail(&mut mcp, &json!({"id": "T-0002", "checks": [1, 2]}));
    let shown = mcp.call("task_get", &json!({"id": "T-0002"}));
    assert_eq!(shown.ok()["parts"], json!(["Hook", "Crane column"]));
    mcp.finish();
}

#[test]
fn ag_mc_02_api_reference_whole_or_searched_sections() {
    let p = small_project("mcp-reference");
    let mut mcp = Mcp::open(&p);
    // Without search: the whole docs/script-api.md, embedded in the binary.
    let whole = mcp.call("api_reference", &json!({})).text();
    assert_eq!(whole.trim(), SCRIPT_API.trim(), "the reference is docs/script-api.md");

    // Heading match: the section of `fillet`, not unrelated solids.
    let fillet = mcp.call("api_reference", &json!({"search": "fillet"})).text();
    assert!(fillet.contains("### `fillet(s, edges, r) -> Shape`"), "{}", short(&fillet));
    assert!(fillet.contains("Rounds the selected edges"), "sections come with their text");
    assert!(
        fillet.contains("show(fillet(b, all_edges(b), 2), \"rounded\");"),
        "and their examples"
    );
    assert!(
        !fillet.contains("### `torus(") && !fillet.contains("### `sphere("),
        "only matching sections"
    );
    assert!(fillet.len() < whole.len() / 2, "a search returns less than the whole reference");
    // Case-insensitive.
    let upper = mcp.call("api_reference", &json!({"search": "FILLET"})).text();
    assert_eq!(upper, fillet, "the search ignores case");

    // Text match: "Stadium" occurs only in the text of `slot`, not in a heading.
    assert_eq!(SCRIPT_API.matches("tadium").count(), 1, "the reference changed: adjust this test");
    let slot = mcp.call("api_reference", &json!({"search": "stadium"})).text();
    assert!(slot.contains("`slot(l, w) -> Profile`"), "{}", short(&slot));
    assert!(slot.contains("Stadium (oblong hole)"), "{}", short(&slot));
    assert!(!slot.contains("### `torus(") && !slot.contains("### `fillet("), "{}", short(&slot));

    // The FDM helpers an agent needs for the acceptance task are findable.
    let hole = mcp.call("api_reference", &json!({"search": "clearance"})).text();
    assert!(hole.contains("### `hole(d, l, clearance) -> Shape`"), "{}", short(&hole));

    // No match: not the whole reference.
    let none = mcp.call("api_reference", &json!({"search": "zzz-no-such-function"}));
    if none.envelope["ok"] == json!(true) {
        assert!(!none.text().contains("### `box("), "no match must not return everything");
    }
    mcp.finish();
}

// ===========================================================================
// §3.1: file_write reports what the written file declares (ADR-0055)
// ===========================================================================

/// Names in a list of declarations: `[{name, …}]` or plain strings.
fn declared_names(list: &Value) -> BTreeSet<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e["name"].as_str().or_else(|| e.as_str()).map(str::to_owned))
        .collect()
}

/// `file_write`; the result of the successful write.
fn written(mcp: &mut Mcp, path: &str, content: &str) -> Value {
    mcp.call("file_write", &json!({"path": path, "content": content})).ok().clone()
}

/// The load error names `file` and line `line`.
fn names_file_and_line(error: &Value, file: &str, line: u64) -> bool {
    let text = error.to_string();
    let line_named = error["line"].as_u64() == Some(line) || text.contains(&format!("line {line}"));
    text.contains(file) && line_named
}

#[test]
fn file_write_answers_with_the_declarations_or_the_load_error_of_the_file() {
    // §3.1: "The MCP `file_write` of a part, check or `lib/` file uses
    // [`/discover`] and answers `declared: {parts, checks}` or `load_error`
    // (a `lib/` file: `load_errors`)". The agent learns at once whether the
    // file it wrote loads, without a status call.
    let p = small_project("mcp-declared");
    let mut mcp = Mcp::open(&p);

    // A part file with two parts.
    let two = "part(\"C1\", #{}, |deps| box(4, 4, 4));\n\
               part(\"C2\", #{ depends: [\"C1\"] }, |deps| deps[\"C1\"].move(0, 0, 4));\n";
    let r = written(&mut mcp, "parts/c.rhai", two);
    assert_eq!(declared_names(&r["declared"]["parts"]), set(&["C1", "C2"]), "{r}");
    assert!(declared_names(&r["declared"]["checks"]).is_empty(), "{r}");
    assert!(r.get("load_error").is_none_or(Value::is_null), "{r}");
    assert!(r.get("note").is_none_or(Value::is_null), "a part file needs no note: {r}");

    // A broken part file: line 2 lacks the closing parenthesis of `part(`.
    let broken = "// broken\npart(\"Broken\", #{}, |deps| box(1, 1, 1);\n";
    let r = written(&mut mcp, "parts/broken.rhai", broken);
    assert!(names_file_and_line(&r["load_error"], "parts/broken.rhai", 2), "{r}");
    assert!(r.get("declared").is_none_or(Value::is_null), "a broken file declares nothing: {r}");
    assert_eq!(p.read("parts/broken.rhai"), broken, "the file is written all the same");
    // Repaired: the same file answers with its part.
    let r = written(&mut mcp, "parts/broken.rhai", "part(\"Mended\", #{}, |deps| box(1, 1, 1));\n");
    assert_eq!(declared_names(&r["declared"]["parts"]), set(&["Mended"]), "{r}");
    assert!(r.get("load_error").is_none_or(Value::is_null), "{r}");

    // A check file.
    let checks = "check(\"c1_volume\", || {\n    \
                  expect_near(part(\"C1\").volume(), 64, 0.001, \"volume\");\n});\n\
                  check(\"c1_valid\", || { expect(part(\"C1\").is_valid(), \"valid\"); });\n";
    let r = written(&mut mcp, "checks/c.rhai", checks);
    assert_eq!(declared_names(&r["declared"]["checks"]), set(&["c1_volume", "c1_valid"]), "{r}");
    assert!(declared_names(&r["declared"]["parts"]).is_empty(), "{r}");

    // A module: first sound, with a part that imports it; nothing fails.
    let r = written(&mut mcp, "lib/sizes.rhai", "fn side() { 4 }\n");
    assert_eq!(r["load_errors"], json!([]), "every file loads: {r}");
    let user = "import \"lib/sizes\" as sizes;\n\
                part(\"U\", #{}, |deps| box(sizes::side(), 4, 4));\n";
    let r = written(&mut mcp, "parts/user.rhai", user);
    assert_eq!(declared_names(&r["declared"]["parts"]), set(&["U"]), "{r}");
    // Then broken (line 1 never closes its brace): the answer lists the
    // load error of the part file that imports it.
    let r = written(&mut mcp, "lib/sizes.rhai", "fn side() { 4\n");
    let errors = r["load_errors"].as_array().cloned().unwrap_or_default();
    assert_eq!(errors.len(), 1, "only parts/user.rhai imports the module: {r}");
    assert!(errors[0].to_string().contains("parts/user.rhai"), "{r}");
    assert!(errors[0]["message"].as_str().is_some_and(|m| !m.is_empty()), "{r}");

    // What the tool said is what the project status says.
    let st = mcp.call("project_status", &json!({})).ok().clone();
    // (Whether the earlier part `U` of the file that no longer loads stays
    // listed is not specified; the parts of the other files must.)
    let mut listed: BTreeSet<String> = declared_names(&st["parts"]);
    listed.remove("U");
    assert_eq!(listed, set(&["A", "B", "C1", "C2", "Mended"]), "{st}");
    assert_eq!(st["load_errors"].as_array().map(Vec::len), Some(1), "{st}");
    mcp.finish();
}

#[test]
fn file_write_of_a_nested_script_notes_that_it_is_not_discovered() {
    // Decided addition to §3.1: only `parts/*.rhai` and `checks/*.rhai` are
    // part and check files (AG-PJ-01; sub folders are not searched). A
    // script written to `parts/sub/x.rhai` would silently never build, so
    // the result carries a `note` saying which locations are discovered.
    let p = small_project("mcp-note");
    // A running service, so the status below can wait for discovery
    // (ADR-0055); the MCP server uses it (AG-MC-01).
    let s = Service::start(&p);
    let mut mcp = Mcp::open(&p);
    let part = "part(\"Nested\", #{}, |deps| box(4, 4, 4));\n";
    for path in ["parts/sub/x.rhai", "checks/deep/y.rhai"] {
        let r = written(&mut mcp, path, part);
        let note = r["note"].as_str().unwrap_or_else(|| panic!("{path}: no note: {r}"));
        assert!(note.contains("parts/*.rhai") && note.contains("checks/*.rhai"), "{path}: {note}");
        assert!(r.get("declared").is_none_or(Value::is_null), "{path} declares nothing: {r}");
        assert_eq!(p.read(path), part, "the file is written all the same");
    }
    // The part is indeed not part of the project, also once every file is
    // discovered (before that, its absence would prove nothing).
    s.wait_discovery();
    let st = mcp.call("project_status", &json!({})).ok().clone();
    assert!(!declared_names(&st["parts"]).contains("Nested"), "{st}");
    // A file in a discovered location has no such note.
    let r = written(&mut mcp, "parts/top.rhai", part);
    assert!(r.get("note").is_none_or(Value::is_null), "{r}");
    assert_eq!(declared_names(&r["declared"]["parts"]), set(&["Nested"]), "{r}");
    mcp.finish();
}

// ===========================================================================
// AG-MC-03: confined file tools
// ===========================================================================

const SECRET: &str = "// TOP-SECRET-OUTSIDE-THE-PROJECT\n";

fn write_refused(mcp: &mut Mcp, path: &str, why: &str) {
    let args = json!({"path": path, "content": "// written by a test\n"});
    mcp.call("file_write", &args).refused(&[], &format!("file_write {path:?} ({why})"));
}

fn read_refused(mcp: &mut Mcp, path: &str, why: &str) {
    let tool = mcp.call("file_read", &json!({"path": path}));
    tool.refused(&[], &format!("file_read {path:?} ({why})"));
    assert!(!tool.envelope.to_string().contains("TOP-SECRET"), "file_read {path:?} leaked a file");
}

/// Every file below `dir`, relative to `base`, sorted.
fn tree(dir: &Path, base: &Path, out: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() && !path.is_symlink() {
            tree(&path, base, out);
        } else {
            out.insert(path.strip_prefix(base).unwrap_or(&path).display().to_string());
        }
    }
}

fn files_below(dir: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    tree(dir, dir, &mut out);
    out
}

/// The files of the project without `.qoob3d/` (service.json, cache, logs
/// belong to the service).
fn project_files(p: &Project) -> BTreeSet<String> {
    files_below(&p.dir).into_iter().filter(|f| !f.starts_with(".qoob3d/")).collect()
}

#[test]
fn ag_mc_03_file_tools_refuse_everything_outside_the_allowed_paths() {
    let p = small_project("mcp-confine");
    p.write("parts/notes.txt", "not a script\n").write(".qoob3d/private.toml", "x = 1\n");
    p.write("out/report.md", "# report\n").write("README.md", "# readme\n");
    std::fs::create_dir_all(p.root.join("outside")).expect("create outside");
    std::fs::write(p.root.join("outside/secret.rhai"), SECRET).expect("write secret");
    std::fs::write(p.root.join("secret.rhai"), SECRET).expect("write secret");
    let mut mcp = Mcp::open(&p);
    let before = (project_files(&p), files_below(&p.root));
    let absolute_outside = p.root.join("absolute.rhai").display().to_string();
    let absolute_inside = p.path("parts/absolute.rhai").display().to_string();
    let absolute_secret = p.root.join("secret.rhai").display().to_string();

    let writes = [
        ("../secret.rhai", "`..`"),
        ("parts/../../secret.rhai", "`..`"),
        ("parts/../parts/a.rhai", "`..` even if it stays inside"),
        ("lib/../../outside/new.rhai", "`..`"),
        (absolute_outside.as_str(), "absolute path"),
        (absolute_inside.as_str(), "absolute path into the project"),
        (".qoob3d/private.toml", "never .qoob3d/"),
        (".qoob3d/cache/x.rhai", "never .qoob3d/"),
        ("parts/../.qoob3d/x.toml", "never .qoob3d/"),
        ("out/report.md", "only parts, lib, values, checks, tasks"),
        ("src/main.rhai", "only parts, lib, values, checks, tasks"),
        ("top.rhai", "only qoob3d.toml in the project root"),
        ("README.md", "only qoob3d.toml in the project root"),
        (".gitignore", "only qoob3d.toml in the project root"),
        ("partsx/a.rhai", "a folder that only starts like an allowed one"),
        ("parts/notes.txt", "extension"),
        ("parts/script", "no extension"),
        ("parts/run.sh", "extension"),
        ("parts/a.rhai.bak", "extension"),
        ("parts", "a folder, not a file"),
        ("", "empty path"),
        ("tasks/0002-sneaky.md", "task files change only through the task tools"),
    ];
    for (path, why) in writes {
        write_refused(&mut mcp, path, why);
    }
    // An existing task cannot be overwritten either (it could set `done`).
    let done = json!({"path": "tasks/0001-first.md", "content": task_file("First", "done")});
    mcp.call("file_write", &done).refused(&[], "overwriting a task file");
    assert_eq!(p.read("tasks/0001-first.md"), task_file("First", "open"));

    for (path, why) in [
        ("../secret.rhai", "`..`"),
        ("parts/../../outside/secret.rhai", "`..`"),
        (absolute_secret.as_str(), "absolute path"),
        (".qoob3d/private.toml", "never .qoob3d/"),
        (".qoob3d/service.json", "never .qoob3d/"),
        ("out/report.md", "only parts, lib, values, checks, tasks"),
        ("README.md", "only qoob3d.toml in the project root"),
        ("parts/notes.txt", "extension"),
        ("parts/missing.rhai", "no such file"),
    ] {
        read_refused(&mut mcp, path, why);
    }
    for dir in ["..", ".qoob3d", "out", "/tmp", "parts/.."] {
        mcp.call("file_list", &json!({"dir": dir})).refused(&[], &format!("file_list {dir:?}"));
    }

    // Compared without the service's own files in .qoob3d/ and the test logs.
    let after = (project_files(&p), files_below(&p.root));
    assert_eq!(after.0, before.0, "a refused call wrote a file in the project");
    let outside = |all: &BTreeSet<String>| -> BTreeSet<String> {
        all.iter().filter(|f| !f.starts_with("project/") && !f.ends_with(".log")).cloned().collect()
    };
    assert_eq!(outside(&after.1), outside(&before.1), "a refused call wrote outside the project");
    assert_eq!(p.read(".qoob3d/private.toml"), "x = 1\n");
    assert!(!p.path(".qoob3d/cache/x.rhai").exists() && !p.path(".qoob3d/x.toml").exists());
    assert_eq!(std::fs::read_to_string(p.root.join("secret.rhai")).ok().as_deref(), Some(SECRET));
    assert_eq!(p.read("parts/a.rhai"), PART_A);
    mcp.finish();
}

#[cfg(unix)]
#[test]
fn ag_mc_26_files_write_writes_several_files_or_none() {
    let p = small_project("mcp-files-write");
    let mut mcp = Mcp::open(&p);
    let file = |path: &str, content: &str| json!({"path": path, "content": content});
    let mast = "part(\"Mast\", #{}, |deps| cylinder(4, 30));\n";
    let broken = "part(\"Broken\", #{}, |deps| box(1, 1, 1)\n";
    let check = "check(\"mast_stands\", || expect(part(\"Mast\").volume() > 0, \"a mast\"));\n";
    let more = "[mast_height]\nvalue = 30\nsource = \"drawing\"\nstatus = \"measured\"\n";
    let config = p.read("qoob3d.toml");
    let batch = json!({"files": [
        file("parts/mast.rhai", mast),
        file("parts/broken.rhai", broken),
        file("checks/mast.rhai", check),
        file("values/mast.toml", more),
        file("parts/deep/inner.rhai", mast),
        file("qoob3d.toml", &config),
    ]});
    let answer = mcp.call("files_write", &batch);
    let result = answer.ok().clone();
    let written = result["files"].as_array().cloned().unwrap_or_default();
    // Every file in the order given, with its size, and on disk.
    let paths: Vec<&str> = written.iter().filter_map(|f| f["path"].as_str()).collect();
    let given = [
        "parts/mast.rhai",
        "parts/broken.rhai",
        "checks/mast.rhai",
        "values/mast.toml",
        "parts/deep/inner.rhai",
        "qoob3d.toml",
    ];
    assert_eq!(paths, given, "{result}");
    assert_eq!(written[0]["bytes"], json!(mast.len()), "{result}");
    for (path, content) in
        [(given[0], mast), (given[1], broken), (given[2], check), (given[3], more)]
    {
        assert_eq!(p.read(path), content, "{path}");
    }
    // What file_write says about one file is said about each.
    assert_eq!(written[0]["declared"]["parts"][0]["name"], json!("Mast"), "{result}");
    assert_eq!(written[1]["load_error"]["file"], json!("parts/broken.rhai"), "{result}");
    assert!(written[1]["declared"].is_null(), "{result}");
    assert_eq!(written[2]["declared"]["checks"], json!(["mast_stands"]), "{result}");
    assert!(written[3].as_object().is_some_and(|f| f.len() == 2), "a value file: {result}");
    assert!(written[4]["note"].as_str().is_some_and(|n| n.contains("not discovered")), "{result}");
    assert!(written[5]["note"].as_str().is_some_and(|n| n.contains("[limits]")), "{result}");
    assert!(result["load_errors"].is_null(), "no lib/ script among them: {result}");
    let status = mcp.call("project_status", &json!({})).ok().clone();
    let names = string_set(&json!(
        status["parts"]
            .as_array()
            .map(|parts| parts.iter().map(|part| part["name"].clone()).collect::<Vec<_>>())
    ));
    assert!(names.contains("Mast"), "{status}");

    // A lib/ script among them: the load errors of all part and check files.
    let fixed = "part(\"Broken\", #{}, |deps| box(1, 1, 1));\n";
    let with_lib = json!({"files": [file("lib/helper.rhai", "fn two() { 2 }\n"),
        file("parts/mast.rhai", mast)]});
    let result = mcp.call("files_write", &with_lib).ok().clone();
    let errors = result["load_errors"].as_array().cloned().unwrap_or_default();
    assert_eq!(errors.len(), 1, "{result}");
    assert_eq!(errors[0]["file"], json!("parts/broken.rhai"), "{result}");
    assert_eq!(result["files"][1]["declared"]["parts"][0]["name"], json!("Mast"), "{result}");

    // One refused file: nothing of the call is written.
    let before = project_files(&p);
    for (bad, word, what) in [
        (file("../outside.rhai", "x"), "outside.rhai", "a path out of the project"),
        (file("tasks/0009-new.md", "x"), "task", "a task file"),
        (file("parts/notes.txt", "x"), "notes.txt", "an extension that is not allowed"),
        (file("parts/mast.rhai", "x"), "twice", "a file given twice"),
        (file("parts/big.rhai", &" ".repeat((1 << 20) + 1)), "1 MiB", "a file that is too large"),
        (file("parts/mast.rhai/inner.rhai", "x"), "folder", "a file as the folder of another"),
        (json!({"path": "parts/z.rhai"}), "path, content", "a file without content"),
        (json!({"path": "parts/z.rhai", "content": "x", "mode": "a"}), "path, content", "a key"),
    ] {
        let batch =
            json!({"files": [file("parts/fixed.rhai", fixed), file("parts/mast.rhai", "y"), bad]});
        mcp.call("files_write", &batch).refused(&[word], what);
        assert_eq!(project_files(&p), before, "{what}: nothing is written");
        assert_eq!(p.read("parts/mast.rhai"), mast, "{what}: nothing is replaced");
    }
    mcp.call("files_write", &json!({"files": []})).refused(&["1 to 200"], "no file");
    mcp.call("files_write", &json!({"files": "parts/a.rhai"})).refused(&["array"], "no array");
    let many: Vec<Value> = (0..201).map(|i| file(&format!("lib/n{i}.md"), "x")).collect();
    mcp.call("files_write", &json!({"files": many})).refused(&["1 to 200"], "too many files");
    assert_eq!(project_files(&p), before, "nothing is written");
    mcp.finish();
}

#[test]
fn ag_mc_03_file_tools_do_not_follow_symlinks_out_of_their_folders() {
    use std::os::unix::fs::symlink;
    let p = small_project("mcp-symlink");
    let outside = p.root.join("outside");
    std::fs::create_dir_all(&outside).expect("create outside");
    std::fs::write(outside.join("secret.rhai"), SECRET).expect("write secret");
    // A folder link and a file link that leave the project, and a folder
    // link that stays inside but leads to the task files.
    symlink(&outside, p.path("parts/away")).expect("symlink folder");
    symlink(outside.join("secret.rhai"), p.path("parts/leak.rhai")).expect("symlink file");
    symlink(p.path("tasks"), p.path("lib")).expect("symlink lib → tasks");
    symlink(p.path(".qoob3d"), p.path("values/internal")).expect("symlink → .qoob3d");
    p.write(".qoob3d/private.toml", "# TOP-SECRET internal\n");
    let mut mcp = Mcp::open(&p);

    read_refused(&mut mcp, "parts/away/secret.rhai", "folder symlink out of the project");
    read_refused(&mut mcp, "parts/leak.rhai", "file symlink out of the project");
    read_refused(&mut mcp, "values/internal/private.toml", "symlink into .qoob3d/");
    write_refused(&mut mcp, "parts/away/new.rhai", "folder symlink out of the project");
    write_refused(&mut mcp, "parts/leak.rhai", "file symlink out of the project");
    write_refused(&mut mcp, "values/internal/new.toml", "symlink into .qoob3d/");
    // lib/ is allowed, but here it is tasks/: the task rule holds.
    write_refused(&mut mcp, "lib/0002-sneaky.md", "symlink to the task files");
    let done = json!({"path": "lib/0001-first.md", "content": task_file("First", "done")});
    mcp.call("file_write", &done).refused(&[], "overwriting a task through a symlink");

    assert_eq!(std::fs::read_to_string(outside.join("secret.rhai")).ok().as_deref(), Some(SECRET));
    assert_eq!(files_below(&outside), set(&["secret.rhai"]), "nothing was written outside");
    assert_eq!(files_below(&p.path("tasks")), set(&["0001-first.md"]));
    assert_eq!(p.read("tasks/0001-first.md"), task_file("First", "open"));
    assert!(!p.path(".qoob3d/new.toml").exists());

    // Listing does not walk out of the project either.
    let list = mcp.call("file_list", &json!({}));
    if list.envelope["ok"] == json!(true) {
        let files = string_set(&list.ok()["files"]);
        let escaped: Vec<_> = files
            .iter()
            .filter(|f| f.starts_with("parts/away/") || f.starts_with("values/internal/"))
            .collect();
        assert!(escaped.is_empty(), "file_list followed a symlink: {escaped:?}");
    }
    mcp.finish();
}

#[test]
fn ag_mc_03_files_round_trip_through_write_read_and_list() {
    let p = small_project("mcp-files");
    p.write("parts/notes.txt", "not listed\n").write("out/report.md", "# not listed\n");
    let mut mcp = Mcp::open(&p);
    // Content with non-ASCII, tabs, CRLF and no final newline comes back
    // byte for byte; folders are created.
    let cases = [
        ("parts/new.rhai", "// Ø 3 mm – 0.2 µm ✓\r\n\tpart(\"N\", #{}, |deps| box(1, 2, 3));"),
        ("lib/util/deep.rhai", "fn one() { 1 }\n"),
        ("values/fit.toml", "[fit]\nvalue = 0.2\nsource = \"task\"\nstatus = \"one_source\"\n"),
        ("checks/new.rhai", "check(\"n\", || { expect(true, \"ok\"); });\n"),
        ("lib/readme.md", "# Notes\n"),
        ("lib/empty.rhai", ""),
    ];
    for (path, content) in cases {
        mcp.call("file_write", &json!({"path": path, "content": content})).ok();
        assert_eq!(
            std::fs::read(p.path(path)).ok().as_deref(),
            Some(content.as_bytes()),
            "{path} on disk"
        );
        let read = mcp.call("file_read", &json!({"path": path}));
        assert_eq!(read.ok()["content"], json!(content), "{path} read back");
    }
    // Overwriting replaces; qoob3d.toml is the one allowed file in the root.
    mcp.call("file_write", &json!({"path": "lib/readme.md", "content": "# Changed\n"})).ok();
    assert_eq!(
        mcp.call("file_read", &json!({"path": "lib/readme.md"})).ok()["content"],
        json!("# Changed\n")
    );
    let toml = format!("{}# edited over MCP\n", p.read("qoob3d.toml"));
    mcp.call("file_write", &json!({"path": "qoob3d.toml", "content": toml})).ok();
    assert_eq!(p.read("qoob3d.toml"), toml);
    // Task files can be read (not written) through the file tools.
    let task = mcp.call("file_read", &json!({"path": "tasks/0001-first.md"}));
    assert_eq!(task.ok()["content"], json!(task_file("First", "open")));

    // file_list: project-relative paths of the allowed files only.
    let all = string_set(&mcp.call("file_list", &json!({})).ok()["files"]);
    let expected = [
        "qoob3d.toml",
        "parts/a.rhai",
        "parts/b.rhai",
        "parts/new.rhai",
        "lib/util/deep.rhai",
        "lib/readme.md",
        "lib/empty.rhai",
        "values/dims.toml",
        "values/fit.toml",
        "checks/geometry.rhai",
        "checks/new.rhai",
        "tasks/0001-first.md",
    ];
    assert_eq!(all, set(&expected), "exactly the allowed files, no .qoob3d/, out/, .txt");
    let parts = string_set(&mcp.call("file_list", &json!({"dir": "parts"})).ok()["files"]);
    assert_eq!(parts, set(&["parts/a.rhai", "parts/b.rhai", "parts/new.rhai"]));
    let lib = string_set(&mcp.call("file_list", &json!({"dir": "lib/util"})).ok()["files"]);
    assert_eq!(lib, set(&["lib/util/deep.rhai"]));

    // The service sees a written part at once.
    let st = mcp.call("project_status", &json!({}));
    let n =
        st.ok()["parts"].as_array().into_iter().flatten().find(|part| part["name"] == json!("N"));
    assert_eq!(n.map(|part| part["state"].clone()), Some(json!("never_built")), "{}", st.envelope);
    mcp.finish();
}

#[test]
fn ag_mc_03_files_are_limited_to_one_mebibyte() {
    let p = small_project("mcp-size");
    let mut mcp = Mcp::open(&p);
    // Exactly 1 MiB = 1 048 576 bytes is allowed ("at most").
    let full = format!("//{}", "x".repeat(MIB - 2));
    assert_eq!(full.len(), MIB);
    mcp.call("file_write", &json!({"path": "lib/full.rhai", "content": full})).ok();
    assert_eq!(std::fs::metadata(p.path("lib/full.rhai")).map(|m| m.len()).ok(), Some(MIB as u64));
    let read = mcp.call("file_read", &json!({"path": "lib/full.rhai"}));
    assert_eq!(read.ok()["content"].as_str().map(str::len), Some(MIB));

    // One byte more is refused and writes nothing.
    let over = format!("//{}", "x".repeat(MIB - 1));
    mcp.call("file_write", &json!({"path": "lib/over.rhai", "content": over}))
        .refused(&[], "1 MiB + 1 byte");
    assert!(!p.path("lib/over.rhai").exists());
    // The limit counts bytes, not characters: 524 289 × "é" (2 bytes) = 1 MiB + 2.
    let wide = "é".repeat(MIB / 2 + 1);
    mcp.call("file_write", &json!({"path": "lib/wide.rhai", "content": wide}))
        .refused(&[], "1 MiB + 2 bytes in 524 289 characters");
    assert!(!p.path("lib/wide.rhai").exists());
    // An existing file is not truncated by a refused write.
    mcp.call("file_write", &json!({"path": "lib/full.rhai", "content": over}))
        .refused(&[], "overwriting with too much");
    assert_eq!(p.read("lib/full.rhai"), full);

    // Reading is limited as well.
    p.write("lib/huge.rhai", &over);
    let read = mcp.call("file_read", &json!({"path": "lib/huge.rhai"}));
    read.refused(&[], "reading 1 MiB + 1 byte");
    assert!(read.envelope.to_string().len() < 10_000, "the refusal does not carry the content");
    mcp.finish();
}

// ===========================================================================
// AG-MC-04: render
// ===========================================================================

/// A successful `render`: text envelope with `path` under `out/renders/`
/// and an image content with the same PNG; the PNG bytes.
fn rendered(mcp: &mut Mcp, p: &Project, arguments: &Value, size: (u32, u32)) -> Vec<u8> {
    let tool = mcp.call("render", arguments);
    let path =
        tool.ok()["path"].as_str().unwrap_or_else(|| panic!("result.path: {}", tool.envelope));
    assert!(path.ends_with(".png"), "{path}");
    // `path` is relative to the project (or absolute); it lies in out/renders/.
    let file = p.dir.join(path).canonicalize().unwrap_or_else(|e| panic!("{path}: {e}"));
    let renders = p.path("out/renders").canonicalize().expect("out/renders exists");
    assert_eq!(file.parent(), Some(renders.as_path()), "{path} is not directly in out/renders/");

    let image = &tool.content[1];
    assert_eq!(image["type"], json!("image"), "second content: {}", short(&image.to_string()));
    assert_eq!(image["mimeType"], json!("image/png"));
    let png = base64_decode(image["data"].as_str().expect("image data"));
    assert_eq!(png_size(&png), size, "render {arguments}");
    assert!(png_colors(&png) > 1, "render {arguments}: the image is one flat colour");
    assert!(std::fs::read(&file).ok().as_deref() == Some(&png[..]), "{path} is the returned image");
    png
}

#[test]
fn ag_mc_04_render_returns_the_envelope_and_a_png_image() {
    // RFC 4648 §10 test vectors for the decoder used below.
    assert_eq!(base64_decode("Zm9vYmFy"), b"foobar");
    assert_eq!(base64_decode("Zm9vYg=="), b"foob");
    assert_eq!(base64_decode("Zm9vYmE="), b"fooba");

    let p = small_project("mcp-render");
    let mut mcp = Mcp::open(&p);
    // Nothing is built: render builds first, like render-project (AG-RD-01).
    let small = json!({"width": 320, "height": 240});
    let iso = rendered(&mut mcp, &p, &small, (320, 240));
    let st = mcp.call("project_status", &json!({}));
    let parts = st.ok()["parts"].as_array().cloned().unwrap_or_default();
    assert!(parts.iter().all(|part| part["state"] == json!("current")), "{}", st.envelope);

    // Defaults: 1024x768 (AG-RD-01), view iso.
    rendered(&mut mcp, &p, &json!({}), (1024, 768));
    let explicit =
        rendered(&mut mcp, &p, &json!({"view": "iso", "width": 320, "height": 240}), (320, 240));
    assert!(iso == explicit, "the default view is iso");
    // View and part selection change the image.
    let top =
        rendered(&mut mcp, &p, &json!({"view": "top", "width": 320, "height": 240}), (320, 240));
    let top_a = json!({"view": "top", "parts": ["A"], "width": 320, "height": 240});
    let top_a = rendered(&mut mcp, &p, &top_a, (320, 240));
    assert!(iso != top && top != top_a, "views and selections differ");

    // Errors have the text envelope only.
    mcp.call("render", &json!({"parts": ["Nope"]})).refused(&["Nope"], "rendering an unknown part");
    mcp.call("render", &json!({"view": "sideways"})).refused(&[], "an unknown view");
    mcp.finish();
}

#[test]
fn ag_mc_12_render_shows_a_script_a_region_and_many_parts() {
    // Findings 3.2 and 3.8 of the Damen 5009 project: 17 parts made the
    // file name too long, and a throwaway shape needed a part to be seen.
    let p = small_project("mcp-render-more");
    let names: Vec<String> =
        (0..18).map(|i| format!("Part_With_A_Rather_Long_Name_{i:02}")).collect();
    let many: String = names
        .iter()
        .enumerate()
        .map(|(i, n)| format!("part(\"{n}\", #{{}}, |deps| box(4, 4, 4).move({}, 0, 0));\n", 6 * i))
        .collect();
    p.write("parts/many.rhai", &many);
    let mut mcp = Mcp::open(&p);
    let size = |extra: Value| -> Value {
        let mut args = json!({"width": 200, "height": 150});
        for (k, v) in extra.as_object().expect("object") {
            args[k] = v.clone();
        }
        args
    };
    let all = rendered(&mut mcp, &p, &size(json!({"parts": names})), (200, 150));
    let status = mcp.call("project_status", &json!({}));
    let before = status.ok()["parts"].as_array().map_or(0, Vec::len);

    // A script's shapes, without a part and without writing one.
    let script =
        json!({"source": "show(box(10, 10, 10), \"c\");\nshow(sphere(8).move(12, 0, 0), \"s\");"});
    let shown = rendered(&mut mcp, &p, &size(script.clone()), (200, 150));
    assert!(shown != all, "the script's shapes are what is rendered");
    let status = mcp.call("project_status", &json!({}));
    assert_eq!(status.ok()["parts"].as_array().map_or(0, Vec::len), before, "no part was added");
    let run = p.path(".qoob3d/run");
    let left: Vec<_> = std::fs::read_dir(&run)
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "the meshes and the script file are removed: {left:?}");

    // A region frames a part of the scene: a different image.
    // A is x ∈ [−10, 10], y ∈ [−5, 5], z ∈ [0, 10]: its corner (10, 5, 10).
    let zoom = json!({"parts": ["A"], "region": {"min": [8, 3, 8], "max": [12, 7, 12]}});
    let whole = rendered(&mut mcp, &p, &size(json!({"parts": ["A"]})), (200, 150));
    assert!(rendered(&mut mcp, &p, &size(zoom), (200, 150)) != whole, "the region zooms in");

    let both = json!({"parts": ["A"], "source": "show(box(1, 1, 1), \"x\");"});
    mcp.call("render", &both).refused(&["parts or source"], "parts and source together");
    let bad = json!({"region": {"min": [1, 1, 1], "max": [0, 0, 0]}});
    mcp.call("render", &bad).refused(&["region"], "a region with min above max");
    let failing = json!({"source": "let x = box(1, 1, 1) - box(1, 1, 1).move(5, 0, 0);"});
    mcp.call("render", &failing).refused(&["removed no material"], "a failing script");
    mcp.finish();
}

// ===========================================================================
// AG-MC-17, AG-MC-18, AG-MC-19: photo camera, section, thin walls
// ===========================================================================

/// A cup: outside x ∈ [−30, 30], y ∈ [−15, 15], z ∈ [0, 20], walls and
/// floor 2 mm; on its floor a fin 0.3 mm thick in the plane x = 0 with
/// y ∈ [−5, 5], z ∈ [2, 32].
const CUP: &str = "part(\"Cup\", #{}, |deps| {\n    \
    let cup = box(60, 30, 20) - box(56, 26, 20).move(0, 0, 2);\n    \
    cup + box(0.3, 10, 30).move(0, 0, 2)\n});\n";

/// The pixels of a PNG as RGBA rows, decoded with the `png` crate.
struct Pixels {
    width: usize,
    rgba: Vec<[u8; 4]>,
}

impl Pixels {
    fn decode(png: &[u8]) -> Self {
        let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().expect("PNG");
        let mut buf = vec![0; reader.output_buffer_size().expect("PNG size fits")];
        let info = reader.next_frame(&mut buf).expect("PNG pixels decode");
        assert_eq!(info.color_type, png::ColorType::Rgba, "renders are RGBA");
        let rgba = buf[..info.buffer_size()].as_chunks::<4>().0.to_vec();
        Self { width: info.width as usize, rgba }
    }

    fn at(&self, x: usize, y: usize) -> [u8; 4] {
        self.rgba[y * self.width + x]
    }

    /// Whether the pixel in column `x`, row `y` (from the top) shows a body
    /// in the theme's grey: light and without colour, unlike background,
    /// grid and axes.
    fn body(&self, x: usize, y: usize) -> bool {
        let [r, g, b, _] = self.rgba[y * self.width + x];
        let (lo, hi) = (r.min(g).min(b), r.max(g).max(b));
        lo >= 100 && hi - lo <= 30
    }

    /// Columns and rows `(x0, y0, x1, y1)` around the pixels `is` accepts,
    /// and how many there are.
    fn extent(&self, is: impl Fn([u8; 4]) -> bool) -> (usize, [usize; 4]) {
        let (mut count, mut extent) = (0, [usize::MAX, usize::MAX, 0, 0]);
        for (i, pixel) in self.rgba.iter().enumerate() {
            if is(*pixel) {
                let (x, y) = (i % self.width, i / self.width);
                count += 1;
                extent = [extent[0].min(x), extent[1].min(y), extent[2].max(x), extent[3].max(y)];
            }
        }
        (count, extent)
    }
}

/// The flat colour of cut material, #E8833A (docs/design/theme.md).
fn is_cut(pixel: [u8; 4]) -> bool {
    let near = |value: u8, wanted: u8| value.abs_diff(wanted) <= 8;
    near(pixel[0], 0xE8) && near(pixel[1], 0x83) && near(pixel[2], 0x3A)
}

/// The colour of walls that are too thin, #FF00C8, as lit by the scene.
fn is_thin(pixel: [u8; 4]) -> bool {
    pixel[0] > 150 && pixel[1] < 70 && pixel[2] > 110
}

/// A successful `render` of the cup: its result and pixels.
fn pictured(mcp: &mut Mcp, p: &Project, extra: &Value, size: (u32, u32)) -> (Value, Pixels) {
    let mut arguments = json!({"parts": ["Cup"], "width": size.0, "height": size.1});
    for (key, value) in extra.as_object().expect("object") {
        arguments[key] = value.clone();
    }
    let png = rendered(mcp, p, &arguments, size);
    // The same call again for its result: the picture is reproducible.
    (mcp.call("render", &arguments).ok().clone(), Pixels::decode(&png))
}

#[test]
fn ag_mc_17_render_takes_the_picture_of_a_photo_camera() {
    let p = Project::new("mcp-camera", "");
    p.write("parts/cup.rhai", CUP);
    let mut mcp = Mcp::open(&p);
    // A camera 185 mm in front of the cup's front face (y = −15), level
    // with z = 10, 30° high on 200 rows: 100 / tan 15° = 373.2 px per unit
    // of slope. The front face x ∈ [−30, 30], z ∈ [0, 20] covers the
    // columns 150 ± 30 / 185 · 373.2 = 150 ± 60.5 and the rows
    // 100 ± 10 / 185 · 373.2 = 100 ± 20.2. Everything on the bed (grid,
    // axes) lies below the horizon, row 100.
    let camera = json!({"eye": [0, -200, 10], "target": [0, 0, 10], "fov_deg": 30});
    let (result, pixels) = pictured(&mut mcp, &p, &json!({"camera": camera}), (300, 200));
    for (x, y) in [(95, 95), (120, 95), (200, 95), (120, 84), (205, 116)] {
        assert!(pixels.body(x, y), "the front face covers ({x}, {y})");
    }
    for (x, y) in [(82, 95), (218, 95), (120, 72), (140, 50)] {
        assert!(!pixels.body(x, y), "({x}, {y}) is beside the front face");
    }
    assert_eq!(result["view"], json!("camera"), "{result}");
    let shot = &result["views"][0];
    assert_eq!(shot["eye"], json!([0.0, -200.0, 10.0]), "{result}");
    assert_eq!(shot["projection"], json!("perspective"), "{result}");
    assert!((shot["fov_deg"].as_f64().unwrap_or(0.0) - 30.0).abs() < 1e-9, "{result}");
    assert_eq!(result["bbox"]["size"], json!([60.0, 30.0, 32.0]), "the parts' box: {result}");

    // Rolled by a quarter turn the face stands upright: columns 150 ± 20.2,
    // rows 100 ± 60.5.
    let mut rolled = camera.clone();
    rolled["roll_deg"] = json!(90);
    let (_, pixels) = pictured(&mut mcp, &p, &json!({"camera": rolled}), (300, 200));
    assert!(pixels.body(140, 50) && pixels.body(160, 150), "the rolled face is upright");
    assert!(!pixels.body(200, 95) && !pixels.body(95, 95), "and no longer wide");

    // A focal length is the 35 mm equivalent: on a 3:2 picture 50 mm sees
    // 2 atan(12 / 50) = 26.99° of height; without a lens it is 50 mm.
    let fov = 2.0 * (12.0f64 / 50.0).atan().to_degrees();
    for lens in [json!({"focal_mm": 50}), json!({})] {
        let mut camera = json!({"eye": [0, -200, 10], "target": [0, 0, 10]});
        camera["focal_mm"] = lens["focal_mm"].clone();
        if lens["focal_mm"].is_null() {
            camera.as_object_mut().expect("object").remove("focal_mm");
        }
        let (result, pixels) = pictured(&mut mcp, &p, &json!({"camera": camera}), (300, 200));
        let got = result["views"][0]["fov_deg"].as_f64().unwrap_or(0.0);
        assert!((got - fov).abs() < 1e-9, "{lens}: {got} vs {fov}");
        // Narrower than 30°: the face is wider, 150 ± 30 / 185 · 416.7 = 150 ± 67.6.
        assert!(pixels.body(86, 95) && !pixels.body(78, 95), "{lens}: the face at 26.99°");
    }

    let at = |camera: Value| json!({"camera": camera});
    let eye_target = json!({"eye": [0, -200, 10], "target": [0, 0, 10]});
    let with = |key: &str, value: Value| {
        let mut camera = eye_target.clone();
        camera[key] = value;
        camera
    };
    let mut both = at(eye_target.clone());
    both["view"] = json!("top");
    mcp.call("render", &both).refused(&["camera or view"], "a camera and a view");
    let mut lenses = with("fov_deg", json!(30));
    lenses["focal_mm"] = json!(50);
    mcp.call("render", &at(lenses)).refused(&["fov_deg or focal_mm"], "two lenses");
    mcp.call("render", &at(json!({"eye": [1, 2, 3], "target": [1, 2, 3]})))
        .refused(&["same point"], "a camera in its target");
    mcp.call("render", &at(json!({"eye": [1, 2, 3]}))).refused(&["camera.target"], "no target");
    mcp.call("render", &at(with("focal", json!(35)))).refused(&["focal"], "a misspelt lens");
    mcp.call("render", &at(with("fov_deg", json!(0)))).refused(&["fov_deg"], "no field of view");
    mcp.finish();
}

#[test]
fn ag_mc_18_render_cuts_the_bodies_open_at_a_section() {
    let p = Project::new("mcp-section", "");
    p.write("parts/cup.rhai", CUP);
    let mut mcp = Mcp::open(&p);
    // The plane x = 0 cuts the floor (30 × 2), both long walls (2 × 18 each)
    // and the fin (10 × 30): 432 mm² of material in a frame of 30 × 32 mm.
    let section = json!({"section": {"plane": "yz", "offset": 0}});
    let (result, pixels) = pictured(&mut mcp, &p, &section, (640, 480));
    assert_eq!(result["view"], json!("right"), "the view looks at the cut: {result}");
    assert_eq!(result["views"][0]["cut_away"], json!("x > 0"), "{result}");
    let (cut, [x0, y0, x1, y1]) = pixels.extent(is_cut);
    let (wide, high) = ((x1 - x0 + 1) as f64, (y1 - y0 + 1) as f64);
    assert!((wide / high - 30.0 / 32.0).abs() < 0.02, "the cut spans y and z: {wide} x {high}");
    // The outlines of the far end wall cross the cut: a few percent less.
    let filled = cut as f64 / (wide * high);
    assert!((0.41..=0.455).contains(&filled), "432 of 960 mm² are material: {filled}");
    // The cavity behind the cut is open: no cut colour left and right of
    // the fin, 8 mm from the middle and 10 mm above the bed.
    let px = wide / 30.0;
    let (mid, row) = ((x0 + x1) / 2, y1 - (10.0 * px) as usize);
    for column in [mid - (8.0 * px) as usize, mid + (8.0 * px) as usize] {
        assert!(pixels.body(column, row), "the inside of the cup at ({column}, {row})");
    }
    // The fin is 10 mm wide; the Z axis is drawn over its middle.
    let fin = mid + (3.0 * px) as usize;
    assert!(is_cut(pixels.rgba[row * pixels.width + fin]), "the fin is cut at ({fin}, {row})");

    // From the other side the other half is cut away; uncut nothing is.
    let mut left = section.clone();
    left["view"] = json!("left");
    let (result, pixels) = pictured(&mut mcp, &p, &left, (320, 240));
    assert_eq!(result["views"][0]["cut_away"], json!("x < 0"), "{result}");
    assert!(pixels.extent(is_cut).0 > 1000, "the cut from the left");
    let (result, pixels) = pictured(&mut mcp, &p, &json!({"view": "right"}), (320, 240));
    assert_eq!(pixels.extent(is_cut).0, 0, "no cut colour without a section");
    assert!(result["views"][0]["cut_away"].is_null(), "{result}");
    // A sheet cuts every view; the other planes look at their cut as well.
    let sheet = json!({"views": ["front", "right"], "section": {"plane": "xz", "offset": 0},
        "parts": ["Cup"], "width": 200, "height": 150});
    let result = mcp.call("render", &sheet).ok().clone();
    assert_eq!(result["views"][0]["cut_away"], json!("y < 0"), "{result}");
    for (plane, view, side) in [("xz", "front", "y < 0"), ("xy", "top", "z > 10")] {
        let section =
            json!({"section": {"plane": plane, "offset": if plane == "xy" { 10 } else { 0 }}});
        let (result, pixels) = pictured(&mut mcp, &p, &section, (320, 240));
        assert_eq!(result["view"], json!(view), "{plane}: {result}");
        assert_eq!(result["views"][0]["cut_away"], json!(side), "{plane}: {result}");
        assert!(pixels.extent(is_cut).0 > 500, "{plane}: the cut is filled");
    }

    mcp.call("render", &json!({"section": {"plane": "zz", "offset": 0}}))
        .refused(&["section.plane"], "an unknown plane");
    mcp.call("render", &json!({"section": {"plane": "yz"}}))
        .refused(&["section.offset"], "a section without offset");
    mcp.call("render", &json!({"section": {"plane": "yz", "offset": 0, "at": 1}}))
        .refused(&["at"], "an unknown key");
    mcp.finish();
}

/// A view without perspective has no place its camera stands at: which
/// side is cut away follows from where it looks, however far from the
/// middle of a long part the plane lies.
#[test]
fn ag_mc_18_a_section_far_from_the_middle_is_cut_from_the_side_of_the_view() {
    let p = Project::new("mcp-section-far", "");
    p.write("parts/cup.rhai", "part(\"Cup\", #{}, |deps| box(20, 200, 20));\n");
    let mut mcp = Mcp::open(&p);
    for (view, offset, side) in [
        ("front", -95, "y < -95"),
        ("front", 95, "y < 95"),
        ("back", 95, "y > 95"),
        ("back", -95, "y > -95"),
        ("iso", -95, "y < -95"),
    ] {
        let section = json!({"view": view, "section": {"plane": "xz", "offset": offset}});
        let (result, pixels) = pictured(&mut mcp, &p, &section, (320, 240));
        assert_eq!(result["views"][0]["cut_away"], json!(side), "{view}: {result}");
        assert!(pixels.extent(is_cut).0 > 500, "{view} at {offset}: the picture shows the cut");
    }
    mcp.finish();
}

#[test]
fn ag_mc_19_render_marks_the_walls_that_are_too_thin() {
    let p = Project::new("mcp-thin", "");
    p.write("parts/cup.rhai", CUP);
    let mut mcp = Mcp::open(&p);
    // Only the fin (0.3 mm) is below 0.4: both of its faces, 10 × 30 each.
    // From the right the end wall hides it up to z = 20.
    let thin = json!({"view": "right", "thin_mm": 0.4});
    let (result, pixels) = pictured(&mut mcp, &p, &thin, (320, 240));
    let found = &result["thin"];
    assert_eq!(found["area_mm2"], json!(600.0), "{result}");
    assert_eq!(found["thinnest_mm"], json!(0.3), "{result}");
    assert_eq!(found["limit_mm"], json!(0.4), "{result}");
    assert_eq!(found["bbox"]["min"][0], json!(-0.15), "the thin places are on the fin: {result}");
    assert_eq!(found["bbox"]["max"][0], json!(0.15), "{result}");
    assert!(found["bbox"]["min"][2].as_f64().is_some_and(|z| z > 2.0), "{result}");
    assert!(pixels.extent(is_thin).0 > 500, "the fin above the wall is marked");

    // A limit below the fin marks nothing; without a limit nothing is measured.
    let (result, pixels) =
        pictured(&mut mcp, &p, &json!({"view": "right", "thin_mm": 0.2}), (320, 240));
    assert_eq!(result["thin"]["area_mm2"], json!(0.0), "{result}");
    assert_eq!(result["thin"]["thinnest_mm"], json!(0.3), "{result}");
    assert!(result["thin"]["bbox"].is_null(), "{result}");
    assert_eq!(pixels.extent(is_thin).0, 0, "nothing is marked at 0.2 mm");
    let (result, pixels) = pictured(&mut mcp, &p, &json!({"view": "right"}), (320, 240));
    assert!(result["thin"].is_null(), "{result}");
    assert_eq!(pixels.extent(is_thin).0, 0, "nothing is marked without thin_mm");

    // The shapes of a script are measured the same way.
    let script = json!({"source": "show(box(0.3, 10, 10), \"fin\");", "thin_mm": 0.4,
        "width": 200, "height": 150});
    let result = mcp.call("render", &script).ok().clone();
    assert_eq!(result["thin"]["area_mm2"], json!(200.0), "{result}");
    mcp.call("render", &json!({"thin_mm": 0})).refused(&["thin_mm"], "no limit");
    mcp.call("render", &json!({"thin_mm": "thin"})).refused(&["thin_mm"], "a limit as text");
    mcp.finish();
}

#[test]
fn ag_sc_40_render_names_the_thin_places_of_every_part_and_leaves_out_edge_strips() {
    let p = Project::new("mcp-thin-places", "");
    // A block with two fins (0.3 and 0.2 mm thick, 10 x 5 each); a lens, 2 mm
    // thick, that ends in two sharp edges (thinner than 1 mm in the last
    // 1.8 mm); a block without a thin wall.
    p.write(
        "parts/kit.rhai",
        "part(\"Fins\", #{}, |deps| union([box(40, 10, 10), box(0.3, 10, 5).move(10, 0, 10),\n    \
           box(0.2, 10, 5).move(-10, 0, 10)]));\n\
         part(\"Lens\", #{}, |deps|\n    \
           common(cylinder(40, 10), cylinder(40, 10).move(38, 0, 0)).move(40, 0, 0));\n\
         part(\"Block\", #{}, |deps| box(10, 10, 10).move(0, 40, 0));\n",
    );
    let mut mcp = Mcp::open(&p);
    let size = json!({"width": 240, "height": 180});
    let call = |mcp: &mut Mcp, extra: Value| {
        let mut arguments = size.clone();
        for (key, value) in extra.as_object().expect("object") {
            arguments[key] = value.clone();
        }
        mcp.call("render", &arguments).ok()["thin"].clone()
    };
    let part = |thin: &Value, name: &str| {
        let parts = thin["parts"].as_array().cloned().unwrap_or_default();
        parts.into_iter().find(|part| part["part"] == json!(name))
    };

    let thin = call(&mut mcp, json!({"thin_mm": 1.0}));
    assert_eq!(thin["parts"].as_array().map(Vec::len), Some(2), "Fins and Lens: {thin}");
    assert!(thin["edge_mm"].is_null(), "no strip asked for: {thin}");
    let fins = part(&thin, "Fins").unwrap_or_else(|| panic!("Fins: {thin}"));
    assert_eq!(fins["area_mm2"], json!(200.0), "both faces of both fins: {fins}");
    assert_eq!((&fins["places"], &fins["thinnest_mm"]), (&json!(2), &json!(0.2)), "{fins}");
    // The thinnest place first, each with its own box.
    for (i, wall, x) in [(0, 0.2, -10.0), (1, 0.3, 10.0)] {
        let place = &fins["worst"][i];
        assert_eq!(place["thinnest_mm"], json!(wall), "{fins}");
        assert_eq!(place["area_mm2"], json!(100.0), "{fins}");
        assert_eq!(place["bbox"]["min"][0], json!(x - wall / 2.0), "{fins}");
        assert_eq!(place["bbox"]["max"][0], json!(x + wall / 2.0), "{fins}");
        assert!(place["at"][2].as_f64().is_some_and(|z| z > 10.0), "on the fin: {fins}");
    }
    let lens = part(&thin, "Lens").unwrap_or_else(|| panic!("Lens: {thin}"));
    assert_eq!(lens["places"], json!(2), "the two sharp edges: {lens}");
    let total = thin["area_mm2"].as_f64().expect("area");
    let of_lens = lens["area_mm2"].as_f64().expect("area");
    assert!((total - 200.0 - of_lens).abs() < 1e-3 && of_lens > 30.0, "{thin}");

    // Without the 3 mm beside sharp edges only the fins are left, unchanged.
    let strip = call(&mut mcp, json!({"thin_mm": 1.0, "thin_edge_mm": 3.0}));
    assert_eq!(strip["edge_mm"], json!(3.0), "{strip}");
    assert_eq!(strip["area_mm2"], json!(200.0), "{strip}");
    assert_eq!(strip["parts"], json!([fins]), "the fins as before, no lens: {strip}");
    // A strip of 0 is no strip.
    let none = call(&mut mcp, json!({"thin_mm": 1.0, "thin_edge_mm": 0}));
    assert_eq!(none["parts"], thin["parts"], "{none}");

    mcp.call("render", &json!({"thin_edge_mm": 1})).refused(&["thin_mm"], "a strip without limit");
    let bad = json!({"thin_mm": 0.4, "thin_edge_mm": -1});
    mcp.call("render", &bad).refused(&["thin_edge_mm"], "a negative strip");
    mcp.finish();
}

// ===========================================================================
// AG-MC-29: the bodies of a part
// ===========================================================================

#[test]
fn ag_mc_29_bodies_lists_the_separate_bodies_of_every_part() {
    let p = Project::new("mcp-bodies", "");
    // A mast 10 x 10 x 50 with a box 6 x 6 x 4 that floats 2 mm above it;
    // a hull in one piece; a tank 20³ with an enclosed hollow of 10³.
    p.write(
        "parts/kit.rhai",
        "part(\"Mast\", #{}, |deps| group([box(10, 10, 50), box(6, 6, 4).move(0, 0, 52)]));\n\
         part(\"Hull\", #{}, |deps| box(40, 20, 10).move(0, 40, 0));\n\
         part(\"Tank\", #{}, |deps| box(20, 20, 20).move(60, 0, 0) - box(10, 10, 10).move(60, 0, 5));\n",
    );
    let mut mcp = Mcp::open(&p);
    let answer = mcp.call("bodies", &json!({}));
    let found = answer.ok().clone();
    let part = |name: &str| {
        let parts = found["parts"].as_array().cloned().unwrap_or_default();
        parts.into_iter().find(|p| p["part"] == json!(name)).unwrap_or_else(|| panic!("{name}"))
    };
    let mast = part("Mast");
    assert_eq!((&mast["bodies"], &mast["voids"], &mast["more"]), (&json!(2), &json!(0), &json!(0)));
    assert_eq!(mast["volume_mm3"], json!(5144.0), "{mast}");
    let (pole, radar) = (&mast["list"][0], &mast["list"][1]);
    assert_eq!(
        (&pole["volume_mm3"], &pole["size_mm"]),
        (&json!(5000.0), &json!([10.0, 10.0, 50.0]))
    );
    assert_eq!(radar["volume_mm3"], json!(144.0), "{mast}");
    assert_eq!(radar["size_mm"], json!([6.0, 6.0, 4.0]), "{mast}");
    assert_eq!(radar["center"], json!([0.0, 0.0, 54.0]), "{mast}");
    assert_eq!(
        radar["bbox"],
        json!({"min": [-3.0, -3.0, 52.0], "max": [3.0, 3.0, 56.0]}),
        "{mast}"
    );
    assert_eq!((&radar["box_gap_mm"], &pole["box_gap_mm"]), (&json!(2.0), &json!(2.0)), "{mast}");
    assert_eq!((&radar["closed"], &radar["triangles"]), (&json!(true), &json!(12)), "{mast}");
    assert!(radar.get("void").is_none(), "{mast}");

    let hull = part("Hull");
    assert_eq!((&hull["bodies"], &hull["list"][0]["box_gap_mm"]), (&json!(1), &Value::Null));
    assert_eq!(hull["list"][0]["center"], json!([0.0, 40.0, 5.0]), "{hull}");
    // The hollow is no body: it is listed as a void and taken off the volume.
    let tank = part("Tank");
    assert_eq!((&tank["bodies"], &tank["voids"]), (&json!(1), &json!(1)), "{tank}");
    assert_eq!(tank["volume_mm3"], json!(7000.0), "{tank}");
    assert_eq!(tank["list"][1]["volume_mm3"], json!(-1000.0), "{tank}");
    assert_eq!(tank["list"][1]["void"], json!(true), "{tank}");
    assert_eq!(tank["list"][1]["center"], json!([60.0, 0.0, 10.0]), "{tank}");

    // Only the mast is more than one body.
    let warnings = answer.envelope["warnings"].as_array().cloned().unwrap_or_default();
    assert_eq!(warnings.len(), 1, "{}", answer.envelope);
    let warning = warnings[0].as_str().unwrap_or_default();
    assert!(warning.starts_with("Mast is 2 separate bodies"), "{warning}");
    assert!(warning.contains("144") && warning.contains("2 mm from the next"), "{warning}");

    mcp.finish();
}

#[test]
fn ag_mc_29_bodies_takes_a_limit_and_a_script() {
    let p = Project::new("mcp-bodies-script", "");
    p.write(
        "parts/mast.rhai",
        "part(\"Mast\", #{}, |deps| group([box(10, 10, 50), box(6, 6, 4).move(0, 0, 52)]));\n",
    );
    let mut mcp = Mcp::open(&p);
    // The list can be cut short; a script is measured the same way.
    let short_list = mcp.call("bodies", &json!({"parts": ["Mast"], "max_bodies": 1}));
    let mast = &short_list.ok()["parts"][0];
    assert_eq!((mast["list"].as_array().map(Vec::len), &mast["more"]), (Some(1), &json!(1)));
    let source = "show(group([box(4, 4, 4), box(4, 4, 4).move(4, 0, 0)]), \"pair\");";
    let pair = mcp.call("bodies", &json!({"source": source}));
    let shown = &pair.ok()["parts"][0];
    assert_eq!(
        (&shown["part"], &shown["bodies"]),
        (&json!("pair"), &json!(2)),
        "{}",
        pair.envelope
    );
    // Two boxes that share a face are still two bodies: their boxes touch.
    assert_eq!(shown["list"][0]["box_gap_mm"], json!(0.0), "{}", pair.envelope);
    assert!(pair.envelope["warnings"].to_string().contains("its box touches the next"));

    let none = mcp.call("bodies", &json!({"max_bodies": 0}));
    none.refused(&["max_bodies"], "no body listed");
    assert_eq!(none.error_kind(), "bad_request", "{}", none.envelope);
    mcp.call("bodies", &json!({"parts": ["Radar"]})).refused(&["Radar"], "no such part");
    mcp.finish();
}

// ===========================================================================
// AG-MC-27, AG-MC-28, AG-PJ-09: print report and visible faces
// ===========================================================================

/// A ramp 100 mm long that rises by 10° (to 17.632698 mm), 20 mm wide, seen
/// from above; a lid 60 x 40 x 6 printed on its outside, which is seen; a
/// side wall 40 x 4 x 20 with its mirror image, seen from outside and from
/// its ends, but not its top.
const PRINTED: &str = "\
part(\"Ramp\", #{ visible: #{ facing: \"+z\", within: 30 } }, |deps|
    extrude(polygon([[0, 0], [100, 0], [100, 17.632698]]), 20).rotate(\"x\", 90));
part(\"Lid\", #{ pose: #{ rotate: [\"x\", 180] }, visible: #{ facing: \"+z\" } }, |deps|
    box(60, 40, 6).move(0, 60, 0));
part(\"Side\", #{ mirror: \"xz\", visible: #{ facing: \"-y\", within: 100 }, hidden: #{ box: [[-21, -33, 19], [21, -27, 21]] } },
    |deps| box(40, 4, 20).move(0, -30, 0));
";
/// The slope of the ramp: 20 mm x 100 mm / cos 10°.
const SLOPE: f64 = 2030.853;

fn near(value: &Value, expected: f64) -> bool {
    value.as_f64().is_some_and(|found| (found - expected).abs() <= 1e-3 * expected.abs().max(1.0))
}

/// The entry of `part` in the answer of `print_report`.
fn printed_part<'a>(report: &'a Value, part: &str) -> &'a Value {
    let parts = report["parts"].as_array().unwrap_or_else(|| panic!("parts: {report}"));
    parts.iter().find(|p| p["part"] == json!(part)).unwrap_or_else(|| panic!("{part}: {report}"))
}

#[test]
fn ag_pj_09_the_status_lists_the_faces_a_part_declares_as_seen() {
    let p = Project::new("mcp-faces", "");
    p.write("parts/kit.rhai", PRINTED);
    let mut mcp = Mcp::open(&p);
    mcp.call("build", &json!({})).ok();
    let status = mcp.call("project_status", &json!({})).ok().clone();
    let part = |name: &str| {
        let parts = status["parts"].as_array().cloned().unwrap_or_default();
        parts.into_iter().find(|p| p["name"] == json!(name)).unwrap_or_else(|| panic!("{name}"))
    };
    assert_eq!(part("Ramp")["visible"], json!([{"facing": [0.0, 0.0, 1.0], "within_deg": 30.0}]));
    assert!(part("Ramp").get("hidden").is_none(), "nothing hidden: {}", part("Ramp"));
    assert_eq!(part("Lid")["visible"], json!([{"facing": [0.0, 0.0, 1.0]}]));
    let side = part("Side");
    let seen = |y: f64| json!([{"facing": [0.0, y, 0.0], "within_deg": 100.0}]);
    assert_eq!(side["visible"], seen(-1.0), "{side}");
    assert_eq!(side["hidden"], json!([{"box": [[-21.0, -33.0, 19.0], [21.0, -27.0, 21.0]]}]));
    // The mirror image across the xz plane is seen from the other side.
    let mirror = part("Side_mirror");
    assert_eq!(mirror["visible"], seen(1.0), "{mirror}");
    assert_eq!(mirror["hidden"], json!([{"box": [[-21.0, 27.0, 19.0], [21.0, 33.0, 21.0]]}]));
    mcp.finish();
}

/// The ramp as modelled: on its base, 17.63 mm in 89 layers; the slope of
/// 10° is seen and has steps of 0.2 / tan 10° = 1.134 mm.
fn ramp_as_modelled(ramp: &Value) {
    assert_eq!((&ramp["posed"], &ramp["rotate"]), (&json!("as_modelled"), &json!([])), "{ramp}");
    assert!(near(&ramp["height_mm"], 17.632_698), "{ramp}");
    assert_eq!(ramp["layers"], json!(89), "{ramp}");
    assert!(near(&ramp["contact"]["area_mm2"], 2000.0), "{ramp}");
    assert_eq!(ramp["contact"]["size_mm"], json!([100.0, 20.0]), "{ramp}");
    assert!(near(&ramp["surface"]["bed_mm2"], 2000.0), "{ramp}");
    assert!(near(&ramp["surface"]["stepped_mm2"], SLOPE), "{ramp}");
    assert!(near(&ramp["visible"]["total_mm2"], SLOPE), "only the slope is seen: {ramp}");
    assert!(near(&ramp["visible"]["stepped_mm2"], SLOPE), "{ramp}");
    assert!(near(&ramp["visible"]["widest_step"]["width_mm"], 1.134_256), "{ramp}");
    assert!(near(&ramp["visible"]["widest_step"]["slope_deg"], 10.0), "{ramp}");
    assert_eq!(ramp["starts"]["count"], json!(0), "{ramp}");
}

#[test]
fn ag_mc_27_print_report_tells_how_every_part_prints_in_its_pose() {
    let p = Project::new("mcp-print-report", "");
    p.write("parts/kit.rhai", PRINTED);
    let mut mcp = Mcp::open(&p);
    let answer = mcp.call("print_report", &json!({}));
    let report = answer.ok().clone();
    assert_eq!(
        report["settings"],
        json!({"layer_mm": 0.2, "overhang_deg": 45.0, "step_mm": 0.4}),
        "{report}"
    );
    assert_eq!(report["parts"].as_array().map(Vec::len), Some(4), "{report}");

    ramp_as_modelled(printed_part(&report, "Ramp"));

    // The lid in its pose: its outside (+z of the model) lies on the bed.
    let lid = printed_part(&report, "Lid");
    assert_eq!(lid["posed"], json!("declared"), "{lid}");
    assert_eq!(lid["rotate"], json!([[[1.0, 0.0, 0.0], 180.0]]), "{lid}");
    assert!(near(&lid["visible"]["bed_mm2"], 2400.0), "{lid}");
    assert!(near(&lid["visible"]["total_mm2"], 2400.0), "{lid}");
    assert_eq!(lid["layers"], json!(30), "{lid}");

    // The side and its mirror image: within 100° of looking outward are
    // the outer wall (40 x 20), both ends (4 x 20), the bottom and the top
    // (40 x 4); the box hides the top. A rule picks whole triangles.
    for name in ["Side", "Side_mirror"] {
        let side = printed_part(&report, name);
        assert!(near(&side["visible"]["total_mm2"], 800.0 + 160.0 + 160.0), "{side}");
        assert!(near(&side["visible"]["wall_mm2"], 960.0), "{side}");
        assert!(near(&side["visible"]["bed_mm2"], 160.0), "{side}");
        assert!(near(&side["visible"]["top_mm2"], 0.0), "{side}");
    }
    // Only the ramp shows something that prints badly.
    let warnings = answer.envelope["warnings"].as_array().cloned().unwrap_or_default();
    assert_eq!(warnings.len(), 1, "{}", answer.envelope);
    let warning = warnings[0].as_str().unwrap_or_default();
    assert!(warning.starts_with("Ramp: 2030.9 mm² of its visible faces are stepped"), "{warning}");
    mcp.finish();
}

#[test]
fn ag_mc_27_print_report_tries_settings_poses_and_scripts() {
    let p = Project::new("mcp-print-what-if", "");
    p.write("parts/kit.rhai", PRINTED);
    let mut mcp = Mcp::open(&p);
    // Thinner layers: the steps fall below 0.4 mm (0.05 / tan 10° = 0.284).
    let fine = mcp.call("print_report", &json!({"parts": ["Ramp"], "layer_mm": 0.05}));
    let ramp = printed_part(fine.ok(), "Ramp").clone();
    assert!(near(&ramp["visible"]["stepped_mm2"], 0.0), "{ramp}");
    assert!(near(&ramp["visible"]["wall_mm2"], SLOPE), "{ramp}");
    assert_eq!(ramp["layers"], json!(353), "{ramp}");
    assert_eq!(fine.envelope["warnings"], json!([]), "{}", fine.envelope);
    // Or a wider step is accepted.
    let coarse = mcp.call("print_report", &json!({"parts": ["Ramp"], "step_mm": 1.2}));
    assert!(near(&printed_part(coarse.ok(), "Ramp")["visible"]["stepped_mm2"], 0.0));

    // What if: turned by 10° about y the slope is a level top, and the ramp
    // stands on an edge; on its back the slope needs support.
    let level = mcp.call("print_report", &json!({"parts": ["Ramp"], "rotate": ["y", 10]}));
    let ramp = printed_part(level.ok(), "Ramp").clone();
    assert_eq!(ramp["posed"], json!("asked"), "{ramp}");
    assert!(near(&ramp["visible"]["top_mm2"], SLOPE), "{ramp}");
    assert!(near(&ramp["surface"]["bed_mm2"], 0.0), "{ramp}");
    assert!(level.envelope["warnings"].to_string().contains("no flat face"), "{}", level.envelope);
    let back = mcp.call("print_report", &json!({"parts": ["Ramp"], "rotate": [["x", 180]]}));
    let ramp = printed_part(back.ok(), "Ramp").clone();
    assert!(near(&ramp["visible"]["overhang_mm2"], SLOPE), "{ramp}");
    assert!(back.envelope["warnings"].to_string().contains("need support"), "{}", back.envelope);
    // With a limit of 5° the slope of 10° prints without.
    let steep = json!({"parts": ["Ramp"], "rotate": ["x", 180], "overhang_deg": 5});
    let steep = mcp.call("print_report", &steep);
    assert!(near(&printed_part(steep.ok(), "Ramp")["visible"]["overhang_mm2"], 0.0));

    // The shapes of a script, as they stand: a cone that hangs under an arm
    // begins in the air at its tip (x 10, z 15).
    let source = "show(union([box(10, 10, 25), box(30, 10, 5).move(10, 0, 20),\n    \
                  cone(0, 6, 5).move(18, 0, 15)]), \"arm\");";
    let shown = mcp.call("print_report", &json!({"source": source}));
    let arm = printed_part(shown.ok(), "arm").clone();
    assert_eq!(arm["posed"], json!("as_modelled"), "{arm}");
    assert!(arm["visible"].is_null(), "a shape declares nothing: {arm}");
    assert_eq!(arm["starts"]["count"], json!(1), "{arm}");
    let at = &arm["starts"]["at"][0];
    assert!(near(&at[0], 18.0) && near(&at[2], 15.0), "the tip: {arm}");
    assert!(shown.envelope["warnings"].to_string().contains("begins in the air"));

    for (bad, words, what) in [
        (json!({"rotate": "x"}), &["rotate"][..], "a turn without degrees"),
        (json!({"rotate": ["w", 90]}), &["axis"], "an unknown axis"),
        (json!({"layer_mm": 0}), &["layer_mm"], "no layer"),
        (json!({"overhang_deg": 91}), &["overhang_deg"], "more than upright"),
        (json!({"parts": ["Ramp"], "source": source}), &["parts or source"], "both"),
    ] {
        let refused = mcp.call("print_report", &bad);
        refused.refused(words, what);
        assert_eq!(refused.error_kind(), "bad_request", "{what}: {}", refused.envelope);
    }
    let unknown = mcp.call("print_report", &json!({"parts": ["Mast"]}));
    unknown.refused(&["Mast"], "no such part");
    mcp.finish();
}

/// The entry of `part` in the answer of `pose_candidates`.
fn candidates_of<'a>(answer: &'a Value, part: &str) -> &'a Value {
    printed_part(answer, part)
}

#[test]
fn ag_mc_31_pose_candidates_rank_the_poses_a_part_could_print_in() {
    let p = Project::new("mcp-pose-candidates", "");
    p.write("parts/kit.rhai", PRINTED);
    let mut mcp = Mcp::open(&p);
    let answer = mcp.call("pose_candidates", &json!({"parts": ["Ramp", "Lid"], "max": 3}));
    let found = answer.ok().clone();
    assert_eq!(found["printer"], json!("bambu-lab-p1s"), "{found}");
    assert_eq!(found["bed"]["size_mm"], json!([256.0, 256.0]), "{found}");

    // The ramp as modelled shows its slope of 10° in steps. Turned about
    // y by 170° the slope lies on the bed, smooth and the largest contact;
    // its base then rises at 10° with steps nobody sees.
    let ramp = candidates_of(&found, "Ramp");
    let listed = ramp["candidates"].as_array().cloned().unwrap_or_default();
    assert_eq!(listed.len(), 3, "{ramp}");
    let best = &listed[0];
    assert_eq!((&best["rank"], &best["ok"]), (&json!(1), &json!(true)), "{best}");
    assert!(near(&best["cost_mm2"], 0.0), "{best}");
    assert!(near(&best["contact"]["area_mm2"], SLOPE), "{best}");
    assert!(near(&best["visible"]["bed_mm2"], SLOPE), "{best}");
    assert!(near(&best["surface"]["stepped_mm2"], 2000.0), "{best}");
    assert_eq!(best["pose"], json!("#{ rotate: [\"y\", -170] }"), "{best}");
    // On one of its triangular ends (100 x 17.63 / 2 mm²) the slope is a
    // wall: no cost either, but a smaller contact.
    for end in &listed[1..] {
        assert!(near(&end["cost_mm2"], 0.0), "{end}");
        assert!(near(&end["contact"]["area_mm2"], 881.635), "{end}");
        assert!(near(&end["visible"]["wall_mm2"], SLOPE), "{end}");
        assert!(near(&end["height_mm"], 20.0), "{end}");
    }
    // Its pose now costs half the stepped slope.
    let current = &ramp["current"];
    assert!(current["rank"].as_u64().is_some_and(|rank| rank > 2), "{ramp}");
    assert!(near(&current["cost_mm2"], SLOPE / 2.0), "{ramp}");
    assert_eq!(current["pose"], Value::Null, "{ramp}");
    // The lid lies on its outside, as large a face as any: it stays.
    let lid = candidates_of(&found, "Lid");
    assert_eq!(lid["current"]["rank"], json!(1), "{lid}");
    assert_eq!(lid["candidates"][0]["pose"], json!("#{ rotate: [\"x\", 180] }"), "{lid}");
    let warnings = answer.envelope["warnings"].to_string();
    assert!(warnings.contains("Ramp: the pose it has now ranks"), "{warnings}");
    assert!(!warnings.contains("Lid"), "{warnings}");

    mcp.finish();
}

#[test]
fn ag_mc_31_pose_candidates_draw_the_candidates_of_one_part() {
    let p = Project::new("mcp-pose-picture", "");
    p.write("parts/kit.rhai", PRINTED);
    let mut mcp = Mcp::open(&p);
    // The picture: one cell per listed candidate, three in a row.
    let drawn = json!({"parts": ["Ramp"], "max": 3, "picture": true});
    let tool = mcp.call("pose_candidates", &drawn);
    let result = tool.ok().clone();
    assert_eq!(result["picture"]["cells"], json!(3), "{result}");
    assert_eq!(result["picture"]["view"], json!("iso"), "{result}");
    let png = base64_decode(tool.content[1]["data"].as_str().expect("image data"));
    let sheet = Pixels::decode(&png);
    assert_eq!((sheet.width, sheet.rgba.len() / sheet.width), (3 * 480, 360));
    let path = result["picture"]["path"].as_str().unwrap_or_default();
    assert!(path.starts_with("out/renders/poses-iso-Ramp-"), "{path}");
    assert!(p.dir.join(path).is_file(), "{path}");

    for (bad, words, what) in [
        (json!({"picture": true}), &["one part"][..], "a picture of every part"),
        (json!({"max": 13}), &["max"], "more than a sheet holds"),
        (json!({"printer": "no-such-printer"}), &["bambu-lab-p1s"], "an unknown printer"),
        (json!({"parts": ["Ramp"], "picture": true, "view": "side"}), &["view"], "no view"),
    ] {
        let refused = mcp.call("pose_candidates", &bad);
        refused.refused(words, what);
        assert_eq!(refused.error_kind(), "bad_request", "{what}: {}", refused.envelope);
    }
    let unknown = mcp.call("pose_candidates", &json!({"parts": ["Mast"]}));
    unknown.refused(&["Mast"], "no such part");
    mcp.finish();
}

#[test]
fn ag_sc_41_a_check_holds_the_visible_faces_of_a_part_free_of_steps() {
    let p = Project::new("mcp-print-check", "");
    p.write("parts/kit.rhai", PRINTED).write(
        "checks/print.rhai",
        "check(\"ramp_shows_no_steps\", || {\n    \
           expect_eq(print_report(\"Ramp\").visible.stepped_mm2, 0.0, \"steps on the ramp\");\n\
         });\n\
         check(\"lid_shows_no_marks\", || {\n    \
           let seen = print_report(\"Lid\").visible;\n    \
           expect_eq(seen.stepped_mm2 + seen.overhang_mm2, 0.0, \"marks on the lid\");\n\
         });\n",
    );
    let mut mcp = Mcp::open(&p);
    let state = |checked: &Value, name: &str| {
        let checks = checked["checks"].as_array().cloned().unwrap_or_default();
        checks.into_iter().find(|c| c["name"] == json!(name)).map(|c| c["state"].clone())
    };
    let checked = mcp.call("check", &json!({})).ok().clone();
    assert_eq!(state(&checked, "ramp_shows_no_steps"), Some(json!("failed")), "{checked}");
    assert_eq!(state(&checked, "lid_shows_no_marks"), Some(json!("passed")), "{checked}");

    // The agent gives the ramp a pose in which the slope is a level top:
    // the check reads the new declaration and passes.
    let posed = PRINTED.replace(
        "#{ visible: #{ facing: \"+z\", within: 30 } }",
        "#{ pose: #{ rotate: [\"y\", 10] }, visible: #{ facing: \"+z\", within: 30 } }",
    );
    assert_ne!(posed, PRINTED);
    mcp.call("file_write", &json!({"path": "parts/kit.rhai", "content": posed})).ok();
    let checked = mcp.call("check", &json!({})).ok().clone();
    assert_eq!(state(&checked, "ramp_shows_no_steps"), Some(json!("passed")), "{checked}");
    assert_eq!(state(&checked, "lid_shows_no_marks"), Some(json!("passed")), "{checked}");
    mcp.finish();
}

/// #F2A900, a slope with steps, as lit by the scene.
fn is_stepped(pixel: [u8; 4]) -> bool {
    pixel[0] > 170 && (90..210).contains(&pixel[1]) && pixel[2] < 70
}

/// #2F80ED, a face on the bed.
fn is_on_bed(pixel: [u8; 4]) -> bool {
    pixel[0] < 100 && pixel[2] > 150 && pixel[2] > pixel[1]
}

/// #E5484D, a face that needs support.
fn is_overhang(pixel: [u8; 4]) -> bool {
    pixel[0] > 160 && pixel[1] < 110 && pixel[2] < 120
}

#[test]
fn ag_mc_28_render_colours_the_faces_by_how_they_print() {
    let p = Project::new("mcp-print-surfaces", "");
    p.write("parts/kit.rhai", PRINTED);
    let mut mcp = Mcp::open(&p);
    let size = (320, 240);
    let shot = |mcp: &mut Mcp, extra: Value| {
        // Without the scene: its red axis is no overhang.
        let mut arguments = json!({"view": "top", "background": "transparent",
            "width": size.0, "height": size.1});
        for (key, value) in extra.as_object().expect("object") {
            arguments[key] = value.clone();
        }
        let png = rendered(mcp, &p, &arguments, size);
        (mcp.call("render", &arguments).ok().clone(), Pixels::decode(&png))
    };

    // From above: the slope of the ramp has steps, the outside of the lid
    // lies on the bed when it is printed; nothing seen from here hangs over.
    let (result, pixels) = shot(&mut mcp, json!({"print_surfaces": true}));
    let print = &result["print"];
    assert_eq!(print["settings"]["layer_mm"], json!(0.2), "{result}");
    assert_eq!(
        print["colors"],
        json!({"bed": "#2F80ED", "stepped": "#F2A900", "overhang": "#E5484D", "clean": "#C8CCD0"}),
        "{result}"
    );
    assert!(near(&printed_part(print, "Ramp")["visible"]["stepped_mm2"], SLOPE), "{result}");
    assert!(print["warnings"][0].as_str().is_some_and(|w| w.starts_with("Ramp: ")), "{result}");
    let (stepped, _) = pixels.extent(is_stepped);
    let (on_bed, _) = pixels.extent(is_on_bed);
    // The lid covers 2400 mm², the slope 2000 mm² of the picture.
    assert!(stepped > 500 && on_bed > 500, "{stepped} stepped, {on_bed} on the bed");
    let ratio = on_bed as f64 / stepped as f64;
    assert!((1.0..1.4).contains(&ratio), "2400 : 2000, got {on_bed} : {stepped}");
    assert_eq!(pixels.extent(is_overhang).0, 0, "nothing hangs over");

    // With thin layers the slope prints clean; the lid stays on the bed.
    let (result, pixels) = shot(&mut mcp, json!({"print_surfaces": {"layer_mm": 0.05}}));
    assert_eq!(result["print"]["settings"]["layer_mm"], json!(0.05), "{result}");
    assert_eq!(result["print"]["warnings"], json!([]), "{result}");
    assert_eq!(pixels.extent(is_stepped).0, 0, "no steps at 0.05 mm");
    assert!(pixels.extent(is_on_bed).0 > 500);

    // Without the option the picture is as before.
    let (result, pixels) = shot(&mut mcp, json!({}));
    assert!(result["print"].is_null(), "{result}");
    assert_eq!(pixels.extent(is_stepped).0 + pixels.extent(is_on_bed).0, 0);

    // A script: the underside of a bar on a post hangs over.
    let source = "show(union([box(10, 10, 20), box(40, 10, 5).move(0, 0, 20)]), \"t\");";
    let (result, pixels) =
        shot(&mut mcp, json!({"view": "bottom", "source": source, "print_surfaces": true}));
    let t = printed_part(&result["print"], "t");
    assert!(near(&t["surface"]["overhang_mm2"], 300.0), "{result}");
    assert!(pixels.extent(is_overhang).0 > 500 && pixels.extent(is_on_bed).0 > 100);

    for (bad, words, what) in [
        (json!({"print_surfaces": true, "thin_mm": 0.4}), &["thin_mm"][..], "two colourings"),
        (json!({"print_surfaces": true, "style": "edges"}), &["edges"], "edges only"),
        (json!({"print_surfaces": {"layer": 0.2}}), &["layer"], "a misspelt setting"),
        (json!({"print_surfaces": "yes"}), &["print_surfaces"], "a word"),
    ] {
        mcp.call("render", &bad).refused(words, what);
    }
    mcp.finish();
}

// ===========================================================================
// AG-MC-05, AG-MC-06: resources and guide
// ===========================================================================

/// `resources/read` of one text resource; `(mimeType, text)`.
fn read_resource(mcp: &mut Mcp, uri: &str) -> (String, String) {
    let r = mcp.result("resources/read", &json!({"uri": uri}));
    let contents = r["contents"].as_array().cloned().unwrap_or_default();
    assert_eq!(contents.len(), 1, "{uri}: {}", short(&r.to_string()));
    assert_eq!(contents[0]["uri"], json!(uri));
    let text = contents[0]["text"].as_str().unwrap_or_else(|| panic!("{uri}: no text"));
    (contents[0]["mimeType"].as_str().unwrap_or_default().to_owned(), text.to_owned())
}

#[test]
fn ag_mc_05_resources_serve_the_reference_the_guide_and_examples() {
    let p = small_project("mcp-resources");
    let mut mcp = Mcp::open(&p);
    let listed = mcp.result("resources/list", &json!({}))["resources"].clone();
    let resources = listed.as_array().cloned().unwrap_or_default();
    for r in &resources {
        assert!(r["uri"].as_str().is_some_and(|u| u.starts_with("qoob3d://")), "{r}");
        assert!(r["name"].as_str().is_some_and(|n| !n.is_empty()), "resources have names: {r}");
    }
    let uris: Vec<&str> = resources.iter().filter_map(|r| r["uri"].as_str()).collect();
    assert!(uris.contains(&"qoob3d://script-api") && uris.contains(&"qoob3d://guide"), "{uris:?}");
    assert_eq!(uris.iter().collect::<BTreeSet<_>>().len(), uris.len(), "no URI twice: {uris:?}");

    // The reference is docs/script-api.md of this version, as Markdown.
    let (mime, text) = read_resource(&mut mcp, "qoob3d://script-api");
    assert_eq!(mime, "text/markdown");
    assert_eq!(text.trim(), SCRIPT_API.trim());
    // The guide resource is the guide tool.
    let (_, guide) = read_resource(&mut mcp, "qoob3d://guide");
    assert_eq!(guide.trim(), mcp.call("guide", &json!({})).text().trim());

    // One resource per example script, each readable and a script.
    let examples: Vec<&str> =
        uris.iter().copied().filter(|u| u.starts_with("qoob3d://examples/")).collect();
    assert!(!examples.is_empty(), "at least one example: {uris:?}");
    for uri in &examples {
        let name = uri.trim_start_matches("qoob3d://examples/");
        assert!(name.ends_with(".rhai") && name.len() > 5 && !name.contains('/'), "{uri}");
        let (_, script) = read_resource(&mut mcp, uri);
        assert!(script.contains('(') && script.trim().len() > 20, "{uri} is no script: {script}");
    }
    assert_eq!(resources.len(), 2 + examples.len(), "nothing but reference, guide and examples");

    // Unknown resources are JSON-RPC errors; the session goes on.
    for uri in ["qoob3d://examples/no-such-example.rhai", "qoob3d://nope", "file:///etc/passwd"] {
        let r = mcp.request("resources/read", &json!({"uri": uri}), QUICK);
        assert!(r["error"]["code"].is_i64() && r.get("result").is_none(), "{uri}: {r}");
    }
    assert_eq!(mcp.result("ping", &json!({})), json!({}));
    mcp.finish();
}

#[test]
fn ag_mc_06_07_the_guide_fits_120_lines_and_names_the_loop() {
    let p = small_project("mcp-guide");
    let mut mcp = Mcp::open(&p);
    let guide = mcp.call("guide", &json!({})).text();
    let lines = guide.trim().lines().count();
    // AG-MC-07 raised the bound of AG-MC-06 from 60 to 120 lines.
    assert!((10..=120).contains(&lines), "the guide has {lines} lines (at most 120)");
    let lower = guide.to_lowercase();
    // Project layout.
    for folder in ["qoob3d.toml", "parts/", "lib/", "values/", "checks/", "tasks/"] {
        assert!(guide.contains(folder), "the guide names {folder}");
    }
    // The loop, by the names of the tools and states an agent has to use.
    let tools =
        ["task_list", "task_update", "api_reference", "file_write", "build", "check", "render"];
    for word in tools.into_iter().chain(["in_progress", "review", "blocked"]) {
        assert!(guide.contains(word), "the guide names {word}");
    }
    // The rules: sources for values, never guess, batched booleans, mm.
    assert!(lower.contains("source"), "values need sources");
    let ask = ["guess", "ask", "invent", "assum"].iter().any(|w| lower.contains(w));
    assert!(ask, "never guess a dimension, ask via blocked");
    assert!(
        guide.contains("union(") || guide.contains("cut(") || lower.contains("batch"),
        "batched booleans"
    );
    assert!(guide.contains("mm"), "units");
    // How errors are reported.
    assert!(lower.contains("error"), "how errors are reported");
    mcp.finish();
}

// ===========================================================================
// §7 acceptance R4 (with the binding of R5, AG-TK-05/06): box with lid over MCP
// ===========================================================================

const TASK_FILE: &str = "tasks/0001-box-with-lid.md";
/// The task of the human: free text. It binds no parts and checks; the
/// agent binds what it builds (AG-TK-05), and the gate needs that (AG-TK-06).
const TASK: &str = "\
+++
title = \"Box with lid and pin connection, 0.2 mm clearance\"
kind = \"task\"
state = \"open\"
created = \"2026-11-22\"
+++

A box 30 x 20 x 12 mm with a lid of 2 mm. The lid is held by two pins of
3 mm diameter and 3 mm length; the holes have 0.2 mm clearance.
";
const FIT_VALUES: &str = "\
[clearance]
value = 0.2
source = \"task T-0001: 0.2 mm clearance\"
status = \"one_source\"
";
/// Box: 30·20·12 minus the cavity 22·16·10 (the tool is 11 high and ends
/// above the box) minus two holes from the top face at x = ±13. `{C}` is the
/// clearance: the first attempt has it wrong.
const BOX_PART: &str = "\
part(\"Box\", #{ material: \"PLA\" }, |deps| {
    let c = {C};
    cut(box(30, 20, 12), [
        box(22, 16, 11).move(0, 0, 2),
        hole(3, 3, c).move(13, 0, 12),
        hole(3, 3, c).move(-13, 0, 12),
    ])
});
";
/// Lid in its mounted position: plate 30·20·2 on top of the box (z ∈ [12, 14])
/// with two pins of d = 3, l = 3 pointing down at x = ±13.
const LID_PART: &str = "\
part(\"Lid\", #{ material: \"PLA\" }, |deps| {
    union([
        box(30, 20, 2),
        pin(3, 3).move(13, 0, 0),
        pin(3, 3).move(-13, 0, 0),
    ]).move(0, 0, 12)
});
";
/// Lifted by 1 mm, the plate is 1 mm above the box and the pins (r = 1.5)
/// are still 2 mm deep in their holes (r = 1.5 + clearance): the smallest
/// distance between the parts is the radial gap = clearance.
const FIT_CHECKS: &str = "\
check(\"pin_clearance\", || {
    let gap = distance(part(\"Box\"), part(\"Lid\").move(0, 0, 1));
    expect_near(gap, value(\"clearance\"), 0.0001, \"radial clearance of the pins\");
});
check(\"lid_volume\", || {
    let plate = 30 * 20 * 2;
    let pins = 2 * PI() * 1.5 * 1.5 * 3;
    expect_near(part(\"Lid\").volume(), plate + pins, 0.001, \"plate plus two pins\");
    expect(part(\"Lid\").solids() == 1, \"the lid is one solid\");
});
";
/// V(Box) = 7200 − 3520 − 2·π·r²·depth with hole r = 1.5 + c, depth = 3 + c.
fn box_volume(clearance: f64) -> f64 {
    let r = 1.5 + clearance;
    7200.0 - 3520.0 - 2.0 * std::f64::consts::PI * r * r * (3.0 + clearance)
}
/// V(Lid) = 30·20·2 + 2·π·1.5²·3 = 1200 + 13.5π.
const LID_VOLUME: f64 = 1200.0 + 13.5 * std::f64::consts::PI;

fn write_file(mcp: &mut Mcp, path: &str, content: &str) {
    mcp.call("file_write", &json!({"path": path, "content": content})).ok();
}

/// `task_update` to review that the gate must refuse naming `words`.
fn gate_refuses(mcp: &mut Mcp, words: &[&str], what: &str) {
    let args = json!({"id": "T-0001", "state": "review", "note": "ready for review"});
    let tool = mcp.call("task_update", &args);
    tool.refused(words, what);
    assert_eq!(tool.error_kind(), "gate", "{what}: {}", tool.envelope);
    let state = mcp.call("task_get", &json!({"id": "T-0001"})).ok()["state"].clone();
    assert_eq!(state, json!("in_progress"), "{what}: a refused hand-over changed the task");
}

fn part_states(mcp: &mut Mcp) -> Vec<(String, String)> {
    let st = mcp.call("project_status", &json!({}));
    let parts = st.ok()["parts"].as_array().cloned().unwrap_or_default();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let mut states: Vec<_> = parts.iter().map(|p| (text(&p["name"]), text(&p["state"]))).collect();
    states.sort();
    states
}

#[test]
fn acceptance_an_agent_builds_box_and_lid_over_mcp_and_the_human_sets_done() {
    // The human's side: an empty project in Git with one task file.
    let p = Project::new("box-with-lid", "");
    p.write(TASK_FILE, TASK);
    git_init(&p.dir);
    assert!(service_json(&p.dir).is_none(), "no service runs: the server starts it on demand");

    // The agent's side: nothing but the MCP server.
    let mut mcp = Mcp::spawn(&p);
    let init = mcp.initialize(VERSIONS[2]);
    assert!(init["instructions"].as_str().is_some_and(|g| g.contains("task_list")), "{init}");
    accept_take_the_task(&mut mcp);
    accept_first_attempt(&mut mcp, &p);
    accept_fix(&mut mcp);
    accept_hand_over(&mut mcp, &p);
    accept_human_sets_done(&mut mcp, &p);
    mcp.finish();
}

/// task_list → task_get → task_update in_progress → read the API reference.
fn accept_take_the_task(mcp: &mut Mcp) {
    let open = mcp.call("task_list", &json!({"state": "open"}));
    let t = &open.ok()[0];
    assert_eq!(t["id"], json!("T-0001"), "{}", open.envelope);
    assert_eq!(t["title"], json!("Box with lid and pin connection, 0.2 mm clearance"));
    assert_eq!((&t["parts"], &t["checks"]), (&json!([]), &json!([])), "a free-text task");
    let shown = mcp.call("task_get", &json!({"id": "T-0001"}));
    assert!(shown.ok()["body"].as_str().is_some_and(|b| b.contains("0.2 mm clearance")));

    let taken = mcp.call("task_update", &json!({"id": "T-0001", "state": "in_progress"}));
    assert_eq!(taken.ok()["state"], json!("in_progress"), "{}", taken.envelope);
    // AG-TK-06: nothing is bound, so a note alone opens no gate (this is
    // how the first fresh-agent run of R5 handed over unchecked work).
    gate_refuses(mcp, &["part", "check"], "review of a task with nothing bound");

    // AG-TK-05: the agent binds what it is going to build and check.
    let args = json!({"id": "T-0001", "parts": ["Box", "Lid"],
        "checks": ["pin_clearance", "lid_volume"]});
    let bound = mcp.call("task_update", &args);
    assert_eq!(
        (&bound.ok()["parts"], &bound.ok()["checks"], &bound.ok()["state"]),
        (&json!(["Box", "Lid"]), &json!(["pin_clearance", "lid_volume"]), &json!("in_progress")),
        "{}",
        bound.envelope
    );
    // Nothing exists yet: the gate names both parts and both checks.
    gate_refuses(mcp, &["Box", "Lid", "pin_clearance", "lid_volume"], "review before any work");

    let reference = mcp.call("api_reference", &json!({"search": "pin"})).text();
    assert!(
        reference.contains("`pin(d, l) -> Shape`") && reference.contains("`hole(d, l, clearance)")
    );
}

/// Parts and checks are written; the box has 0.1 mm clearance by mistake.
fn accept_first_attempt(mcp: &mut Mcp, p: &Project) {
    write_file(mcp, "values/fit.toml", FIT_VALUES);
    write_file(mcp, "parts/box.rhai", &BOX_PART.replace("{C}", "0.1"));
    write_file(mcp, "parts/lid.rhai", LID_PART);
    write_file(mcp, "checks/fit.rhai", FIT_CHECKS);
    // The first tool that needs it started the service (AG-MC-01).
    let s = Service::attach(p);
    let st = s.request("GET", "/status", None).ok();
    assert_eq!(st["parts"].as_array().map(Vec::len), Some(2), "HTTP sees the files of MCP: {st}");

    let built = mcp.call("build", &json!({"wait_s": 60}));
    let parts = &built.ok()["parts"];
    assert_eq!(
        (&parts["Box"]["state"], &parts["Lid"]["state"]),
        (&json!("built"), &json!("built"))
    );
    assert_rel(&parts["Box"]["volume"], box_volume(0.1), VOL, "volume of the first box");
    assert_rel(&parts["Lid"]["volume"], LID_VOLUME, VOL, "volume of the lid");
    // Box z ∈ [0, 12]; lid plate z ∈ [12, 14], pins down to z = 9.
    assert_vec(&parts["Box"]["bbox"]["size"], [30.0, 20.0, 12.0], 1e-6, "size of the box");
    assert_vec(&parts["Lid"]["bbox"]["min"], [-15.0, -10.0, 9.0], 1e-6, "lid bbox.min");
    assert_vec(&parts["Lid"]["bbox"]["max"], [15.0, 10.0, 14.0], 1e-6, "lid bbox.max");

    // The check measures 0.1 mm instead of 0.2 mm.
    let checked = mcp.call("check", &json!({"wait_s": 60}));
    let r = checked.ok();
    assert_eq!((r["passed"].as_u64(), r["failed"].as_u64()), (Some(1), Some(1)), "{r}");
    let checks = r["checks"].as_array().cloned().unwrap_or_default();
    let fit = checks.iter().find(|c| c["name"] == json!("pin_clearance")).expect("pin_clearance");
    assert_eq!(fit["state"], json!("failed"), "{fit}");
    let e = &fit["expectations"][0];
    assert_eq!((&e["text"], &e["passed"]), (&json!("radial clearance of the pins"), &json!(false)));
    let (actual, expected) = (e["actual"].as_f64().unwrap_or(f64::NAN), e["expected"].as_f64());
    assert!((actual - 0.1).abs() < GAP && expected == Some(0.2), "measured 0.1, wanted 0.2: {e}");

    // Red: no hand-over and no commit.
    gate_refuses(mcp, &["pin_clearance"], "review with a failed check");
    let saved = mcp.call("save_state", &json!({"message": "must not be committed"}));
    saved.refused(&["pin_clearance"], "save_state with a failed check");
    assert_eq!(saved.error_kind(), "gate", "{}", saved.envelope);
    assert!(git(&p.dir, &["rev-parse", "HEAD"]).is_err(), "a refused save_state committed");
}

/// The box reads the clearance from the value; stale states close the gate.
fn accept_fix(mcp: &mut Mcp) {
    write_file(mcp, "parts/box.rhai", &BOX_PART.replace("{C}", "value(\"clearance\")"));
    let states = part_states(mcp);
    let expected =
        [("Box", "outdated"), ("Lid", "current")].map(|(n, s)| (n.to_owned(), s.to_owned()));
    assert_eq!(states, expected, "only the changed part is stale");
    gate_refuses(mcp, &["Box"], "review with a stale part");

    let built = mcp.call("build", &json!({"wait_s": 60}));
    let r = built.ok();
    assert_eq!(
        (string_set(&r["built"]), string_set(&r["cached"])),
        (set(&["Box"]), set(&["Lid"])),
        "{r}"
    );
    assert_rel(&r["parts"]["Box"]["volume"], box_volume(0.2), VOL, "volume of the fixed box");
    // Built, but the check has not run after this build.
    gate_refuses(mcp, &["pin_clearance"], "review before the checks ran again");

    let checked = mcp.call("check", &json!({"wait_s": 60}));
    let r = checked.ok();
    assert_eq!((r["passed"].as_u64(), r["failed"].as_u64()), (Some(2), Some(0)), "{r}");
    let checks = r["checks"].as_array().cloned().unwrap_or_default();
    let fit = checks.iter().find(|c| c["name"] == json!("pin_clearance")).expect("pin_clearance");
    let actual = fit["expectations"][0]["actual"].as_f64().unwrap_or(f64::NAN);
    assert!((actual - 0.2).abs() < GAP, "the clearance is 0.2 mm: {fit}");
}

/// Measure, look, hand over with `review`, commit.
fn accept_hand_over(mcp: &mut Mcp, p: &Project) {
    // Mounted, the lid lies on the box: they touch (distance 0) and share
    // no volume (a press fit or a collision would show as common volume).
    let m = mcp.call("measure", &json!({"a": "Box", "b": "Lid"}));
    assert_rel(&m.ok()["volume"], box_volume(0.2), VOL, "volume of the box");
    assert_eq!(m.ok()["solids"], json!(1), "{}", m.envelope);
    let (distance, common) = (m.ok()["distance"].as_f64(), m.ok()["common_volume"].as_f64());
    assert!(distance.is_some_and(|d| d.abs() < 1e-6), "lid and box touch: {}", m.envelope);
    assert!(common.is_some_and(|v| v.abs() < 1e-6), "no interference: {}", m.envelope);
    // The same question with a throwaway script, lid lifted by 1 mm.
    let source = "let lifted = part(\"Lid\").move(0, 0, 1);\n\
                  print(distance(part(\"Box\"), lifted) < 0.2001);\n\
                  show(lifted, \"lifted\");\n";
    let run = mcp.call("run_script", &json!({"source": source, "wait_s": 60}));
    assert_eq!(run.ok()["printed"], json!(["true"]), "{}", run.envelope);
    // Pins from z = 9 + 1, plate up to z = 14 + 1; the volume is the lid's.
    assert_vec(&run.ok()["shapes"][0]["bbox"]["min"], [-15.0, -10.0, 10.0], 1e-6, "lifted lid");
    assert_vec(&run.ok()["shapes"][0]["bbox"]["max"], [15.0, 10.0, 15.0], 1e-6, "lifted lid");
    assert_rel(&run.ok()["shapes"][0]["volume"], LID_VOLUME, VOL, "lifted lid");

    rendered(mcp, p, &json!({"view": "iso", "width": 320, "height": 240}), (320, 240));

    // Green: the gate opens. The agent can still not accept its own work.
    let args = json!({"id": "T-0001", "state": "review", "note": "Box and lid built, checks pass"});
    assert_eq!(mcp.call("task_update", &args).ok()["state"], json!("review"));
    mcp.call("task_update", &json!({"id": "T-0001", "state": "done"}))
        .refused(&["T-0001", "done"], "the agent sets done");

    let saved = mcp.call("save_state", &json!({"message": "Box with lid, T-0001 for review"}));
    let commit = saved.ok()["commit"].as_str().unwrap_or_default().to_owned();
    let head = git(&p.dir, &["rev-parse", "HEAD"]).expect("a commit exists");
    assert!(commit.len() >= 7 && head.starts_with(&commit), "commit {commit:?} is HEAD {head}");
    let tracked = git_tracked(&p.dir);
    for file in [
        "qoob3d.toml",
        "parts/box.rhai",
        "parts/lid.rhai",
        "values/fit.toml",
        "checks/fit.rhai",
        TASK_FILE,
    ] {
        assert!(tracked.iter().any(|t| t == file), "{file} not committed: {tracked:?}");
    }
    // out/renders/*.png and the cache exist and stay out of Git.
    assert!(
        !tracked.iter().any(|t| t.starts_with("out/") || t.starts_with(".qoob3d/")),
        "{tracked:?}"
    );
    assert!(
        git(&p.dir, &["show", "HEAD:tasks/0001-box-with-lid.md"])
            .is_ok_and(|t| t.contains("state = \"review\""))
    );
}

/// The human accepts with the CLI; the task file keeps the human's words.
fn accept_human_sets_done(mcp: &mut Mcp, p: &Project) {
    let out =
        cli(&p.dir, &["task", "set", "T-0001", "done", "--note", "printed, the lid fits"], CLI);
    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    assert_eq!(out.envelope()["result"]["state"], json!("done"));

    // Only the `state` line changed and the `parts`/`checks` lines were
    // added by the binding (AG-TK-05); the human's words are byte-identical.
    let file = p.read(TASK_FILE);
    let kept: String = file
        .split_inclusive('\n')
        .filter(|l| !l.starts_with("parts") && !l.starts_with("checks"))
        .collect();
    let expected = TASK.replace("state = \"open\"", "state = \"done\"");
    assert!(kept.starts_with(expected.trim_end()), "header and body byte-identical:\n{file}");
    for key in ["parts", "checks"] {
        let lines = file.lines().filter(|l| l.starts_with(key)).count();
        assert_eq!(lines, 1, "one {key} line in the header:\n{file}");
    }
    let log: Vec<&str> =
        file.split_once("\n## Log").map(|(_, l)| l.lines().collect()).unwrap_or_default();
    // AG-TK-07: `<old> -> <new>` and the note; AG-TK-06: the hand-over entry
    // lists the bound parts and checks.
    let agent = log.iter().position(|l| {
        let bound = ["Box", "Lid", "pin_clearance", "lid_volume"];
        l.contains(" agent: in_progress -> review")
            && l.contains("Box and lid built, checks pass")
            && bound.iter().all(|name| l.contains(name))
    });
    let human =
        log.iter().position(|l| l.ends_with(" human: review -> done: printed, the lid fits"));
    assert!(agent.is_some() && agent < human, "log in order, agent then human:\n{file}");

    let shown = mcp.call("task_get", &json!({"id": "T-0001"}));
    assert_eq!(shown.ok()["state"], json!("done"), "{}", shown.envelope);
    mcp.call("task_update", &json!({"id": "T-0001", "state": "in_progress"}))
        .refused(&["T-0001"], "the agent reopens an accepted task");
    assert!(
        mcp.call("task_list", &json!({"state": "open"})).ok().as_array().is_some_and(Vec::is_empty)
    );
}

// ===========================================================================
// AG-MC-11: importable files are visible to the agent
// ===========================================================================

/// The Bambu Studio fixture of `qoob3d-core` (24 292 bytes).
const CLIP_3MF: &[u8] = include_bytes!("../../qoob3d-core/tests/fixtures/bambu_two_objects.3mf");

/// Reference files as a human drops them into the project, with distinct
/// sizes so that a size cannot match the wrong file: (path, bytes).
fn reference_files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("lib/clip.3mf", CLIP_3MF.to_vec()),
        ("lib/ref/Block.STL", vec![7u8; 684]),
        ("lib/old.Stl", b"solid x\nendsolid x\n".to_vec()),
        ("parts/bracket.step", b"ISO-10303-21;\nEND-ISO-10303-21;\n".to_vec()),
        ("values/legacy.STP", b"ISO-10303-21;\n".to_vec()),
        ("checks/fit.3MF", vec![1u8; 333]),
    ]
}

fn put_reference_files(p: &Project) {
    for (rel, bytes) in reference_files() {
        let path = p.path(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
        std::fs::write(path, bytes).expect("write reference file");
    }
}

#[test]
fn ag_mc_11_file_list_reports_importable_files_with_their_size_in_imports() {
    let p = small_project("mcp-imports");
    put_reference_files(&p);
    // Not importable (a picture is listed as a photo, AG-MC-20), or not
    // under the allowed folders: never among the imports.
    for (rel, bytes) in [
        ("lib/photo.png", b"\x89PNG".as_slice()),
        ("lib/clip.3mf.bak", b"old".as_slice()),
        ("out/A.stl", b"solid A\nendsolid A\n".as_slice()),
        (".qoob3d/cache/x.3mf", b"PK".as_slice()),
    ] {
        let path = p.path(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
        std::fs::write(path, bytes).expect("write");
    }
    let mut mcp = Mcp::open(&p);
    let list = mcp.call("file_list", &json!({}));
    let result = list.ok().clone();

    // `files` is unchanged: the text files of the project only.
    let files = string_set(&result["files"]);
    let expected = [
        "qoob3d.toml",
        "parts/a.rhai",
        "parts/b.rhai",
        "values/dims.toml",
        "checks/geometry.rhai",
        "tasks/0001-first.md",
    ];
    assert_eq!(files, set(&expected), "files unchanged: {result}");

    // `imports`: one entry per importable file, its project-relative path
    // and its size in bytes (the field names are not specified; every entry
    // must carry the path as a string and the size as a number).
    let imports =
        result["imports"].as_array().unwrap_or_else(|| panic!("no imports list: {result}"));
    let expected = reference_files();
    assert_eq!(imports.len(), expected.len(), "exactly the importable files: {result}");
    for (rel, bytes) in &expected {
        let size = bytes.len() as u64;
        let found = imports.iter().any(|entry| {
            let values: Vec<&Value> =
                entry.as_object().map(|o| o.values().collect()).unwrap_or_default();
            values.iter().any(|v| v.as_str() == Some(*rel))
                && values.iter().any(|v| v.as_u64() == Some(size))
        });
        assert!(found, "imports lists {rel} with {size} bytes: {result}");
    }
    mcp.finish();
}

#[test]
fn ag_mc_11_file_read_of_an_importable_file_names_the_import_function() {
    let p = small_project("mcp-import-read");
    put_reference_files(&p);
    let mut mcp = Mcp::open(&p);
    for (rel, function) in [
        ("lib/clip.3mf", "import_mesh"),
        ("lib/ref/Block.STL", "import_mesh"),
        ("lib/old.Stl", "import_mesh"),
        ("checks/fit.3MF", "import_mesh"),
        ("parts/bracket.step", "import_step"),
        ("values/legacy.STP", "import_step"),
    ] {
        let tool = mcp.call("file_read", &json!({"path": rel}));
        tool.refused(&[function], &format!("file_read {rel}"));
    }
    // file_write still refuses them, new or existing, and changes nothing.
    for rel in ["lib/new.stl", "lib/new.3mf", "parts/new.step", "lib/clip.3mf"] {
        let args = json!({"path": rel, "content": "solid x\nendsolid x\n"});
        mcp.call("file_write", &args).refused(&[], &format!("file_write {rel}"));
    }
    assert!(!p.path("lib/new.stl").exists() && !p.path("parts/new.step").exists());
    assert_eq!(std::fs::read(p.path("lib/clip.3mf")).ok().as_deref(), Some(CLIP_3MF));
    mcp.finish();
}

#[test]
fn ag_mc_11_the_guide_says_where_reference_files_go_and_how_to_import_them() {
    let p = small_project("mcp-import-guide");
    let mut mcp = Mcp::open(&p);
    let guide = mcp.call("guide", &json!({})).text();
    for word in ["lib/", "import_mesh", "import_step"] {
        assert!(guide.contains(word), "the guide names {word}");
    }
    mcp.finish();
}

// ===========================================================================
// AG-MC-22..24: plain pictures, edges, a photo underneath, the camera of
// photogrammetry
// ===========================================================================

/// The camera of AG-MC-17's test: 185 mm in front of the cup's front face,
/// level with z = 10, 30° high. On 300 x 200 the face covers the columns
/// 150 ± 60.5 and the rows 100 ± 20.2; the bed lies below row 100.
fn front_camera() -> Value {
    json!({"eye": [0, -200, 10], "target": [0, 0, 10], "fov_deg": 30})
}

#[test]
fn ag_mc_22_render_without_backdrop_is_transparent_and_can_show_edges_only() {
    let p = Project::new("mcp-plain", "");
    p.write("parts/cup.rhai", CUP);
    let mut mcp = Mcp::open(&p);
    let size = (300, 200);

    // As before without the options: every pixel opaque, the bed drawn.
    let (usual, pixels) = pictured(&mut mcp, &p, &json!({"camera": front_camera()}), size);
    assert!(pixels.rgba.iter().all(|pixel| pixel[3] == 255), "the usual picture is opaque");
    assert!(usual.get("background").is_none(), "{usual}");
    let bed = pixels.at(150, 160);

    let plain = json!({"camera": front_camera(), "background": "transparent"});
    let (result, pixels) = pictured(&mut mcp, &p, &plain, size);
    assert_eq!(result["background"], json!("transparent"), "{result}");
    assert!(pixels.body(150, 95) && pixels.at(150, 95)[3] == 255, "the face is there, opaque");
    // Beside and above the cup, and where the bed and its grid were.
    for (x, y) in [(20, 20), (82, 95), (150, 160), (40, 190), (280, 130)] {
        assert_eq!(pixels.at(x, y), [0, 0, 0, 0], "({x}, {y}) is empty");
    }
    assert_ne!(bed, [0, 0, 0, 0], "the usual picture has the bed there");
    // A named view works the same.
    let top = json!({"view": "top", "background": "transparent"});
    let (_, pixels) = pictured(&mut mcp, &p, &top, size);
    assert_eq!(pixels.at(3, 3), [0, 0, 0, 0], "the corner of the top view is empty");
    assert!(pixels.body(150, 30) || pixels.body(150, 40), "the cup's rim is in the top view");

    // Edges only: the face is not painted, its outline is, in yellow
    // (#FFE600) or the colour asked for. The left edge of the face is at
    // column 89.5.
    let coloured =
        |pixels: &Pixels, is: &dyn Fn([u8; 4]) -> bool| (87..=92).any(|x| is(pixels.at(x, 95)));
    let edges = json!({"camera": front_camera(), "background": "transparent", "style": "edges"});
    let (_, pixels) = pictured(&mut mcp, &p, &edges, size);
    assert_eq!(pixels.at(120, 95), [0, 0, 0, 0], "the face is not painted");
    let yellow = |p: [u8; 4]| p[0] > 200 && p[1] > 180 && p[2] < 80 && p[3] >= 128;
    assert!(coloured(&pixels, &yellow), "the outline is yellow");
    let mut green = edges.clone();
    green["edge_color"] = json!("#00FF00");
    let (_, pixels) = pictured(&mut mcp, &p, &green, size);
    let is_green = |p: [u8; 4]| p[0] < 80 && p[1] > 200 && p[2] < 80 && p[3] >= 128;
    assert!(coloured(&pixels, &is_green), "the outline is green");
    // On the scene the bodies leave the backdrop as it is.
    let on_scene = json!({"camera": front_camera(), "style": "edges"});
    let (_, pixels) = pictured(&mut mcp, &p, &on_scene, size);
    assert!(!pixels.body(120, 95) && pixels.at(120, 95)[3] == 255, "the backdrop shows");
    assert!(coloured(&pixels, &yellow), "the outline is yellow on the scene");

    let with = |key: &str, value: Value| {
        let mut arguments = json!({"camera": front_camera()});
        arguments[key] = value;
        arguments
    };
    mcp.call("render", &with("background", json!("blue"))).refused(&["background"], "a colour");
    mcp.call("render", &with("style", json!("wire"))).refused(&["style"], "an unknown style");
    let lone = with("edge_color", json!("#00FF00"));
    mcp.call("render", &lone).refused(&["edge_color"], "an edge colour without the style");
    let mut named = with("style", json!("edges"));
    named["edge_color"] = json!("green");
    mcp.call("render", &named).refused(&["#RRGGBB"], "a colour by name");
    let sheet = json!({"views": ["front", "top"], "background": "transparent"});
    mcp.call("render", &sheet).refused(&["one view"], "a transparent contact sheet");
    mcp.finish();
}

#[test]
fn ag_mc_23_render_lays_the_model_over_a_photo() {
    let p = Project::new("mcp-underlay", "");
    p.write("parts/cup.rhai", CUP);
    put_photos(&p);
    let mut mcp = Mcp::open(&p);
    // The photo fixtures are 64 x 48 with the colour (4x, 5y, 120) at
    // (x, y). On 320 x 240 every photo pixel is 5 x 5 pixels; the camera's
    // 30° are 120 / tan 15° = 447.8 px: the front face covers the columns
    // 160 ± 72.6 and the rows 120 ± 24.2.
    let over = |extra: Value| {
        let mut arguments =
            json!({"camera": front_camera(), "underlay": "lib/photos/upright.png", "width": 320});
        for (key, value) in extra.as_object().expect("object") {
            arguments[key] = value.clone();
        }
        arguments
    };
    let (result, pixels) = pictured(&mut mcp, &p, &over(json!({})), (320, 240));
    assert_eq!((&result["width"], &result["height"]), (&json!(320), &json!(240)), "{result}");
    assert_eq!(result["underlay"], json!("lib/photos/upright.png"), "{result}");
    assert_eq!(result["background"], json!("underlay"), "{result}");
    // Beside the model the photo: (10, 10) is photo pixel (2, 2), (300, 200)
    // is (60, 40); no bed, no grid.
    assert_eq!(pixels.at(10, 10), [8, 10, 120, 255]);
    assert_eq!(pixels.at(300, 200), [240, 200, 120, 255]);
    // On the face, (160, 130): the photo is (128, 130, 120) there, the model
    // covers half of it.
    let photo = [128, 130, 120, 255];
    let half = pixels.at(160, 130);
    let (_, opaque) = pictured(&mut mcp, &p, &over(json!({"opacity": 1})), (320, 240));
    let (_, clear) = pictured(&mut mcp, &p, &over(json!({"opacity": 0})), (320, 240));
    assert_eq!(clear.at(160, 130), photo, "opacity 0 shows the photo alone");
    let body = opaque.at(160, 130);
    assert!(opaque.body(160, 130), "opacity 1 shows the body: {body:?}");
    // The body is lighter than the photo in red and green: half is between.
    for k in 0..2 {
        assert!(photo[k] + 10 < half[k] && half[k] + 10 < body[k], "{photo:?} {half:?} {body:?}");
    }
    // Without sizes the longer side of the photo is 1024 pixels.
    let plain = json!({"camera": front_camera(), "underlay": "lib/photos/upright.png"});
    let default = mcp.call("render", &plain);
    let size = (&default.ok()["width"], &default.ok()["height"]);
    assert_eq!(size, (&json!(1024), &json!(768)), "{}", default.envelope);

    // A JPEG that is displayed turned (stored 64 x 48, shown 48 x 64): the
    // pixel shown at (x, y) is the stored (y, 47 − x). JPEG and HEIC are
    // decoded by the system's `sips`; where it is missing the error says so.
    let turned = json!({"camera": front_camera(), "underlay": "lib/photos/turned.jpg",
        "height": 320, "opacity": 0});
    if Path::new("/usr/bin/sips").is_file() {
        let (result, pixels) = pictured(&mut mcp, &p, &turned, (240, 320));
        assert_eq!(result["width"], json!(240), "{result}");
        // (7, 7) shows photo pixel (1, 1), stored (1, 46): (4, 230, 120).
        let corner = pixels.at(7, 7);
        let near = |got: u8, wanted: u8| got.abs_diff(wanted) <= 12;
        assert!(near(corner[0], 4) && near(corner[1], 230) && near(corner[2], 120), "{corner:?}");
    } else {
        mcp.call("render", &turned).refused(&["PNG"], "a JPEG without a decoder");
    }

    let square = over(json!({"height": 320}));
    mcp.call("render", &square).refused(&["aspect ratio", "240"], "another ratio");
    let sheet = json!({"views": ["front", "top"], "underlay": "lib/photos/upright.png"});
    mcp.call("render", &sheet).refused(&["one view"], "an underlay under a contact sheet");
    let lone = json!({"camera": front_camera(), "opacity": 0.5});
    mcp.call("render", &lone).refused(&["underlay"], "opacity without an underlay");
    mcp.call("render", &over(json!({"opacity": 2}))).refused(&["opacity"], "opacity above 1");
    std::fs::copy(p.path("lib/photos/upright.png"), p.root.join("outside.png")).expect("copy");
    for path in ["parts/cup.rhai", "../outside.png", "lib/photos/missing.png"] {
        let arguments = json!({"camera": front_camera(), "underlay": path});
        mcp.call("render", &arguments).refused(&[], &format!("underlay {path:?}"));
    }
    mcp.finish();
}

#[test]
fn ag_mc_24_render_takes_the_camera_of_photogrammetry() {
    let p = Project::new("mcp-pose", "");
    p.write("parts/cup.rhai", CUP);
    let mut mcp = Mcp::open(&p);
    let size = (300, 200);
    // The front camera as a pose: it looks along +Y, so the camera's x is
    // +X, its y (down) is −Z and its z (ahead) +Y; t = −R eye with the eye
    // (0, −200, 10) is (0, 10, 200). On a photo of 3000 x 2000 pixels 30° of
    // height are a focal length of 1000 / tan 15° = 3732.05 px.
    let pose = |extra: Value| {
        let mut camera = json!({
            "rotation": [[1, 0, 0], [0, 0, -1], [0, 1, 0]],
            "translation": [0, 10, 200],
            "focal_px": 3732.0508,
            "image_size": [3000, 2000],
        });
        for (key, value) in extra.as_object().expect("object") {
            camera[key] = value.clone();
        }
        json!({"camera": camera, "width": 300})
    };
    let (_, wanted) = pictured(&mut mcp, &p, &json!({"camera": front_camera()}), size);
    // The height follows from image_size.
    let (result, pixels) = pictured(&mut mcp, &p, &pose(json!({})), size);
    let shot = &result["views"][0];
    assert_vec(&shot["eye"], [0.0, -200.0, 10.0], 1e-4, "the eye of the pose");
    assert!((shot["fov_deg"].as_f64().unwrap_or(0.0) - 30.0).abs() < 1e-4, "{result}");
    let apart = |(a, b): (&[u8; 4], &[u8; 4])| a.iter().zip(b).any(|(x, y)| x.abs_diff(*y) > 4);
    let differing = wanted.rgba.iter().zip(&pixels.rgba).filter(|pair| apart(*pair)).count();
    assert!(differing * 1000 < pixels.rgba.len(), "{differing} pixels differ from eye and target");

    // A principal point 300 px right of and 200 px above the middle of the
    // photo moves the picture by a tenth of its size: the face to the
    // columns 180 ± 60.5 and the rows 80 ± 20.2.
    let (result, pixels) = pictured(&mut mcp, &p, &pose(json!({"center": [1800, 800]})), size);
    let center = &result["views"][0]["center"];
    let share = |i: usize| center[i].as_f64().unwrap_or(f64::NAN);
    assert!((share(0) - 0.6).abs() < 1e-9 && (share(1) - 0.4).abs() < 1e-9, "{result}");
    assert!(pixels.body(125, 75) && pixels.body(235, 75) && pixels.body(180, 65));
    assert!(!pixels.body(115, 75) && !pixels.body(245, 75) && !pixels.body(95, 95));

    // A pincushion lens, k1 = 3: the right edge of the face, 30 / 185 =
    // 0.1622 focal lengths beside the axis, is shown at 0.1622 (1 + 3 *
    // 0.1622²) = 0.1750, column 150 + 0.1750 * 373.2 = 215.3 instead of 210.5.
    let (_, bent) = pictured(&mut mcp, &p, &pose(json!({"k1": 3})), size);
    assert!(bent.body(213, 100) && !bent.body(218, 100), "the edge is at column 215");
    assert!(!wanted.body(213, 100), "and at 210.5 without the distortion");
    // The same with eye and target.
    let mut lensed = front_camera();
    lensed["k1"] = json!(3);
    let (_, again) = pictured(&mut mcp, &p, &json!({"camera": lensed}), size);
    assert!(again.body(213, 100) && !again.body(218, 100));

    let refused = |mcp: &mut Mcp, camera: Value, words: &[&str], what: &str| {
        mcp.call("render", &json!({"camera": camera, "width": 300})).refused(words, what);
    };
    let of = |extra: Value| pose(extra)["camera"].clone();
    // A barrel that folds the picture back before its corner.
    refused(&mut mcp, of(json!({"k1": -2})), &["k1", "folds"], "too strong a barrel");
    refused(
        &mut mcp,
        of(json!({"eye": [0, -200, 10]})),
        &["rotation and translation"],
        "both poses",
    );
    let skewed = json!({"rotation": [[1, 0, 0], [0, 0.5, -1], [0, 1, 0]]});
    refused(&mut mcp, of(skewed), &["rotation matrix"], "no rotation");
    let mirror = json!({"rotation": [[1, 0, 0], [0, 0, 1], [0, 1, 0]]});
    refused(&mut mcp, of(mirror), &["rotation matrix"], "a mirror");
    refused(&mut mcp, of(json!({"fov_deg": 30})), &["not several"], "two lenses");
    let mut bare = front_camera();
    bare["focal_px"] = json!(3732);
    bare.as_object_mut().expect("object").remove("fov_deg");
    refused(&mut mcp, bare.clone(), &["image_size"], "pixels without their picture");
    let mut off = front_camera();
    off["center"] = json!([1800, 800]);
    refused(&mut mcp, off, &["image_size"], "a centre without its picture");
    let square = json!({"camera": of(json!({})), "width": 300, "height": 300});
    mcp.call("render", &square).refused(&["aspect ratio", "200"], "another ratio than the photo");
    mcp.finish();
}

// ===========================================================================
// AG-RD-02: translucent parts
// ===========================================================================

/// A red block (front face y = −10, x ∈ [−20, 20], z ∈ [0, 20]) and a pane
/// of blue glass 1 mm thick in front of its right half (x ∈ [0, 40],
/// y = −50, z ∈ [0, 30]). From the front camera on 300 x 200 (373.2 px
/// focal length) the block covers the columns 150 ± 39.3 and the rows
/// 100 ± 19.6, the pane the columns 150 to 249.8 and the rows 50.1 to 125.
const WINDOW: &str = "\
part(\"Block\", #{ color: \"#C0392B\" }, |deps| box(40, 20, 20));\n\
part(\"Glass\", #{ color: \"#2850DC80\" }, |deps| box(40, 1, 30).move(20, -50, 0));\n";

#[test]
fn ag_rd_02_render_shows_what_is_behind_a_translucent_part() {
    let p = Project::new("mcp-glass", "");
    p.write("parts/window.rhai", WINDOW);
    let mut mcp = Mcp::open(&p);
    let size = (300, 200);
    let shot = |extra: Value| {
        let mut arguments = json!({"camera": front_camera(), "width": 300, "height": 200});
        for (key, value) in extra.as_object().expect("object") {
            arguments[key] = value.clone();
        }
        arguments
    };
    let pixels = Pixels::decode(&rendered(&mut mcp, &p, &shot(json!({})), size));
    let [red, through, beside, empty] =
        [(130, 100), (170, 100), (220, 80), (280, 80)].map(|(x, y)| pixels.at(x, y).map(i32::from));
    assert!(red[0] > red[1] + 60 && red[0] > red[2] + 60, "the block beside the pane: {red:?}");
    // Through the pane the block is still there, under the blue of the glass.
    assert!(through[0] > beside[0] + 30, "the block shows through: {through:?} {beside:?}");
    assert!(through[2] > red[2] + 30 && through[0] + 20 < red[0], "under glass: {through:?}");
    assert!(beside[2] > empty[2] + 30, "glass over the background: {beside:?} {empty:?}");
    // The picture of the block alone is the same beside the pane.
    let alone = shot(json!({"parts": ["Block"]}));
    let alone = Pixels::decode(&rendered(&mut mcp, &p, &alone, size));
    assert_eq!(alone.at(130, 100), pixels.at(130, 100));
    assert_eq!(alone.at(280, 80), pixels.at(280, 80));

    // Without a backdrop the pane leaves the picture half transparent.
    let plain = shot(json!({"background": "transparent"}));
    let plain = Pixels::decode(&rendered(&mut mcp, &p, &plain, size));
    let (glass, block) = (plain.at(220, 80), plain.at(170, 100));
    assert!(glass[3].abs_diff(0x80) <= 2 && glass[2] > glass[0] + 60, "half there: {glass:?}");
    assert_eq!((block[3], plain.at(280, 80)), (255, [0, 0, 0, 0]), "{block:?}");

    // Pictures that mark faces show them on bodies one cannot look through:
    // the pane of 1 mm is a thin wall, and it prints like any other part.
    let thin = shot(json!({"background": "transparent", "thin_mm": 2}));
    let thin = Pixels::decode(&rendered(&mut mcp, &p, &thin, size));
    assert!(is_thin(thin.at(220, 80)) && thin.at(220, 80)[3] == 255, "{:?}", thin.at(220, 80));
    let print = shot(json!({"background": "transparent", "print_surfaces": true}));
    let print = Pixels::decode(&rendered(&mut mcp, &p, &print, size));
    assert_eq!(print.at(220, 80)[3], 255, "{:?}", print.at(220, 80));
    // And in an edges-only picture the pane hides the block's edges behind it.
    let edges = shot(json!({"background": "transparent", "style": "edges"}));
    let edges = Pixels::decode(&rendered(&mut mcp, &p, &edges, size));
    let drawn = |x: usize| (78..=83).any(|y| edges.at(x, y)[3] >= 128);
    assert!(drawn(125) && !drawn(170), "the block's upper edge beside and behind the pane");
    mcp.finish();
}

// ===========================================================================
// AG-MC-30: a part of a photo camera's picture
// ===========================================================================

/// How many pixels of `part` differ from the pixels of `whole` at
/// `(x, y)` and beyond by more than 16 in a channel. Edges are drawn a
/// pixel wide; where they run the two pictures may round differently.
fn differing(whole: &Pixels, part: &Pixels, (x, y): (usize, usize)) -> usize {
    let rows = part.rgba.len() / part.width;
    let apart = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).any(|(p, q)| p.abs_diff(q) > 16);
    (0..rows)
        .flat_map(|row| (0..part.width).map(move |column| (column, row)))
        .filter(|&(column, row)| apart(whole.at(x + column, y + row), part.at(column, row)))
        .count()
}

/// The render of `arguments` with `crop` at `(x, y)` of `size` pixels,
/// and how many of its pixels differ from that part of the whole picture.
fn cropped(
    mcp: &mut Mcp,
    p: &Project,
    arguments: &Value,
    (x, y): (usize, usize),
    size: (u32, u32),
) -> (Value, Pixels, usize) {
    let whole = Pixels::decode(&png_of(mcp, arguments));
    let mut part = arguments.clone();
    part["crop"] = json!({"x": x, "y": y, "width": size.0, "height": size.1});
    let pixels = Pixels::decode(&rendered(mcp, p, &part, size));
    let differing = differing(&whole, &pixels, (x, y));
    (mcp.call("render", &part).ok().clone(), pixels, differing)
}

/// The PNG a successful `render` returns.
fn png_of(mcp: &mut Mcp, arguments: &Value) -> Vec<u8> {
    let tool = mcp.call("render", arguments);
    assert_eq!(tool.envelope["ok"], json!(true), "render {arguments}: {}", tool.envelope);
    base64_decode(tool.content[1]["data"].as_str().expect("image data"))
}

#[test]
fn ag_mc_30_render_shows_a_part_of_a_photo_cameras_picture() {
    let p = Project::new("mcp-crop", "");
    p.write("parts/cup.rhai", CUP);
    put_photos(&p);
    let mut mcp = Mcp::open(&p);
    // On 300 x 200 the front face covers the columns 150 ± 60.5 and the
    // rows 100 ± 20.2: the part from (120, 60) of 120 x 80 pixels shows its
    // right half and the bed beside it.
    let whole = json!({"camera": front_camera(), "parts": ["Cup"], "width": 300, "height": 200});
    let (result, pixels, differing) = cropped(&mut mcp, &p, &whole, (120, 60), (120, 80));
    assert!(differing * 100 < 120 * 80, "{differing} pixels differ from the whole picture");
    // The face ends at column 210.5 − 120 and at row 79.8 − 60.
    assert!(pixels.body(85, 40) && !pixels.body(95, 40), "the right edge of the face");
    assert!(pixels.body(40, 25) && !pixels.body(40, 14), "the upper edge of the face");
    // The image is the part; the result names it and the picture it is of.
    assert_eq!((&result["width"], &result["height"]), (&json!(120), &json!(80)), "{result}");
    assert_eq!(result["crop"], json!({"x": 120, "y": 60, "width": 120, "height": 80}), "{result}");
    assert_eq!(result["picture"], json!({"width": 300, "height": 200}), "{result}");
    // The camera is that of the whole picture: 30° on its height.
    let fov = result["views"][0]["fov_deg"].as_f64().unwrap_or(0.0);
    assert!((fov - 30.0).abs() < 1e-6, "{result}");

    // A lens with a principal point beside the middle and distortion.
    let mut lens = front_camera();
    lens["focal_px"] = json!(3732.0508);
    lens["image_size"] = json!([3000, 2000]);
    lens["center"] = json!([1800, 800]);
    lens["k1"] = json!(3);
    lens.as_object_mut().expect("object").remove("fov_deg");
    let bent = json!({"camera": lens, "parts": ["Cup"], "width": 300});
    let (_, _, differing) = cropped(&mut mcp, &p, &bent, (150, 40), (120, 80));
    assert!(differing * 100 < 120 * 80, "{differing} pixels differ with a lens");

    // Over a photo: the same part of the photo lies under it. The photo is
    // 64 x 48 with the colour (4x, 5y, 120) at (x, y), 5 x 5 pixels each on
    // 320 x 240; (12, 12) of the part from (100, 50) is photo pixel (22, 12).
    let over = json!({"camera": front_camera(), "underlay": "lib/photos/upright.png",
        "width": 320, "opacity": 0});
    let (result, pixels, differing) = cropped(&mut mcp, &p, &over, (100, 50), (100, 100));
    assert_eq!(differing, 0, "the photo under the part");
    assert_eq!(pixels.at(12, 12), [88, 60, 120, 255]);
    assert_eq!(result["picture"], json!({"width": 320, "height": 240}), "{result}");

    // A detail of a picture larger than an image may be: on 12000 x 8000
    // the face covers the columns 6000 ± 2420; around its right edge at
    // column 8420.
    let detail = |crop: Value| {
        json!({"camera": front_camera(), "parts": ["Cup"], "width": 12000, "height": 8000,
            "crop": crop})
    };
    let close = detail(json!({"x": 8320, "y": 3900, "width": 200, "height": 100}));
    let pixels = Pixels::decode(&rendered(&mut mcp, &p, &close, (200, 100)));
    assert!(pixels.body(90, 50) && !pixels.body(110, 50), "the edge at column 100 of the part");

    let large = json!({"camera": front_camera(), "width": 12000, "height": 8000});
    mcp.call("render", &large).refused(&["8192"], "a large picture without a crop");
    let outside = detail(json!({"x": 11900, "y": 0, "width": 200, "height": 100}));
    mcp.call("render", &outside).refused(&["does not lie", "12000"], "a crop over the border");
    let small = detail(json!({"x": 0, "y": 0, "width": 8, "height": 100}));
    mcp.call("render", &small).refused(&["crop.width", "16"], "a crop of 8 pixels");
    let wide = detail(json!({"x": 0, "y": 0, "width": 9000, "height": 100}));
    mcp.call("render", &wide).refused(&["crop.width", "8192"], "a crop wider than an image");
    let misspelt = detail(json!({"x": 0, "y": 0, "w": 200, "h": 100}));
    mcp.call("render", &misspelt).refused(&["crop has no"], "a crop with other keys");
    let view = json!({"view": "front", "crop": {"x": 0, "y": 0, "width": 100, "height": 100}});
    mcp.call("render", &view).refused(&["camera", "region"], "a crop of a view");
    mcp.finish();
}

// ===========================================================================
// AG-MC-20, AG-MC-21: the camera of a photo
// ===========================================================================

/// The photo fixtures of `qoob3d-core` (written by Pillow and `sips`, see
/// its `tests/fixtures/README.md`).
const PHOTOS: [&str; 7] = [
    "plain.jpg",
    "sensor.jpg",
    "turned.heic",
    "turned.jpg",
    "upright.heic",
    "upright.jpg",
    "upright.png",
];

/// Copies the photo fixtures into `lib/photos/`; their sizes in bytes.
fn put_photos(p: &Project) -> Vec<u64> {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../qoob3d-core/tests/fixtures/photo");
    let to = p.path("lib/photos");
    std::fs::create_dir_all(&to).expect("create lib/photos");
    let copied = |name: &&str| std::fs::copy(from.join(name), to.join(name)).expect("copy photo");
    PHOTOS.iter().map(copied).collect()
}

#[test]
fn ag_mc_20_photo_info_reads_the_camera_of_a_photo_in_the_project() {
    let p = small_project("mcp-photo-info");
    put_photos(&p);
    let mut mcp = Mcp::open(&p);

    // The fixtures are 64 x 48 pixels of a camera with a 5.7 mm lens that
    // is 26 mm on 35 mm film. The film diagonal, 43.2666 mm, lies on the
    // picture diagonal: upright 4:3 the height is 3/5 of it, so
    // fov = 2 atan(21.6333 / 26 * 0.6); turned (48 x 64) 4/5 of it.
    let fov = |height_share: f64| 2.0 * (21.633_307_65 / 26.0 * height_share).atan().to_degrees();
    for (name, format, size, share) in [
        ("upright.jpg", "jpeg", [64, 48], 0.6),
        ("upright.png", "png", [64, 48], 0.6),
        ("upright.heic", "heif", [64, 48], 0.6),
        ("turned.jpg", "jpeg", [48, 64], 0.8),
        ("turned.heic", "heif", [48, 64], 0.8),
    ] {
        let path = format!("lib/photos/{name}");
        let tool = mcp.call("photo_info", &json!({"path": path}));
        let photo = tool.ok();
        assert_eq!(photo["path"], json!(path), "{photo}");
        assert_eq!(photo["format"], json!(format), "{photo}");
        assert_eq!([&photo["width"], &photo["height"]], [&json!(size[0]), &json!(size[1])]);
        assert_eq!(photo["make"], json!("Qoob Optics"), "{photo}");
        assert_eq!(photo["model"], json!("Testcam 5"), "{photo}");
        assert_eq!(photo["lens_model"], json!("Testcam 5 back camera 5.7mm f/1.8"), "{photo}");
        assert_eq!(photo["taken"], json!("2026:08:14 10:22:33"), "{photo}");
        assert_eq!(photo["focal_mm"], json!(5.7), "{photo}");
        assert_eq!(photo["focal_35mm"], json!(26.0), "{photo}");
        assert_eq!(photo["focal_35mm_source"], json!("exif"), "{photo}");
        let got = photo["fov_deg"].as_f64().unwrap_or(0.0);
        assert!((got - fov(share)).abs() < 1e-4, "{name}: {got} vs {}", fov(share));
        assert_eq!(tool.envelope["warnings"], json!([]), "{name}");
    }
    let upright = mcp.call("photo_info", &json!({"path": "lib/photos/upright.jpg"}));
    assert_eq!(upright.ok()["orientation"], json!(1));
    let turned = mcp.call("photo_info", &json!({"path": "lib/photos/turned.jpg"}));
    assert_eq!(turned.ok()["orientation"], json!(6));

    // Without the 35 mm tag the sensor size gives it: 7.6 x 5.7 mm has a
    // diagonal of 9.5 mm, so 5.7 mm * 43.2666 / 9.5 = 25.96 mm.
    let sensor = mcp.call("photo_info", &json!({"path": "lib/photos/sensor.jpg"}));
    assert_eq!(sensor.ok()["focal_35mm_source"], json!("sensor size"), "{}", sensor.envelope);
    let focal = sensor.ok()["focal_35mm"].as_f64().unwrap_or(0.0);
    assert!((focal - 25.96).abs() < 0.005, "{focal}");

    // No EXIF: the size only, and the advice to let camera_solve find the lens.
    let plain = mcp.call("photo_info", &json!({"path": "lib/photos/plain.jpg"}));
    let keys: BTreeSet<&str> =
        plain.ok().as_object().expect("object").keys().map(String::as_str).collect();
    assert_eq!(keys, ["format", "height", "path", "width"].into(), "{}", plain.envelope);
    let warnings = plain.envelope["warnings"].to_string();
    assert!(warnings.contains("camera_solve") && warnings.contains("6"), "{warnings}");

    mcp.finish();
}

#[test]
fn ag_mc_20_photos_are_listed_and_read_only_inside_the_project() {
    let p = small_project("mcp-photo-files");
    let sizes = put_photos(&p);
    let mut mcp = Mcp::open(&p);

    // file_list names the photos with their sizes, apart from the text files.
    let list = mcp.call("file_list", &json!({}));
    let expected: Vec<Value> = PHOTOS
        .iter()
        .zip(&sizes)
        .map(|(name, size)| json!({"path": format!("lib/photos/{name}"), "size": size}))
        .collect();
    assert_eq!(list.ok()["photos"], json!(expected), "{}", list.envelope);
    assert!(string_set(&list.ok()["files"]).iter().all(|f| !f.contains("photos")));
    assert_eq!(list.ok()["imports"], json!([]), "{}", list.envelope);
    let parts = mcp.call("file_list", &json!({"dir": "parts"}));
    assert_eq!(parts.ok()["photos"], json!([]), "{}", parts.envelope);

    let guide = mcp.call("guide", &json!({})).text();
    for word in ["photo_info", "camera_solve", "render {camera}"] {
        assert!(guide.contains(word), "the guide names {word}");
    }

    // The text tools point to photo_info and write nothing.
    let read = mcp.call("file_read", &json!({"path": "lib/photos/upright.jpg"}));
    read.refused(&["photo_info"], "file_read of a photo");
    let write = json!({"path": "lib/photos/new.jpg", "content": "x"});
    mcp.call("file_write", &write).refused(&["photo"], "file_write of a photo");
    assert!(!p.path("lib/photos/new.jpg").exists());

    // Only pictures inside the project folders, never through a link.
    std::fs::write(p.path("lib/fake.jpg"), "not a picture").expect("write");
    let outside = p.root.join("outside.jpg");
    std::fs::copy(p.path("lib/photos/upright.jpg"), &outside).expect("copy");
    std::os::unix::fs::symlink(&outside, p.path("lib/photos/link.jpg")).expect("symlink");
    std::fs::copy(&outside, p.path("top.jpg")).expect("copy");
    for (path, words) in [
        ("lib/photos/missing.jpg", &["not a file"][..]),
        ("lib/fake.jpg", &["not a JPEG"]),
        ("parts/a.rhai", &["photos are"]),
        ("lib/photos/link.jpg", &[]),
        ("../outside.jpg", &[]),
        ("top.jpg", &["under lib/"]),
        ("lib/photos", &[]),
    ] {
        let tool = mcp.call("photo_info", &json!({"path": path}));
        tool.refused(words, &format!("photo_info {path:?}"));
    }
    mcp.call("photo_info", &json!({})).refused(&[], "photo_info without a path");
    mcp.finish();
}

/// The camera of the "photo" of the cup the tests below take: 30° high on
/// 300 x 200 pixels, from the front right above.
const EYE: [f64; 3] = [120.0, -200.0, 90.0];
const TARGET: [f64; 3] = [0.0, 0.0, 10.0];
const FOV: f64 = 30.0;
const SHOT: (u32, u32) = (300, 200);

/// Corners of the cup and of its fin (`CUP`) by name.
const MARKS: [(&str, [f64; 3]); 10] = [
    ("front left foot", [-30.0, -15.0, 0.0]),
    ("front right foot", [30.0, -15.0, 0.0]),
    ("back right foot", [30.0, 15.0, 0.0]),
    ("front left rim", [-30.0, -15.0, 20.0]),
    ("front right rim", [30.0, -15.0, 20.0]),
    ("back right rim", [30.0, 15.0, 20.0]),
    ("back left rim", [-30.0, 15.0, 20.0]),
    ("fin front top", [0.0, -5.0, 32.0]),
    ("fin back top", [0.0, 5.0, 32.0]),
    ("fin front foot", [0.0, -5.0, 2.0]),
];

fn minus(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(a: [f64; 3]) -> [f64; 3] {
    let length = dot(a, a).sqrt();
    a.map(|v| v / length)
}

/// The pixel (from the top left corner) on which the camera `EYE`,
/// `TARGET`, `FOV` on `SHOT` puts the point `point`, written out from the
/// pinhole of AG-MC-17 and not taken from the solver: +Z is up in the
/// picture, the focal length in pixels is half the height over tan(fov / 2).
fn pixel_of(point: [f64; 3]) -> [f64; 2] {
    let forward = unit(minus(TARGET, EYE));
    let right = unit(cross(forward, [0.0, 0.0, 1.0]));
    let up = cross(right, forward);
    let (w, h) = (f64::from(SHOT.0), f64::from(SHOT.1));
    let focal = 0.5 * h / (0.5 * FOV.to_radians()).tan();
    let ray = minus(point, EYE);
    let depth = dot(ray, forward);
    [0.5 * w + focal * dot(ray, right) / depth, 0.5 * h - focal * dot(ray, up) / depth]
}

/// Arguments of `camera_solve` for `marks` as the camera above sees them.
fn solve_arguments(marks: &[(&str, [f64; 3])], lens: &Value) -> Value {
    let points: Vec<Value> = marks
        .iter()
        .map(|(name, model)| json!({"name": name, "pixel": pixel_of(*model), "model": model}))
        .collect();
    let mut arguments = json!({"width": SHOT.0, "height": SHOT.1, "points": points});
    for (key, value) in lens.as_object().expect("object") {
        arguments[key] = value.clone();
    }
    arguments
}

fn triple(value: &Value) -> [f64; 3] {
    let numbers: Vec<f64> =
        value.as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
    numbers.try_into().unwrap_or_else(|_| panic!("three numbers: {value}"))
}

/// The answer names the camera above: where it stands within `tol` mm,
/// where it looks, level, and its lens within `tol` degrees.
fn assert_the_camera(result: &Value, tol: f64, what: &str) {
    let camera = &result["camera"];
    let (eye, target) = (triple(&camera["eye"]), triple(&camera["target"]));
    for axis in 0..3 {
        assert!((eye[axis] - EYE[axis]).abs() < tol, "{what}: eye {eye:?}");
    }
    // The target is any point straight ahead: compare the direction.
    let (looks, wanted) = (unit(minus(target, eye)), unit(minus(TARGET, EYE)));
    assert!(dot(looks, wanted) > 1.0 - 1e-9, "{what}: looks along {looks:?}");
    let roll = camera["roll_deg"].as_f64().unwrap_or(f64::NAN);
    assert!(roll.abs() < tol, "{what}: roll {roll}");
    let fov = camera["fov_deg"].as_f64().unwrap_or(f64::NAN);
    assert!((fov - FOV).abs() < tol, "{what}: fov {fov}");
    let keys: BTreeSet<&str> =
        camera.as_object().expect("object").keys().map(String::as_str).collect();
    assert_eq!(keys, ["eye", "fov_deg", "roll_deg", "target"].into(), "render's camera: {camera}");
}

// ===========================================================================
// AG-PJ-08: the part option `mirror`
// ===========================================================================

#[test]
fn ag_pj_08_a_mirrored_part_is_built_shown_and_exported_like_any_part() {
    let p = Project::new("mcp-mirror", "");
    // A davit on the port side (y 5..25) with a foot towards +x; its
    // counterpart is named, and a part depends on both.
    let davit = |height: u32| {
        format!(
            "part(\"Davit PS\", #{{ mirror: #{{ plane: \"xz\", name: \"Davit SB\" }}, \
               color: \"orange\" }}, |deps|\n    \
               box(10, 20, {height}).move(5, 15, 0) + box(4, 4, 2).move(12, 23, 0));\n\
             part(\"Pair\", #{{ depends: [\"Davit PS\", \"Davit SB\"] }}, |deps|\n    \
               group([deps[\"Davit PS\"], deps[\"Davit SB\"]]));\n"
        )
    };
    p.write("parts/davit.rhai", &davit(30));
    let mut mcp = Mcp::open(&p);
    let built = mcp.call("build", &json!({"wait_s": 60})).ok().clone();
    assert_eq!(built["failed"], json!([]), "{built}");
    // The status never waits for discovery: asked after the build.
    let status = mcp.call("project_status", &json!({})).ok().clone();
    let parts = status["parts"].as_array().cloned().unwrap_or_default();
    let named = |name: &str| {
        let part = parts.iter().find(|part| part["name"] == json!(name));
        part.unwrap_or_else(|| panic!("{name}: {status}")).clone()
    };
    assert_eq!(parts.len(), 3, "{status}");
    assert_eq!(named("Davit SB")["file"], json!("parts/davit.rhai"), "{status}");
    assert_eq!(named("Davit SB")["color"], json!("#FFA500"), "the colour of its original");

    let volume = 10.0 * 20.0 * 30.0 + 32.0;
    let (port, starboard) = (&built["parts"]["Davit PS"], &built["parts"]["Davit SB"]);
    assert_eq!(port["bbox"]["min"], json!([0.0, 5.0, 0.0]), "{port}");
    assert_eq!(starboard["bbox"]["min"], json!([0.0, -25.0, 0.0]), "{starboard}");
    assert_eq!(starboard["bbox"]["max"], json!([14.0, -5.0, 30.0]), "{starboard}");
    assert_rel(&starboard["volume"], volume, VOL, "the volume of the counterpart");
    assert_eq!((&starboard["valid"], &starboard["watertight"]), (&json!(true), &json!(true)));
    assert_eq!(built["parts"]["Pair"]["bbox"]["size"], json!([14.0, 50.0, 30.0]), "{built}");
    // The two do not share space, and the foot is where a mirror puts it.
    let apart = mcp.call("measure", &json!({"a": "Davit PS", "b": "Davit SB"})).ok().clone();
    assert_rel(&apart["distance"], 10.0, 1e-6, "y -5 to y 5");
    let foot = "let foot = part(\"Davit SB\") & box(4, 4, 2).move(12, -23, 0);\n\
                print(abs(volume(foot) - 32.0) < 1e-6);";
    let run = mcp.call("run_script", &json!({"source": foot, "wait_s": 60})).ok().clone();
    assert_eq!(run["printed"], json!(["true"]), "{run}");

    // A change of the original rebuilds its counterpart; nothing else is
    // built twice.
    mcp.call("file_write", &json!({"path": "parts/davit.rhai", "content": davit(40)})).ok();
    let again = mcp.call("build", &json!({"parts": ["Davit SB"], "wait_s": 60})).ok().clone();
    assert_eq!(again["built"], json!(["Davit PS", "Davit SB"]), "{again}");
    assert_eq!(again["parts"]["Davit SB"]["bbox"]["max"][2], json!(40.0), "{again}");
    let cached = mcp.call("build", &json!({"wait_s": 60})).ok().clone();
    assert_eq!(cached["built"], json!(["Pair"]), "{cached}");

    // It is exported and pictured under its name.
    let export = mcp.call("export", &json!({"parts": ["Davit SB"], "format": "stl"}));
    export.ok();
    assert!(p.path("out/Davit SB.stl").is_file(), "{}", export.envelope);
    let render = mcp.call("render", &json!({"parts": ["Davit SB"], "width": 160, "height": 120}));
    assert_eq!(render.ok()["bbox"]["min"][1], json!(-25.0), "{}", render.envelope);

    // A counterpart named like another part is a load error naming it.
    let twice = "part(\"A\", #{ mirror: \"xz\" }, |deps| box(1, 1, 1));\n\
                 part(\"A_mirror\", #{}, |deps| box(1, 1, 1));\n";
    mcp.call("file_write", &json!({"path": "parts/twice.rhai", "content": twice}));
    let double = mcp.call("build", &json!({"wait_s": 60}));
    double.refused(&["\\\"A_mirror\\\" is declared in"], "a counterpart named like a part");
    mcp.finish();
}

// ===========================================================================
// AG-SV-12: the pairs of parts that share volume
// ===========================================================================

/// A hull 40 x 20 x 10; a deck 2 thick lying on it; a mast of diameter 4
/// from z = 8 through both; an inlay 10 x 10 from z = 8 to 12 in both; a
/// part far away.
const SHIP: &str = "part(\"Hull\", #{}, |deps| box(40, 20, 10));\n\
    part(\"Deck\", #{}, |deps| box(40, 20, 2).move(0, 0, 10));\n\
    part(\"Mast\", #{}, |deps| cylinder(4, 30).move(0, 0, 8));\n\
    part(\"Inlay\", #{ print_with: \"Deck\", color: \"#202020\" }, |deps|\n    \
        box(10, 10, 4).move(10, 0, 8));\n\
    part(\"Far\", #{}, |deps| box(5, 5, 5).move(100, 0, 0));\n";

#[test]
fn ag_sv_12_overlaps_lists_every_pair_of_parts_that_shares_volume() {
    let p = Project::new("mcp-overlaps", "");
    p.write("parts/ship.rhai", SHIP);
    let mut mcp = Mcp::open(&p);
    let answer = mcp.call("overlaps", &json!({}));
    let result = answer.ok().clone();
    assert_eq!(result["parts"], json!(["Deck", "Far", "Hull", "Inlay", "Mast"]), "{result}");
    // Ten pairs; the boxes of four overlap. Hull and deck only touch.
    assert_eq!((&result["pairs"], &result["checked"]), (&json!(10), &json!(4)), "{result}");
    assert_eq!((&result["failed"], &result["unchecked"]), (&json!([]), &json!([])), "{result}");
    let found = result["overlaps"].as_array().cloned().unwrap_or_default();
    assert_eq!(found.len(), 4, "{result}");
    let pair = |a: &str, b: &str| {
        let it = found.iter().find(|o| o["a"] == json!(a) && o["b"] == json!(b));
        it.unwrap_or_else(|| panic!("{a} and {b}: {result}")).clone()
    };
    // The inlay shares 10 x 10 x 2 with the deck (z 10..12) and with the
    // hull (z 8..10), the mast π · 2² · 2 = 25.13 with each.
    let disc = std::f64::consts::PI * 8.0;
    for (a, b, volume, z) in [
        ("Deck", "Inlay", 200.0, [10.0, 12.0]),
        ("Hull", "Inlay", 200.0, [8.0, 10.0]),
        ("Deck", "Mast", disc, [10.0, 12.0]),
        ("Hull", "Mast", disc, [8.0, 10.0]),
    ] {
        let overlap = pair(a, b);
        assert_rel(&overlap["volume_mm3"], volume, 1e-4, "common volume");
        let bbox = &overlap["bbox"];
        assert_eq!([&bbox["min"][2], &bbox["max"][2]], [&json!(z[0]), &json!(z[1])], "{overlap}");
    }
    let inlay = pair("Hull", "Inlay");
    assert_eq!(inlay["bbox"]["min"], json!([5.0, -5.0, 8.0]), "{inlay}");
    assert_eq!(inlay["bbox"]["max"], json!([15.0, 5.0, 10.0]), "{inlay}");
    assert_eq!(inlay["bbox"]["size"], json!([10.0, 10.0, 2.0]), "{inlay}");
    // The largest first.
    let volumes: Vec<f64> = found.iter().filter_map(|o| o["volume_mm3"].as_f64()).collect();
    assert!(volumes.windows(2).all(|w| w[0] >= w[1] - 1e-6), "{volumes:?}");

    // Small overlaps can be left out, and parts chosen.
    let big = mcp.call("overlaps", &json!({"min_mm3": 100})).ok().clone();
    assert_eq!(big["overlaps"].as_array().map(Vec::len), Some(2), "{big}");
    assert_eq!(big["min_mm3"], json!(100.0), "{big}");
    let two = mcp.call("overlaps", &json!({"parts": ["Hull", "Deck"]})).ok().clone();
    assert_eq!(
        (&two["pairs"], &two["checked"], &two["overlaps"]),
        (&json!(1), &json!(0), &json!([]))
    );
    let mast = mcp.call("overlaps", &json!({"parts": ["Mast", "Hull", "Far"]})).ok().clone();
    assert_eq!(mast["overlaps"].as_array().map(Vec::len), Some(1), "{mast}");
    assert_eq!(
        (&mast["overlaps"][0]["a"], &mast["overlaps"][0]["b"]),
        (&json!("Hull"), &json!("Mast"))
    );

    mcp.call("overlaps", &json!({"parts": ["Hull"]})).refused(&["two parts"], "one part");
    mcp.call("overlaps", &json!({"parts": ["Hull", "Nope"]})).refused(&["Nope"], "an unknown part");
    mcp.call("overlaps", &json!({"min_mm3": -1})).refused(&["min_mm3"], "a negative volume");
    // A part that does not build is named, nothing is compared.
    p.write("parts/broken.rhai", "part(\"Broken\", #{}, |deps| box(0, 1, 1));\n");
    mcp.call("overlaps", &json!({})).refused(&["Broken"], "a part that fails");
    mcp.finish();
}

// ===========================================================================
// AG-MC-25: the edges of the model as a photo camera sees them
// ===========================================================================

/// A plate 20 wide at y = 0..1 and, 20 mm behind it, a bar 60 long.
const PLATE_AND_BAR: &str = "part(\"Plate\", #{}, |deps| box(20, 1, 20).move(0, 0.5, 0));\n\
    part(\"Bar\", #{}, |deps| box(60, 2, 4).move(0, 21, 8));\n";

/// The lines of an answer of `camera_edges` that belong to `part`.
fn lines_of(result: &Value, part: &str) -> Vec<Value> {
    let lines = result["lines"].as_array().cloned().unwrap_or_default();
    lines.into_iter().filter(|line| line["part"] == json!(part)).collect()
}

/// The pixels of a line.
fn pixels_of(line: &Value) -> Vec<[f64; 2]> {
    let number = |v: &Value| v.as_f64().unwrap_or(f64::NAN);
    let pixels = line["pixels"].as_array().cloned().unwrap_or_default();
    pixels.iter().map(|p| [number(&p[0]), number(&p[1])]).collect()
}

/// A camera 200 mm in front of the plate, level with its middle, 30° on
/// 600 rows (f = 300 / tan 15° = 1119.62 px), with `extra` arguments.
fn edges_shot(extra: &Value) -> Value {
    let camera = json!({"eye": [0, -200, 10], "target": [0, 0, 10], "fov_deg": 30});
    let mut arguments = json!({"camera": camera, "width": 800, "height": 600});
    for (key, value) in extra.as_object().expect("object") {
        arguments[key] = value.clone();
    }
    arguments
}

#[test]
fn ag_mc_25_camera_edges_gives_the_visible_edges_in_pixels() {
    let p = Project::new("mcp-edges", "");
    p.write("parts/kit.rhai", PLATE_AND_BAR);
    let mut mcp = Mcp::open(&p);
    let answer = mcp.call("camera_edges", &edges_shot(&json!({})));
    let result = answer.ok().clone();
    assert_eq!(answer.envelope["warnings"], json!([]), "{}", answer.envelope);
    assert_eq!([&result["width"], &result["height"]], [&json!(800.0), &json!(600.0)]);
    assert_eq!(result["focal_px"], json!(1119.62), "{result}");
    assert_eq!((&result["short"], &result["dropped"]), (&json!(0), &json!(0)), "{result}");
    assert!(answer.content.len() == 1, "no picture comes with the lines");

    // The plate is whole: the outline of its front face, 10 mm at 200 mm
    // are 55.98 px around the middle of the picture.
    let plate = lines_of(&result, "Plate");
    assert_eq!(plate.len(), 1, "{result}");
    assert_eq!(plate[0]["kind"], json!("outline"), "{result}");
    assert_eq!(plate[0]["depth_mm"], json!([200.0, 200.0]), "{result}");
    let corners = pixels_of(&plate[0]);
    assert!(corners.len() == 5 && corners[0] == corners[4], "closed: {corners:?}");
    for corner in &corners {
        let off = [(corner[0] - 400.0).abs(), (corner[1] - 300.0).abs()];
        assert!(off.iter().all(|o| (o - 55.98).abs() < 0.06), "{corners:?}");
    }
    assert!(plate[0]["length_px"].as_f64().is_some_and(|l| (l - 447.8).abs() < 0.2));
    assert!(plate[0]["model"].is_null(), "model points only on request: {result}");

    // The bar shows left and right of the plate: its ends x = ±30 at 220 mm
    // are 152.68 px from the middle, the plate cuts it at 55.98 px (found
    // within the 2 px a piece of an edge is long).
    let bar = lines_of(&result, "Bar");
    assert_eq!(bar.len(), 2, "{result}");
    for side in &bar {
        assert_eq!(side["depth_mm"], json!([220.0, 220.0]), "{result}");
        let away: Vec<f64> = pixels_of(side).iter().map(|p| (p[0] - 400.0).abs()).collect();
        let outer = away.iter().copied().fold(0.0, f64::max);
        let inner = away.iter().copied().fold(f64::INFINITY, f64::min);
        assert!((outer - 152.68).abs() < 0.06, "the end of the bar: {side}");
        assert!((inner - 55.98).abs() <= 1.06, "cut by the plate: {side}");
    }
    assert_eq!(result["lines"].as_array().map(Vec::len), Some(3), "{result}");
    mcp.finish();
}

/// `kinds` chooses the lines before `max_lines` cuts the list: a long
/// outline must not push out the creases that were asked for.
#[test]
fn ag_mc_25_the_limits_of_camera_edges_count_only_the_kinds_asked_for() {
    let p = Project::new("mcp-edges-kinds", "");
    p.write("parts/cube.rhai", "part(\"Cube\", #{}, |deps| box(10, 10, 10));\n");
    let mut mcp = Mcp::open(&p);
    // From a corner above: one outline, the longest line, and three creases.
    let mut found = |extra: Value| {
        let mut call = json!({"camera": {"eye": [-60, -80, 65], "target": [0, 0, 5]}});
        for (key, value) in extra.as_object().into_iter().flatten() {
            call[key] = value.clone();
        }
        let answer = mcp.call("camera_edges", &call);
        let result = answer.ok().clone();
        let kinds: Vec<String> = result["lines"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l["kind"].as_str().map(str::to_owned))
            .collect();
        (kinds, result, answer.envelope["warnings"].to_string())
    };
    let (kinds, all, _) = found(json!({}));
    assert_eq!(kinds, ["outline", "crease", "crease", "crease"], "{all}");
    let (kinds, result, warnings) = found(json!({"kinds": ["crease"], "max_lines": 2}));
    assert_eq!(kinds, ["crease", "crease"], "{result}");
    assert_eq!(result["dropped"], json!(1), "one more crease: {result}");
    assert!(!warnings.contains("no edge"), "{warnings}");
    let (kinds, result, warnings) = found(json!({"kinds": ["outline"], "max_lines": 1}));
    assert_eq!((kinds.len(), &result["dropped"]), (1, &json!(0)), "{result}");
    assert_eq!(warnings, "[]", "no outline is left out");
    // The three creases are shorter than this, the outline is not asked for.
    let (kinds, result, _) = found(json!({"kinds": ["outline"], "min_px": 200}));
    assert_eq!((kinds.len(), &result["short"]), (1, &json!(0)), "{result}");
    mcp.finish();
}

#[test]
fn ag_mc_25_camera_edges_takes_parts_scripts_limits_and_any_camera() {
    let p = Project::new("mcp-edges-options", "");
    p.write("parts/kit.rhai", PLATE_AND_BAR);
    let mut mcp = Mcp::open(&p);
    let with = |extra: Value| edges_shot(&extra);
    let plate = mcp.call("camera_edges", &with(json!({"parts": ["Plate"]}))).ok().clone();
    let corners = pixels_of(&plate["lines"][0]);
    assert_eq!(corners.len(), 5, "{plate}");

    // Only the bar: the plate is not listed, but it still hides the
    // middle of the bar as in the photo.
    let alone = mcp.call("camera_edges", &with(json!({"parts": ["Bar"]}))).ok().clone();
    assert_eq!(lines_of(&alone, "Bar").len(), 2, "{alone}");
    assert_eq!(alone["lines"].as_array().map(Vec::len), Some(2), "{alone}");
    // The points on the model on request: the plate's face is y = 0.
    let model = mcp.call("camera_edges", &with(json!({"model_points": true}))).ok().clone();
    let points = lines_of(&model, "Plate")[0]["model"].as_array().cloned().unwrap_or_default();
    assert_eq!(points.len(), 5, "{model}");
    assert!(points.iter().all(|point| point[1] == json!(0.0)), "{points:?}");
    assert!(points.iter().all(|point| point[0].as_f64().is_some_and(|x| x.abs() == 10.0)));
    // The shapes of a script instead of the parts.
    let script = with(json!({"source": "show(box(20, 1, 20).move(0, 0.5, 0), \"face\");"}));
    let shown = mcp.call("camera_edges", &script).ok().clone();
    assert_eq!(lines_of(&shown, "face").len(), 1, "{shown}");
    assert_eq!(pixels_of(&shown["lines"][0]), corners, "the plate again: {shown}");

    // Limits: the longest line, lines of one kind, long lines only.
    let one = mcp.call("camera_edges", &with(json!({"max_lines": 1})));
    assert_eq!(one.ok()["lines"].as_array().map(Vec::len), Some(1), "{}", one.envelope);
    assert_eq!(one.ok()["dropped"], json!(2), "{}", one.envelope);
    assert!(one.envelope["warnings"].to_string().contains("max_lines"), "{}", one.envelope);
    let creases = mcp.call("camera_edges", &with(json!({"kinds": ["crease"]})));
    assert_eq!(creases.ok()["lines"], json!([]), "seen from the front: {}", creases.envelope);
    assert!(creases.envelope["warnings"].to_string().contains("no edge"), "{}", creases.envelope);
    let long = mcp.call("camera_edges", &with(json!({"min_px": 400}))).ok().clone();
    assert_eq!(lines_of(&long, "Plate").len(), 1, "{long}");
    assert_eq!(long["short"], json!(2), "the two sides of the bar: {long}");

    // The camera of photogrammetry with a lens distortion: looking along +Y
    // from (0, −200, 10) is R = [x; −z; y], t = −R eye = (0, 10, 200). The
    // corner (10, 0, 20) is (10, −10, 200) for the camera: x = 0.05,
    // y = −0.05, scaled by 1 − 0.1 · 0.005, with f = 1000 px.
    let pose = json!({"rotation": [[1, 0, 0], [0, 0, -1], [0, 1, 0]], "translation": [0, 10, 200],
        "focal_px": 1000, "image_size": [800, 600], "k1": -0.1});
    let posed = json!({"camera": pose, "width": 800, "parts": ["Plate"]});
    let posed = mcp.call("camera_edges", &posed).ok().clone();
    assert_eq!(posed["focal_px"], json!(1000.0), "{posed}");
    assert_eq!(posed["height"], json!(600.0), "from the photo's ratio: {posed}");
    let bent = pixels_of(&posed["lines"][0]);
    let corner =
        bent.iter().any(|p| (p[0] - 449.975).abs() < 0.06 && (p[1] - 250.025).abs() < 0.06);
    assert!(corner, "{bent:?}");

    // What is wrong with a call is said.
    mcp.call("camera_edges", &json!({})).refused(&["camera"], "no camera");
    mcp.call("camera_edges", &with(json!({"kinds": ["edge"]}))).refused(&["outline"], "a kind");
    mcp.call("camera_edges", &with(json!({"max_lines": 0}))).refused(&["max_lines"], "no lines");
    let both = with(json!({"parts": ["Bar"], "source": "show(box(1, 1, 1), \"b\");"}));
    mcp.call("camera_edges", &both).refused(&["parts or source"], "parts and a script");
    mcp.call("camera_edges", &with(json!({"parts": ["Mast"]}))).refused(&["Mast"], "no such part");
    let blind = json!({"camera": {"eye": [0, 0, 5], "target": [0, 0, 5]}});
    mcp.call("camera_edges", &blind).refused(&["eye", "target"], "a camera without direction");
    mcp.finish();
}

#[test]
fn ag_mc_21_camera_solve_finds_the_camera_and_render_takes_it() {
    let p = Project::new("mcp-camera-solve", "");
    p.write("parts/cup.rhai", CUP);
    let mut mcp = Mcp::open(&p);

    // With the lens known the camera is found from the ten corners.
    let given = mcp.call("camera_solve", &solve_arguments(&MARKS, &json!({"fov_deg": FOV})));
    let result = given.ok().clone();
    assert_the_camera(&result, 1e-3, "lens given");
    assert_eq!(result["lens"], json!("given"), "{result}");
    assert_eq!([&result["width"], &result["height"]], [&json!(300), &json!(200)], "{result}");
    assert!(result["rms_px"].as_f64().is_some_and(|rms| rms < 0.01), "{result}");
    assert!(result["max_px"].as_f64().is_some_and(|max| max < 0.01), "{result}");
    assert_eq!(given.envelope["warnings"], json!([]), "{}", given.envelope);
    // 30° on 200 rows are 100 / tan 15° = 373.21 px; the diagonal of
    // 300 x 200, 360.56 px, is 43.2666 mm of film: 44.78 mm.
    let focal = result["focal_mm"].as_f64().unwrap_or(0.0);
    assert!((focal - 44.78).abs() < 0.01, "{focal}");
    // 120² + 200² + 80² = 60 800: the eye is 246.58 mm from the target,
    // and about as far from the middle of the points.
    let distance = result["distance_mm"].as_f64().unwrap_or(0.0);
    assert!((distance - 246.58).abs() < 15.0, "{distance}");
    let points = result["points"].as_array().cloned().unwrap_or_default();
    assert_eq!(points.len(), MARKS.len(), "{result}");
    for (point, (name, model)) in points.iter().zip(MARKS) {
        assert_eq!(point["name"], json!(name), "{point}");
        let (said, wanted) = (&point["projected"], pixel_of(model));
        let off = |i: usize| (said[i].as_f64().unwrap_or(f64::NAN) - wanted[i]).abs();
        assert!(off(0) < 0.02 && off(1) < 0.02, "{name}: {said} vs {wanted:?}");
        assert!(point["error_px"].as_f64().is_some_and(|e| e < 0.01), "{point}");
    }

    // The same lens as focal length, and four points are enough for it.
    let four =
        solve_arguments(&[MARKS[0], MARKS[2], MARKS[4], MARKS[8]], &json!({"focal_mm": focal}));
    let few = mcp.call("camera_solve", &four);
    assert!(few.ok()["rms_px"].as_f64().is_some_and(|rms| rms < 0.01), "{}", few.envelope);

    // Without a lens it is found too.
    let free = mcp.call("camera_solve", &solve_arguments(&MARKS, &json!({})));
    assert_the_camera(free.ok(), 0.01, "lens solved");
    assert_eq!(free.ok()["lens"], json!("solved"), "{}", free.envelope);
    assert_eq!(free.envelope["warnings"], json!([]), "{}", free.envelope);

    // `camera` is the argument of render: the picture is the one of the
    // camera the pixels came from, and the cup is where they say.
    let (_, original) = pictured(
        &mut mcp,
        &p,
        &json!({"camera": {"eye": EYE, "target": TARGET, "fov_deg": FOV}}),
        SHOT,
    );
    let (shot, solved) = pictured(&mut mcp, &p, &json!({"camera": result["camera"]}), SHOT);
    assert_eq!(shot["view"], json!("camera"), "{shot}");
    // The solver's target is another point on the same line of sight, so
    // the two view matrices differ in their last f32 bits: shades differ by
    // a level or two, pixels on edges by a little more, none by much.
    let apart = |(a, b): (&[u8; 4], &[u8; 4])| {
        a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0)
    };
    let apart: Vec<u8> = original.rgba.iter().zip(&solved.rgba).map(apart).collect();
    let clearly = apart.iter().filter(|d| **d > 4).count();
    assert!(clearly * 1000 < apart.len(), "{clearly} pixels differ by more than 4 levels");
    assert!(apart.iter().all(|d| *d <= 32), "a pixel differs by {:?} levels", apart.iter().max());
    // The middles of the front face (y = −15) and of the right face (x = 30).
    for point in [[0.0, -15.0, 10.0], [30.0, 0.0, 10.0]] {
        let [u, v] = pixel_of(point).map(|c| c as usize);
        assert!(solved.body(u, v), "the cup covers ({u}, {v}), the pixel of {point:?}");
    }
    mcp.finish();
}

#[test]
fn ag_mc_21_camera_solve_says_what_the_points_leave_open() {
    let p = Project::new("mcp-camera-doubt", "");
    let mut mcp = Mcp::open(&p);

    // One point read 25 px beside its place: half a percent of the diagonal
    // (360.56 px) is 1.8 px, the fit is worse and the point is named.
    let mut misread = solve_arguments(&MARKS, &json!({"fov_deg": FOV}));
    let pixel = pixel_of(MARKS[7].1);
    misread["points"][7]["pixel"] = json!([pixel[0] + 20.0, pixel[1] - 15.0]);
    let tool = mcp.call("camera_solve", &misread);
    assert!(tool.ok()["rms_px"].as_f64().is_some_and(|rms| rms > 1.8), "{}", tool.envelope);
    let warnings = tool.envelope["warnings"].to_string();
    assert!(warnings.contains("fits poorly") && warnings.contains("fin front top"), "{warnings}");
    let worst = &tool.ok()["points"][7]["error_px"];
    assert_eq!(*worst, tool.ok()["max_px"], "the misread point is the worst: {}", tool.envelope);

    // Points without a name are named by their place in the list.
    misread["points"][7].as_object_mut().expect("object").remove("name");
    let tool = mcp.call("camera_solve", &misread);
    assert!(tool.envelope["warnings"].to_string().contains("points[7]"), "{}", tool.envelope);

    // Six points on the bed with the lens to be found: flagged as flat.
    let bed: Vec<(&str, [f64; 3])> =
        [[-30.0, -15.0], [30.0, -15.0], [30.0, 15.0], [-30.0, 15.0], [5.0, 0.0], [-12.0, 9.0]]
            .iter()
            .map(|[x, y]| ("on the bed", [*x, *y, 0.0]))
            .collect();
    let flat = mcp.call("camera_solve", &solve_arguments(&bed, &json!({})));
    assert!(flat.envelope["warnings"].to_string().contains("one plane"), "{}", flat.envelope);
    let known = mcp.call("camera_solve", &solve_arguments(&bed, &json!({"fov_deg": FOV})));
    assert_the_camera(known.ok(), 1e-3, "flat points, lens given");
    assert!(!known.envelope["warnings"].to_string().contains("one plane"), "{}", known.envelope);

    let with = |change: &dyn Fn(&mut Value)| {
        let mut arguments = solve_arguments(&MARKS, &json!({"fov_deg": FOV}));
        change(&mut arguments);
        arguments
    };
    let three = solve_arguments(&MARKS[..3], &json!({"fov_deg": FOV}));
    mcp.call("camera_solve", &three).refused(&["3 points", "4"], "three points");
    let five = solve_arguments(&MARKS[..5], &json!({}));
    mcp.call("camera_solve", &five).refused(&["5 points", "6", "focal_mm"], "five, no lens");
    let line: Vec<(&str, [f64; 3])> = (0..6).map(|i| ("line", [f64::from(i), 0.0, 0.0])).collect();
    let line = solve_arguments(&line, &json!({"fov_deg": FOV}));
    mcp.call("camera_solve", &line).refused(&["one line"], "points on a line");
    for (what, words, arguments) in [
        ("two lenses", &["focal_mm or fov_deg"][..], with(&|a| a["focal_mm"] = json!(45))),
        ("no width", &["width"], with(&|a| a["width"] = json!(0))),
        ("no height", &["height"], with(&|a| a["height"] = Value::Null)),
        ("a wide lens", &["fov_deg"], with(&|a| a["fov_deg"] = json!(180))),
        ("no points", &["points"], with(&|a| a["points"] = json!("all"))),
        (
            "a point without a place",
            &["points[1]"],
            with(&|a| a["points"][1]["model"] = json!([1, 2])),
        ),
        ("a misspelt key", &["points[0]"], with(&|a| a["points"][0]["px"] = json!([1, 2]))),
        (
            "a point that is no number",
            &["points[2]"],
            with(&|a| a["points"][2]["pixel"] = json!(["a", 2])),
        ),
    ] {
        mcp.call("camera_solve", &arguments).refused(words, what);
    }
    mcp.finish();

    // AG-MC-13: it needs no project, photo_info does.
    let mut mcp = Mcp::open_workspace(&p);
    let solved = mcp.call("camera_solve", &solve_arguments(&MARKS, &json!({"fov_deg": FOV})));
    assert_the_camera(solved.ok(), 1e-3, "workspace server");
    let photo = mcp.call("photo_info", &json!({"path": "lib/photos/upright.jpg"}));
    photo.refused(&["in_project"], "photo_info without a project");
    put_photos(&p);
    let named = json!({"path": "lib/photos/upright.jpg", "in_project": "project"});
    assert_eq!(mcp.call("photo_info", &named).ok()["width"], json!(64));
    mcp.finish();
}

/// Edges of the cup (`CUP`) by name: the front rim and foot, the right
/// rim, the left front corner and the front of the fin.
const CUP_LINES: [(&str, [[f64; 3]; 2]); 5] = [
    ("front rim", [[-30.0, -15.0, 20.0], [30.0, -15.0, 20.0]]),
    ("front foot", [[-30.0, -15.0, 0.0], [30.0, -15.0, 0.0]]),
    ("right rim", [[30.0, -15.0, 20.0], [30.0, 15.0, 20.0]]),
    ("left front corner", [[-30.0, -15.0, 0.0], [-30.0, -15.0, 20.0]]),
    ("fin front", [[0.0, -5.0, 2.0], [0.0, -5.0, 32.0]]),
];

/// `lines` of `camera_solve`: three pixels along every edge of `CUP_LINES`
/// as the camera of the photo sees it, none at an end.
fn cup_lines() -> Value {
    let lines: Vec<Value> = CUP_LINES
        .iter()
        .map(|(name, [a, b])| {
            let along = |t: f64| pixel_of(std::array::from_fn(|k| a[k] + t * (b[k] - a[k])));
            json!({"name": name, "model": [a, b], "pixels": [along(0.2), along(0.5), along(0.8)]})
        })
        .collect();
    json!(lines)
}

#[test]
fn ag_mc_32_camera_solve_adjusts_a_camera_to_lines_of_the_photo() {
    let p = Project::new("mcp-camera-lines", "");
    let mut mcp = Mcp::open(&p);
    // A camera a few pixels off, as an earlier answer may be: moved by
    // some millimetres and rolled by half a degree.
    let start = json!({"eye": [124.0, -206.0, 93.0], "target": TARGET, "roll_deg": 0.5,
        "fov_deg": FOV});
    let refine = json!({"width": SHOT.0, "height": SHOT.1, "start": start, "lines": cup_lines(),
        "fov_deg": FOV});
    let tool = mcp.call("camera_solve", &refine);
    let result = tool.ok().clone();
    assert_the_camera(&result, 1e-3, "adjusted to lines");
    assert_eq!(result["refined"], json!(true), "{result}");
    assert_eq!(result["points"], json!([]), "{result}");
    let lines = result["lines"].as_array().cloned().unwrap_or_default();
    assert_eq!(lines.len(), CUP_LINES.len(), "{result}");
    for (line, (name, _)) in lines.iter().zip(CUP_LINES) {
        assert_eq!((&line["name"], &line["pixels"]), (&json!(name), &json!(3)), "{line}");
        assert!(line["rms_px"].as_f64().is_some_and(|rms| rms < 0.01), "{line}");
    }
    assert_eq!(tool.envelope["warnings"], json!([]), "{}", tool.envelope);

    // A line read at the wrong edge is named as far off the others.
    let mut misread = refine.clone();
    misread["lines"][4]["pixels"][1][0] = json!(pixel_of([0.0, -5.0, 17.0])[0] + 12.0);
    let tool = mcp.call("camera_solve", &misread);
    let warnings = tool.envelope["warnings"].to_string();
    assert!(warnings.contains("far off") && warnings.contains("fin front"), "{warnings}");
    // max_px is the largest error of all, the pixels on lines included.
    let result = tool.ok().clone();
    let fin = result["lines"][4]["max_px"].as_f64().unwrap_or(0.0);
    assert!(fin > 5.0 && result["max_px"].as_f64() == Some(fin), "{result}");

    // Points and lines together, with k1 found: a pinhole has none.
    let mut both = solve_arguments(&MARKS, &json!({"fov_deg": FOV}));
    both["lines"] = cup_lines();
    both["solve_k1"] = json!(true);
    let tool = mcp.call("camera_solve", &both);
    let result = tool.ok().clone();
    assert_eq!(result["k1"], json!("solved"), "{result}");
    let k1 = result["camera"]["k1"].as_f64().unwrap_or(0.0);
    assert!(k1.abs() < 1e-4, "{result}");
    assert!(result["rms_px"].as_f64().is_some_and(|rms| rms < 0.01), "{result}");
    // How well the pixels fix it: a k1 of 0 within its sigma is no k1.
    let sigma = result["k1_sigma"].as_f64().unwrap_or(0.0);
    let reach = result["k1_reach"].as_f64().unwrap_or(-1.0);
    assert!(sigma > 0.0 && (0.0..=1.0).contains(&reach), "{result}");
    assert!(result["rms_px_without_k1"].as_f64().is_some_and(|rms| rms < 0.01), "{result}");
    // The lens was given: the pinhole with the focal length found as well.
    let found = &result["without_k1_focal_found"];
    assert!(found["rms_px"].as_f64().is_some_and(|rms| rms < 0.01), "{result}");
    assert!(found["focal_mm"].as_f64().is_some_and(|mm| mm > 0.0), "{result}");
    let warnings = tool.envelope["warnings"].to_string();
    assert!(warnings.contains("not told apart from 0"), "{warnings}");

    let with = |change: &dyn Fn(&mut Value)| {
        let mut arguments = refine.clone();
        change(&mut arguments);
        arguments
    };
    for (what, words, arguments) in [
        (
            "too few pixels",
            &["equations", "8"][..],
            with(&|a| a["lines"] = json!([a["lines"][0].clone(), a["lines"][1].clone()])),
        ),
        ("no start, no points", &["points", "start"], with(&|a| a["start"] = Value::Null)),
        (
            "a line of one point",
            &["lines[2]"],
            with(&|a| a["lines"][2]["model"] = json!([[0, 0, 0]])),
        ),
        ("a misspelt key", &["lines[0]"], with(&|a| a["lines"][0]["px"] = json!([[1, 2]]))),
        ("lines that are no list", &["lines"], with(&|a| a["lines"] = json!("rim"))),
        ("a start without eye", &["start"], with(&|a| a["start"] = json!({"target": TARGET}))),
        ("k1 as a word", &["solve_k1"], with(&|a| a["solve_k1"] = json!("yes"))),
    ] {
        mcp.call("camera_solve", &arguments).refused(words, what);
    }
    mcp.finish();
}

// ===========================================================================
// AG-MC-13..16: the workspace server `qoob3d mcp --root <ROOT>`
// ===========================================================================

/// The tools without a project (AG-MC-13).
const GLOBAL: [&str; 3] = ["guide", "api_reference", "camera_solve"];
/// C = box(10, 10, 10) → 1000 mm³.
const PART_C: &str = "part(\"C\", #{}, |deps| box(10, 10, 10));\n";

impl Mcp {
    /// `qoob3d mcp --root <ROOT>`, initialized. ROOT is the root folder of
    /// `p`, so the workspace holds the project `project` (and `mcp.log`,
    /// which is no project).
    fn open_workspace(p: &Project) -> Self {
        let mut mcp = Self::spawn_workspace_uninitialized(p);
        mcp.initialize(VERSIONS[2]);
        mcp
    }

    /// As [`Self::open_workspace`], before `initialize`.
    fn spawn_workspace_uninitialized(p: &Project) -> Self {
        let mut command = Command::new(BIN);
        command.args(["mcp", "--root"]).arg(&p.root).current_dir(&p.root);
        Self::start(&mut command, p)
    }
}

/// A second project of a workspace: its service is stopped on drop
/// (`Project` knows only its own folder). Declare it after the `Project`.
struct Sibling(PathBuf);

impl Sibling {
    /// The folder `name` beside the project of `p`.
    fn of(p: &Project, name: &str) -> Self {
        Self(p.root.join(name))
    }

    /// Writes `qoob3d.toml` and `files`, so the folder is a project.
    fn written(p: &Project, name: &str, files: &[(&str, &str)]) -> Self {
        let sibling = Self::of(p, name);
        let config = format!("[project]\nname = \"{name}\"\nunits = \"mm\"\n");
        for (rel, text) in [("qoob3d.toml", config.as_str())].iter().chain(files) {
            let path = sibling.0.join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
            std::fs::write(&path, text).expect("write project file");
        }
        sibling
    }
}

impl Drop for Sibling {
    fn drop(&mut self) {
        stop_service(&self.0);
    }
}

/// The names `project_list` answers.
fn listed_projects(mcp: &mut Mcp) -> Vec<String> {
    let listed = mcp.call("project_list", &json!({}));
    let projects = listed.ok()["projects"].as_array().cloned().unwrap_or_default();
    projects.iter().filter_map(|p| p["name"].as_str().map(str::to_owned)).collect()
}

#[test]
fn ag_mc_13_a_workspace_server_adds_in_project_to_every_project_tool() {
    let p = small_project("mcp-ws-tools");
    let mut mcp = Mcp::open_workspace(&p);
    let listed = mcp.result("tools/list", &json!({}))["tools"].clone();
    let tools = listed.as_array().cloned().unwrap_or_default();
    let names: BTreeSet<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    let mut expected: BTreeSet<&str> = TOOLS.iter().map(|t| t.0).collect();
    expected.extend(["project_list", "project_create"]);
    assert_eq!(names, expected);
    assert_eq!(tools.len(), TOOLS.len() + 2, "no tool is listed twice");

    let schema_of = |name: &str| -> Value {
        let tool = tools.iter().find(|t| t["name"] == json!(name));
        tool.unwrap_or_else(|| panic!("{name} not listed"))["inputSchema"].clone()
    };
    let properties = |schema: &Value| -> BTreeSet<String> {
        schema["properties"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default()
    };
    for (name, arguments, required) in TOOLS {
        let schema = schema_of(name);
        // Exactly the arguments of the single-project server, plus the
        // project for every tool that works on one.
        let bound = !GLOBAL.contains(&name);
        let extra: &[&str] = if bound { &["in_project"] } else { &[] };
        let all = |items: &[&str]| set(&[items, extra].concat());
        assert_eq!(properties(&schema), all(arguments), "{name}: arguments");
        assert_eq!(string_set(&schema["required"]), all(required), "{name}: required");
        if bound {
            let text = schema["properties"]["in_project"]["description"].as_str();
            assert!(
                text.is_some_and(|t| t.contains("project_list")),
                "{name}.in_project: {schema}"
            );
        }
    }
    // `export` keeps `project` (the slicer project file) beside `in_project`.
    assert!(properties(&schema_of("export")).contains("project"));
    assert_eq!(properties(&schema_of("project_list")), set(&[]));
    let create = schema_of("project_create");
    assert_eq!(properties(&create), set(&["name"]));
    assert_eq!(string_set(&create["required"]), set(&["name"]));
    mcp.finish();
}

#[test]
fn ag_mc_13_every_call_works_on_the_project_it_names() {
    let p = small_project("mcp-ws-two");
    let other = Sibling::written(&p, "other", &[("parts/c.rhai", PART_C)]);
    let mut mcp = Mcp::open_workspace(&p);

    // The same server builds both projects, each in its own folder.
    let a = mcp.call("build", &json!({"in_project": "project", "parts": ["A"], "wait_s": 60}));
    assert_rel(&a.ok()["parts"]["A"]["volume"], 2000.0, VOL, "volume of A");
    let c = mcp.call("build", &json!({"in_project": "other", "wait_s": 60}));
    // 10 · 10 · 10 = 1000 mm³.
    assert_rel(&c.ok()["parts"]["C"]["volume"], 1000.0, VOL, "volume of C");
    assert!(c.ok()["parts"].get("A").is_none(), "other has no part A: {}", c.envelope);
    assert!(other.0.join(".qoob3d/cache/C").is_dir() && p.path(".qoob3d/cache/A").is_dir());
    assert!(!p.path(".qoob3d/cache/C").exists(), "C was built in the project `project`");

    // Files and states are those of the named project.
    let files = mcp.call("file_list", &json!({"in_project": "other"}));
    assert_eq!(string_set(&files.ok()["files"]), set(&["qoob3d.toml", "parts/c.rhai"]));
    let written = mcp.call(
        "file_write",
        &json!({"in_project": "other", "path": "values/d.toml", "content": VALUES}),
    );
    written.ok();
    assert!(other.0.join("values/d.toml").is_file() && !p.path("values/d.toml").exists());
    let status = mcp.call("project_status", &json!({"in_project": "other"}));
    let parts: Vec<&str> = status.ok()["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part["name"].as_str())
        .collect();
    assert_eq!(parts, ["C"], "{}", status.envelope);

    // `project` of export is still the slicer project file, written into
    // the project that `in_project` names.
    let export =
        json!({"in_project": "project", "parts": ["A"], "format": "3mf", "project": "plates"});
    mcp.call("export", &export).ok();
    assert!(p.path("out/plates.3mf").is_file() && !other.0.join("out").exists());

    // No project is remembered between calls: every project tool needs one.
    let missing = mcp.call("project_status", &json!({}));
    missing.refused(&["in_project"], "a project tool without in_project");
    assert_eq!(missing.error_kind(), "bad_request", "{}", missing.envelope);
    let unknown = mcp.call("build", &json!({"in_project": "nope"}));
    unknown.refused(&["nope", "project_list"], "an unknown project");
    assert_eq!(unknown.error_kind(), "not_found", "{}", unknown.envelope);
    // Guide and reference need none.
    assert!(mcp.call("api_reference", &json!({"search": "fillet"})).text().contains("fillet"));
    mcp.finish();
}

#[test]
fn ag_mc_13_the_workspace_guide_explains_projects_before_the_loop() {
    let p = small_project("mcp-ws-guide");
    let mut single = Mcp::open(&p);
    let plain = single.call("guide", &json!({})).text();
    assert!(!plain.contains("in_project"), "a single-project server has no in_project");
    single.finish();

    let mut mcp = Mcp::spawn_workspace_uninitialized(&p);
    let instructions = mcp.initialize(VERSIONS[2])["instructions"].as_str().map(str::to_owned);
    let guide = mcp.call("guide", &json!({})).text();
    assert_eq!(instructions.as_deref(), Some(guide.as_str()), "instructions are the guide");
    let resource = mcp.result("resources/read", &json!({"uri": "qoob3d://guide"}));
    assert_eq!(resource["contents"][0]["text"], json!(guide), "the resource is the guide");
    // The section on projects comes first, the unchanged guide after it.
    let (section, rest) = guide.split_once(plain.as_str()).expect("the guide ends with the loop");
    assert!(rest.is_empty(), "nothing after the guide");
    for word in ["project_list", "project_create", "in_project", "task_create"] {
        assert!(section.contains(word), "the workspace section names {word}: {section}");
    }
    let lines = section.trim().lines().count();
    assert!(lines <= 15, "the workspace section has {lines} lines (at most 15)");
    mcp.finish();
}

#[test]
fn ag_mc_13_mcp_refuses_a_root_that_is_no_folder() {
    let p = small_project("mcp-ws-missing");
    let missing = p.root.join("nowhere");
    let out = cli(&p.root, &["mcp", "--root", &missing.display().to_string()], CLI);
    assert_ne!(out.code, Some(0), "stdout {:?}", out.stdout);
    assert!(out.stderr.contains("nowhere"), "the error names the folder: {}", out.stderr);
    assert!(out.stderr.contains("--root"), "the error names the setting: {}", out.stderr);
    assert!(out.stdout.is_empty(), "nothing but protocol messages on stdout: {}", out.stdout);
}

#[test]
fn ag_mc_13_a_root_renamed_while_the_server_runs_is_named_with_the_setting() {
    // AG-MC-13: "A ROOT that is gone while the server runs refuses every
    // tool that needs it with kind `not_found`, naming the folder and
    // `--root`", instead of reporting the projects as unknown.
    let mut p = small_project("mcp-ws-renamed");
    let mut mcp = Mcp::open_workspace(&p);
    mcp.call("project_list", &json!({})).ok();
    let old = p.root.clone();
    let gone = old.with_extension("gone");
    std::fs::rename(&old, &gone).expect("rename the workspace");
    (p.dir, p.root) = (gone.join("project"), gone);
    for (tool, arguments) in [
        ("project_list", json!({})),
        ("project_status", json!({"in_project": "project"})),
        ("project_create", json!({"name": "new"})),
    ] {
        let answer = mcp.call(tool, &arguments);
        let name = old.file_name().expect("name").to_string_lossy();
        answer.refused(&["--root", &name], tool);
        assert_eq!(answer.error_kind(), "not_found", "{tool}: {}", answer.envelope);
    }
    assert!(!old.exists(), "nothing is made at the old place");
    mcp.finish();
}

#[test]
fn ag_mc_14_project_list_names_exactly_the_project_folders() {
    use std::os::unix::fs::symlink;
    let outside = small_project("mcp-ws-list-outside");
    let p = small_project("mcp-ws-list");
    let second = Sibling::written(&p, "second", &[]);
    // No projects: a plain folder, a hidden one, a project one level
    // deeper, a link to a project outside the workspace, a file.
    std::fs::create_dir_all(p.root.join("plain/parts")).expect("plain folder");
    let _hidden = Sibling::written(&p, ".hidden", &[]);
    let _inner = Sibling::written(&p, "nested/inner", &[]);
    symlink(&outside.dir, p.root.join("link")).expect("symlink to a project");
    std::fs::write(p.root.join("qoob3d.toml"), "[project]\nname = \"root\"\n").expect("file");

    let mut mcp = Mcp::open_workspace(&p);
    let listed = mcp.call("project_list", &json!({}));
    let root = p.root.canonicalize().expect("canonical root");
    assert_eq!(listed.ok()["root"], json!(root), "{}", listed.envelope);
    assert_eq!(
        listed.ok()["projects"],
        json!([{"name": "project"}, {"name": "second"}]),
        "sorted by name: {}",
        listed.envelope
    );
    // AG-MC-16: what is not listed cannot be named either.
    for name in ["plain", ".hidden", "nested", "nested/inner", "link"] {
        let tool = mcp.call("file_list", &json!({"in_project": name}));
        tool.refused(&[], &format!("in_project {name:?}"));
        let kind = if name == "plain" || name == "nested" || name == "link" {
            "not_found"
        } else {
            "bad_request"
        };
        assert_eq!(tool.error_kind(), kind, "in_project {name:?}: {}", tool.envelope);
    }
    assert!(second.0.join("qoob3d.toml").is_file());
    mcp.finish();
}

#[test]
fn ag_mc_15_project_create_makes_a_project_that_builds_and_saves() {
    let p = small_project("mcp-ws-create");
    let clip = Sibling::of(&p, "cable-clip");
    std::fs::create_dir_all(p.root.join("plain")).expect("plain folder");
    std::fs::write(p.root.join("plain/note.txt"), "mine").expect("file of the human");
    let mut mcp = Mcp::open_workspace(&p);

    let created = mcp.call("project_create", &json!({"name": "cable-clip"}));
    let dir = p.root.canonicalize().expect("canonical root").join("cable-clip");
    assert_eq!(created.ok()["project"], json!("cable-clip"), "{}", created.envelope);
    assert_eq!(created.ok()["dir"], json!(dir), "{}", created.envelope);
    assert_eq!(created.ok()["git"], json!(true), "{}", created.envelope);
    // The skeleton of `qoob3d init` (AG-SV-08) and a repository of its own.
    for rel in ["qoob3d.toml", ".gitignore", "lib/examples/fdm.rhai"] {
        assert!(clip.0.join(rel).is_file(), "{rel} is written");
    }
    for rel in ["parts", "lib", "values", "checks", "tasks", ".git"] {
        assert!(clip.0.join(rel).is_dir(), "{rel}/ is created");
    }
    let config = std::fs::read_to_string(clip.0.join("qoob3d.toml")).unwrap_or_default();
    assert!(config.contains("name = \"cable-clip\""), "{config}");
    assert_eq!(listed_projects(&mut mcp), ["cable-clip", "project"]);

    // The new project is worked on like any other: 10 · 20 · 30 = 6000 mm³.
    let part = "part(\"Clip\", #{}, |deps| box(10, 20, 30));\n";
    let written = mcp.call(
        "file_write",
        &json!({"in_project": "cable-clip", "path": "parts/clip.rhai", "content": part}),
    );
    assert_eq!(written.ok()["declared"]["parts"][0]["name"], json!("Clip"), "{}", written.envelope);
    let check = "check(\"clip_volume\", || {\n    \
                 expect_near(part(\"Clip\").volume(), 6000, 0.001, \"volume\");\n});\n";
    let args = json!({"in_project": "cable-clip", "path": "checks/clip.rhai", "content": check});
    mcp.call("file_write", &args).ok();
    let built = mcp.call("build", &json!({"in_project": "cable-clip", "wait_s": 60}));
    assert_rel(&built.ok()["parts"]["Clip"]["volume"], 6000.0, VOL, "volume of Clip");

    // save_state commits into the repository project_create made (the
    // identity is local to the test, as in `git_init`).
    for (key, value) in [
        ("user.name", "QOOB3D Test"),
        ("user.email", "test@qoob3d.invalid"),
        ("commit.gpgsign", "false"),
    ] {
        git(&clip.0, &["config", key, value]).expect("git config");
    }
    let saved = mcp.call("save_state", &json!({"in_project": "cable-clip", "message": "A clip"}));
    let commit = saved.ok()["commit"].as_str().unwrap_or_default().to_owned();
    let head = git(&clip.0, &["rev-parse", "HEAD"]).expect("a commit exists");
    assert!(commit.len() >= 7 && head.starts_with(&commit), "commit {commit:?} is HEAD {head}");
    let tracked = git_tracked(&clip.0);
    assert!(tracked.contains(&"parts/clip.rhai".to_owned()), "{tracked:?}");
    assert!(!tracked.iter().any(|f| f.starts_with(".qoob3d/")), "{tracked:?}");

    // What exists is never touched: neither a project nor any other folder.
    let again = mcp.call("project_create", &json!({"name": "cable-clip"}));
    again.refused(&["cable-clip", "exists"], "creating a project twice");
    let plain = mcp.call("project_create", &json!({"name": "plain"}));
    plain.refused(&["plain", "exists"], "creating a project in an existing folder");
    let left: Vec<String> = std::fs::read_dir(p.root.join("plain"))
        .expect("plain folder")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    assert_eq!(left, ["note.txt"], "the folder of the human is unchanged");
    mcp.finish();
}

#[test]
fn ag_mc_16_a_project_name_never_leaves_the_workspace() {
    let p = small_project("mcp-ws-names");
    let mut mcp = Mcp::open_workspace(&p);
    let escape = format!("../qoob3d-escape-{}", std::process::id());
    let absolute = std::env::temp_dir().join(format!("qoob3d-abs-{}", std::process::id()));
    let absolute = absolute.display().to_string();
    let long = "x".repeat(65);
    let names = [
        "", ".", "..", &escape, "a/b", &absolute, ".hidden", " pad", "pad ", "x\\y", "a\nb", &long,
    ];
    for name in names {
        let created = mcp.call("project_create", &json!({"name": name}));
        created.refused(&[], &format!("project_create {name:?}"));
        assert_eq!(created.error_kind(), "bad_request", "{name:?}: {}", created.envelope);
        let used = mcp.call("file_list", &json!({"in_project": name}));
        used.refused(&[], &format!("in_project {name:?}"));
        assert_eq!(used.error_kind(), "bad_request", "{name:?}: {}", used.envelope);
    }
    assert!(!p.root.join(&escape).exists() && !Path::new(&absolute).exists());
    // A name is no string: refused like a missing one.
    mcp.call("project_create", &json!({"name": 7})).refused(&[], "a number as name");
    // The longest name is fine, and nothing else was created on the way.
    let longest = "n".repeat(64);
    let _created = Sibling::of(&p, &longest);
    mcp.call("project_create", &json!({"name": longest})).ok();
    assert_eq!(listed_projects(&mut mcp), [longest.as_str(), "project"]);
    mcp.finish();
}

// ===========================================================================
// AG-MC-33: the fit sample
// ===========================================================================

/// The bodies of the part `Fit sample`, largest first, and their volumes.
fn fit_bodies(mcp: &mut Mcp) -> Vec<f64> {
    let answer = mcp.call("bodies", &json!({"parts": ["Fit sample"]}));
    let list = answer.ok()["parts"][0]["list"].as_array().cloned().unwrap_or_default();
    list.iter().map(|body| body["volume_mm3"].as_f64().unwrap_or(f64::NAN)).collect()
}

#[test]
fn ag_mc_33_fit_sample_writes_a_plate_of_clearances_and_assumed_values() {
    let p = Project::new("mcp-fit", "");
    let mut mcp = Mcp::open(&p);
    let plain = json!({"pin_d": 3, "depth": 4, "clearances": [0, 0.1, 0.2], "labels": false});
    let answer = mcp.call("fit_sample", &plain);
    let result = answer.ok().clone();
    assert_eq!(result["part"], json!("Fit sample"), "{result}");
    let written: Vec<&str> = result["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["path"].as_str())
        .collect();
    assert_eq!(written, ["parts/fit_sample.rhai", "values/fit.toml"], "{result}");
    assert_eq!(result["files"][0]["declared"]["parts"][0]["name"], json!("Fit sample"), "{result}");
    assert!(result["next"].to_string().contains("fit.slip"), "{result}");

    // The values are assumed until the sample is printed.
    let values = mcp.call("values", &json!({})).ok().clone();
    let value = |id: &str| {
        let all = values["values"].as_array().cloned().unwrap_or_default();
        all.into_iter().find(|v| v["id"] == json!(id)).unwrap_or_else(|| panic!("{id}: {values}"))
    };
    assert_eq!(
        (&value("fit.press")["value"], &value("fit.press")["status"]),
        (&json!(0.1), &json!("assumption"))
    );
    assert_eq!(
        (&value("fit.slip")["value"], &value("fit.slip")["status"]),
        (&json!(0.2), &json!("assumption"))
    );

    // A plate 4 thick with three through holes and three loose pins. The
    // widest hole is 3.4: pitch 8.4, plate 25.2 x 14.4; holes of radius
    // 1.5, 1.6 and 1.7 take 4 · π · 7.7 mm³. A pin stands on a foot 6 x 6
    // x 1.5 and reaches 5.5 above it: 54 + π · 2.25 · 5.5 mm³.
    let volumes = fit_bodies(&mut mcp);
    assert_eq!(volumes.len(), 4, "{volumes:?}");
    let plate = 25.2 * 14.4 * 4.0 - 4.0 * std::f64::consts::PI * 7.7;
    let pin = 54.0 + std::f64::consts::PI * 2.25 * 5.5;
    assert!((volumes[0] - plate).abs() < 0.5, "plate {} against {plate}", volumes[0]);
    for v in &volumes[1..] {
        assert!((v - pin).abs() < 0.2, "pin {v} against {pin}");
    }

    // Once: the part file is the project's now.
    mcp.call("fit_sample", &plain)
        .refused(&["parts/fit_sample.rhai", "file_write"], "a second sample");
    // The default sample: seven clearances, engraved labels, the font
    // copied into the project; the values written before are kept.
    std::fs::remove_file(p.path("parts/fit_sample.rhai")).expect("remove the sample");
    let answer = mcp.call("fit_sample", &json!({}));
    let result = answer.ok().clone();
    assert_eq!(result["clearances"], json!([0.0, 0.05, 0.1, 0.15, 0.2, 0.25, 0.3]), "{result}");
    assert!(p.path("lib/examples/DejaVuSans-Bold.ttf").exists(), "{result}");
    assert!(
        answer.envelope["warnings"].to_string().contains("values/fit.toml"),
        "{}",
        answer.envelope
    );
    let volumes = fit_bodies(&mut mcp);
    assert_eq!(volumes.len(), 8, "a plate and seven pins: {volumes:?}");

    for (what, words, arguments) in [
        ("no clearance", &["clearances"][..], json!({"clearances": []})),
        ("a negative clearance", &["clearances"], json!({"clearances": [-0.1]})),
        ("a pin of 0 mm", &["pin_d"], json!({"pin_d": 0})),
        ("labels as a word", &["labels"], json!({"labels": "yes"})),
    ] {
        mcp.call("fit_sample", &arguments).refused(words, what);
    }
    mcp.finish();
}

/// The clearances may live in any file of `values/`: a second definition
/// would keep all values of the project from loading.
#[test]
fn ag_mc_33_a_sample_defines_no_value_the_project_has() {
    let entry =
        |id: &str| format!("[{id}]\nvalue = 0.15\nsource = \"P1S, PLA\"\nstatus = \"measured\"\n");
    let sample = json!({"pin_d": 3, "depth": 4, "clearances": [0.1], "labels": false});
    let place = |values: &Value, id: &str| {
        let all = values["values"].as_array().cloned().unwrap_or_default();
        all.into_iter().find(|v| v["id"] == json!(id)).map(|v| v["file"].clone())
    };

    // Both are in another file: only the part is written.
    let p = Project::new("mcp-fit-joints", "");
    p.write("values/joints.toml", &format!("{}{}", entry("fit.press"), entry("fit.slip")));
    let mut mcp = Mcp::open(&p);
    let answer = mcp.call("fit_sample", &sample);
    let result = answer.ok().clone();
    assert!(!p.path("values/fit.toml").exists(), "{result}");
    assert_eq!(result["files"].as_array().map(Vec::len), Some(1), "{result}");
    assert!(
        answer.envelope["warnings"].to_string().contains("values/joints.toml"),
        "{}",
        answer.envelope
    );
    let script = std::fs::read_to_string(p.path("parts/fit_sample.rhai")).expect("the script");
    for text in [result["next"].to_string(), script] {
        assert!(text.contains("values/joints.toml") && !text.contains("fit.toml"), "{text}");
    }
    let values = mcp.call("values", &json!({})).ok().clone();
    assert_eq!(place(&values, "fit.slip"), Some(json!("values/joints.toml")), "{values}");
    assert_eq!(fit_bodies(&mut mcp).len(), 2, "a plate and a pin: the project still builds");
    mcp.finish();

    // One is: the other is written.
    let p = Project::new("mcp-fit-half", "");
    p.write("values/joints.toml", &entry("fit.slip"));
    let mut mcp = Mcp::open(&p);
    let answer = mcp.call("fit_sample", &sample);
    let next = answer.ok()["next"].to_string();
    assert!(next.contains("values/joints.toml") && next.contains("values/fit.toml"), "{next}");
    let values = mcp.call("values", &json!({})).ok().clone();
    assert_eq!(place(&values, "fit.press"), Some(json!("values/fit.toml")), "{values}");
    assert_eq!(place(&values, "fit.slip"), Some(json!("values/joints.toml")), "{values}");
    mcp.finish();

    // The values do not load: which ids are there is not known.
    let p = Project::new("mcp-fit-broken", "");
    p.write("values/joints.toml", "[fit.slip\n");
    let mut mcp = Mcp::open(&p);
    let answer = mcp.call("fit_sample", &sample);
    answer.ok();
    assert!(!p.path("values/fit.toml").exists(), "{}", answer.envelope);
    assert!(
        answer.envelope["warnings"].to_string().contains("values/joints.toml"),
        "{}",
        answer.envelope
    );
    mcp.finish();
}

/// A boat as a kit: a red hull; a white deck that sinks 0.02 mm into it
/// (they touch) with two pockets of different depth, and a dark inlay of
/// two bodies that fills them and may print inside the deck; a red ramp
/// that reaches into the hull, whose seen slope shows terraces as it is
/// posed; a stand in no kit. The ramp is also a spare.
const BOAT: &str = "\
part(\"Hull\", #{ kit: \"Boat\", color: \"#C00000\", visible: #{ facing: \"+z\", within: 100 } }, |deps|
    box(40, 20, 10));
part(\"Deck\", #{ kit: \"Boat\", color: \"#FFFFFF\", visible: #{ facing: \"+z\" } }, |deps|
    cut(box(40, 20, 2).move(0, 0, 9.98), [box(10, 10, 1).move(10, 0, 10.98), box(4, 4, 0.5).move(-10, 0, 11.48)]));
part(\"Inlay\", #{ kit: \"Boat\", color: \"#202020\", print_with: \"Deck\" }, |deps|
    union([box(10, 10, 1).move(10, 0, 10.98), box(4, 4, 0.5).move(-10, 0, 11.48)]));
part(\"Ramp\", #{ kit: [\"Boat\", \"Spares\"], color: \"#C00000\", visible: #{ facing: \"+z\", within: 30 } }, |deps|
    extrude(polygon([[0, 0], [100, 0], [100, 17.632698]]), 20).rotate(\"x\", 90).move(0, -2, 0));
part(\"Stand\", #{}, |deps| box(5, 5, 5).move(100, 100, 0));
";

/// The entry of `part` among the pieces of a kit report.
fn piece<'a>(report: &'a Value, part: &str) -> &'a Value {
    let pieces = report["pieces"].as_array().unwrap_or_else(|| panic!("pieces: {report}"));
    pieces.iter().find(|p| p["part"] == json!(part)).unwrap_or_else(|| panic!("{part}: {report}"))
}

/// The kinds of the problems of a kit report, in their order.
fn problem_kinds(report: &Value) -> Vec<String> {
    let problems = report["problems"].as_array().cloned().unwrap_or_default();
    problems.iter().filter_map(|p| p["kind"].as_str().map(str::to_owned)).collect()
}

/// The entries of the problem `kind`, the worst first.
fn worst(report: &Value, kind: &str) -> Vec<String> {
    let problems = report["problems"].as_array().cloned().unwrap_or_default();
    let found = problems.iter().find(|p| p["kind"] == json!(kind));
    let found = found.unwrap_or_else(|| panic!("{kind}: {report}"));
    let list = found["worst"].as_array().cloned().unwrap_or_default();
    list.iter().filter_map(|w| w.as_str().map(str::to_owned)).collect()
}

/// One warning per kind of note of a kit report, naming the parts.
fn one_warning_per_note(envelope: &Value) {
    let warnings: Vec<String> = envelope["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w.as_str().map(str::to_owned))
        .collect();
    let about = |words: &str| warnings.iter().filter(|w| w.contains(words)).count();
    assert_eq!(about("declare no visible faces"), 1, "{warnings:?}");
    assert_eq!(about("without multicolor"), 1, "{warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("without multicolor") && w.contains("Inlay")));
}

#[test]
fn ag_kt_01_02_a_kit_is_reported_as_a_whole() {
    let p = Project::new("mcp-kit", "");
    p.write("parts/boat.rhai", BOAT);
    let mut mcp = Mcp::open(&p);
    // Every piece on its own: three colours, a plate for each, no piece
    // that changes filament. The report waits for the declarations.
    let answer = mcp.call("kit_report", &json!({"kit": "Boat", "overlaps": true}));
    let report = answer.ok().clone();
    let status = mcp.call("project_status", &json!({})).ok().clone();
    let parts = status["parts"].as_array().cloned().unwrap_or_default();
    let kits =
        |name: &str| parts.iter().find(|p| p["name"] == json!(name)).map(|p| p["kits"].clone());
    assert_eq!(kits("Ramp"), Some(json!(["Boat", "Spares"])), "{status}");
    assert_eq!(kits("Stand"), Some(Value::Null), "{status}");

    let names: BTreeSet<&str> = report["pieces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["part"].as_str())
        .collect();
    assert_eq!(names, BTreeSet::from(["Hull", "Deck", "Inlay", "Ramp"]), "{report}");
    let totals = &report["totals"];
    assert_eq!(totals["pieces"], json!(4), "{report}");
    assert_eq!(totals["colours"], json!(3), "{report}");
    assert_eq!(totals["plates"], json!(3), "{report}");
    assert_eq!(totals["multicolour_pieces"], json!(0), "{report}");
    // The ramp reaches into the hull; the deck only touches it.
    assert_eq!(totals["overlaps"], json!(1), "{report}");

    let ramp = piece(&report, "Ramp");
    assert!(near(&ramp["seen_stepped_mm2"], SLOPE), "{ramp}");
    assert!(ramp["pose"]["rank"].as_u64().is_some_and(|rank| rank > 2), "{ramp}");
    assert_eq!(ramp["best"]["pose"], json!("#{ rotate: [\"y\", -170] }"), "{ramp}");
    assert_eq!((&ramp["filaments"], &ramp["fits"]), (&json!(1), &json!(true)), "{ramp}");
    let hull = piece(&report, "Hull");
    assert_eq!((&hull["seen_declared"], &hull["bodies"]), (&json!(true), &json!(1)), "{hull}");
    assert_eq!(hull["best"], Value::Null, "{hull}");
    // Printed on its own the inlay is two bodies: the shallow one begins
    // in the air.
    let inlay = piece(&report, "Inlay");
    assert_eq!((&inlay["print_with"], &inlay["prints_apart"]), (&json!("Deck"), &json!(true)));
    assert!(near(&inlay["seen_overhang_mm2"], 16.0), "{inlay}");
    assert_eq!(inlay["starts"], json!(1), "{inlay}");

    // The problems by kind in the order they cost, each with its count
    // and the worst first.
    let kinds = problem_kinds(&report);
    let expected = ["overlaps", "seen_support", "starts_in_air", "pose_not_best", "seen_terraces"];
    assert_eq!(kinds, expected, "{report}");
    assert!(worst(&report, "overlaps")[0].starts_with("Hull and Ramp share"), "{report}");
    assert!(worst(&report, "seen_support")[0].starts_with("Inlay: 16.0 mm²"), "{report}");
    // The inlay needs support on a seen face, which breaks a rule; the ramp
    // only costs more than its best pose.
    let poses = worst(&report, "pose_not_best");
    assert!(poses[0].starts_with("Inlay:") && poses[1].starts_with("Ramp:"), "{poses:?}");
    one_warning_per_note(&answer.envelope);

    // Two AMS slots: three filaments mean swapping spools between plates.
    let two = mcp.call("kit_report", &json!({"kit": "Boat", "slots": 2}));
    let swap = two.envelope["warnings"].to_string();
    assert!(swap.contains("needs 3 filaments") && swap.contains("holds 2"), "{swap}");
    mcp.finish();
}

#[test]
fn ag_kt_01_02_a_multicolour_piece_comes_first_and_a_kit_exports_by_name() {
    let p = Project::new("mcp-kit-multicolour", "");
    p.write("parts/boat.rhai", BOAT);
    let mut mcp = Mcp::open(&p);
    // The inlay inside the deck: one piece in two filaments, the first
    // problem; deck and inlay share a plate of their own. The inlay's
    // faces lie against the deck: nothing of it needs support.
    let together = mcp.call("kit_report", &json!({"kit": "Boat", "multicolor": true}));
    let report = together.ok().clone();
    assert_eq!(report["totals"]["pieces"], json!(3), "{report}");
    assert_eq!(report["totals"]["plates"], json!(2), "{report}");
    assert_eq!(report["totals"]["multicolour_pieces"], json!(1), "{report}");
    assert_eq!(report["totals"]["overlaps"], Value::Null, "{report}");
    let pieces = report["pieces"].as_array().cloned().unwrap_or_default();
    assert!(pieces.iter().all(|p| p["part"] != json!("Inlay")), "{report}");
    let deck = piece(&report, "Deck");
    assert_eq!(deck["guests"], json!(["Inlay"]), "{deck}");
    assert_eq!(deck["filaments"], json!(2), "{deck}");
    assert!(near(&deck["seen_overhang_mm2"], 0.0), "{deck}");
    assert_eq!(deck["starts"], json!(0), "{deck}");
    assert_eq!(problem_kinds(&report)[0], "filament_changes", "{report}");
    let first = &worst(&report, "filament_changes")[0];
    assert!(first.starts_with("Deck prints in 2 filaments: #FFFFFF (Deck), #202020 (Inlay)"));
    assert!(!report["problems"].to_string().contains("Inlay:"), "{report}");

    // One AMS slot: the deck's plate needs two.
    let one = mcp.call("kit_report", &json!({"kit": "Boat", "multicolor": true, "slots": 1}));
    let slots = worst(one.ok(), "ams_slots");
    assert!(slots[0].contains("needs 2 filaments") && slots[0].contains("holds 1"), "{slots:?}");

    // Export by kit: its parts, nothing else.
    let exported = mcp.call("export", &json!({"from_kit": "Spares", "format": "stl"}));
    assert_eq!(exported.ok()["files"], json!(["out/Ramp.stl"]), "{}", exported.envelope);
    assert!(p.path("out/Ramp.stl").is_file());

    for (tool, arguments, words, what) in [
        ("kit_report", json!({"kit": "Tug"}), &["Tug", "Boat, Spares"][..], "an unknown kit"),
        ("kit_report", json!({"kit": "Boat", "parts": ["Hull"]}), &["not both"], "kit and parts"),
        ("kit_report", json!({"slots": 0}), &["slots"], "no slot"),
        ("export", json!({"from_kit": "Tug", "format": "stl"}), &["Tug", "Boat, Spares"], "export"),
        ("export", json!({"format": "stl"}), &["no parts"], "export without parts"),
    ] {
        mcp.call(tool, &arguments).refused(words, what);
    }
    mcp.finish();
}

/// The total of the problem `kind` of a kit report.
fn total(report: &Value, kind: &str) -> Value {
    let problems = report["problems"].as_array().cloned().unwrap_or_default();
    problems.iter().find(|p| p["kind"] == json!(kind)).map_or(Value::Null, |p| p["total"].clone())
}

/// A piece that prints several times costs several times: the totals two
/// variants of a split are compared by count every copy.
#[test]
fn ag_kt_02_the_totals_count_every_copy_of_a_piece() {
    let p = Project::new("mcp-kit-copies", "");
    p.write(
        "parts/kit.rhai",
        "part(\"Ramp\", #{ pose: #{ count: 2 }, visible: #{ facing: \"+z\", within: 30 } }, |deps|\n\
         extrude(polygon([[0, 0], [100, 0], [100, 17.632698]]), 20).rotate(\"x\", 90));\n\
         part(\"Studs\", #{ pose: #{ count: 3 } }, |deps|\n\
         union([box(10, 10, 1), box(4, 4, 0.5).move(20, 0, 0.5)]));\n",
    );
    let mut mcp = Mcp::open(&p);
    let report = mcp.call("kit_report", &json!({})).ok().clone();
    assert_eq!(report["totals"]["pieces"], json!(5), "{report}");
    // Per piece as it is, once.
    assert!(near(&piece(&report, "Ramp")["seen_stepped_mm2"], SLOPE), "{report}");
    assert_eq!(piece(&report, "Studs")["starts"], json!(1), "{report}");
    let totals = &report["totals"];
    assert!(near(&totals["seen_stepped_mm2"], 2.0 * SLOPE), "{report}");
    assert!(near(&total(&report, "seen_terraces"), 2.0 * SLOPE), "{report}");
    // The small stud begins 0.5 mm above the bed: 4 x 4 mm, three times.
    assert!(near(&totals["seen_overhang_mm2"], 48.0), "{report}");
    assert!(near(&total(&report, "seen_support"), 48.0), "{report}");
    assert_eq!(totals["starts"], json!(3), "{report}");
    assert!(near(&total(&report, "starts_in_air"), 3.0), "{report}");
    mcp.finish();
}

/// A pose that cannot be printed is worse than one that costs more, also
/// when it would cost less than the best.
#[test]
fn ag_kt_02_a_pose_that_breaks_a_rule_comes_before_one_that_only_costs() {
    let p = Project::new("mcp-kit-rules", "");
    // The spar stands 300 mm high, too high for the printer; nothing of it
    // has steps so. Lying on its base both slopes have (30 mm wide, 4 high).
    p.write(
        "parts/kit.rhai",
        "part(\"Spar\", #{}, |deps| extrude(polygon([[-15, 0], [15, 0], [0, 4]]), 300));\n\
         part(\"Ramp\", #{ visible: #{ facing: \"+z\", within: 30 } }, |deps|\n\
         extrude(polygon([[0, 0], [100, 0], [100, 17.632698]]), 20).rotate(\"x\", 90));\n",
    );
    let mut mcp = Mcp::open(&p);
    let report = mcp.call("kit_report", &json!({})).ok().clone();
    let spar = piece(&report, "Spar");
    assert_eq!(spar["pose"]["rejected"], json!(["too_high"]), "{spar}");
    let cost = |v: &Value| v["cost_mm2"].as_f64().unwrap_or(f64::NAN);
    assert!(cost(&spar["best"]) > cost(&spar["pose"]) + 1000.0, "the best costs more: {spar}");
    let poses = worst(&report, "pose_not_best");
    assert!(poses[0].starts_with("Spar:") && poses[1].starts_with("Ramp:"), "{poses:?}");
    // What the pose of the ramp costs more than its best; the spar adds nothing.
    let ramp = piece(&report, "Ramp");
    let more = cost(&ramp["pose"]) - cost(&ramp["best"]);
    assert!(near(&total(&report, "pose_not_best"), more), "{more}: {report}");
    mcp.finish();
}

#[test]
fn ag_sv_12_parts_that_only_touch_share_no_volume() {
    // A lid that sinks 0.02 mm into its base, as rounding leaves it: 8 mm³
    // in common, but no overlap. A peg that reaches 2 mm into both is one.
    let p = Project::new("mcp-touching", "");
    p.write(
        "parts/touch.rhai",
        "part(\"Base\", #{}, |deps| box(20, 20, 10));\n\
         part(\"Lid\", #{}, |deps| box(20, 20, 2).move(0, 0, 9.98));\n\
         part(\"Peg\", #{}, |deps| box(4, 4, 4).move(0, 0, 8));\n",
    );
    let mut mcp = Mcp::open(&p);
    let found = mcp.call("overlaps", &json!({})).ok().clone();
    let pairs: Vec<(String, String)> = found["overlaps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|o| {
            (
                o["a"].as_str().unwrap_or_default().to_owned(),
                o["b"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let named = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    assert_eq!(pairs, [named("Lid", "Peg"), named("Base", "Peg")], "{found}");
    let touching = &found["touching"];
    assert_eq!(touching.as_array().map(Vec::len), Some(1), "{found}");
    assert_eq!((&touching[0]["a"], &touching[0]["b"]), (&json!("Base"), &json!("Lid")), "{found}");
    assert!(near(&touching[0]["volume_mm3"], 8.0), "{found}");
    assert!(near(&touching[0]["thickness_mm"], 0.02), "{found}");
    assert_eq!(found["min_mm"], json!(0.05), "{found}");
    // With a smaller limit the lid counts as an overlap.
    let strict = mcp.call("overlaps", &json!({"min_mm": 0.01})).ok().clone();
    assert_eq!(strict["overlaps"].as_array().map(Vec::len), Some(3), "{strict}");
    mcp.finish();
}
