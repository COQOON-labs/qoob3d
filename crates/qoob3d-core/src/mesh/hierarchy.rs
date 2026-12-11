//! A bounding volume hierarchy over the triangles of a mesh, for rays:
//! where a ray leaves a body (wall thickness, AG-SC-39) and whether
//! something stands between two points (visible edges, AG-PH-04). Halved
//! by the median along the longest axis, so a ray meets about `log n`
//! boxes.

use super::TriMesh;

pub(crate) type V = [f64; 3];

/// Triangles per leaf of the hierarchy.
const LEAF: usize = 4;

pub(crate) fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// One triangle with what a ray test needs.
pub(crate) struct Triangle {
    a: V,
    e1: V,
    e2: V,
    /// Unit normal, outward for a counter-clockwise triangle.
    pub(crate) normal: V,
    pub(crate) area: f64,
}

impl Triangle {
    fn new([a, b, c]: [V; 3]) -> Self {
        let (e1, e2) = (sub(b, a), sub(c, a));
        let n = cross(e1, e2);
        let length = dot(n, n).sqrt();
        let normal = if length > 0.0 { n.map(|c| c / length) } else { [0.0; 3] };
        Self { a, e1, e2, normal, area: 0.5 * length }
    }

    pub(crate) fn point(&self, [_, v, w]: [f64; 3]) -> V {
        std::array::from_fn(|k| self.a[k] + self.e1[k] * v + self.e2[k] * w)
    }

    /// The ray parameter where `origin + t * dir` crosses the triangle
    /// (Möller–Trumbore), if it does at `t >= 0`.
    fn hit(&self, origin: V, dir: V) -> Option<f64> {
        let p = cross(dir, self.e2);
        let det = dot(self.e1, p);
        if det.abs() < 1e-300 {
            return None;
        }
        let s = sub(origin, self.a);
        let u = dot(s, p) / det;
        if !(0.0..=1.0).contains(&u) {
            return None;
        }
        let q = cross(s, self.e1);
        let v = dot(dir, q) / det;
        if v < 0.0 || u + v > 1.0 {
            return None;
        }
        let t = dot(self.e2, q) / det;
        (t >= 0.0).then_some(t)
    }
}

/// A node of the hierarchy: the box of its triangles and either the run
/// `first..first + count` of `Hierarchy::order` (a leaf) or its children,
/// the next node and `right`.
struct Node {
    lo: V,
    hi: V,
    first: u32,
    count: u32,
    right: u32,
}

pub(crate) struct Hierarchy {
    pub(crate) triangles: Vec<Triangle>,
    nodes: Vec<Node>,
    order: Vec<u32>,
}

impl Hierarchy {
    pub(crate) fn new(mesh: &TriMesh) -> Self {
        let corner = |i: u32| mesh.positions.get(i as usize).map(|p| p.map(f64::from));
        let triangles: Vec<Triangle> = mesh
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| match (corner(t[0]), corner(t[1]), corner(t[2])) {
                (Some(a), Some(b), Some(c)) => Triangle::new([a, b, c]),
                // An index outside the mesh: a triangle without area.
                _ => Triangle::new([[0.0; 3]; 3]),
            })
            .collect();
        let mut hierarchy =
            Self { order: (0..triangles.len() as u32).collect(), nodes: Vec::new(), triangles };
        if !hierarchy.order.is_empty() {
            hierarchy.split(0, hierarchy.order.len());
        }
        hierarchy
    }

    pub(crate) fn corners(&self, triangle: u32) -> [V; 3] {
        let t = &self.triangles[triangle as usize];
        [t.a, t.point([0.0, 1.0, 0.0]), t.point([0.0, 0.0, 1.0])]
    }

    /// Adds the node of `order[first..first + count]` and, below it, its
    /// children: halves by the median centre along the longest axis, so the
    /// depth is the logarithm of the triangle count.
    fn split(&mut self, first: usize, count: usize) {
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for &triangle in &self.order[first..first + count] {
            for p in self.corners(triangle) {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
        }
        let node = self.nodes.len();
        self.nodes.push(Node { lo, hi, first: first as u32, count: count as u32, right: 0 });
        if count <= LEAF {
            return;
        }
        let axis = (0..3).max_by(|&a, &b| (hi[a] - lo[a]).total_cmp(&(hi[b] - lo[b]))).unwrap_or(0);
        let Self { triangles, order, .. } = self;
        let centre = |triangle: u32| {
            let t = &triangles[triangle as usize];
            t.a[axis] + (t.e1[axis] + t.e2[axis]) / 3.0
        };
        let half = count / 2;
        order[first..first + count]
            .select_nth_unstable_by(half, |&a, &b| centre(a).total_cmp(&centre(b)));
        self.nodes[node].count = 0;
        self.split(first, half);
        self.nodes[node].right = self.nodes.len() as u32;
        self.split(first + half, count - half);
    }

    /// Whether the ray reaches the box of `node` before `limit`.
    fn reaches(node: &Node, origin: V, dir: V, limit: f64) -> bool {
        let (mut near, mut far) = (0.0f64, limit);
        for k in 0..3 {
            if dir[k].abs() < 1e-300 {
                if origin[k] < node.lo[k] || origin[k] > node.hi[k] {
                    return false;
                }
                continue;
            }
            let (a, b) = ((node.lo[k] - origin[k]) / dir[k], (node.hi[k] - origin[k]) / dir[k]);
            near = near.max(a.min(b));
            far = far.min(a.max(b));
        }
        near <= far
    }

    /// Where the ray leaves the body: the nearest crossing of a triangle
    /// that faces along the ray, and that triangle. Triangles that face the
    /// ray are the skins of other bodies inside this one and do not end the
    /// wall.
    pub(crate) fn exit(&self, origin: V, dir: V) -> Option<(f64, u32)> {
        let mut best: Option<(f64, u32)> = None;
        let mut stack = vec![0u32];
        while let Some(index) = stack.pop() {
            let Some(node) = self.nodes.get(index as usize) else { continue };
            if !Self::reaches(node, origin, dir, best.map_or(f64::INFINITY, |(t, _)| t)) {
                continue;
            }
            if node.count == 0 {
                stack.push(node.right);
                stack.push(index + 1);
                continue;
            }
            let run = node.first as usize..(node.first + node.count) as usize;
            for &index in &self.order[run] {
                let triangle = &self.triangles[index as usize];
                if dot(triangle.normal, dir) <= 0.0 {
                    continue;
                }
                if let Some(t) = triangle.hit(origin, dir)
                    && best.is_none_or(|(b, _)| t < b)
                {
                    best = Some((t, index));
                }
            }
        }
        best
    }

    /// Whether a triangle stands on the way from `origin` to
    /// `origin + dir`: crossed after `from` and before `to` (both as
    /// shares of that way). The triangles `skip` do not count.
    pub(crate) fn blocked(&self, origin: V, dir: V, from: f64, to: f64, skip: &[u32]) -> bool {
        let mut stack = vec![0u32];
        while let Some(index) = stack.pop() {
            let Some(node) = self.nodes.get(index as usize) else { continue };
            if !Self::reaches(node, origin, dir, to) {
                continue;
            }
            if node.count == 0 {
                stack.push(node.right);
                stack.push(index + 1);
                continue;
            }
            let run = node.first as usize..(node.first + node.count) as usize;
            for &index in &self.order[run] {
                if skip.contains(&index) {
                    continue;
                }
                let crossed = self.triangles[index as usize].hit(origin, dir);
                if crossed.is_some_and(|t| t > from && t < to) {
                    return true;
                }
            }
        }
        false
    }
}
