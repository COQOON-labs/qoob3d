//! The camera of a photo from points whose place in the model is known
//! (camera resection, AG-PH-02, ADR-0058): a pinhole with square pixels and
//! the principal point in the middle of the picture, without distortion.
//! Position, direction and, if it is not given, the focal length are
//! adjusted until the model points fall on their pixels (Levenberg-
//! Marquardt on the pixel errors), started from many directions around the
//! points, so no first guess is needed and a second camera that explains
//! the points nearly as well is found and reported.
//!
//! The fine adjustment (AG-PH-05) adds edges: a line of the model and
//! pixels anywhere along it in the photo, each pixel one equation (its
//! distance to the line as the camera draws it). It can start from a camera
//! found before (then only that camera is adjusted), keep the principal
//! point and the distortion `k1` of that camera, and find `k1` too.
//!
//! Pixels: `[u, v]` from the top left corner of the picture, u to the
//! right, v down, in any scale as long as the picture's size is given in
//! the same one. Model: mm, +Z up.

use thiserror::Error;

use super::optics::{Optics, PhotoView};

type V3 = [f64; 3];

/// Most matches of one photo: more do not make a camera better, and the
/// search stays fast.
pub const MAX_MATCHES: usize = 500;
/// Matches needed when the lens is given: three leave up to four cameras.
pub const MIN_MATCHES_LENS_GIVEN: usize = 4;
/// Matches needed to find the focal length too.
pub const MIN_MATCHES_LENS_FREE: usize = 6;
/// Most edges of one photo, model points of all edges, and pixels on them.
pub const MAX_EDGES: usize = 100;
pub const MAX_EDGE_POINTS: usize = 20_000;
pub const MAX_EDGE_PIXELS: usize = 2000;
/// Pieces every segment of an edge is drawn in when the lens bends lines.
const BENT_PIECES: usize = 8;

