//! AG-PH-04: the visible edges of a model in the picture of a camera.
//! Expected pixels come from the pinhole written out below, not from the
//! projection under test.

use std::f64::consts::PI;

use super::*;
use crate::photo::optics::Optics;
use crate::photo::solve::Pinhole;

type P = [f64; 3];

const SIZE: [f64; 2] = [400.0, 300.0];
const FOV: f64 = 30.0;

fn cross(a: P, b: P) -> P {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(a: P) -> P {
    let length = dot(a, a).sqrt();
    a.map(|c| c / length)
}

/// The pixel of `p` for a camera at `eye` that looks at `target` with +Z
/// up: `u = W/2 + f x / depth`, `v = H/2 − f up / depth`, with
/// `f = (H/2) / tan(fov/2)`.
fn pixel(eye: P, target: P, size: [f64; 2], p: P) -> [f64; 2] {
    let forward = unit(sub(target, eye));
    let right = unit(cross(forward, [0.0, 0.0, 1.0]));
    let up = cross(right, forward);
    let focal = 0.5 * size[1] / (0.5 * FOV.to_radians()).tan();
    let d = sub(p, eye);
    let depth = dot(d, forward);
    [0.5 * size[0] + focal * dot(d, right) / depth, 0.5 * size[1] - focal * dot(d, up) / depth]
}

fn camera(eye: P, target: P) -> PhotoView {
    let pinhole = Pinhole { eye, target, roll_deg: 0.0, fov_y_deg: FOV };
    PhotoView { pinhole, optics: Optics::default() }
}

/// The box `lo..hi` as kernel output has it: four vertices per face, two
/// triangles each, counter-clockwise from outside.
fn block(lo: [f32; 3], hi: [f32; 3]) -> TriMesh {
    let p =
        |x: usize, y: usize, z: usize| [[lo[0], hi[0]][x], [lo[1], hi[1]][y], [lo[2], hi[2]][z]];
    let faces = [
        [p(0, 0, 1), p(1, 0, 1), p(1, 1, 1), p(0, 1, 1)],
        [p(0, 0, 0), p(0, 1, 0), p(1, 1, 0), p(1, 0, 0)],
        [p(1, 0, 0), p(1, 1, 0), p(1, 1, 1), p(1, 0, 1)],
        [p(0, 0, 0), p(0, 0, 1), p(0, 1, 1), p(0, 1, 0)],
        [p(0, 1, 0), p(0, 1, 1), p(1, 1, 1), p(1, 1, 0)],
        [p(0, 0, 0), p(1, 0, 0), p(1, 0, 1), p(0, 0, 1)],
    ];
    let mut mesh = TriMesh::default();
    for quad in faces {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(quad);
        mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    mesh
}

/// A ball of radius `r` around the origin: `2 n` meridians, `n` parallels.
fn ball(n: u32, r: f64) -> TriMesh {
    let at = |i: u32, j: u32| -> [f32; 3] {
        let (lon, lat) = (PI * f64::from(i) / f64::from(n), PI * f64::from(j) / f64::from(n));
        [
            (r * lat.sin() * lon.cos()) as f32,
            (r * lat.sin() * lon.sin()) as f32,
            (r * lat.cos()) as f32,
        ]
    };
    let mut mesh = TriMesh::default();
    for j in 0..n {
        for i in 0..2 * n {
            // The quad between two meridians and two parallels, from outside;
            // at the poles one of its triangles has no area and is left out.
            let quad = [at(i, j), at(i, j + 1), at(i + 1, j + 1), at(i + 1, j)];
            let base = mesh.positions.len() as u32;
            mesh.positions.extend(quad);
            if j > 0 {
                mesh.indices.extend([base, base + 1, base + 3]);
            }
            if j + 1 < n {
                mesh.indices.extend([base + 1, base + 2, base + 3]);
            }
        }
    }
    mesh
}

fn near(actual: [f64; 2], expected: [f64; 2], tolerance: f64, what: &str) {
    let away = (actual[0] - expected[0]).hypot(actual[1] - expected[1]);
    assert!(away <= tolerance, "{what}: {actual:?} instead of {expected:?}");
}

/// Whether `line` passes through the pixel `expected` at one of its points.
fn has(line: &Line, expected: [f64; 2]) -> bool {
    line.pixels.iter().any(|p| (p[0] - expected[0]).hypot(p[1] - expected[1]) < 1e-6)
}

fn closed(line: &Line) -> bool {
    line.pixels.len() > 2 && line.pixels.first() == line.pixels.last()
}

#[test]
fn ag_ph_04_a_cube_seen_from_the_front_is_the_outline_of_its_face() {
    // 100 mm in front of the face y = 0, level with its middle: the four
    // side faces look away, so the face's edges are where the body ends.
    let cube = block([-5.0, 0.0, 0.0], [5.0, 10.0, 10.0]);
    let (eye, target) = ([0.0, -100.0, 5.0], [0.0, 0.0, 5.0]);
    let edges = visible_edges(&[&cube], &camera(eye, target), SIZE, &Settings::default());
    assert_eq!((edges.lines.len(), edges.short, edges.dropped), (1, 0, 0), "{edges:?}");
    let line = &edges.lines[0];
    assert_eq!((line.kind, line.mesh), (Kind::Outline, 0));
    assert!(closed(line) && line.pixels.len() == 5, "four corners, closed: {line:?}");
    // f = 150 / tan 15° = 559.81 px; 5 mm at 100 mm are 27.99 px.
    let half = 150.0 / (15.0f64).to_radians().tan() * 0.05;
    for (x, z) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        assert!(has(line, [200.0 + x * half, 150.0 + z * half]), "corner {x}, {z}: {line:?}");
    }
    assert!((line.length_px - 8.0 * half).abs() < 1e-6, "{}", line.length_px);
    assert!(line.depth_mm.iter().all(|d| (d - 100.0).abs() < 1e-9), "{:?}", line.depth_mm);
    // The points on the model belong to the pixels.
    assert_eq!(line.points.len(), line.pixels.len());
    for (point, shown) in line.points.iter().zip(&line.pixels) {
        assert!(point[1].abs() < 1e-9, "on the face y = 0: {point:?}");
        near(*shown, pixel(eye, target, SIZE, *point), 1e-9, "the pixel of the point");
    }
}

#[test]
fn ag_ph_04_a_cube_seen_from_a_corner_has_an_outline_and_three_creases() {
    let cube = block([-5.0, 0.0, 0.0], [5.0, 10.0, 10.0]);
    // From the front left above: the faces x = −5, y = 0 and z = 10 show.
    let (eye, target) = ([-60.0, -80.0, 65.0], [0.0, 5.0, 5.0]);
    let edges = visible_edges(&[&cube], &camera(eye, target), SIZE, &Settings::default());
    let at = |p: P| pixel(eye, target, SIZE, p);
    let outlines: Vec<&Line> = edges.lines.iter().filter(|l| l.kind == Kind::Outline).collect();
    let creases: Vec<&Line> = edges.lines.iter().filter(|l| l.kind == Kind::Crease).collect();
    assert_eq!((outlines.len(), creases.len(), edges.lines.len()), (1, 3, 4), "{edges:?}");
    // The outline is the hexagon of the six corners that are neither the
    // near one (−5, 0, 10) nor the hidden one (5, 10, 0).
    let outline = outlines[0];
    assert!(closed(outline) && outline.pixels.len() == 7, "{outline:?}");
    let ring = [
        [5.0, 0.0, 10.0],
        [5.0, 0.0, 0.0],
        [-5.0, 0.0, 0.0],
        [-5.0, 10.0, 0.0],
        [-5.0, 10.0, 10.0],
        [5.0, 10.0, 10.0],
    ];
    for corner in ring {
        assert!(has(outline, at(corner)), "corner {corner:?}: {outline:?}");
    }
    // The creases run from the near corner to its three neighbours.
    let corner = at([-5.0, 0.0, 10.0]);
    for other in [[5.0, 0.0, 10.0], [-5.0, 10.0, 10.0], [-5.0, 0.0, 0.0]] {
        let found = creases.iter().filter(|l| has(l, corner) && has(l, at(other))).count();
        assert_eq!(found, 1, "the crease to {other:?}: {creases:?}");
    }
    assert!(creases.iter().all(|l| l.pixels.len() == 2));
    // Longest first.
    assert_eq!(edges.lines[0].kind, Kind::Outline);
    assert!(edges.lines.windows(2).all(|w| w[0].length_px >= w[1].length_px));

    // Faces that meet at 90° are no crease for a limit above that.
    let flat = Settings { crease_deg: 91.0, ..Settings::default() };
    let edges = visible_edges(&[&cube], &camera(eye, target), SIZE, &flat);
    assert_eq!(edges.lines.len(), 1, "{edges:?}");

    // The longest lines are kept, the rest is counted.
    let two = Settings { max_lines: 2, ..Settings::default() };
    let edges = visible_edges(&[&cube], &camera(eye, target), SIZE, &two);
    assert_eq!((edges.lines.len(), edges.dropped, edges.short), (2, 2, 0));
    assert_eq!(edges.lines[0].kind, Kind::Outline);
    let long = Settings { min_px: 100.0, ..Settings::default() };
    let edges = visible_edges(&[&cube], &camera(eye, target), SIZE, &long);
    assert_eq!((edges.lines.len(), edges.short, edges.dropped), (1, 3, 0), "{edges:?}");

    // Only the kinds asked for count against the limits.
    let creases = Settings { kinds: vec![Kind::Crease], max_lines: 2, ..Settings::default() };
    let edges = visible_edges(&[&cube], &camera(eye, target), SIZE, &creases);
    assert_eq!(edges.lines.iter().map(|l| l.kind).collect::<Vec<_>>(), [Kind::Crease; 2]);
    assert_eq!((edges.short, edges.dropped), (0, 1), "{edges:?}");
    let outline = Settings { kinds: vec![Kind::Outline], min_px: 100.0, ..Settings::default() };
    let edges = visible_edges(&[&cube], &camera(eye, target), SIZE, &outline);
    assert_eq!((edges.lines.len(), edges.short, edges.dropped), (1, 0, 0), "{edges:?}");
}

#[test]
fn ag_ph_04_a_mesh_not_listed_still_hides_edges() {
    // The plate and bar of the next test, only the bar listed: the plate
    // has no line, the bar still shows in two pieces, and only lines of the
    // bar count against max_lines.
    let plate = block([-10.0, 0.0, 0.0], [10.0, 1.0, 20.0]);
    let bar = block([-30.0, 20.0, 8.0], [30.0, 22.0, 12.0]);
    let view = camera([0.0, -200.0, 10.0], [0.0, 0.0, 10.0]);
    let settings = Settings { max_lines: 2, ..Settings::default() };
    let edges = visible_edges_of(&[&plate, &bar], &[false, true], &view, [800.0, 600.0], &settings);
    assert_eq!(edges.lines.iter().map(|l| l.mesh).collect::<Vec<_>>(), [1, 1], "{edges:?}");
    assert_eq!((edges.short, edges.dropped), (0, 0), "{edges:?}");
}

#[test]
fn ag_ph_04_what_stands_in_front_hides_an_edge() {
    // A plate 20 wide at y = 0..1 and, 20 mm behind it, a bar 60 long.
    let plate = block([-10.0, 0.0, 0.0], [10.0, 1.0, 20.0]);
    let bar = block([-30.0, 20.0, 8.0], [30.0, 22.0, 12.0]);
    let (eye, target) = ([0.0, -200.0, 10.0], [0.0, 0.0, 10.0]);
    let size = [800.0, 600.0];
    let edges = visible_edges(&[&plate, &bar], &camera(eye, target), size, &Settings::default());
    let of = |mesh: usize| edges.lines.iter().filter(|l| l.mesh == mesh).collect::<Vec<_>>();
    // The plate is whole: the outline of its front face.
    assert_eq!(of(0).len(), 1, "{edges:?}");
    assert!(closed(of(0)[0]) && of(0)[0].pixels.len() == 5, "{:?}", of(0));
    // The bar shows left and right of the plate: two lines of three sides.
    let sides = of(1);
    assert_eq!(sides.len(), 2, "{edges:?}");
    // f = 300 / tan 15° = 1119.6 px. The plate's edge x = ±10 at 200 mm is
    // 55.98 px from the middle, the bar's end x = ±30 at 220 mm 152.67 px.
    let focal = 300.0 / (15.0f64).to_radians().tan();
    let (cut, end) = (focal * 10.0 / 200.0, focal * 30.0 / 220.0);
    for side in sides {
        assert!(!closed(side) && side.pixels.len() == 4, "{side:?}");
        let away: Vec<f64> = side.pixels.iter().map(|p| (p[0] - 400.0).abs()).collect();
        let (inner, outer) =
            away.iter().fold((f64::INFINITY, 0.0f64), |(lo, hi), a| (lo.min(*a), hi.max(*a)));
        assert!((outer - end).abs() < 1e-6, "the end of the bar at {end}: {side:?}");
        // A piece is tested at its middle: it may reach half a step too far.
        assert!((inner - cut).abs() <= STEP_PX / 2.0 + 1e-6, "cut at {cut}: {side:?}");
        // Both open ends are where the plate begins.
        for open in [side.pixels[0], side.pixels[3]] {
            assert!(((open[0] - 400.0).abs() - cut).abs() <= STEP_PX / 2.0 + 1e-6, "{side:?}");
        }
        assert!(side.depth_mm.iter().all(|d| (d - 220.0).abs() < 1e-6), "{:?}", side.depth_mm);
    }
    // Entirely behind the plate nothing is left of a body.
    let hidden = block([-4.0, 20.0, 8.0], [4.0, 22.0, 12.0]);
    let edges = visible_edges(&[&plate, &hidden], &camera(eye, target), size, &Settings::default());
    assert!(edges.lines.iter().all(|l| l.mesh == 0), "{edges:?}");
    // Bodies that touch do not hide each other's edges: a cube on the plate's
    // front, its far edges lie in the plate's face.
    let on = block([-2.0, -4.0, 8.0], [2.0, 0.0, 12.0]);
    let edges = visible_edges(&[&plate, &on], &camera(eye, target), size, &Settings::default());
    let cube: Vec<&Line> = edges.lines.iter().filter(|l| l.mesh == 1).collect();
    assert_eq!(cube.len(), 1, "{edges:?}");
    assert!(closed(cube[0]) && cube[0].pixels.len() == 5, "{cube:?}");
}

#[test]
fn ag_ph_04_a_round_body_has_one_smooth_outline() {
    let sphere = ball(24, 10.0);
    let eye = [7.0, -100.0, 3.0];
    let edges = visible_edges(&[&sphere], &camera(eye, [0.0; 3]), SIZE, &Settings::default());
    // Its facets meet at 7.5°: no crease, and the outline is one closed line.
    assert_eq!(edges.lines.len(), 1, "{edges:?}");
    let line = &edges.lines[0];
    assert!(line.kind == Kind::Outline && closed(line), "{line:?}");
    // A ball of radius r at distance d shows as a circle of f r / √(d² − r²).
    let distance = dot(eye, eye).sqrt();
    let focal = 150.0 / (15.0f64).to_radians().tan();
    let radius = focal * 10.0 / (distance * distance - 100.0).sqrt();
    for p in &line.pixels {
        let away = (p[0] - 200.0).hypot(p[1] - 150.0);
        // The vertices lie on the ball, a facet away from the true outline.
        assert!((0.97 * radius..=radius + 1e-6).contains(&away), "{away} of {radius}");
    }
    assert!(line.length_px > 0.97 * 2.0 * PI * radius && line.length_px < 2.0 * PI * radius);
}

#[test]
fn ag_ph_04_edges_follow_the_lens_and_stay_in_the_picture() {
    let cube = block([-5.0, 0.0, 0.0], [5.0, 10.0, 10.0]);
    // Far to the right: outside a picture 400 px wide.
    let outside = block([95.0, 0.0, 0.0], [105.0, 10.0, 10.0]);
    let (eye, target) = ([0.0, -100.0, 5.0], [0.0, 0.0, 5.0]);
    let optics = Optics { center: [0.4, 0.55], k1: -0.2 };
    let view = PhotoView { optics, ..camera(eye, target) };
    let edges = visible_edges(&[&cube, &outside], &view, SIZE, &Settings::default());
    assert_eq!(edges.lines.len(), 1, "{edges:?}");
    let line = &edges.lines[0];
    assert_eq!((line.kind, line.mesh), (Kind::Outline, 0));
    // x, y = ±0.05 focal lengths: r² = 0.005, the lens scales by 1 − 0.001.
    let focal = 150.0 / (15.0f64).to_radians().tan();
    let half = focal * 0.05 * (1.0 - 0.2 * 0.005);
    for (x, z) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let expected = [0.4 * 400.0 + x * half, 0.55 * 300.0 + z * half];
        assert!(has(line, expected), "corner {x}, {z} at {expected:?}: {line:?}");
    }

    // A bar that runs through the camera and beyond: what is ahead and in
    // the picture is shown, nothing else.
    let through = block([-1.0, -300.0, 0.0], [1.0, 300.0, 2.0]);
    let edges = visible_edges(&[&through], &camera(eye, target), SIZE, &Settings::default());
    assert!(!edges.lines.is_empty(), "the bar is ahead as well");
    for p in edges.lines.iter().flat_map(|l| &l.pixels) {
        assert!((0..2).all(|k| (-STEP_PX..=SIZE[k] + STEP_PX).contains(&p[k])), "{p:?}");
    }
}

