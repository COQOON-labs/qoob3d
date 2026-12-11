# qoob3d-core

Shared pure data types: meshes, exports, imports, photos, printers, script projects and their tasks. Used by
all other crates.

## Rules

- **No dependency on OCCT, wgpu, egui or eframe, not even transitively** (ADR-0036,
  checked by `cargo xtask check`). New dependencies only if they are small and pure
  (e.g. `serde`, `quick-xml`, `miniz_oxide`).
- Units: mm, Z up (ADR-0006). `TriMesh` uses `f32`.
- Everything here is testable without GPU and kernel, so thorough unit and
  property tests belong here.
- Readers of foreign bytes (`qmesh::read`, `export::zip_entries`/`unzip_stored`,
  `import::read_stl`/`read_3mf`, `font::lettering`, `photo::read`) never panic and never allocate more than
  the input justifies.

## Files

- `src/mesh.rs`: `ShapeMesh` (faces + edges + `tints`, the colours with their opacity of
  vertex runs, set by viewers from a part's `color`, never stored in the mesh file; `opaque`
  for pictures that mark faces), `TriMesh` (with `face_ids`), `Polylines`,
  `Aabb`, `MeshReport` (watertight/manifold, volume; ADR-0013), `raycast` (ADR-0008).
  `welded` = grid weld (1e-4 mm) + `close_slivers` (vertices of open edges within 0.002 mm);
  `export_report` analyses that exported form (what slicers see, AG-SV-09).