/// Directions the search starts from, spread over the sphere.
const START_DIRECTIONS: usize = 40;
/// 35 mm equivalent focal lengths a search without a lens starts from.
const START_FOCALS_MM: [f64; 3] = [24.0, 50.0, 135.0];
/// Steps of every start, and how many of the best are finished.
const COARSE_STEPS: usize = 12;
const FINALISTS: usize = 8;
const FINE_STEPS: usize = 200;
/// Huber's weighting of errors (AG-PH-05): an error beyond `HUBER` times
/// the spread of all errors (from their median), and at least `HUBER_PX`,
/// counts with the size of that limit only; at most `ROBUST_ROUNDS`
/// adjustments with new weights. The limit is wide, as that of the warning
/// about errors far off the others: points and pixels on lines are read
/// with different care, and only what is far off is weighted down.
const HUBER: f64 = 3.0;
const HUBER_PX: f64 = 2.0;
const ROBUST_ROUNDS: usize = 8;
/// The error of a pixel read off a photo at best: the uncertainty of `k1`
/// is never computed from a smaller one.
const READING_PX: f64 = 0.5;

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add_scaled(a: V3, b: V3, s: f64) -> V3 {
    [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn length(a: V3) -> f64 {
    dot(a, a).sqrt()
}

fn unit(a: V3) -> Option<V3> {
    let len = length(a);
    (len > 1e-12 && len.is_finite()).then(|| a.map(|c| c / len))
}

/// The vertical field of view (radians) of a picture `height` pixels high
/// taken with a focal length of `focal_px` pixels.
pub fn fov_y(focal_px: f64, height: f64) -> f64 {
    2.0 * (0.5 * height / focal_px).atan()
}

/// The focal length in pixels of a 35 mm equivalent focal length on a
/// picture of `size` pixels: the diagonals correspond.
pub fn focal_px(focal_35mm: f64, size: [f64; 2]) -> f64 {
    focal_35mm * size[0].hypot(size[1]) / super::FILM_DIAGONAL_MM
}

/// A pinhole camera as `render` takes it: at `eye`, looking at `target`,
/// +Z up in the picture, then rolled clockwise about the viewing direction
/// (seen from behind the camera).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pinhole {
    pub eye: V3,
    pub target: V3,
    pub roll_deg: f64,
    /// Vertical field of view in degrees.
    pub fov_y_deg: f64,
}

impl Pinhole {
    /// The pixel of the model point `point` in a picture of `size` pixels;
    /// `None` behind the camera or for a camera without a direction.
    pub fn project(&self, point: V3, size: [f64; 2]) -> Option<[f64; 2]> {
        let focal = 0.5 * size[1] / (0.5 * self.fov_y_deg.to_radians()).tan();
        Pose::looking(self.eye, self.target, self.roll_deg.to_radians(), focal)?
            .project(point, size)
    }

    /// The 35 mm equivalent focal length of this camera on a picture of
    /// `size` pixels.
    pub fn focal_35mm(&self, size: [f64; 2]) -> f64 {
        let focal = 0.5 * size[1] / (0.5 * self.fov_y_deg.to_radians()).tan();
        focal * super::FILM_DIAGONAL_MM / size[0].hypot(size[1])
    }
}

impl Pinhole {
    /// The axes of the camera: right and up in the picture, and back
    /// (against the viewing direction). `None` for a camera without a
    /// direction.
    pub(super) fn axes(&self) -> Option<(V3, V3, V3)> {
        let pose = Pose::looking(self.eye, self.target, self.roll_deg.to_radians(), 1.0)?;
        Some((pose.right, pose.up, pose.back))
    }

    /// The camera at `eye` whose picture has `right` to its right and
    /// which looks along `forward` (made orthonormal here).
    pub(super) fn from_axes(eye: V3, right: V3, forward: V3, fov_y_deg: f64) -> Option<Self> {
        let back = unit(forward.map(|c| -c))?;
        let right = unit(add_scaled(right, back, -dot(right, back)))?;
        let pose = Pose {
            eye,
            right,
            up: cross(back, right),
            back,
            focal: 1.0,
            center: [0.5, 0.5],
            k1: 0.0,
        };
        // The target is any point ahead: as far as the origin is away.
        let pinhole = pose.pinhole(length(eye).max(1.0), 2.0);
        Some(Self { fov_y_deg, ..pinhole })
    }
}

/// The frame of a camera that looks along `-back` with +Z up: right and up.
/// A camera that looks straight up or down has +X to its right.
fn level(back: V3) -> (V3, V3) {
    let right = unit(cross([0.0, 0.0, 1.0], back)).unwrap_or([1.0, 0.0, 0.0]);
    (right, cross(back, right))
}

/// A camera for the adjustment: position, the axes right, up and back
/// (against the viewing direction), the focal length in pixels, the
/// principal point (shares of the picture) and the distortion `k1`.
#[derive(Debug, Clone, Copy)]
struct Pose {
    eye: V3,
    right: V3,
    up: V3,
    back: V3,
    focal: f64,
    center: [f64; 2],
    k1: f64,
}

impl Pose {
    fn looking(eye: V3, target: V3, roll: f64, focal: f64) -> Option<Self> {
        let back = unit(sub(eye, target))?;
        let (right, up) = level(back);
        let (sin, cos) = roll.sin_cos();
        Some(Self {
            eye,
            right: add_scaled(right.map(|c| c * cos), up, -sin),
            up: add_scaled(right.map(|c| c * sin), up, cos),
            back,
            focal,
            center: [0.5, 0.5],
            k1: 0.0,
        })
    }

    /// The camera of a photo found before, with the focal length `focal`.
    fn of_view(view: &PhotoView, focal: f64) -> Option<Self> {
        let pinhole = &view.pinhole;
        let pose =
            Self::looking(pinhole.eye, pinhole.target, pinhole.roll_deg.to_radians(), focal)?;
        Some(Self { center: view.optics.center, k1: view.optics.k1, ..pose })
    }

    /// The pixel of `point` as `PhotoView::project` puts it: the pinhole,
    /// bent by `k1` about the principal point. `None` behind the camera or
    /// beyond the fold of a barrel distortion.
    fn project(&self, point: V3, size: [f64; 2]) -> Option<[f64; 2]> {
        let to = sub(point, self.eye);
        let depth = -dot(to, self.back);
        if depth <= 1e-9 {
            return None;
        }
        let (x, y) = (dot(to, self.right) / depth, dot(to, self.up) / depth);
        let r2 = x * x + y * y;
        if 1.0 + 3.0 * self.k1 * r2 <= 0.0 {
            return None;
        }
        let bent = self.focal * (1.0 + self.k1 * r2);
        Some([self.center[0] * size[0] + bent * x, self.center[1] * size[1] - bent * y])
    }

    /// This camera moved by `step[0..3]`, turned by the rotation vector
    /// `step[3..6]`, with the focal length scaled by `exp(step[6])` and
    /// `step[7]` added to `k1`.
    fn stepped(&self, step: &[f64; UNKNOWNS]) -> Self {
        let turn = [step[3], step[4], step[5]];
        let angle = length(turn);
        let turned = |v: V3| match unit(turn) {
            // Rodrigues' rotation formula.
            Some(axis) => {
                let (sin, cos) = angle.sin_cos();
                let along = dot(axis, v) * (1.0 - cos);
                let around = cross(axis, v);
                std::array::from_fn(|k| v[k] * cos + around[k] * sin + axis[k] * along)
            }
            None => v,
        };
        // Orthonormal again after the turn, so errors do not add up.
        let back = unit(turned(self.back)).unwrap_or(self.back);
        let right = turned(self.right);
        let right = unit(add_scaled(right, back, -dot(right, back))).unwrap_or(self.right);
        Self {
            eye: [self.eye[0] + step[0], self.eye[1] + step[1], self.eye[2] + step[2]],
            right,
            up: cross(back, right),
            back,
            focal: self.focal * step[6].exp(),
            center: self.center,
            k1: self.k1 + step[7],
        }
    }

    /// As the camera `render` takes: the target `distance` ahead.
    fn pinhole(&self, distance: f64, height: f64) -> Pinhole {
        // Straight up or down: exactly so, or the frame of a nearly
        // vertical camera would hang on the last digits.
        let mut back = self.back;
        if back[0].hypot(back[1]) < 1e-7 {
            back = [0.0, 0.0, back[2].signum()];
        }
        let (right, up) = level(back);
        let roll = (-dot(self.right, up)).atan2(dot(self.right, right));
        Pinhole {
            eye: self.eye,
            target: add_scaled(self.eye, back, -distance),
            roll_deg: roll.to_degrees(),
            fov_y_deg: fov_y(self.focal, height).to_degrees(),
        }
    }
}

/// A point of the model and the pixel that shows it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Match {
    pub pixel: [f64; 2],
    pub model: V3,
}

