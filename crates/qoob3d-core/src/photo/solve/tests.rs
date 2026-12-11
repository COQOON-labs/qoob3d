use super::*;

const SIZE: [f64; 2] = [4032.0, 3024.0];

/// Points of a ship-like body: a hull outline, a mast, corners of a deck
/// house. Not in one plane.
const POINTS: [V3; 10] = [
    [-120.0, 0.0, 0.0],
    [120.0, 0.0, 12.0],
    [-110.0, 18.0, 20.0],
    [-110.0, -18.0, 20.0],
    [90.0, 16.0, 22.0],
    [90.0, -16.0, 22.0],
    [10.0, 0.0, 95.0],
    [-30.0, 12.0, 48.0],
    [-30.0, -12.0, 48.0],
    [40.0, 0.0, 60.0],
];

fn matches_of(camera: &Pinhole, points: &[V3], size: [f64; 2]) -> Vec<Match> {
    points
        .iter()
        .map(|p| Match { pixel: camera.project(*p, size).expect("in front"), model: *p })
        .collect()
}

/// The two cameras put every point of `POINTS` and a few others on the
/// same pixel within `tol` pixels: they are the same camera for a picture.
fn assert_same_picture(a: &Pinhole, b: &Pinhole, tol: f64) {
    let extra = [[0.0, 0.0, 0.0], [200.0, 80.0, -30.0], [-200.0, -60.0, 150.0]];
    for p in POINTS.iter().chain(&extra) {
        let (pa, pb) = (a.project(*p, SIZE).expect("a"), b.project(*p, SIZE).expect("b"));
        let off = (pa[0] - pb[0]).hypot(pa[1] - pb[1]);
        assert!(off < tol, "{p:?}: {pa:?} vs {pb:?}\n{a:?}\n{b:?}");
    }
}

/// The pinhole model by hand: 185 mm in front of the face y = −15, level
/// with z = 10, 30° high on 200 rows gives 100 / tan 15° = 373.205 pixels
/// per unit of slope.
#[test]
fn ag_ph_02_a_pinhole_puts_a_point_where_the_slopes_say() {
    let camera = Pinhole {
        eye: [0.0, -200.0, 10.0],
        target: [0.0, 0.0, 10.0],
        roll_deg: 0.0,
        fov_y_deg: 30.0,
    };
    let slope = 100.0 / 15f64.to_radians().tan();
    let [u, v] = camera.project([30.0, -15.0, 20.0], [300.0, 200.0]).expect("in front");
    assert!((u - (150.0 + 30.0 / 185.0 * slope)).abs() < 1e-9, "{u}");
    assert!((v - (100.0 - 10.0 / 185.0 * slope)).abs() < 1e-9, "{v}");
    assert_eq!(camera.project([0.0, -300.0, 10.0], [300.0, 200.0]), None, "behind the camera");
    // The camera rolled clockwise by a quarter (its right side goes down):
    // the picture turns the other way, what was right of the middle is
    // above it.
    let rolled = Pinhole { roll_deg: 90.0, ..camera };
    let [u, v] = rolled.project([30.0, -15.0, 10.0], [300.0, 200.0]).expect("in front");
    assert!((u - 150.0).abs() < 1e-9 && (v - (100.0 - 30.0 / 185.0 * slope)).abs() < 1e-9);
    // Straight down, +Y is up in the picture and +X to the right.
    let down =
        Pinhole { eye: [0.0, 0.0, 500.0], target: [0.0, 0.0, 0.0], roll_deg: 0.0, fov_y_deg: 30.0 };
    let [u, v] = down.project([10.0, 20.0, 0.0], [300.0, 200.0]).expect("in front");
    assert!(u > 150.0 && v < 100.0, "{u} {v}");
    // 50 mm on 3:2 sees 2 atan(12 / 50) of height.
    let focal = focal_px(50.0, [3000.0, 2000.0]);
    assert!((fov_y(focal, 2000.0) - 2.0 * (12.0f64 / 50.0).atan()).abs() < 1e-12);
    let normal = Pinhole { fov_y_deg: fov_y(focal, 2000.0).to_degrees(), ..camera };
    assert!((normal.focal_35mm([3000.0, 2000.0]) - 50.0).abs() < 1e-9);
}

