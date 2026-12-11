//! The photo reader against files other programs wrote (AG-PH-01): Pillow
//! (JPEG, PNG) and macOS `sips` (HEIC), see `tests/fixtures/README.md`.

use std::io::Cursor;
use std::path::PathBuf;

use qoob3d_core::photo::{FILM_DIAGONAL_MM, FocalSource, Format, PhotoError, PhotoInfo, read};

const FILES: [&str; 7] = [
    "upright.jpg",
    "turned.jpg",
    "sensor.jpg",
    "plain.jpg",
    "upright.png",
    "upright.heic",
    "turned.heic",
];

fn bytes(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/photo").join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn info_of(bytes: &[u8]) -> Result<PhotoInfo, PhotoError> {
    read(&mut Cursor::new(bytes), bytes.len() as u64)
}

fn info(name: &str) -> PhotoInfo {
    info_of(&bytes(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// The tags every fixture with EXIF carries.
fn assert_camera(photo: &PhotoInfo, name: &str) {
    assert_eq!(photo.make.as_deref(), Some("Qoob Optics"), "{name}");
    assert_eq!(photo.model.as_deref(), Some("Testcam 5"), "{name}");
    assert_eq!(photo.lens.as_deref(), Some("Testcam 5 back camera 5.7mm f/1.8"), "{name}");
    assert_eq!(photo.taken.as_deref(), Some("2026:08:14 10:22:33"), "{name}");
    assert_eq!(photo.focal_mm, Some(5.7), "{name}");
}

#[test]
fn ag_ph_01_upright_photos_of_three_formats_say_the_same() {
    for (name, format) in [
        ("upright.jpg", Format::Jpeg),
        ("upright.png", Format::Png),
        ("upright.heic", Format::Heif),
    ] {
        let photo = info(name);
        assert_eq!((photo.format, photo.size), (format, [64, 48]), "{name}");
        assert_eq!(photo.orientation, Some(1), "{name}");
        assert_camera(&photo, name);
        assert_eq!(photo.focal_35mm, Some((26.0, FocalSource::Exif)), "{name}");
        // 4:3: three fifths of the diagonal are height.
        let fov = 2.0 * (0.5 * FILM_DIAGONAL_MM / 26.0 * 0.6).atan().to_degrees();
        let got = photo.fov_y_deg().expect("a field of view");
        assert!((got - fov).abs() < 1e-9, "{name}: {got} vs {fov}");
    }
}

#[test]
fn ag_ph_01_a_turned_photo_has_the_size_it_is_displayed_with() {
    // JPEG: the EXIF orientation turns it; HEIC: the container does.
    for name in ["turned.jpg", "turned.heic"] {
        let photo = info(name);
        assert_eq!(photo.size, [48, 64], "{name}");
        assert_eq!(photo.orientation, Some(6), "{name}");
        assert_camera(&photo, name);
        // Upright 3:4: four fifths of the diagonal are height.
        let fov = 2.0 * (0.5 * FILM_DIAGONAL_MM / 26.0 * 0.8).atan().to_degrees();
        let got = photo.fov_y_deg().expect("a field of view");
        assert!((got - fov).abs() < 1e-9, "{name}: {got} vs {fov}");
    }
}

#[test]
fn ag_ph_01_the_sensor_size_gives_the_equivalent_focal_length() {
    let photo = info("sensor.jpg");
    assert_camera(&photo, "sensor.jpg");
    // 5.7 mm on a sensor with a diagonal of 9.5 mm.
    let (focal, source) = photo.focal_35mm.expect("from the sensor");
    assert_eq!(source, FocalSource::Sensor);
    assert!((focal - 5.7 * FILM_DIAGONAL_MM / 9.5).abs() < 1e-6, "{focal}");
}

#[test]
fn ag_ph_01_a_photo_without_exif_has_its_size_only() {
    let photo = info("plain.jpg");
    assert_eq!((photo.format, photo.size), (Format::Jpeg, [64, 48]));
    assert_eq!((photo.orientation, photo.focal_mm, photo.focal_35mm), (None, None, None));
    assert_eq!(photo.fov_y_deg(), None);
    assert_eq!((photo.make, photo.model), (None, None));
}

/// Cut anywhere or with any one byte turned over, a file is read or
/// refused, never a panic and never more memory than the file has.
#[test]
fn ag_ph_01_damaged_photos_are_refused_or_read_never_a_panic() {
    for name in FILES {
        let whole = bytes(name);
        for cut in 0..whole.len() {
            let _ = info_of(&whole[..cut]);
        }
        let mut damaged = whole.clone();
        for at in 0..whole.len() {
            for flip in [0xFF, 0x01, 0x80] {
                damaged[at] = whole[at] ^ flip;
                let _ = info_of(&damaged);
            }
            damaged[at] = whole[at];
        }
        // A length that claims more than there is.
        let _ = read(&mut Cursor::new(&whole), u64::MAX);
    }
    assert!(matches!(info_of(b""), Err(PhotoError::Unsupported)));
    assert!(matches!(info_of(b"GIF89a, not a photo format we read"), Err(PhotoError::Unsupported)));
}

/// Opt-in: real photos against macOS `sips` (`QOOB3D_PHOTOS`, paths
/// separated by `:`). `sips` reports the stored size, so the sides are
/// compared whichever way the picture is turned.
#[test]
fn ag_ph_01_real_photos_have_the_size_sips_reports() {
    let Some(paths) = std::env::var_os("QOOB3D_PHOTOS") else { return };
    for path in std::env::split_paths(&paths) {
        let mut file =
            std::fs::File::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let len = file.metadata().map_or(0, |m| m.len());
        let photo = read(&mut file, len).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let sips = std::process::Command::new("sips")
            .args(["-g", "pixelWidth", "-g", "pixelHeight"])
            .arg(&path)
            .output()
            .expect("sips runs");
        let text = String::from_utf8_lossy(&sips.stdout);
        let side = |key: &str| -> u32 {
            let line = text.lines().find(|l| l.contains(key)).unwrap_or_default();
            line.rsplit(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0)
        };
        let mut expected = [side("pixelWidth"), side("pixelHeight")];
        let mut got = photo.size;
        expected.sort_unstable();
        got.sort_unstable();
        assert_eq!(got, expected, "{}: {photo:?}", path.display());
        println!(
            "{}: {:?} {:?} mm, 35 mm: {:?}",
            path.display(),
            photo.size,
            photo.focal_mm,
            photo.focal_35mm
        );
    }
}