/// A line of the model (a polyline, mm) and pixels anywhere along it in
/// the photo: each pixel says the line passes through it.
#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub model: Vec<V3>,
    pub pixels: Vec<[f64; 2]>,
}

/// How the fine adjustment goes (AG-PH-05).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Refine {
    /// A camera found before: only it is adjusted, no search; its
    /// principal point is kept, its `k1` too unless `k1` is found.
    pub start: Option<PhotoView>,
    /// Find the distortion `k1` as well.
    pub k1: bool,
}

/// What is known about the lens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Lens {
    /// The focal length in pixels is known and kept.
    Given(f64),
    /// The focal length is found too.
    Free,
}

#[derive(Debug, Error, PartialEq)]
pub enum SolveError {
    #[error("{got} points are too few: {needed} are needed {why}")]
    TooFew { got: usize, needed: usize, why: &'static str },
    #[error(
        "the points and the pixels on lines give {got} equations (a point two, a pixel one): \
         {needed} are needed {why}"
    )]
    TooFewEquations { got: usize, needed: usize, why: &'static str },
    #[error("more than {MAX_MATCHES} points")]
    TooMany,
    #[error(
        "more than {MAX_EDGES} lines, {MAX_EDGE_POINTS} model points on lines or \
         {MAX_EDGE_PIXELS} pixels on lines"
    )]
    TooManyOnLines,
    #[error("lines[{0}] needs at least two model points and one pixel")]
    ShortEdge(usize),
    #[error("the picture size and the focal length must be positive numbers")]
    BadPicture,
    #[error("a point is not a finite number")]
    NotFinite,
    #[error("the model points lie on one line: they do not fix a camera")]
    OnALine,
    #[error("the pixels lie on one spot or one line: they do not fix a camera")]
    PixelsOnALine,
    #[error("no camera puts all points in front of it")]
    NoCamera,
}

/// A camera found for a photo.
#[derive(Debug, Clone, PartialEq)]
pub struct Solution {
    pub camera: Pinhole,
    /// Principal point and `k1`: the middle and 0 unless a start camera
    /// brought others or `k1` was found.
    pub optics: Optics,
    /// Root mean square of the distances between the pixels and where the
    /// camera puts their model points (a point) or their line (a pixel on
    /// a line), over all of them.
    pub rms_px: f64,
    /// Per match: the pixel the camera puts the model point on.
    pub projected: Vec<[f64; 2]>,
    /// Per edge and pixel: its distance to the line as the camera draws it.
    pub edge_errors: Vec<Vec<f64>>,
    /// Mean distance of the model points ahead of the camera, mm.
    pub distance: f64,
    /// The model points lie in one plane (within a thousandth of their
    /// extent): lens and distance are then only weakly told apart.
    pub flat: bool,
    /// Another camera that explains the points nearly as well, and its
    /// error: the points do not decide between the two.
    pub alternative: Option<(Pinhole, f64)>,
    /// How well the pixels fix `k1`, when it was found.
    pub k1: Option<K1Fit>,
}

/// How well the pixels fix the `k1` found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct K1Fit {
    /// One standard deviation of `k1`, from the errors left (at least
    /// `READING_PX`) and how the pixels constrain it, the other unknowns
    /// free to stand in for it.
    pub sigma: f64,
    /// How far the pixels reach from the principal point towards the
    /// farthest corner, 0 to 1: `k1` shows towards the edges.
    pub reach: f64,
    /// The `rms_px` of the same adjustment with `k1` 0. A `k1` that lowers
    /// the error little takes up differences between model and photo
    /// rather than the lens's: those the sigma does not see, as they move
    /// many pixels of a line together.
    pub pinhole_rms_px: f64,
    /// With a given lens: the `rms_px` with `k1` 0 and the focal length
    /// found, and that focal length (35 mm equivalent). A `k1` that does no
    /// better takes up a focal length given wrong.
    pub free_focal: Option<(f64, f64)>,
}