#[test]
fn ag_ph_02_the_camera_is_found_again_from_its_own_picture() {
    let cameras = [
        // From the quay, a little above the deck.
        Pinhole {
            eye: [300.0, -900.0, 120.0],
            target: [0.0, 0.0, 30.0],
            roll_deg: 0.0,
            fov_y_deg: 20.0,
        },
        // Close, wide, tilted camera.
        Pinhole {
            eye: [-260.0, 180.0, 60.0],
            target: [-20.0, 0.0, 40.0],
            roll_deg: 7.5,
            fov_y_deg: 62.0,
        },
        // From a drone, nearly straight down, turned.
        Pinhole {
            eye: [15.0, -25.0, 700.0],
            target: [0.0, 0.0, 0.0],
            roll_deg: -140.0,
            fov_y_deg: 35.0,
        },
        // From below the waterline looking up.
        Pinhole {
            eye: [200.0, 250.0, -80.0],
            target: [0.0, 0.0, 40.0],
            roll_deg: 2.0,
            fov_y_deg: 45.0,
        },
    ];
    for camera in cameras {
        let matches = matches_of(&camera, &POINTS, SIZE);
        let focal = 0.5 * SIZE[1] / (0.5 * camera.fov_y_deg.to_radians()).tan();
        for lens in [Lens::Given(focal), Lens::Free] {
            let found = solve(&matches, SIZE, lens).unwrap_or_else(|e| panic!("{camera:?}: {e}"));
            assert!(found.rms_px < 1e-4, "{lens:?} {camera:?}: rms {}", found.rms_px);
            assert_same_picture(&camera, &found.camera, 1e-2);
            for k in 0..3 {
                let off = (found.camera.eye[k] - camera.eye[k]).abs();
                assert!(off < 1e-3, "{lens:?}: eye {:?} vs {:?}", found.camera.eye, camera.eye);
            }
            assert!((found.camera.fov_y_deg - camera.fov_y_deg).abs() < 1e-5, "{lens:?}");
            assert!(!found.flat && found.alternative.is_none(), "{lens:?}: {found:?}");
            assert_eq!(found.projected.len(), POINTS.len());
        }
    }
}

#[test]
fn ag_ph_02_pixels_read_off_a_photo_give_the_camera_within_their_error() {
    let camera = Pinhole {
        eye: [300.0, -900.0, 120.0],
        target: [0.0, 0.0, 30.0],
        roll_deg: 1.5,
        fov_y_deg: 20.0,
    };
    // Every pixel is off by up to 3 pixels in u and v, as when read by eye
    // (a fixed pattern, no random numbers).
    let mut matches = matches_of(&camera, &POINTS, SIZE);
    for (i, m) in matches.iter_mut().enumerate() {
        let wave = |k: f64| 3.0 * (k * (i as f64 + 1.0)).sin();
        m.pixel = [m.pixel[0] + wave(2.1), m.pixel[1] + wave(3.7)];
    }
    let focal = 0.5 * SIZE[1] / (0.5 * camera.fov_y_deg.to_radians()).tan();
    let found = solve(&matches, SIZE, Lens::Given(focal)).expect("a camera");
    // The fit cannot be better than the pixels, nor much worse.
    assert!(found.rms_px > 0.5 && found.rms_px < 3.0 * 2f64.sqrt(), "{}", found.rms_px);
    // Among the points the two pictures differ by about what the pixels
    // were off (at most 3 √2 = 4.2), not by more than twice that.
    for p in POINTS {
        let (a, b) =
            (camera.project(p, SIZE).expect("a"), found.camera.project(p, SIZE).expect("b"));
        let off = (a[0] - b[0]).hypot(a[1] - b[1]);
        assert!(off < 2.0 * 3.0 * 2f64.sqrt(), "{p:?}: {off} px");
    }
    let moved = length(sub(found.camera.eye, camera.eye));
    assert!(moved < 0.03 * 950.0, "the eye moved by {moved} mm");
    assert!((found.distance - 950.0).abs() < 60.0, "distance {}", found.distance);
}

