//! AG-PR-01: the finish of a printed surface from the normals of a mesh.
//! Expected areas and step widths are derived by hand next to the
//! assertions; bodies are written out face by face, counter-clockwise from
//! outside, with vertices of their own per face as the kernel gives them.

use super::{Finish, MOST_STARTS, Printing, Surface};
use crate::mesh::TriMesh;
use crate::project::{FaceRule, Faces, PrintPose};

type P = [f32; 3];

/// A body from flat, convex faces.
fn solid(faces: &[Vec<P>]) -> TriMesh {
    let mut mesh = TriMesh::default();
    for face in faces {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(face);
        mesh.normals.extend(vec![[0.0, 0.0, 1.0]; face.len()]);
        for k in 1..face.len() as u32 - 1 {
            mesh.indices.extend([base, base + k, base + k + 1]);
        }
    }
    mesh
}

fn joined(parts: &[TriMesh]) -> TriMesh {
    let mut all = TriMesh::default();
    for part in parts {
        let base = all.positions.len() as u32;
        all.positions.extend(&part.positions);
        all.normals.extend(&part.normals);
        all.indices.extend(part.indices.iter().map(|i| i + base));
    }
    all
}

fn block(lo: P, hi: P) -> TriMesh {
    let p =
        |x: usize, y: usize, z: usize| [[lo[0], hi[0]][x], [lo[1], hi[1]][y], [lo[2], hi[2]][z]];
    solid(&[
        vec![p(0, 0, 1), p(1, 0, 1), p(1, 1, 1), p(0, 1, 1)],
        vec![p(0, 0, 0), p(0, 1, 0), p(1, 1, 0), p(1, 0, 0)],
        vec![p(1, 0, 0), p(1, 1, 0), p(1, 1, 1), p(1, 0, 1)],
        vec![p(0, 0, 0), p(0, 0, 1), p(0, 1, 1), p(0, 1, 0)],
        vec![p(0, 1, 0), p(0, 1, 1), p(1, 1, 1), p(1, 1, 0)],
        vec![p(0, 0, 0), p(1, 0, 0), p(1, 0, 1), p(0, 0, 1)],
    ])
}

/// A ramp on the bed: `l` long in x, `w` wide in y, rising to `h` at x = l.
fn ramp(l: f32, h: f32, w: f32) -> TriMesh {
    let (a, b, c) = ([0.0, 0.0, 0.0], [l, 0.0, 0.0], [l, 0.0, h]);
    let (a1, b1, c1) = ([0.0, w, 0.0], [l, w, 0.0], [l, w, h]);
    solid(&[
        vec![a, a1, b1, b],
        vec![b, b1, c1, c],
        vec![a, c, c1, a1],
        vec![a, b, c],
        vec![a1, c1, b1],
    ])
}

/// The ramp upside down: it stands on the edge x = 0, its level face is on
/// top and the slope looks down.
fn wedge_on_its_edge(l: f32, h: f32, w: f32) -> TriMesh {
    let (p, q, r) = ([0.0, 0.0, 0.0], [l, 0.0, h], [0.0, 0.0, h]);
    let (p1, q1, r1) = ([0.0, w, 0.0], [l, w, h], [0.0, w, h]);
    solid(&[
        vec![p, r, r1, p1],
        vec![r, q, q1, r1],
        vec![p, p1, q1, q],
        vec![p, q, r],
        vec![p1, r1, q1],
    ])
}

fn octahedron(c: P, r: f32) -> TriMesh {
    let at = |x: f32, y: f32, z: f32| [c[0] + x, c[1] + y, c[2] + z];
    let (top, bottom) = (at(0.0, 0.0, r), at(0.0, 0.0, -r));
    let (x, y, x1, y1) = (at(r, 0.0, 0.0), at(0.0, r, 0.0), at(-r, 0.0, 0.0), at(0.0, -r, 0.0));
    solid(&[
        vec![x, y, top],
        vec![y, x1, top],
        vec![x1, y1, top],
        vec![y1, x, top],
        vec![y, x, bottom],
        vec![x1, y, bottom],
        vec![y1, x1, bottom],
        vec![x, y1, bottom],
    ])
}

/// A prism along y (0 to `w`) over a square standing on its corner: the
/// lowest edge is at x = `c`, z = `z0`, the sides are `r·√2` long.
fn diamond(c: f32, z0: f32, r: f32, w: f32) -> TriMesh {
    let (b0, b1) = ([c, 0.0, z0], [c, w, z0]);
    let (r0, r1) = ([c + r, 0.0, z0 + r], [c + r, w, z0 + r]);
    let (t0, t1) = ([c, 0.0, z0 + 2.0 * r], [c, w, z0 + 2.0 * r]);
    let (l0, l1) = ([c - r, 0.0, z0 + r], [c - r, w, z0 + r]);
    solid(&[
        vec![b0, b1, r1, r0],
        vec![r0, r1, t1, t0],
        vec![t0, t1, l1, l0],
        vec![l0, l1, b1, b0],
        vec![b0, r0, t0, l0],
        vec![b1, l1, t1, r1],
    ])
}

