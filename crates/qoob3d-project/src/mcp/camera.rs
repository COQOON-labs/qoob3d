//! The camera of a photo as the tools take it (AG-MC-17, AG-MC-24):
//! `{eye, target, roll_deg?}` or the pose of photogrammetry `{rotation,
//! translation}`, a lens (`fov_deg`, `focal_mm` or `focal_px`) and what the
//! lens adds to a pinhole (`center`, `k1`). `render` gets it as flags of
//! `render-project`, `camera_edges` as the camera of `qoob3d-core`.

use qoob3d_core::photo::optics::{Optics, PhotoView};
use qoob3d_core::photo::solve::{self, Pinhole};
use serde_json::Value;

use super::render::{number, object, point};

const KEYS: [&str; 11] = [
    "eye",
    "target",
    "roll_deg",
    "rotation",
    "translation",
    "fov_deg",
    "focal_mm",
    "focal_px",
    "image_size",
    "center",
    "k1",
];
/// The lens of a camera without one: a normal lens (35 mm equivalent).
const DEFAULT_FOCAL_MM: f64 = 50.0;
/// Vertical fields of view a camera can have, degrees.
const FOV: std::ops::RangeInclusive<f64> = 1.0..=170.0;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Lens {
    /// Vertical field of view, degrees.
    Fov(f64),
    /// 35 mm equivalent focal length on the picture's diagonal, mm.
    FocalMm(f64),
}

/// A photo camera of a call, checked.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Camera {
    eye: [f64; 3],
    target: [f64; 3],
    roll_deg: f64,
    lens: Lens,
    /// Whether the call named a lens.
    lens_given: bool,
    optics: Optics,
    /// The picture `focal_px` and `center` refer to: its aspect ratio is
    /// that of the photo.
    pub(super) image_size: Option<[f64; 2]>,
}

/// `value` as two numbers.
fn pair(value: &Value) -> Option<[f64; 2]> {
    let numbers: Vec<f64> = value.as_array()?.iter().map(Value::as_f64).collect::<Option<_>>()?;
    numbers.try_into().ok()
}

