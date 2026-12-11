//! Faces that are no free surface of a multi-colour object (AG-KT-02): the
//! meshes of its parts are printed as one, so where they meet or overlap,
//! the faces inside are no surface that prints: no overhang, no bed
//! contact, no place where printing begins in the air. Meshes may overlap
//! as a slicer allows it, the one listed later winning the volume they
//! share.
//!
//! Outside `mesh/` on purpose: the kernel does not use it, and the files
//! of `mesh/` it runs are in the kernel fingerprint, whose change rebuilds
//! every part of every project.

use crate::mesh::hierarchy::{Hierarchy, Triangle, dot};
use crate::mesh::{Aabb, TriMesh};

type V = [f64; 3];

/// The direction of the rays that tell inside from outside: skew to every
/// axis, so it rarely runs along an edge.
const SKEW: V = [0.371_390_676_354_103_7, 0.557_086_014_531_155_6, 0.742_781_352_708_207_4];

/// One of the other meshes, as a point test needs it.
struct Other {
    index: usize,
    hierarchy: Hierarchy,
    bounds: Option<Aabb>,
    /// Only a closed mesh has an inside.
    closed: bool,
}

/// Which triangles of every mesh are no free surface of the object the
/// meshes make together. At four points of a triangle (its middle and a
/// point towards each corner) each of these holds for one of the other
/// meshes: a face of it looks the other way within `gap_mm` along the
/// normal (they lie against each other), or looks the same way there and
/// the other mesh is listed later (it covers this one), or the point is
/// inside the other mesh, which is closed. A triangle that is covered only
/// in part counts as free: what is not sure to be inside the object is
/// counted as its surface. A triangle without area is free.
#[must_use]
pub fn contacts(meshes: &[&TriMesh], gap_mm: f64) -> Vec<Vec<bool>> {
    let others: Vec<Other> = meshes
        .iter()
        .enumerate()
        .map(|(index, mesh)| {
            let bodies = mesh.bodies();
            Other {
                index,
                hierarchy: Hierarchy::new(mesh),
                bounds: mesh.bounds(),
                closed: !bodies.is_empty() && bodies.iter().all(|b| b.closed),
            }
        })
        .collect();
    let near = |a: &Option<Aabb>, b: &Option<Aabb>| match (a, b) {
        (Some(a), Some(b)) => (0..3).all(|k| {
            f64::from(a.min[k]) - gap_mm <= f64::from(b.max[k])
                && f64::from(b.min[k]) - gap_mm <= f64::from(a.max[k])
        }),
        _ => false,
    };
    others
        .iter()
        .map(|own| {
            let around: Vec<&Other> = others
                .iter()
                .filter(|o| o.index != own.index && near(&own.bounds, &o.bounds))
                .collect();
            own.hierarchy
                .triangles
                .iter()
                .map(|triangle| covered(triangle, own.index, &around, gap_mm))
                .collect()
        })
        .collect()
}

fn covered(triangle: &Triangle, own: usize, around: &[&Other], gap_mm: f64) -> bool {
    let n = triangle.normal;
    if around.is_empty() || dot(n, n) == 0.0 {
        return false;
    }
    let (third, near, far) = (1.0 / 3.0, 2.0 / 3.0, 1.0 / 6.0);
    [[third, third, third], [near, far, far], [far, near, far], [far, far, near]].iter().all(
        |&weights| {
            let point = triangle.point(weights);
            around.iter().any(|other| point_covered(point, n, own, other, gap_mm))
        },
    )
}

fn point_covered(point: V, n: V, own: usize, other: &Other, gap_mm: f64) -> bool {
    let hierarchy = &other.hierarchy;
    let behind: V = std::array::from_fn(|k| point[k] - n[k] * gap_mm);
    let before: V = std::array::from_fn(|k| point[k] + n[k] * gap_mm);
    let way = n.map(|c| c * 2.0 * gap_mm);
    // A face that looks the other way, crossed going back along the normal
    // (`exit` takes the faces that look along the ray).
    let back = way.map(|c| -c);
    if hierarchy.exit(before, back).is_some_and(|(t, _)| t <= 1.0) {
        return true;
    }
    // A face that looks the same way, of a mesh listed later.
    if other.index > own && hierarchy.exit(behind, way).is_some_and(|(t, _)| t <= 1.0) {
        return true;
    }
    let inside_box = other.bounds.as_ref().is_some_and(|b| {
        (0..3).all(|k| point[k] >= f64::from(b.min[k]) && point[k] <= f64::from(b.max[k]))
    });
    // A point on a surface of the other mesh is decided above; inside and
    // outside are not told apart there.
    if !other.closed || !inside_box || hierarchy.blocked(behind, way, 0.0, 1.0, &[]) {
        return false;
    }
    inside(hierarchy, point)
}

/// Whether `point` is inside the closed mesh of `hierarchy`: the nearest
/// face the ray along [`SKEW`] crosses looks along it (the ray leaves the
/// body there) and no face is crossed before it.
fn inside(hierarchy: &Hierarchy, point: V) -> bool {
    hierarchy
        .exit(point, SKEW)
        .is_some_and(|(t, face)| !hierarchy.blocked(point, SKEW, 0.0, t, &[face]))
}

#[cfg(test)]
mod tests;
