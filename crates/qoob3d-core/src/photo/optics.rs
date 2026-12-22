//! What photogrammetry knows about a camera beyond the pinhole of
//! `render` (AG-PH-03, ADR-0058): the pose as a rotation and a
//! translation, a principal point away from the middle of the picture and
//! the first radial distortion coefficient of the lens.
//!
//! The conventions are those of OpenCV and COLMAP: a model point `X` (mm)
//! is `R X + t` in the camera's frame, whose x points right, y down and z
//! along the viewing direction; with `x = X_c / Z_c`, `y = Y_c / Z_c` and
//! `r² = x² + y²` the pixel is `c + f (x, y) (1 + k1 r²)`.

use super::solve::Pinhole;

type V3 = [f64; 3];

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// How far the rows of a rotation matrix may be from unit length and from
/// a right angle to each other: matrices copied with four digits pass.
const ROTATION_TOLERANCE: f64 = 2e-3;

impl Pinhole {
    /// The camera of `render` for the pose `rotation` (row-major, model to
    /// camera), `translation` (mm) and the vertical field of view; `None`
    /// if `rotation` is no rotation (rows not orthonormal, or a mirror).
    pub fn from_extrinsics(rotation: [V3; 3], translation: V3, fov_y_deg: f64) -> Option<Self> {
        let [right, down, forward] = rotation;
        let unit = |v: V3| (dot(v, v).sqrt() - 1.0).abs() < ROTATION_TOLERANCE;
        let square = |a: V3, b: V3| dot(a, b).abs() < ROTATION_TOLERANCE;
        let proper = dot(cross(right, down), forward) > 0.0;
        let numbers = rotation.iter().flatten().chain(&translation).all(|v| v.is_finite());
        if !(numbers && rotation.into_iter().all(unit) && proper)
            || !(square(right, down) && square(down, forward) && square(forward, right))
        {
            return None;
        }
        // X = Rᵀ (X_c − t): the eye is the point with X_c = 0.
        let eye: V3 = std::array::from_fn(|k| {
            -(right[k] * translation[0] + down[k] * translation[1] + forward[k] * translation[2])
        });
        Self::from_axes(eye, right, forward, fov_y_deg)
    }

    /// The pose of this camera as `(rotation, translation)`: the inverse of
    /// [`Self::from_extrinsics`]. `None` for a camera without a direction.
    pub fn extrinsics(&self) -> Option<([V3; 3], V3)> {
        let (right, up, back) = self.axes()?;
        let rotation = [right, up.map(|c| -c), back.map(|c| -c)];
        Some((rotation, rotation.map(|row| -dot(row, self.eye))))
    }
}

/// What a lens adds to a pinhole.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Optics {
    /// The principal point as shares of the picture's width and height
    /// from its top left corner; `[0.5, 0.5]` is the middle.
    pub center: [f64; 2],
    /// First radial distortion coefficient; negative for the barrel
    /// distortion of wide lenses.
    pub k1: f64,
}

impl Default for Optics {
    fn default() -> Self {
        Self { center: [0.5, 0.5], k1: 0.0 }
    }
}

impl Optics {
    /// The largest distance from the principal point (in focal lengths) at
    /// which the lens still shows anything: a barrel distortion folds the
    /// picture back beyond it. Infinite without one.
    pub fn reach(&self) -> f64 {
        if self.k1 < 0.0 {
            // r (1 + k1 r²) is largest where 1 + 3 k1 r² = 0.
            let turn = (-1.0 / (3.0 * self.k1)).sqrt();
            turn * (1.0 + self.k1 * turn * turn)
        } else {
            f64::INFINITY
        }
    }

    /// Where the lens puts what a pinhole sees at `[x, y]` (both in focal
    /// lengths from the principal point).
    pub fn distorted(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        let scale = 1.0 + self.k1 * (x * x + y * y);
        [x * scale, y * scale]
    }

    /// The inverse of [`Self::distorted`]: where a pinhole sees what the
    /// lens shows at `[x, y]`; `None` beyond the lens's [`Self::reach`].
    pub fn undistorted(&self, [x, y]: [f64; 2]) -> Option<[f64; 2]> {
        let shown = x.hypot(y);
        if self.k1 == 0.0 || shown == 0.0 {
            return Some([x, y]);
        }
        if shown.is_nan() || shown >= self.reach() {
            return None;
        }
        // Newton on r (1 + k1 r²) = shown, from the undistorted side.
        let mut r = shown;
        for _ in 0..50 {
            let slope = 1.0 + 3.0 * self.k1 * r * r;
            let step = (r * (1.0 + self.k1 * r * r) - shown) / slope;
            r -= step;
            if step.abs() <= 1e-15 * shown {
                break;
            }
        }
        Some([x * r / shown, y * r / shown])
    }
}

/// The camera of a photo: the pinhole and what its lens adds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhotoView {
    pub pinhole: Pinhole,
    pub optics: Optics,
}

impl PhotoView {
    /// The focal length in pixels on a picture `height` pixels high.
    pub fn focal_px(&self, height: f64) -> f64 {
        0.5 * height / (0.5 * self.pinhole.fov_y_deg.to_radians()).tan()
    }

    /// The pixel of the model point `point` in a picture of `size` pixels
    /// (from the top left corner) and how far ahead of the camera the
    /// point lies (mm); `None` behind the camera or outside what the lens
    /// shows.
    pub fn project(&self, point: V3, size: [f64; 2]) -> Option<([f64; 2], f64)> {
        let (right, up, back) = self.pinhole.axes()?;
        let to: V3 = std::array::from_fn(|k| point[k] - self.pinhole.eye[k]);
        let depth = -dot(to, back);
        if depth <= 1e-9 {
            return None;
        }
        let seen = [dot(to, right) / depth, -dot(to, up) / depth];
        if self.optics.k1 < 0.0 {
            // Beyond the turn of a barrel distortion the picture folds back.
            let turn = -1.0 / (3.0 * self.optics.k1);
            if seen[0] * seen[0] + seen[1] * seen[1] >= turn {
                return None;
            }
        }
        let [x, y] = self.optics.distorted(seen);
        let focal = self.focal_px(size[1]);
        let [cx, cy] = self.optics.center;
        Some(([cx * size[0] + focal * x, cy * size[1] + focal * y], depth))
    }
}

#[cfg(test)]
mod tests;
