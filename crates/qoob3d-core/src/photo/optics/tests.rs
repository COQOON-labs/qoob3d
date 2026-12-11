use super::*;

/// The pixel as OpenCV computes it, written out from its documentation
/// (`projectPoints`): `X_c = R X + t`, `x = X_c / Z_c`, `y = Y_c / Z_c`,
/// `u = cx + f x (1 + k1 r²)`, `v = cy + f y (1 + k1 r²)`.
fn opencv(rotation: [V3; 3], translation: V3, focal: f64, c: [f64; 2], k1: f64, p: V3) -> [f64; 2] {
    let camera: V3 = std::array::from_fn(|i| dot(rotation[i], p) + translation[i]);
    let (x, y) = (camera[0] / camera[2], camera[1] / camera[2]);
    let scale = 1.0 + k1 * (x * x + y * y);
    [c[0] + focal * x * scale, c[1] + focal * y * scale]
}

/// Rotation about the axis `axis` (0, 1, 2) by `degrees`.
fn about(axis: usize, degrees: f64) -> [V3; 3] {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
    let mut m = [[0.0; 3]; 3];
    m[axis][axis] = 1.0;
    (m[a][a], m[a][b], m[b][a], m[b][b]) = (cos, -sin, sin, cos);
    m
}

fn times(a: [V3; 3], b: [V3; 3]) -> [V3; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

const SIZE: [f64; 2] = [4000.0, 3000.0];
const POINTS: [V3; 5] = [
    [0.0, 0.0, 0.0],
    [300.0, 40.0, 10.0],
    [-250.0, -60.0, 120.0],
    [80.0, 90.0, 200.0],
    [10.0, -5.0, 60.0],
];

#[test]
fn ag_ph_03_a_level_camera_comes_out_of_its_rotation_and_translation() {
    // Looking along +Y from (0, −200, 10): right is +X, down −Z, ahead +Y;
    // t = −R eye = −(0, −10, −200).
    let rotation = [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]];
    let camera = Pinhole::from_extrinsics(rotation, [0.0, 10.0, 200.0], 40.0).expect("a rotation");
    for (got, wanted) in camera.eye.iter().zip([0.0, -200.0, 10.0]) {
        assert!((got - wanted).abs() < 1e-12, "eye {:?}", camera.eye);
    }
    let ahead: V3 = std::array::from_fn(|k| camera.target[k] - camera.eye[k]);
    assert!(ahead[0].abs() < 1e-9 && ahead[1] > 0.0 && ahead[2].abs() < 1e-9, "{ahead:?}");
    assert!(camera.roll_deg.abs() < 1e-9 && camera.fov_y_deg == 40.0, "{camera:?}");
}

#[test]
fn ag_ph_03_the_camera_of_a_pose_puts_points_where_opencv_does() {
    // Poses turned about all three axes, also rolled and looking down.
    let turns =
        [(20.0, -65.0, 10.0), (-140.0, -100.0, -25.0), (75.0, -30.0, 170.0), (0.0, -179.0, 5.0)];
    for (about_y, about_x, about_z) in turns {
        let rotation = times(about(2, about_z), times(about(0, about_x), about(1, about_y)));
        // The camera 900 mm in front of the origin, a little beside it.
        let translation = [30.0, -20.0, 900.0];
        let focal = 3100.0;
        let fov = 2.0 * (0.5 * SIZE[1] / focal).atan().to_degrees();
        let pinhole = Pinhole::from_extrinsics(rotation, translation, fov).expect("a rotation");
        for point in POINTS {
            let wanted = opencv(rotation, translation, focal, [2000.0, 1500.0], 0.0, point);
            let got = pinhole.project(point, SIZE).expect("in front");
            assert!(
                (got[0] - wanted[0]).abs() < 1e-6 && (got[1] - wanted[1]).abs() < 1e-6,
                "turns {about_y}, {about_x}, {about_z}: {got:?} vs {wanted:?}"
            );
        }
        // And back: the pose of that camera is the pose it was made from.
        let (again, moved) = pinhole.extrinsics().expect("a direction");
        for i in 0..3 {
            assert!((moved[i] - translation[i]).abs() < 1e-6, "{moved:?}");
            for j in 0..3 {
                assert!((again[i][j] - rotation[i][j]).abs() < 1e-9, "{again:?}");
            }
        }
    }
}