/// A block of 30 mm with a pocket of 10 x 10 mm from z = 10 to the top.
fn cup() -> TriMesh {
    let z = |points: [[f32; 2]; 4], z: f32| points.map(|[x, y]| [x, y, z]).to_vec();
    let outer = block([0.0; 3], [30.0; 3]);
    // The outer block without its top (its first face, two triangles).
    let shell = TriMesh { indices: outer.indices[6..].to_vec(), ..outer };
    let inside = solid(&[
        z([[0.0, 0.0], [30.0, 0.0], [20.0, 10.0], [10.0, 10.0]], 30.0),
        z([[30.0, 0.0], [30.0, 30.0], [20.0, 20.0], [20.0, 10.0]], 30.0),
        z([[30.0, 30.0], [0.0, 30.0], [10.0, 20.0], [20.0, 20.0]], 30.0),
        z([[0.0, 30.0], [0.0, 0.0], [10.0, 10.0], [10.0, 20.0]], 30.0),
        z([[10.0, 10.0], [20.0, 10.0], [20.0, 20.0], [10.0, 20.0]], 10.0),
        vec![[10.0, 10.0, 10.0], [10.0, 10.0, 30.0], [20.0, 10.0, 30.0], [20.0, 10.0, 10.0]],
        vec![[10.0, 20.0, 10.0], [20.0, 20.0, 10.0], [20.0, 20.0, 30.0], [10.0, 20.0, 30.0]],
        vec![[10.0, 10.0, 10.0], [10.0, 20.0, 10.0], [10.0, 20.0, 30.0], [10.0, 10.0, 30.0]],
        vec![[20.0, 10.0, 10.0], [20.0, 10.0, 30.0], [20.0, 20.0, 30.0], [20.0, 20.0, 10.0]],
    ]);
    joined(&[shell, inside])
}

fn near(actual: f64, expected: f64, what: &str) {
    assert!(
        (actual - expected).abs() <= 1e-3 * expected.abs().max(1.0),
        "{what}: {actual} ≠ {expected}"
    );
}

fn areas(surface: &Surface, [bed, top, wall, stepped, overhang]: [f64; 5]) {
    near(surface.bed, bed, "bed");
    near(surface.top, top, "top");
    near(surface.wall, wall, "wall");
    near(surface.stepped, stepped, "stepped");
    near(surface.overhang, overhang, "overhang");
}

#[test]
fn ag_pr_01_a_cube_has_a_bed_face_a_top_and_four_walls() {
    let found = block([0.0; 3], [40.0; 3]).print_surfaces(Printing::default(), None);
    areas(&found.surface, [1600.0, 1600.0, 6400.0, 0.0, 0.0]);
    near(found.surface.total(), 9600.0, "total");
    assert_eq!(found.finish.len(), 12);
    assert_eq!(found.finish[0], Finish::Top);
    assert_eq!(found.finish[2], Finish::Bed);
    assert!(found.finish[4..].iter().all(|&finish| finish == Finish::Wall));
    assert_eq!(found.visible, None, "no faces were named");
    assert_eq!(found.surface.widest_step, None);
    // 40 mm in layers of 0.2 mm.
    near(found.height_mm, 40.0, "height");
    assert_eq!(found.layers, 200);
    assert_eq!(found.contact_mm, [40.0, 40.0]);
    assert!(found.starts.is_empty());
    // Where the cube stands does not matter: its lowest point is the bed.
    let lifted = block([5.0, 5.0, 7.0], [45.0, 45.0, 47.0]);
    let again = lifted.print_surfaces(Printing::default(), None);
    assert_eq!(again.finish, found.finish);
    assert_eq!(again.layers, 200);
}

