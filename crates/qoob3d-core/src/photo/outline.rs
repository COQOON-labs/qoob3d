//! The edges of a model as a camera sees them (AG-PH-04, ADR-0058): the
//! visible outlines and creases of meshes as lines in pixels, to measure
//! how far the model is from the edges in a photo instead of looking at
//! two pictures.
//!
//! An edge of the mesh is a candidate if it is an *outline* (one of its two
//! triangles faces the camera, the other does not: where a body ends
//! against what is behind it), a *crease* (both face the camera and meet at
//! an angle) or a *border* (it has one triangle only: the rim of an open
//! mesh). Every candidate is cut into pieces of about [`STEP_PX`] pixels;
//! a piece is visible if its middle lies in the picture and no triangle of
//! any mesh stands between it and the camera. Visible pieces are chained
//! into lines and straightened within [`SIMPLIFY_PX`].

use std::collections::HashMap;

use super::optics::PhotoView;
use crate::mesh::TriMesh;
use crate::mesh::hierarchy::{Hierarchy, V, dot, sub};

/// Length of the pieces an edge is tested in, pixels: where an edge
/// disappears behind another body is found this exactly.
pub const STEP_PX: f64 = 2.0;
/// A line leaves out points that are closer than this to the line through
/// their neighbours, pixels.
pub const SIMPLIFY_PX: f64 = 0.75;
/// Pieces per edge at most, however long it is in the picture.
const MAX_PIECES: usize = 4096;
/// Vertices closer than this are one, mm: the grid of [`TriMesh::welded`].
const WELD_MM: f64 = 1e-4;
/// An edge is cut off this far in front of the camera, as a share of its
/// distance to the scene's far end.
const NEAR: f64 = 1e-6;
/// What stands this close before a point of an edge does not hide it (as a
/// share of the way from the camera, plus 0.1 µm): bodies that touch there.
const TOUCH: f64 = 1e-6;

/// What an edge is to the camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    /// Where a body ends against what is behind it.
    Outline,
    /// Two faces that both look at the camera meet at an angle.
    Crease,
    /// The rim of an open mesh.
    Border,
}

impl Kind {
    /// Every kind.
    pub const ALL: [Self; 3] = [Self::Outline, Self::Crease, Self::Border];

    pub fn name(self) -> &'static str {
        match self {
            Self::Outline => "outline",
            Self::Crease => "crease",
            Self::Border => "border",
        }
    }
}

/// Which edges are wanted.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// The kinds that are listed; lines of another kind count nowhere.
    pub kinds: Vec<Kind>,
    /// Faces that meet at more than this angle make a crease, degrees.
    pub crease_deg: f64,
    /// Lines shorter than this are left out, pixels.
    pub min_px: f64,
    /// The longest lines are kept, this many at most.
    pub max_lines: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self { kinds: Kind::ALL.to_vec(), crease_deg: 25.0, min_px: 8.0, max_lines: 200 }
    }
}

/// One visible line.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub kind: Kind,
    /// Index of the mesh the line belongs to.
    pub mesh: usize,
    /// The line in the picture, pixels from its top left corner. A closed
    /// line ends where it starts.
    pub pixels: Vec<[f64; 2]>,
    /// The same points on the model, mm.
    pub points: Vec<[f64; 3]>,
    /// How far ahead of the camera the nearest and the farthest point are, mm.
    pub depth_mm: [f64; 2],
    pub length_px: f64,
}

/// The visible edges of a scene.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Edges {
    /// Longest first.
    pub lines: Vec<Line>,
    /// Lines left out because they are shorter than `min_px`.
    pub short: usize,
    /// Lines left out because there are more than `max_lines`.
    pub dropped: usize,
}

/// One end of a piece: a vertex of the mesh, or a point on an edge where
/// it starts or stops being visible.
type Node = u64;

/// Consecutive visible pieces of one edge.
struct Run {
    kind: Kind,
    mesh: usize,
    ends: [Node; 2],
    points: Vec<V>,
}

struct Scene {
    hierarchy: Hierarchy,
    /// Welded vertex per triangle corner.
    corners: Vec<[u32; 3]>,
    /// Mesh per triangle.
    mesh: Vec<u32>,
    positions: Vec<V>,
}

