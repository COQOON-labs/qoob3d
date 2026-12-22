//! AG-SC-39: wall thickness by rays into the body. Expected values are
//! derived by hand next to the assertions.

use std::f64::consts::PI;

use super::Measure;
use crate::mesh::{ShapeMesh, TriMesh};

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
        mesh.normals.extend([[0.0, 0.0, 1.0]; 4]);
        mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    mesh
}

/// Both meshes as one (two bodies).
fn both(a: &TriMesh, b: &TriMesh) -> TriMesh {
    let (a, b) = (
        ShapeMesh { faces: a.clone(), ..ShapeMesh::default() },
        ShapeMesh { faces: b.clone(), ..ShapeMesh::default() },
    );
    ShapeMesh::merge([&a, &b]).faces
}

/// A rod along z from 0 to `h`: a prism over the regular `n`-gon with
/// circumradius `r`.
fn rod(n: u32, r: f64, h: f64) -> TriMesh {
    let ring = |z: f64| -> Vec<[f32; 3]> {
        (0..n)
            .map(|i| {
                let a = 2.0 * PI * f64::from(i) / f64::from(n);
                [(r * a.cos()) as f32, (r * a.sin()) as f32, z as f32]
            })
            .collect()
    };
    let mut mesh = TriMesh { positions: ring(0.0), ..TriMesh::default() };
    mesh.positions.extend(ring(h));
    mesh.positions.extend([[0.0, 0.0, 0.0], [0.0, 0.0, h as f32]]);
    let (bottom, top) = (2 * n, 2 * n + 1);
    for i in 0..n {
        let j = (i + 1) % n;
        mesh.indices.extend([i, j, n + j, i, n + j, n + i]);
        mesh.indices.extend([bottom, j, i, top, n + i, n + j]);
    }
    mesh.normals = vec![[0.0, 0.0, 1.0]; mesh.positions.len()];
    mesh
}

fn near(actual: f64, expected: f64, tolerance: f64, what: &str) {
    assert!((actual - expected).abs() <= tolerance, "{what}: got {actual}, expected {expected}");
}

#[test]
fn ag_sc_39_a_plate_thinner_than_the_limit_is_thin_on_both_faces() {
    // A plate 10 x 20 x 0.3: behind each of its two large faces are 0.3 mm.
    let plate = block([0.0; 3], [10.0, 20.0, 0.3]);
    let thin = plate.thin_walls(0.4);
    // 2 faces of 10 · 20 = 200 mm².
    near(thin.area_mm2, 400.0, 1e-6, "thin area");
    let (wall, at) = thin.thinnest.expect("a closed body");
    near(wall, 0.3, 1e-6, "thinnest wall");
    assert!((0.0..=10.0).contains(&at[0]) && (0.0..=20.0).contains(&at[1]), "{at:?}");
    assert_eq!(thin.triangles, [0, 1, 2, 3], "the triangles of the two large faces");
    let bounds = thin.bounds.expect("thin places have a box");
    assert!(bounds.min[2] == 0.0 && (bounds.max[2] - 0.3).abs() < 1e-6, "{bounds:?}");
    assert!(bounds.min[0] > 0.0 && bounds.max[0] < 10.0 && bounds.max[1] < 20.0, "{bounds:?}");
}

#[test]
fn ag_sc_39_a_wall_of_exactly_the_limit_is_not_thin() {
    let plate = block([0.0; 3], [10.0, 20.0, 0.3]);
    let thin = plate.thin_walls(0.3);
    assert_eq!(thin.area_mm2, 0.0);
    assert!(thin.triangles.is_empty() && thin.bounds.is_none());
    near(thin.thinnest.expect("measured").0, 0.3, 1e-6, "thinnest wall");
    // A cube of 10 mm has no wall below 10.
    let cube = block([0.0; 3], [10.0; 3]).thin_walls(0.4);
    assert_eq!((cube.area_mm2, cube.triangles.len()), (0.0, 0));
    near(cube.thinnest.expect("measured").0, 10.0, 1e-6, "wall of the cube");
}