#[test]
fn ag_ph_02_points_in_one_plane_are_flagged_and_a_far_camera_has_a_twin() {
    // Four corners and two more points of a deck, all at z = 20.
    let deck: [V3; 6] = [
        [-100.0, -20.0, 20.0],
        [100.0, -20.0, 20.0],
        [100.0, 20.0, 20.0],
        [-100.0, 20.0, 20.0],
        [30.0, 5.0, 20.0],
        [-60.0, -12.0, 20.0],
    ];
    // Close and wide: the perspective tells the camera.
    let near = Pinhole {
        eye: [150.0, -220.0, 160.0],
        target: [0.0, 0.0, 20.0],
        roll_deg: 0.0,
        fov_y_deg: 50.0,
    };
    let focal = |camera: &Pinhole| 0.5 * SIZE[1] / (0.5 * camera.fov_y_deg.to_radians()).tan();
    let found =
        solve(&matches_of(&near, &deck, SIZE), SIZE, Lens::Given(focal(&near))).expect("near");
    assert!(found.flat, "the deck is flat");
    assert!(found.rms_px < 1e-4 && found.alternative.is_none(), "{found:?}");
    assert!(length(sub(found.camera.eye, near.eye)) < 1e-2, "{:?}", found.camera.eye);
    // A hundred times as far with a hundred times the lens: nearly parallel
    // rays, and the camera mirrored at the deck's plane fits nearly as well.
    let far = Pinhole {
        eye: [15_000.0, -22_000.0, 14_020.0],
        target: [0.0, 0.0, 20.0],
        roll_deg: 0.0,
        fov_y_deg: 0.55,
    };
    let found = solve(&matches_of(&far, &deck, SIZE), SIZE, Lens::Given(focal(&far))).expect("far");
    assert!(found.rms_px < 1e-3, "the true camera fits: {}", found.rms_px);
    assert!(length(sub(found.camera.eye, far.eye)) < 30.0, "{:?}", found.camera.eye);
    let (twin, rms) = found.alternative.expect("a second camera");
    assert!(rms > found.rms_px && rms < 1e-3 * SIZE[0].hypot(SIZE[1]), "the twin's error: {rms}");
    // The twin looks at the deck under the same angle from the other side
    // (or from below, which is the same picture turned upside down).
    assert!(length(sub(twin.eye, far.eye)) > 10_000.0, "the twin stands elsewhere: {twin:?}");
}

#[test]
fn ag_ph_02_points_that_fix_no_camera_are_refused() {
    let camera = Pinhole {
        eye: [300.0, -900.0, 120.0],
        target: [0.0, 0.0, 30.0],
        roll_deg: 0.0,
        fov_y_deg: 20.0,
    };
    let matches = matches_of(&camera, &POINTS, SIZE);
    let focal = 5000.0;
    assert_eq!(
        solve(&matches[..3], SIZE, Lens::Given(focal)),
        Err(SolveError::TooFew { got: 3, needed: 4, why: "when the lens is given" })
    );
    assert!(matches!(
        solve(&matches[..5], SIZE, Lens::Free),
        Err(SolveError::TooFew { got: 5, needed: 6, .. })
    ));
    assert!(solve(&matches[..4], SIZE, Lens::Given(focal)).is_ok(), "four points and a lens");
    let many = vec![matches[0]; MAX_MATCHES + 1];
    assert_eq!(solve(&many, SIZE, Lens::Free), Err(SolveError::TooMany));

    let line: Vec<V3> = (0..6).map(|i| [10.0 * f64::from(i), 5.0 * f64::from(i), 0.0]).collect();
    let on_a_line = matches_of(&camera, &line, SIZE);
    assert_eq!(solve(&on_a_line, SIZE, Lens::Free), Err(SolveError::OnALine));
    let mut one_spot = matches.clone();
    for m in &mut one_spot {
        m.pixel = [100.0, 100.0];
    }
    assert_eq!(solve(&one_spot, SIZE, Lens::Free), Err(SolveError::PixelsOnALine));

    let mut broken = matches.clone();
    broken[2].model[1] = f64::NAN;
    assert_eq!(solve(&broken, SIZE, Lens::Free), Err(SolveError::NotFinite));
    for (size, lens) in [
        ([0.0, 3024.0], Lens::Free),
        ([4032.0, f64::INFINITY], Lens::Free),
        (SIZE, Lens::Given(0.0)),
        (SIZE, Lens::Given(f64::NAN)),
    ] {
        assert_eq!(solve(&matches, size, lens), Err(SolveError::BadPicture), "{size:?} {lens:?}");
    }
}