/// One layer stands back from the one below by layer / tan(slope).
#[test]
fn ag_pr_01_a_shallow_slope_is_stepped_a_steep_one_is_a_wall() {
    let rising = |deg: f64| ramp(100.0, (100.0 * deg.to_radians().tan()) as f32, 20.0);
    let slope_area = |deg: f64| 20.0 * 100.0 / deg.to_radians().cos();

    // 10°: 0.2 / tan 10° = 1.134 mm wide terraces.
    let found = rising(10.0).print_surfaces(Printing::default(), None);
    near(found.surface.stepped, slope_area(10.0), "the slope of 10°");
    let step = found.surface.widest_step.expect("steps");
    near(step.width_mm, 1.1343, "step width at 10°");
    near(step.slope_deg, 10.0, "slope");
    assert_eq!(found.finish[step.triangle as usize], Finish::Stepped);
    near(found.surface.bed, 2000.0, "bed");
    // Back wall and the two sides: 20·h + 2·(100·h/2) = 120·h.
    near(found.surface.wall, 120.0 * 100.0 * 10.0_f64.to_radians().tan(), "walls");

    // 20°: 0.549 mm, wider than a 0.4 mm line. 30°: 0.346 mm, a wall.
    let found = rising(20.0).print_surfaces(Printing::default(), None);
    near(found.surface.stepped, slope_area(20.0), "the slope of 20°");
    near(found.surface.widest_step.expect("steps").width_mm, 0.5495, "step width at 20°");
    let found = rising(30.0).print_surfaces(Printing::default(), None);
    areas(&found.surface, [2000.0, 0.0, slope_area(30.0) + 120.0 * 57.735, 0.0, 0.0]);
    assert_eq!(found.surface.widest_step, None);

    // Thinner layers make narrower steps: 0.1 / tan 20° = 0.275 mm.
    let fine = Printing { layer_mm: 0.1, ..Printing::default() };
    let found = rising(20.0).print_surfaces(fine, None);
    near(found.surface.stepped, 0.0, "20° in layers of 0.1 mm");
    assert_eq!(found.layers, 364, "36.397 mm in layers of 0.1 mm");
    // And a stricter limit calls more of it stepped.
    let strict = Printing { step_mm: 0.3, ..Printing::default() };
    near(rising(30.0).print_surfaces(strict, None).surface.stepped, slope_area(30.0), "30°");
}

/// A face that looks down needs support if it is flatter than the limit;
/// at exactly the limit it does not.
#[test]
fn ag_pr_01_a_face_that_looks_down_flatter_than_the_limit_is_an_overhang() {
    let under = |h: f32| wedge_on_its_edge(30.0, h, 10.0);
    let underside = |h: f64| 10.0 * (900.0 + h * h).sqrt();

    // 30 long and 17.32 high: 30° from the horizontal.
    let found = under(17.320_508).print_surfaces(Printing::default(), None);
    near(found.surface.overhang, underside(17.320_508), "underside at 30°");
    near(found.surface.top, 300.0, "top");
    // It stands on an edge: nothing lies on the bed.
    near(found.surface.bed, 0.0, "bed");
    assert_eq!(found.contact_mm, [0.0, 0.0]);
    assert!(found.starts.is_empty(), "the edge is on the bed");

    // 45° exactly prints without support; so does 60°.
    for h in [30.0, 51.961_52] {
        let found = under(h).print_surfaces(Printing::default(), None);
        near(found.surface.overhang, 0.0, "no overhang");
    }
    // With a limit of 65° the 60° underside needs support as well.
    let careful = Printing { overhang_deg: 65.0, ..Printing::default() };
    let found = under(51.961_52).print_surfaces(careful, None);
    near(found.surface.overhang, underside(51.961_52), "underside at 60°");
    // A level underside in the air is an overhang, not a bed face.
    let table =
        joined(&[block([0.0; 3], [5.0, 5.0, 20.0]), block([0.0, 0.0, 20.0], [30.0, 5.0, 25.0])]);
    let found = table.print_surfaces(Printing::default(), None);
    near(found.surface.bed, 25.0, "the foot");
    near(found.surface.overhang, 150.0, "the underside of the plate, with what the foot covers");
}

/// The tip of a body that hangs down is steep, so no overhang by area,
/// but printing would begin there in the air.
#[test]
fn ag_pr_01_starts_are_the_lowest_points_that_are_not_on_the_bed() {
    let tower = block([0.0; 3], [10.0, 10.0, 30.0]);
    let hanging = octahedron([30.0, 5.0, 13.0], 8.0);
    let edge = diamond(60.0, 9.0, 6.0, 12.0);
    let mesh = joined(&[tower, hanging, edge]);
    let found = mesh.print_surfaces(Printing::default(), None);
    near(found.surface.overhang, 0.0, "all faces are at 45° or steeper");
    // The lowest first: the tip at z = 5, then the edge at z = 9.
    let places: Vec<[f32; 3]> = found.starts.iter().map(|&v| mesh.positions[v as usize]).collect();
    assert_eq!(places.len(), 2, "{places:?}");
    assert_eq!(places[0], [30.0, 5.0, 5.0]);
    assert_eq!((places[1][0], places[1][2]), (60.0, 9.0));

    // On the bed the same bodies begin on the bed.
    let standing = joined(&[octahedron([30.0, 5.0, 8.0], 8.0), diamond(60.0, 0.0, 6.0, 12.0)]);
    assert!(standing.print_surfaces(Printing::default(), None).starts.is_empty());

    // The floor of a pocket is a lowest place of the surface, but there is
    // air above it, not the body.
    let found = cup().print_surfaces(Printing::default(), None);
    assert!(found.starts.is_empty(), "{:?}", found.starts);
    // Bed 30², top the rim 30² − 10² and the floor 10², walls 4·30² + 4·10·20.
    areas(&found.surface, [900.0, 900.0, 4400.0, 0.0, 0.0]);
}