#[test]
fn ag_ph_04_the_rim_of_an_open_mesh_is_a_border() {
    // One square in the plane y = 0, seen from its front and from behind.
    let square = TriMesh {
        positions: vec![[-5.0, 0.0, 0.0], [5.0, 0.0, 0.0], [5.0, 0.0, 10.0], [-5.0, 0.0, 10.0]],
        indices: vec![0, 1, 2, 0, 2, 3],
        ..TriMesh::default()
    };
    for eye in [[0.0, -100.0, 5.0], [0.0, 100.0, 5.0]] {
        let view = camera(eye, [0.0, 0.0, 5.0]);
        let edges = visible_edges(&[&square], &view, SIZE, &Settings::default());
        assert_eq!(edges.lines.len(), 1, "{edges:?}");
        let line = &edges.lines[0];
        assert!(line.kind == Kind::Border && closed(line) && line.pixels.len() == 5, "{line:?}");
    }
    // Nothing to see: no mesh, an empty mesh, a camera without a direction.
    let none = camera([0.0, -100.0, 5.0], [0.0, 0.0, 5.0]);
    assert_eq!(visible_edges(&[], &none, SIZE, &Settings::default()), Edges::default());
    let empty = TriMesh::default();
    assert_eq!(visible_edges(&[&empty], &none, SIZE, &Settings::default()), Edges::default());
    let blind = camera([1.0; 3], [1.0; 3]);
    assert_eq!(visible_edges(&[&square], &blind, SIZE, &Settings::default()), Edges::default());
    // Indices outside the mesh are triangles without area, not a panic.
    let broken = TriMesh { indices: vec![0, 1, 9, 0, 2, 3], ..square };
    let edges = visible_edges(&[&broken], &none, SIZE, &Settings::default());
    assert_eq!(edges.lines.len(), 1, "the one whole triangle: {edges:?}");
}