#[test]
fn ag_ph_03_what_is_no_rotation_is_refused() {
    let level = [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]];
    let t = [0.0, 0.0, 100.0];
    assert!(Pinhole::from_extrinsics(level, t, 40.0).is_some());
    // A mirror, a scaled row, rows that are not square to each other, no number.
    let mirror = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]];
    let scaled = [[1.1, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]];
    let skewed = [[1.0, 0.0, 0.0], [0.1, 0.0, -0.995], [0.0, 1.0, 0.0]];
    let nan = [[f64::NAN, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]];
    for wrong in [mirror, scaled, skewed, nan] {
        assert!(Pinhole::from_extrinsics(wrong, t, 40.0).is_none(), "{wrong:?}");
    }
    assert!(Pinhole::from_extrinsics(level, [0.0, f64::INFINITY, 0.0], 40.0).is_none());
    // Four digits of a real matrix are enough.
    let rounded = [[0.9397, 0.0, 0.3420], [0.3420, 0.0, -0.9397], [0.0, 1.0, 0.0]];
    assert!(Pinhole::from_extrinsics(rounded, t, 40.0).is_some());
}

#[test]
fn ag_ph_03_principal_point_and_distortion_are_those_of_opencv() {
    let rotation = times(about(2, 4.0), times(about(0, -70.0), about(1, 35.0)));
    let translation = [10.0, 40.0, 800.0];
    let focal = 2900.0;
    let fov = 2.0 * (0.5 * SIZE[1] / focal).atan().to_degrees();
    let pinhole = Pinhole::from_extrinsics(rotation, translation, fov).expect("a rotation");
    for (center, k1) in
        [([2000.0, 1500.0], -0.12), ([2060.0, 1440.0], 0.0), ([1900.0, 1610.0], 0.07)]
    {
        let optics = Optics { center: [center[0] / SIZE[0], center[1] / SIZE[1]], k1 };
        let view = PhotoView { pinhole, optics };
        assert!((view.focal_px(SIZE[1]) - focal).abs() < 1e-9);
        for point in POINTS {
            let wanted = opencv(rotation, translation, focal, center, k1, point);
            let (got, depth) = view.project(point, SIZE).expect("in front");
            assert!(
                (got[0] - wanted[0]).abs() < 1e-6 && (got[1] - wanted[1]).abs() < 1e-6,
                "centre {center:?}, k1 {k1}: {got:?} vs {wanted:?}"
            );
            // The depth is Z_c.
            let z = dot(rotation[2], point) + translation[2];
            assert!((depth - z).abs() < 1e-6, "{depth} vs {z}");
        }
    }
    // Behind the camera there is no pixel.
    let view = PhotoView { pinhole, optics: Optics::default() };
    let behind: V3 = std::array::from_fn(|k| 2.0 * pinhole.eye[k] - pinhole.target[k]);
    assert!(view.project(behind, SIZE).is_none());
}

#[test]
fn ag_ph_03_undistorting_is_the_inverse_up_to_the_reach_of_the_lens() {
    for k1 in [-0.3, -0.05, 0.0, 0.08, 0.5] {
        let optics = Optics { k1, ..Optics::default() };
        for seen in [[0.0, 0.0], [0.2, -0.1], [-0.5, 0.4], [0.7, 0.6]] {
            let shown = optics.distorted(seen);
            let back = optics.undistorted(shown).expect("within reach");
            assert!(
                (back[0] - seen[0]).abs() < 1e-12 && (back[1] - seen[1]).abs() < 1e-12,
                "k1 {k1}: {seen:?} -> {shown:?} -> {back:?}"
            );
        }
    }
    // k1 = −1/3: r (1 − r²/3) turns at r = 1, where it shows 2/3.
    let barrel = Optics { k1: -1.0 / 3.0, ..Optics::default() };
    assert!((barrel.reach() - 2.0 / 3.0).abs() < 1e-12);
    assert!(barrel.undistorted([0.66, 0.0]).is_some());
    assert!(barrel.undistorted([0.67, 0.0]).is_none() && barrel.undistorted([0.5, 0.5]).is_none());
    assert_eq!(Optics::default().reach(), f64::INFINITY);
    // What lies beyond the turn has no pixel: 1.2 focal lengths off axis.
    let pinhole =
        Pinhole { eye: [0.0, -100.0, 0.0], target: [0.0; 3], roll_deg: 0.0, fov_y_deg: 60.0 };
    let view = PhotoView { pinhole, optics: barrel };
    assert!(view.project([120.0, 0.0, 0.0], SIZE).is_none());
    assert!(view.project([50.0, 0.0, 0.0], SIZE).is_some());
}
