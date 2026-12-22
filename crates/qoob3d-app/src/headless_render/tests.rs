use super::*;

/// AG-MC-17: the focal length is the 35 mm equivalent, mapped onto the
/// image diagonal.
#[test]
fn a_focal_length_sees_what_a_full_frame_camera_sees() {
    // 3:2 like the film frame: the vertical angle is that of 24 mm of
    // height, 2 atan(12 / f).
    for focal in [24.0f64, 50.0, 200.0] {
        let fov = Lens::FocalMm(focal).fov_y([3000, 2000]);
        let expected = 2.0 * (12.0 / focal).atan();
        assert!((fov - expected).abs() < 1e-12, "{focal} mm: {fov} vs {expected}");
    }
    // Upright 2:3: the long side is the height, 2 atan(18 / f).
    let upright = Lens::FocalMm(50.0).fov_y([2000, 3000]);
    assert!((upright - 2.0 * (18.0f64 / 50.0).atan()).abs() < 1e-12);
    // 4:3 of a phone: the diagonal of 5 units sees the film diagonal, the
    // height 3 of them: 2 atan(21.633 / f * 3 / 5).
    let phone = Lens::FocalMm(26.0).fov_y([4032, 3024]);
    assert!((phone - 2.0 * (FILM_HALF_DIAGONAL_MM / 26.0 * 0.6).atan()).abs() < 1e-12);
    assert!((Lens::FovDeg(40.0).fov_y([10, 10]) - 40f64.to_radians()).abs() < 1e-12);
}

/// AG-MC-18: the side of the plane the camera stands on is cut away.
#[test]
fn a_section_cuts_away_the_side_of_the_camera() {
    let photo = Shot::Photo(PhotoCamera {
        eye: [0.0; 3],
        target: [1.0; 3],
        roll_deg: 0.0,
        lens: Lens::FovDeg(30.0),
        optics: Optics::default(),
    });
    let section = Section { axis: 0, offset: 5.0 };
    let (right, left) = (Vec3::new(100.0, 0.0, 0.0), Vec3::new(-100.0, 0.0, 0.0));
    assert_eq!(section.towards(photo, right), ([1.0, 0.0, 0.0, 5.0], true));
    assert_eq!(section.towards(photo, left), ([-1.0, 0.0, 0.0, -5.0], false));
    // A camera in the plane cuts the positive side.
    let level = Section { axis: 2, offset: 0.0 };
    assert_eq!(level.towards(photo, Vec3::new(9.0, 9.0, 0.0)), ([0.0, 0.0, 1.0, 0.0], true));
    // A view looks from its direction, wherever its camera is put.
    for (view, axis, positive) in [
        (ViewPreset::Right, 0, true),
        (ViewPreset::Left, 0, false),
        (ViewPreset::Front, 1, false),
        (ViewPreset::Back, 1, true),
        (ViewPreset::Iso, 1, false),
        (ViewPreset::Top, 2, true),
        (ViewPreset::Bottom, 2, false),
    ] {
        for offset in [-60.0, 60.0] {
            let (_, cut) = Section { axis, offset }.towards(Shot::View(view), Vec3::ZERO);
            assert_eq!(cut, positive, "{view:?} at {offset}");
        }
    }
    // A plane seen edge-on: the side of the camera, as for a photo.
    assert!(!section.towards(Shot::View(ViewPreset::Front), left).1);

    let bounds = Aabb { min: [-10.0, -20.0, 0.0], max: [10.0, 20.0, 30.0] };
    assert_eq!(section.kept(bounds, true).max, [5.0, 20.0, 30.0]);
    assert_eq!(section.kept(bounds, false).min, [5.0, -20.0, 0.0]);
    // A plane beside the bodies keeps the whole frame.
    assert_eq!(Section { axis: 0, offset: -50.0 }.kept(bounds, true), bounds);
}

