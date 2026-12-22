# qoob3d-app

Library + binary `qoob3d` (ADR-0013): the app that shows a script project live, the CLI and
`render-project`. The service, its workers, the service client, MCP and `init` live in
`qoob3d-project` (ADR-0036); `main.rs` dispatches to them.

## Rules

- **Avoid the egui deadlock:** inside `ui.input(|i| …)`/`ctx.input(…)` **no**
  `Response` methods and no other `ctx` accesses. Fetch the state into local
  variables beforehand.
- Navigation exactly as in `docs/design/controls.md` (ADR-0008). When changing, adjust both.
- egui draws the overlays (ViewCube, navigation bar, pivot), wgpu the scene (ADR-0019).
- **No visible texts in code** (ADR-0020): always `tr("key")` / `tr_args(…)`.
  Create new keys in **all** `locales/*/main.ftl` (English = base). `cargo xtask i18n`
  checks this. Numbers via `i18n::decimal`.
- Translation keys always as literals in code, never assembled via `format!` – otherwise
  `cargo xtask i18n` does not find them.
- Colors from `theme.rs` / `docs/design/theme.md`.
- Cursor rule (docs/design/controls.md): arrow everywhere, pointing hand only on the ViewCube,
  grabbing hand while dragging. Labels are not selectable.
- Persistent settings belong in `Settings` (serde, `#[serde(default)]`).
- Every new interaction needs: a UI test in `tests/ui.rs` or `tests/project.rs`
  (egui_kittest) and, if it affects the camera, a step in `--smoke-test`.
- Textures displayed by egui must deliver gamma-encoded values (ADR-0019).
- HTTP never runs on the UI thread (WA-LV-01): the `Poller` thread talks to the service.

## Files

