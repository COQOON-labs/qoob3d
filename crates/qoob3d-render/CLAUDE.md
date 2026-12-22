# qoob3d-render

wgpu viewport: camera, pipelines, offscreen targets, headless helpers.

## Rules

- Import wgpu **only** via `crate::wgpu` (= `eframe::egui_wgpu::wgpu`), never as a separate
  dependency (ADR-0019).
- No dependency on `qoob3d-kernel` (ADR-0036). Geometry arrives as `ShapeMesh`
  (faces + edges).
- **Color space (ADR-0019):** render in `COLOR_FORMAT` (sRGB), egui gets the
  `DISPLAY_FORMAT` view (Unorm) of the same texture. Shaders compute linearly. Colors are in
  `renderer.rs::palette` and `docs/design/theme.md`.
- **Reverse-Z:** depth is cleared to 0, comparison `Greater`/`GreaterEqual`. For ortho
  there is a separate linear reverse-Z matrix (`Camera::projection`).
- Lines are instances that are expanded into pixel-wide quads in the vertex shader
  (`vs_line`). Edges are offset towards the camera (fraction of the camera distance) so that
  they win the depth test against their face.
- Grid, print bed (polygon), exclusion zones, single-nozzle zones and X/Y axes are drawn by the
  analytic full-screen shader `fs_grid` (ADR-0021). The polygons are in the uniform `bed`
  (`MAX_BED_POINTS` = 192, same value in `xtask printers`). The grid is the world XY plane.
- A part's own colour arrives as `ShapeMesh::tints` (sRGB and opacity per run of vertices)
  and becomes a linear vertex colour whose alpha is the opacity (at least 1/255); alpha 0
  means the theme's body colour, opaque (AG-PJ-07).
- **Translucent bodies** (AG-RD-02, ADR-0019): `set_scene` puts the triangles with an
  alpha between 0 and 1 behind the opaque ones in the index buffer (`GpuMesh::solid_count`).
  `render` draws them last, after edges, bed and grid: `fs_glass_depth` writes only their
  depth, then `fs_glass` blends the fragments that have that depth (`GreaterEqual`, no depth
  write). One layer of glass, whatever the order. In an edges-only picture all triangles go
  through the body pipeline; under a section the inside of cut glass is the cut colour.
  **Do not draw them before the grid**: their depth would hide the bed behind the glass.
- **Sections** (`SceneOptions::section`, AG-MC-18): a plane `[nx, ny, nz, d]`, fragments
  with `n·p > d` are dropped. Bodies then use `fs_mesh_cut` (its own pipeline, so the normal
  picture stays untouched): back faces are painted flat in `palette::CUT`, which fills the
  cut of a closed body, lifted 0.0002 of the camera distance towards the viewer so the bed
  does not shine through skin that lies on it. **Do not move the cut face into the plane**
  (depth of the ray's crossing): the outer skin behind a cavity then covers the cavity.
  Edges (lines with a depth offset) are cut too; axes and the build volume are not.
- **Pictures to lay over a photo** (AG-MC-22, AG-MC-24; all off by default, the viewport
  never sets them): `SceneOptions::backdrop = false` draws no background, grid, bed or axes
  and clears to transparent; the target then holds **premultiplied** linear colours (the
  caller straightens them for a PNG). `edges_only: Some(rgb)` makes `fs_mesh`/`fs_mesh_cut`
  return alpha 0 (the body pipelines blend by alpha, so what is behind stays, while depth is
  still written and hides edges behind the body) and `fs_line` draw every edge in that one
  colour (uniform `overlay`). `lens_shift` moves the picture in NDC (the principal point of
  a photo). With alpha 1 the blending changes nothing: the normal picture is as before.
- Check visual changes: `cargo xtask screenshot`, then look at the PNGs.

## Files

- `src/camera.rs`: `Camera` (orbit/orbit around pivot, pan, zoom to the cursor, fit,
  `fit_tight` for orthographic images (projected box, AG-MC-12), perspective/ortho, `ray`,
  `project`, `interpolate`), `ViewPreset`; `Camera::looking(eye, target, roll, fov_y)` is the
  pinhole camera of a photo (AG-MC-17), `focused_at` moves its target along the viewing
  direction (near plane, grid and edge offsets follow the distance). With unit tests.
- `src/renderer.rs`: `ViewportRenderer` (`set_scene`, `render`), `SceneOptions`, pipelines
  (background, bodies, lines, grid), targets.
- `src/headless.rs`: headless device and texture readback (tests, CLI).
- `src/shaders/scene.wgsl`: all shaders. **`target` is reserved in WGSL.**
- `tests/offscreen.rs`: renders a cube headless and checks pixels (fails with
  `QOOB3D_REQUIRE_GPU` instead of skipping); a section through a hollow cube (cut filled,
  cavity open), a photo camera (the cube where a pinhole puts it), a picture without
  backdrop, edges only, a lens shift and a translucent pane (through it, order of the
  bodies, two panes, without backdrop, as edges, cut).

## Pitfalls (wgpu 30 / glam 0.34 / WGSL)

- `depth_write_enabled`/`depth_compare` are `Option`, `PipelineLayoutDescriptor::immediate_size`,
  bind group layouts are `&[Option<&_>]`, `multiview_mask`, `get_mapped_range()` returns a `Result`.
- Camera matrices: `glam::camera::rh::{view::look_at_mat4, proj::directx::perspective_infinite_reverse}`.
- Declare dynamically indexed arrays in WGSL as `var`.
- Shader errors only show up at runtime. `tests/offscreen.rs` creates all pipelines
  and thereby catches them.

## Relevant ADRs

ADR-0006, ADR-0008, ADR-0019, ADR-0021, ADR-0036
