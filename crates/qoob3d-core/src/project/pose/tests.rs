use super::*;

/// A tetrahedron with its apex up: base z = 2, apex (1, 1, 7).
fn tetra() -> TriMesh {
    TriMesh {
        positions: vec![[0.0, 0.0, 2.0], [4.0, 0.0, 2.0], [0.0, 4.0, 2.0], [1.0, 1.0, 7.0]],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        indices: vec![0, 2, 1, 0, 1, 3, 1, 2, 3, 2, 0, 3],
        face_ids: vec![0, 1, 2, 3],
    }
}

fn close(a: [f32; 3], b: [f32; 3]) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() < 1e-5)
}

#[test]
fn the_default_pose_stands_the_part_on_the_bed_centred() {
    let posed = PrintPose::default().apply(&tetra());
    let b = posed.bounds().expect("bounds");
    // x, y ∈ [0, 4] → [−2, 2]; z ∈ [2, 7] → [0, 5].
    assert!(close(b.min, [-2.0, -2.0, 0.0]) && close(b.max, [2.0, 2.0, 5.0]), "{b:?}");
    assert_eq!(posed.indices, tetra().indices, "the winding is kept");
}

#[test]
fn upside_down_puts_the_apex_on_the_bed() {
    // 180° about x: (x, y, z) → (x, −y, −z); the apex (1, 1, 7) is lowest.
    let pose = PrintPose { rotate: vec![([1.0, 0.0, 0.0], 180.0)], count: 1 };
    let posed = pose.apply(&tetra());
    let b = posed.bounds().expect("bounds");
    assert!((b.max[2] - b.min[2] - 5.0).abs() < 1e-5 && b.min[2].abs() < 1e-5, "{b:?}");
    // Apex: x = 1 − 2 (centre of [0, 4]) = −1, y = −1 + 2 = 1 (y ∈ [−4, 0]), z = 0.
    assert!(close(posed.positions[3], [-1.0, 1.0, 0.0]), "{:?}", posed.positions[3]);
    // Normals turn with the part: +Z becomes −Z.
    assert!(close(posed.normals[0], [0.0, 0.0, -1.0]), "{:?}", posed.normals[0]);
    // The volume (orientation) survives a proper rotation.
    let before = tetra().analyze().volume_mm3;
    assert!((posed.analyze().volume_mm3 - before).abs() < 1e-4, "{before}");
}

#[test]
fn rotations_apply_in_order() {
    // 90° about z then 90° about x maps the x axis to y, then to z.
    let pose =
        PrintPose { rotate: vec![([0.0, 0.0, 1.0], 90.0), ([1.0, 0.0, 0.0], 90.0)], count: 1 };
    let line = TriMesh {
        positions: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]],
        ..TriMesh::default()
    };
    let posed = pose.apply(&line);
    let b = posed.bounds().expect("bounds");
    assert!(close(b.min, [0.0, 0.0, 0.0]) && close(b.max, [0.0, 0.0, 10.0]), "{b:?}");
}

#[test]
fn arrange_fills_rows_up_to_the_bed_width() {
    // Bed 100 wide, gap 5: 40 + 5 + 40 = 85 fits, a third 40 starts a new
    // row behind the deeper of the two (30) plus the gap.
    let centres = arrange(&[[40.0, 20.0], [40.0, 30.0], [40.0, 10.0], [120.0, 5.0]], 100.0);
    assert_eq!(centres[0], [20.0, 10.0]);
    assert_eq!(centres[1], [65.0, 15.0]);
    assert_eq!(centres[2], [20.0, 40.0]);
    // Too wide for the bed: alone in its row.
    assert_eq!(centres[3], [60.0, 52.5]);
}

#[test]
fn meshes_of_one_object_are_posed_together() {
    // A second tetrahedron 10 mm above the first: upside down it is below,
    // so it stands on the bed and the first one hangs 10 mm higher.
    let mut upper = tetra();
    for p in &mut upper.positions {
        p[2] += 10.0;
    }
    let pose = PrintPose { rotate: vec![([1.0, 0.0, 0.0], 180.0)], count: 1 };
    let posed = pose.apply_all(&[&tetra(), &upper]);
    let (lower_box, upper_box) = (posed[0].bounds().expect("box"), posed[1].bounds().expect("box"));
    assert!((upper_box.min[2]).abs() < 1e-5, "the lowest mesh stands on the bed: {upper_box:?}");
    assert!((lower_box.min[2] - 10.0).abs() < 1e-5, "the offset is kept: {lower_box:?}");
    assert!((lower_box.min[0] - upper_box.min[0]).abs() < 1e-5, "same shift in x");
}