/// The unknowns of the adjustment: move (3), turn (3), focal length, `k1`.
const UNKNOWNS: usize = 8;
type Square = [[f64; UNKNOWNS]; UNKNOWNS];

/// The distance of `pixel` from the polyline `line` (pixels), signed by the
/// side of the nearest segment it lies on.
fn off_line(pixel: [f64; 2], line: &[[f64; 2]]) -> f64 {
    let mut nearest = (f64::INFINITY, 0.0);
    for piece in line.windows(2) {
        let (a, b) = (piece[0], piece[1]);
        let along = [b[0] - a[0], b[1] - a[1]];
        let to = [pixel[0] - a[0], pixel[1] - a[1]];
        let squared = along[0] * along[0] + along[1] * along[1];
        let t = if squared > 0.0 {
            ((to[0] * along[0] + to[1] * along[1]) / squared).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let off = [to[0] - t * along[0], to[1] - t * along[1]];
        let distance = off[0].hypot(off[1]);
        if distance < nearest.0 {
            let side = along[0] * off[1] - along[1] * off[0];
            nearest = (distance, if side < 0.0 { -distance } else { distance });
        }
    }
    nearest.1
}

/// Solves `a x = b` for a symmetric positive matrix by Gaussian
/// elimination with pivoting; `None` if it is singular.
fn solved(mut a: Square, mut b: [f64; UNKNOWNS], n: usize) -> Option<[f64; UNKNOWNS]> {
    for col in 0..n {
        let pivot = (col..n).max_by(|i, j| a[*i][col].abs().total_cmp(&a[*j][col].abs()))?;
        if a[pivot][col].abs() < 1e-300 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        let pivot_row = a[col];
        for row in col + 1..n {
            let factor = a[row][col] / pivot_row[col];
            for (value, pivot) in a[row].iter_mut().zip(pivot_row).skip(col) {
                *value -= factor * pivot;
            }
            b[row] -= factor * b[col];
        }
    }
    let mut x = [0.0; UNKNOWNS];
    for row in (0..n).rev() {
        let rest: f64 = (row + 1..n).map(|k| a[row][k] * x[k]).sum();
        x[row] = (b[row] - rest) / a[row][row];
    }
    x.iter().all(|v| v.is_finite()).then_some(x)
}

/// The search: the matches, the edges, the picture and what may change.
#[derive(Clone)]
struct Problem<'a> {
    matches: &'a [Match],
    edges: &'a [Edge],
    /// The model lines of `edges` in the pieces they are drawn in.
    lines: Vec<Vec<V3>>,
    size: [f64; 2],
    /// The indices of the steps that change (see `Pose::stepped`).
    free: Vec<usize>,
    /// Extent of the model points, the scale of a step in mm.
    extent: f64,
    /// Huber's weight of every error of `raw`; empty: all count fully.
    weights: Vec<f64>,
}