impl Scene {
    fn of(meshes: &[&TriMesh]) -> Self {
        let mut all = TriMesh::default();
        let mut mesh = Vec::new();
        let mut welded: HashMap<(usize, [i64; 3]), u32> = HashMap::new();
        let mut positions = Vec::new();
        let mut corners = Vec::new();
        for (index, part) in meshes.iter().enumerate() {
            let base = all.positions.len() as u32;
            let count = part.positions.len() as u32;
            all.positions.extend_from_slice(&part.positions);
            for triangle in part.indices.as_chunks::<3>().0 {
                // An index outside the mesh: a triangle without area.
                let inside = triangle.iter().all(|i| *i < count);
                let triangle = if inside { *triangle } else { [0; 3] };
                all.indices.extend(triangle.map(|i| base + i));
                mesh.push(index as u32);
                corners.push(triangle.map(|i| {
                    let p = part.positions.get(i as usize).copied().unwrap_or_default();
                    let p = p.map(f64::from);
                    let key = (index, p.map(|c| (c / WELD_MM).round() as i64));
                    *welded.entry(key).or_insert_with(|| {
                        positions.push(p);
                        positions.len() as u32 - 1
                    })
                }));
            }
        }
        Self { hierarchy: Hierarchy::new(&all), corners, mesh, positions }
    }

    /// The edges with their triangles, in the order of the triangles.
    fn edges(&self) -> Vec<([u32; 2], Vec<u32>)> {
        let mut index: HashMap<[u32; 2], usize> = HashMap::new();
        let mut edges: Vec<([u32; 2], Vec<u32>)> = Vec::new();
        for (triangle, corners) in self.corners.iter().enumerate() {
            let [a, b, c] = *corners;
            if a == b || b == c || c == a || self.hierarchy.triangles[triangle].area <= 0.0 {
                continue;
            }
            for (from, to) in [(a, b), (b, c), (c, a)] {
                let key = [from.min(to), from.max(to)];
                let at = *index.entry(key).or_insert_with(|| {
                    edges.push((key, Vec::new()));
                    edges.len() - 1
                });
                edges[at].1.push(triangle as u32);
            }
        }
        edges
    }
}

/// What the camera makes of the edge with `triangles`, if it shows it.
fn kind(scene: &Scene, eye: V, triangles: &[u32], crease_cos: f64) -> Option<Kind> {
    let normal = |t: u32| scene.hierarchy.triangles[t as usize].normal;
    let front = |t: u32| dot(normal(t), sub(eye, scene.hierarchy.corners(t)[0])) > 0.0;
    match *triangles {
        [only] => (scene.hierarchy.triangles[only as usize].area > 0.0).then_some(Kind::Border),
        [a, b] => match (front(a), front(b)) {
            (true, true) => (dot(normal(a), normal(b)) < crease_cos).then_some(Kind::Crease),
            (false, false) => None,
            _ => Some(Kind::Outline),
        },
        // More than two triangles at an edge: shown if any faces the camera.
        _ => triangles.iter().any(|t| front(*t)).then_some(Kind::Crease),
    }
}

/// The camera's frame: depth of a point and whether nothing hides it.
struct Sight<'a> {
    scene: &'a Scene,
    view: &'a PhotoView,
    size: [f64; 2],
    back: V,
    near: f64,
}

