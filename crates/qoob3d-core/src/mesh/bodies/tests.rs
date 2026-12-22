//! AG-MC-29: the bodies of a mesh. Volumes and centres are derived by hand
//! next to the assertions.

use crate::mesh::TriMesh;

type P = [f32; 3];

/// A block, its faces counter-clockwise from outside, with vertices of
/// their own per face as the kernel gives them.
fn block(lo: P, hi: P) -> TriMesh {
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
    for face in faces {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(face);
        mesh.normals.extend([[0.0, 0.0, 1.0]; 4]);
        mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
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

/// The same body inside out.
fn flipped(mut mesh: TriMesh) -> TriMesh {
    for triangle in mesh.indices.as_chunks_mut::<3>().0 {
        triangle.swap(1, 2);
    }
    mesh
}

fn close(found: f64, expected: f64) -> bool {
    (found - expected).abs() < 1e-3
}

#[test]
fn ag_mc_29_one_block_is_one_closed_body() {
    let bodies = block([10.0, 20.0, 30.0], [14.0, 25.0, 36.0]).bodies();
    let [body] = &bodies[..] else { panic!("one body, got {}", bodies.len()) };
    assert_eq!(body.triangles, 12);
    assert!(close(body.volume_mm3, 4.0 * 5.0 * 6.0), "{body:?}");
    assert!(close(body.area_mm2, 2.0 * (20.0 + 24.0 + 30.0)), "{body:?}");
    assert_eq!(body.bounds, [[10.0, 20.0, 30.0], [14.0, 25.0, 36.0]]);
    assert_eq!(body.size(), [4.0, 5.0, 6.0]);
    assert!(body.center.iter().zip([12.0, 22.5, 33.0]).all(|(c, e)| close(*c, e)), "{body:?}");
    assert!(body.closed && !body.is_void());
}

#[test]
fn ag_mc_29_bodies_that_do_not_share_an_edge_are_listed_apart_the_largest_first() {
    // A mast, a box that floats 2 mm above it, and a box that only touches
    // the mast's side face (no shared edge: a slicer sees two shells).
    let mast = block([0.0, 0.0, 0.0], [10.0, 10.0, 50.0]);
    let floating = block([2.0, 2.0, 52.0], [8.0, 8.0, 56.0]);
    let touching = block([10.0, 3.0, 20.0], [12.0, 7.0, 22.0]);
    let bodies = joined(&[touching, mast, floating]).bodies();
    let volumes: Vec<f64> = bodies.iter().map(|body| body.volume_mm3.round()).collect();
    assert_eq!(volumes, [5000.0, 144.0, 16.0]);
    assert!(bodies.iter().all(|body| body.closed && body.triangles == 12));
    assert!(bodies[1].center.iter().zip([5.0, 5.0, 54.0]).all(|(c, e)| close(*c, e)));
    // The boxes: 2 mm above the mast, and against its side.
    assert!(close(bodies[0].box_gap(&bodies[1]), 2.0));
    assert!(close(bodies[1].box_gap(&bodies[0]), 2.0));
    assert!(close(bodies[0].box_gap(&bodies[2]), 0.0));
    // Apart in two directions: 4 mm in x beside, 30 mm in z below.
    assert!(close(bodies[1].box_gap(&bodies[2]), (2.0_f64.powi(2) + 30.0_f64.powi(2)).sqrt()));
}

#[test]
fn ag_mc_29_blocks_that_share_a_face_or_an_edge_stay_two_closed_bodies() {
    // The four edges of the common face have four triangles each.
    let face = joined(&[block([0.0; 3], [4.0; 3]), block([4.0, 0.0, 0.0], [8.0, 4.0, 4.0])]);
    // One common edge, along y at x = 4, z = 4.
    let edge = joined(&[block([0.0; 3], [4.0; 3]), block([4.0, 0.0, 4.0], [8.0, 4.0, 8.0])]);
    for (touching, what) in [(face, "a face"), (edge, "an edge")] {
        let bodies = touching.bodies();
        assert_eq!(bodies.len(), 2, "{what}");
        for body in &bodies {
            assert!(body.closed && close(body.volume_mm3, 64.0), "{what}: {body:?}");
        }
        assert!(close(bodies[0].box_gap(&bodies[1]), 0.0), "{what}");
    }
}

#[test]
fn ag_mc_29_a_shell_inside_out_is_a_void() {
    let hollow =
        joined(&[block([0.0; 3], [10.0; 3]), flipped(block([2.0, 2.0, 2.0], [8.0, 8.0, 6.0]))]);
    let bodies = hollow.bodies();
    assert_eq!(bodies.len(), 2);
    assert!(close(bodies[0].volume_mm3, 1000.0) && !bodies[0].is_void());
    assert!(close(bodies[1].volume_mm3, -144.0) && bodies[1].is_void());
    assert!(bodies[1].center.iter().zip([5.0, 5.0, 4.0]).all(|(c, e)| close(*c, e)));
}

#[test]
fn ag_mc_29_an_open_shell_is_a_body_without_a_centre_of_volume() {
    // A block without its top: 10 triangles, open, the middle of its box.
    let mut open = block([0.0; 3], [4.0, 4.0, 10.0]);
    open.indices.drain(0..6);
    let bodies = open.bodies();
    assert_eq!(bodies.len(), 1);
    assert!(!bodies[0].closed);
    assert_eq!((bodies[0].triangles, bodies[0].center), (10, [2.0, 2.0, 5.0]));

    assert!(TriMesh::default().bodies().is_empty());
    // A collapsed triangle is left out, as in the exported file.
    let mut extra = block([0.0; 3], [1.0; 3]);
    extra.indices.extend([0, 0, 0]);
    assert_eq!(
        extra.bodies().iter().map(|body| (body.triangles, body.closed)).collect::<Vec<_>>(),
        [(12, true)]
    );
}
