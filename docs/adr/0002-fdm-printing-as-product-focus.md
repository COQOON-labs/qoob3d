---
id: ADR-0002
title: QOOB3D is primarily a design tool for FDM printing; in trade-offs the path design → slicer → print wins
status: accepted
date: 2026-11-23
crates: [qoob3d-core, qoob3d-kernel, qoob3d-project, qoob3d-app]
tags: [product, fdm]
supersedes: []
superseded_by: null
---

## Context

Parametric CAD can serve many purposes: mechanical engineering, assemblies, drawing
derivation, CAM. The user mainly designs parts for FDM printers such as Bambu Lab. Without a
clear focus, features compete for priority. How models are made (scripts written by an AI
agent, the human accepting the result) is a separate decision, ADR-0053; this one says what
the models are for.

## Decision

In trade-offs, whatever improves the path **design → slicer → print** wins. Specifically:

- The XY plane is the print bed, +Z the build direction, the unit is mm (ADR-0006).
- Exported meshes must be **watertight and manifold**. Every project build checks its mesh
  and reports `watertight`; a part that is not watertight gets a warning that a slicer may
  reject it. The reference project gate (ADR-0013) checks it in CI.
- **3MF** is a first-class export target next to STL and STEP, because Bambu Studio works
  with it natively (ADR-0034). When Bambu Studio is installed, the gate loads every exported
  3MF with it as an independent verifier.
- Tessellation is fine enough for printing: a project part is meshed once per cache key at
  `[mesh] deflection_mm` (default 0.01 mm, well below a nozzle width, and 20° angle), and that
  one mesh serves the live view and the STL/3MF export, so the slicer gets what the user saw.
- The viewport shows the print bed and build volume of a chosen printer profile, from a
  database generated from OrcaSlicer (ADR-0021).