- `src/main.rs`: entry point, CLI switch. `src/lib.rs`: modules for tests.
- `src/bundle.rs` + `assets/`: `qoob3d bundle` writes `QOOB3D.app` around the running
  executable (WA-OP-05; built beside its place and renamed, only a bundle with our
  identifier is replaced) and `icon()`, the icon of the running app (WA-OP-06; without
  `with_icon` eframe puts its own icon into the Dock, also over a bundle's). `assets/icon.png`
  is the master (the notched cube rendered by `render-project --plain` in `ACCENT`, on a
  plate of 824 px in a 1024 px picture); `assets/qoob3d.icns` is made from it with `sips`
  and `iconutil`, which stores the 16 and 32 px entries as packed ARGB, not PNG. Change both
  files together.
- `src/cli.rs`: arguments (`--project`, `--smoke-test`) and the subcommands `serve`, `worker`,
  `build`, `status`, `export`, `values`, `bench`, `check`, `task list|show|new|set`, `init`,
  `bundle`,
  `render-project` (`RenderArgs`: views or a camera with `--center`/`--k1`, `--section`,
  `--thin` with `--thin-edge`, `--print-surfaces[=L,O,S]`, `--plain`, `--edges`, `--underlay`
  with `--opacity`, `--crop X,Y,W,H` of a camera's picture, `--poses` of one part), `mcp` (the project ones run code of
  `qoob3d-project`).
- `src/service_cli.rs`: CLI clients against the service of the working directory (AG-SV-02),
  `check` (exit 1 if a check failed) and `task …` as role human.
- `src/project_render.rs`: `qoob3d render-project` (AG-RD-01): build through the service, load
  meshes (or `--source FILE`: the shapes of a throwaway script via `/run {meshes}`), render
  orthographic, framed tightly (`Camera::fit_tight`) or on `--region` (AG-MC-12);
  `--views a,b` gives a contact sheet (`project_render/sheet.rs`, built-in 5x7 label font).
  `Picture` is what `cli::RenderArgs::picture` makes of the arguments: shots, size, `Look`
  (region, section, `plain`, `edges`) and `thin_mm` with `thin_edge_mm` (thin triangles
  marked per part mesh before the merge, `THIN_COLOR`; the details list the thin places per
  part, AG-SC-40) or `print` (AG-MC-28: `mark_print` colours every face by its finish in
  the pose its part declares, `PRINT_COLORS` on `PRINT_CLEAN`, paler where a part does not
  declare it seen; the report of `qoob3d_project::printing` goes into the details);
  `--poses` (AG-MC-31, `draw_poses`): one cell per pose of the one part shown, posed by
  `PrintPose::apply_shapes` after `mark_print` coloured it for that pose, labelled with the
  rank (the label font has the digits);
  the last stdout line is `details: {json}` for the MCP tool
  (AG-MC-17..19). The meshes with their part names come from `qoob3d_project::scene`.
  `project_render/underlay.rs` (AG-MC-23): the photo under a picture, decoded here and
  nowhere else: PNG with the `png` crate, JPEG and HEIC through `/usr/bin/sips` into
  `.qoob3d/run/` (macOS only), turned by its EXIF orientation, scaled to the picture; a
  contact sheet takes neither an underlay nor a transparent background. **Do not give
  `--plain`/`--underlay` a clap conflict with `--views`**: MCP always passes `--views` with
  the one view.
- `src/live.rs`: script project shown live (W1, docs/requirements/project-app.md): `Poller`
  thread (retries a failed first connection every interval), view model `Live` (parts keep
  their `color` with its opacity and are tinted in `scene`, WA-LV-07; `render-project` does
  the same; the renderer draws what is not opaque translucent, AG-RD-02).
- `src/app.rs`: `QoobApp` (eframe::App): open project (`--project`, folder dialog, Cmd/Ctrl+O),
  live meshes into the viewport, error dialog, status line, the demo body for tests and the
  smoke test.
- `src/panels.rs`: toolbar (open, settings), browser (project parts with state and eye), empty
  state (WA-OP-04). Returns `UiAction`s, `app.rs` executes them.
- `src/viewport.rs`: viewport widget, camera animation, overlays, navigation bar.
- `src/viewcube.rs`: ViewCube (pure geometry + drawing), with unit tests.
- `src/navigation.rs`: mouse/trackpad → `Camera`, orbit pivot via raycast (ADR-0008).
- `src/theme.rs`: colors and egui style.
- `src/i18n.rs` + `locales/`: translations (Fluent). `src/settings.rs`: saved settings.
- `src/smoke.rs`: smoke test script and watchdog. Discards real input (otherwise the
  test flickers when someone moves the mouse over the window that pops up).
- `src/headless_render.rs`: renderer without a window → PNG (used by `render-project`):
  `Shot` (a named view, orthographic and fitted, or a `PhotoCamera` with a `Lens`: field of
  view or 35 mm equivalent focal length on the image diagonal), `Section` (the side the
  camera stands on is cut away; named views are fitted to what is left). Its unit tests hold
  the pinhole of `qoob3d_core::photo::solve` against `Camera::looking` (ADR-0058): change
  one convention and `camera_solve` no longer answers the camera of `render`. For pictures
  over photos (AG-MC-22..24): `Look::plain`/`edges` (no backdrop, edges only), `Underlay`
  (`laid_over` composites in linear light; `straightened` turns the renderer's
  premultiplied colours into the straight alpha of a PNG), and `Canvas`, the larger pinhole
  picture a camera with `Optics` (principal point, `k1`) is drawn on before `bent` resamples
  it into the distorted picture. `Look::crop` (AG-MC-30) draws a part of a photo camera's
  picture: the lens stays that of the whole picture, `principal_point` moves by the crop's
  corner, and the canvas keeps the principal point on a pixel corner so the part equals the
  same pixels of the whole (`project_render::run` checks the crop and `MAX_SIDE`).
- `tests/ui.rs`: UI tests of the real app (demo body, empty state), screenshots on request.
- `tests/project.rs` (+ `tests/common/`): live project view against a fake service.
- Integration tests of `qoob3d-project` live here, because they run the real `qoob3d` binary
  (`CARGO_BIN_EXE_qoob3d` exists only in the binary's package).
- `tests/service.rs`: service, workers, cache and CLI against the real binary.
- Shared test support in `tests/common/` (included with `#[path]`; every item in a file is used
  by every test that includes it, which keeps dead-code warnings away): `agent.rs` (project,
  processes, HTTP, envelope, `Service`, CLI), `inspect.rs`, `artifacts.rs` (PNG, Git),
  `builds.rs`, `mcp.rs` (MCP stdio client); `mod.rs` is the fake service of `tests/project.rs`.
- `tests/agent.rs`, `tests/mcp.rs`: the agent workflow against the real binary:
  checks, tasks, run, measure, save, init, render-project; the MCP server and the acceptance;
  the photo tools with the photo fixtures of `qoob3d-core` (AG-MC-20/21: `camera_solve` from
  pixels a hand-written pinhole predicts, then `render` with the answer).
  `tests/mcp_guide.rs`: guide, served reference, contact sheet, `task_get` (R5).
- `tests/perf.rs`: recycling, cache eviction, tessellation settings, bench (P1, AG-PF-03..06).
- `tests/acceptance.rs`: opt-in real projects (`QOOB3D_ACCEPTANCE_PROJECTS`, paths separated
  by `:`): cold build, checks, kit export loaded by Bambu Studio if installed (agent.md §7).

## Relevant ADRs

ADR-0008, ADR-0013, ADR-0019, ADR-0020, ADR-0021, ADR-0034, ADR-0053, ADR-0054, ADR-0055, ADR-0058
