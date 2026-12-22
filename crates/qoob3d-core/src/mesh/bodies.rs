//! The separate bodies of a mesh (AG-MC-29): the groups of triangles that
//! hang together through shared edges in the form a slicer gets
//! ([`TriMesh::welded`]), each with its place and size. Surfaces that only
//! touch (an edge with more than two triangles) are not joined. A part that was
//! meant to be one piece and is several (a radar box that floats above
//! its mast, a rail that misses the deck by a hair) shows here.

use std::collections::HashMap;

use super::TriMesh;

/// One body of a mesh.
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
    pub triangles: u32,
    /// Enclosed volume in mm³; negative for a shell that is inside out: a
    /// void inside another body.
    pub volume_mm3: f64,
    pub area_mm2: f64,
    /// Lowest and highest corner of the box around it, mm.
    pub bounds: [[f64; 3]; 2],
    /// The centre of its volume; of a shell that encloses none the middle
    /// of its box.
    pub center: [f64; 3],
    /// Every edge has exactly two triangles.
    pub closed: bool,
}

impl Body {
    /// A shell that is inside out.
    #[must_use]
    pub fn is_void(&self) -> bool {
        self.volume_mm3 < 0.0
    }

    #[must_use]
    pub fn size(&self) -> [f64; 3] {
        std::array::from_fn(|k| self.bounds[1][k] - self.bounds[0][k])
    }

    /// How far the box of this body is from the box of `other`, mm; 0 if
    /// they touch or overlap.
    #[must_use]
    pub fn box_gap(&self, other: &Self) -> f64 {
        (0..3)
            .map(|k| {
                let apart = (other.bounds[0][k] - self.bounds[1][k])
                    .max(self.bounds[0][k] - other.bounds[1][k]);
                apart.max(0.0).powi(2)
            })
            .sum::<f64>()
            .sqrt()
    }
}

/// The group `item` belongs to (union-find with path halving).
fn root(group: &mut [u32], mut item: u32) -> u32 {
    while group[item as usize] != item {
        group[item as usize] = group[group[item as usize] as usize];
        item = group[item as usize];
    }
    item
}

/// Angles closer than this are one direction, radians.
const SAME_ANGLE: f64 = 1e-6;