impl Problem<'_> {
    /// The errors the adjustment lowers: those of `raw`, each scaled by
    /// the root of its weight.
    fn errors(&self, pose: &Pose) -> Option<Vec<f64>> {
        let mut errors = self.raw(pose)?;
        for (error, weight) in errors.iter_mut().zip(&self.weights) {
            *error *= weight.sqrt();
        }
        Some(errors)
    }

    /// The pixel errors of `pose`: u and v of every match, then the
    /// distance of every pixel on an edge to its line.
    fn raw(&self, pose: &Pose) -> Option<Vec<f64>> {
        let pixels: usize = self.edges.iter().map(|edge| edge.pixels.len()).sum();
        let mut errors = Vec::with_capacity(2 * self.matches.len() + pixels);
        for m in self.matches {
            let [u, v] = pose.project(m.model, self.size)?;
            errors.extend([u - m.pixel[0], v - m.pixel[1]]);
        }
        for (edge, line) in self.edges.iter().zip(&self.lines) {
            let drawn: Vec<[f64; 2]> =
                line.iter().map(|p| pose.project(*p, self.size)).collect::<Option<_>>()?;
            errors.extend(edge.pixels.iter().map(|pixel| off_line(*pixel, &drawn)));
        }
        Some(errors)
    }

    /// Sum of squared pixel errors of `pose`, `None` if a point is behind
    /// it.
    fn cost(&self, pose: &Pose) -> Option<f64> {
        Some(self.errors(pose)?.iter().map(|e| e * e).sum())
    }

    /// The normal matrix of the free unknowns at `pose` (the derivatives
    /// of the errors by central differences, multiplied), and the gradient.
    fn normal(&self, pose: &Pose) -> Option<(Square, [f64; UNKNOWNS])> {
        let errors = self.errors(pose)?;
        let mut normal = [[0.0; UNKNOWNS]; UNKNOWNS];
        let mut gradient = [0.0; UNKNOWNS];
        let mut columns = Vec::with_capacity(self.free.len());
        for &k in &self.free {
            // Steps for the differences: a millionth of the scene, of a
            // radian, of the focal length and of `k1`.
            let h = if k < 3 { self.extent * 1e-6 } else { 1e-6 };
            let mut step = [0.0; UNKNOWNS];
            step[k] = h;
            let ahead = self.errors(&pose.stepped(&step))?;
            step[k] = -h;
            let behind = self.errors(&pose.stepped(&step))?;
            let column: Vec<f64> =
                ahead.iter().zip(&behind).map(|(a, b)| (a - b) / (2.0 * h)).collect();
            columns.push(column);
        }
        for (i, ci) in columns.iter().enumerate() {
            gradient[i] = ci.iter().zip(&errors).map(|(c, e)| c * e).sum();
            for (j, cj) in columns.iter().enumerate().skip(i) {
                let sum: f64 = ci.iter().zip(cj).map(|(a, b)| a * b).sum();
                normal[i][j] = sum;
                normal[j][i] = sum;
            }
        }
        Some((normal, gradient))
    }

    /// Levenberg-Marquardt from `pose` for at most `steps` accepted or
    /// refused steps; the camera reached and its cost.
    fn adjusted(&self, mut pose: Pose, steps: usize) -> Option<(Pose, f64)> {
        let mut best = self.cost(&pose)?;
        let mut damping = 1e-3;
        let unknowns = self.free.len();
        for _ in 0..steps {
            let (normal, gradient) = self.normal(&pose)?;
            // Raise the damping until a step lowers the cost.
            let mut moved = false;
            while damping < 1e12 {
                let mut damped = normal;
                for (k, row) in damped.iter_mut().enumerate().take(unknowns) {
                    row[k] += damping * normal[k][k].max(1e-12);
                }
                let step = solved(damped, gradient.map(|g| -g), unknowns).map(|x| {
                    let mut step = [0.0; UNKNOWNS];
                    for (i, &k) in self.free.iter().enumerate() {
                        step[k] = x[i];
                    }
                    step
                });
                let next = step.map(|step| pose.stepped(&step));
                let next_cost = next.and_then(|next| self.cost(&next));
                match (next, next_cost) {
                    (Some(next), Some(next_cost)) if next_cost < best => {
                        let gain = best - next_cost;
                        pose = next;
                        best = next_cost;
                        damping = (damping / 3.0).max(1e-12);
                        moved = gain > 1e-12 * (best + 1e-12);
                        break;
                    }
                    _ => damping *= 4.0,
                }
            }
            if !moved {
                break;
            }
        }
        Some((pose, best))
    }

    /// `pose` adjusted again and again with Huber's weights of its errors,
    /// until they no longer change: an error far beyond the others (a
    /// misread pixel) then pulls the camera only as one at the limit
    /// would. Errors that are all alike keep their full weight.
    fn robust(&mut self, mut pose: Pose) -> Pose {
        for _ in 0..ROBUST_ROUNDS {
            let Some(errors) = self.raw(&pose) else { break };
            let mut sizes: Vec<f64> = errors.iter().map(|e| e.abs()).collect();
            sizes.sort_by(f64::total_cmp);
            // The spread of normal errors from their median (MAD).
            let spread = 1.4826 * sizes.get(sizes.len() / 2).copied().unwrap_or(0.0);
            let limit = (HUBER * spread).max(HUBER_PX);
            let weights: Vec<f64> = errors
                .iter()
                .map(|e| if e.abs() <= limit { 1.0 } else { limit / e.abs() })
                .collect();
            let before = |i: usize| self.weights.get(i).copied().unwrap_or(1.0);
            if weights.iter().enumerate().all(|(i, w)| (w - before(i)).abs() < 1e-3) {
                break;
            }
            self.weights = weights;
            match self.adjusted(pose, FINE_STEPS) {
                Some((next, _)) => pose = next,
                None => break,
            }
        }
        pose
    }

    /// How well `pose` fixes `k1` (the last free unknown), seen from
    /// `pixels`, the pixels of all observations.
    fn k1_fit(&self, pose: &Pose, pixels: &[V3]) -> Option<K1Fit> {
        let n = self.free.len();
        let k = n.checked_sub(1).filter(|_| self.free.last() == Some(&7))?;
        let (normal, _) = self.normal(pose)?;
        let mut unit = [0.0; UNKNOWNS];
        unit[k] = 1.0;
        let inverse = solved(normal, unit, n)?[k];
        let errors = self.errors(pose)?;
        let left = errors.iter().map(|e| e * e).sum::<f64>()
            / (errors.len().saturating_sub(n).max(1)) as f64;
        let sigma = left.sqrt().max(READING_PX) * inverse.max(0.0).sqrt();
        let middle = [pose.center[0] * self.size[0], pose.center[1] * self.size[1]];
        let corner =
            middle[0].max(self.size[0] - middle[0]).hypot(middle[1].max(self.size[1] - middle[1]));
        let farthest =
            pixels.iter().map(|p| (p[0] - middle[0]).hypot(p[1] - middle[1])).fold(0.0, f64::max);
        Some(K1Fit {
            sigma,
            reach: (farthest / corner).min(1.0),
            pinhole_rms_px: self.pinhole(pose, false)?.0,
            free_focal: if self.free.contains(&6) {
                None
            } else {
                let (rms, focal) = self.pinhole(pose, true)?;
                Some((rms, focal * super::FILM_DIAGONAL_MM / self.size[0].hypot(self.size[1])))
            },
        })
    }

    /// The rms of all errors, each counted fully, when `pose` is adjusted
    /// again (weighted as `robust` does) with `k1` held at 0, and the focal
    /// length (pixels) it ends with; with `free_focal` that is found too.
    fn pinhole(&self, pose: &Pose, free_focal: bool) -> Option<(f64, f64)> {
        let mut pinhole = self.clone();
        pinhole.free = (0..6).chain((free_focal || self.free.contains(&6)).then_some(6)).collect();
        pinhole.weights.clear();
        let (start, _) = pinhole.adjusted(Pose { k1: 0.0, ..*pose }, FINE_STEPS)?;
        let settled = pinhole.robust(start);
        let errors = pinhole.raw(&settled)?;
        let observations =
            self.matches.len() + self.edges.iter().map(|e| e.pixels.len()).sum::<usize>();
        let rms = (errors.iter().map(|e| e * e).sum::<f64>() / observations.max(1) as f64).sqrt();
        Some((rms, settled.focal))
    }
}

