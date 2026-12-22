---
id: ADR-0058
title: The camera of a photo is read from its EXIF data and solved from point pairs with our own code; model and photo are compared in pictures and in numbers
status: accepted
date: 2026-12-10
crates: [qoob3d-core, qoob3d-project, qoob3d-app]
tags: [photo, mcp, render, dependencies, file-formats]
supersedes: []
superseded_by: null
---

## Context

An agent that models after photos of an original compares its model with them. `render`
takes the camera of a photo (ADR-0054, AG-MC-17), but the agent had to guess where that
camera stood and which lens it had, and a guess that is off by a few degrees makes every
comparison worthless. Both are computable: the lens is in the photo file, and the position
follows from a handful of points whose place is known in the photo and in the model (camera
resection). Constraints: `qoob3d-core` stays small and pure (ADR-0036), the service and the
MCP server have no GPU and no native libraries beside OCCT, new dependencies need the human
(ADR-0037), and photos are foreign bytes from phones (JPEG and, from iPhones, HEIC).

## Decision

1. **Reading a photo** (`qoob3d_core::photo`, AG-PH-01) is our own code and reads only the
   metadata: JPEG segments, PNG chunks, the HEIF box tree and the EXIF block (a TIFF
   structure, both byte orders). No pixel is decoded. The reader follows the rule for
   foreign bytes: fixed limits, every offset checked, errors instead of panics.
2. **The size is the displayed one.** EXIF orientation 5 to 8 (JPEG, PNG) and the HEIF
   property `irot` swap width and height, because the pixel coordinates an agent reads off a
   picture are those of the picture as shown. In HEIF only `irot` counts: viewers apply it and
   ignore the EXIF orientation, which converters leave behind.
3. **One lens number: the 35 mm equivalent focal length on the picture diagonal**, as
   `render` already takes it. It comes from `FocalLengthIn35mmFilm`, else from the focal
   length and the sensor diagonal (focal plane resolution). The field of view follows from
   it and the aspect ratio.
4. **The camera model is the pinhole of `render`**: eye, target, roll, vertical field of
   view; the principal point is the middle of the picture; no lens distortion. `camera_solve`
   answers exactly the argument `camera` of `render`. A test in `qoob3d-app` (which knows
   both crates) holds the solver's projection against `qoob3d_render::Camera::looking`.
5. **The solver** (`qoob3d_core::photo::solve`, AG-PH-02) minimises the squared pixel errors
   with Levenberg–Marquardt and a numeric Jacobian over six unknowns (seven with the focal
   length), started from 40 viewing directions x 4 rolls (x 3 focal lengths), the best eight
   refined. It needs no starting guess, uses every point given (reading errors average
   out) and reports what the points leave open: the error per point, flat point sets, a
   second camera that fits nearly as well.
6. **Photos are reference files of the project** like imports: the human puts them into the
   project folders, `file_list` shows them, `photo_info` reads them through the same path
   confinement as the file tools. `camera_solve` is pure arithmetic and needs no project.
7. **A camera from elsewhere is taken as it comes** (AG-MC-24, AG-PH-03): `render` and
   `camera_edges` also take the pose as rotation and translation in the convention of
   OpenCV and COLMAP, the focal length in pixels, the principal point and the first radial
   distortion coefficient `k1`. The solver stays a plain pinhole (see the rejected
   alternative below); what it cannot find, photogrammetry software can, and its numbers go
   in unconverted. The renderer stays a pinhole too: an off-centre principal point is a
   shift of the projection (`SceneOptions::lens_shift`), and a distorted picture is a larger
   pinhole picture resampled on the CPU (`headless_render::Canvas`). One coefficient, not
   five: `k1` carries nearly all of a phone lens's distortion, and every further one is
   another number an agent can get wrong.
