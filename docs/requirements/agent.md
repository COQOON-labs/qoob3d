# Requirements: agent-first modelling with Rhai scripts

As of: 2026-12-10 · Status: **R1–R4 and P1 implemented**, R5 specified, 6.6 to 6.10 implemented · Decision: ADR-0053 · Background: Werft concept
`docs/concept/werft-concept.md`, M0 measurements `docs/concept/m0-report.md`

Goal: an AI agent builds a model completely as code, checks, renders and exports it for FDM
printing without a UI; no run can block the environment or lose work; a human sees the state
live in the app and can model with the mouse later. IDs `AG-<area>-<no>` are stable.

Phases: **R1** script kernel · **R2** project, cache, worker processes · **R3** service, CLI ·
**R4** tasks, checks, MCP, render (ADR-0054) · then W1 (`project-app.md`), mouse modelling, photo measurement, print analysis.

## 1. Script kernel (R1) – `qoob3d-kernel`, module `script`

Rhai engine with our CAD API. Units mm, +Z up (ADR-0006). Every geometric operation calls
OCCT through exception-safe wrappers (ADR-0004); no geometry math in the script
layer where OCCT has it.

| ID | Requirement |
| --- | --- |
| AG-SC-01 | `script::run(source: &str, options: &RunOptions) -> Result<RunOutput, ScriptError>` evaluates a script. `RunOutput` holds the shapes registered with `show(shape, "name")` in call order, and the printed lines (`print`). |
| AG-SC-02 | Sandbox: no file, network or process access from scripts (Rhai without such modules); `RunOptions.max_operations` (default 50 000 000) and a call depth limit stop runaway scripts with `ScriptError::Limit`. |
| AG-SC-03 | Errors name line and column of the script position (`ScriptError::{Syntax, Runtime, Geometry, Limit}` with `line`, `column`, `message`). A failed OCCT operation is `Geometry` with the name of the API function. |
| AG-SC-04 | Solids: `box(x, y, z)` (centered in X/Y, bottom at z = 0), `cylinder(d, h)` (axis Z, bottom at z = 0, centered), `sphere(d)` (center at origin), `cone(d1, d2, h)`, `torus(d_ring, d_tube)`. Invalid dimensions (≤ 0, NaN) are `Runtime` errors. |
| AG-SC-05 | Booleans as operators and functions: `a + b` (union), `a - b` (cut), `a & b` (common); `union(array)`, `cut(a, array)` run as **one** OCCT operation (M0: batched booleans are 20× faster). |
| AG-SC-06 | Transforms return new shapes: `s.move(x, y, z)`, `s.rotate(axis, deg)` with axis `"x"|"y"|"z"` or `[x, y, z]`, `s.mirror("xy"|"xz"|"yz")`, `s.scale(f)`; patterns `linear(s, n, [dx,dy,dz])`, `polar(s, n, deg_total)` (about Z). |
| AG-SC-07 | 2D profiles in the XY plane: `rect(w, h)` (centered), `circle(d)`, `polygon([[x,y],…])`, `slot(l, w)`; `extrude(profile, h)`, `revolve(profile, deg)` about the Y axis of the profile mapped to Z (profile drawn in XZ: x = radius, y = height), `loft([profile_at_z…])` via `profile.at_z(z)`. Profiles can be placed on planes: `on("xz", profile)`. |
| AG-SC-08 | Wire/pipe: `pipe(points, d, bend_radius)` sweeps a circle along a polyline whose corners are rounded with `bend_radius` by OCCT (M0 railing). `bend_radius <= d/2` is a `Runtime` error (M0: the kernel does not detect self-intersection). |
| AG-SC-09 | Edge features: `fillet(s, edges, r)`, `chamfer(s, edges, d)`; edge selectors `edges(s)` with filters `.parallel("z")`, `.at_z(z, tol)`, `.circles()`, `.lines()`, `.top()`, `.bottom()`; `all_edges(s)`. A failing fillet names the first edge that fails when tried one by one (M0 finding). |
| AG-SC-10 | Shell: `shell(s, thickness, open_faces)` with face selectors `faces(s).top()` etc. The result must pass the plausibility rule AG-SC-12, otherwise `Geometry` error (M0: OCCT returned "valid" shells with volume 0 or unchanged). |
| AG-SC-11 | Measure: `s.volume()`, `s.area()`, `s.bbox()` (map with `min`, `max`, `size`), `s.center()`, `distance(a, b)`, `ray(s, [x,y,z], [dx,dy,dz])` → hit points sorted by distance (from intersecting faces, not `Solid & Axis`), `s.is_valid()`, `s.solids()`. |
| AG-SC-12 | Plausibility after every boolean, shell, fillet and chamfer: result volume > 1e-6 mm³; cut and shell must shrink the volume, union must not shrink it below the largest input. A violation is a `Geometry` error naming the operation. |
| AG-SC-13 | Helpers for FDM connections: `pin(d, l)` (cylinder downward from z = 0), `hole(d, l, clearance)` (diameter `d + 2*clearance`, depth `l + clearance`). |
| AG-SC-14 | Import/export inside the worker: `import_step(path)` (path relative to the project, checked by the caller), and from Rust `export_stl`, `export_3mf` (existing writers, ADR-0034) and `export_step`. |
| AG-SC-15 | Performance: building the M0 probe parts as scripts (crane column, stair with 11 steps, railing) takes < 1 s each in release builds; script overhead < 5 % of the OCCT time for the stair. |
| AG-SC-16 | API reference: every function has a doc entry (signature, units, example) in `docs/script-api.md`; every example in it runs in a test. |

## 2. Project, values, cache (R2)

| ID | Requirement |
| --- | --- |
| AG-PJ-01 | Project folder: `qoob3d.toml` (`[project] name`, `units = "mm"`, `[limits] time_s = 60, memory_mb = 4096`, `[workers] count = 2`), `parts/*.rhai`, `values/*.toml`, `checks/*.rhai`, `out/`, `.qoob3d/`. |
| AG-PJ-02 | A part file declares parts with `part("Name", #{ depends: ["Other"], material: "PLA", color: "white" }, |deps| { … shape })`; several parts per file; names unique; unknown dependency or cycle is a load error naming the parts. |
| AG-PJ-03 | Target values: `values/*.toml`, each entry `[id] value = … ; source = "…" ; status = "measured"|"one_source"|"assumption"`. Missing `source`/`status` is a load error naming file and id. `value("crane.column")` in scripts returns the value and records the read. A report lists all assumptions. |
| AG-PJ-04 | Build graph and cache: a part is rebuilt iff its file, an imported module (`import "lib/x"`), a value it read, a dependency key or the program version changed. Cache in `.qoob3d/cache/<part>/<key>.{brep,qmsh,json}`. |
| AG-PJ-05 | Worker processes `qoob3d worker`: every build runs in a child process with time limit (kill) and memory limit (RSS polled every 0.2 s); crash, limit or kill replaces the worker; the error kind is `time_limit`, `memory_limit`, `crash` or `script` (with file, line, column). |

### 2.1 Details for R2

- Crate placement (ADR-0053): parsing `qoob3d.toml`, `values/*.toml`, part declarations
  discovery, build graph and cache keys are pure logic in `qoob3d-core` (module
  `project`, must not depend on OCCT); evaluating parts uses `qoob3d_kernel::script` inside
  the worker; workers and the job runner live in `qoob3d-project`.
- Part declaration is found without running OCCT: the script is evaluated with a stub
  `part()` that only records name, options and the closure; `deps` passed to the closure is
  a map name → shape of the built dependencies.
- Cache key: SHA-256 (hex) over, in order: program version (with the kernel fingerprint,
  WS-PRE-02), the SHA-256 of the part file, the SHA-256 of every transitively imported module
  followed by that of every file `import_step`/`import_mesh` read in the last build (AG-SC-24;
  the service remembers these digests per file, WS-PRE-01), the sorted list of `(value id,
  canonical value)` read in the last build, and the keys of the dependencies. Before the
  first build the key is computed without values; after a build the recorded reads are part
  of the key, so changing a read value invalidates, changing an unread value does not.
- Cache entry files: `<key>.brep` (OCCT BREP), `<key>.qmsh` (tessellated, 0.01 mm linear
  deflection, edges included), `<key>.json` with `volume`, `bbox` `{min,max,size}`,
  `valid`, `watertight` (the mesh is closed and manifold, the print check), `solids`,
  `duration_s`, `values_read`, `modules_read`, `files_read`, `warnings`.
- Worker protocol: the parent starts `qoob3d worker` with stdin/stdout pipes, sends one JSON
  request per line (`{"job": id, "dir": …, "part": …, "deps": {name: brep_path}}`), the
  worker answers one JSON line per job. Workers stay warm between jobs.
- Limits: `time_s` per job (wall clock, kill + replace), `memory_mb` resident set size
  (polled every 0.2 s; Linux `/proc/<pid>/statm`, macOS via `ps -o rss=` or an equivalent
  without new heavy dependencies), kill + replace.

## 3. Service and CLI (R3)

### 3.1 HTTP details (envelope as in `project-app.md`)

- `GET /status` → `result`: `{"project": name, "parts": [{name, file, state, key, error?}],
  "jobs": [{id, state, kind, reason?}], "workers": {count, busy, recycled, slots: {budget,
  held, waiting}}, "hashing": [files],
  "load_errors": [{kind, message, file, line?, column?}], "error"?}` (superset of WA-PR-01;
  `recycled` as AG-PF-03). A part or check file that does not load is one entry of
  `load_errors` and never hides the parts of other files (ADR-0055); `error` repeats the
  first one, or is the load error of the whole project (configuration, values, dependency
  graph) with an empty part list. `/status` never waits for discovery: `"discovering":
  [files]` lists the part and check files whose declarations are not known yet (their earlier
  parts are `outdated`, a new file has no parts yet). `"hashing": [files]` lists large imported
  files whose digests are computed in the background (WS-PRE-01; their parts are `outdated`
  meanwhile, `qoob3d status` waits for them within its 10 s). A job that waits for a slot of the
  machine-wide worker budget is `queued` with `reason: "waiting for a worker slot"`
  (WS-PRE-06).
- `POST /discover {"files": [..]|null, "wait_s": f64}` (ADR-0055) waits up to `wait_s` for
  the discovery of those part and check files (`null` = all) → `{"files": [{file, state:
  "declared"|"failed"|"discovering", parts?: [{name, depends}], checks?: [..], error?}],
  "discovering": [..]}`. The MCP `file_write` of a part, check or `lib/` file uses it and
  answers `declared: {parts, checks}` or `load_error` (a `lib/` file: `load_errors`);
  `qoob3d status` waits up to 10 s for it before asking `/status`.
- `POST /build {"parts": [..]|null, "wait_s": f64}` → if finished within `wait_s`:
  `result` = build result; else `{"job": id, "state": "running"}`. Build result:
  `{"parts": {name: {state: "built"|"cached"|"failed", volume, bbox, valid, watertight, duration_s,
  error?: {kind, message, file?, line?, column?}}}, "built": [..], "cached": [..]}`.
- `GET /job/<id>` → `{id, state: "queued"|"running"|"done"|"failed"|"cancelled",
  progress: {done, total}, result?}`; `POST /job/<id>/cancel`.
- `GET /mesh/<part>` as WA-PR-02; `POST /export {"parts": [..], "format": "stl"|"3mf"|"step"}`
  writes `out/<part>.<ext>` (3MF: one object per part).