/// The triangles `on_edge` of the edge between the vertices `edge` in
/// pairs that enclose material between them. Each triangle has its
/// material behind it; seen along the edge the triangles stand around it
/// like spokes, and a spoke with its material ahead belongs to the next
/// spoke that has its material behind. Triangles that find no partner go
/// to `alone`.
fn around(
    positions: &[[f32; 3]],
    triangles: &[[u32; 3]],
    edge: (u32, u32),
    on_edge: &[u32],
    alone: &mut Vec<u32>,
) -> Vec<(u32, u32)> {
    let at = |vertex: u32| positions[vertex as usize].map(f64::from);
    let (a, b) = (at(edge.0), at(edge.1));
    let along: [f64; 3] = std::array::from_fn(|k| b[k] - a[k]);
    let dot = |u: [f64; 3], v: [f64; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    let cross = |u: [f64; 3], v: [f64; 3]| {
        [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
    };
    // (angle of the spoke, material ahead, triangle).
    let mut spokes: Vec<(i64, bool, u32)> = Vec::new();
    let mut frame: Option<([f64; 3], [f64; 3])> = None;
    for &triangle in on_edge {
        let corners = triangles[triangle as usize];
        let Some(k) = (0..3).find(|&k| corners[k] != edge.0 && corners[k] != edge.1) else {
            alone.push(triangle);
            continue;
        };
        // The spoke: from the edge to the third corner, square to the edge.
        let to: [f64; 3] = std::array::from_fn(|i| at(corners[k])[i] - a[i]);
        let share = dot(to, along) / dot(along, along);
        let spoke: [f64; 3] = std::array::from_fn(|i| to[i] - share * along[i]);
        let (u, v) = *frame.get_or_insert_with(|| (spoke, cross(along, spoke)));
        let scale = dot(along, along).sqrt();
        let angle = (dot(spoke, v) / scale).atan2(dot(spoke, u));
        let turn = std::f64::consts::TAU;
        let step = ((angle.rem_euclid(turn)) / SAME_ANGLE).round() as i64;
        let steps = (turn / SAME_ANGLE).round() as i64;
        // The triangle runs along the edge from its first to its second
        // vertex if the third corner follows the second: then its normal
        // is the spoke turned ahead, and its material lies behind it.
        let forward = corners[(k + 1) % 3] == edge.0;
        spokes.push((step % steps, !forward, triangle));
    }
    // At one angle the spoke that closes comes before the one that opens.
    spokes.sort_unstable();
    let mut pairs = Vec::new();
    let count = spokes.len();
    let mut used = vec![false; count];
    for i in 0..count {
        let (_, ahead, triangle) = spokes[i];
        if !ahead {
            continue;
        }
        let next = (i + 1) % count;
        if spokes[next].1 || used[next] || next == i {
            alone.push(triangle);
            continue;
        }
        used[i] = true;
        used[next] = true;
        pairs.push((triangle, spokes[next].2));
    }
    alone.extend((0..count).filter(|&i| !used[i] && !spokes[i].1).map(|i| spokes[i].2));
    pairs
}

impl TriMesh {
    /// The bodies of the mesh, the largest volume first (voids by the
    /// volume they take away).
    #[must_use]
    pub fn bodies(&self) -> Vec<Body> {
        let (positions, triangles) = self.welded();
        let corner = |vertex: u32| positions.get(vertex as usize).map(|p| p.map(f64::from));
        let edges_of = |corners: &[u32; 3]| {
            let corners = *corners;
            (0..3).map(move |k| {
                let (a, b) = (corners[k], corners[(k + 1) % 3]);
                (a.min(b), a.max(b))
            })
        };
        // The triangles on every edge.
        let mut edges: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
        for (triangle, corners) in triangles.iter().enumerate() {
            for edge in edges_of(corners) {
                edges.entry(edge).or_default().push(triangle as u32);
            }
        }
        // Two triangles that meet at an edge are one body. Where more
        // meet (two boxes with a common edge or face) the surfaces of
        // several bodies touch: there each triangle belongs to the one
        // that closes the material behind it.
        let mut group: Vec<u32> = (0..triangles.len() as u32).collect();
        let mut alone: Vec<u32> = Vec::new();
        for (edge, on_edge) in &edges {
            let pairs = match on_edge[..] {
                [one, other] => vec![(one, other)],
                _ => around(&positions, &triangles, *edge, on_edge, &mut alone),
            };
            for (one, other) in pairs {
                let (one, other) = (root(&mut group, one), root(&mut group, other));
                group[one as usize] = other;
            }
        }
        // A body is closed if each of its triangles found its neighbour at
        // every edge.
        let mut open = vec![false; triangles.len()];
        for triangle in alone {
            open[root(&mut group, triangle) as usize] = true;
        }
        let mut found: HashMap<u32, (Body, [f64; 3])> = HashMap::new();
        for (triangle, corners) in triangles.iter().enumerate() {
            let (Some(a), Some(b), Some(c)) =
                (corner(corners[0]), corner(corners[1]), corner(corners[2]))
            else {
                continue;
            };
            let of = root(&mut group, triangle as u32);
            let (body, moment) = found.entry(of).or_insert_with(|| {
                let empty = Body {
                    triangles: 0,
                    volume_mm3: 0.0,
                    area_mm2: 0.0,
                    bounds: [[f64::MAX; 3], [f64::MIN; 3]],
                    center: [0.0; 3],
                    closed: !open[of as usize],
                };
                (empty, [0.0; 3])
            });
            body.triangles += 1;
            for p in [a, b, c] {
                for (k, at) in p.into_iter().enumerate() {
                    body.bounds[0][k] = body.bounds[0][k].min(at);
                    body.bounds[1][k] = body.bounds[1][k].max(at);
                }
            }
            let cross =
                [b[1] * c[2] - b[2] * c[1], b[2] * c[0] - b[0] * c[2], b[0] * c[1] - b[1] * c[0]];
            // The tetrahedron from the origin to the triangle.
            let volume = (a[0] * cross[0] + a[1] * cross[1] + a[2] * cross[2]) / 6.0;
            body.volume_mm3 += volume;
            for k in 0..3 {
                moment[k] += volume * (a[k] + b[k] + c[k]) / 4.0;
            }
            let (u, v): ([f64; 3], [f64; 3]) =
                (std::array::from_fn(|k| b[k] - a[k]), std::array::from_fn(|k| c[k] - a[k]));
            let n =
                [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            body.area_mm2 += n.iter().map(|c| c * c).sum::<f64>().sqrt() / 2.0;
        }
        let mut bodies: Vec<Body> = found
            .into_values()
            .map(|(mut body, moment)| {
                let size = body.size();
                // A volume below a millionth of its box is none: a flat
                // sheet has no centre of volume.
                let solid = body.volume_mm3.abs() > 1e-6 * size[0] * size[1] * size[2];
                body.center = std::array::from_fn(|k| {
                    if solid && body.closed {
                        moment[k] / body.volume_mm3
                    } else {
                        (body.bounds[0][k] + body.bounds[1][k]) / 2.0
                    }
                });
                body
            })
            .collect();
        // Equal volumes in a fixed order: by their place.
        bodies.sort_by(|a, b| {
            let place = |body: &Body| body.bounds[0];
            b.volume_mm3
                .abs()
                .total_cmp(&a.volume_mm3.abs())
                .then_with(|| place(a).partial_cmp(&place(b)).unwrap_or(std::cmp::Ordering::Equal))
        });
        bodies
    }
}

#[cfg(test)]
mod tests;