8. **The comparison is made here, as options of `render`** (AG-MC-22, AG-MC-23): a picture
   without the scene's backdrop on a transparent background, the visible edges alone in one
   colour, and the photo under the model (`underlay`). The photo is decoded where the
   picture is made, in the `render-project` process on the user's machine: PNG with the
   `png` crate the app already has, JPEG and HEIC by asking the system (`/usr/bin/sips`
   converts to PNG in `.qoob3d/run/`, which is removed afterwards). `sips` keeps the stored
   pixels and writes the orientation into the PNG, so we turn the picture ourselves and one
   code path serves all three formats. Compositing is in linear light on premultiplied
   colours; the PNG is written with straight alpha. Body pipelines blend by alpha so that an
   edges-only picture can keep what is behind a body while the body still hides edges.
9. **The fine adjustment adds lines, a start and `k1`** (AG-PH-05, AG-MC-32). Points read at
   corners leave a solved camera some pixels off; a line is easier to hit than a corner, and
   any pixel along it counts. A pixel on a line gives one equation, its distance to the line
   as the camera draws it, so long edges give dozens of equations for the reading of one
   corner. A camera found before can be the start of a local adjustment, and with that many
   equations `k1` can be found as well (an option). The principal point stays fixed: it is
   kept from the start camera, which may come from photogrammetry (decision 7).
   A misread pixel must not pull the camera: after the least-squares adjustment the errors
   are weighted by Huber's rule with a wide limit (three times their spread from the median,
   at least 2 px, the limit of the warning that names them) and the camera is adjusted
   again until the weights settle. Normal reading errors keep their full weight, points and
   pixels on lines are read with different care. The `rms_px` answered counts every error
   fully. `k1` comes with its uncertainty: one sigma from the normal matrix with the error
   left (never below half a pixel), how far the pixels reach towards the corners, and the
   error of the same adjustment with `k1` held at 0. The sigma alone is not enough: in the
   second run with a real photo (a camera that removes its distortion itself) `k1` came out
   at +0.34, +0.18 and −0.13 for three variants of the same pixels, each more than two
   sigma from 0. Differences between model and photo move many pixels of a line together,
   which the sigma counts as independent readings, and `k1` takes them up. A real
   distortion lowers the error clearly, one taken from model errors hardly (in the tests
   31 % against 7 %). With a given lens `k1` can also make up for a focal length given
   wrong (third run: +0.34 lowered the error by 18 % with 54 mm given, as much as the
   focal length found, 56.85 mm, did without `k1`), so the pinhole is compared with the
   focal length found as well. A warning tells the agent when `k1` is not told apart from
   0, when the focal length found does about as well, when it lowers the error by less
   than the pinhole's error exceeds it by 15 %, or when the pixels stay near the middle.
10. **Numbers beside the picture** (AG-PH-04, AG-MC-25): `camera_edges` answers the visible
   outlines and creases of the model as lines in pixels, found on the meshes with rays
   through the bounding volume hierarchy that the wall measurement uses
   (`qoob3d_core::mesh::hierarchy`). It runs in the MCP process: it needs meshes and
   arithmetic, no GPU. The edges *in the photo* stay the agent's or the human's reading.
   Every part hides edges as the original does in the photo; `parts` only chooses whose
   lines are listed (the first run got lines behind a bulwark it had not named).

## Consequences

- No new dependency; the photo code is about 1100 lines in `qoob3d-core`, testable without
  GPU and kernel, and is not part of the kernel fingerprint (no script calls it).
- The reader is checked against files of independent writers (Pillow for JPEG and PNG,
  macOS `sips` for HEIC; `crates/qoob3d-core/tests/fixtures/photo/`), and an opt-in test
  compares real photos with `sips` (`QOOB3D_PHOTOS`).
- Wide-angle phone photos are distorted towards the corners, and a cropped photo has its
  principal point off the middle: both show as residual errors that no camera removes.
  The answer says how large they are (`rms_px`, `error_px` per point); points near the
  middle of an uncropped photo fit best.
- The agent still has to see the photo to read pixel coordinates. Chat clients show the
  agent attached pictures; an underlay render shows it the photo with the model over it.
- **An underlay of a JPEG or HEIC needs macOS** (`sips`); on Linux only PNG photos work until
  a decoder is chosen. Reading EXIF (`photo_info`) is not affected.
