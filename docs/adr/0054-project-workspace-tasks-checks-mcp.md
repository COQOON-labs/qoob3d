---
id: ADR-0054
title: The project folder is the shared workspace of human and agent, with a task inbox, checks as the review gate and MCP as the agent's main interface
status: accepted
date: 2026-11-23
crates: [qoob3d-core, qoob3d-kernel, qoob3d-project, qoob3d-app]
tags: [architecture, ai-first, mcp, tasks, checks]
supersedes: []
superseded_by: null
---

## Context

Models are Rhai scripts in a project folder, built in worker processes by a service
(ADR-0053). That lets an agent build, but more is needed for real work: a place for the
human's intent (tasks, requirements, ideas), a rule for when work counts as finished that does
not depend on the agent's goodwill, a way for the agent to see its result, and an interface
that every MCP client can use, including clients without their own file tools. Agents do not
know the script API from training, so it has to be served with the tools.

## Decision

### One workspace, all text in Git

The project folder is the single shared workspace: `qoob3d.toml`, `parts/`, `lib/`,
`values/`, `checks/`, `tasks/`, plus the generated `out/`. No second store, no database.
`qoob3d init <DIR>` creates it, including `lib/examples/` with the files the reference
examples import.

### Task inbox

- Every task, requirement or idea is one Markdown file `tasks/NNNN-slug.md`: a TOML header
  (title, kind `task`/`requirement`/`idea`, state, bound `parts` and `checks`, created), the
  body, and a `## Log` of dated entries by `agent` or `human`.
- States: `open`, `in_progress`, `blocked` (the agent asks the human), `review`, `done`,
  `rejected`. The agent has five transitions: `open`/`blocked`/`review` → `in_progress` and
  `in_progress` → `blocked`/`review`. The human may make any change and alone decides
  `done` and `rejected`.
- The service serves the inbox (`/tasks`, `/task/<id>`, role required) and serialises task
  writes; the CLI (`qoob3d task …`) acts as the human.

### Checks are the gate

- `checks/*.rhai` declare named checks with `check(...)` and `expect…`. `/check` builds stale
  parts first and runs each check as one worker request. A result is `passed`, `failed`,
  `never_run` or `stale` (its file changed or a part it read was rebuilt).
- **Review gate**, enforced by the service: a task or requirement moves to `review` only with
  at least one part and one check bound, every bound part `current` and every bound check
  passed; an idea needs a note saying what was done.
- `/save` (MCP `save_state`) commits with the `git` executable only when every part builds
  and every check passes, only project paths (never `.qoob3d/` or `out/`), and only when the
  project folder is the top level of its repository.

### MCP is the main interface

- `qoob3d mcp [DIR]` is a hand-written, synchronous JSON-RPC 2.0 server on stdio; stdout
  carries only protocol messages. Its tools are thin wrappers over the service API and
  answer with the service envelope `{ok, duration_s, warnings, result}`; it starts the
  service on demand.
- `task_update` always acts as role `agent`, so `done` can never be set over MCP.
- **Confined file tools** (`file_list`, `file_read`, `file_write`) work on `qoob3d.toml` and
  the project folders only: `.rhai`, `.toml` and `.md`, at most 1 MiB, any symlink on the path
  refused, task files read-only (tasks change through the task tools).
- **Several files in one call** (`files_write`, AG-MC-26): generated part files are large,
  and a call per file costs the agent a round trip each. All files are checked before the
  first is written, because half a kit on disk is worse than none; there is one discovery
  for all of them. Taking over a folder from outside the project was not built: the agent
  of a chat client has no place on the machine to put one, and a tool that copies from
  anywhere would undo the confinement.
- **Parts that share space are a question to the service** (`overlaps`, AG-SV-12): a kit
  in several colours, or one that is glued, must not have two parts in the same place, and
  `measure` answers that for one pair only. The service sorts out the pairs whose boxes are
  apart and sends every other pair to a worker on its own, so one intersection that fails
  or runs into a limit is reported for its pair and the rest is still answered.
- **The agent sees its result:** `render` runs `qoob3d render-project` in a child process and
  returns PNG images of named views (2 to 6 views as one labelled contact sheet); `measure`
  and `run_script` (a throwaway worker that writes nothing) answer geometric questions
  exactly.
