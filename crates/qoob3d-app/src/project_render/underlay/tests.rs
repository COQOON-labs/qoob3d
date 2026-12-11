use super::*;

/// A picture of `w` x `h` pixels whose pixel (x, y) is (x, y, 7, 255).
fn numbered(w: usize, h: usize) -> Pixels {
    let rgba = (0..h).flat_map(|y| (0..w).flat_map(move |x| [x as u8, y as u8, 7, 255])).collect();
    Pixels { size: [w, h], rgba }
}

/// AG-MC-23: the eight EXIF orientations, by where the corners of the
/// stored picture are shown (TIFF 6.0: "the 0th row is the visual top, the
/// 0th column the visual left-hand side" for 1, and so on).
#[test]
fn a_photo_is_turned_as_its_orientation_says() {
    // Stored 3 x 2: corners a = (0, 0), b = (2, 0), c = (0, 1), d = (2, 1).
    let corners = |orientation: u16| {
        let shown = numbered(3, 2).turned(orientation);
        let [w, h] = shown.size;
        let id = |x: usize, y: usize| match shown.at(x, y) {
            [0, 0, ..] => 'a',
            [2, 0, ..] => 'b',
            [0, 1, ..] => 'c',
            [2, 1, ..] => 'd',
            other => panic!("{other:?}"),
        };
        // Top left, top right, bottom left, bottom right of what is shown.
        ([w, h], [id(0, 0), id(w - 1, 0), id(0, h - 1), id(w - 1, h - 1)])
    };
    assert_eq!(corners(1), ([3, 2], ['a', 'b', 'c', 'd']));
    assert_eq!(corners(2), ([3, 2], ['b', 'a', 'd', 'c']), "mirrored left to right");
    assert_eq!(corners(3), ([3, 2], ['d', 'c', 'b', 'a']), "upside down");
    assert_eq!(corners(4), ([3, 2], ['c', 'd', 'a', 'b']), "mirrored top to bottom");
    assert_eq!(corners(5), ([2, 3], ['a', 'c', 'b', 'd']), "mirrored along the diagonal");
    // 6: the stored top is the visual right-hand side (a quarter turn
    // clockwise to display it).
    assert_eq!(corners(6), ([2, 3], ['c', 'a', 'd', 'b']));
    assert_eq!(corners(7), ([2, 3], ['d', 'b', 'c', 'a']));
    // 8: the stored top is the visual left-hand side.
    assert_eq!(corners(8), ([2, 3], ['b', 'd', 'a', 'c']));
    assert_eq!(corners(0), corners(1), "an unknown value is upright");
}

/// AG-MC-23: scaling down averages, scaling up repeats.
#[test]
fn a_photo_is_scaled_by_averaging_what_a_pixel_covers() {
    // 4 x 2 → 2 x 1: columns 0..2 and 2..4 over both rows; x averages to
    // 0.5 → 1 (rounded half up) and 2.5 → 3, y to 0.5 → 1.
    let small = numbered(4, 2).scaled([2, 1]);
    assert_eq!(small, [1, 1, 7, 255, 3, 1, 7, 255]);
    // 2 x 1 → 4 x 2: every pixel twice in both directions.
    let large = numbered(2, 1).scaled([4, 2]);
    let row = [0, 0, 7, 255, 0, 0, 7, 255, 1, 0, 7, 255, 1, 0, 7, 255];
    assert_eq!(large, [row, row].concat());
    // 3 → 2 columns: pixel 0 covers columns 0..2, pixel 1 columns 1..3.
    assert_eq!(numbered(3, 1).scaled([2, 1]), [1, 0, 7, 255, 2, 0, 7, 255]);
}

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../qoob3d-core/tests/fixtures/photo").join(name)
}

/// AG-MC-23: the fixtures of `qoob3d-core` are 64 x 48 pixels with the
/// colour (4x, 5y, 120) at (x, y); `turned.*` is stored like that and
/// displayed a quarter turn clockwise (orientation 6), 48 x 64: the pixel
/// shown at (x, y) is the stored one at (y, 47 − x).
#[test]
fn photos_load_as_they_are_displayed() {
    let scratch = std::env::temp_dir().join(format!("qoob3d-underlay-{}", std::process::id()));
    let near = |got: u8, wanted: usize, tol: u8| got.abs_diff(wanted as u8) <= tol;
    let rgba = load(&fixture("upright.png"), &scratch, [64, 48], None).expect("a PNG");
    for (x, y) in [(0usize, 0usize), (63, 0), (10, 40), (63, 47)] {
        let i = (y * 64 + x) * 4;
        assert_eq!(rgba[i..i + 4], [(4 * x) as u8, (5 * y) as u8, 120, 255], "({x}, {y})");
    }
    // Half the size: the mean of 2 x 2 pixels, (4 (2x + 0.5), 5 (2y + 0.5)).
    let half = load(&fixture("upright.png"), &scratch, [32, 24], None).expect("a PNG");
    assert_eq!(half[(5 * 32 + 7) * 4..][..4], [58, 53, 120, 255]);
    let wrong = load(&fixture("upright.png"), &scratch, [64, 64], None).expect_err("another ratio");
    assert!(format!("{wrong:#}").contains("64 x 48"), "{wrong:#}");

    // JPEG and HEIC need the system's decoder; lossy, so within 12 levels.
    if !Path::new(SIPS).is_file() {
        eprintln!("skipping JPEG and HEIC: no {SIPS}");
        return;
    }
    for name in ["upright.jpg", "upright.heic"] {
        let rgba = load(&fixture(name), &scratch, [64, 48], None).expect(name);
        for (x, y) in [(8usize, 8usize), (50, 10), (10, 40), (55, 40)] {
            let i = (y * 64 + x) * 4;
            assert!(
                near(rgba[i], 4 * x, 12) && near(rgba[i + 1], 5 * y, 12),
                "{name} ({x}, {y}): {:?}",
                &rgba[i..i + 4]
            );
        }
    }
    for name in ["turned.jpg", "turned.heic"] {
        let rgba = load(&fixture(name), &scratch, [48, 64], None).expect(name);
        for (x, y) in [(8usize, 8usize), (40, 10), (10, 55), (40, 55)] {
            let i = (y * 48 + x) * 4;
            assert!(
                near(rgba[i], 4 * y, 12) && near(rgba[i + 1], 5 * (47 - x), 12),
                "{name} ({x}, {y}): {:?}",
                &rgba[i..i + 4]
            );
        }
        assert!(
            load(&fixture(name), &scratch, [64, 48], None).is_err(),
            "{name} is upright 48 x 64"
        );
    }
    let left: Vec<_> =
        std::fs::read_dir(&scratch).map(|d| d.flatten().collect()).unwrap_or_default();
    assert!(left.is_empty(), "nothing is left in the scratch folder: {left:?}");
    let _ = std::fs::remove_dir_all(&scratch);
}
