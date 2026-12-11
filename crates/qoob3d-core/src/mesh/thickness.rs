//! Wall thickness of a closed triangle mesh (AG-SC-39, ADR-0034): how much
//! material lies behind its surface. From four points of every triangle a
//! ray runs into the body, against the triangle's normal; where it leaves
//! the body again is the far side of the wall. A bounding volume hierarchy
//! keeps that near `n log n` for the meshes of real models.
//!
//! This is the ray method of print analysis: it reports a rail, a fin or a
//! mast that is thinner than the limit, and also the tip of a sharp edge,
//! which is as thin as the limit somewhere. A surface that is not closed
//! has no far side there and is never thin.
//!
//! [`Measure::edge_mm`] leaves the strip beside such an edge out (AG-SC-40):
//! where the ray leaves through a surface that stands at an angle to the
//! one it started from, the two meet in a line, and a point nearer to that
//! line than the strip is wide is not measured. Walls with parallel faces
//! have no such line and are always measured.
//!
//! Thin triangles that touch, or that are the two faces of one wall, form
//! a place ([`ThinPlace`]): a fin, a rail, a lip.

use std::collections::HashMap;

use super::hierarchy::{Hierarchy, dot};
use super::{Aabb, TriMesh};

/// Barycentric coordinates of the points a triangle is measured at: its
/// centre and one point towards each corner.
const SAMPLES: [[f64; 3]; 4] =
    [[1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0], [0.6, 0.2, 0.2], [0.2, 0.6, 0.2], [0.2, 0.2, 0.6]];
/// How far inside the surface a ray starts, mm: behind the triangle it
/// comes from and behind the rounding of `f32` coordinates.
const START_MM: f64 = 1e-5;
/// A wall counts as thinner than the limit only if it is so by more than
/// this, mm: a wall modelled with exactly the limit is not thin.
pub const THIN_TOLERANCE_MM: f64 = 1e-4;
/// Vertices closer than this are one, mm: the grid of [`TriMesh::welded`].
const WELD_MM: f64 = 1e-4;
/// The thin places a result lists, thinnest first.
pub const WORST_PLACES: usize = 5;

/// How walls are measured.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Measure {
    /// Width of the strip beside a sharp edge that is not measured, mm; 0
    /// measures everything.
    pub edge_mm: f64,
}

/// One connected thin place of a mesh.
#[derive(Debug, Clone, PartialEq)]
pub struct ThinPlace {
    /// Its surface with a thin wall behind it, mm².
    pub area_mm2: f64,
    /// Its thinnest wall in mm and the surface point it was measured from.
    pub thinnest: (f64, [f64; 3]),
    /// The box around its thin points.
    pub bounds: Aabb,
}

/// Where a mesh is thinner than a limit.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ThinWalls {
    /// Area of the surface with a wall thinner than the limit behind it,
    /// mm² (a quarter of a triangle per measured point).
    pub area_mm2: f64,
    /// The thinnest wall of the whole mesh in mm and the surface point it
    /// was measured from; `None` if no ray found a far side (no closed body).
    pub thinnest: Option<(f64, [f64; 3])>,
    /// The box around the thin places, `None` if there is none.
    pub bounds: Option<Aabb>,
    /// The triangles with a thin place, ascending.
    pub triangles: Vec<u32>,
    /// The thin places, the one with the thinnest wall first (then the
    /// larger one).
    pub places: Vec<ThinPlace>,
}

/// Sets of triangles that belong together (union-find).
struct Groups(Vec<u32>);

impl Groups {
    fn of(&mut self, mut triangle: u32) -> u32 {
        while self.0[triangle as usize] != triangle {
            // Halve the path on the way up.
            let parent = self.0[triangle as usize];
            self.0[triangle as usize] = self.0[parent as usize];
            triangle = self.0[triangle as usize];
        }
        triangle
    }

    fn join(&mut self, a: u32, b: u32) {
        let (a, b) = (self.of(a), self.of(b));
        self.0[a.max(b) as usize] = a.min(b);
    }
}

/// What the rays from one triangle found.
struct Thin {
    triangle: u32,
    area_mm2: f64,
    thinnest: (f64, [f64; 3]),
    lo: [f32; 3],
    hi: [f32; 3],
    /// The triangles the thin rays left through: the other face of the wall.
    across: Vec<u32>,
}

impl TriMesh {
    /// Where the wall behind the surface is thinner than `min_mm` (by more
    /// than [`THIN_TOLERANCE_MM`]), measured along the inward normal at
    /// four points of every triangle.
    pub fn thin_walls(&self, min_mm: f64) -> ThinWalls {
        self.thin_walls_with(min_mm, Measure::default())
    }