- **The agent compares with photos and looks inside** (AG-MC-17..19): instead of a named
  view `render` takes the pinhole camera of a photo (position, target, roll, and the lens
  as field of view or as 35 mm equivalent focal length, the value EXIF carries), a section
  plane that cuts the bodies open, and a wall thickness below which surfaces are marked.
  Where that camera comes from (`photo_info`, `camera_solve`) and how model and photo are
  compared (`render` without backdrop, with edges only or over the photo; `camera_edges`)
  is ADR-0058.
  The section is drawn by the renderer (fragments beyond the plane are dropped, the inside
  of a body's skin is painted in one colour), not by a boolean in a worker: it costs no
  build, works on the cached meshes of every part at once and cannot fail on a freeform
  hull. `render-project` reports what a picture shows in a last line `details: {json}` on
  stdout; the MCP tool merges it into its result.
- The script API reference, a workflow guide (at most 120 lines) and the example scripts are
  embedded in the binary and offered both as tools (`api_reference`, `guide`) and as resources
  (`qoob3d://script-api`, `qoob3d://guide`, `qoob3d://examples/…`).
- The CLI offers the same functions for humans and scripts.

### A workspace server for clients without a shell

- `qoob3d mcp --root <ROOT>` serves every project directly under ROOT instead of one
  (2026-12-10). A chat client such as the Claude desktop app starts its servers once from a
  fixed configuration and cannot run `qoob3d init`, so one entry per project made new
  projects impossible from the chat.
- It adds `project_list` and `project_create` (the skeleton of `qoob3d init` in a new folder
  plus `git init`, because `save_state` needs a repository). Every project tool takes the
  required argument `in_project`; the tool, its answers and the confinement inside the
  project are those of the single-project server.
- **The server keeps no current project.** A client may share one server between
  conversations, and a remembered project would leak from one into the other.
- **The confinement moves from the project to ROOT:** a project is named by one plain folder
  name, a symlink in its place is not followed, and `project_create` never touches a file or
  folder that exists.
- `qoob3d mcp [DIR]` stays as it is: the agent sessions of the workbench (ADR-0057) bind one
  session to one project.

## Consequences

- A new model project needs nothing beyond `qoob3d init` and one MCP entry in the client;
  with a workspace server one entry covers a folder of projects, and the agent creates them.
- Human in the loop by construction; an agent cannot hand over a red state or accept its own
  work.
- The API reference and the guide are product surface: they are tested (every example runs,
  the guide's minimal project builds) and must not contain repository paths or ADR numbers.
- **Open:** the app does not show or create tasks yet; mouse tools that write script lines,
  photo measurement and print analysis come after that.

## Rejected alternatives

- **Tasks in an external tracker or a database** – not in Git with the model, not readable by
  every agent, needs accounts.
- **The agent sets `done` itself** – removes the human acceptance.
- **MCP through an SDK with an async runtime** – a large dependency for a line-based protocol.
- **The API reference only as resources** – many clients do not show resources to the model;
  a tool always works.
- **Relying on the client's own file tools** – not every client has them, and they are not
  confined to the project.
- **A tool that switches the current project of a workspace server** – fewer arguments, but
  the state is shared by every conversation of a client that runs one server.
- **`project` as the name of the project argument** – `export` already has it (the slicer
  project file); one name with two meanings on one tool.
- **A camera given by view angles and a distance** (azimuth, elevation) – easy to say but
  not what a photo gives; eye and target come out of camera matching unchanged.
- **Only the true focal length and the sensor size as lens** – exact, but EXIF often has
  no usable sensor size; the 35 mm equivalent is one number that is nearly always there,
  and `fov_deg` covers every other source.
- **A section as a boolean cut of the parts** (`split` in a throwaway script) – exact cut
  faces, but a build per picture and per part, and it fails where booleans fail.
- **`project_create` in an existing folder** (as `qoob3d init` allows) – an agent could turn
  any folder of the human under ROOT into a project unasked; the human does that with the CLI.

## References

- Code: `crates/qoob3d-core/src/tasks/`, `crates/qoob3d-kernel/src/script/check.rs`,
  `crates/qoob3d-project/src/service/{checks,probe,save,tasks}.rs`, `crates/qoob3d-project/src/mcp.rs`,
  `crates/qoob3d-project/src/mcp/{tools,files,render,resources,workspace}.rs`,
  `crates/qoob3d-project/src/mcp/{guide,workspace}.md`, `crates/qoob3d-project/src/init.rs`, `crates/qoob3d-app/src/{project_render,service_cli}.rs`
- `docs/requirements/agent.md` (sections 4, 6.7 and 6.8), `docs/script-api.md`,
  `docs/concept/werft-concept.md` (sections 2, 5, 6, 7)
- Related: ADR-0053, ADR-0055