/// The faces that are seen are reported on their own, and where a place is
/// given it is where the model has it, not where the print pose puts it.
#[test]
fn ag_pr_01_visible_faces_are_reported_on_their_own_in_any_pose() {
    let model = ramp(100.0, 17.632_698, 20.0);
    let slope = 20.0 * 100.0 / 10.0_f64.to_radians().cos();
    // The slope looks up and towards −x.
    let faces = Faces {
        visible: vec![FaceRule { facing: Some([0.0, 0.0, 1.0]), within_deg: 30.0, bounds: None }],
        hidden: Vec::new(),
    };
    let mask = faces.mask(&model).expect("faces are declared");
    assert_eq!(mask, [false, false, false, false, true, true, false, false]);

    let found = model.print_surfaces(Printing::default(), Some(&mask));
    let seen = found.visible.expect("visible faces");
    areas(&seen, [0.0, 0.0, 0.0, slope, 0.0]);
    near(seen.widest_step.expect("steps").width_mm, 1.1343, "steps on the visible slope");

    // Turned by 10° about y the slope is level: a top, no steps.
    let pose = PrintPose { rotate: vec![([0.0, 1.0, 0.0], 10.0)], count: 1 };
    let found = pose.apply(&model).print_surfaces(Printing::default(), Some(&mask));
    areas(&found.visible.expect("visible faces"), [0.0, slope, 0.0, 0.0, 0.0]);
    near(found.surface.bed, 0.0, "it stands on an edge now");

    // The summary names places in the model: the middle of a slope triangle.
    let found = model.print_surfaces(Printing::default(), Some(&mask));
    let summary = found.summary(&model);
    assert_eq!(summary["layers"], 89, "17.633 mm in layers of 0.2 mm: {summary}");
    assert_eq!(summary["contact"]["size_mm"], serde_json::json!([100.0, 20.0]));
    near(summary["slender"].as_f64().expect("slender"), 17.6327 / 20.0, "height by shorter side");
    near(summary["visible"]["stepped_mm2"].as_f64().expect("area"), slope, "visible steps");
    near(summary["surface"]["bed_mm2"].as_f64().expect("area"), 2000.0, "bed");
    let at = &summary["visible"]["widest_step"]["at"];
    let z = at[2].as_f64().expect("z");
    let x = at[0].as_f64().expect("x");
    near(z, x * 10.0_f64.to_radians().tan(), "the place lies on the slope");
    assert_eq!(summary["starts"], serde_json::json!({"count": 0, "at": []}));
    assert_eq!(summary["surface"]["widest_step"], summary["visible"]["widest_step"]);
}

#[test]
fn ag_pr_01_empty_and_broken_meshes_are_measured_without_a_panic() {
    let found = TriMesh::default().print_surfaces(Printing::default(), None);
    assert_eq!(found.layers, 0);
    assert!(found.finish.is_empty() && found.starts.is_empty());
    let summary = found.summary(&TriMesh::default());
    assert_eq!(summary["slender"], serde_json::Value::Null);

    // An index beyond the vertices, a triangle without area, a short mask.
    let mut broken = block([0.0; 3], [10.0; 3]);
    broken.indices.extend([0, 1, 999, 3, 3, 3]);
    let found = broken.print_surfaces(Printing::default(), Some(&[true]));
    assert_eq!(found.finish.len(), 14);
    near(found.surface.total(), 600.0, "the cube");
    near(found.visible.expect("a mask was given").total(), 50.0, "one triangle of the top");
    let _ = found.summary(&broken);

    // Many starts: the summary names the lowest few, and counts all.
    let drops: Vec<TriMesh> =
        (0..8).map(|i| octahedron([10.0 * i as f32, 0.0, 6.0 + i as f32], 2.0)).collect();
    let mesh = joined(&[vec![block([0.0, 20.0, 0.0], [5.0, 25.0, 5.0])], drops].concat());
    let found = mesh.print_surfaces(Printing::default(), None);
    let summary = found.summary(&mesh);
    assert_eq!(summary["starts"]["count"], 8);
    assert_eq!(summary["starts"]["at"].as_array().map(Vec::len), Some(MOST_STARTS));
    assert_eq!(summary["starts"]["at"][0], serde_json::json!([0.0, 0.0, 4.0]));
}