/// A bar `length` x `width` x 2 along x, centred on the origin.
fn bar(length: f32, width: f32) -> TriMesh {
    let (l, w) = (length / 2.0, width / 2.0);
    let corner = |i: usize| [[-l, l][i & 1], [-w, w][(i >> 1) & 1], [0.0, 2.0][(i >> 2) & 1]];
    TriMesh {
        positions: (0..8).map(corner).collect(),
        normals: vec![[0.0, 0.0, 1.0]; 8],
        // The outline is all a turn looks at.
        indices: vec![0, 1, 3, 0, 3, 2, 4, 7, 5, 4, 6, 7],
        face_ids: Vec::new(),
    }
}

/// The x and y extents of `mesh` turned by `deg` about Z.
fn turned_size(mesh: &TriMesh, deg: f64) -> [f32; 2] {
    let pose = PrintPose { rotate: vec![([0.0, 0.0, 1.0], deg)], count: 1 };
    let b = pose.apply(mesh).bounds().expect("bounds");
    [b.max[0] - b.min[0], b.max[1] - b.min[1]]
}

#[test]
fn ag_sv_11_a_bar_longer_than_the_bed_is_laid_along_the_diagonal() {
    // 300 x 10 on a bed of 256 with 5 mm margin: 246 mm of room. Turned by
    // 45 degrees the bar spans (300 + 10) / sqrt(2) = 219.2 mm both ways,
    // the most room any turn leaves (135 degrees leaves the same; the
    // smaller turn wins).
    let long = bar(300.0, 10.0);
    let deg = turn_to_fit(&[&long], [256.0, 256.0], 5.0, [0.0; 2]).expect("it fits turned");
    assert!((deg - 45.0).abs() < 1e-9, "turn {deg}");
    let size = turned_size(&long, deg);
    let expected = 310.0 / 2f32.sqrt();
    assert!((size[0] - expected).abs() < 1e-3 && (size[1] - expected).abs() < 1e-3, "{size:?}");
}

#[test]
fn ag_sv_11_a_turned_bar_stays_clear_of_the_corner_zone() {
    // At 45 degrees the bar runs from the front left to the back right
    // corner, across the zone of 18 x 28 mm at the front left; at 135
    // degrees it runs from the front right to the back left and is clear.
    let long = bar(300.0, 10.0);
    let deg = turn_to_fit(&[&long], [256.0, 256.0], 5.0, [18.0, 28.0]).expect("it fits turned");
    assert!((deg - 135.0).abs() < 1e-9, "turn {deg}");
}

#[test]
fn ag_sv_11_what_fits_no_way_is_not_turned() {
    // The diagonal of the room, 246 sqrt(2) = 347.9 mm, is the longest a
    // thin bar can be: 400 mm fits at no angle.
    assert_eq!(turn_to_fit(&[&bar(400.0, 10.0)], [256.0, 256.0], 5.0, [0.0; 2]), None);
    // A wide plate fits less far along the diagonal: (w + l) / sqrt(2) <= 246.
    assert_eq!(turn_to_fit(&[&bar(300.0, 60.0)], [256.0, 256.0], 5.0, [0.0; 2]), None);
    assert!(turn_to_fit(&[&bar(280.0, 60.0)], [256.0, 256.0], 5.0, [0.0; 2]).is_some());
    assert_eq!(turn_to_fit(&[], [256.0, 256.0], 5.0, [0.0; 2]), None);
}

#[test]
fn ag_sv_11_a_bed_that_is_deeper_than_wide_takes_a_quarter_turn() {
    // 300 x 100 on a bed 180 wide and 350 deep: only near 90 degrees.
    let deg = turn_to_fit(&[&bar(300.0, 100.0)], [180.0, 350.0], 5.0, [0.0; 2]).expect("fits");
    assert!((deg - 90.0).abs() < 1e-9, "turn {deg}");
    // Two meshes of one object are turned as one outline.
    let (a, b) = (bar(300.0, 10.0), bar(10.0, 60.0));
    let joint = turn_to_fit(&[&a, &b], [256.0, 256.0], 5.0, [0.0; 2]).expect("fits");
    assert!((joint - 45.0).abs() < 1e-9 || (joint - 135.0).abs() < 1e-9, "turn {joint}");
}