/// The pixels may be given in any scale: half the picture, half the pixels,
/// the same camera.
#[test]
fn ag_ph_02_the_scale_of_the_pixels_does_not_matter() {
    let camera = Pinhole {
        eye: [-260.0, 180.0, 60.0],
        target: [-20.0, 0.0, 40.0],
        roll_deg: 7.5,
        fov_y_deg: 62.0,
    };
    let half = [SIZE[0] / 2.0, SIZE[1] / 2.0];
    let found = solve(&matches_of(&camera, &POINTS, half), half, Lens::Free).expect("a camera");
    assert_same_picture(&camera, &found.camera, 1e-2);
    assert!((found.camera.focal_35mm(half) - camera.focal_35mm(SIZE)).abs() < 1e-4);
}

// ---------------------------------------------------------------------------
// AG-PH-05: the fine adjustment with edges, a start camera and k1
// ---------------------------------------------------------------------------

/// The camera from the quay of the tests above.
const QUAY: Pinhole = Pinhole {
    eye: [300.0, -900.0, 120.0],
    target: [0.0, 0.0, 30.0],
    roll_deg: 1.5,
    fov_y_deg: 20.0,
};

/// Lines of the ship of `POINTS`: keel, both deck edges, the mast, a line
/// of the deck house.
fn lines() -> Vec<Vec<V3>> {
    vec![
        vec![[-120.0, 0.0, 0.0], [120.0, 0.0, 12.0]],
        vec![[-110.0, 18.0, 20.0], [90.0, 16.0, 22.0]],
        vec![[-110.0, -18.0, 20.0], [0.0, -19.0, 21.0], [90.0, -16.0, 22.0]],
        vec![[10.0, 0.0, 22.0], [10.0, 0.0, 95.0]],
        vec![[-30.0, 12.0, 48.0], [40.0, 0.0, 60.0]],
    ]
}

/// `count` pixels along every line of `lines` as `view` draws it, between
/// a tenth and nine tenths of its length (no end is where a pixel is), each
/// moved across the picture by `noise(i)` pixels.
fn edges_of(
    view: &PhotoView,
    lines: &[Vec<V3>],
    count: usize,
    noise: &dyn Fn(usize) -> [f64; 2],
) -> Vec<Edge> {
    lines
        .iter()
        .map(|line| {
            let pixels = (0..count)
                .map(|i| {
                    // A place along the polyline by the share of its points.
                    let share = 0.1 + 0.8 * i as f64 / (count - 1).max(1) as f64;
                    let at = share * (line.len() - 1) as f64;
                    let k = (at.floor() as usize).min(line.len() - 2);
                    let point = add_scaled(line[k], sub(line[k + 1], line[k]), at - k as f64);
                    let ([u, v], _) = view.project(point, SIZE).expect("in the picture");
                    let [du, dv] = noise(i);
                    [u + du, v + dv]
                })
                .collect();
            Edge { model: line.clone(), pixels }
        })
        .collect()
}

fn focal_of(camera: &Pinhole) -> f64 {
    0.5 * SIZE[1] / (0.5 * camera.fov_y_deg.to_radians()).tan()
}

/// The largest distance between where two cameras put the points of
/// `POINTS`.
fn apart(a: &Pinhole, b: &Pinhole) -> f64 {
    POINTS
        .iter()
        .map(|p| {
            let (pa, pb) = (a.project(*p, SIZE).expect("a"), b.project(*p, SIZE).expect("b"));
            (pa[0] - pb[0]).hypot(pa[1] - pb[1])
        })
        .fold(0.0, f64::max)
}

#[test]
fn ag_ph_05_pixels_on_lines_bring_a_camera_found_before_onto_the_photo() {
    let exact = PhotoView { pinhole: QUAY, optics: Optics::default() };
    let edges = edges_of(&exact, &lines(), 6, &|_| [0.0, 0.0]);
    // A camera some tens of pixels off: moved and turned a little.
    let off = Pinhole { eye: [315.0, -920.0, 130.0], roll_deg: 2.5, ..QUAY };
    assert!(apart(&QUAY, &off) > 20.0, "{} px", apart(&QUAY, &off));
    let start = PhotoView { pinhole: off, optics: Optics::default() };
    let refine = Refine { start: Some(start), k1: false };
    let found =
        solve_with(&[], &edges, SIZE, Lens::Given(focal_of(&QUAY)), refine).expect("a camera");
    assert!(found.rms_px < 1e-3, "rms {}", found.rms_px);
    assert!(apart(&QUAY, &found.camera) < 0.05, "{} px", apart(&QUAY, &found.camera));
    assert_eq!(found.edge_errors.iter().map(Vec::len).collect::<Vec<_>>(), [6; 5]);
    assert!(found.projected.is_empty() && found.alternative.is_none(), "{found:?}");
    assert_eq!(found.optics, Optics::default());
}