- The script API carries FDM-specific helpers and print analysis: pins and holes with
  clearance, countersinks and counterbores, fillets and chamfers (elephant's foot), the area
  on the bed and the overhang area.
- **How a part prints is measured, not sliced.** The print report gives every triangle of a
  part in its print pose one finish from its normal alone: on the bed, a level top, a wall,
  a shallow slope with terraces (layers that stand back by more than a line width,
  `layer / tan(slope)`), or an overhang that needs support. It is exact, takes milliseconds
  and needs no printer profile, so an agent can compare poses and splits in a loop. What it
  cannot know is which face matters: a part therefore **declares the faces that are seen**
  (`visible`, `hidden`), in model coordinates, next to its pose and colour, and the report
  gives the finish of those faces on their own. A check turns that into the review gate
  ("no terraces and no support marks on what is seen"). The same measure serves scripts
  (`print_report`), the MCP tool and the colours of `render`, from one module in the core.
- **The pose is proposed, not chosen.** `pose_candidates` measures a few poses (the current
  one, every large flat face, the six sides of the box) with that report and ranks them by
  hard rules (a flat contact, fits the bed and its height, no support on seen faces) and
  then by one cost in mm²: seen overhang, half the seen terraces, 0.3 of hidden overhang
  (support still costs material and time) and 10 mm² per place that starts in the air. The
  weights are a judgement, written down so a result can be explained; ties go to the larger
  bed contact. The agent picks and writes the part option `pose`; a contact sheet shows the
  candidates.
- **Clearance is measured, not assumed.** How much play a pin needs in a hole depends on
  printer, nozzle, filament and slicer settings; a number from a table is wrong by a tenth
  of a millimetre often enough to make a kit too tight or too loose. The tool `fit_sample`
  writes a part into the project, a plate with holes of growing clearance, the clearance
  engraved at each, and loose pins; the human prints it once and says which holes fit. The
  answer becomes the project values `fit.press` and `fit.slip` with status `measured`, and
  joints read them (`hole(d, l, value("fit.slip"))`), so a later change of printer is one
  sample and two values, and every joint follows. Until then they are assumptions (0.1 and
  0.2 mm), which the value report lists. The sample is a script in the project, not a
  fixed file: the human changes its numbers, and it builds and exports like any part.
- **A kit is measured as a whole.** A model that prints in pieces of one colour each is a
  kit: the part option `kit` names the kits a part belongs to, so one project holds several
  (two variants of a split, spares), and `export {from_kit}` writes one. `kit_report` reads
  what the other tools measure (print report on the seen faces, rank of the declared pose,
  bodies, the plates of the slicer project with the same planning code as `export
  {project}`, overlaps if asked) and answers totals to compare variants by and problems
  grouped by kind in the order they cost: a filament change first, then a plate with more
  filaments than the AMS holds, overlaps, support on seen faces, a piece off the bed, a pose
  that is not the best, seen terraces; in each kind the worst first. A multi-colour object
  is one piece: its host and guests are measured together without the faces where they lie
  against each other, because a guest prints inside its host and never on its own (the
  first run measured every guest alone and reported support under thin inlays that rest
  on the host). A face of a member is no free surface where another member's face looks
  the other way within 0.05 mm, where a member listed later looks the same way (the later
  part wins the shared volume, as in the slicer), or where it lies inside another closed
  member; what lies less than half a layer above the bed prints on it (a guest that
  reached 0.03 mm below its host turned the host's whole bottom into overhang). Two parts whose common volume is thinner than 0.05 mm on average only
  touch: rounding leaves such slivers between faces that meet. A piece that declares no
  visible faces counts all its faces as seen there, with a warning: in a kit every face may
  end up outside, and a problem left unreported costs more than one reported too often.
  Joints plug together and hold without glue, glue stays possible; there is no default kind
  of joint (agent.md §6.13).
- Still open and next in priority: wall thickness analysis, threads.

## Consequences

- Drawing derivation, assemblies and CAM have low priority.
- Mesh quality is a test criterion, not just the looks.
- A feature that helps only outside FDM printing needs a reason beyond completeness.

## Rejected alternatives

- **A general Fusion clone as the goal** – too broad, gives no criterion for priorities.
- **Running a slicer for the print report** – it would also know supports, seams and time,
  but needs a full printer and filament profile, takes seconds to minutes per pose, and
  Bambu Studio 2.09 crashed headless on a project that only names presets. A slicer stays
  the independent verifier of exported files and may later give time and material.
- **Searching the pose continuously** (Tweaker's hill climbing over all directions) – it
  finds poses between faces, which an FDM part rarely wants: a face on the bed prints flat
  and gives the contact. A few dozen face poses measure in milliseconds and are easy to
  show and explain.
- **Guessing the visible faces** (e.g. everything that looks outward or up) – wrong for
  inner faces of open bodies and for parts that are glued together; a wrong guess hides
  exactly the faces that matter. Without a declaration the report makes no statement on
  visibility.
- **A clearance per printer in the printer database** – the same printer gives other
  clearances with another filament or nozzle, and the database comes from OrcaSlicer, which
  has no such number. A value of the project, measured on the project's printer, is where
  the joints read it.
- **Contact faces by a boolean union of host and guests** – exact, but a BREP operation
  per object in a worker, seconds for an imported hull, and it would merge the guests into
  the host. Rays from four points of every triangle find the faces that lie against each
  other in the meshes the report already has, in milliseconds.
- **Kits as a list in `qoob3d.toml`** – a second place to keep in step with the parts; a
  part option travels with the part, its mirror image inherits it, and the service already
  reads part options.
- **The kit report without plates** – counting colours alone misses what costs time: two
  colours in one object mean a filament change on every shared layer. The plates come from
  the code that writes the slicer project, so the report and the file agree.
- **A fit sample as a fixed file shipped with the app** – it could not be changed (pin
  size, clearance steps), and it would not be a part of the project that builds, exports
  and shows in the app like the others.

## References

- `crates/qoob3d-core/src/project/mod.rs` (`Mesh`), `crates/qoob3d-project/src/worker.rs`
  (`watertight`), `xtask/src/models.rs` (reference gate, Bambu Studio),
  `crates/qoob3d-core/src/mesh.rs` (`MeshReport`), `crates/qoob3d-core/src/export.rs`
- `crates/qoob3d-core/src/mesh/printing.rs`, `crates/qoob3d-core/src/project/faces.rs`,
  `crates/qoob3d-project/src/printing.rs` (print report, visible faces),
  `crates/qoob3d-core/src/project/poses.rs`, `crates/qoob3d-project/src/printing/poses.rs`
  (pose candidates), `crates/qoob3d-project/src/mcp/fit.rs` (fit sample)
- `docs/script-api.md` (sections Print analysis, FDM helpers)
- Related: ADR-0006, ADR-0013, ADR-0021, ADR-0034, ADR-0053