/// Whether `points` lie on one line, and whether in one plane, within a
/// thousandth of their extent.
fn shape(points: &[V3]) -> (bool, bool) {
    let farthest = |measure: &dyn Fn(V3) -> f64| {
        points.iter().copied().max_by(|p, q| measure(*p).total_cmp(&measure(*q)))
    };
    let Some(first) = points.first().copied() else { return (true, true) };
    // Two points far apart: the farthest from the first, and from that one.
    let a = farthest(&|p| length(sub(p, first))).unwrap_or(first);
    let b = farthest(&|p| length(sub(p, a))).unwrap_or(first);
    let extent = length(sub(b, a));
    let Some(along) = unit(sub(b, a)) else { return (true, true) };
    let off = |p: V3| {
        let to = sub(p, a);
        add_scaled(to, along, -dot(to, along))
    };
    let c = farthest(&|p| length(off(p))).unwrap_or(first);
    if length(off(c)) < 1e-3 * extent {
        return (true, true);
    }
    let Some(normal) = unit(cross(along, off(c))) else { return (true, true) };
    let flat = points.iter().all(|p| dot(sub(*p, a), normal).abs() < 1e-3 * extent);
    (false, flat)
}

/// The camera that puts the model points of `matches` on their pixels in a
/// picture of `size` pixels.
///
/// # Errors
/// Too few or too many matches, points that fix no camera, or no camera
/// that has all points in front of it.
pub fn solve(matches: &[Match], size: [f64; 2], lens: Lens) -> Result<Solution, SolveError> {
    solve_with(matches, &[], size, lens, Refine::default())
}

/// The model lines of `edges`, every segment cut into `pieces`.
fn pieces_of(edges: &[Edge], pieces: usize) -> Vec<Vec<V3>> {
    edges
        .iter()
        .map(|edge| {
            let mut line = vec![edge.model[0]];
            for pair in edge.model.windows(2) {
                let along = sub(pair[1], pair[0]);
                line.extend(
                    (1..=pieces).map(|i| add_scaled(pair[0], along, i as f64 / pieces as f64)),
                );
            }
            line
        })
        .collect()
}

/// Where the points lie: their middle and extent, and how far their
/// pixels spread.
#[derive(Clone, Copy)]
struct Spread {
    centre: V3,
    extent: f64,
    pixels: f64,
}