#[test]
fn ag_ph_05_pixels_on_lines_make_a_camera_from_read_points_finer() {
    // Points read by eye are off by up to 3 pixels, pixels on lines by up
    // to 1 (a line is easier to hit than a corner); fixed patterns.
    let mut matches = matches_of(&QUAY, &POINTS, SIZE);
    for (i, m) in matches.iter_mut().enumerate() {
        let wave = |k: f64| 3.0 * (k * (i as f64 + 1.0)).sin();
        m.pixel = [m.pixel[0] + wave(2.1), m.pixel[1] + wave(3.7)];
    }
    let lens = Lens::Given(focal_of(&QUAY));
    let points_only = solve(&matches, SIZE, lens).expect("from points");
    let view = PhotoView { pinhole: QUAY, optics: Optics::default() };
    let noise = |i: usize| [(1.3 * i as f64).sin(), (2.9 * i as f64).cos()];
    let edges = edges_of(&view, &lines(), 20, &noise);
    let with_lines =
        solve_with(&matches, &edges, SIZE, lens, Refine::default()).expect("with lines");
    let (before, after) = (apart(&QUAY, &points_only.camera), apart(&QUAY, &with_lines.camera));
    assert!(after < 0.5 * before, "{before} px from points alone, {after} px with lines");
    assert!(after < 1.5, "{after} px");
}

#[test]
fn ag_ph_05_k1_is_found_where_points_and_lines_are_enough() {
    // A wide lens with a barrel distortion.
    let wide = Pinhole {
        eye: [-260.0, 180.0, 60.0],
        target: [-20.0, 0.0, 40.0],
        roll_deg: 7.5,
        fov_y_deg: 62.0,
    };
    let view = PhotoView { pinhole: wide, optics: Optics { center: [0.5, 0.5], k1: -0.12 } };
    let matches: Vec<Match> = POINTS
        .iter()
        .map(|p| Match { pixel: view.project(*p, SIZE).expect("in the picture").0, model: *p })
        .collect();
    let edges = edges_of(&view, &lines(), 12, &|_| [0.0, 0.0]);
    let found = solve_with(&matches, &edges, SIZE, Lens::Free, Refine { start: None, k1: true })
        .expect("a camera");
    assert!((found.optics.k1 + 0.12).abs() < 1e-3, "k1 {}", found.optics.k1);
    assert!(found.rms_px < 0.05, "rms {}", found.rms_px);
    // The camera found puts the points where `PhotoView::project` (the
    // convention of render) puts them with what was found.
    let solved = PhotoView { pinhole: found.camera, optics: found.optics };
    for (m, projected) in matches.iter().zip(&found.projected) {
        let (pixel, _) = solved.project(m.model, SIZE).expect("in the picture");
        assert!((pixel[0] - projected[0]).hypot(pixel[1] - projected[1]) < 1e-6, "{m:?}");
        assert!((pixel[0] - m.pixel[0]).hypot(pixel[1] - m.pixel[1]) < 0.1, "{m:?}");
    }
    // Without k1 the same pixels leave a larger error.
    let pinhole = solve_with(&matches, &edges, SIZE, Lens::Free, Refine::default()).expect("pin");
    assert!(pinhole.rms_px > 20.0 * found.rms_px.max(0.01), "{} px", pinhole.rms_px);
}

