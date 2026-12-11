use super::*;

fn approx(a: Vec3, b: Vec3) -> bool {
    (a - b).length() < 1e-3
}

#[test]
fn default_view_has_z_up_on_screen() {
    let cam = Camera::default();
    assert!(cam.up().z > 0.5);
    assert!(cam.right().z.abs() < 1e-5);
    assert!(cam.eye().x > 0.0 && cam.eye().y < 0.0 && cam.eye().z > 0.0);
}

#[test]
fn presets_look_along_expected_axes() {
    for preset in ViewPreset::ALL {
        let mut cam = Camera::default();
        cam.look_from(preset.eye_direction());
        let to_eye = (cam.eye() - cam.target).normalize();
        assert!(approx(to_eye, preset.eye_direction().normalize()), "{preset:?}");
        assert!(cam.right().is_normalized() && cam.up().is_normalized(), "{preset:?}");
    }
    let mut top = Camera::default();
    top.look_from(ViewPreset::Top.eye_direction());
    assert!(approx(top.right(), Vec3::X) && approx(top.up(), Vec3::Y));
}

#[test]
fn orbit_keeps_distance_to_target() {
    let mut cam = Camera::default();
    let d = (cam.eye() - cam.target).length();
    cam.orbit(0.7, -0.3);
    assert!(((cam.eye() - cam.target).length() - d).abs() < 1e-3);
}

#[test]
fn orbit_around_pivot_keeps_pivot_on_screen() {
    let mut cam = Camera::default();
    let pivot = Vec3::new(10.0, 5.0, 3.0);
    let before = cam.project(pivot, 1.5).unwrap();
    cam.orbit_around(pivot, 0.4, 0.2);
    let after = cam.project(pivot, 1.5).unwrap();
    assert!((before.truncate() - after.truncate()).length() < 1e-3);
}

#[test]
fn zoom_at_center_keeps_target() {
    let mut cam = Camera::default();
    let t = cam.target;
    cam.zoom_at(0.5, Vec2::ZERO, 1.5);
    assert!(approx(cam.target, t));
    assert!((cam.distance - 50.0).abs() < 1e-3);
}

#[test]
fn zoom_keeps_point_under_cursor_fixed() {
    for projection in [Projection::Perspective, Projection::Orthographic] {
        let mut cam = Camera { projection, ..Camera::default() };
        let (aspect, ndc) = (1.6, Vec2::new(0.4, -0.3));
        let before = cam.point_on_target_plane(ndc, aspect);
        cam.zoom_at(0.8, ndc, aspect);
        assert!(approx(cam.point_on_target_plane(ndc, aspect), before), "{projection:?}");
    }
}

#[test]
fn ray_hits_what_project_maps_to_ndc() {
    for projection in [Projection::Perspective, Projection::Orthographic] {
        let cam = Camera { projection, ..Camera::default() };
        let aspect = 1.6;
        let p = Vec3::new(3.0, -4.0, 7.0);
        let ndc = cam.project(p, aspect).unwrap().truncate();
        let ray = cam.ray(ndc, aspect);
        let t = (p - ray.origin).dot(ray.dir);
        assert!(t > 0.0, "{projection:?}");
        assert!((ray.at(t) - p).length() < 1e-2, "{projection:?}: {:?} vs {p}", ray.at(t));
    }
}

#[test]
fn both_projections_use_reverse_z_and_agree_at_target() {
    for projection in [Projection::Perspective, Projection::Orthographic] {
        let cam = Camera { projection, ..Camera::default() };
        let near = cam.project(cam.target - cam.forward() * 10.0, 1.0).unwrap();
        let far = cam.project(cam.target + cam.forward() * 10.0, 1.0).unwrap();
        assert!(near.z > far.z, "{projection:?}: closer must have larger depth");
        assert!((0.0..=1.0).contains(&near.z) && (0.0..=1.0).contains(&far.z));
    }
    // Same framing: a point at the edge of the target plane maps to the
    // same NDC in both projections.
    let persp = Camera::default();
    let ortho = Camera { projection: Projection::Orthographic, ..persp };
    let p = persp.target + persp.up() * persp.half_height_at_target();
    assert!((persp.project(p, 1.0).unwrap().y - 1.0).abs() < 1e-4);
    assert!((ortho.project(p, 1.0).unwrap().y - 1.0).abs() < 1e-4);
}

#[test]
fn interpolation_hits_endpoints() {
    let a = Camera::default();
    let mut b = Camera { distance: 400.0, target: Vec3::new(5.0, 0.0, 0.0), ..a };
    b.look_from(Vec3::Z);
    assert_eq!(Camera::interpolate(&a, &b, 0.0).target, a.target);
    let end = Camera::interpolate(&a, &b, 1.0);
    assert!(approx(end.eye(), b.eye()));
    let mid = Camera::interpolate(&a, &b, 0.5);
    assert!((mid.distance - 200.0).abs() < 1e-2, "log interpolation: {}", mid.distance);
}