#[test]
fn ag_sc_39_only_the_fin_on_a_block_is_thin() {
    // A fin 0.2 x 10 x 5 stands on a block of 10 mm: two bodies that touch.
    let block_10 = block([0.0; 3], [10.0; 3]);
    let fin = block([4.9, 0.0, 10.0], [5.1, 10.0, 15.0]);
    let thin = both(&block_10, &fin).thin_walls(0.4);
    // The two large faces of the fin: 2 · 10 · 5 = 100 mm².
    near(thin.area_mm2, 100.0, 1e-4, "thin area");
    let (wall, at) = thin.thinnest.expect("closed bodies");
    near(wall, 0.2, 1e-5, "the fin is 0.2 mm thick");
    assert!(at[2] > 10.0, "measured on the fin: {at:?}");
    // The block has 12 triangles; the fin's faces +x and -x come third and fourth.
    assert_eq!(thin.triangles, [16, 17, 18, 19]);
    let bounds = thin.bounds.expect("the fin");
    assert!(bounds.min[2] > 10.0 && bounds.min[0] > 4.8 && bounds.max[0] < 5.2, "{bounds:?}");
}

#[test]
fn ag_sc_39_a_thin_rod_is_thin_all_around() {
    // A mast of 0.3 mm diameter, 20 long, as a prism with 24 sides: a ray
    // from a side runs to the opposite, parallel side, two apothems away.
    let (n, r, h) = (24u32, 0.15, 20.0);
    let thin = rod(n, r, h).thin_walls(0.4);
    let apothem = r * (PI / f64::from(n)).cos();
    near(thin.thinnest.expect("closed").0, 2.0 * apothem, 1e-6, "across the rod");
    // All sides: n · (side length 2 r sin(π/n)) · h; the caps are 20 mm deep.
    let sides = f64::from(n) * 2.0 * r * (PI / f64::from(n)).sin() * h;
    near(thin.area_mm2, sides, 1e-6, "thin area");
    assert_eq!(thin.triangles.len(), 2 * n as usize, "two triangles per side, no cap");
    // A rod of 1 mm is not thin.
    assert!(rod(n, 0.5, h).thin_walls(0.4).triangles.is_empty());
}

#[test]
fn ag_sc_39_a_surface_that_is_not_closed_has_no_wall() {
    let mut open = block([0.0; 3], [10.0, 10.0, 0.1]);
    // Only the top face is left: nothing behind it.
    open.indices.truncate(6);
    let thin = open.thin_walls(0.4);
    assert_eq!(thin.thinnest, None);
    assert!(thin.triangles.is_empty() && thin.area_mm2 == 0.0);
    assert_eq!(TriMesh::default().thin_walls(0.4), super::ThinWalls::default());
    // Indices outside the mesh and triangles without area are skipped.
    let broken = TriMesh {
        positions: vec![[0.0; 3], [1.0, 0.0, 0.0]],
        normals: vec![[0.0, 0.0, 1.0]; 2],
        indices: vec![0, 1, 7, 0, 0, 1],
        face_ids: Vec::new(),
    };
    assert_eq!(broken.thin_walls(0.4), super::ThinWalls::default());
}

#[test]
fn ag_sc_39_many_triangles_are_measured_like_few() {
    // 20 x 20 thin plates in a grid, 4 800 triangles: every plate measures
    // 0.25 mm, whichever branch of the hierarchy holds it.
    let mut all = ShapeMesh::default();
    for i in 0..20u8 {
        for j in 0..20u8 {
            let (x, y) = (f32::from(i) * 3.0, f32::from(j) * 3.0);
            let plate = block([x, y, 0.0], [x + 2.0, y + 2.0, 0.25]);
            all = ShapeMesh::merge([&all, &ShapeMesh { faces: plate, ..ShapeMesh::default() }]);
        }
    }
    let thin = all.faces.thin_walls(0.4);
    // 400 plates, two faces of 2 · 2 = 4 mm² each.
    near(thin.area_mm2, 3200.0, 1e-3, "thin area");
    assert_eq!(thin.triangles.len(), 1600);
    near(thin.thinnest.expect("closed").0, 0.25, 1e-6, "thinnest wall");
}

