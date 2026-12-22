# Script API reference

As of: 2026-11-26

A QOOB3D model is a Rhai script (an embedded, sandboxed script language similar to Rust and JavaScript). The script is glue: every geometric
operation below is one call into OpenCascade. Every ```` ```rhai ```` example in this file
runs as written in a new project; the files that examples read are in `lib/examples/`,
where `qoob3d init` puts them.

## Conventions

- **Units:** lengths in mm, angles in degrees, volumes in mm³, areas in mm². +Z is up.
- **Numbers:** ints and floats are accepted wherever a number is expected (`box(10, 20, 30)`
  and `box(10.0, 20.0, 30.0)` are the same). Invalid dimensions (≤ 0, NaN, infinite) are
  `Runtime` errors at the call.
- **Points and vectors** are arrays `[x, y, z]`; 2D points are `[x, y]`.
- **Shapes are values:** every operation returns a new shape, inputs never change.
- **Types:** `Shape` (solid or compound of solids), `Profile` (2D region: an outline, or a
  combination of outlines with holes),
  `Selection` (edges or faces of one shape).

Everything Rhai offers works as usual: `let`, `const`, `if`, `for x in [..]`,
`for i in range(1, n)`, `fn name(a, b) { … }`, arrays, maps, string concatenation, and the
math functions `PI()`, `sin`, `cos`, `tan`, `sqrt`, `abs`, `floor`, `to_float()` … (trigonometry
of Rhai works in **radians**; our API takes degrees).

```rhai
let d = 10;                       // int
let h = 2.5 * d;                  // float
let rad = 30.0 * PI() / 180.0;    // Rhai's sin/cos/tan take radians
print(sin(rad));
fn plate(w, t) { box(w, w, t) }   // own functions are fine
show(plate(d, h), "plate");
```

## Output

### `show(shape, name)`

Registers `shape` as an output of the script under `name` (string). Outputs keep the call
order; shapes that are not shown are not output. The first argument must be a shape.

```rhai
let b = box(10, 20, 30);
show(b, "block");
show(b.move(0, 0, 40), "block_above");
```

### `print(value)`

Adds one line to the printed output (any value; floats print round-trip exact).

```rhai
print("volume:");
print(box(10, 20, 30).volume());   // 6000.0
```

## Solids

All solids have their axis along Z.

### `box(x, y, z) -> Shape`

Cuboid with edge lengths `x`, `y`, `z` (mm), centred in X and Y, bottom at z = 0.

```rhai
show(box(40, 20, 5), "plate");   // x ∈ [−20, 20], y ∈ [−10, 10], z ∈ [0, 5]
```

### `cylinder(d, h) -> Shape`

Cylinder of diameter `d` and height `h` (mm), axis Z, centred, bottom at z = 0.

```rhai
show(cylinder(10, 20), "rod");   // V = π · 5² · 20
```

### `sphere(d) -> Shape`

Sphere of diameter `d` (mm), centre at the origin.

```rhai
show(sphere(10), "ball");   // z ∈ [−5, 5]
```

### `cone(d1, d2, h) -> Shape`

Cone or frustum: diameter `d1` at z = 0, `d2` at z = `h` (mm). One diameter may be 0 (tip);
equal diameters are an error (use `cylinder`).

```rhai
show(cone(10, 4, 6), "frustum");
show(cone(10, 0, 8), "tip");
```

### `torus(d_ring, d_tube) -> Shape`

Ring around the Z axis: `d_ring` is the diameter of the tube's centre line, `d_tube` the
tube diameter (mm), `d_tube < d_ring`. Centre at the origin, z ∈ [−d_tube/2, d_tube/2].

```rhai
show(torus(20, 4), "ring");   // outer diameter 24, height 4
```

## Booleans

Every boolean is one OpenCascade operation and is checked by the plausibility rule (see
[Errors](#errors-and-limits)).

Booleans run OpenCascade in parallel mode on all cores. For plates with many holes, pockets
or cut-outs of constant depth, combine **profiles** instead and extrude once (see
[Profile algebra](#profile-algebra)): that is far faster than cutting solids.

### `a + b`, `union(shapes) -> Shape`

Union. `union([s1, s2, …])` fuses any number of shapes in **one** operation, much faster
than chained `+`. Disjoint shapes are allowed (the result has several solids). An empty
array is an error.

```rhai
let a = box(20, 20, 10);
let b = cylinder(10, 30).move(0, 0, -10);
show(a + b, "plus");
let parts = [];
for i in 0..5 { parts.push(box(10, 10, 10).move(i * 5, 0, 0)); }
show(union(parts), "bar");
```

### `a - b`, `cut(a, tools) -> Shape`

Difference. `cut(a, [t1, t2, …])` removes all tools in **one** operation; `cut(a, tool)`
takes a single shape. The cut must remove material.

```rhai
let plate = box(40, 40, 5);
let holes = [];
for x in [-10, 10] { for y in [-10, 10] { holes.push(cylinder(4, 20).move(x, y, -5)); } }
show(cut(plate, holes), "plate");
show(box(20, 20, 10) - sphere(8).move(0, 0, 10), "dimple");
```

### `a & b`, `common(a, b) -> Shape`

Intersection (common part). The result must have volume.

```rhai
show(box(20, 20, 10) & cylinder(10, 30).move(0, 0, -10), "common");
show(common(box(20, 20, 10), sphere(16)), "rounded_cube");
```

### Options: `union(shapes, #{ fuzzy })`, `cut(a, tools, #{ fuzzy })`, `common(a, b, #{ fuzzy })`

`fuzzy` (mm, ≥ 0) makes geometry closer than this count as touching: two bodies 1 µm apart
fuse into one. 0 is exact. Without the option the kernel chooses (see below).

```rhai
let a = box(10, 10, 10);
let b = box(10, 10, 10).move(10.0001, 0, 0);
let joined = union([a, b], #{ fuzzy: 0.001 });
print(joined.solids());   // 1
show(joined, "joined");
```

### Freeform bodies

Imported bodies and smooth lofts have freeform faces, and on them OpenCascade is less
reliable than on boxes and cylinders. The booleans handle that themselves:

- A cut or common with a freeform body uses its own tolerance as `fuzzy` (at least 0.00001
  mm): an exact cut through edges of such a body can silently lose part of the result.
- A union is computed exactly; it must keep the extent of every input (a union that drops
  part of an input is an error) and, if it fails, it is computed again with the tolerance.
- A failed or implausible result is computed again serially before it counts.
- A result that BRepCheck calls invalid is repaired at once (see `heal`).

So `s.is_valid()` of a freeform part is normally `true`; if it is not, `defects(s)` names the
faces and edges and where they lie.

### `group(shapes) -> Shape`

Several shapes as one shape without a boolean: each keeps its volume, overlaps count twice.
For parts that consist of separate bodies and for pictures of an assembly.

```rhai
let a = box(10, 10, 10);
let g = group([a, a.move(5, 0, 0)]);
print(g.solids());   // 2
print(g.volume());   // 2000
show(g, "pair");
```

## Transforms and patterns

Transforms return a moved copy and keep the shape exact.

### `s.move(x, y, z) -> Shape`

Translation by `[x, y, z]` mm.

```rhai
show(box(10, 10, 10).move(5, 0, 0), "moved");
```

### `s.rotate(axis, deg) -> Shape`

Rotation by `deg` degrees (right hand rule) about an axis through the origin: `"x"`, `"y"`,
`"z"` or a vector `[x, y, z]`.

```rhai
let a = box(10, 20, 30);
show(a.rotate("z", 90), "turned");      // x ∈ [−10, 10], y ∈ [−5, 5]
show(a.rotate([1, 1, 0], 45), "tilted");
```

### `s.mirror(plane) -> Shape`

Mirror image at an origin plane: `"xy"` (z → −z), `"xz"` (y → −y), `"yz"` (x → −x).

```rhai
show(box(10, 20, 30).move(5, 10, 0).mirror("yz"), "left");
```

### `s.scale(f) -> Shape`

Uniform scale about the origin by `f > 0`.

```rhai
show(box(10, 20, 30).scale(2), "double");   // V × 8
```

### `linear(s, n, [dx, dy, dz]) -> Shape`

`n` copies at offsets `k · [dx, dy, dz]`, k = 0 … n−1, fused into one shape (one union).

```rhai
show(linear(cylinder(3, 2), 5, [8, 0, 0]), "studs");
```

### `polar(s, n, deg_total) -> Shape`

`n` copies rotated about Z, fused into one shape. A full turn (`deg_total` = 360) spreads
them evenly (step 360/n); a smaller arc puts the first copy at 0° and the last at
`deg_total` (step `deg_total`/(n−1)).

```rhai
show(polar(box(2, 2, 2).move(10, 0, 0), 6, 360), "ring");
show(polar(cylinder(2, 3).move(15, 0, 0), 3, 90), "quarter");
```

## Profiles

Profiles are closed outlines in the XY plane (until placed with `on` or `at_z`). They become
solids with `extrude`, `revolve` or `loft`. Outlines can be moved in their plane and combined
into profiles with holes and several regions (see [Profile algebra](#profile-algebra)).

### `rect(w, h) -> Profile`

Rectangle `w` × `h` mm, centred on the origin.

### `circle(d) -> Profile`

Circle of diameter `d` mm around the origin.

### `rounded_rect(w, h, r) -> Profile`

Rectangle `w` × `h` mm, centred on the origin, its four corners rounded with the radius
`r` mm (`r` at most half the shorter side).

### `polygon([[x, y], …]) -> Profile`

Closed polygon through at least 3 points (closed automatically, must not cross itself).

### `slot(l, w) -> Profile`

Stadium (oblong hole) of overall length `l` and width `w` (`l > w`), long axis along X,
centred.

```rhai
show(extrude(rect(10, 20), 5), "rect");
show(extrude(circle(10), 4), "disc");
show(extrude(polygon([[0, 0], [10, 0], [0, 10]]), 3), "triangle");
show(extrude(slot(20, 6), 2), "slot");
show(extrude(rounded_rect(40, 20, 5), 3), "rounded_plate");   // V = (800 − (4 − π) · 25) · 3
```

### `text(string, #{ font, height }) -> Profile`

Lettering: one line of `string` as a profile, every letter an outline and its counters (the
insides of O, A, 8 …) real holes, so `area` is the ink area and `extrude` gives letters to
raise on a part or to cut into it. The baseline is y = 0 and the text runs along +X; move,
rotate and place it like any other profile.

- `font` (required): a TrueType or OpenType file (`.ttf`, `.otf`) in the project folder, path
  relative to it. New projects have `lib/examples/DejaVuSans-Bold.ttf` (free licence beside
  it, Latin with diacritics, Greek, Cyrillic); copy any other font into the project.
- `height` (required): the cap height in mm, the height of the capital H above the baseline.
  Round letters and digits reach a little beyond it, descenders (g, p, a comma below) go
  under the baseline. A font without an H is scaled by its capital height, else its ascender.
- `spacing`: extra distance after every character in mm (default 0, negative tightens).
- `align`: `"left"` (default), `"center"` or `"right"`: the left edge, the centre or the right
  edge of the lettering's bounding box lies at x = 0.

Every character is one glyph of the font, placed by its advance width and kerned with the
pairs of the font's `kern` table (kerning stored only in `GPOS` is not applied); there are no
ligatures and no right-to-left text. Spaces advance and draw nothing. Errors: a character the
font has no glyph for (named in the message, never replaced by a box), an empty string or one
of spaces only, a line break (one call sets one line; move a second profile for a second
line), more than 200 characters, a font file that is missing, outside the project, larger than
16 MiB or not a font. Curves become polygons within 0.002 × `height` of the true outline (at
most 24 segments per curve), so the walls of extruded letters are flat facets. Letters that
touch or overlap, or parts of one letter that do (a cedilla on its C), are united.

```rhai
let f = #{ font: "lib/examples/DejaVuSans-Bold.ttf", height: 8 };
let label = text("MAI 0102", f);
print(label.area());                                         // 216.3 mm² of ink
let plate = box(70, 14, 2).move(28, 4, 0);
show(plate + extrude(label, 0.6).move(0, 0, 2), "raised");   // V = 1960 + 216.3 · 0.6
show(plate - extrude(label, 0.6).move(0, 0, 1.4), "engraved");
let tag = text("M8 x 1.25", #{ font: f.font, height: 4, spacing: 0.2, align: "center" });
show(extrude(rounded_rect(36, 8, 2).move(0, 2) - tag, 1), "stencil");
```

### `profile.move(x, y) -> Profile`

Shifts a profile by `[x, y]` mm in its own plane (before or after `on`: the shift is in the
profile's local axes).

```rhai
show(extrude(circle(4).move(10, 5), 3), "pin");   // centre (10, 5)
```

### `profile.rotate(deg) -> Profile`

Turns a profile by `deg` degrees counter-clockwise about the origin of its plane (in the XY
plane: the same turn as `s.rotate("z", deg)`). Like `move`, it works in the profile's local
axes.

```rhai
show(extrude(rect(10, 20).rotate(90), 2), "lying");               // x ∈ [−10, 10], y ∈ [−5, 5]
show(extrude(circle(4).move(10, 0).rotate(90), 2), "turned_pin");  // centre (0, 10)
```

### `offset(profile, d) -> Profile`

Grows (`d` > 0) or shrinks (`d` < 0) the region of a profile by `d` mm. Growing keeps every
point within `d` of the profile, so corners that point outward become arcs of radius `d`.
Shrinking keeps the points deeper than |`d`| inside, so those corners stay sharp. Holes go
the other way: a grown profile has smaller holes, and a hole that closes disappears. Regions
that meet become one, a region may split, and parts narrower than 2 |`d`| vanish. If nothing
is left, it is a `Geometry` error.

```rhai
let plate = rect(40, 20);
show(extrude(offset(plate, 2), 1), "brim");             // 44 × 24, corner radius 2
show(extrude(plate - offset(plate, -3), 5), "frame");   // wall of 3 mm
let ring = circle(20) - circle(12);
print(offset(ring, 1).area());                          // π (11² − 5²)
```

### `outline(profile) -> Profile`

The profile without its holes: every region filled up to its outer outline.

```rhai
let ring = circle(20) - circle(12);
print(outline(ring).area());   // π · 10²
```

### `profile.area() -> float`

Area of the region of a profile in mm² (holes do not count).

```rhai
print(rect(10, 20).area());                 // 200
print((circle(20) - circle(12)).area());    // π (10² − 6²)
```

### Profile algebra

`p1 + p2` (union), `p1 - p2` (difference), `p1 & p2` (intersection),
`profile_union(profiles) -> Profile` and `profile_cut(p, tools) -> Profile` combine profiles
in 2D. The array forms are **one** operation for any number of profiles. The result is a
profile again: it may have holes and several separate regions (each region becomes its own
solid in `extrude`), and it can be moved, placed, combined further, extruded and revolved.
`loft` takes plain outlines only.

All operands must lie in the same plane: combine first, then place with `on` / `at_z`. An
empty result, an empty array and a mix of profiles and shapes are errors.

A plate with holes built this way is one planar operation and one extrusion. Use it instead
of `cut(box, cylinders)` whenever the features go straight through: 1000 holes take a
fraction of a second instead of seconds.

```rhai
let holes = [];
for i in 0..10 { for j in 0..5 { holes.push(circle(2).move(-18 + 4 * i, -8 + 4 * j)); } }
show(extrude(profile_cut(rect(44, 24), holes), 3), "perforated");

let ring = circle(20) - circle(12);
show(extrude(ring, 5), "washer");
show(extrude(rect(30, 6) + rect(6, 30), 2), "cross");
show(extrude(rect(20, 20) & circle(24), 2), "rounded_square");
show(extrude(profile_union([circle(10), circle(10).move(6, 0), circle(10).move(12, 0)]), 2), "chain");
show(extrude(rect(20, 10) - rect(4, 20), 1), "two_halves");   // two solids
show(extrude(on("xz", ring), 4), "upright_washer");
```

### `extrude(profile, h) -> Shape`

Extrudes the profile by `h` mm along the normal of its plane (`h` ≠ 0; negative goes the
other way).

```rhai
show(extrude(slot(30, 8), 3), "tab");
```

### `on(plane, profile) -> Profile`

Places a profile on an origin plane. Local axes: `"xy"`: u = +X, v = +Y,
normal +Z; `"xz"`: u = +X, v = +Z, normal −Y; `"yz"`: u = +Y, v = +Z, normal +X. `extrude`
follows the normal.

```rhai
show(extrude(on("xz", rect(10, 20)), 5), "front");   // y ∈ [−5, 0], z ∈ [−10, 10]
show(extrude(on("yz", circle(8)), 2), "side");
```

### `on(plane, profile, offset) -> Profile`

The same on the parallel plane at `offset` along the axis the plane name leaves out:
`"xy"` at z = `offset`, `"xz"` at y = `offset`, `"yz"` at x = `offset` – the plane `section`
cuts at, so a section and an outline drawn there combine.

```rhai
show(extrude(on("yz", rect(2, 2), 7), 1), "at_x_7");   // x ∈ [7, 8]
let hull = box(20, 10, 10);
let below_deck = section(hull, "yz", 3) & on("yz", rect(20, 6).move(0, 3), 3);
print(below_deck.area());                               // 60: y ∈ [−5, 5], z ∈ [0, 6]
```

### `profile.at_z(z) -> Profile`

Moves a profile by `z` mm along Z (for lofts and raised extrusions).

```rhai
show(extrude(rect(10, 10).at_z(5), 2), "floating");   // z ∈ [5, 7]
```

### `revolve(profile, deg) -> Shape`

Turns a profile about the Z axis by `deg` ∈ (0, 360]. The profile is read as a half section:
its x is the radius, its y the height (it is drawn into the XZ plane; `on` and `at_z` are
ignored). Edges on the axis (x = 0) are allowed.

```rhai
let p = polygon([[4, 0], [10, 0], [10, 10], [4, 10]]);
show(revolve(p, 360), "tube");        // V = π (10² − 4²) · 10
show(revolve(p, 90), "quarter_tube");
```

### `loft(profiles) -> Shape`

Ruled solid through at least two profiles in order (place them with `at_z`). The profiles
should have the same number of edges (rectangle to rectangle, circle to circle). Combined
profiles (results of the profile algebra) are not accepted.

```rhai
show(loft([rect(20, 20).at_z(0), rect(10, 10).at_z(15)]), "pyramid_frustum");
show(loft([circle(10).at_z(0), circle(4).at_z(6)]), "cone_frustum");
```

### `loft(profiles, #{ smooth: true }) -> Shape`

A smooth surface through the profiles instead of ruled pieces between them (freeform faces,
see Booleans). Through three or more profiles it bulges between them.

```rhai
let p = [circle(10).at_z(0), circle(20).at_z(20), circle(10).at_z(40)];
show(loft(p, #{ smooth: true }), "barrel");
```

## Wire and pipe

### `pipe(points, d, bend_radius) -> Shape`

Solid round wire of diameter `d` mm along the polyline `points` (`[[x, y, z], …]`, at least
two). Every corner is rounded by OpenCascade with `bend_radius` mm, which must be larger than
`d/2` (smaller radii would self-intersect, and OpenCascade does not notice). The ends are
flat and perpendicular to the first and last segment. Volume = π (d/2)² · centre line length.

```rhai
show(pipe([[0, 0, 0], [0, 0, 20], [30, 0, 20]], 2, 5), "bent_wire");
show(pipe([[0, 0, 0], [0, 0, 10]], 0.8, 1.5), "post");
```

## Edges, fillets and chamfers

### `edges(s) -> Selection`, `all_edges(s) -> Selection`

All edges of a shape (seams of round faces are not edges). `all_edges(s)` reads as "every
edge" in fillet calls; filters narrow `edges(s)` down. Filters chain and return a new
selection:

| Filter | Keeps |
| --- | --- |
| `.parallel(axis)` | straight edges parallel to `"x"`, `"y"`, `"z"` or `[x, y, z]` |
| `.lines()` | straight edges |
| `.circles()` | circles and arcs |
| `.top()` | edges lying in the highest z of the shape |
| `.bottom()` | edges lying in the lowest z of the shape |
| `.at_z(z, tol)` | edges lying in the plane z ± `tol` mm |
| `.in_box([x0, y0, z0], [x1, y1, z1])` | edges that lie wholly inside the axis-aligned box between the two corners (mm, borders included) |
| `.near([x, y, z], r)` | edges whose smallest distance to the point is at most `r` mm |
| `.len()` | number of selected elements (an int, not a filter) |
| `.length()` | sum of the lengths of the selected edges in mm (a float, not a filter) |

```rhai
let b = box(20, 30, 40);
print(all_edges(b).len());                     // 12
print(edges(b).parallel("z").len());           // 4
print(edges(b).parallel("x").top().len());     // 2
print(edges(b).lines().at_z(40, 0.001).len()); // 4
print(edges(b).bottom().len());                // 4
print(edges(cylinder(10, 5)).circles().len()); // 2
```

Selecting by position picks single edges, whatever their direction:

```rhai
let b = box(20, 30, 40);                         // x ∈ [−10, 10], y ∈ [−15, 15], z ∈ [0, 40]
let corner = edges(b).in_box([9, 14, -1], [11, 16, 41]);
print(corner.len());                             // 1: the vertical edge at (10, 15)
print(corner.length());                          // 40
show(fillet(b, corner, 3), "one_round_corner");
print(edges(b).near([10, 15, 40], 0.5).len());   // 3: the edges that meet in that corner
print(edges(b).top().length());                  // 100
```

### `fillet(s, edges, r) -> Shape`

Rounds the selected edges of `s` with radius `r` mm. The selection must come from the same
shape. If OpenCascade fails, the error names the first edge that fails on its own.

```rhai
let b = box(20, 30, 40);
show(fillet(b, all_edges(b), 2), "rounded");
show(fillet(b, edges(b).parallel("z"), 3), "rounded_corners");
let c = cylinder(20, 10);
show(fillet(c, edges(c).top(), 2), "rounded_top");
```

### `chamfer(s, edges, d) -> Shape`

Bevels the selected edges with the distance `d` mm on both faces (45°).

```rhai
let b = box(20, 30, 40);
show(chamfer(b, edges(b).parallel("x").top(), 3), "beveled");
let c = cylinder(20, 10);
show(chamfer(c, edges(c).circles(), 1), "lead_in");
```

## Shell

### `faces(s) -> Selection`

All faces of a shape, with the filters `.top()`, `.bottom()`, `.at_z(z, tol)` (faces lying
in that plane), `.in_box([x0, y0, z0], [x1, y1, z1])` (faces wholly inside the box) and
`.near([x, y, z], r)` (faces whose smallest distance to the point is at most `r` mm), with
`.len()` and with `.area()`, the sum of the areas of the selected faces in mm².

### `shell(s, thickness, open_faces) -> Shape`

Hollows `s` with walls of `thickness` mm, growing inward (outer size kept), and removes the
selected faces (the openings). The result must have less volume than `s` and more than 0,
otherwise it is a `Geometry` error (OpenCascade may return "valid" empty shells).

```rhai
let b = box(20, 30, 40);
show(shell(b, 2, faces(b).top()), "cup");      // V = 24000 − 16 · 26 · 38
show(shell(b, 2, faces(b).bottom()), "hood");
print(faces(b).len());                          // 6
print(faces(b).top().area());                   // 600
print(faces(b).near([10, 15, 40], 0.5).len());  // 3: the faces that meet in that corner
```

## Whole solids

### `defects(s) -> [map]`

What OpenCascade's checker finds wrong with `s` (at most 50 elements); empty for a valid
shape. Each entry has `kind` (`"face"`, `"edge"`, …), `index`, `problem` and the box `min`,
`max` where it lies.

```rhai
print(defects(box(10, 10, 10)).len());   // 0
```

### `heal(s) -> Shape`, `heal(s, tolerance) -> Shape`

Repairs an invalid shape with the precision `tolerance` (mm, default 0.0001): edges whose
curves disagree with their faces, small gaps. A valid shape comes back as it is. The volume must not change by more than the
tolerance allows, otherwise it is a `Geometry` error.

```rhai
let s = heal(box(10, 10, 10));
print(s.is_valid());   // true
```

### `fill_voids(s) -> Shape`

Every solid of `s` without its closed inner cavities.

```rhai
let hollow = box(10, 10, 10) - box(4, 4, 4).move(0, 0, 3);
print(hollow.volume());               // 936
print(fill_voids(hollow).volume());   // 1000
```

### `offset(s, d) -> Shape`

The solid grown (`d` > 0) or shrunk (`d` < 0) by `d` mm; grown edges and corners become
round.

```rhai
show(offset(box(10, 10, 10), 1), "grown");     // V = 1000 + 600 + 30 π + 4/3 π
show(offset(box(10, 10, 10), -1), "shrunk");   // 8³
```

### `split(s, plane, offset) -> [below, above]`

The two sides of `s` at the plane parallel to an origin plane (`"xy"` at z = `offset`,
`"xz"` at y, `"yz"` at x). A plane that does not cut `s` is a `Geometry` error.

```rhai
let halves = split(box(10, 10, 10), "xy", 4);
print(halves[0].volume());   // 400
print(halves[1].volume());   // 600
```

### `on_bed(s) -> Shape`

`s` moved so that it stands on z = 0, centred on the Z axis: the print position.

```rhai
show(on_bed(sphere(10).move(5, 6, 7)), "ball");   // x, y ∈ [−5, 5], z ∈ [0, 10]
```

## Measure

### `s.volume() -> float`, `s.area() -> float`

Volume in mm³ and surface area in mm².

```rhai
let b = box(10, 20, 30);
print(b.volume());   // 6000
print(b.area());     // 2200
```

### `s.mass(density_g_cm3) -> float`

Mass in grams of the solid shape for a density in g/cm³ (volume in cm³ times density), for
example about 1.24 for PLA. A print with infill weighs less.

```rhai
print(box(10, 20, 50).mass(1.24));   // 10 cm³: 12.4
```

### `s.bbox() -> map`

Tight axis-aligned bounding box (no tolerance added): a map with `min`, `max` and `size`,
each `[x, y, z]` in mm. `min` and `max` are given in steps of 1e-9 mm.

```rhai
let bb = sphere(10).move(0, 0, 5).bbox();
print(bb.min[2]);    // 0
print(bb.size[0]);   // 10
```

### `s.center() -> [x, y, z]`

Centre of mass (uniform density) in mm.

```rhai
let c = box(10, 20, 30).move(5, 0, 0).center();
print(c[0]);   // 5
print(c[2]);   // 15
```

### `distance(a, b) -> float`

Smallest distance between two shapes in mm; 0 if they touch or overlap.

```rhai
print(distance(box(10, 10, 10), box(10, 10, 10).move(30, 0, 0)));   // 20
```

### `ray(s, origin, direction) -> [[x, y, z], …]`

Points where the half-line from `origin` along `direction` (any length, not 0) crosses the
faces of `s`, sorted by distance. Hits behind the origin do not count.

```rhai
let b = box(20, 20, 10) - cylinder(4, 10);
for h in ray(b, [-50, 0, 5], [1, 0, 0]) { print(h[0]); }   // −10, −2, 2, 10
print(ray(b, [-50, 50, 5], [1, 0, 0]).len());              // 0: missed
```

### `heights(s, [x0, y0], [x1, y1], step) -> [[z or ()]]`

A height map: the highest z of `s` on vertical lines through a grid from `[x0, y0]` to
`[x1, y1]` with the spacing `step` (mm), row by row (one row per y); `()` where a line
misses `s`. Far faster than one `ray` per point; at most 1 000 000 points.

```rhai
let s = box(10, 10, 5) + box(5, 10, 3).move(2.5, 0, 5);
let h = heights(s, [-4, -4], [4, 4], 2);
print(h.len());      // 5 rows (y = −4, −2, 0, 2, 4)
print(h[0][0]);      // 5
print(h[0][4]);      // 8
```

### `mesh_report(s) -> map`

What a slicer finds in the exported mesh of `s`, tessellated like the project's parts:
`watertight`, `triangles`, `open_edges`, `non_manifold_edges`, `flipped_edges`, `volume`.
In a check: `expect(mesh_report(part("Hull")).watertight, "the hull prints")`.

```rhai
let r = mesh_report(box(10, 10, 10));
print(r.watertight);   // true
print(r.triangles);    // 12
```

### `s.is_valid() -> bool`, `s.solids() -> int`

`is_valid` checks the B-rep with OpenCascade's analyser; `solids` counts the solids.

```rhai
let two = box(2, 2, 2) + box(2, 2, 2).move(10, 0, 0);
print(two.is_valid());   // true
print(two.solids());     // 2
```

### `section(s, plane, offset) -> Profile`

Cuts the shape with a plane parallel to an origin plane: `"xy"` at z = `offset`, `"xz"` at
y = `offset`, `"yz"` at x = `offset` (mm). The result is the cut face as a profile, with the
holes and separate regions the shape has there. It lies in the cutting plane with the local
axes of `on(plane, …)`, has `.area()` and works with every profile function (`extrude`
follows the normal of the plane, −Y for `"xz"`). A plane that misses the shape or only
touches it is a `Geometry` error.

```rhai
let b = box(20, 20, 10) - cylinder(4, 10);
let face = section(b, "xy", 5);
print(face.area());                           // 400 − 4 π
show(extrude(face, 1), "slice");              // z ∈ [5, 6]
print(section(sphere(20), "xz", 6).area());   // π (10² − 6²)
```

## Print analysis

`bed_area` and `overhangs` take the shape as it stands: +Z is up and the bed is the plane at
the lowest z of the shape. Model a part in its print orientation, or turn it before asking.
`print_report` (below) gives the whole picture of a pose in one call and knows the pose a
part declares.

### `bed_area(s) -> float`

Area in mm² of the flat faces that lie on the bed (the contact of the first layer). A shape
that touches the bed only in a line or a point (lying cylinder, sphere) has 0.

### `overhangs(s, max_angle_deg) -> float`

Area in mm² of the surface that faces downward and is flatter than `max_angle_deg`, measured
from the horizontal: a flat underside has 0°, a vertical wall 90°. `overhangs(s, 45)` is the
area that needs support by the usual 45° rule; 0 means the shape prints without support.
Faces on the bed do not count. `max_angle_deg` is in [0, 90]. Flat faces are exact; of a
curved face only the part below the limit counts, within 1 %.

```rhai
let t = union([box(10, 10, 20), box(30, 10, 5).move(0, 0, 20)]);   // an upright T
print(bed_area(t));                          // 100: the foot of the stem
print(overhangs(t, 45));                     // 200: the two undersides of the bar
print(overhangs(t.rotate("x", 180), 45));    // 0: upside down it needs no support
let b = box(20, 30, 10);
let c = chamfer(b, edges(b).bottom(), 2);
print(bed_area(c));                          // 416 = 16 · 26
print(overhangs(c, 50));                     // 184 √2: the chamfer faces stand at 45°
print(overhangs(c, 40));                     // 0
print(overhangs(sphere(20), 45));            // 184.0: the cap up to 45°
```

### `thin_walls(s, min_mm) -> #{ area, thinnest, at, bbox, worst }`

Where a wall of `s` is thinner than `min_mm`: railings, louvres, masts and fins that a
nozzle cannot lay down. The wall behind a point of the surface is the way straight into the
material (against the surface normal) to the far side of the body, measured on the mesh the
project exports, at four points of every triangle.

- `area`: mm² of the surface with a wall thinner than `min_mm` behind it; 0 means every wall
  is thick enough. Both sides of a thin wall count.
- `thinnest`: the thinnest wall of the whole shape in mm, whatever `min_mm` is, and `at` the
  point `[x, y, z]` on the surface where it was measured.
- `bbox`: `#{ min, max, size }` around the thin places, `()` if there are none. Give it to
  `render` as region to look at them.
- `worst`: the thin places one by one, the thinnest first, five at most: `#{ thickness, at,
  area, bbox }` each. A place is what belongs together: both sides of one fin, a whole
  railing bar.

One line of a 0.4 mm nozzle needs 0.4 mm, a wall that holds something two lines. A thin
place between two triangle points can be missed on large flat faces; sharp edges (a wedge,
the rim of a chamfer) are thin by this measure right at the edge (leave them out with the
option `edge`, below).

```rhai
let plate = box(40, 20, 2);
let fin = box(0.3, 12, 6).move(0, 0, 2);     // 0.3 mm: thinner than one line
let t = thin_walls(plate + fin, 0.4);
print(t.area);                               // 144: both faces of the fin, 12 · 6 each
print(t.thinnest);                           // 0.3
print(t.bbox.size);                          // the box around the measured thin points
print(thin_walls(plate, 0.4).area);          // 0: the plate is 2 mm thick
```

In a check: `expect(thin_walls(part("Railing"), 0.4).area == 0, "the railing prints")`.

### `thin_walls(s, min_mm, #{ edge })`

The same without the strip of `edge` mm beside sharp edges. Where two faces meet at an
angle (a wedge, a chamfer, the rim of a rounding, the bow of a hull) the material runs out
to nothing, so every such edge is thin by the plain measure, whatever the design; a printer
rounds it off. With `edge` a point is not measured if the face it lies on and the face
behind it would meet closer than `edge` mm. A wall with parallel faces (a fin, a railing, a
shell) is always measured, however large `edge` is. Take one or two nozzle widths.

```rhai
// A lens 2 mm thick that ends in two sharp edges.
let lens = common(cylinder(40, 10), cylinder(40, 10).move(38, 0, 0));
print(thin_walls(lens, 1.0).worst.len());                  // 2: both edges
print(thin_walls(lens, 1.0, #{ edge: 3.0 }).area);         // 0.0: nothing but the edges was thin
let fin = box(20, 20, 5) + box(0.3, 10, 6).move(0, 0, 5);
print(thin_walls(fin, 0.4, #{ edge: 3.0 }).worst[0].thickness);   // 0.3: the fin stays
```

### `print_report(s) -> #{ height_mm, layers, contact, slender, surface, visible, starts }`

How the surface of `s` comes out of an FDM printer as it stands (+Z up, the bed at its
lowest z), measured on the mesh the project exports. Every face gets one finish from the
direction it looks into:

- `bed`: lies on the bed and takes the texture of the plate.
- `top`: level and looking up, closed by the top pattern.
- `wall`: upright or steep: the even lines of the layers.
- `stepped`: a shallow rising slope. Each layer stands back from the one below by
  `layer / tan(slope)`; where that is more than `step` the slope shows terraces. At 0.2 mm
  layers a slope of 10° has steps of 1.13 mm, one of 45° steps of 0.2 mm.
- `overhang`: looks down and is flatter than `overhang` degrees from the horizontal: it
  needs support, which leaves marks.

The answer:

- `height_mm`, `layers`; `contact: #{ area_mm2, size_mm: [x, y] }`, the faces on the bed and
  the box around them; `slender`, the height over the shorter side of the contact (a high
  value tips or wobbles).
- `surface: #{ total_mm2, bed_mm2, top_mm2, wall_mm2, stepped_mm2, overhang_mm2,
  widest_step }` with `widest_step: #{ width_mm, slope_deg, at }` or `()`.
- `visible`: the same for the faces that are seen, `()` if none are declared (below).
- `starts: #{ count, at }`: places where printing would begin in the air, like the tip of a
  cone that hangs down; they need support however small. `at` lists up to five.

Places are where the shape is modelled, also when the report turns it. Not judged: support
that would stand on the part itself, bridges, seams and warping.

### `print_report(s, #{ layer, overhang, step, rotate, visible, hidden })`

`layer` is the layer height in mm (default 0.2), `overhang` the limit in degrees (default
45), `step` the widest step that still looks even (default 0.4, one line of a 0.4 mm
nozzle). `rotate` turns the shape first, as the `pose` of a part does, and stands it on the
bed: ask "what if it lay like this" without moving anything. `visible` and `hidden` say
which faces are seen, as the part options of the same names do.

```rhai
// A ramp that rises by 10°: 100 mm long, 20 mm wide.
let ramp = extrude(polygon([[0, 0], [100, 0], [100, 17.632698]]), 20).rotate("x", 90);
let r = print_report(ramp);
print(r.layers);                              // 89: 17.63 mm in layers of 0.2 mm
print(r.surface.bed_mm2);                     // 2000.0: it lies on its base
print(r.surface.stepped_mm2);                 // 2030.8532: the slope shows terraces …
print(r.surface.widest_step.width_mm);        // 1.1343: … 0.2 / tan 10° wide
print(print_report(ramp, #{ layer: 0.05 }).surface.stepped_mm2);   // 0.0: steps of 0.28 mm pass
let back = print_report(ramp, #{ rotate: ["x", 180], visible: #{ facing: "+z" } });
print(back.visible.overhang_mm2);             // 2030.8532: on its back the slope needs support
print(back.surface.bed_mm2);                  // 0.0: and it stands on an edge
```

### `print_report(name)`, `print_report(name, #{ … })`

With the name of a part instead of a shape (in checks and throwaway scripts) the part is
measured **in the print pose it declares** and with the faces it declares as seen, so a
check cannot drift from the part. A part with `print_with` lies as its host does, so it is
measured in the pose of its host. Options replace what the part declares. This is the check
that holds a pose: nothing that is seen has terraces or support marks.

```rhai
part("Roof", #{ pose: #{ rotate: ["y", 10] }, visible: #{ facing: "+z", within: 30 } }, |deps|
    extrude(polygon([[0, 0], [100, 0], [100, 17.632698]]), 20).rotate("x", 90));
check("roof_prints_clean", || {
    let seen = print_report("Roof").visible;        // in its pose the slope is a level top
    expect_eq(seen.stepped_mm2 + seen.overhang_mm2, 0.0, "steps or support marks on the roof");
    expect(print_report("Roof", #{ rotate: ["x", 0] }).visible.stepped_mm2 > 2000, "as modelled it has steps");
});
```

## FDM helpers

### `pin(d, l) -> Shape`

Cylindrical pin of diameter `d` mm pointing **down** from z = 0 to z = −`l`. Fuse it to the
bottom of a part.

### `hole(d, l, clearance) -> Shape`

The matching hole as a cutting tool: diameter `d + 2·clearance`, depth `l + clearance`, from
z = 0 down to z = −(`l` + `clearance`). `clearance` ≥ 0 (FDM: 0.1–0.2 mm). Move it to the top
face of the receiving part and cut. The clearance a printer needs is measured once with the
MCP tool `fit_sample` (a plate of holes with growing clearance and loose pins) and read from
the project values: `hole(d, l, value("fit.slip"))` for a pin that slides,
`value("fit.press")` for one that is pressed in and holds.

```rhai
let base = box(20, 20, 10);
let top = box(20, 20, 5) + pin(4, 3);
show(base - hole(4, 3, 0.2).move(0, 0, 10), "base");
show(top.move(0, 0, 15), "lid");
```

### `countersink(d, head_d, angle_deg, l) -> Shape`

Cutting tool for a countersunk screw: a clearance hole of diameter `d` from z = 0 down to
z = −`l`, widened at the top by a cone that has the diameter `head_d` at z = 0 (mm,
`head_d` > `d`). `angle_deg` is the full angle of the cone, between 0 and 180 (90 for metric
countersunk screws); the cone is (`head_d` − `d`) / (2 tan(`angle_deg`/2)) deep. Move the
tool to the face the screw head ends flush with and cut.

### `counterbore(d, head_d, head_h, l) -> Shape`

Cutting tool for a screw with a cylindrical head: a clearance hole of diameter `d` from
z = 0 down to z = −`l`, its top `head_h` mm widened to the diameter `head_d` (mm,
`head_d` > `d`, `head_h` < `l`).

```rhai
let plate = box(40, 20, 6);
let sunk = countersink(3.4, 6.5, 90, 10).move(-10, 0, 6);   // cone 1.55 deep, hole goes through
let bored = counterbore(4.5, 8, 4.2, 10).move(10, 0, 6);    // head 4.2 below the top face
show(cut(plate, [sunk, bored]), "plate");
```

## Files

Scripts can only read files inside the project folder; absolute paths and `..` are errors,
and without a project there is no file access at all.

### `import_step(path) -> Shape`

Reads a STEP file (path relative to the project folder) as one shape in mm: all its solids.
A file is read once per run, however often a script imports from it.

```rhai
let block = import_step("lib/examples/block.step");
print(block.solids());   // 1
show(block - cylinder(4, 30), "drilled");
```

### `import_step(path, name) -> Shape`, `step_names(path) -> [string]`

The solids of a STEP file whose STEP name is `name` (a string, or an array of names); CAD
programs write their body names there. `step_names` lists the name of every solid in the
file's order. A name the file does not have is an error that lists the names it has.

```rhai
print(step_names("lib/examples/bracket.step"));            // ["Base", "Post"]
let post = import_step("lib/examples/bracket.step", "Post");
print(post.volume());                                       // π · 3² · 16
show(import_step("lib/examples/bracket.step", ["Base", "Post"]), "bracket");
```

### `import_mesh(path) -> Shape`

Reads an STL (binary or ASCII) or a 3MF file, chosen by the extension `.stl` or `.3mf` (path
relative to the project folder), as a shape in mm. A 3MF brings all its build items with their
placement, as the slicer arranged them. Every closed group of triangles becomes one solid,
coplanar neighbouring triangles one planar face; vertices closer than 0.0001 mm are merged.
The result is an ordinary shape for booleans and measures, but curved surfaces stay facets:
a cylinder from an STL is a prism of many planar faces, so `fillet` on its edges and exact radii
do not apply. A closed surface inside another one with inward-facing triangles is a cavity of
that solid. A mesh with open or non-manifold edges is an error that names their count; at
most 200 000 triangles are read. A union of an imported mesh with a freeform B-rep body can
fail where their faces lie close together: fuse such bodies in the program that made them.

```rhai
let angle = import_mesh("lib/examples/angle.3mf");
print(angle.volume());       // 2760
print(faces(angle).len());   // 8
show(angle - cylinder(2, 20).move(17, 2, -1), "drilled");
```

### `import "path" as name;`

Loads the Rhai module `<project>/path.rhai`; its functions and `export`ed constants are used
as `name::item`. The path must be written as a plain string literal (`import "lib/x" as x;`);
a variable or a computed path is an error.

```rhai
import "lib/examples/fdm" as fdm;
show(fdm::plate_with_hole(30, 4, 0.2), "plate");
print(fdm::CLEARANCE);
```

Several modules may define a function of the same name: a direct call inside a module runs the
module's own. In these cases Rhai silently runs another function of that name, so give the
helpers names of their own there:

- a function passed by its bare name (`list.map(grow)`): the script's `grow`, if it has one with
  as many parameters; `list.map(|x| grow(x))` runs the module's own;
- a closure handed to a function of another module (`a::apply(|x| x * k())`): the `k` of `a`,
  if it has one;
- a function of the script, or of a calling module, named like one of this API (`fn pin(d, l)`):
  modules called from there get it instead of the API's;
- a method declared for a type (`fn int.own()`) in the script: it comes before a module's own
  `fn own()`.

## Project parts and values

In a project folder the files `parts/*.rhai` declare parts;
`qoob3d serve` builds each part in a worker process and caches it.

### `part(name, options, |deps| shape)`

Declares the part `name` (unique in the project). `options` is a map; `depends` lists the
parts this one needs, `pose` how it is printed, `color` and `print_with` in which filament,
`mirror` its counterpart on the other side, `visible`/`hidden` which of its faces are
seen and `kit` the kits it belongs to (all below; other keys such as `material` are free). The closure gets
`deps`, a map from each dependency name to its built shape, and returns the part's shape.
Several parts per file are fine. The service finds the declarations without running the
closures and without any geometry: code outside the closures must not call CAD functions.
Run as a plain script, every part is built in order and shown under its name.

```rhai
part("Base", #{ material: "PLA" }, |deps| box(40, 40, 5));
part("Peg", #{ depends: ["Base"] }, |deps| {
    let top = deps["Base"].bbox().max[2];
    cylinder(6, 10).move(0, 0, top)
});
```

Model a part where it belongs in the assembly and give it a print pose: `pose: #{ rotate:
[axis, degrees], count: n }` turns it (`rotate` may be a list of turns, applied in order),
stands it on the bed centred, and prints `count` copies (1 to 1000). Export writes STL and 3MF in the
print pose; render shows the part where it is modelled.

```rhai
part("Lower_Hull", #{ pose: #{ rotate: ["x", 180] } }, |deps| box(40, 20, 10).move(0, 0, -10));
part("Propeller", #{ pose: #{ count: 4 } }, |deps| cylinder(8, 3));
```

What a model has on both sides is written once: `mirror: "xz"` (or `"xy"`, `"yz"`: the plane
through the origin) declares a second part, the mirror image of this one, named
`<name>_mirror`; `mirror: #{ plane: "xz", name: "Davit_SB" }` gives it a name. The
counterpart is a part like any other: it is built, shown, checked and exported under its
name, other parts can depend on it, and it has the colour, the `print_with` and the mirrored
print pose of its original. A change of the original changes both.

```rhai
part("Davit_PS", #{ mirror: #{ plane: "xz", name: "Davit_SB" } }, |deps| box(4, 4, 20).move(10, 12, 0));
part("Rail", #{ mirror: "xz" }, |deps| box(60, 1, 8).move(0, 14.5, 0));   // and "Rail_mirror"
part("Deck", #{ depends: ["Davit_PS", "Davit_SB"] }, |deps| box(80, 30, 2).move(0, 0, -2));
```

Say which faces of a part are seen with `visible` and `hidden`, so the print report
(`print_report`, the tool of the same name, `render` with `print_surfaces`) can tell
terraces and support marks that matter from those nobody sees. Each is `"all"`, one rule or
a list of rules; a rule is `#{ facing, within, box }` with at least `facing` or `box`:

- `facing`: the direction the faces look into: `"+x"`, `"-x"`, … `"-z"` or `[x, y, z]`;
  `within`: how far a face may turn away from it, in degrees (default 45).
- `box: [[x, y, z], [x, y, z]]`: only faces in this box, in mm.

Seen is what a `visible` rule picks and no `hidden` rule does; with `hidden` alone
everything else is seen. Rules are in the coordinates the part is modelled in, whatever its
print pose; a mirror image gets the mirrored rules. A rule picks whole faces of the mesh (a
large flat face is two triangles, each taken by its middle): use `box` to tell faces apart,
not to cut one.

```rhai
// The outside of a hull half: seen from the side and from below, not where it is glued.
part("Hull_PS", #{ visible: [#{ facing: "+y", within: 80 }, #{ facing: "-z" }],
                   hidden: #{ box: [[-50, -1, -20], [50, 1, 20]] } }, |deps| box(100, 12, 20).move(0, 6, 0));
part("Deck", #{ visible: #{ facing: "+z" }, pose: #{ rotate: ["x", 180] } }, |deps| box(100, 24, 2).move(0, 0, 10));
```

Give a part its colour with `color: "#RRGGBB"` (or a basic name: black, silver, gray, white,
maroon, red, orange, purple, fuchsia, green, lime, olive, yellow, navy, blue, teal, aqua):
pictures show the part in it, and an export
as a slicer project (`export` with `project`) prints it in a filament of that colour, one
filament per distinct colour.

A part one looks through gets an opacity as two more digits, `color: "#RRGGBBAA"`: from
`01` (almost clear) to `FF` (opaque), e.g. `"#303A4280"` for smoked glass; `"clear"` is
glass without a colour of its own (`#FFFFFF40`). Pictures show what is behind such a part
through it (through one layer of glass: a second pane behind the first is not drawn), and
a slicer project gives it a translucent filament of its own. The opacity is how the part
looks, not a promise of the print: how clear a printed part gets depends on its walls,
infill and layer height. Pictures that mark faces (`thin_mm`, `print_surfaces`) and
edges-only pictures treat it as any other part; measures and checks do not know it.

There are two ways to print a model in several colours:

- **One colour per plate** (the default of the project export): every part is an object of
  its own, and parts of different colours never share a plate. No filament changes during a
  print; the coloured parts are joined after printing, so model them to plug or glue
  together (pins, sockets with clearance).
- **Multi-colour objects** (`multicolor`, for printers that change filaments): a part with
  `print_with: "Host"` prints inside the part `Host` as one object, in its own filament. It
  is posed together with the host and keeps its place in it, so cut its volume out of the
  host and leave no clearance. Without `multicolor` the same part is an object of its own.
  Only the plates of such objects change filaments; all other plates still hold one colour.

```rhai
part("Walls", #{ color: "#F4F4F4" }, |deps| cut(box(40, 20, 20), [box(2, 12, 8).move(-1, 4, 6)]));
part("Windows", #{ color: "#202020", print_with: "Walls" }, |deps| box(2, 12, 8).move(-1, 4, 6));
part("Roof", #{ color: "#C0392B", pose: #{ rotate: ["x", 180] } }, |deps| box(44, 24, 3).move(-2, -2, 20));
part("Skylight", #{ color: "#303A4280" }, |deps| box(10, 10, 1).move(10, 5, 23));
```

A model that is printed in pieces of one colour each and put together afterwards is a
**kit**: `kit: "Name"` (or a list of names) puts a part into it, and the kit is the parts
that name it. A project may hold several kits (two variants of a split, a set of spares); a
part in no kit is in none, and a mirror image is in the kits of its original. The MCP tool
`kit_report` measures a kit as a whole (filaments, plates, seen faces, poses, overlaps) and
`export {from_kit: "Name"}` writes its parts.

```rhai
part("Hull", #{ kit: "Tug", color: "#B03020", visible: #{ facing: "+z", within: 100 } }, |deps| box(60, 20, 8));
part("Deck", #{ kit: "Tug", color: "#E8E0D0", visible: #{ facing: "+z" } }, |deps| box(60, 20, 1.5).move(0, 0, 8));
part("Mast", #{ kit: ["Tug", "Spares"], color: "#E8E0D0" }, |deps| cylinder(2, 15).move(10, 0, 9.5));
```

### `value(id) -> value`

The target value `id` from `values/*.toml` (int, float, string, bool or array). Every read is
recorded: changing a value rebuilds exactly the parts that read it. An unknown id is a
`Runtime` error naming it. Outside a project there are no values.

```toml
# values/dims.toml
[wall]
value = 1.2
source = "caliper, 2026-11-20"
status = "measured"   # measured | one_source | assumption
```

`part("Shell", #{}, |deps| box(20, 20, 10) - box(20 - 2 * value("wall"), 20 - 2 * value("wall"), 10).move(0, 0, value("wall")))`

## Checks

The files `checks/*.rhai` of a project hold named checks. `qoob3d check` (or the MCP tool `check`) builds stale parts and runs every check in
a worker process under the project limits. A task can only go to `review` and a state can only
be saved when its checks pass.

### `check(name, || { … })`

Declares the check `name` (unique in the project) and runs the closure. Inside it, all
measure functions, `value(id)` and the functions below are available. A check passes when
the closure ends without error and every expectation holds. A script error ends the check
and is reported with file, line and column; other checks still run.

### `part(name) -> Shape`

With one argument, `part` returns the built shape of the project part `name`. It is an error
if the part is not built and current. Run as a plain script, it returns a part declared
earlier in the same script. Also available in throwaway scripts (`run_script`).

### `expect(cond, text)`, `expect_near(actual, expected, tol, text)`, `expect_between(actual, min, max, text)`

Record one expectation with its `text`, the actual and the expected value. A failed
expectation does not stop the check, so one run shows everything that is wrong.
`expect_near` holds if |`actual` − `expected`| ≤ `tol`, `expect_between` if
`min` ≤ `actual` ≤ `max` (both borders inclusive). NaN never passes. Outside `check` the three
functions are `Runtime` errors.

### `expect_eq(actual, expected, text)`

Records an expectation that holds if the two values are equal: ints, floats, strings or
bools. There is no tolerance: floats must be exactly equal (use `expect_near` for measured
lengths), an int equals the float of the same value, values of different types are never
equal, and NaN never passes. Meant for counts, names and flags. Outside `check` it is a
`Runtime` error.

```rhai
part("Plate", #{}, |deps| box(20, 10, 2));
check("plate_size", || {
    let plate = part("Plate");
    expect_near(plate.volume(), 400, 0.001, "volume of the plate");
    expect_between(plate.bbox().size[0], 19.9, 20.1, "width of the plate");
    expect(plate.is_valid(), "the plate is valid");
    expect_eq(plate.solids(), 1, "the plate is one body");
    expect_eq(faces(plate).len(), 6, "the plate is a plain cuboid");
});
```

In a project the part is declared in `parts/*.rhai` and the check file contains only the
`check(…)` call.

## Errors and limits

A failed run returns one error with line and column of the script position:

| Kind | When |
| --- | --- |
| `Syntax` | the script does not parse |
| `Runtime` | wrong arguments (≤ 0, NaN, wrong type), unknown function, file outside the project |
| `Geometry` | an OpenCascade operation failed or its result is implausible; names the API function |
| `Limit` | more than `max_operations` Rhai operations (default 50 000 000) or too deep recursion |

**Plausibility rule** after every boolean, `shell`, `fillet` and `chamfer`: the
result volume must be > 1e-6 mm³; `cut`/`-` and `shell` must reduce the volume; a union must
not be smaller than its largest input. A cut that misses the body is therefore an error,
because it is almost always a placement mistake.

A geometry error caught with `try { … } catch (e) { … }` reads as its message
(`print(e)` prints "cut failed: removed no material …"). The lines a script printed before an
error come back with the error.

Scripts have no file, network or process access beyond the functions above.
