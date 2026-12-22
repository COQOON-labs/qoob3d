use super::*;

/// A box from `lo` to `hi`, wound counter-clockwise seen from outside.
fn block(lo: [f32; 3], hi: [f32; 3]) -> TriMesh {
    let corner = |i: usize| -> [f32; 3] {
        std::array::from_fn(|k| if i >> k & 1 == 1 { hi[k] } else { lo[k] })
    };
    // Corners by their bits (x, y, z); every face counter-clockwise from outside.
    let faces =
        [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    let mut mesh = TriMesh::default();
    for quad in faces {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(quad.map(corner));
        mesh.normals.extend([[0.0; 3]; 4]);
        mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    mesh
}

/// A ramp: 40 long in x, 20 deep in y, 10 high at x = 0 and 0 at x = 40.
/// Its triangles: bottom (0, 1), back (2, 3), slope (4, 5), ends (6, 7).
fn ramp() -> TriMesh {
    let p = |x: f32, y: f32, z: f32| [x, y, z];
    let quads = [
        [p(0.0, 0.0, 0.0), p(0.0, 20.0, 0.0), p(40.0, 20.0, 0.0), p(40.0, 0.0, 0.0)],
        [p(0.0, 0.0, 0.0), p(0.0, 0.0, 10.0), p(0.0, 20.0, 10.0), p(0.0, 20.0, 0.0)],
        [p(0.0, 0.0, 10.0), p(40.0, 0.0, 0.0), p(40.0, 20.0, 0.0), p(0.0, 20.0, 10.0)],
    ];
    let mut mesh = TriMesh::default();
    for quad in quads {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(quad);
        mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    for (y, turned) in [(0.0, false), (20.0, true)] {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend([p(0.0, y, 0.0), p(40.0, y, 0.0), p(0.0, y, 10.0)]);
        mesh.indices.extend(if turned {
            [base, base + 2, base + 1]
        } else {
            [base, base + 1, base + 2]
        });
    }
    mesh.normals = vec![[0.0; 3]; mesh.positions.len()];
    mesh
}

const SLOPE_MM2: f64 = 824.621_125;

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

fn points(candidate: &Candidate, down: [f64; 3]) -> bool {
    (0..3).all(|k| (candidate.down[k] - down[k]).abs() < 1e-6)
}

fn ranked(mesh: &TriMesh, seen: Option<&[bool]>, bed: Option<&Bed>) -> Vec<Candidate> {
    candidates(mesh, seen, &PrintPose::default(), Printing::default(), bed)
}

#[test]
fn ag_pr_03_one_turn_brings_a_direction_to_the_bed() {
    assert_eq!(turn_down([0.0, 0.0, -1.0]), None, "already down");
    assert_eq!(turn_down([0.0, 0.0, 2.0]), Some(([1.0, 0.0, 0.0], 180.0)));
    assert_eq!(turn_down([0.0, 1.0, 0.0]), Some(([1.0, 0.0, 0.0], -90.0)));
    assert_eq!(turn_down([0.0, -1.0, 0.0]), Some(([1.0, 0.0, 0.0], 90.0)));
    assert_eq!(turn_down([1.0, 0.0, 0.0]), Some(([0.0, 1.0, 0.0], 90.0)));
    assert_eq!(turn_down([-1.0, 0.0, 0.0]), Some(([0.0, 1.0, 0.0], -90.0)));
    assert_eq!(turn_down([0.0; 3]), None, "no direction");
    // Whatever the direction: the pose of that turn points it down.
    for down in [[1.0, 2.0, 3.0], [-3.0, 0.5, -1.0], [0.2, -0.9, 0.1], [0.0, 1.0, 1.0]] {
        let length = dot(down, down).sqrt();
        let pose = PrintPose { rotate: turn_down(down).into_iter().collect(), count: 1 };
        let got = pose.down();
        for k in 0..3 {
            assert!((got[k] - down[k] / length).abs() < 1e-6, "{down:?}: {got:?}");
        }
        let (axis, _) = pose.rotate[0];
        assert!((dot(axis, axis) - 1.0).abs() < 1e-12 && axis[2] == 0.0, "{axis:?}");
    }
}

#[test]
fn ag_pr_03_a_box_lies_best_on_its_largest_face() {
    // 10 x 20 x 50, standing on its smallest face as modelled.
    let found = ranked(&block([0.0; 3], [10.0, 20.0, 50.0]), None, None);
    assert_eq!(found.len(), 6, "six sides, each once");
    assert!(found.iter().all(|c| c.rejected.is_empty() && c.cost_mm2 == 0.0));
    let contact: Vec<f64> = found.iter().map(|c| c.surfaces.surface.bed.round()).collect();
    assert_eq!(contact, [1000.0, 1000.0, 500.0, 500.0, 200.0, 200.0]);
    // The first of two equal ones is the same on every run.
    assert!(points(&found[0], [-1.0, 0.0, 0.0]), "{:?}", found[0].down);
    assert_eq!(found[0].rotate, [([0.0, 1.0, 0.0], -90.0)]);
    assert!(near(found[0].size_mm[2], 10.0) && near(found[0].size_mm[0], 50.0));
    // The pose it has: fifth, before the one that only stands on its head.
    let current: Vec<bool> = found.iter().map(|c| c.current).collect();
    assert_eq!(current, [false, false, false, false, true, false]);
    assert!(found[4].rotate.is_empty() && points(&found[4], [0.0, 0.0, -1.0]));
    assert_eq!(found, ranked(&block([0.0; 3], [10.0, 20.0, 50.0]), None, None));
    assert_eq!(ranked(&TriMesh::default(), None, None), []);
}

#[test]
fn ag_pr_03_a_pose_must_fit_the_bed_and_the_height() {
    let bed = Bed { size: [256.0, 256.0], corner: [0.0; 2], height: 250.0 };
    // 300 long: too high standing, but it lies across the bed's diagonal.
    let found = ranked(&block([0.0; 3], [10.0, 20.0, 300.0]), None, Some(&bed));
    assert!(found[0].rejected.is_empty() && near(found[0].size_mm[2], 10.0));
    assert_eq!(found[3].rejected, [], "all four lying poses fit");
    for standing in &found[4..] {
        assert_eq!(standing.rejected, [Rejected::TooHigh]);
    }
    assert!(found[4].current, "the pose it has is named among the refused");
    // 400 long: longer than the diagonal of the room on the bed (348 mm).
    let found = ranked(&block([0.0; 3], [10.0, 20.0, 400.0]), None, Some(&bed));
    for (i, candidate) in found.iter().enumerate() {
        let wanted = if i < 4 { Rejected::DoesNotFitTheBed } else { Rejected::TooHigh };
        assert_eq!(candidate.rejected, [wanted], "candidate {i}");
    }
    // Without a bed every size is fine.
    assert!(ranked(&block([0.0; 3], [10.0, 20.0, 400.0]), None, None)[5].rejected.is_empty());
}

#[test]
fn ag_pr_03_a_pose_fits_beside_the_corner_zone_or_not_at_all() {
    // The P1S: 246 x 246 mm of room with 18 x 28 mm less at one corner.
    let bed = Bed { size: [256.0, 256.0], corner: [18.0, 28.0], height: 250.0 };
    let lying = |w: f32, d: f32| {
        let found = ranked(&block([0.0; 3], [w, d, 2.0]), None, Some(&bed));
        found.into_iter().find(|c| c.current).expect("the pose it has").rejected
    };
    assert_eq!(lying(220.0, 240.0), [], "beside the zone");
    assert_eq!(lying(240.0, 220.0), [], "after a quarter turn");
    assert_eq!(lying(240.0, 240.0), [Rejected::DoesNotFitTheBed], "over it at every turn");
}

/// The exclusion zones of some printers are no box at a corner: a frame, or
/// a strip at the back. A small part fits every bed.
#[test]
fn ag_pr_03_a_small_part_fits_the_bed_of_every_printer() {
    let cube = block([0.0; 3], [20.0, 20.0, 20.0]);
    for profile in crate::printer::PRINTERS {
        let bed = Bed {
            size: profile.size(),
            corner: profile.corner_zone(),
            height: profile.max_height_mm,
        };
        let found = ranked(&cube, None, Some(&bed));
        assert_eq!(found[0].rejected, [], "{}", profile.id);
    }
}

#[test]
fn ag_pr_03_the_faces_that_are_seen_decide_the_rank() {
    let ramp = ramp();
    // Only the slope is seen.
    let seen: Vec<bool> = (0..8).map(|triangle| triangle == 4 || triangle == 5).collect();
    let found = ranked(&ramp, Some(&seen), None);
    assert_eq!(found.len(), 7, "five faces and the two axis directions without one");
    // Lying on its slope the part shows no step on it: the largest contact.
    let slope = [10.0 / 1700f64.sqrt(), 0.0, 40.0 / 1700f64.sqrt()];
    assert!(points(&found[0], slope), "{:?}", found[0].down);
    assert!(near(found[0].surfaces.surface.bed, SLOPE_MM2) && found[0].cost_mm2 == 0.0);
    // On an end the slope is an upright wall: 20 high; on its back 40 high.
    assert!(points(&found[1], [0.0, -1.0, 0.0]) && points(&found[2], [0.0, 1.0, 0.0]));
    assert!(points(&found[3], [-1.0, 0.0, 0.0]) && near(found[3].size_mm[2], 40.0));
    assert!(found[..4].iter().all(|c| c.cost_mm2 == 0.0 && c.rejected.is_empty()));
    // As modelled the slope is all terraces: half its area is the cost.
    assert!(found[4].current && found[4].rejected.is_empty());
    assert!(near(found[4].cost_mm2, STEPPED_COST * SLOPE_MM2), "{}", found[4].cost_mm2);
    // On its tip nothing flat lies on the bed; on its head the slope also
    // looks down and would carry support.
    assert_eq!(found[5].rejected, [Rejected::NoFlatContact]);
    assert!(points(&found[5], [1.0, 0.0, 0.0]));
    assert_eq!(found[6].rejected, [Rejected::NoFlatContact, Rejected::SupportOnVisibleFaces]);

    // A part that says nothing is seen from everywhere: on its slope the
    // bottom of 800 mm² is the terrace, and an end is the best side.
    let found = ranked(&ramp, None, None);
    assert!(points(&found[0], [0.0, -1.0, 0.0]) && found[0].cost_mm2 == 0.0);
    let on_slope = found.iter().find(|c| points(c, slope)).expect("the slope");
    assert!(near(on_slope.cost_mm2, STEPPED_COST * 800.0), "{}", on_slope.cost_mm2);
}

#[test]
fn ag_pr_03_hidden_support_and_starts_in_the_air_cost_less_than_marks() {
    // A stem of 10 x 10 x 10 under a cap of 30 x 30 x 5, two bodies: the
    // cap's underside of 900 mm² looks down and begins in the air.
    let mut mushroom = block([-5.0, -5.0, 0.0], [5.0, 5.0, 10.0]);
    let cap = block([-15.0, -15.0, 10.0], [15.0, 15.0, 15.0]);
    let base = mushroom.positions.len() as u32;
    mushroom.positions.extend(&cap.positions);
    mushroom.normals.extend(&cap.normals);
    mushroom.indices.extend(cap.indices.iter().map(|i| i + base));
    let as_modelled = |seen: Option<&[bool]>| {
        ranked(&mushroom, seen, None).into_iter().find(|c| c.current).expect("the pose of now")
    };
    // Seen from everywhere: the support marks count in full.
    let all = as_modelled(None);
    assert_eq!(all.surfaces.starts.len(), 1);
    assert!(near(all.cost_mm2, 900.0 + START_MM2), "{}", all.cost_mm2);
    // Only the stem is seen: the support under the cap is hidden.
    let stem: Vec<bool> = (0..24).map(|triangle| triangle < 12).collect();
    let hidden = as_modelled(Some(&stem));
    assert!(near(hidden.cost_mm2, HIDDEN_SUPPORT_COST * 900.0 + START_MM2), "{}", hidden.cost_mm2);
    assert!(hidden.rejected.is_empty());
    // Only the cap is seen: support on a visible face is refused.
    let cap: Vec<bool> = (0..24).map(|triangle| triangle >= 12).collect();
    assert_eq!(as_modelled(Some(&cap)).rejected, [Rejected::SupportOnVisibleFaces]);
}