#[test]
fn ag_ph_05_lines_that_fix_no_camera_are_refused() {
    let view = PhotoView { pinhole: QUAY, optics: Optics::default() };
    let start = Refine { start: Some(view), k1: false };
    let lens = Lens::Given(focal_of(&QUAY));
    let mut edges = edges_of(&view, &lines(), 2, &|_| [0.0, 0.0]);
    let short = vec![Edge { model: vec![[0.0, 0.0, 0.0]], pixels: vec![[1.0, 1.0]] }];
    assert_eq!(solve_with(&[], &short, SIZE, lens, start), Err(SolveError::ShortEdge(0)));
    // Without a start camera the points are needed as before.
    let three = matches_of(&QUAY, &POINTS[..3], SIZE);
    assert!(matches!(
        solve_with(&three, &edges, SIZE, lens, Refine::default()),
        Err(SolveError::TooFew { got: 3, needed: 4, .. })
    ));
    // With one, eight equations: seven pixels are too few.
    edges.truncate(4);
    edges[3].pixels.pop();
    assert!(matches!(
        solve_with(&[], &edges, SIZE, lens, start),
        Err(SolveError::TooFewEquations { got: 7, needed: 8, .. })
    ));
    // k1 asks for twelve.
    let k1 = Refine { k1: true, ..start };
    assert!(matches!(
        solve_with(&[], &edges, SIZE, lens, k1),
        Err(SolveError::TooFewEquations { got: 7, needed: 12, .. })
    ));
    // Pixels on the keel alone fix no camera: its model points lie on one line.
    let keel = edges_of(&view, &lines()[..1], 10, &|_| [0.0, 0.0]);
    assert_eq!(solve_with(&[], &keel, SIZE, lens, start), Err(SolveError::OnALine));
}

#[test]
fn ag_ph_05_a_misread_pixel_does_not_pull_the_camera() {
    // Exact points and pixels on lines, one pixel read 15 px beside its
    // line: weighted down, it moves the camera by a fifth of a pixel and the
    // focal length by half a percent (counted fully: 1.4 px and 4.3 %).
    let matches = matches_of(&QUAY, &POINTS, SIZE);
    let view = PhotoView { pinhole: QUAY, optics: Optics::default() };
    let mut edges = edges_of(&view, &lines(), 6, &|_| [0.0, 0.0]);
    edges[3].pixels[2][0] += 15.0;
    let found =
        solve_with(&matches, &edges, SIZE, Lens::Free, Refine::default()).expect("a camera");
    assert!(apart(&QUAY, &found.camera) < 0.3, "{} px", apart(&QUAY, &found.camera));
    let focal = focal_of(&found.camera) / focal_of(&QUAY);
    assert!((focal - 1.0).abs() < 1e-2, "focal length off by {focal}");
    // The misread pixel keeps nearly its whole error, the others little.
    assert!((found.edge_errors[3][2] - 15.0).abs() < 1.0, "{:?}", found.edge_errors[3]);
    let rest = found.edge_errors.iter().flatten().filter(|e| **e < 5.0);
    assert!(rest.clone().count() == 29 && rest.fold(0.0, |a, e| e.max(a)) < 0.5, "{found:?}");
}

#[test]
fn ag_ph_05_k1_says_how_well_the_pixels_fix_it() {
    // The camera of the test above with a longer lens: the ship fills the
    // picture, points and lines reach three quarters of the way to the
    // corners, k1 is fixed.
    let wide = Pinhole {
        eye: [-260.0, 180.0, 60.0],
        target: [-20.0, 0.0, 40.0],
        roll_deg: 7.5,
        fov_y_deg: 30.0,
    };
    let noise = |i: usize| [(1.3 * i as f64).sin(), (2.9 * i as f64).cos()];
    let fit = |pinhole: Pinhole| {
        let view = PhotoView { pinhole, optics: Optics { center: [0.5, 0.5], k1: -0.05 } };
        let matches: Vec<Match> = POINTS
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let [u, v] = view.project(*p, SIZE).expect("in the picture").0;
                let [du, dv] = noise(i + 40);
                Match { pixel: [u + du, v + dv], model: *p }
            })
            .collect();
        let edges = edges_of(&view, &lines(), 12, &noise);
        let refine = Refine { start: None, k1: true };
        solve_with(&matches, &edges, SIZE, Lens::Free, refine).expect("a camera")
    };
    let fixed = fit(wide);
    let k1 = fixed.k1.expect("k1 was found");
    assert!(k1.sigma < 0.01 && k1.reach > 0.6, "{k1:?}");
    // The pinhole leaves a clearly larger error (0.92 against 0.70 px).
    assert!(k1.pinhole_rms_px > 1.25 * fixed.rms_px, "{fixed:?}");
    assert!((fixed.optics.k1 + 0.05).abs() < 3.0 * k1.sigma, "{fixed:?}");
    // The ship from far away with a long lens fills the middle of the
    // picture: k1, the focal length and the distance stand in for each
    // other, and the k1 found is far off (−0.86 here) with a sigma to match.
    let far = Pinhole {
        eye: [900.0, -2700.0, 360.0],
        target: [0.0, 0.0, 30.0],
        roll_deg: 1.5,
        fov_y_deg: 9.0,
    };
    let open = fit(far);
    let far_k1 = open.k1.expect("k1 was found");
    assert!(far_k1.reach < 0.5 && far_k1.sigma > 20.0 * k1.sigma, "{far_k1:?}");
    assert!((open.optics.k1 + 0.05).abs() < 3.0 * far_k1.sigma, "{open:?}");
    // Without solve_k1 nothing is said about it.
    let matches = matches_of(&QUAY, &POINTS, SIZE);
    assert_eq!(solve(&matches, SIZE, Lens::Free).expect("a camera").k1, None);
}