#[test]
fn ag_sc_40_thin_places_are_what_belongs_together() {
    // Two fins of 10 x 5 on a block: 0.3 mm thick at x = 30, 0.2 mm at x = 5.
    let base = block([0.0; 3], [40.0, 10.0, 10.0]);
    let thicker = block([29.85, 0.0, 10.0], [30.15, 10.0, 15.0]);
    let thinner = block([4.9, 0.0, 10.0], [5.1, 10.0, 15.0]);
    let thin = both(&both(&base, &thicker), &thinner).thin_walls(0.4);
    near(thin.area_mm2, 200.0, 1e-4, "both faces of both fins");
    // Each fin is one place, its two faces together; the thinner one first.
    assert_eq!(thin.places.len(), 2, "{:?}", thin.places);
    for (place, wall, x) in [(&thin.places[0], 0.2, 5.0), (&thin.places[1], 0.3, 30.0)] {
        near(place.thinnest.0, wall, 1e-5, "the wall of the fin");
        near(place.area_mm2, 100.0, 1e-4, "both faces of one fin");
        let (min, max) = (place.bounds.min, place.bounds.max);
        assert!(f64::from(min[0]) > x - 0.2 && f64::from(max[0]) < x + 0.2, "{place:?}");
        assert!(min[2] > 10.0 && (place.thinnest.1[0] - x).abs() < 0.2, "{place:?}");
    }
    let all = thin.bounds.expect("thin places");
    assert!(all.min[0] < 5.2 && all.max[0] > 29.8, "the box around both: {all:?}");

    // A rod is thin all around: one place.
    let mast = rod(24, 0.15, 20.0).thin_walls(0.4);
    assert_eq!(mast.places.len(), 1);
    near(mast.places[0].area_mm2, mast.area_mm2, 1e-9, "all of it");
    // Nothing thin, no place.
    assert!(block([0.0; 3], [10.0; 3]).thin_walls(0.4).places.is_empty());
}