    /// As [`Self::thin_walls`], measured as `measure` says.
    pub fn thin_walls_with(&self, min_mm: f64, measure: Measure) -> ThinWalls {
        let hierarchy = Hierarchy::new(self);
        let mut found = ThinWalls::default();
        let mut thin: Vec<Thin> = Vec::new();
        for (index, triangle) in hierarchy.triangles.iter().enumerate() {
            if triangle.area <= 0.0 {
                continue;
            }
            let inward = triangle.normal.map(|c| -c);
            let mut here: Option<Thin> = None;
            for sample in SAMPLES {
                let point = triangle.point(sample);
                let origin = std::array::from_fn(|k| point[k] + inward[k] * START_MM);
                let Some((t, exit)) = hierarchy.exit(origin, inward) else { continue };
                let wall = t + START_MM;
                // The two surfaces stand at the angle whose cosine this is;
                // their planes meet `wall / tan` of it away from the point.
                let cos = dot(hierarchy.triangles[exit as usize].normal, inward).clamp(0.0, 1.0);
                let sin = (1.0 - cos * cos).sqrt();
                if wall * cos < measure.edge_mm * sin {
                    continue;
                }
                if found.thinnest.is_none_or(|(thinnest, _)| wall < thinnest) {
                    found.thinnest = Some((wall, point));
                }
                if wall < min_mm - THIN_TOLERANCE_MM {
                    let point32 = point.map(|c| c as f32);
                    let here = here.get_or_insert(Thin {
                        triangle: index as u32,
                        area_mm2: 0.0,
                        thinnest: (wall, point),
                        lo: point32,
                        hi: point32,
                        across: Vec::new(),
                    });
                    here.area_mm2 += triangle.area / SAMPLES.len() as f64;
                    if wall < here.thinnest.0 {
                        here.thinnest = (wall, point);
                    }
                    here.lo = std::array::from_fn(|k| here.lo[k].min(point32[k]));
                    here.hi = std::array::from_fn(|k| here.hi[k].max(point32[k]));
                    here.across.push(exit);
                }
            }
            thin.extend(here);
        }
        found.area_mm2 = thin.iter().map(|t| t.area_mm2).sum();
        found.triangles = thin.iter().map(|t| t.triangle).collect();
        found.places = places(&hierarchy, &thin);
        found.bounds = found.places.iter().map(|place| place.bounds).reduce(|a, b| Aabb {
            min: std::array::from_fn(|k| a.min[k].min(b.min[k])),
            max: std::array::from_fn(|k| a.max[k].max(b.max[k])),
        });
        found
    }
}

/// The thin triangles as places: triangles that share a corner belong
/// together, and so do the two faces of a wall.
fn places(hierarchy: &Hierarchy, thin: &[Thin]) -> Vec<ThinPlace> {
    let mut groups = Groups((0..hierarchy.triangles.len() as u32).collect());
    let is_thin: std::collections::HashSet<u32> = thin.iter().map(|t| t.triangle).collect();
    let mut at_corner: HashMap<[i64; 3], u32> = HashMap::new();
    for found in thin {
        for corner in hierarchy.corners(found.triangle) {
            let key = corner.map(|c| (c / WELD_MM).round() as i64);
            let first = *at_corner.entry(key).or_insert(found.triangle);
            groups.join(first, found.triangle);
        }
        for &other in found.across.iter().filter(|other| is_thin.contains(other)) {
            groups.join(found.triangle, other);
        }
    }
    let mut by_group: HashMap<u32, ThinPlace> = HashMap::new();
    for found in thin {
        let place = by_group.entry(groups.of(found.triangle)).or_insert(ThinPlace {
            area_mm2: 0.0,
            thinnest: found.thinnest,
            bounds: Aabb { min: found.lo, max: found.hi },
        });
        place.area_mm2 += found.area_mm2;
        if found.thinnest.0 < place.thinnest.0 {
            place.thinnest = found.thinnest;
        }
        for k in 0..3 {
            place.bounds.min[k] = place.bounds.min[k].min(found.lo[k]);
            place.bounds.max[k] = place.bounds.max[k].max(found.hi[k]);
        }
    }
    let mut places: Vec<ThinPlace> = by_group.into_values().collect();
    // Walls that are equal within the tolerance are ordered by size, then
    // by position, so the order does not hang on the last digits.
    places.sort_by(|a, b| {
        let wall = |p: &ThinPlace| (p.thinnest.0 / THIN_TOLERANCE_MM).round();
        wall(a)
            .total_cmp(&wall(b))
            .then(b.area_mm2.total_cmp(&a.area_mm2))
            .then(a.bounds.min.map(f32::to_bits).cmp(&b.bounds.min.map(f32::to_bits)))
    });
    places
}

impl super::ShapeMesh {
    /// This mesh with the triangles `triangles` in `color` (sRGB, opaque):
    /// they get vertices of their own at the end of the mesh, so their
    /// neighbours keep their colour.
    #[must_use]
    pub fn with_marked(mut self, triangles: &[u32], color: [u8; 3]) -> Self {
        let first = self.faces.positions.len() as u32;
        for &triangle in triangles {
            let at = triangle as usize * 3;
            let Some(corners) = self.faces.indices.get(at..at + 3).map(<[u32]>::to_vec) else {
                continue;
            };
            for (k, corner) in corners.into_iter().enumerate() {
                let position = self.faces.positions.get(corner as usize).copied();
                let normal = self.faces.normals.get(corner as usize).copied();
                let (Some(position), Some(normal)) = (position, normal) else { continue };
                self.faces.indices[at + k] = self.faces.positions.len() as u32;
                self.faces.positions.push(position);
                self.faces.normals.push(normal);
            }
        }
        let end = self.faces.positions.len() as u32;
        if end > first {
            let [r, g, b] = color;
            self.tints.push(super::Tint { vertices: first..end, color: [r, g, b, u8::MAX] });
        }
        self
    }
}

#[cfg(test)]
mod tests;