impl Camera {
    /// The camera of `camera: {…}`, `None` if it is not given.
    pub(super) fn parse(value: &Value) -> Result<Option<Self>, String> {
        let Some(camera) = object(value, "camera", &KEYS)? else {
            return Ok(None);
        };
        let field = |key: &str| camera.get(key).unwrap_or(&Value::Null);
        let given = |key: &str| !field(key).is_null();

        let image_size = match field("image_size") {
            Value::Null => None,
            value => Some(pair(value).filter(|size| size.iter().all(|v| *v >= 1.0)).ok_or(
                "camera.image_size must be [width, height] in pixels: the picture focal_px \
                 and center refer to",
            )?),
        };
        let needs_size = |key: &str| {
            image_size.ok_or_else(|| {
                format!("camera.{key} is in pixels of the photo: give camera.image_size as well")
            })
        };

        let fov = number(field("fov_deg"), "camera.fov_deg", FOV)?;
        let focal_mm = number(field("focal_mm"), "camera.focal_mm", 4.0..=2000.0)?;
        let focal_px = number(field("focal_px"), "camera.focal_px", 1.0..=1e7)?;
        let lens = match (fov, focal_mm, focal_px) {
            (None, None, None) => Lens::FocalMm(DEFAULT_FOCAL_MM),
            (Some(fov), None, None) => Lens::Fov(fov),
            (None, Some(focal), None) => Lens::FocalMm(focal),
            (None, None, Some(focal)) => {
                let fov = solve::fov_y(focal, needs_size("focal_px")?[1]).to_degrees();
                if !FOV.contains(&fov) {
                    return Err(format!(
                        "camera.focal_px and image_size give a field of view of {fov:.2} \
                         degrees: it must be between 1 and 170"
                    ));
                }
                Lens::Fov(fov)
            }
            _ => return Err("camera takes fov_deg or focal_mm or focal_px, not several".to_owned()),
        };

        let center = match field("center") {
            Value::Null => [0.5, 0.5],
            value => {
                let [w, h] = needs_size("center")?;
                let wrong = "camera.center must be [cx, cy] in pixels of image_size, at most \
                             one picture outside it";
                let [cx, cy] = pair(value).ok_or(wrong)?;
                let shares = [cx / w, cy / h];
                if !shares.iter().all(|share| (-1.0..=2.0).contains(share)) {
                    return Err(wrong.to_owned());
                }
                shares
            }
        };
        let k1 = number(field("k1"), "camera.k1", -10.0..=10.0)?.unwrap_or(0.0);

        let (eye, target, roll_deg) = if given("rotation") || given("translation") {
            if let Some(other) = ["eye", "target", "roll_deg"].into_iter().find(|key| given(key)) {
                return Err(format!(
                    "camera takes eye and target or rotation and translation, not {other} with \
                     a rotation"
                ));
            }
            let wrong = "camera.rotation must be a rotation matrix [[..], [..], [..]] that \
                         turns model coordinates into the camera's (x right, y down, z along \
                         the view): three rows of length 1, square to each other, no mirror";
            let rows = field("rotation").as_array().filter(|rows| rows.len() == 3).ok_or(wrong)?;
            let mut rotation = [[0.0; 3]; 3];
            for (row, value) in rotation.iter_mut().zip(rows) {
                *row = point(value, "camera.rotation").map_err(|_| wrong.to_owned())?;
            }
            let translation = point(field("translation"), "camera.translation")?;
            let pinhole = Pinhole::from_extrinsics(rotation, translation, 0.0).ok_or(wrong)?;
            (pinhole.eye, pinhole.target, pinhole.roll_deg)
        } else {
            let (eye, target) =
                (point(field("eye"), "camera.eye")?, point(field("target"), "camera.target")?);
            if eye == target {
                return Err("camera.eye and camera.target are the same point".to_owned());
            }
            let roll = number(field("roll_deg"), "camera.roll_deg", -360.0..=360.0)?;
            (eye, target, roll.unwrap_or(0.0))
        };
        Ok(Some(Self {
            eye,
            target,
            roll_deg,
            lens,
            lens_given: fov.is_some() || focal_mm.is_some() || focal_px.is_some(),
            optics: Optics { center, k1 },
            image_size,
        }))
    }

    /// The flags of `render-project` for this camera.
    pub(super) fn flags(&self) -> Vec<String> {
        let numbers: Vec<String> =
            self.eye.iter().chain(&self.target).map(f64::to_string).collect();
        let mut flags = vec![format!("--camera={}", numbers.join(","))];
        match self.lens {
            Lens::Fov(fov) => flags.push(format!("--fov={fov}")),
            Lens::FocalMm(focal) if self.lens_given => flags.push(format!("--focal={focal}")),
            Lens::FocalMm(_) => {}
        }
        if self.roll_deg != 0.0 {
            flags.push(format!("--roll={}", self.roll_deg));
        }
        if self.optics.center != [0.5, 0.5] {
            flags.push(format!("--center={},{}", self.optics.center[0], self.optics.center[1]));
        }
        if self.optics.k1 != 0.0 {
            flags.push(format!("--k1={}", self.optics.k1));
        }
        flags
    }

    /// The camera for a picture of `size` pixels.
    pub(super) fn view(&self, size: [f64; 2]) -> PhotoView {
        let fov_y_deg = match self.lens {
            Lens::Fov(fov) => fov,
            Lens::FocalMm(focal) => {
                solve::fov_y(solve::focal_px(focal, size), size[1]).to_degrees()
            }
        };
        let pinhole =
            Pinhole { eye: self.eye, target: self.target, roll_deg: self.roll_deg, fov_y_deg };
        PhotoView { pinhole, optics: self.optics }
    }
}