#[test]
fn ag_ph_05_k1_that_takes_up_model_errors_lowers_the_error_little() {
    const SAG: f64 = 0.3;
    const OFF: f64 = 0.3;
    // The lens of the test above, filled picture, but without distortion,
    // and the original differs from the model: its lines sag by 0.3 mm in
    // the middle, its points are up to 0.3 mm elsewhere. k1 finds −0.06 at
    // nearly three sigma (the sigma sees reading errors, not these), but the
    // pinhole explains the pixels nearly as well (2.92 against 2.73 px).
    let view = PhotoView {
        pinhole: Pinhole {
            eye: [-260.0, 180.0, 60.0],
            target: [-20.0, 0.0, 40.0],
            roll_deg: 7.5,
            fov_y_deg: 30.0,
        },
        optics: Optics::default(),
    };
    let original: Vec<Vec<V3>> = lines()
        .into_iter()
        .map(|line| {
            let (a, b) = (line[0], line[line.len() - 1]);
            let middle = add_scaled(a, sub(b, a), 0.5);
            vec![a, [middle[0], middle[1], middle[2] - SAG], b]
        })
        .collect();
    let mut edges = edges_of(&view, &original, 12, &|_| [0.0, 0.0]);
    for (edge, line) in edges.iter_mut().zip(lines()) {
        edge.model = line;
    }
    let matches: Vec<Match> = POINTS
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let moved =
                [p[0] + OFF * (1.7 * i as f64).sin(), p[1], p[2] + OFF * (2.3 * i as f64).cos()];
            Match { pixel: view.project(moved, SIZE).expect("in the picture").0, model: *p }
        })
        .collect();
    let found = solve_with(&matches, &edges, SIZE, Lens::Free, Refine { start: None, k1: true })
        .expect("a camera");
    let k1 = found.k1.expect("k1 was found");
    assert!(found.optics.k1.abs() > 2.0 * k1.sigma && k1.reach > 0.6, "{found:?}");
    assert!(k1.pinhole_rms_px < 1.1 * found.rms_px, "{found:?}");
}

#[test]
fn ag_ph_05_k1_that_takes_up_a_focal_length_given_wrong_is_found_out() {
    // A pinhole whose focal length is given 5 % short, pixels on lines read
    // to half a pixel: k1 and the camera's place make up for it as far as
    // they can (0.90 px), the pinhole with the focal length found does far
    // better (0.34 px) and finds it again.
    let view = PhotoView {
        pinhole: Pinhole {
            eye: [-260.0, 180.0, 60.0],
            target: [-20.0, 0.0, 40.0],
            roll_deg: 7.5,
            fov_y_deg: 30.0,
        },
        optics: Optics::default(),
    };
    let noise = |i: usize| [0.5 * (1.3 * i as f64).sin(), 0.5 * (2.9 * i as f64).cos()];
    let edges = edges_of(&view, &lines(), 12, &noise);
    let start = Refine { start: Some(view), k1: true };
    let short = Lens::Given(0.95 * focal_of(&view.pinhole));
    let found = solve_with(&[], &edges, SIZE, short, start).expect("a camera");
    let k1 = found.k1.expect("k1 was found");
    let (free_rms, focal_mm) = k1.free_focal.expect("the lens was given");
    assert!(free_rms < 1.1 * found.rms_px, "{found:?}");
    let true_mm = focal_of(&view.pinhole) * crate::photo::FILM_DIAGONAL_MM / SIZE[0].hypot(SIZE[1]);
    assert!((focal_mm / true_mm - 1.0).abs() < 1e-2, "{focal_mm} mm, not {true_mm}");
    // With the focal length found, nothing of that kind is said.
    let free = solve_with(&[], &edges, SIZE, Lens::Free, start).expect("a camera");
    assert_eq!(free.k1.expect("k1 was found").free_focal, None);
}