/// The search without a start: from every direction, four rolls and every
/// focal length a few steps, then the best adjusted to the end; the same
/// camera reached twice counts once.
fn searched(
    problem: &Problem,
    spread: Spread,
    given: Option<f64>,
    size: [f64; 2],
) -> Vec<(Pose, f64)> {
    let Spread { centre, extent, pixels: pixel_spread } = spread;
    let mut finished: Vec<(Pose, f64)> = Vec::new();
    // Coarse: every direction, four rolls, every focal length.
    let focals: Vec<f64> = match given {
        Some(focal) => vec![focal],
        None => START_FOCALS_MM.iter().map(|mm| focal_px(*mm, size)).collect(),
    };
    let golden = std::f64::consts::PI * (3.0 - 5f64.sqrt());
    let mut found: Vec<(Pose, f64)> = Vec::new();
    for i in 0..START_DIRECTIONS {
        // A Fibonacci lattice on the sphere.
        let z = 1.0 - 2.0 * (i as f64 + 0.5) / START_DIRECTIONS as f64;
        let (sin, cos) = (golden * i as f64).sin_cos();
        let ring = (1.0 - z * z).sqrt();
        let back = [ring * cos, ring * sin, z];
        for &focal in &focals {
            // So far away that the points spread as their pixels do.
            let eye = add_scaled(centre, back, focal * extent / pixel_spread);
            for quarter in 0..4 {
                let roll = f64::from(quarter) * std::f64::consts::FRAC_PI_2;
                let start = Pose::looking(eye, centre, roll, focal);
                found.extend(start.and_then(|start| problem.adjusted(start, COARSE_STEPS)));
            }
        }
    }
    found.sort_by(|a, b| a.1.total_cmp(&b.1));
    for (pose, _) in found.into_iter().take(FINALISTS) {
        let Some((pose, cost)) = problem.adjusted(pose, FINE_STEPS) else { continue };
        // The same camera reached from another start is no second answer.
        let same = |other: &Pose| {
            length(sub(other.eye, pose.eye)) < 1e-3 * (extent + length(sub(pose.eye, centre)))
                && dot(other.back, pose.back) > 0.999_99
        };
        if !finished.iter().any(|(other, _)| same(other)) {
            finished.push((pose, cost));
        }
    }
    finished
}

/// Checks what is given before anything is searched.
fn checked(
    matches: &[Match],
    edges: &[Edge],
    size: [f64; 2],
    lens: Lens,
    refine: Refine,
) -> Result<(), SolveError> {
    if matches.len() > MAX_MATCHES {
        return Err(SolveError::TooMany);
    }
    let model_points: usize = edges.iter().map(|edge| edge.model.len()).sum();
    let pixels: usize = edges.iter().map(|edge| edge.pixels.len()).sum();
    if edges.len() > MAX_EDGES || model_points > MAX_EDGE_POINTS || pixels > MAX_EDGE_PIXELS {
        return Err(SolveError::TooManyOnLines);
    }
    if let Some(i) = edges.iter().position(|edge| edge.model.len() < 2 || edge.pixels.is_empty()) {
        return Err(SolveError::ShortEdge(i));
    }
    let (points_needed, why) = match (lens, refine.k1) {
        (Lens::Given(_), false) => (MIN_MATCHES_LENS_GIVEN, "when the lens is given"),
        (Lens::Free, false) => (MIN_MATCHES_LENS_FREE, "to find the focal length too"),
        (Lens::Given(_), true) => (MIN_MATCHES_LENS_FREE, "to find k1 too"),
        (Lens::Free, true) => (MIN_MATCHES_LENS_FREE + 2, "to find the focal length and k1"),
    };
    // A camera found before needs no points of its own, only equations.
    if refine.start.is_none() && matches.len() < points_needed {
        return Err(SolveError::TooFew { got: matches.len(), needed: points_needed, why });
    }
    let equations = 2 * matches.len() + pixels;
    if equations < 2 * points_needed {
        return Err(SolveError::TooFewEquations { got: equations, needed: 2 * points_needed, why });
    }
    let given = match lens {
        Lens::Given(focal) => Some(focal),
        Lens::Free => None,
    };
    let positive = |v: f64| v.is_finite() && v > 0.0;
    if !size.into_iter().chain(given).all(positive) {
        return Err(SolveError::BadPicture);
    }
    let finite = matches.iter().all(|m| m.pixel.iter().chain(&m.model).all(|v| v.is_finite()))
        && edges.iter().all(|edge| {
            edge.model.iter().flatten().chain(edge.pixels.iter().flatten()).all(|v| v.is_finite())
        });
    if !finite {
        return Err(SolveError::NotFinite);
    }
    Ok(())
}