impl Sight<'_> {
    fn depth(&self, point: V) -> f64 {
        -dot(sub(point, self.view.pinhole.eye), self.back)
    }

    /// Whether `point` is in the picture and nothing but `own` triangles
    /// stands before it.
    fn sees(&self, point: V, own: &[u32]) -> bool {
        let Some((pixel, depth)) = self.view.project(point, self.size) else { return false };
        let inside = (0..2).all(|k| (0.0..=self.size[k]).contains(&pixel[k]));
        if !inside {
            return false;
        }
        let eye = self.view.pinhole.eye;
        let way = sub(point, eye);
        let length = dot(way, way).sqrt().max(depth);
        let to = 1.0 - TOUCH - 1e-4 / length;
        !self.scene.hierarchy.blocked(eye, way, 0.0, to, own)
    }

    /// The visible runs of the edge from `a` to `b`.
    fn runs(&self, kind: Kind, [a, b]: [u32; 2], triangles: &[u32], next: &mut Node) -> Vec<Run> {
        let (pa, pb) = (self.scene.positions[a as usize], self.scene.positions[b as usize]);
        let (da, db) = (self.depth(pa), self.depth(pb));
        if da < self.near && db < self.near {
            return Vec::new();
        }
        // Cut off what is behind the camera.
        let cut = |near: f64, far: f64| (self.near - near) / (far - near);
        let (from, to) = match (da < self.near, db < self.near) {
            (true, _) => (cut(da, db), 1.0),
            (_, true) => (0.0, 1.0 - cut(db, da)),
            _ => (0.0, 1.0),
        };
        let at = |share: f64| -> V { std::array::from_fn(|k| pa[k] + (pb[k] - pa[k]) * share) };
        let pixel = |share: f64| self.view.project(at(share), self.size).map(|(pixel, _)| pixel);
        let pieces = match (pixel(from), pixel(to)) {
            (Some(p), Some(q)) => ((p[0] - q[0]).hypot(p[1] - q[1]) / STEP_PX).ceil(),
            _ => 64.0,
        };
        let pieces = if pieces.is_finite() { (pieces as usize).clamp(1, MAX_PIECES) } else { 64 };
        let share = |i: usize| from + (to - from) * i as f64 / pieces as f64;
        let mesh = self.scene.mesh[triangles[0] as usize] as usize;
        let mut fresh = || {
            *next += 1;
            *next
        };
        let mut runs: Vec<Run> = Vec::new();
        let mut open = false;
        for i in 0..pieces {
            if !self.sees(at(0.5 * (share(i) + share(i + 1))), triangles) {
                if let (true, Some(run)) = (open, runs.last_mut()) {
                    run.ends[1] = fresh();
                }
                open = false;
                continue;
            }
            if !open {
                let start = if i == 0 && from == 0.0 { Node::from(a) } else { fresh() };
                runs.push(Run { kind, mesh, ends: [start, 0], points: vec![at(share(i))] });
                open = true;
            }
            if let Some(run) = runs.last_mut() {
                run.points.push(at(share(i + 1)));
            }
        }
        if let (true, Some(run)) = (open, runs.last_mut()) {
            run.ends[1] = if to == 1.0 { Node::from(b) } else { fresh() };
        }
        runs
    }
}

/// The runs joined where exactly two of one kind and mesh meet: the points
/// of every chain, in order.
fn chains(runs: &[Run]) -> Vec<(Kind, usize, Vec<V>)> {
    let mut at: HashMap<(Kind, usize, Node), Vec<usize>> = HashMap::new();
    for (index, run) in runs.iter().enumerate() {
        for end in run.ends {
            at.entry((run.kind, run.mesh, end)).or_default().push(index);
        }
    }
    let mut used = vec![false; runs.len()];
    let mut chains = Vec::new();
    // Walks from the end `node` of the run `first` on, as long as exactly
    // one other unused run continues there.
    let walk = |first: usize, entered: Node, used: &mut Vec<bool>| -> Vec<V> {
        let (mut index, mut node) = (first, entered);
        let mut points: Vec<V> = Vec::new();
        loop {
            used[index] = true;
            let run = &runs[index];
            let forward = run.ends[0] == node;
            let exit = if forward { run.ends[1] } else { run.ends[0] };
            let skip = usize::from(!points.is_empty());
            if forward {
                points.extend(run.points.iter().skip(skip));
            } else {
                points.extend(run.points.iter().rev().skip(skip));
            }
            let meeting = &at[&(run.kind, run.mesh, exit)];
            let onward = meeting.iter().copied().find(|other| !used[*other]);
            match onward {
                Some(other) if meeting.len() == 2 => (index, node) = (other, exit),
                _ => return points,
            }
        }
    };
    // Lines with an end first (an end: a node where not exactly two meet),
    // then what is left: closed lines.
    for closed in [false, true] {
        for index in 0..runs.len() {
            if used[index] {
                continue;
            }
            let run = &runs[index];
            let end = |node: Node| at[&(run.kind, run.mesh, node)].len() != 2;
            let entered = match (closed, end(run.ends[0]), end(run.ends[1])) {
                (false, true, _) | (true, ..) => run.ends[0],
                (false, false, true) => run.ends[1],
                (false, false, false) => continue,
            };
            chains.push((run.kind, run.mesh, walk(index, entered, &mut used)));
        }
    }
    chains
}