- `src/mesh/thickness.rs`: `TriMesh::thin_walls(min_mm)` → `ThinWalls` (AG-SC-39, ADR-0034):
  rays from four points of every triangle along the inward normal to where they leave the
  body; `thin_walls_with(min_mm, Measure {edge_mm})` leaves out the strip beside sharp edges
  (`wall · cos α < edge · sin α`, α between the entry and the exit triangle) and
  `ThinWalls::places` are the connected thin places, thinnest first (AG-SC-40);
  `ShapeMesh::with_marked` gives triangles a colour of their own (the render's thin walls).
  `src/mesh/bodies.rs`: `TriMesh::bodies()` → `Body` (AG-MC-29): the separate bodies of the
  welded mesh with volume (negative: a void), box, centre of volume and `closed`; triangles
  are joined across edges, and where more than two meet `around` pairs them by the material
  they enclose (spokes around the edge), so bodies that touch stay apart.
  `src/mesh/printing.rs`: `TriMesh::print_surfaces(Printing, visible mask)` → `PrintSurfaces`
  (AG-PR-01, ADR-0002): the finish of every triangle of a mesh in its print pose from its
  geometric normal (`Bed`, `Top`, `Wall`, `Stepped` = steps of `layer / tan(slope)` wider
  than `step_mm`, `Overhang`), areas for all and for the visible triangles, height, layers,
  bed contact and `starts` (lowest points above the bed where the surface looks down);
  `summary` is the JSON every caller answers (script `print_report`, MCP, render).
  `src/mesh/hierarchy.rs`: the median-split bounding volume hierarchy both ray users share
  (`exit` for walls, `blocked` for visible edges). The kernel runs the wall measure
  (`thin_walls` of the script API) and the print surfaces (`print_report`, with
  `project/pose.rs` and `project/faces.rs`), so **these files are in the kernel fingerprint**
  (`crates/qoob3d-project/build.rs`, `CORE`).
- `src/export.rs`: STL, 3MF, ZIP writer and the one ZIP reader (`zip_entries`: end record,
  central directory, local headers; `unzip_stored` on top) with CRC-32 (ADR-0034).
  `export/bambu.rs`: a kit as a Bambu Studio project (AG-SV-10): plates (`plate_origin`),
  objects made of parts with a filament each (a colour that is not opaque: eight digits and
  the `translucent` preset, AG-SV-13), project settings that only name presets
  (`PRESETS`: a printer is listed only if the installed slicer has its three presets and
  marks them compatible; `tests/service.rs` of the app checks that against Bambu Studio).
- `src/import.rs` + `src/import/`: mesh import (AG-SC-23, ADR-0034): `ImportedMesh` (welded
  `f64` mesh in mm, `signed_volume`), `ImportError`, `MAX_TRIANGLES`; `stl.rs` binary and
  ASCII, `three_mf.rs` 3MF core + production extension (`quick-xml`, deflate via
  `miniz_oxide`): declared entry sizes at most 512 MiB together, each inflated at most to its
  declared size; triangles and component instances counted per object (iteratively, no
  recursion) before anything is expanded; mirror transforms flip the winding.
- `src/font.rs` + `src/font/`: lettering (AG-SC-38): `lettering(font bytes, text, Setting)` →
  `Lettering` (regions in mm: outline counter-clockwise, holes clockwise, `overlapping`).
  `skrifa` reads the glyphs (advance widths, `kern` pairs via `skrifa::raw`, no shaping); the size is the
  cap height (top of "H", else OS/2 capital height, else ascender); curves are flattened
  within `FLATNESS` × cap height. `regions.rs`: holes by nesting depth inside a glyph (not by
  winding), a sweep finds contours that cross (a contour crossing itself is an error, crossing
  or covered ink sets `overlapping`). Limits: `MAX_FONT_BYTES`, `MAX_CHARS`,
  `MAX_GLYPH_POINTS`, `MAX_POINTS`.
- `src/photo.rs` + `src/photo/`: the camera of a photo (AG-PH-01/02, ADR-0058). `read` →
  `PhotoInfo` from the metadata only, no pixel decoded: `photo.rs` JPEG segments and PNG
  chunks, `heif.rs` the box tree (`Exif` item via `iinf`/`iloc`, the largest `ispe`, `irot`),
  `exif.rs` the TIFF structure in both byte orders. The size is the displayed one
  (orientation 5 to 8, in HEIF only `irot`); the 35 mm equivalent comes from the tag or the
  sensor size. Limits: `MAX_EXIF_BYTES`, `MAX_META_BYTES`, `MAX_PIECES`. `solve.rs`:
  `solve(matches, size, lens)` → the `Pinhole` of `render` (eye, target, roll, field of view)
  by multi-start Levenberg–Marquardt, with `rms_px`, `flat` and an `alternative`;
  `solve_with` (AG-PH-05) adds `Edge`s (model polylines with pixels along them, one equation
  per pixel: its signed distance to the drawn line), `Refine::start` (adjust a camera found
  before, no search) and `Refine::k1` (the distortion as an eighth unknown, answered with
  `K1Fit {sigma, reach, pinhole_rms_px, free_focal}`, the last two from the same adjustment
  with `k1` 0, `free_focal` with the focal length found when the lens was given); `Problem::robust` weights the errors by Huber's rule after the
  adjustment (limit 3 × spread from the median, at least 2 px) and adjusts again. **Its
  projection is the convention of `qoob3d_render::Camera::looking`**; the two crates do not
  know each other, `headless_render/tests.rs` of the app holds them together. `optics.rs`
  (AG-PH-03): the pose of photogrammetry (`Pinhole::from_extrinsics`, OpenCV convention),
  `Optics {center, k1}` and `PhotoView::project`, tested against the OpenCV formula written
  out. `outline.rs` (AG-PH-04): `visible_edges` → outlines, creases and borders of meshes (`visible_edges_of`:
  lines of the `listed` meshes only, the others still hide)
  as lines in pixels (candidates from the welded mesh, pieces of 2 px tested with rays
  through `mesh::hierarchy`, chained, simplified); its tests predict pixels with a pinhole
  of their own.
- `src/contact.rs`: `contacts(meshes, gap_mm)` (AG-KT-02): the triangles of every mesh that
  are no free surface of the object the meshes make together: at four points a face of
  another mesh looks the other way within `gap_mm`, or the same way and that mesh is listed
  later (it wins the shared volume, as in the slicer), or the point is inside that mesh if
  it is closed. Through `mesh::hierarchy` (`exit`, `blocked`), and outside `mesh/` because
  the kernel does not use it: a change in a fingerprinted file rebuilds every part.
- `src/qmesh.rs`: indexed mesh transfer format service → app (WA-QM-*, ADR-0053); the reader
  checks sizes against the input before allocating.
- `src/fs.rs`: `write_atomic` (temp file + rename), the one copy for tasks and the service.
- `src/project/`: script project folder (AG-PJ-01..04, ADR-0053): `qoob3d.toml` (limits, workers
  with `recycle_mb`, `[cache] keep`, `[mesh]`, `[service] idle_min`; AG-PF-03..05, WS-PRE-05;
  limits are finite and bounded, AG-HD-01), `values/*.toml` with mandatory source/status and
  optional `unit`, imports (never outside the project), build graph, cache key (files enter as
  their `file_digest`, SHA-256; `read_digest` reads in chunks; WS-PRE-01). `pose.rs`
  `PrintPose` (part option `pose`, AG-PJ-06: turns, then on the bed, centred; `apply_all` poses
  the meshes of one object together), `turn_to_fit` (AG-SV-11: the turn about Z that lays an
  object too long for the bed on it, whole degrees on the convex hull of its outline, most
  room wins, clear of the corner zone)
  and `arrange` (kits in rows, AG-SV-09); `apply_shapes` poses faces and edges together,
  `down` is the model direction that faces the bed. `poses.rs` `candidates` (AG-PR-03,
  ADR-0002): the current pose, the flat faces and the six box sides as poses, each measured
  by `print_surfaces`, rejected by hard rules (`Rejected`), costed and ranked; `turn_down`
  is the one turn that brings a direction to the bed. The kernel does not use it, so it is
  not in the kernel fingerprint. `faces.rs` `Faces` (part options `visible` and
  `hidden`, AG-PJ-09): `FaceRule {facing, within_deg, box}` picks triangles by normal and
  middle, in model coordinates; `mask` per triangle, `mirrored` for mirror parts. `plates.rs` `parse_color` (`#RRGGBB`, `#RRGGBBAA` or a name → sRGB and opacity, AG-PJ-07, AG-PJ-10; `color_text` spells it back, eight digits only when translucent) and
  `plates` (footprints on plates in rows, groups never share a plate, an empty corner zone,
  AG-SV-10; an `alone` footprint, a turned object, gets a plate for itself). `layout.rs` spells the names of the project
  (`qoob3d.toml`, the agent folders, `.qoob3d/` with `service.json`, the lock, `summary.json`
  and the cache, `out/`); nobody else writes these literals.
- `src/tasks/`: task inbox (AG-TK-01..07, ADR-0054): `tasks/NNNN-slug.md` with TOML header, body
  and `## Log`; `create` (holds an OS lock on `tasks/` while it picks the number), `update`,
  `bind` and `apply` (`Change`: lists, state and note in one byte-preserving, atomic write;
  binding comes first, so the gate sees the new lists), role transitions, review gate
  (`gate_problems`: a task or requirement needs a part and a check bound, an idea a note).
  Log texts are fixed in the module comment. `text.rs` holds the file layout.
- `src/printer/mod.rs`: `PrinterProfile`, `BedGeometry` (ADR-0021).
- `src/printer/data.rs`: **generated** by `cargo xtask printers` from OrcaSlicer profiles –
  never edit by hand, regenerate instead.
- `tests/project.rs`, `tests/tasks.rs`, `tests/tasks_bind.rs`: project folder and task inbox.
- `tests/photo.rs`: the photo reader against the files in `tests/fixtures/photo/` (written
  by Pillow and macOS `sips`, never by us; tags in the README there). Opt-in:
  `QOOB3D_PHOTOS=<paths separated by :>` compares real photos with `sips`.
- `tests/import.rs`: the import readers against hand-written files and the Bambu Studio
  fixture in `tests/fixtures/` (sizes and volumes in its README).

## Relevant ADRs

ADR-0006, ADR-0008, ADR-0013, ADR-0021, ADR-0034, ADR-0036, ADR-0053, ADR-0054, ADR-0058