- The outline of a round body in `camera_edges` follows the facets of the mesh (within the
  project's `[mesh]` deflection), and an edge is cut where it disappears to within a pixel:
  good for distances of a few pixels, not for sub-pixel fits.
- The lines in a picture with `style: "edges"` are the kernel's B-rep edges, those of
  `camera_edges` come from the mesh (outlines of round bodies included): the two agree on
  sharp edges and differ on round ones.
- Changing the pinhole convention of `render` means changing the solver with it; the
  convention test fails otherwise.

## Rejected alternatives

- **An EXIF crate (`nom-exif`, `kamadak-exif`) and `image` for sizes** – several crates and
  their dependency trees for the dozen tags and three containers we need; the foreign-bytes
  limits would be theirs, not ours. Worth revisiting if more formats (RAW, TIFF) are wanted.
- **OpenCV (`solvePnP`, `calibrateCamera`)** – a large native library in a build that
  already carries OCCT; its closed-form solvers (P3P, EPnP) need exactly what the
  multi-start adjustment gives without them, at a few milliseconds for our point counts.
- **A closed-form start (DLT) followed by refinement** – DLT fails for points in one plane,
  the common case of a deck or a facade, and needs six points even when the lens is known.
- **Learned estimators (single-image depth, feature matching, structure from motion)** –
  models of hundreds of megabytes and a GPU runtime in a tool that must run headless beside
  a slicer; they give relative shape, not the millimetres a print needs. The human's or the
  agent's eye picks the handful of points more reliably than a matcher does between a photo
  and a grey render.
- **Lens distortion and principal point as unknowns by default** – three to five more
  unknowns need many well-spread points; with the six to ten an agent reads they fit the
  reading errors. `k1` alone is an option since pixels on lines give enough equations
  (decision 9); the principal point is still never solved.
- **Matching edges found in the photo automatically** (an edge detector on the photo and a
  distance transform) – needs the photo's pixels in the MCP process, which has no decoder
  (decision 8), and picks up texture, reflections and the background as edges. The agent
  reads the pixels along a line it can name.
- **JPEG and HEIF decoder crates for the underlay** – HEVC is patent-encumbered and its
  decoders are large native libraries; a JPEG crate alone would leave iPhone photos out.
  The operating system already decodes both. A decoder crate is the way to Linux and a
  decision about dependencies for the human.
- **Compositing in the agent's client** (the reason for the transparent background) stays
  possible, but the client of a chat app cannot read a photo from the user's disk, and the
  user does not want to upload it.
- **Edges from a rendered picture** (an ID buffer and an edge detector) – needs the GPU
  process for a question that is arithmetic, gives pixels instead of lines, and loses which
  part and which depth a line has.
- **The full Brown–Conrady model (k1 to k3, p1, p2)** – see decision 7.
- **Leaving far-off observations out** (a hard cut at the warning's limit) – a cut moves
  the solution in jumps when an error crosses the limit, and leaves out what the agent may
  have read right on a model that is still wrong there. Huber's weights are continuous;
  the warning names what to read again.
- **The sensitivity of `k1` to a focal length moved by 2 %** – where the pixels fix the
  focal length well, holding it 2 % off forces a large change of `k1` too and would warn
  about a good `k1`; the change depends on how well the focal length is fixed, not on
  whether `k1` belongs to the lens. The gain against the pinhole asks that directly.
- **The correlation of `k1` with the other unknowns as the measure** – in tests it was
  about 0.92 for a picture the pixels fill and for one they do not: it depends on the
  shape of the pixels' spread, not its size. The sigma of `k1` tells the two apart.

## References

- Code: `crates/qoob3d-core/src/photo.rs`, `src/photo/{exif,heif,solve,optics,outline}.rs`,
  `crates/qoob3d-project/src/mcp/{photo,camera,edges}.rs`,
  `crates/qoob3d-app/src/headless_render.rs`, `src/project_render/underlay.rs`
- Requirements: `docs/requirements/agent.md` §6.9 (AG-PH-01, AG-PH-02, AG-MC-20, AG-MC-21)
  and §6.10 (AG-MC-22 to AG-MC-25, AG-PH-03, AG-PH-04, AG-PH-05, AG-MC-32)
- Related: ADR-0054 (MCP tools, `render` with a photo's camera), ADR-0036, ADR-0034