#[test]
fn tight_fit_lets_a_long_part_fill_the_width_of_an_orthographic_image() {
    // Finding 3.1 of the Damen 5009 project: a 584 mm hull filled a quarter
    // of the image. Front view (looking along +Y): x is right, z is up.
    let hull = Aabb { min: [0.0, -54.0, 0.0], max: [584.0, 54.0, 100.0] };
    let aspect = 4.0 / 3.0;
    let mut cam = Camera::default();
    cam.look_from(ViewPreset::Front.eye_direction());
    cam.projection = Projection::Orthographic;
    cam.fit_tight(hull, aspect);
    let ndc: Vec<Vec3> = [[0.0, 0.0, 0.0], [584.0, 0.0, 100.0], [584.0, 54.0, 0.0]]
        .into_iter()
        .map(|p| cam.project(Vec3::from(p), aspect).unwrap())
        .collect();
    // The ends of the hull sit at the margin, left and right.
    assert!((ndc[0].x + 1.0 / 1.04).abs() < 1e-3, "{ndc:?}");
    assert!((ndc[1].x - 1.0 / 1.04).abs() < 1e-3, "{ndc:?}");
    // Height 100 of a width of 584 at aspect 4:3: y = ± 100 / 584 · 4/3 / 1.04.
    let y = 100.0 / 584.0 * aspect / 1.04;
    assert!((ndc[1].y - y).abs() < 1e-3, "{ndc:?}");
    assert!((ndc[0].y + y).abs() < 1e-3, "{ndc:?}");
    // The sphere fit leaves the same hull far smaller: its bow at x ≈ 0.61
    // (the sphere around the box, 1.15 margin, fitted to the height).
    cam.fit(hull, aspect);
    let sphere = cam.project(Vec3::new(584.0, 0.0, 0.0), aspect).unwrap();
    assert!(sphere.x < 0.65, "{sphere:?}");
}

/// AG-MC-17: a photo camera stands at its eye, looks at its target and
/// maps points by the pinhole model.
#[test]
fn a_photo_camera_stands_at_its_eye_and_projects_like_a_pinhole() {
    // 100 mm in front of the origin on -Y; half the image height is 50 mm
    // at that distance (tan(fov / 2) = 0.5).
    let eye = Vec3::new(0.0, -100.0, 0.0);
    let cam = Camera::looking(eye, Vec3::ZERO, 0.0, 2.0 * 0.5f32.atan()).expect("a camera");
    assert!(approx(cam.eye(), eye) && approx(cam.forward(), Vec3::Y));
    assert!(approx(cam.right(), Vec3::X) && approx(cam.up(), Vec3::Z), "+Z is up");
    assert_eq!(cam.projection, Projection::Perspective);
    let ndc = |p: Vec3| cam.project(p, 1.0).expect("in front").truncate();
    assert!((ndc(Vec3::ZERO)).length() < 1e-5, "the target is in the middle");
    // 25 mm up is half way to the top edge, 30 mm right 0.6 of the way.
    assert!((ndc(Vec3::new(0.0, 0.0, 25.0)) - Vec2::new(0.0, 0.5)).length() < 1e-4);
    assert!((ndc(Vec3::new(30.0, 0.0, 0.0)) - Vec2::new(0.6, 0.0)).length() < 1e-4);
    // Twice as far behind the target plane, a point appears a third smaller:
    // 25 / (50 * 150 / 100).
    assert!((ndc(Vec3::new(0.0, 50.0, 25.0)) - Vec2::new(0.0, 1.0 / 3.0)).length() < 1e-4);
    assert!(cam.project(Vec3::new(0.0, -150.0, 0.0), 1.0).is_none(), "behind the camera");
    assert!(Camera::looking(eye, eye, 0.0, 1.0).is_none(), "eye and target must differ");
}

#[test]
fn a_photo_camera_rolls_clockwise_about_its_viewing_direction() {
    let eye = Vec3::new(100.0, 0.0, 0.0);
    // Looking along -X: up is +Z, right is +Y. Rolled a quarter turn
    // clockwise (seen from behind the camera) its top points to its former
    // right, +Y, and its right to its former bottom, -Z.
    let level = Camera::looking(eye, Vec3::ZERO, 0.0, 0.5).expect("a camera");
    assert!(approx(level.up(), Vec3::Z) && approx(level.right(), Vec3::Y));
    let rolled =
        Camera::looking(eye, Vec3::ZERO, std::f32::consts::FRAC_PI_2, 0.5).expect("a camera");
    assert!(approx(rolled.up(), Vec3::Y) && approx(rolled.right(), Vec3::NEG_Z), "{rolled:?}");
    assert!(approx(rolled.eye(), eye) && approx(rolled.forward(), Vec3::NEG_X));
}

#[test]
fn focusing_moves_the_target_along_the_view_and_keeps_the_picture() {
    let eye = Vec3::new(30.0, -40.0, 20.0);
    let cam = Camera::looking(eye, Vec3::new(0.0, 0.0, 5.0), 0.2, 0.6).expect("a camera");
    let far = cam.focused_at(1234.0);
    assert!(approx(far.eye(), eye) && approx(far.forward(), cam.forward()));
    assert!((far.distance - 1234.0).abs() < 1e-3);
    let p = Vec3::new(3.0, 8.0, -2.0);
    let (a, b) = (cam.project(p, 1.6).expect("seen"), far.project(p, 1.6).expect("seen"));
    assert!((a.truncate() - b.truncate()).length() < 1e-4, "the same pixel: {a} {b}");
}
