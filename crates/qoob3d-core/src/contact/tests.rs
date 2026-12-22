//! AG-KT-02: faces of a multi-colour object that lie against each other.

use super::contacts;
use crate::mesh::TriMesh;

type P = [f32; 3];

/// A block, its faces counter-clockwise from outside, two triangles each
/// in the order top, bottom, +x, -x, +y, -y.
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

/// Which faces (pairs of triangles) of a block lie against something.
fn faces(found: &[bool]) -> Vec<bool> {
    found.chunks(2).map(|pair| pair[0] && pair[1]).collect()
}

#[test]
fn ag_kt_02_a_block_on_another_lies_against_it_with_one_face() {
    // A base 10 x 10 x 2 and on it a cap 4 x 4 x 1, its bottom on the
    // base's top: the cap's bottom lies against the base, and the base's
    // top too, although the cap covers only a part of it: the middles of
    // its two triangles lie outside the cap.
    let base = block([0.0, 0.0, 0.0], [10.0, 10.0, 2.0]);
    let cap = block([3.0, 3.0, 2.0], [7.0, 7.0, 3.0]);
    let found = contacts(&[&base, &cap], 0.05);
    assert_eq!(faces(&found[1]), [false, true, false, false, false, false]);
    assert_eq!(faces(&found[0]), [false; 6]);
}

#[test]
fn ag_kt_02_an_insert_in_a_pocket_lies_against_it_on_five_sides() {
    // A pocket 4 x 4 x 1 deep in the top of a plate, its walls and floor
    // as faces of the plate, and the insert that fills it.
    let insert = block([3.0, 3.0, 1.0], [7.0, 7.0, 2.0]);
    let floor = block([3.0, 3.0, 0.0], [7.0, 7.0, 1.0]);
    let walls = [
        block([0.0, 0.0, 0.0], [3.0, 10.0, 2.0]),
        block([7.0, 0.0, 0.0], [10.0, 10.0, 2.0]),
        block([3.0, 0.0, 0.0], [7.0, 3.0, 2.0]),
        block([3.0, 7.0, 0.0], [7.0, 10.0, 2.0]),
    ];
    let mut meshes = vec![&insert, &floor];
    meshes.extend(walls.iter());
    let found = contacts(&meshes, 0.05);
    assert_eq!(faces(&found[0]), [false, true, true, true, true, true]);
    // The floor's top lies against the insert's bottom.
    assert!(faces(&found[1])[0]);

    // Lifted by 0.1 mm the insert no longer lies on the floor at 0.05 mm,
    // but at 0.2 mm it does.
    let lifted = block([3.0, 3.0, 1.1], [7.0, 7.0, 2.1]);
    meshes[0] = &lifted;
    assert!(!faces(&contacts(&meshes, 0.05)[0])[1]);
    assert!(faces(&contacts(&meshes, 0.2)[0])[1]);
}

#[test]
fn ag_kt_02_meshes_apart_lie_against_nothing() {
    let a = block([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    let b = block([5.0, 0.0, 0.0], [6.0, 1.0, 1.0]);
    let found = contacts(&[&a, &b], 0.05);
    assert!(found.iter().flatten().all(|&c| !c));
    assert_eq!(contacts(&[&a], 0.05), vec![vec![false; 12]]);
}

#[test]
fn ag_kt_02_a_skin_that_overlaps_its_host_is_the_surface_where_it_lies() {
    // A host 10 mm cube and a skin 0.8 mm deep over its top, overlapping
    // it as the slicer allows: the later mesh wins the shared volume. The
    // host's top lies under the skin's (same direction): no surface; the
    // skin's top is; the skin's bottom is inside the host.
    let host = block([0.0, 0.0, 0.0], [10.0, 10.0, 10.0]);
    let skin = block([0.0, 0.0, 9.2], [10.0, 10.0, 10.0]);
    let found = contacts(&[&host, &skin], 0.05);
    assert_eq!(faces(&found[0]), [true, false, false, false, false, false]);
    assert_eq!(faces(&found[1]), [false, true, false, false, false, false]);
    // Listed the other way round the host keeps its top.
    let found = contacts(&[&skin, &host], 0.05);
    assert!(!faces(&found[1])[0]);
    assert!(faces(&found[0])[0]);
}

#[test]
fn ag_kt_02_gear_that_sinks_into_the_deck_stands_inside_it() {
    // A bollard 2 x 2 x 3 that sinks 0.3 mm into a deck: its bottom is
    // inside the deck, its sides and top are surface.
    let deck = block([0.0, 0.0, 0.0], [10.0, 10.0, 2.0]);
    let bollard = block([4.0, 4.0, 1.7], [6.0, 6.0, 4.7]);
    let found = contacts(&[&deck, &bollard], 0.05);
    assert_eq!(faces(&found[1]), [false, true, false, false, false, false]);
    assert_eq!(faces(&found[0]), [false; 6]);
}

#[test]
fn ag_kt_02_an_open_mesh_hides_nothing_inside_it() {
    // A box without its top is no solid: what lies in it is not inside.
    let mut open = block([0.0, 0.0, 0.0], [10.0, 10.0, 10.0]);
    open.indices.drain(0..6);
    let inner = block([4.0, 4.0, 4.0], [6.0, 6.0, 6.0]);
    let found = contacts(&[&open, &inner], 0.05);
    assert_eq!(faces(&found[1]), [false; 6]);
}