/// The indices of `pixels` a line keeps: the ends and every point farther
/// than [`SIMPLIFY_PX`] from the line through the kept ones around it
/// (Douglas–Peucker, without recursion).
fn kept(pixels: &[[f64; 2]]) -> Vec<usize> {
    let Some(last) = pixels.len().checked_sub(1) else { return Vec::new() };
    let mut keep = vec![false; pixels.len()];
    (keep[0], keep[last]) = (true, true);
    let mut spans = vec![(0, last)];
    while let Some((first, last)) = spans.pop() {
        let (a, b) = (pixels[first], pixels[last]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let length = dx.hypot(dy);
        let away = |p: [f64; 2]| {
            if length > 0.0 {
                ((p[0] - a[0]) * dy - (p[1] - a[1]) * dx).abs() / length
            } else {
                (p[0] - a[0]).hypot(p[1] - a[1])
            }
        };
        let farthest = (first + 1..last).map(|i| (away(pixels[i]), i)).fold(
            None,
            |best: Option<(f64, usize)>, found| match best {
                Some(best) if best.0 >= found.0 => Some(best),
                _ => Some(found),
            },
        );
        if let Some((distance, middle)) = farthest
            && distance > SIMPLIFY_PX
        {
            keep[middle] = true;
            spans.push((first, middle));
            spans.push((middle, last));
        }
    }
    (0..pixels.len()).filter(|i| keep[*i]).collect()
}

/// The visible outlines, creases and borders of `meshes` in a picture of
/// `size` pixels taken by `view`. The meshes hide each other; a line
/// belongs to one mesh.
pub fn visible_edges(
    meshes: &[&TriMesh],
    view: &PhotoView,
    size: [f64; 2],
    settings: &Settings,
) -> Edges {
    visible_edges_of(meshes, &vec![true; meshes.len()], view, size, settings)
}

/// As `visible_edges`, with the lines of the meshes `listed` only: the
/// others hide edges as in the photo, but have no lines of their own.
pub fn visible_edges_of(
    meshes: &[&TriMesh],
    listed: &[bool],
    view: &PhotoView,
    size: [f64; 2],
    settings: &Settings,
) -> Edges {
    let Some((_, _, back)) = view.pinhole.axes() else { return Edges::default() };
    let scene = Scene::of(meshes);
    let eye = view.pinhole.eye;
    let far = scene.positions.iter().map(|p| -dot(sub(*p, eye), back)).fold(0.0, f64::max);
    let sight = Sight { scene: &scene, view, size, back, near: (far * NEAR).max(1e-9) };
    let crease_cos = settings.crease_deg.to_radians().cos();
    let mut next = scene.positions.len() as Node;
    let mut runs = Vec::new();
    for (ends, triangles) in scene.edges() {
        let kind = kind(&scene, eye, &triangles, crease_cos);
        if let Some(kind) = kind.filter(|kind| settings.kinds.contains(kind)) {
            runs.extend(sight.runs(kind, ends, &triangles, &mut next));
        }
    }
    let mut edges = Edges::default();
    for (kind, mesh, points) in chains(&runs) {
        if !listed.get(mesh).copied().unwrap_or(false) {
            continue;
        }
        let seen: Vec<(V, [f64; 2], f64)> = points
            .into_iter()
            .filter_map(|p| view.project(p, size).map(|(pixel, depth)| (p, pixel, depth)))
            .collect();
        let pixels: Vec<[f64; 2]> = seen.iter().map(|(_, pixel, _)| *pixel).collect();
        let keep = kept(&pixels);
        let pixels: Vec<[f64; 2]> = keep.iter().map(|i| pixels[*i]).collect();
        let length_px: f64 =
            pixels.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum();
        if pixels.len() < 2 || length_px < settings.min_px {
            edges.short += 1;
            continue;
        }
        let depths = seen.iter().map(|(_, _, depth)| *depth);
        let depth_mm = depths.fold([f64::INFINITY, 0.0], |[lo, hi], d| [lo.min(d), hi.max(d)]);
        let points = keep.iter().map(|i| seen[*i].0).collect();
        edges.lines.push(Line { kind, mesh, pixels, points, depth_mm, length_px });
    }
    // Longest first; lines of one length in the order of kind, mesh and place.
    edges.lines.sort_by(|a, b| {
        b.length_px
            .total_cmp(&a.length_px)
            .then(a.kind.cmp(&b.kind))
            .then(a.mesh.cmp(&b.mesh))
            .then_with(|| a.pixels[0][0].total_cmp(&b.pixels[0][0]))
            .then_with(|| a.pixels[0][1].total_cmp(&b.pixels[0][1]))
    });
    edges.dropped = edges.lines.len().saturating_sub(settings.max_lines);
    edges.lines.truncate(settings.max_lines);
    edges
}

#[cfg(test)]
mod tests;
