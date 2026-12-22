//! Print pose of a part (AG-PJ-06): how it lies on the bed for printing,
//! declared with the part (`part("Hull", #{ pose: #{ rotate: ["x", 180] } }, …)`)
//! instead of a second part that only turns the first one. Export writes
//! parts in their print pose; render shows them where they are modelled.
//! A kit of parts is arranged on the bed in rows (AG-SV-09). An object too
//! long for the bed is turned about Z until it lies on it (AG-SV-11).

use serde::{Deserialize, Serialize};

use crate::mesh::{ShapeMesh, TriMesh};

/// Rotations about origin axes (applied in order), then the part stands on
/// z = 0, centred on the Z axis; `count` copies are printed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrintPose {
    /// `(unit axis, angle in degrees)`, right-hand rule.
    pub rotate: Vec<([f64; 3], f64)>,
    pub count: u32,
}

impl Default for PrintPose {
    fn default() -> Self {
        Self { rotate: Vec::new(), count: 1 }
    }
}

/// Rotation matrix (rows) about the unit `axis` by `deg` degrees.
fn rotation(axis: [f64; 3], deg: f64) -> [[f64; 3]; 3] {
    let (s, c) = deg.to_radians().sin_cos();
    let t = 1.0 - c;
    let [x, y, z] = axis;
    [
        [t * x * x + c, t * x * y - s * z, t * x * z + s * y],
        [t * x * y + s * z, t * y * y + c, t * y * z - s * x],
        [t * x * z - s * y, t * y * z + s * x, t * z * z + c],
    ]
}

fn apply(m: &[[f64; 3]; 3], p: [f32; 3]) -> [f64; 3] {
    let p = p.map(f64::from);
    std::array::from_fn(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2])
}

impl PrintPose {
    /// The mesh turned into this pose and stood on the bed, centred.
    pub fn apply(&self, mesh: &TriMesh) -> TriMesh {
        self.apply_all(&[mesh]).pop().unwrap_or_default()
    }

    /// Several meshes that print as one object (AG-PJ-07) turned into this
    /// pose together: they keep their places relative to each other, and
    /// their joint box stands on the bed, centred.
    pub fn apply_all(&self, meshes: &[&TriMesh]) -> Vec<TriMesh> {
        let (m, shift) = self.placement(meshes);
        meshes.iter().map(|mesh| placed(&m, shift, mesh)).collect()
    }

    /// Shapes posed together like [`Self::apply_all`], with their edges
    /// and colours: what a picture of the pose shows (AG-PR-03).
    pub fn apply_shapes(&self, shapes: &[&ShapeMesh]) -> Vec<ShapeMesh> {
        let faces: Vec<&TriMesh> = shapes.iter().map(|shape| &shape.faces).collect();
        let (m, shift) = self.placement(&faces);
        shapes
            .iter()
            .map(|shape| {
                let mut posed = (*shape).clone();
                posed.faces = placed(&m, shift, &shape.faces);
                for point in &mut posed.edges.points {
                    let turned = apply(&m, *point);
                    *point = std::array::from_fn(|k| (turned[k] + shift[k]) as f32);
                }
                posed
            })
            .collect()
    }

    /// The turns as one matrix (rows).
    fn matrix(&self) -> [[f64; 3]; 3] {
        let mut m = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        for &(axis, deg) in &self.rotate {
            let r = rotation(axis, deg);
            m = std::array::from_fn(|i| {
                std::array::from_fn(|j| (0..3).map(|k| r[i][k] * m[k][j]).sum())
            });
        }
        m
    }

    /// The direction of the model that points to the bed in this pose.
    pub fn down(&self) -> [f64; 3] {
        // What the turns bring to -Z: the last row of the matrix, negated.
        self.matrix()[2].map(|c| -c + 0.0)
    }

    /// The turns as a matrix and the shift that stands `meshes` on the
    /// bed, centred.
    fn placement(&self, meshes: &[&TriMesh]) -> ([[f64; 3]; 3], [f64; 3]) {
        let m = self.matrix();
        let turned: Vec<Vec<[f64; 3]>> = meshes
            .iter()
            .map(|mesh| mesh.positions.iter().map(|&p| apply(&m, p)).collect())
            .collect();
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for p in turned.iter().flatten() {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        (m, [-(lo[0] + hi[0]) / 2.0, -(lo[1] + hi[1]) / 2.0, -lo[2]])
    }
}

/// `mesh` turned by `m` (rows) and moved by `shift`.
fn placed(m: &[[f64; 3]; 3], shift: [f64; 3], mesh: &TriMesh) -> TriMesh {
    TriMesh {
        positions: mesh
            .positions
            .iter()
            .map(|&p| {
                let turned = apply(m, p);
                std::array::from_fn(|k| (turned[k] + shift[k]) as f32)
            })
            .collect(),
        normals: mesh.normals.iter().map(|&n| apply(m, n).map(|c| c as f32)).collect(),
        indices: mesh.indices.clone(),
        face_ids: mesh.face_ids.clone(),
    }
}

/// Gap between parts on the bed, mm.
pub const ARRANGE_GAP_MM: f32 = 5.0;

/// The convex hull of `points`, counter-clockwise (monotone chain).
fn hull(mut points: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    points.dedup();
    if points.len() < 3 {
        return points;
    }
    let turn = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    };
    let mut chain: Vec<[f64; 2]> = Vec::with_capacity(points.len() + 1);
    for pass in 0..2 {
        let start = chain.len();
        let walk: Box<dyn Iterator<Item = &[f64; 2]>> =
            if pass == 0 { Box::new(points.iter()) } else { Box::new(points.iter().rev()) };
        for &p in walk {
            while chain.len() >= start + 2
                && turn(chain[chain.len() - 2], chain[chain.len() - 1], p) <= 0.0
            {
                chain.pop();
            }
            chain.push(p);
        }
        chain.pop();
    }
    chain
}