/// A wedge along y from 0 to 10: bottom z = 0, slope z = x tan 30° up to
/// x = 20, in strips that are narrow near its sharp edge (x = 0).
fn wedge() -> TriMesh {
    let slope = (PI / 6.0).tan();
    let xs = [0.0f64, 0.2, 0.4, 0.6, 1.0, 20.0];
    let p = |x: f64, y: f64, z: f64| [x as f32, y as f32, z as f32];
    let mut quads = Vec::new();
    for pair in xs.windows(2) {
        let (x0, x1) = (pair[0], pair[1]);
        // Bottom, seen from below, and the slope, seen from above.
        quads.push([p(x0, 0.0, 0.0), p(x0, 10.0, 0.0), p(x1, 10.0, 0.0), p(x1, 0.0, 0.0)]);
        let (z0, z1) = (x0 * slope, x1 * slope);
        quads.push([p(x0, 0.0, z0), p(x1, 0.0, z1), p(x1, 10.0, z1), p(x0, 10.0, z0)]);
    }
    let top = 20.0 * slope;
    quads.push([p(20.0, 0.0, 0.0), p(20.0, 10.0, 0.0), p(20.0, 10.0, top), p(20.0, 0.0, top)]);
    let mut mesh = TriMesh::default();
    for quad in quads {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(quad);
        mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    // The two triangular ends.
    let base = mesh.positions.len() as u32;
    mesh.positions.extend([p(0.0, 0.0, 0.0), p(20.0, 0.0, 0.0), p(20.0, 0.0, top)]);
    mesh.positions.extend([p(0.0, 10.0, 0.0), p(20.0, 10.0, top), p(20.0, 10.0, 0.0)]);
    mesh.indices.extend(base..base + 6);
    mesh.normals = vec![[0.0, 0.0, 1.0]; mesh.positions.len()];
    mesh
}

#[test]
fn ag_sc_40_the_strip_beside_a_sharp_edge_is_not_measured() {
    // Behind the bottom at x are x tan 30° = 0.577 x of material: thin
    // (below 0.4) for x < 0.693, which a printer rounds off anyway.
    let all = wedge().thin_walls(0.4);
    assert!(all.area_mm2 > 0.0 && !all.places.is_empty(), "the tip is thin: {all:?}");
    assert!(all.thinnest.expect("closed").0 < 0.1, "{:?}", all.thinnest);
    let reach = all.bounds.expect("thin").max[0];
    assert!((0.5..0.7).contains(&reach), "thin up to x = 0.693: {reach}");

    // A strip of 1 mm beside the edge covers all of that: nothing is thin,
    // and the thinnest wall measured is the one 1 mm from the edge, 0.577.
    let none = wedge().thin_walls_with(0.4, Measure { edge_mm: 1.0 });
    assert_eq!((none.area_mm2, none.triangles.len(), none.places.len()), (0.0, 0, 0));
    assert!(none.bounds.is_none());
    let least = none.thinnest.expect("measured beyond the strip").0;
    assert!(least >= 0.577 - 1e-6, "{least}");

    // A strip of 0.5 mm leaves what is thin behind it. The strip is measured
    // along the face a point lies on: 0.5 mm up the slope are x = 0.5 cos 30°.
    let some = wedge().thin_walls_with(0.4, Measure { edge_mm: 0.5 });
    assert!(
        some.area_mm2 > 0.0 && some.area_mm2 < all.area_mm2,
        "{} of {}",
        some.area_mm2,
        all.area_mm2
    );
    let bounds = some.bounds.expect("thin");
    let first = 0.5 * (PI / 6.0).cos();
    assert!(f64::from(bounds.min[0]) >= first - 1e-6 && bounds.max[0] < 0.7, "{bounds:?}");
    let least = some.thinnest.expect("measured").0;
    assert!(least >= 0.5 * (PI / 6.0).tan() - 1e-6, "{least}");
}

#[test]
fn ag_sc_40_a_wall_with_parallel_faces_is_measured_whatever_the_strip() {
    let strip = Measure { edge_mm: 5.0 };
    // The plate of AG-SC-39: 2 faces of 200 mm², 0.3 mm apart.
    let plate = block([0.0; 3], [10.0, 20.0, 0.3]);
    assert_eq!(plate.thin_walls_with(0.4, strip), plate.thin_walls(0.4));
    near(plate.thin_walls_with(0.4, strip).area_mm2, 400.0, 1e-6, "thin area");
    // The fin on a block and the rod as well.
    let fin = both(&block([0.0; 3], [10.0; 3]), &block([4.9, 0.0, 10.0], [5.1, 10.0, 15.0]));
    near(fin.thin_walls_with(0.4, strip).area_mm2, 100.0, 1e-4, "the fin");
    let mast = rod(24, 0.15, 20.0);
    near(mast.thin_walls_with(0.4, strip).area_mm2, mast.thin_walls(0.4).area_mm2, 1e-9, "the rod");
    // No strip is the same as none given.
    assert_eq!(wedge().thin_walls_with(0.4, Measure::default()), wedge().thin_walls(0.4));
}

#[test]
fn marked_triangles_get_vertices_and_a_colour_of_their_own() {
    let cube = ShapeMesh { faces: block([0.0; 3], [1.0; 3]), ..ShapeMesh::default() };
    let marked = cube.clone().with_marked(&[1, 99], [255, 0, 0]);
    assert_eq!(marked.faces.indices.len(), cube.faces.indices.len());
    assert_eq!(marked.faces.positions.len(), cube.faces.positions.len() + 3);
    assert_eq!(marked.faces.normals.len(), marked.faces.positions.len());
    assert_eq!(marked.faces.indices[3..6], [24, 25, 26], "triangle 1 uses the new vertices");
    assert_eq!(marked.faces.indices[..3], cube.faces.indices[..3], "triangle 0 is untouched");
    let corners = |m: &ShapeMesh, t: usize| -> Vec<[f32; 3]> {
        m.faces.indices[3 * t..3 * t + 3].iter().map(|&i| m.faces.positions[i as usize]).collect()
    };
    assert_eq!(corners(&marked, 1), corners(&cube, 1), "the triangle stays where it is");
    assert_eq!(marked.tints.len(), 1);
    assert_eq!(
        (marked.tints[0].vertices.clone(), marked.tints[0].color),
        (24..27, [255, 0, 0, 255])
    );
    assert!(cube.clone().with_marked(&[], [255, 0, 0]).tints.is_empty());
}