/// The camera that puts the model points of `matches` on their pixels and
/// the lines of `edges` through theirs in a picture of `size` pixels
/// (AG-PH-02, AG-PH-05): searched from every direction, or adjusted from
/// the camera `refine.start`, with `k1` found if `refine.k1`.
///
/// # Errors
/// Too few or too many matches and pixels, points that fix no camera, or no
/// camera that has all points in front of it.
pub fn solve_with(
    matches: &[Match],
    edges: &[Edge],
    size: [f64; 2],
    lens: Lens,
    refine: Refine,
) -> Result<Solution, SolveError> {
    checked(matches, edges, size, lens, refine)?;
    let models: Vec<V3> = matches
        .iter()
        .map(|m| m.model)
        .chain(edges.iter().flat_map(|edge| edge.model.iter().copied()))
        .collect();
    let pixels: Vec<V3> = matches
        .iter()
        .map(|m| m.pixel)
        .chain(edges.iter().flat_map(|edge| edge.pixels.iter().copied()))
        .map(|[u, v]| [u, v, 0.0])
        .collect();
    let (on_a_line, flat) = shape(&models);
    if on_a_line {
        return Err(SolveError::OnALine);
    }
    if shape(&pixels).0 {
        return Err(SolveError::PixelsOnALine);
    }

    let mean = |points: &[V3]| -> V3 {
        std::array::from_fn(|k| points.iter().map(|p| p[k]).sum::<f64>() / points.len() as f64)
    };
    let spread = |points: &[V3], centre: V3| {
        let sum = points.iter().map(|p| dot(sub(*p, centre), sub(*p, centre))).sum::<f64>();
        (sum / points.len() as f64).sqrt()
    };
    let centre = mean(&models);
    let (extent, pixel_spread) = (spread(&models, centre), spread(&pixels, mean(&pixels)));
    let given = match lens {
        Lens::Given(focal) => Some(focal),
        Lens::Free => None,
    };
    let mut free: Vec<usize> = (0..6).collect();
    free.extend(given.is_none().then_some(6));
    free.extend(refine.k1.then_some(7));
    // A lens that bends lines draws a segment of the model as a curve.
    let bent = refine.k1 || refine.start.is_some_and(|start| start.optics.k1 != 0.0);
    let mut problem = Problem {
        matches,
        edges,
        lines: pieces_of(edges, if bent { BENT_PIECES } else { 1 }),
        size,
        free,
        extent,
        weights: Vec::new(),
    };

    let mut finished: Vec<(Pose, f64)> = Vec::new();
    if let Some(start) = &refine.start {
        let focal = given.unwrap_or_else(|| start.focal_px(size[1]));
        let pose = Pose::of_view(start, focal).ok_or(SolveError::NoCamera)?;
        finished.extend(problem.adjusted(pose, FINE_STEPS));
    } else {
        let spread = Spread { centre, extent, pixels: pixel_spread };
        finished = searched(&problem, spread, given, size);
    }
    finished.sort_by(|a, b| a.1.total_cmp(&b.1));
    // Every point and every pixel on a line is one observation.
    let observations = pixels.len() as f64;
    let count = models.len() as f64;
    let mut cameras = finished.into_iter().map(|(pose, cost)| {
        let ahead = models.iter().map(|p| -dot(sub(*p, pose.eye), pose.back)).sum::<f64>() / count;
        (pose, (cost / observations).sqrt(), ahead)
    });
    let (pose, rms_px, _) = cameras.next().ok_or(SolveError::NoCamera)?;
    // Nearly as good: within three times the error, or within a thousandth
    // of the picture's diagonal where the error is next to nothing.
    let close = (3.0 * rms_px).max(1e-3 * size[0].hypot(size[1]));
    let alternative = cameras
        .next()
        .filter(|(_, rms, _)| *rms <= close)
        .map(|(other, rms, ahead)| (other.pinhole(ahead, size[1]), rms));
    let pose = problem.robust(pose);
    let errors = problem.raw(&pose).ok_or(SolveError::NoCamera)?;
    // Every error counts here, the misread ones with their whole size.
    let rms_px = (errors.iter().map(|e| e * e).sum::<f64>() / observations).sqrt();
    let distance = models.iter().map(|p| -dot(sub(*p, pose.eye), pose.back)).sum::<f64>() / count;
    let k1 = if refine.k1 { problem.k1_fit(&pose, &pixels) } else { None };
    let mut rest = errors[2 * matches.len()..].iter();
    let edge_errors = edges
        .iter()
        .map(|edge| rest.by_ref().take(edge.pixels.len()).map(|e| e.abs()).collect())
        .collect();
    Ok(Solution {
        camera: pose.pinhole(distance, size[1]),
        optics: Optics { center: pose.center, k1: pose.k1 },
        rms_px,
        projected: matches.iter().filter_map(|m| pose.project(m.model, size)).collect(),
        edge_errors,
        distance,
        flat,
        alternative,
        k1,
    })
}

#[cfg(test)]
mod tests;