- `POST /shutdown` stops service and workers; `qoob3d serve` removes `service.json` on exit.

| ID | Requirement |
| --- | --- |
| AG-SV-01 | `qoob3d serve <DIR>`: HTTP on 127.0.0.1, `.qoob3d/service.json`; endpoints `/status`, `/build`, `/job/<id>`, `/job/<id>/cancel`, `/mesh/<part>`, `/export`; `/status` answers in < 100 ms while builds run. |
| AG-SV-02 | CLI: `qoob3d build|status|export|values` against the service (started on demand), JSON envelope on stdout, exit 0/1. |
| AG-SV-03 | MCP: `qoob3d mcp [DIR]` over stdio, specified in section 4.5 (AG-MC-*); `qoob3d mcp --root <ROOT>` for a folder of projects in section 6.7. |

## 4. Tasks, checks, MCP, render (R4) – ADR-0054

### 4.1 Task inbox (`qoob3d-core`, module `tasks`, pure)

| ID | Requirement |
| --- | --- |
| AG-TK-01 | A task is a file `tasks/NNNN-slug.md` (4 digits, lowercase slug `[a-z0-9-]+`). Its id is `T-NNNN`. The file starts with a TOML header between two lines `+++`: `title` (required, non-empty), `kind` = `"task"` \| `"requirement"` \| `"idea"` (default `task`), `state` (default `open`), `parts = [..]`, `checks = [..]` (default empty), `created = "YYYY-MM-DD"` (optional). After the header: the body (Markdown, the human's words), optionally followed by a section `## Log` with one line per entry `- <YYYY-MM-DD> <who>: <text>`. |
| AG-TK-02 | States: `open`, `in_progress`, `blocked`, `review`, `done`, `rejected`. Allowed transitions for the role **agent**: `open → in_progress`, `in_progress → blocked` (note required: the question), `blocked → in_progress`, `in_progress → review` (gate AG-TK-04), `review → in_progress`. Role **human**: every transition, including `done` and `rejected`. A forbidden transition is an error naming task, states and role. |
| AG-TK-03 | `Tasks::load(dir)` reads all tasks sorted by id; errors name the file (bad name, missing header, missing title, unknown kind/state, duplicate number). `create(dir, title, kind, body, parts, checks, date)` picks the next free number and a slug from the title (ASCII lowercase, other characters → `-`, at most 40 characters) and returns the task. `update(dir, id, role, new_state, note, date, gate)` rewrites only the `state` line of the header and appends the log entry (who = `agent` or `human`); body and other header fields stay byte-identical. A note without state change only appends to the log. |
| AG-TK-04 | Gate for `in_progress → review`: every part in `parts` exists and is in state `current`, every check in `checks` exists and passed in a run made after the last build; if `parts` and `checks` are both empty the gate needs a note. The pure layer takes this as input (`GateInput { parts: map name → state, checks: map name → passed }`) and reports every unmet condition. |

### 4.2 Checks (`checks/*.rhai`, run in a worker)

| ID | Requirement |
| --- | --- |
| AG-CK-01 | A check file declares checks with `check("name", || { … })`; names are unique in the project. Inside: `part("Name")` returns the built shape of a part (error if not built and current), `value("id")` as in parts, and all measure functions of the script API. |
| AG-CK-02 | Expectations: `expect(cond, "text")`, `expect_near(actual, expected, tol, "text")`, `expect_between(actual, min, max, "text")`. Every expectation is recorded with text, actual, expected/tolerance and pass/fail; a failed expectation does not stop the check. A script error fails the check with file, line, column. |
| AG-CK-03 | `POST /check {"names": [..]|null, "wait_s": f64}` builds stale parts first, runs the checks in a worker under the project limits and returns `{"checks": [{name, file, state: "passed"|"failed", duration_s, expectations: [{text, passed, actual, expected, tol}], error?}], "passed": n, "failed": n}`. `/status` gains `"checks": [{name, file, state: "passed"|"failed"|"stale"|"never_run"}]`; a check is `stale` when a part was rebuilt or a check file changed after its last run. CLI: `qoob3d check [NAMES..]`, exit 1 if any failed. |

### 4.3 Service additions

| ID | Requirement |
| --- | --- |
| AG-SV-04 | `GET /tasks` → list `{id, title, kind, state, parts, checks, file}`; `GET /task/<id>` → plus `body` and `log`; `POST /task {title, kind?, body?, parts?, checks?}` creates; `POST /task/<id> {state?, note?, role}` updates with the gate evaluated by the service from its own part and check states. CLI: `qoob3d task list|show ID|new TITLE [--kind K] [--body TEXT]|set ID STATE [--note TEXT]` (CLI acts as role human). |
| AG-SV-05 | `POST /run {"source": str, "wait_s": f64}` runs a throwaway script in a worker: `part("Name")` and `value("id")` are available, nothing is written to the project or the cache; result `{shapes: [{name, volume, area, bbox, center, valid, solids}], printed: [..]}` or the script error. |
| AG-SV-06 | `POST /measure {"a": part, "b"?: part}` → for `a`: volume, area, bbox, center, valid, solids; with `b`: `distance` and `common_volume` (0 if disjoint; an overlap is a finding, not an error). |
| AG-SV-07 | `POST /save {"message": str}` → runs all checks; if any part failed or any check failed: error kind `gate` listing them; else `git add` of the project files (never `.qoob3d/`, `out/`) and `git commit` in the project folder, returns the commit hash. Not a Git repository → error kind `git`. |
| AG-SV-08 | `qoob3d init <DIR>` creates a project skeleton (`qoob3d.toml`, `parts/`, `lib/`, `values/`, `checks/`, `tasks/`, `.gitignore` with `.qoob3d/` and `out/`) and refuses a non-empty folder that already has `qoob3d.toml`. |

### 4.4 Render for the agent

| ID | Requirement |
| --- | --- |
| AG-RD-01 | `qoob3d render-project <DIR> --out <PNG> [--view iso|front|back|left|right|top|bottom] [--size WxH] [--parts A,B]` renders the built parts headless (service started on demand, builds stale parts first), default view `iso`, default size 1024x768, camera fitted to the selected parts, orthographic. Unknown part → exit 1 naming it. |

### 4.5 MCP server (`qoob3d mcp [DIR]`, stdio)

| ID | Requirement |
| --- | --- |
| AG-MC-01 | JSON-RPC 2.0 over stdio, one message per line (MCP stdio transport). Implements `initialize` (answers with the client's protocol version if it is one of `2024-11-05`, `2025-03-26`, `2025-06-18`, else `2025-06-18`; capabilities `tools`, `resources`; `serverInfo` name `qoob3d`; `instructions` = the workflow guide), `notifications/initialized`, `ping`, `tools/list`, `tools/call`, `resources/list`, `resources/read`. Unknown method → error −32601; malformed JSON → −32700; nothing but protocol messages on stdout. DIR defaults to the working directory; the service is started on demand. |
| AG-MC-02 | Every tool result has one text content holding the JSON envelope `{ok, duration_s, warnings, result|error}` and `isError = !ok`. An argument the tool does not declare is refused with kind `bad_request`, naming it and the arguments the tool takes (schemas: `additionalProperties: false`), never ignored. Tools (input schemas with descriptions in `tools/list`): `project_status`, `guide` (workflow guide), `api_reference {search?}` (the whole `docs/script-api.md`, or only the sections whose heading or text contains the search string, case-insensitive), `task_list {state?}`, `task_get {id}`, `task_create {title, kind?, body?, parts?, checks?}`, `task_update {id, state?, note?}` (role agent: can never set `done`/`rejected`), `file_list {dir?}`, `file_read {path}`, `file_write {path, content}`, `build {parts?, wait_s?}`, `job {id, cancel?}`, `run_script {source, wait_s?}`, `measure {a, b?}`, `check {names?, wait_s?}`, `render {view?, parts?, width?, height?}`, `export {parts, format}`, `values {}` (all values plus the assumptions), `save_state {message}`. |
| AG-MC-03 | File tools are confined: paths relative to the project, only under `parts/`, `lib/`, `values/`, `checks/`, `tasks/` and the file `qoob3d.toml`, only extensions `.rhai`, `.toml`, `.md`; no `..`, no absolute paths, no symlink escape, never `.qoob3d/`; at most 1 MiB per file. Writing a task file through `file_write` is refused (tasks change only through the task tools, so the role rules hold). |
| AG-MC-04 | `render` returns two contents: the text envelope (with `path` of the PNG under `out/renders/`) and an image content (`type: "image"`, base64 PNG, `mimeType: "image/png"`). |
| AG-MC-05 | Resources: `qoob3d://script-api` (Markdown), `qoob3d://guide`, and one per example script `qoob3d://examples/<name>.rhai`. The API reference and examples are embedded in the binary, so they match its version. |
| AG-MC-06 | The workflow guide (also tool `guide`) tells an agent in at most 60 lines: project layout, the loop (task_list → task_update in_progress → read API reference → write part and check → build → check → render and look → task_update review), the rules (values need sources; never guess a dimension, ask via `blocked`; booleans batched; units mm), and how errors are reported. |

## 5. Performance and memory (P1)

Measured on 2026-11-22 (debug app, 4 cores, hands-on project): service 25 MB resident, idle
worker 35 MB; a plate with 1000 holes as one batched cut takes 12.5 s, leaves the worker at
196 MB and a 6.2 MB mesh; the cache never shrinks.

| ID | Requirement |
| --- | --- |
| AG-PF-01 | Batched booleans (`union(array)`, `cut(a, array)`, operators) run OCCT in parallel mode. Results stay identical to 1e-9 relative volume. |
| AG-PF-02 | Profile algebra: `p1 + p2`, `p1 - p2`, `p1 & p2` and `profile_cut(p, array)`, `profile_union(array)` on 2D profiles (holes allowed), then `extrude`/`revolve`. `profile.move(x, y)` places a profile in its plane. A cut may split a profile into several regions (several solids after extrude); `profile_union([])` is an error. A plate 164 x 104 x 3 with 1000 holes of diameter 2 built as `extrude(profile_cut(rect, circles), 3)` has the analytic volume to 1e-6 relative and builds at least 10 times faster than the same part as a batched solid cut (both measured in the same test run). |
| AG-PF-03 | Worker recycling: after a job, a worker whose resident memory exceeds `[workers] recycle_mb` (default 512) is replaced by a fresh one before the next job; `/status` reports `workers.recycled` (count since start). Replacement may be lazy (when the next job is assigned). |
| AG-PF-04 | Cache eviction: per part at most `[cache] keep` entries (default 5, newest by modification time, the current key always kept); eviction runs after each successful build of that part and removes `.brep`, `.qmsh` and `.json` together; failed builds and cache hits evict nothing; `keep = 0` is a config error. |
| AG-PF-05 | Tessellation quality is configurable: `[mesh] deflection_mm` (default 0.01) and `angle_deg` (default 20); both are part of the cache key. |
| AG-PF-06 | `qoob3d bench <DIR>` builds all parts uncached twice and prints per part: build seconds, peak worker memory (MB), triangles, mesh bytes – as JSON envelope; used to track performance over time. `result.parts` maps name → `{build_s, peak_memory_mb, triangles, mesh_bytes}` (the faster of the two runs); a folder without a project gives exit 1 with `ok: false`. Settings in `qoob3d.toml` are read at service start. |

## 6. Hardening and agent feedback (R5)

Sources: critic review of 2026-11-22 (verified findings) and the first run of a fresh agent
that worked a free-text task ("wall hook for a bicycle helmet") over MCP only: 29 tool
calls, build and four checks green at the first attempt, no server error – and the review
gate proved nothing, because the task had no parts and checks bound and the agent could not
bind them.

### 6.1 Service hardening (critic)

| ID | Requirement |
| --- | --- |
| AG-HD-01 | Config: `[limits] time_s` must be finite and at most 86400; `memory_mb`, `recycle_mb` at most 1048576; violations are config errors naming the field. No config value can panic the service or a job thread; a panic in a job thread fails that job with kind `crash` and returns the worker to the pool. |
| AG-HD-02 | Declaration discovery (a worker request, ADR-0055; the service never evaluates user scripts) (`PartMode::Declare` and check discovery) runs with tight script size limits: string 65536 bytes, array 10000 elements, map 1000 entries, `max_operations` 1000000; exceeding one is `ScriptError::Limit` and becomes that file's load error. Worker runs keep no script size limits (the resident-memory limit of the worker protects them, AG-PJ-05). A part file whose top level doubles a string 40 times leaves the service alive and `/status` answering with the load error naming the file. |
| AG-HD-03 | The service writes a random token (32 hex characters) into `service.json` and requires it in the header `X-Qoob3d-Token` on every request; requests carrying an `Origin` header, or whose `Host` is not `127.0.0.1:<port>` or `localhost:<port>`, are refused with 403 before routing. The app client, CLI and MCP send the token. `project-app.md` WA-PR gains the same rule. |
| AG-HD-04 | Clients percent-encode every path segment they build from a name (`/mesh/<part>`, `/task/<id>`, `/job/<id>`); a part named `Crane column` builds, shows in the app client and renders. |
| AG-HD-05 | The live poller re-reads `service.json` whenever the service does not answer and reconnects to a service restarted on another port; a failed first connection is retried every poll interval (WA-LV-05). |
| AG-HD-06 | The modules that feed the cache key are the modules the engine actually resolved during the build (recorded like value reads), plus the literal imports found by the scan before the first build. `import` with a non-literal path is refused with a script error at its position. Changing any resolved module rebuilds the part. |
| AG-HD-07 | Task create and update are serialised in the service (two simultaneous creates get two numbers; no lost log line). |
| AG-HD-08 | `/save` commits only paths inside the project folder (pathspec on the commit as on the add) and refuses with kind `git` when the Git top level is not the project folder. |
| AG-HD-09 | The gate reports load errors of part and check files as such instead of "part does not exist". |
| AG-HD-10 | `/status` lists at most the 20 newest jobs, each with `kind` (`build`, `check`, `run`). |
| AG-HD-11 | `bbox` is the same in the build result, `/measure` and scripts for the same key (one code path), tight to 1e-6 mm. |

### 6.2 Tasks and gate (agent run)

| ID | Requirement |
| --- | --- |
| AG-TK-05 | The agent can bind parts and checks to a task while it is `open` or `in_progress`: `POST /task/<id>` and MCP `task_update` accept `parts` and `checks` (replace the lists; the header lines are rewritten, the rest of the file stays byte-identical). Unknown names are accepted at binding time and fail the gate later. |
| AG-TK-06 | Gate for kinds `task` and `requirement`: at least one part **and** at least one check bound; kind `idea` needs a note only. The log entry of a hand-over to review lists the bound parts and checks. |
| AG-TK-07 | A state change is logged as `<old> -> <new>` followed by `: <note>` when a note is given; a note-only update logs the note. |

### 6.3 Guide and reference (agent run)

| ID | Requirement |
| --- | --- |
| AG-MC-07 | The guide (now at most 120 lines) states the dimension policy: dimensions the task or a measurement fixes are values with status `measured` or `one_source`; free design dimensions are values with status `assumption` and are listed in the review note; a missing **interface** dimension (something the part must fit to) or contradictory text is a question via `blocked`. It contains one complete minimal project (a values file, a part, a check), the TOML rules for values (ids, optional `unit` key), a table of the render views (direction the camera looks along, which axis is up), and an FDM section (model in print orientation or say so, fillet on top and chamfer on the bed face, overhang rule 45 degrees, holes). |
| AG-MC-08 | `api_reference` and `qoob3d://script-api` serve an agent edition of the reference: no repository paths, requirement IDs, ADR numbers or Rust notes; every example runs in a fresh project as written (files it imports are created by `qoob3d init` under `lib/examples/` or the example is self-contained). |
| AG-MC-09 | `render` accepts `views: [..]` (2 to 6 named views) and returns one contact sheet image with a label per view; the JSON result carries `bbox` of the rendered selection and the view table entry of each view. |
| AG-MC-10 | `task_get` returns, besides the task, `project`: the part and check names with states, so a new task needs no separate status call. |

### 6.4 Script API additions (agent run)

| ID | Requirement |
| --- | --- |
| AG-SC-17 | Profiles: `rounded_rect(w, h, r)`, `profile.rotate(deg)` about the profile origin, `offset(profile, d)` (positive outward, round corners; a negative offset that removes everything is a Geometry error). |
| AG-SC-18 | `countersink(d, head_d, angle_deg, l)`: tool body for a countersunk screw hole (clearance cylinder of length `l` downward from z = 0 plus the cone at the top); `counterbore(d, head_d, head_h, l)`. |
| AG-SC-19 | Selection by position: `.in_box([x0,y0,z0], [x1,y1,z1])` for edges and faces (whole element inside), `.near([x,y,z], r)`; `faces(s)….area()` (sum) and `.len()`; `edges(s)….length()`. |
| AG-SC-20 | `expect_eq(actual, expected, text)` records both values (ints, floats exactly, strings, bools). |
| AG-SC-21 | `s.mass(density_g_cm3)` in grams; `section(s, plane, offset)` returns the cut profile (`"xy"`, `"xz"`, `"yz"` at the offset) with `.area()`. |
| AG-SC-22 | Print analysis (first step of concept milestone 4): `overhangs(s, max_angle_deg)` returns the total area in mm^2 of faces whose downward normal is steeper than the limit, excluding faces on the bed plane z = min; `bed_area(s)` returns the area in contact with z = min. Both are exact on planar faces and within 1 % on curved ones. |
| AG-SC-42 | A direct call (`f(…)`, `x.f(…)`) inside a function of a module runs the function of that module, whatever other modules or the script itself define under the same name, and in whatever order they are called (bug of Rhai 1.27.0, found on the Damen 5009 in 1:200: a hull half 6 % too large without an error). What Rhai still looks up elsewhere (a function passed by its bare name, a closure handed to another module, a typed method, a script function named like one of the API) is listed under `import` in `docs/script-api.md`. |

### 6.5 Mesh import (second agent run)

Source: the second free-text task (hose guide for a Bambu Lab A1) stopped at the human's
3MF of the old clip: qoob3d read only STEP, and the agent could not even see the file. STL
and 3MF are what slicers, MakerWorld and Bambu Studio hand out. Decision: ADR-0034.

| ID | Requirement |
| --- | --- |
| AG-SC-23 | `import_mesh(path)` reads an STL (binary or ASCII) or a 3MF (chosen by the extension `.stl` / `.3mf`, case-insensitive; any other extension is a runtime error naming the path and both extensions) from the project folder (same confinement as `import_step`) and returns it as a shape in mm. 3MF: core specification and the production extension (`p:path` components in other model files of the archive, as Bambu Studio writes them), components nested to any depth, the `transform` of every component and build item applied (3MF row-vector convention: `x' = x·m00 + y·m10 + z·m20 + m30`, …), the model's `unit` (`micron`, `millimeter`, `centimeter`, `inch`, `foot`, `meter`) converted to mm, ZIP entries stored or deflated; every build item is imported, resources not referenced from the build are not. A transform with a negative determinant (mirror) flips the winding, so the volume stays positive. The triangle limit counts triangles as read, after expanding components and before dropping collapsed ones. Vertices closer than 1e-4 mm are welded, collapsed triangles dropped. Every closed, edge-manifold group of connected triangles becomes one solid (`s.solids()` counts them); coplanar adjacent triangles become one planar face, so a box mesh of 12 triangles has 6 faces and 12 edges. The volume of a closed mesh equals its signed triangle volume to 1e-6 relative. Errors (runtime, naming the file): unreadable or malformed file (with the reason, e.g. the ZIP entry or XML element; this includes a CRC-32 mismatch, an unknown `unit`, a file without triangles, and an ASCII STL that ends early), a required 3MF extension other than the production extension, more than 200 000 triangles (naming the count), and a mesh with boundary or non-manifold edges (geometry error naming their count). Readers of these bytes never panic and never allocate more than the input justifies; a 3MF whose entries inflate to more than 512 MiB is refused. |
| AG-SC-24 | Files read by `import_step` and `import_mesh` during a build are inputs of the part like imported modules: the build result lists them per part in `result.parts[<name>].files_read` (project-relative, `[]` when none), their bytes enter the cache key, and changing, replacing or removing one makes the part stale and rebuilds it (and its dependents) on the next build. |
| AG-MC-11 | `file_list` also reports the importable files (`.step`, `.stp`, `.stl`, `.3mf`, case-insensitive) under the allowed folders in a separate list `imports` of `{path, size}` (project-relative path, size in bytes; filtered by `dir` like `files`); `files` is unchanged. `file_read` on such a file answers an error that names `import_step` or `import_mesh`; `file_write` still refuses them. The guide tells the agent that the human puts reference files into `lib/` and how to import them. |

### 6.6 Findings of a real model (Damen 5009 display kit)

Source: an agent turned a Fusion 360 RC ship model (355 bodies, an imported freeform hull of
1689 faces, scale 1:40) into an FDM display kit in 1:87 over MCP and wrote down what did not
work (`FINDINGS.md` of that project). The measurements behind the decisions are in ADR-0053
(booleans on freeform bodies) and ADR-0034 (meshes, kits).

| ID | Requirement |
| --- | --- |
| AG-SC-25 | Booleans on freeform bodies (a face that is not plane, cylinder, cone, sphere or torus): without a `fuzzy` option, `cut`/`-`, `common`/`&` and `section` use twice the largest edge tolerance of the inputs (0.00001–0.001 mm) as fuzzy value, a union is exact; every boolean that fails or is implausible is computed again serially, a union finally with the fuzzy value. A result that BRepCheck calls invalid is repaired (ShapeFix, same-parameter) when the repair is valid. A union must keep the extent of its inputs (bbox within 1e-6 · size + 0.001 mm), else it is a geometry error. Volumes are integrated adaptively to 1e-7 relative. `union`, `cut` and `common` take `#{ fuzzy: mm }`. Analytic shapes stay exact and unchanged. |
| AG-SC-26 | `defects(s)` lists what BRepCheck finds (at most 50: `kind`, `index`, `problem`, `min`, `max`), empty for a valid shape; `heal(s[, tolerance])` repairs an invalid shape with ShapeFix and same-parameter (default 0.0001 mm), returns a valid one unchanged, and refuses a volume change beyond the tolerance times the area. |
| AG-SC-27 | `outline(profile)` drops the holes of a profile; `fill_voids(s)` drops the cavities of every solid. |
| AG-SC-28 | `on(plane, profile, offset)` places a profile on the parallel plane where `section(s, plane, offset)` cuts; `split(s, plane, offset)` returns `[below, above]` (a plane that does not cut is a geometry error); `on_bed(s)` stands `s` on z = 0, centred on the Z axis. |
| AG-SC-29 | `import_step(path, name)` returns the solids whose STEP name is `name` (or one of an array of names), `step_names(path)` the names in file order; a missing name is a runtime error listing the names; a STEP file is read once per run. |
| AG-SC-30 | `group(shapes)` is one shape of several without a boolean. |
| AG-SC-31 | `offset(s, d)` grows (round edges) or shrinks a solid; the volume must change in the direction of `d`. |
| AG-SC-32 | `heights(s, [x0, y0], [x1, y1], step)` returns the highest z per grid point (row per y, `()` where nothing is hit), at most 1 000 000 points, with one intersector for all lines. |
| AG-SC-33 | `loft(profiles, #{ smooth: true })` lofts a smooth surface; without the option the loft stays ruled. |
| AG-SC-34 | `mesh_report(s)` returns `watertight`, `triangles`, `open_edges`, `non_manifold_edges`, `flipped_edges`, `volume` of the exported form of `s`, tessellated with the project's `[mesh]` settings (also in checks). |
| AG-SC-35 | A geometry error caught with `catch (e)` reads as `"<function> failed: <message>"`; the lines a script printed before an error come back with it (`error.printed` of builds, checks and `run_script`), and a successful build lists them in `printed`. Expression nesting is 128 levels at the top level and 64 in functions in every build. |
| AG-SC-36 | A face OCCT leaves without triangles is meshed again finer and with relative deflection; if one still has none, a repaired copy of the whole shape (without its triangles) is meshed, and as the last resort the face gets a fan over its boundary points; only when that fails too the build fails with kind `script`, naming the part, the face and its box. Validity is judged before meshing. |
| AG-SC-37 | `bed_area`, `overhangs`, `top()` and `bottom()` count what lies within 0.001 mm of the lowest (highest) point; a cut face 20 nm above the lowest point of freeform faces is the bed face. Cavities of a mesh (closed inward surfaces inside another) become inner shells of their solid; an inward surface inside nothing is refused. |
| AG-SC-38 | `text(string, #{ font, height, spacing, align })` sets one line of lettering as a profile: the glyph outlines of a TrueType/OpenType file of the project (read like an import, an input of the cache key), scaled so that the cap height (height of "H", else the capital height metric, else the ascender) is `height` mm, baseline y = 0, running along +x, placed by advance widths and `kern` pairs; curves are polygons within 0.002 × `height` (at most 24 segments each), counters are holes by nesting, ink that touches or overlaps is united. A character without a glyph (named), an empty or blank string, a line break, more than 200 characters and a file that is no font (or larger than 16 MiB) are runtime errors. |
| AG-PJ-06 | The part option `pose: #{ rotate: [axis, deg] or a list of them, count: n }` declares the print pose (turns in order, then standing on the bed, centred) and the number of copies (1 to 1000: the service copies the mesh per piece when it exports); a wrong `pose` is a load error naming the part. |
| AG-SV-09 | `/export` writes STL and 3MF in each part's print pose and answers `details` per file (`triangles`, `size`, `watertight`, `warnings`; `count` when > 1). With `kit: name` (stl or 3mf) all parts, each `count` times, go into one file `out/<name>.<format>`, arranged in rows on a bed `bed_mm` wide (default 256, gap 5 mm), with `objects`, `footprint` and `fits_one_bed`. Watertightness is judged on the exported form: vertices on open edges within 0.002 mm are welded, collapsed triangles do not count. |
| AG-PJ-07 | The part option `color: "#RRGGBB"` (or one of the sixteen basic web colour names, `orange`, `grey`; with an opacity: AG-PJ-10) declares the part's colour, reported as `#RRGGBB`: `/status` reports it, the app and `render` draw the part in it, and a slicer project prints it in the filament of that colour. `print_with: "Host"` names the part it prints with as one multi-colour object. A wrong `color` or `print_with` is a load error naming the part. |
| AG-SV-10 | `/export` with `project: name` (format 3mf, not with `kit` or `bed_mm`) writes one Bambu Studio project `out/<name>.3mf` for `printer` (an id of the printer database whose presets are known, default `bambu-lab-p1s`): all parts in their print pose and count as objects on plates of that bed, 5 mm apart and from the edge, clear of the bed's exclusion zone; one filament per distinct colour in order of first use (parts without colour share a light grey one). Default: every part is an object and parts of different colours never share a plate. With `multicolor: true` a part with `print_with` is a part of its host's object, posed with the host; a plate holds objects that need the same filaments; a host that is not exported or prints with another part itself is refused. The answer lists `printer`, `presets`, `filaments` (`color`, `parts`), `plates` (`filaments`, `objects`) and `objects` (`plate`, `size`, `fits`, `watertight`, `parts` with `filament`); an object that has no room on the bed as it is posed is turned until it fits (AG-SV-11); one that fits at no turn lies alone on a plate, `fits: false`, with a warning. The file names the slicer's printer, process and filament presets and carries none of their values. Where Bambu Studio is installed, a test has it load and slice the projects and compares plates and filaments. CLI: `--project NAME [--multicolor] [--printer ID]`; MCP `export {project, multicolor, printer}`. |
| AG-MC-12 | `render` takes `source` (a throwaway script whose shown shapes are rendered; nothing is written to the project, the meshes in `.qoob3d/run/` are removed) and `region` (`{min, max}`: the camera frames this box); orthographic images frame the projected box of what they show; a file name longer than 96 characters uses a hash of the part list. `file_write` of `qoob3d.toml` answers when its sections take effect. |

### 6.7 Workspace server (`qoob3d mcp --root <ROOT>`)

Source: a chat client such as the Claude desktop app starts its MCP servers once, from a
fixed configuration, and has no shell. With `qoob3d mcp [DIR]` it could work on one project
only, and a new project needed the human on the command line and a new server entry.

| ID | Requirement |
| --- | --- |
| AG-MC-13 | `qoob3d mcp --root <ROOT>` (not together with DIR; ROOT must be a folder, else the server ends with an error naming it and `--root`; a ROOT that is gone while the server runs refuses every tool that needs it with kind `not_found`, naming the folder and `--root`) serves the workspace ROOT: its projects are the folders directly under ROOT that hold `qoob3d.toml`. `tools/list` has the tools of AG-MC-02 and, first, `project_list` and `project_create`; every tool of AG-MC-02 except `guide`, `api_reference` and `camera_solve` (AG-MC-21) takes the additional required argument `in_project` (a project name of `project_list`; `export` keeps `project`, the slicer project file) and works on that project exactly as the single-project server does. The server keeps no current project between calls (a client may share one server between conversations): a call without `in_project` is refused with kind `bad_request` naming the argument, an unknown project with kind `not_found` naming `project_list`. The guide (`initialize` instructions, tool `guide`, resource `qoob3d://guide`) starts with a section of at most 15 lines on `project_list`, `project_create`, `in_project` and recording the human's request with `task_create`, followed by the unchanged guide. `qoob3d mcp [DIR]` is unchanged. |
| AG-MC-14 | `project_list {}` answers `{root, projects: [{name}]}`: the resolved ROOT and the projects sorted by name. Not listed: folders without `qoob3d.toml`, folders below the first level, symlinks, names that AG-MC-16 refuses. |
| AG-MC-15 | `project_create {name}` creates the folder ROOT/`name` with the skeleton of `qoob3d init` (AG-SV-08) and runs `git init` in it, because `save_state` needs the project folder to be the top level of a repository; it answers `{project, dir, git}` (`git: false` with a `note` when `git init` failed; the project exists nevertheless). A file or folder of that name is never touched: the call is refused with kind `bad_request`, whether it is a project or not. Nothing is written to stdout but the answer. |
| AG-MC-16 | A project name (`in_project`, `name`) is one plain folder name: 1 to 64 bytes, no `/`, `\`, control characters, leading `.` or space at either end; anything else is refused with kind `bad_request`. A symlink in the place of a project folder is not followed (kind `not_found`). So no tool of a workspace server reaches a path outside ROOT, and inside a project the confinement of AG-MC-03 holds. |

### 6.8 Photos, thin walls, long parts (first run in the Claude desktop app)

Source: the Damen 5009 model built over the workspace server. The agent compared the model
with photos of the ship and had only seven fixed orthographic views for it; walls too thin
to print (railings, louvres, masts) showed only in the slicer; a hull longer than the bed
was exported with a warning instead of lying diagonally; wall thicknesses and transitions
inside the hull could not be shown.

| ID | Requirement |
| --- | --- |
| AG-MC-17 | `render` takes `camera: {eye: [x, y, z], target: [x, y, z], fov_deg?, focal_mm?, roll_deg?}` instead of `view`, `views` and `region` (together refused): a pinhole camera in model coordinates (mm) at `eye` that looks at `target`, +Z up in the image, then rolled by `roll_deg` clockwise about its viewing direction (seen from behind the camera). The picture is perspective and nothing is fitted: a point of the model is where a camera with these values photographs it. The lens is `fov_deg` (vertical field of view, 1 to 170) or `focal_mm` (4 to 2000, the 35 mm equivalent as in EXIF `FocalLengthIn35mmFilm`: the image diagonal sees what the diagonal of a 36 x 24 mm frame sees, so the vertical angle depends on the aspect ratio of `width` x `height`), not both; default 50 mm. An unknown key of `camera` is refused. The result has `view: "camera"` and one entry in `views` with `eye`, `target`, `roll_deg`, `fov_deg` (the vertical angle used) and `projection: "perspective"`. CLI: `render-project --camera ex,ey,ez,tx,ty,tz [--fov DEG | --focal MM] [--roll DEG]`. |
| AG-MC-18 | `render` takes `section: {plane: "xy"|"xz"|"yz", offset}`: the bodies are cut at the plane parallel to that origin plane (`yz`: x = offset, as `section` of the script API names planes) and the side the camera stands on is removed (a camera in the plane removes the positive side); a named view has no perspective and so no place of its camera: the side it looks from is removed, wherever the plane lies. Material in the cut is filled in one flat colour (theme `CUT`), cavities stay open; edges are cut as well. Without `view`, `views` and `camera` the view looks straight at the cut (`yz`: right, `xz`: front, `xy`: top); a named view is fitted to what is left. Every entry of `views` names the removed side as `cut_away` (e.g. `"x > 0"`). The fill is the inside of the body's skin seen through the cut, so it is right for closed bodies; an open mesh shows its inside in the cut colour. CLI: `--section PLANE:OFFSET`. |
| AG-MC-19 | `render` takes `thin_mm` (0.01 to 100): the triangles with a wall thinner than that (AG-SC-39, each mesh measured for itself) are drawn in one signal colour (theme `THIN`) and the result gets `thin: {limit_mm, area_mm2, thinnest_mm, thinnest_at, bbox, color}` (`bbox` null when nothing is thin; values rounded to 0.1 µm). Works with views, a camera, a section and `source`. CLI: `--thin MM`. `render-project` ends its stdout with the line `details: {json}` (`views`, `thin`), which the MCP tool merges into its result. |
| AG-SC-39 | `thin_walls(s, min_mm) -> #{ area, thinnest, at, bbox }`: the wall behind a surface point is the distance along the inward normal to the next point where that ray leaves the body, measured on the mesh the project exports (`[mesh]` settings), at four points of every triangle (centre and three points towards the corners). `area`: mm² of surface with a wall thinner than `min_mm` by more than 1e-4 mm (a quarter of a triangle per thin point; both sides of a thin wall count); `thinnest`, `at`: the thinnest wall of the shape and where, whatever the limit (`()` for a shape without a wall); `bbox`: the box around the thin points, `()` if none. `min_mm` ≤ 0 or not finite is a runtime error. Pure mesh code in `qoob3d-core` (`TriMesh::thin_walls`, a bounding volume hierarchy; no OCCT), so the render and a check agree. |
| AG-SV-11 | `/export` of a kit or a slicer project turns an object that has no room on the bed as it is posed about Z until it fits: in a slicer project first by a quarter turn, if the box of the object then has room in a row beside or behind the exclusion zone (it shares its plate like any other), else in the middle of the bed: not at all if its outline has room there, else by whole degrees from 1 to 179, the turn that leaves the most room to the edges of the bed wins (the smaller angle on a tie), measured on the convex hull of the object's outline; in a slicer project the room is the bed minus the 5 mm edge distance and the turned outline stays clear of the bed's exclusion zone, and an object that lies in the middle has a plate for itself. Objects that fit are never turned. The pose candidates (AG-PR-03) judge the bed by the same rule. The details name the turn as `turned_deg`. What fits at no turn is written as posed and reported as before (`fits: false` and a warning in a slicer project, `fits_one_bed: false` in a kit). A single part exported on its own has no bed and is never turned. |

### 6.9 The camera of a photo

Source: the same run. To lay the model over a photo of the original (AG-MC-17) the agent had
to guess where the camera stood and which lens it had. Both can be computed: the lens is in
the file, the camera follows from points that are known in the photo and in the model.

| ID | Requirement |
| --- | --- |
| AG-PH-01 | `qoob3d_core::photo::read` reads what a photo says about its camera without decoding the picture: from JPEG (APP1 `Exif`, SOF), HEIF/HEIC (boxes `meta`, `iinf`, `iloc`, `ispe`, `irot`; the largest `ispe` is the picture) and PNG (`IHDR`, `eXIf`) the pixel size **as displayed** (a quarter turn by EXIF orientation 5 to 8, in HEIF by `irot`, swaps width and height), EXIF orientation, make, model, lens model, the time taken, the focal length, the 35 mm equivalent focal length, digital zoom and subject distance; TIFF in both byte orders. The 35 mm equivalent is `FocalLengthIn35mmFilm`, else the focal length times 43.2666 mm over the sensor diagonal that the focal plane resolution and the stored pixel size give (source `sensor`); `fov_y_deg` is the vertical angle on the displayed picture with the film diagonal on the picture diagonal (as AG-MC-17). A reader of foreign bytes: never a panic, at most 1 MiB of EXIF and 8 MiB of HEIF `meta` read, every offset checked against the file; a file of another kind is `Unsupported`, a broken one `Malformed`. A photo without EXIF has its size only. |
| AG-PH-02 | `qoob3d_core::photo::solve::solve(matches, size, lens)` finds the pinhole camera of AG-MC-17 (eye, target, roll, vertical field of view; the principal point is the middle of the picture, no lens distortion) that puts model points (mm) on their pixels (from the top left corner, u right, v down): with a given lens from at least 4 matches, with a free lens (the focal length is solved too) from at least 6; at most 500. It minimises the squared pixel errors (Levenberg–Marquardt from starts spread over all viewing directions, rolls and, with a free lens, focal lengths), so it needs no starting guess and averages reading errors out. The answer has the camera, the pixel every point is put on, `rms_px` (root mean square of the point errors), the mean distance of the points ahead of the camera, `flat` (all model points in one plane within a thousandth of their extent) and, if a different camera fits within three times that error (or within a thousandth of the picture diagonal where the error is next to nothing), that `alternative`. Refused: too few or too many matches, numbers that are not finite, model points on one line, pixels on one line or spot, no camera with all points in front of it. Only the ratio of pixel coordinates to `size` matters. |
| AG-MC-20 | Tool `photo_info {path}`: the camera of a photo in the project (AG-PH-01). Photos are `.jpg`, `.jpeg`, `.heic`, `.heif` and `.png` files (any case) the human puts into the project folders (`lib/` by convention); the path is confined as the file tools are (project folders only, no `..`, any symlink on the path refused). Result: `path`, `format` (`jpeg`, `heif`, `png`), `width`, `height` (as displayed) and, as far as the file has them, `orientation`, `make`, `model`, `lens_model`, `taken`, `focal_mm`, `focal_35mm` with `focal_35mm_source` (`exif` or `sensor size`), `fov_deg`, `digital_zoom`, `subject_distance_m`. Warnings: no usable focal length (let `camera_solve` find the lens), digital zoom above 1. `file_list` answers `photos: [{path, size}]` beside `files` and `imports`; `file_read` and `file_write` refuse a photo path and name `photo_info`. The guide names the tools. |
| AG-MC-21 | Tool `camera_solve {width, height, points: [{pixel: [u, v], model: [x, y, z], name?}], focal_mm?, fov_deg?}` (AG-PH-02), without a project (no `in_project` on a workspace server): `width` x `height` is the picture the pixels were read on; `focal_mm` (35 mm equivalent) or `fov_deg` (below 180) fixes the lens, not both, without them it is solved. Result: `camera: {eye, target, roll_deg, fov_deg}`, which is exactly the argument `camera` of `render` (AG-MC-17; the same picture when `width`:`height` has the photo's ratio), `width`, `height`, `focal_mm` (35 mm equivalent of the camera), `lens` (`given` or `solved`), `rms_px`, `rms_percent` (of the picture diagonal), `max_px`, `distance_mm`, `points: [{name, projected, error_px}]` (a point without a name is `points[i]`) and `alternative: {camera, rms_px}` if there is one. Warnings: a fit worse than 0.5 % of the diagonal names the point with the largest error; points in one plane with a solved lens; a solved focal length outside 10 to 600 mm; an alternative camera. A point with an unknown key or a wrong shape is refused naming `points[i]`. |

Open: a tool that shows a photo (or a crop of it) to the agent; `camera_solve` itself solves
neither lens distortion nor an off-centre principal point (a camera that has them comes from
photogrammetry, AG-MC-24); no CLI subcommands.

### 6.10 Comparing the model with photos, and what a larger kit needs

Source: the agent's list after laying the Damen 5009 over photos with `camera_solve` and
`render`. The grid and the bed's edge showed as false edges in the overlay; "how far is the
model's edge from the photo's" could only be looked at, not computed; the overlay itself had
to be made outside QOOB3D; a camera from photogrammetry had to be converted by hand; nothing
listed the parts that claim the same space; the wall check flagged every sharp edge; port and
starboard parts were written twice; large generated part files went up one call each.
**Everything here is an option: a call without the new arguments answers as before.**

| ID | Requirement |
| --- | --- |
| AG-MC-22 | `render` takes `background: "scene"` (default) or `"transparent"` and `style: "solid"` (default) or `"edges"` with `edge_color: "#RRGGBB"` (default `#FFE600`, theme `EDGE_COLOR`). Transparent: no background, bed, grid, build volume or axes are drawn; the PNG has an alpha channel with straight (not premultiplied) colours, 0 where nothing of the model is, antialiased at its outline. Edges: the bodies are not painted but still hide what is behind them, and their visible edges are drawn in the one colour; with a transparent background the PNG holds nothing but those lines. Both take one view or a camera, not `views` (a contact sheet is refused). The result names `background` when it is not the scene. `edge_color` without `style: "edges"` is refused. CLI: `--plain`, `--edges #RRGGBB`. |
| AG-MC-23 | `render` takes `underlay: "<project path of a photo>"` (found as `photo_info` finds it) and `opacity` (0 to 1: how much the model covers the photo; default 0.5, with `style: "edges"` 1): the picture is the photo as displayed (EXIF orientation applied, scaled to the picture) with the model over it, and never shows bed, grid or axes. The picture has the photo's aspect ratio: from one of `width` and `height` the other follows, without both the longer side is 1024, both given must match within a pixel; `camera.image_size` with another ratio is refused. Composited in linear light. One view or a camera, not `views`. The result has `background: "underlay"` and `underlay`, the photo's path. The photo never leaves the machine: it is decoded by the `render-project` process (PNG with the `png` crate, JPEG and HEIC through the system's `sips`, so they need macOS; ADR-0058) and at most 400 MB of pixels. CLI: `--underlay FILE [--opacity X]`. |
| AG-MC-24 | The `camera` of `render` and `camera_edges` also takes what photogrammetry gives: the pose as `rotation` (3 x 3, rows; model to camera) and `translation` (mm) in the convention of OpenCV and COLMAP (`X_c = R X + t`, camera x right, y down, z along the view) instead of `eye`, `target`, `roll_deg` (both together refused; a matrix that is no rotation within 2e-3, or a mirror, is refused); the lens as `focal_px` with `image_size: [w, h]`, the picture the pixel values refer to, instead of `fov_deg` or `focal_mm`; the principal point `center: [cx, cy]` in pixels of `image_size` (default its middle); the first radial distortion coefficient `k1` (-10 to 10, default 0). The pixel of a model point is `c + f (x, y) (1 + k1 r²)` with `x = X_c / Z_c`, `y = Y_c / Z_c`, scaled from `image_size` to the picture. A distorted picture is drawn as a larger pinhole picture and resampled (bilinear); a barrel distortion whose picture folds back inside the frame is refused. The `views` entry of the result adds `center` and `k1` when they are not the defaults. CLI: `--center X,Y` (shares of width and height), `--k1 K`. |
| AG-PH-03 | `qoob3d_core::photo::optics`: `Pinhole::from_extrinsics(rotation, translation, fov)` and its inverse `extrinsics`, `Optics {center, k1}` with `distorted`, `undistorted` (Newton; `None` beyond the `reach` of a barrel distortion) and `PhotoView::project(point, size)` → pixel and depth, `None` behind the camera or beyond the fold. Tests compare with the OpenCV formula written out. |
| AG-PH-04 | `qoob3d_core::photo::outline::visible_edges(meshes, view, size, settings)`: the edges of meshes as a camera (AG-PH-03, with its distortion) sees them. An edge of a mesh welded on a 1e-4 mm grid is an *outline* (one of its two triangles faces the camera, the other does not), a *crease* (both face it and their normals differ by more than `crease_deg`, default 25) or a *border* (it has one triangle). Each is tested in pieces of about 2 px: a piece is visible if its middle is in the picture and no triangle of any mesh crosses the ray from the camera before it (triangles of the edge itself and what is closer than a millionth of the way to the point do not count, so bodies that touch do not hide each other's edges). Visible pieces are chained where exactly two of one kind and mesh meet and straightened within 0.75 px (Douglas–Peucker). Lines shorter than `min_px` (default 8) are counted as `short`; the longest `max_lines` (default 200) are kept, the rest counted as `dropped`. A line has its kind, its mesh, pixels, the same points on the model (mm), the nearest and farthest depth and its length. Where an edge disappears is found within a pixel; the outline of a round body follows the mesh's facets. |
| AG-MC-25 | Tool `camera_edges {camera, width?, height?, parts?, source?, kinds?, min_px?, max_lines?, crease_deg?, model_points?}` (AG-PH-04), computed in the MCP process from the meshes of the built parts (built first if needed; all parts always hide edges, `parts` only chooses whose lines are listed; if not every part builds, only the named ones hide edges and a warning says so) or of the shapes of a throwaway script `source`; no picture is rendered. `camera` as AG-MC-17/24 (required); the size as `render` takes it (default 1024 x 768, or from `camera.image_size`); `kinds` a subset of `outline`, `crease`, `border`, chosen before `min_px` and `max_lines` count (`short`, `dropped` and the warnings speak of these kinds only); `max_lines` up to 2000. Result: `width`, `height`, `focal_px`, `lines: [{kind, part, length_px, depth_mm: [near, far], pixels: [[u, v], …], model?}]` (pixels from the top left corner rounded to 0.1, the longest first; `model` in mm only with `model_points: true`), `short`, `dropped`. At a line's depth one pixel is `depth_mm / focal_px` mm on the model. Warnings: no line in the picture; lines dropped. Errors of the arguments are `bad_request`, a part that does not build or a failed script `camera_edges`. |
| AG-SC-40 | `thin_walls(s, min_mm, #{ edge: mm })`: a measuring point is left out when it is closer than `edge` mm to the line where the surface it lies on and the surface its ray leaves through would meet, i.e. when `wall · cos α < edge · sin α` with α the angle between the two; so the strip beside a sharp edge (a wedge, a chamfer, the rim of a rounding), which is thin whatever the design, is not measured, while a wall with parallel faces (α = 0) always is. `edge` ≥ 0, default 0 (AG-SC-39 unchanged); an unknown option is a runtime error. Every answer of `thin_walls` adds `worst`: the thin places, each one connected set of thin triangles (they share a corner, or are the two sides of one wall), as `#{ thickness, at, area, bbox }`, the thinnest first, at most 5. `render` takes `thin_edge_mm` (0 to 100, only with `thin_mm`; CLI `--thin-edge MM`) and its `thin` adds `edge_mm` when a strip is left out and `parts: [{part, area_mm2, thinnest_mm, places, worst: [{thinnest_mm, at, area_mm2, bbox}]}]` for every part (or shown shape) with a thin wall. Core: `TriMesh::thin_walls_with(min_mm, Measure {edge_mm})`, `ThinWalls::places`. |
| AG-SV-12 | `POST /overlaps {parts?, min_mm3?, min_mm?}` and the MCP tool `overlaps`: every pair of parts that shares volume. The parts (all without `parts`; two or more) are built if needed, a part that fails is an error naming it. Pairs whose bounding boxes do not overlap by more than 1e-6 mm in every direction are told apart in the service; every other pair goes to a worker (one request per pair within the project's limits, through the machine-wide budget), which intersects the two BREPs. Where freeform faces nearly coincide a common can lose most of the volume or return too much, with the tolerance of AG-SC-25 as well as exactly; so a pair with a freeform body is intersected both ways, and where the two differ by more than a tenth the commons with one body moved by a few thousandths of a mm in three directions decide (the result nearest their median, or the median if neither is near). What both miss alike, such as a turned copy whose faces coincide exactly, is not found. Result: `parts`, `pairs` (all), `checked` (sent to a worker), `overlaps: [{a, b, volume_mm3, bbox}]` for a common volume above `min_mm3` (default 0.001), the largest first, `touching: [{a, b, volume_mm3, thickness_mm}]` for a common volume thinner than `min_mm` on average (volume over the largest side of its box, default 0.05 mm: faces that meet with what rounding and meshing leave between them, found in the first run of the Damen 5009 kit), `failed: [{a, b, kind, message}]` for pairs whose intersection failed, `unchecked: [[a, b]]` for pairs not started within 15 minutes, `min_mm3`, `min_mm`. Parts are compared where the scripts put them (not in their print pose). A part that prints inside its host (`print_with`) is listed like any other: its volume must be cut out of the host. |
| AG-PJ-08 | The part option `mirror: "xy" | "xz" | "yz"` or `mirror: #{ plane, name? }` declares a second part, the mirror image of the part through that plane at the origin, named `name` or `<part>_mirror`. It depends on its original alone, has its `color` and `print_with` and the mirror image of its `pose` (every turn by `a` about `n` becomes the turn by `-a` about the mirrored axis, the same count), and is a part like any other: built, cached, shown, checked, exported and depended on under its name. A worker builds it from the BREP of the original without running the closure again. A wrong plane, an unknown key or a name that is empty or the part's own is a load error naming the part; a name another part has is the duplicate error of the project. |
| AG-MC-26 | Tool `files_write {files: [{path, content}]}`: 1 to 200 files with the rules of `file_write` (AG-MC-03) in one call. Every file is checked before the first is written (allowed folders and extensions, 1 MiB each, symlinks, task files, a path given twice, a path that is the folder of another), so a refused file leaves the project unchanged. Result: `files: [{path, bytes, declared? | load_error? | note?}]` in the order given, from one discovery for all of them, and `load_errors` of all part and check files if a `lib/` script was among them. |
| AG-PH-05 | `qoob3d_core::photo::solve::solve_with(matches, edges, size, lens, Refine {start, k1})` adds to AG-PH-02 the fine adjustment of a camera: `edges` are lines of the model (polylines, at least 2 points) with pixels anywhere along them in the photo (at least 1), each pixel one equation: its distance to the line as the camera draws it (signed by the side of the nearest segment; with a lens that bends lines every segment is drawn in 8 pieces). `start` is a camera found before (pinhole, principal point, `k1`): only it is adjusted (no search, no `alternative`), its principal point is kept, and without a given lens its focal length is where the search for one begins. `k1` finds the radial distortion too, with the projection of AG-MC-24 (no point beyond the fold of a barrel distortion). Without `start` the points of AG-PH-02 are needed (6 with `k1`, 8 with `k1` and a free lens); in every case the points (two equations each) and pixels on lines give at least twice that number of equations. Shape checks (one line, one spot) take the points and lines together. After the adjustment the errors are weighted by Huber's rule (limit: 3 times their spread from the median, at least 2 px) and the camera is adjusted again until the weights settle, so a misread pixel pulls it only as one at the limit would. The answer adds `optics`, per line the distance of every pixel, and with `k1` its sigma (from the normal matrix with the error left, at least 0.5 px) `reach` (how far the pixels come from the principal point towards the farthest corner, 0 to 1) the `rms_px` of the same adjustment with `k1` held at 0, and with a given lens also that with `k1` 0 and the focal length found (and that focal length); `rms_px` is over every point and every pixel on a line, each counted fully. At most 100 lines, 20 000 model points and 2000 pixels on lines. |
| AG-MC-32 | `camera_solve` takes `lines: [{model: [[x, y, z], …], pixels: [[u, v], …], name?}]`, `start` (a camera as `render` takes it, AG-MC-17/24) and `solve_k1: true` (AG-PH-05); `points` may be left out with `start`. The answer adds `lines: [{name, pixels, rms_px, max_px}]` (a line without a name is `lines[i]`), `refined: true` with a start, `k1: "solved"` with `k1_sigma`, `k1_reach`, `rms_px_without_k1` and with a given lens `without_k1_focal_found: {rms_px, focal_mm}`, `max_px` over every point and every pixel on a line, and the camera gets `k1` when it is not 0 and `center` with `image_size` (the picture's size) when the principal point is not the middle. A warning names up to 3 points or pixels on lines whose error is more than 3 times the rms and more than 2 px (`name pixels[j]` for a pixel on a line) and says they are weighted down, not left out; another a solved `k1` beyond ±0.5; another a `k1` within two sigma of 0 (not told apart from 0), else one that takes up a given focal length (the focal length found without `k1` leaves an error below 1.15 times `rms_px`), else one that lowers the error little (`rms_px_without_k1` below 1.15 times `rms_px`: likely differences between model and photo; the sigma covers reading errors only), else pixels that reach less than half way to the corners. The tool text shows a refinement that keeps the lens (`focal_mm` beside `start`). Refused: a line with fewer than 2 model points or no pixel, unknown keys (named `lines[i]`), a `start` that is no camera (named `start`), too few equations. The model lines come from the edges the agent knows, e.g. `camera_edges {model_points: true}`. |

Open: taking over a folder of files from outside the project (the agent of a chat client has
no place on the machine to put one); `camera_edges` does not find the edges *in the photo*
(the agent or the human reads those); `overlaps` runs its pairs one after the other.

### 6.11 How a part prints, and which of its faces are seen

Source: the human's question how QOOB3D can help to choose a print pose and to split parts
for size and colour (research of 2026-12-10: the auto-orientation of OrcaSlicer and Tweaker
scores overhang area, bed contact and support contact but does not know which face must
look good; the surface of a sloped face is the textbook staircase of its layers). The
measure is deterministic; which faces are seen is declared with the part, so a check can
hold it. No slicer runs (ADR-0002). **Everything here is an option.**

| ID | Requirement |
| --- | --- |
| AG-PR-01 | `qoob3d_core::mesh::printing`: `TriMesh::print_surfaces(Printing {layer_mm, overhang_deg, step_mm}, visible)` (defaults 0.2, 45, 0.4) gives every triangle of a mesh that stands in its print pose (+Z up, the bed at its lowest z) one finish from its geometric normal: `bed` (level, looks down, within 1e-3 mm of the lowest z), `top` (looks up, within 0.5° of level), `stepped` (rises at a slope whose layers stand back by `layer_mm / tan(slope)` > `step_mm`), `overhang` (looks down and is flatter than `overhang_deg` from the horizontal by more than 0.01°, so a 45° chamfer prints without support), `wall` (everything else). Result: the finish per triangle, the areas per finish with the widest step (width, slope, triangle), the same for the triangles of a mask (`visible`), the height, the layers (rounded up), the size of the bed contact, and `starts`: the places where printing would begin in the air, i.e. groups of welded vertices on one level with no lower neighbour, above the bed, where the surface around them looks down (the tip of a hanging cone; not the floor of a pocket). `summary` gives it as JSON with places in model coordinates, at most 5 starts. Degenerate triangles and an empty mesh give zeros, never a panic. |
| AG-PJ-09 | The part options `visible` and `hidden` declare which faces of a part are seen: each is `"all"`, one rule or an array of rules; a rule is `#{ facing, within, box }` with at least `facing` or `box`: `facing` a direction (`"+x"` … `"-z"`, `"x"` … `"z"` or `[x, y, z]`), `within` the widest angle in degrees between the face's normal and it (0 to 180, default 45, only with `facing`), `box` two corners in mm. A triangle is picked if it looks into `facing` and its middle is in the box; seen is what a `visible` rule picks and no `hidden` rule does, with `hidden` alone everything else. A rule picks whole triangles of the mesh: it tells faces apart, it does not cut one. Rules are in the coordinates the part is modelled in and do not change with its pose; the mirror image of a part (AG-PJ-08) gets the mirrored rules. `/status` lists them per part as `visible` and `hidden` (`[{facing?, within_deg?, box?}]`, absent when empty). A wrong rule is a load error naming the part and the option. Core: `qoob3d_core::project::{FaceRule, Faces}`. |
| AG-SC-41 | `print_report(s)`, `print_report(s, #{ layer, overhang, step, rotate, visible, hidden })` and the same with a part name instead of a shape (in checks and `run_script`): the summary of AG-PR-01 on the mesh of the project's `[mesh]` settings as a map (`height_mm`, `layers`, `contact`, `slender`, `surface`, `visible`, `starts`). A shape is measured as it stands. A part named as a string is measured in the pose it declares and with the faces it declares, a part with `print_with` in the pose of its host (as AG-PR-02), and a check that asks has then read the host too, so it becomes stale with it (AG-CK-03); the options `rotate` (as in `pose`), `visible` and `hidden` replace the declaration. The service hands the declarations of all parts to every check and `/run`. |
| AG-PR-02 | `qoob3d_project::printing`: `declared(client)` reads pose, `print_with` and faces of every part from `/status`; `measure(shown, declared, asked)` measures every shown mesh in its pose: the turns asked for, else the pose of the part it prints with, else its own, else as modelled (`posed`: `asked`, `declared`, `as_modelled`). `warnings` names per part: visible faces that are stepped (area, widest step) or need support, starts, no flat face on the bed, and that the faces of a part printed inside another count as free surface; at most 20. |
| AG-MC-27 | Tool `print_report {parts?, source?, rotate?, layer_mm?, overhang_deg?, step_mm?}`, computed in the MCP process from the meshes of the built parts (built first if needed; all without `parts`) or of the shapes of a throwaway script `source` (measured as they stand, nothing declared). `rotate` is one `[axis, degrees]` or a list of them (axis `"x"`, `"y"`, `"z"` or `[x, y, z]`) and replaces the pose of every part named: a what-if that changes no file. `layer_mm` 0.01 to 5, `overhang_deg` 0 to 90, `step_mm` 0.01 to 100. Result: `settings`, `parts: [{part, posed, rotate, print_with?, height_mm, layers, contact: {area_mm2, size_mm}, slender, surface: {total_mm2, bed_mm2, top_mm2, wall_mm2, stepped_mm2, overhang_mm2, widest_step}, visible, starts: {count, at}}]`, and the warnings of AG-PR-02 in the envelope. Errors of the arguments are `bad_request`, a part that does not build or a failed script `print_report`. |
| AG-MC-28 | `render` takes `print_surfaces: true` or `{layer_mm?, overhang_deg?, step_mm?}` (CLI `--print-surfaces[=LAYER,OVERHANG,STEP]`): the model stays where it is modelled, and every face gets the colour of its finish in the pose its part declares: on the bed `#2F80ED`, stepped `#F2A900`, overhang `#E5484D`, everything else `#C8CCD0` instead of the part's colour; on a part that declares faces the three colours are mixed half with the grey where it is not seen. The result gets `print: {settings, colors, parts, warnings}` with the parts as AG-MC-27 answers them. Not together with `thin_mm` or `style: "edges"`. |

| AG-MC-29 | Tool `bodies {parts?, source?, max_bodies?}`: the separate bodies of every part (built first if needed; all without `parts`) or of the shapes of a throwaway script, computed in the MCP process by `qoob3d_core::mesh::bodies` on the mesh a slicer gets (`TriMesh::welded`). A body is a set of triangles joined through edges; at an edge where more than two triangles meet (bodies that touch along an edge or a face) each triangle is joined to the one that encloses material with it, so touching bodies stay apart. Per part: `bodies` (shells with positive volume), `voids` (shells that are inside out: enclosed hollows), `volume_mm3` (the sum) and `list`, the largest volume first, at most `max_bodies` (default 20, 1 to 200) with `more` counting the rest: `{volume_mm3, size_mm, bbox: {min, max}, center, triangles, closed, box_gap_mm, void?}`; `center` is the centre of volume (of an open or flat shell the middle of its box), `closed` whether every triangle found its neighbour at every edge, `box_gap_mm` the distance from its box to the box of the nearest other body of the part (0 if they touch or overlap, `null` without another). Warnings: a part that is more than one body, naming the smallest with its place and gap; bodies that are not closed; at most 20. Errors of the arguments are `bad_request`, a part that does not build or a failed script `bodies`. |
| AG-MC-30 | `render` with a `camera` takes `crop: {x, y, width, height}` (CLI `--crop X,Y,W,H`, only with `--camera`): only that part of the camera's picture is rendered, in pixels of the picture `width` x `height` from its top left corner. Camera and lens are those of the whole picture: the focal length refers to it, and the principal point is moved by the crop's corner (an off-axis pinhole); with `k1` the pinhole canvas holds what the crop's border shows, and its principal point lies on a pixel corner, so the crop and the same part of the whole picture are drawn on the same pixels. An `underlay` is cut to the same part. With a crop `width` and `height` may be up to 32768, the crop itself 16 to 8192 a side, inside the picture. The image and the result's `width`/`height` are the crop's; the result adds `crop` and `picture: {width, height}`, the camera in `views` is that of the whole picture. Refused: a crop with `view`, `views` or `region` (frame a view with `region`), outside the picture, with other keys. |
| AG-PR-03 | `qoob3d_core::project::poses::candidates(mesh, visible, current pose, printing, bed)` lists the poses a part could print in: the pose it has now (with its own turns), lying on each of its flat faces (normals within 2° merged, at least 0.5 % of the surface and 0.01 mm², the 12 largest) and on the six sides of its box, no direction twice. One turn brings a direction to the bed (about the axis down × −Z, written with a positive largest component; 180° about x for +Z); a pose that does not fit the bed is turned about Z as an export turns it (AG-SV-11). Each is measured as AG-PR-01 measures it and judged: rejected for `no_flat_contact` (less than 10 mm² on the bed), `does_not_fit_the_bed` (no room at any turn as an export lays it, clear of the exclusion zone if that is a box at the front left corner; zones of another form, as some printers have them, are not judged), `too_high` (above the printer's height) and `support_on_visible_faces` (more than 10 mm² of seen overhang); its cost in mm² is seen overhang + 0.5 × seen stepped + 0.3 × hidden overhang + 10 per start in the air, where a part that declares no visible faces counts all as seen. Order: fewer rules broken, lower cost (to 0.01 mm²), larger bed contact, lower height, the current pose first among equals. |
| AG-MC-31 | Tool `pose_candidates {parts?, source?, layer_mm?, overhang_deg?, step_mm?, printer?, max?, picture?, view?}`, computed in the MCP process (`qoob3d_project::printing::poses`) from the built parts (all without `parts`, each with its visible faces) or the shapes of a throwaway script, on the bed of `printer` (default `bambu-lab-p1s`; its size, corner zone and height). Per part `{part, candidates, more, current}`: at most `max` (default 6, 1 to 12) candidates `{rank, ok, rejected, cost_mm2, current, pose, rotate, down, size_mm}` with the numbers of AG-MC-27, where `pose` is the part option to write (`null`: as modelled); `current` names the rank of the pose the part has now; a part with `print_with` has no candidates. Warnings: a part whose pose is not the best by at least 1 mm² of cost or breaks a rule, a part no pose suits, a best pose higher than 5 times the shorter side of its contact, a part that prints inside another. `picture: true` (one part named, or a script) adds a contact sheet: one cell of 480 x 360 per listed candidate, in `view` (default `iso`), the part lying on the bed in that pose and coloured as AG-MC-28 colours it there, labelled with the rank (CLI `render-project --poses=X,Y,Z,DEG+…;…`, `-` for no turn); the result adds `picture: {path, view, cells, cell, colors}`. Errors of the arguments are `bad_request`, a part that does not build or a failed script `pose_candidates`. |
| AG-MC-33 | Tool `fit_sample {pin_d?, depth?, clearances?, labels?}` writes a fit sample into the project, printed once per printer and filament, so that the clearance of joints is a measured value of the project: `parts/fit_sample.rhai` declares the part `Fit sample`, a plate `depth` thick (default 4, 1 to 20 mm) with a row of through holes `hole(pin_d, depth + 1, c)` for every clearance `c` per side (default 0 to 0.3 in steps of 0.05, 1 to 12 numbers from 0 to 1), pitch the widest hole + 5 mm, plate as high as the widest hole + 11 mm, each hole's clearance engraved 0.6 mm deep in hundredths of a mm below it (`labels`, default true, 3 mm high in the font of new projects, copied into `lib/examples/` with its licence when missing), and one loose pin per hole: a foot `pin_d + 3` square and 1.5 high with the pin (default 3, 0.5 to 20 mm) reaching `depth + 1.5` above it. The numbers are at the top of the script, which the human may change. `values/fit.toml` gets `fit.press` 0.1 (the smallest clearance at which a pin goes in pressed and holds) and `fit.slip` 0.2 (at which it slides and turns) as assumptions, each unless a file of `values/` defines it (an id defined twice keeps every value from loading) and none if the file is there or the values do not load; a warning says what is kept, and `next` and the script name the file the measured values go to. The part file is discovered as `files_write` discovers. Answer: `part`, `files` (written, with `declared`), `clearances`, `pin_d`, `depth`, `next` (build, export, print, try, write the values as measured; joints read `value("fit.slip")`). Refused with `bad_request`: an argument out of its range, a part file that is there (change it with `file_write`). |

Limits, known and accepted: the finish comes from the normal alone, so support that stands
on the part below an overhang, bridges, seams and warping are not judged; a part printed
inside its host is measured alone; a rule for visible faces cannot cut a large flat face.

Open, in the order agreed with the human (not specified yet):

- **A model as a kit of single-colour pieces**: specified in §6.13 (AG-KT-01..06). The
  notes it was written from:
  - a split is judged per piece in its best pose (print report, visible faces) and over the
    kit (pieces, colours, plates, filament changes = 0, visible faces that still print
    badly); the agent proposes splits from what the model is (hull, deck, superstructure,
    trim), the tools score them;
  - seams belong where they are not seen: on a colour boundary, in a crease or a step of
    the shape, under another piece; a seam across a visible face is reported;
  - the cut face should become the bed face of the piece (flat, large contact);
  - joints as helpers with measured clearance: pins and sockets, clips, tongues, glue
    faces with locating keys; each must print without support in the pose of its piece;
  - the kit must go together: no two pieces share volume (`overlaps`), joints fit with
    their clearance, and every piece can be put in along some direction in some order;
  - a size limit (the bed) is one more rule of the same split, not a tool of its own.
- **Colour report** for what stays multi-colour in one piece: colours per layer, filament
  changes, purge estimate; an inlay helper.
- **Slicer estimate** (time, material) from the real slicer: Bambu Studio 2.09 sliced
  headless but reported a weight of 0 and crashed on saving with a project that only names
  presets.

Wishes of the agent after the Damen 5009 run of 2026-12-10 (to do after the above, not
specified yet):

- **Open or closed faces in the exported file**: the existing mesh check did not notice
  the error with the closed glass face. What exactly the check compares (openings a part
  names against the exported mesh is one reading) is to be clarified with the agent's case.

Wish of the agent of the Lake Constance ferry project, 2026-12-10 (parked by the human the
same day: it may be solved another way; not to be built without a new word):

- **Float report** for a model that is to swim: from the printed parts and how they are
  filled (walls, infill, filament density, or a weighed mass per part) the mass and the
  centre of gravity; from the closed outer hull the waterline at which it floats,
  displacement, centre of buoyancy, the metacentric height GM and the righting arm and
  moment at angles of heel; and the ballast (mass and place) that brings it to a wanted
  waterline with a wanted GM. The agent did this by hand from hull sections with a script
  of its own (volume and its centre below a waterline, the second moment of the waterplane).
  On the mesh it is exact: the body below a plane (volume, centroid, the cut polygon with
  its area and second moments) is pure code for `qoob3d-core`, testable against a box barge
  (`GM = B² / 12T + T / 2 − KG`). To clarify: which parts are the hull that displaces water
  (a hollow part needs its outer envelope), fresh or salt water, free trim or level keel,
  and how good a mass estimate without a slicer can be (the report should say its margin).

### 6.12 Translucent parts

Source: the agent of the Damen 5009 run, 2026-12-10: `color: "#303A4280"` for the glass of a
bridge was refused, and nothing in a picture or a slicer project could say "one looks
through this". Decided the same day (ADR-0034, ADR-0019): the opacity is part of the colour,
not a second option; it says how a part looks, and only whether it is below `FF` says
something about the print.

| ID | Requirement |
| --- | --- |
| AG-PJ-10 | The part option `color` also takes `"#RRGGBBAA"`: the last two digits are the opacity, `01` (almost clear) to `FF` (opaque), and the name `clear` (`#FFFFFF40`, glass without a colour of its own). The colour is reported in upper case as `#RRGGBB` when it is opaque (also for `…FF`) and as `#RRGGBBAA` otherwise; `/status`, the app and `render` take it from there. Opacity `00` is refused with the reason (nobody would see the part); every other spelling as in AG-PJ-07, the error naming both forms and the names. There is no separate `opacity` option. |
| AG-RD-02 | The app and `render` draw a part whose colour is not opaque translucent: first everything opaque with its edges, the bed and the grid, then the translucent faces, of which only the nearest at every pixel is blended over the picture with the colour's opacity (the depth of all translucent faces is drawn first, then the colour where a face has that depth). So the picture does not depend on the order of parts or triangles, and one looks through exactly one layer of glass: a second translucent face behind the first does not show, what is opaque behind both does, with its edges. Without a backdrop (`background: "transparent"`, an `underlay`) the picture is as transparent there as the glass leaves it. Opaque as any body: every part in an edges-only picture (`style: "edges"`: glass hides the edges behind it, as in `camera_edges`), in a picture that marks faces (`thin_mm`, `print_surfaces`), and the cut through a translucent part in a section (filled in the cut colour). Measures, checks, `thin_walls`, `print_report` and `bodies` do not know the opacity. |
| AG-SV-13 | In a slicer project (`/export` with `project`, AG-SV-10) a colour that is not opaque is a filament of its own (the same colour opaque is another one, so without `multicolor` they are on different plates): `filament_colour` holds it with eight digits, as Bambu Studio writes its own translucent colours, and its preset is the printer's `Bambu PLA Translucent …` (`Presets::translucent`; PLA like the opaque `Bambu PLA Basic`, so both bond in one multi-colour object). The details list per filament `translucent` and `preset`, and one warning names the translucent filaments, the preset chosen for them and that the material is to be chosen in the slicer: how clear a print gets depends on walls, infill and layer height, not on the opacity. Checked with Bambu Studio's command line where it is installed: every listed printer has that preset and is in its `compatible_printers`, and a project with a translucent filament is loaded and sliced with the colour kept. STL, plain 3MF and STEP carry no colours and are unchanged. |

Limits, known and accepted: one layer of glass only (a window behind a window is not
seen, which also keeps a glass body from showing its own far side); the edges of a
translucent part are drawn before it and so lie under its tint; a translucent part below
the bed's plane is blended over the grid; the opacity is not a prediction of the print.

### 6.13 A model as a kit of single-colour pieces

Status: **specified 2026-12-10; K1 implemented the same day (AG-KT-01, AG-KT-02 without the
script function, AG-KT-06), K2 to K4 not built; each phase ends with a green check.**
Decided with the human the same day: kits are a part option (several per project); joints
plug together and hold by themselves, glue is optional; the agent picks the kind of joint
per seam, there is no default kind; the acceptance run is the Damen 5009 at 1:87.
Source: the human, 2026-12-10: splitting a model means a kit, also for a model that fits the
bed whole (a car, a ship). The goal is print quality and no filament changes, not size:
every piece has one colour and prints in the pose in which its seen faces come out clean,
and the pieces are joined again by glue, pins or clips. The Damen 5009 runs showed the cost
of the alternative (a boat in four colours: 10.6 h and 129 g for 9 g of model; as nine
one-colour parts three plates of 15 to 21 minutes) and what was missing: named part sets
for `export`, seams nobody checks, joints written by hand, no word on how a kit goes
together. The agent proposes the split from what the model is (hull, deck, superstructure,
trim) with `split`, `common` and its own parts; the tools here measure a proposal, so two
variants can be compared. **Everything here is an option**: a project without a kit works
as before.

| ID | Requirement |
| --- | --- |
| AG-KT-01 | (K1) The part option `kit: "Name"` (or a list of names) puts a part into a kit; a kit is the parts that name it. `export` takes `from_kit: "Name"` for its parts (added to those named; `kit` there stays the file name of one combined file), and the tools below take `kit`; without kits, the parts named or all parts are one kit. A mirror image belongs to the kits of its original. `/status` lists the kits of every part. |
| AG-KT-02 | (K1) Tool `kit_report {kit?, parts?, printer?, layer_mm?, overhang_deg?, step_mm?, multicolor?, overlaps?, slots?}` (the script function `kit_report(kit)` for checks comes later). A piece is what prints as one object: a part, or with `multicolor` a host with the parts that print inside it, measured as one object without the faces where its parts lie against each other (at four points of a triangle: a face of another part looks the other way within 0.05 mm, a part listed later looks the same way within 0.05 mm, or the point is inside another closed part), with what lies less than half a layer above the bed set on the bed; a guest is no piece of its own then; without `multicolor` a part with `print_with` is a piece in its own pose, and one warning names such parts. Per piece its colour, its filaments (1, more with `print_with` guests), bodies (AG-MC-29), the print report of its declared pose on the seen faces (AG-PR-02), the rank of that pose among the pose candidates (AG-PR-03) and the best one if it is better, whether it fits the printer's bed; a piece that declares no visible faces counts all its faces as seen, with one warning naming all such pieces; over the kit `totals: {pieces, colours, plates, multicolour_pieces, seen_overhang_mm2, seen_stepped_mm2, starts, overlaps}` (pieces and plates as the slicer project lays them out with the same `multicolor`, AG-SV-10; `multicolour_pieces` are objects that change filament while printing; the areas and starts count every copy of a piece (`count` of its pose), as the totals of the problems do, while a piece lists them once; overlaps of pieces as AG-SV-12, only with `overlaps: true` because they take minutes, else null) and the problems grouped by kind in the order they cost: `[{kind, count, total?, unit?, worst, more}]` with the kinds `filament_changes` (naming every filament with its parts), `ams_slots` (a plate that needs more filaments than `slots`, default 4; more filaments in the whole kit is a warning: spools are swapped between plates), `overlaps`, `seen_support`, `starts_in_air`, `off_bed`, `pose_not_best`, `no_good_pose`, `seen_terraces`; in each kind the largest first (in `pose_not_best` the poses that break a rule before those that only cost more, which count 0 if they cost less than the best), at most five entries and the count of the rest, so a long kit still shows every kind. Pairs `/overlaps` could not compare are named in a warning. Computed in the MCP process like `print_report`. Two variants of a split are compared by their totals. |
| AG-KT-03 | (K2) Seams: where two pieces of a kit touch (faces that face each other within `gap_mm`, default 0.3 mm, and overlap seen along their normal), the contact patch is a seam face of both. `kit_report` adds per pair the contact area, the seam length and the **seen** seam length (the border of the patch where the face beside it is a seen face of that piece), and per piece whether its largest seam face lies on the bed in its pose. Problems: a seen seam (with its length and place), a piece whose largest seam face is not its bed face. `render` with `seams: true` draws seam lines, seen ones in their own colour. |
| AG-KT-04 | (K3) Joints are declared, not only modelled: the part option `joints: [#{ kind, with, at, axis, d, depth }]` (`kind`: `dowel` = a hole in both pieces and a loose pin, `pin` = a pin on this piece and a hole in `with`, `key` = a tongue of the profile `d` in a socket of `with`), at a point of the seam in model coordinates; no kind is the default, the agent picks one per seam. Every joint is made to plug together and hold without glue (glue stays possible): in the part closure `joined(shape)` adds the pins and tongues and cuts the holes and sockets of the part's own declaration with the clearance `value("fit.press")` of AG-MC-33 (`fit: "slip"` in a joint for one that must come apart again); the loose dowels of a kit are one part `<kit>_dowels` with its `count`. `kit_report` lists every joint: both pieces found, the axis within 45° of vertical in the pose of every piece it is in (else it needs support), the hole fully inside its piece (`thin_walls` around it not below 0.8 mm). |
| AG-KT-05 | (K4) Tool `assembly {kit?, parts?}`: from the seams and joints, for every pair of pieces in contact the directions along which one can be taken off the other (no contact normal against it, joint axes fix it); a disassembly found greedily over the candidate directions (joint axes, contact normals, ±x ±y ±z); the answer is the assembly order (the disassembly reversed) with the direction of every piece, or the pieces that lock each other. The script function `assembly(kit)` gives the same for a check. |
| AG-KT-06 | (K1) The guide and the reference describe the loop: propose a split, give every piece a colour, `kit`, `visible` faces and a pose (`pose_candidates`), measure with `kit_report`, move seams and change poses until the problems are gone; joints after the fit sample. |

Limits, known and accepted: the tools do not split a model by themselves; seams are found
between pieces as they are modelled, so a gap wider than `gap_mm` is no seam; clips (a
flexing hook) are not a joint kind yet: at 1:87 they are too small to flex in PLA; pins,
dowels and keys that are pressed in come first.

## 7. Acceptance

- R1: the three M0 probe parts written as scripts reproduce the analytic volumes from
  the M0 probe (`docs/concept/m0-report.md`, formulas in
  `crates/qoob3d-kernel/tests/script_examples.rs`) to < 1e-6 relative; build times as AG-SC-15.
- R2: an endless script is killed after the time limit while the service answers; changing
  one part rebuilds only it and its dependents.
- R3: CLI and service pass `crates/qoob3d-app/tests/service.rs`.
- R4: a fresh agent, given only the MCP server and a task file "box with lid and pin
  connection, 0.2 mm clearance", builds both parts with a check and hands the task over in
  state `review`; the human sets `done`.
- R5: the fresh-agent run is repeated with a new free-text task; the task ends in `review`
  with parts and checks bound, and the agent's friction list has no item of sections 6.2–6.3.
- Real model (6.6): the Damen 5009 kit project builds from an empty cache with every part
  valid and every printed part watertight, its checks pass, and every exported 3MF loads in
  Bambu Studio as manifold (opt-in test `crates/qoob3d-app/tests/acceptance.rs`).
- Photos (6.9): for two photos of the Damen 5009 put into `lib/photos/`, `photo_info` reports
  the focal length the phone shows, and `camera_solve` with eight points read off the photo
  gives a camera whose `render` shows the hull where the photo shows it (judged by the human).
- Mesh import (6.5): a 3MF written by Bambu Studio from two parts of known volume imports
  with both volumes and sizes; the human's 3MF of a real part, copied into `lib/`, imports in
  a fresh agent session and the agent can measure it.
