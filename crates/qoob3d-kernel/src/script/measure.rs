//! Measures of built shapes for callers outside scripts (`/run`, `/measure`
//! of the service, agent.md AG-SV-05/06): the same OCCT calls as the script
//! functions `area`, `center` and `distance`.

use super::Shape;
use super::VOLUME_RELATIVE_ERROR;
use super::api::{AUTO_FUZZY, COMMON, TRANSLATE};
use crate::KernelError;
use crate::occt::ffi;
use crate::occt::{self, occ};

impl Shape {
    /// Surface area in mm² (NaN if OCCT cannot compute it).
    #[must_use]
    pub fn area(&self) -> f64 {
        occ(ffi::qoob3d_area(self.get())).unwrap_or(f64::NAN)
    }

    /// Centre of mass in mm (NaN if OCCT cannot compute it).
    #[must_use]
    pub fn center(&self) -> [f64; 3] {
        match occ(ffi::qoob3d_center(self.get())).as_deref() {
            Ok(&[x, y, z]) => [x, y, z],
            _ => [f64::NAN; 3],
        }
    }
}

/// Smallest distance between two shapes in mm; 0 if they touch or overlap.
///
/// # Errors
/// OCCT finds no solution.
pub fn distance(a: &Shape, b: &Shape) -> Result<f64, KernelError> {
    occ(ffi::qoob3d_distance(a.get(), b.get(), f64::INFINITY))
}

/// Volume both shapes share in mm³; 0 if they are disjoint or only touch.
///
/// # Errors
/// The boolean operation failed.
pub fn common_volume(a: &Shape, b: &Shape) -> Result<f64, KernelError> {
    Ok(common(a, b)?.0)
}

/// A box `(min, max)` in mm.
pub type Bounds = ([f64; 3], [f64; 3]);

/// What two shapes share: the volume in mm³ and the box around it.
type Shared = (f64, Option<Bounds>);

/// Small moves in mm that part faces which nearly coincide. No two of them
/// lie in a plane of a slope a model may have (every angle about an axis,
/// every normal of small whole numbers): at least two move any such face by
/// 0.00025 mm or more, and the median of three is right.
const NUDGES: [[f64; 3]; 3] =
    [[0.0035, 0.0035, 0.0022], [0.0017, -0.0039, 0.0025], [-0.0032, 0.0022, 0.0041]];
/// Longer than each of [`NUDGES`], mm.
const NUDGE_MM: f64 = 0.006;
/// Two results that differ by less than this share are one answer: the
/// moved commons cost three more booleans, minutes for two hulls.
const SAME_SHARE: f64 = 0.1;

/// One common of `a` and `b`.
fn intersected(a: &Shape, b: &Shape, fuzzy: f64, parallel: bool) -> Result<Shared, KernelError> {
    let common = occt::shape(ffi::qoob3d_boolean(a.get(), b.get(), COMMON, fuzzy, parallel))?;
    let volume = occ(ffi::qoob3d_volume(common.get(), VOLUME_RELATIVE_ERROR))?;
    if !(volume.is_finite() && volume > 0.0) {
        return Ok((0.0, None));
    }
    Ok((volume, Shape::new(common).bounds().ok()))
}

/// What both shapes share: its volume in mm³ (0 if they are disjoint or
/// only touch) and, if there is any, the box around it. Like every boolean
/// of the scripts it runs again serially if it fails (AG-SC-25).
///
/// Where freeform faces nearly coincide, a common can lose most of what is
/// there or return too much, with the tolerance of freeform bodies as well
/// as without it (measured on 420 pairs of lofts, boxes and moved copies).
/// So both are computed, and where they differ by more than a tenth [`decided`] tells which one
/// is right. What both get wrong alike (a turned copy whose faces coincide
/// exactly) stays unseen.
///
/// # Errors
/// The boolean operation failed.
pub fn common(a: &Shape, b: &Shape) -> Result<(f64, Option<Bounds>), KernelError> {
    let run = |fuzzy| intersected(a, b, fuzzy, true).or_else(|_| intersected(a, b, fuzzy, false));
    let tolerant = run(AUTO_FUZZY);
    let freeform = |s: &Shape| occ(ffi::qoob3d_has_freeform(s.get()));
    if !(freeform(a)? || freeform(b)?) {
        // Analytic shapes have no tolerance: both are the same operation.
        return tolerant;
    }
    let exact = run(0.0);
    match (&tolerant, &exact) {
        (Ok((t, _)), Ok((e, _))) if (t - e).abs() <= SAME_SHARE * t.max(*e) + 1e-3 => tolerant,
        (Err(_), Err(_)) => tolerant,
        _ => decided(a, b, tolerant, exact),
    }
}

/// The one of two results that is right: the one near the median of the
/// commons with `b` a few thousandths of a mm beside its place, where faces
/// no longer coincide; that median itself if neither is.
fn decided(
    a: &Shape,
    b: &Shape,
    tolerant: Result<Shared, KernelError>,
    exact: Result<Shared, KernelError>,
) -> Result<Shared, KernelError> {
    let mut beside: Vec<Shared> = NUDGES
        .iter()
        .filter_map(|by| {
            let moved = occt::shape(ffi::qoob3d_transform(b.get(), TRANSLATE, by)).ok()?;
            intersected(a, &Shape::new(moved), AUTO_FUZZY, true).ok()
        })
        .collect();
    beside.sort_by(|x, y| x.0.total_cmp(&y.0));
    let Some(&median) = beside.get(beside.len() / 2) else {
        return tolerant.or(exact);
    };
    let away = |shared: &Shared| (shared.0 - median.0).abs();
    let nearest = [tolerant, exact]
        .into_iter()
        .flatten()
        .min_by(|x, y| away(x).total_cmp(&away(y)))
        .unwrap_or(median);
    // The move alone changes the volume by at most this.
    let reach = NUDGE_MM * a.area().min(b.area());
    Ok(if away(&nearest) <= reach + 0.01 * median.0 { nearest } else { median })
}