/// Whether the convex, counter-clockwise polygon `hull` and the box
/// `lo..hi` have no point in common (separating axes).
fn apart(hull: &[[f64; 2]], lo: [f64; 2], hi: [f64; 2]) -> bool {
    for k in 0..2 {
        let (min, max) = hull
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| (lo.min(p[k]), hi.max(p[k])));
        if max < lo[k] || min > hi[k] {
            return true;
        }
    }
    let corners = [lo, [hi[0], lo[1]], hi, [lo[0], hi[1]]];
    (0..hull.len()).any(|i| {
        let (a, b) = (hull[i], hull[(i + 1) % hull.len()]);
        // Outside is to the right of every edge.
        corners.iter().all(|c| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]) < 0.0)
    })
}

/// The turn about Z, in whole degrees from 1 to 179, that lays an object
/// too large for the bed onto it (AG-SV-11): its footprint, centred on a
/// bed of `bed` mm (width, depth), keeps `margin` to every edge and stays
/// clear of the zone `corner` (width, depth) at the bed's front left
/// corner. Of the turns that fit, the one with the most room to the edges
/// (a long part lies along the diagonal). `None` if no turn fits.
pub fn turn_to_fit(
    meshes: &[&TriMesh],
    bed: [f32; 2],
    margin: f32,
    corner: [f32; 2],
) -> Option<f64> {
    centred(meshes, bed, margin, corner, 1..180)
}

/// Whether the outline of an object that is not turned has room in the
/// middle of the bed, as [`turn_to_fit`] judges it.
pub(super) fn fits_centred(
    meshes: &[&TriMesh],
    bed: [f32; 2],
    margin: f32,
    corner: [f32; 2],
) -> bool {
    centred(meshes, bed, margin, corner, 0..1).is_some()
}

/// The best of `turns` (whole degrees) for an object in the middle of the
/// bed.
fn centred(
    meshes: &[&TriMesh],
    bed: [f32; 2],
    margin: f32,
    corner: [f32; 2],
    turns: std::ops::Range<u32>,
) -> Option<f64> {
    let points: Vec<[f64; 2]> = meshes
        .iter()
        .flat_map(|mesh| mesh.positions.iter().map(|p| [f64::from(p[0]), f64::from(p[1])]))
        .collect();
    let outline = hull(points);
    if outline.is_empty() {
        return None;
    }
    let (bed, margin) = (bed.map(f64::from), f64::from(margin));
    let room = [bed[0] - 2.0 * margin, bed[1] - 2.0 * margin];
    let zone = corner.map(|c| if c > 0.0 { f64::from(c) + margin } else { 0.0 });
    let mut best: Option<(f64, f64)> = None;
    for deg in turns {
        let (s, c) = f64::from(deg).to_radians().sin_cos();
        let turned: Vec<[f64; 2]> =
            outline.iter().map(|p| [c * p[0] - s * p[1], s * p[0] + c * p[1]]).collect();
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in &turned {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let slack = (room[0] - (hi[0] - lo[0])).min(room[1] - (hi[1] - lo[1]));
        if slack < 0.0 || best.is_some_and(|(_, most)| slack <= most) {
            continue;
        }
        // Centred on the bed, as the object will lie.
        let shift = [bed[0] / 2.0 - (lo[0] + hi[0]) / 2.0, bed[1] / 2.0 - (lo[1] + hi[1]) / 2.0];
        let placed: Vec<[f64; 2]> =
            turned.iter().map(|p| [p[0] + shift[0], p[1] + shift[1]]).collect();
        if zone[0] > 0.0 && zone[1] > 0.0 && !apart(&placed, [0.0; 2], zone) {
            continue;
        }
        best = Some((f64::from(deg), slack));
    }
    best.map(|(deg, _)| deg)
}

/// Places footprints `sizes` (x, y extents, mm) in rows from the bed's
/// front left corner: a row ends where the next part would pass
/// `bed_width`. Returns the centre of each footprint. Rows that pass the
/// bed's depth continue behind it; the slicer moves them to other plates.
pub fn arrange(sizes: &[[f32; 2]], bed_width: f32) -> Vec<[f32; 2]> {
    let mut centres = Vec::with_capacity(sizes.len());
    let (mut x, mut y, mut row_depth) = (0.0f32, 0.0f32, 0.0f32);
    for &[w, d] in sizes {
        if x > 0.0 && x + w > bed_width {
            x = 0.0;
            y += row_depth + ARRANGE_GAP_MM;
            row_depth = 0.0;
        }
        centres.push([x + w / 2.0, y + d / 2.0]);
        x += w + ARRANGE_GAP_MM;
        row_depth = row_depth.max(d);
    }
    centres
}

#[cfg(test)]
mod tests;