/// AG-MC-21: the camera `camera_solve` answers is the camera of `render`.
/// The solver (`qoob3d-core`) and the renderer (`qoob3d-render`) do not
/// know each other; here both put the same points on the same pixels.
#[test]
fn the_camera_of_camera_solve_is_the_camera_of_render() {
    use qoob3d_core::photo::solve::Pinhole;
    let size = [300u32, 200];
    // Eye, target, roll and field of view: from the side, rolled from
    // above, straight down (the frame's special case) and from below.
    let cameras = [
        ([120.0f32, -200.0, 90.0], [0.0f32, 0.0, 10.0], 0.0f32, 30.0f64),
        ([-40.0, 60.0, 250.0], [5.0, 5.0, 0.0], 25.0, 55.0),
        ([0.0, 0.0, 300.0], [0.0, 0.0, 0.0], -70.0, 40.0),
        ([10.0, -80.0, -30.0], [0.0, 0.0, 20.0], 180.0, 20.0),
    ];
    let points = [
        [0.0f32, 0.0, 0.0],
        [30.0, 15.0, 0.0],
        [-30.0, -15.0, 20.0],
        [0.0, 5.0, 32.0],
        [12.0, -7.0, 3.0],
    ];
    let (w, h) = (f64::from(size[0]), f64::from(size[1]));
    for (eye, target, roll_deg, fov_deg) in cameras {
        let optics = Optics::default();
        let photo = PhotoCamera { eye, target, roll_deg, lens: Lens::FovDeg(fov_deg), optics };
        let bounds = Aabb { min: [-30.0, -15.0, 0.0], max: [30.0, 15.0, 32.0] };
        let (rendered, canvas, _) =
            camera(Shot::Photo(photo), size, None, bounds, bounds).expect("a camera");
        assert_eq!(canvas.size, size, "a pinhole picture is the picture");
        let solved = Pinhole {
            eye: eye.map(f64::from),
            target: target.map(f64::from),
            roll_deg: f64::from(roll_deg),
            fov_y_deg: fov_deg,
        };
        for point in points {
            let ndc = rendered.project(Vec3::from(point), (w / h) as f32).expect("in front");
            let pixel = [0.5 * w * (1.0 + f64::from(ndc.x)), 0.5 * h * (1.0 - f64::from(ndc.y))];
            let said = solved.project(point.map(f64::from), [w, h]).expect("in front");
            // f32 matrices against f64 vectors: a hundredth of a pixel.
            assert!(
                (pixel[0] - said[0]).abs() < 0.01 && (pixel[1] - said[1]).abs() < 0.01,
                "camera {eye:?} roll {roll_deg}, point {point:?}: {pixel:?} vs {said:?}"
            );
        }
    }
}

/// AG-MC-22: a transparent picture is written with straight colours: a
/// pixel half covered by a body of level 200 comes premultiplied in linear
/// light from the renderer and is 200 again in the file.
#[test]
fn a_transparent_picture_has_straight_colours() {
    let half = to_srgb(to_linear(200) * 128.0 / 255.0);
    assert!((130..=150).contains(&half), "premultiplied it is darker: {half}");
    let mut rgba = [half, half, half, 128, 9, 9, 9, 0, 200, 100, 50, 255];
    straightened(&mut rgba);
    assert!(rgba[0].abs_diff(200) <= 1 && rgba[0] == rgba[1] && rgba[1] == rgba[2], "{rgba:?}");
    assert_eq!(rgba[3..], [128, 9, 9, 9, 0, 200, 100, 50, 255], "the rest is untouched");
}

/// AG-MC-23: over a photo the model covers `opacity` of what it covers at
/// all, mixed in linear light.
#[test]
fn the_model_covers_a_photo_by_its_opacity() {
    let photo = [100u8, 100, 100, 255];
    let over = |model: [u8; 4], opacity: f32| {
        let mut rgba = model;
        laid_over(&mut rgba, &Underlay { rgba: photo.to_vec(), opacity });
        rgba
    };
    assert_eq!(over([0, 0, 0, 0], 0.5), photo, "nothing of the model: the photo");
    assert_eq!(over([220, 220, 220, 255], 1.0), [220, 220, 220, 255], "all of the model");
    assert_eq!(over([220, 220, 220, 255], 0.0), photo, "none of it");
    // Half: the mean in linear light, lighter than the mean of the levels (160).
    let mean = to_srgb(0.5 * (to_linear(220) + to_linear(100)));
    let half = over([220, 220, 220, 255], 0.5);
    assert_eq!(half, [mean, mean, mean, 255]);
    assert!(mean > 165, "{mean}");
}
