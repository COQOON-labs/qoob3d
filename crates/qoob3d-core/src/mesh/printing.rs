//! How the surface of a part comes out of an FDM printer (AG-PR-01,
//! ADR-0002): every triangle of a mesh that stands in its print pose (+Z
//! up, its lowest point on the bed) gets one [`Finish`] from its normal
//! alone.
//!
//! - On the bed the surface takes the texture of the plate.
//! - A level top is closed by the top pattern.
//! - A rising slope is built from layers that each stand back from the one
//!   below by `layer / tan(slope)`: on a shallow slope these steps are wide
//!   terraces, on a steep wall they are the even lines of the layers. A
//!   slope whose steps are wider than [`Printing::step_mm`] is
//!   [`Finish::Stepped`].
//! - A face that looks down and is flatter than [`Printing::overhang_deg`]
//!   needs support, which leaves its marks there.
//!
//! A part can say which of its faces are seen ([`crate::project::Faces`]);
//! then the same areas are also given for those alone.
//!
//! [`PrintSurfaces::starts`] are the places where printing would begin in
//! the air: the lowest points of the body that are not on the bed, like the
//! tip of a cone that hangs down. They need support however small or steep.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::TriMesh;

/// A face within this angle of the horizontal is level, degrees.
const LEVEL_DEG: f64 = 0.5;
/// Vertices within this height of each other are on one level, mm; also
/// how far above the lowest point a face still lies on the bed.
const LEVEL_MM: f64 = 1e-3;
/// A face counts as flatter than the overhang limit only if it is so by
/// more than this, degrees: a chamfer of exactly 45° prints without support.
const ANGLE_TOLERANCE_DEG: f64 = 0.01;
/// Vertices closer than this are one point, mm (the grid of `welded`).
const WELD_MM: f64 = 1e-4;
/// Most places [`PrintSurfaces::summary`] names.
pub const MOST_STARTS: usize = 5;

/// The print settings the finish depends on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Printing {
    /// Layer height, mm.
    pub layer_mm: f64,
    /// A face that looks down needs support if it is flatter than this,
    /// measured from the horizontal, degrees.
    pub overhang_deg: f64,
    /// A rising slope is stepped if its layers stand back from each other
    /// by more than this, mm.
    pub step_mm: f64,
}

impl Default for Printing {
    /// 0.2 mm layers, the 45° rule, steps wider than a 0.4 mm line.
    fn default() -> Self {
        Self { layer_mm: 0.2, overhang_deg: 45.0, step_mm: 0.4 }
    }
}

/// How a triangle prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Finish {
    /// Lies on the bed.
    Bed,
    /// Level and looking up.
    Top,
    /// Steep enough for even layer lines, or standing upright.
    Wall,
    /// A shallow rising slope: terraces.
    Stepped,
    /// Looks down and needs support.
    Overhang,
}

impl Finish {
    pub const ALL: [Self; 5] = [Self::Bed, Self::Top, Self::Wall, Self::Stepped, Self::Overhang];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Bed => "bed",
            Self::Top => "top",
            Self::Wall => "wall",
            Self::Stepped => "stepped",
            Self::Overhang => "overhang",
        }
    }
}

/// The widest steps of a surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    /// How far one layer stands back from the one below, mm.
    pub width_mm: f64,
    /// The slope there, from the horizontal, degrees.
    pub slope_deg: f64,
    /// The triangle with these steps.
    pub triangle: u32,
}

/// Areas of a surface by finish, mm².
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Surface {
    pub bed: f64,
    pub top: f64,
    pub wall: f64,
    pub stepped: f64,
    pub overhang: f64,
    pub widest_step: Option<Step>,
}

impl Surface {
    #[must_use]
    pub fn of(&self, finish: Finish) -> f64 {
        match finish {
            Finish::Bed => self.bed,
            Finish::Top => self.top,
            Finish::Wall => self.wall,
            Finish::Stepped => self.stepped,
            Finish::Overhang => self.overhang,
        }
    }

    #[must_use]
    pub fn total(&self) -> f64 {
        Finish::ALL.iter().map(|&finish| self.of(finish)).sum()
    }

    fn add(&mut self, finish: Finish, area: f64, step: Option<Step>) {
        *match finish {
            Finish::Bed => &mut self.bed,
            Finish::Top => &mut self.top,
            Finish::Wall => &mut self.wall,
            Finish::Stepped => &mut self.stepped,
            Finish::Overhang => &mut self.overhang,
        } += area;
        if let Some(step) = step
            && self.widest_step.is_none_or(|widest| step.width_mm > widest.width_mm)
        {
            self.widest_step = Some(step);
        }
    }
}

/// What [`TriMesh::print_surfaces`] found.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PrintSurfaces {
    /// The finish of every triangle.
    pub finish: Vec<Finish>,
    /// The whole surface.
    pub surface: Surface,
    /// The faces that are seen, if the caller named any.
    pub visible: Option<Surface>,
    /// From the bed to the highest point, mm.
    pub height_mm: f64,
    /// Layers of the print.
    pub layers: u32,
    /// The box in X and Y around what lies on the bed, mm; zero without.
    pub contact_mm: [f64; 2],
    /// One vertex of every place where printing would begin in the air,
    /// the lowest first.
    pub starts: Vec<u32>,
}

type V = [f64; 3];

fn corners(mesh: &TriMesh, triangle: usize) -> Option<[V; 3]> {
    let at = |k: usize| {
        let vertex = *mesh.indices.get(triangle * 3 + k)? as usize;
        Some(mesh.positions.get(vertex)?.map(f64::from))
    };
    Some([at(0)?, at(1)?, at(2)?])
}

/// The area of a triangle and the Z part of its unit normal.
fn facing_up([a, b, c]: [V; 3]) -> (f64, f64) {
    let (u, v): (V, V) =
        (std::array::from_fn(|k| b[k] - a[k]), std::array::from_fn(|k| c[k] - a[k]));
    let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
    let length = n.iter().map(|c| c * c).sum::<f64>().sqrt();
    if length > 0.0 { (length / 2.0, n[2] / length) } else { (0.0, 0.0) }
}

impl TriMesh {
    /// How this mesh prints as it stands: +Z up, its lowest point on the
    /// bed. `visible` says for every triangle whether it is seen.
    #[must_use]
    pub fn print_surfaces(&self, printing: Printing, visible: Option<&[bool]>) -> PrintSurfaces {
        let heights = || self.positions.iter().map(|p| f64::from(p[2]));
        let bed = heights().fold(f64::INFINITY, f64::min);
        if !bed.is_finite() {
            return PrintSurfaces::default();
        }
        let height_mm = heights().fold(bed, f64::max) - bed;
        let mut found = PrintSurfaces {
            height_mm,
            layers: (height_mm / printing.layer_mm.max(1e-6) - 1e-9).ceil().max(0.0) as u32,
            visible: visible.map(|_| Surface::default()),
            ..PrintSurfaces::default()
        };
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for triangle in 0..self.triangle_count() {
            let Some(points) = corners(self, triangle) else {
                found.finish.push(Finish::Wall);
                continue;
            };
            let (area, up) = facing_up(points);
            let on_bed = points.iter().all(|p| p[2] <= bed + LEVEL_MM);
            let (finish, step) = finish(up, on_bed, printing);
            let step = step.map(|(width_mm, slope_deg)| Step {
                width_mm,
                slope_deg,
                triangle: triangle as u32,
            });
            found.finish.push(finish);
            found.surface.add(finish, area, step);
            if let Some(seen) = &mut found.visible
                && visible.and_then(|mask| mask.get(triangle)) == Some(&true)
            {
                seen.add(finish, area, step);
            }
            if finish == Finish::Bed {
                for p in points {
                    for k in 0..2 {
                        lo[k] = lo[k].min(p[k]);
                        hi[k] = hi[k].max(p[k]);
                    }
                }
            }
        }
        if lo[0] <= hi[0] {
            found.contact_mm = [hi[0] - lo[0], hi[1] - lo[1]];
        }
        found.starts = starts(self, bed);
        found
    }
}

/// The finish of a triangle whose unit normal has the Z part `up`, and the
/// width and slope of its steps if it is a rising slope.
fn finish(up: f64, on_bed: bool, printing: Printing) -> (Finish, Option<(f64, f64)>) {
    if up > 0.0 {
        let slope = up.min(1.0).acos();
        if slope.to_degrees() <= LEVEL_DEG {
            return (Finish::Top, None);
        }
        let width = printing.layer_mm / slope.tan();
        return if width > printing.step_mm * (1.0 + 1e-9) {
            (Finish::Stepped, Some((width, slope.to_degrees())))
        } else {
            (Finish::Wall, None)
        };
    }
    let from_level = (-up).min(1.0).acos().to_degrees();
    if from_level <= LEVEL_DEG && on_bed {
        (Finish::Bed, None)
    } else if from_level < printing.overhang_deg - ANGLE_TOLERANCE_DEG {
        (Finish::Overhang, None)
    } else {
        (Finish::Wall, None)
    }
}

/// The group `point` belongs to (union-find with path halving).
fn root(group: &mut [u32], mut point: u32) -> u32 {
    while group[point as usize] != point {
        group[point as usize] = group[group[point as usize] as usize];
        point = group[point as usize];
    }
    point
}

/// Where the body begins in the air: groups of vertices on one level that
/// have no lower neighbour, lie above the bed and have the body above them
/// (the floor of a pocket is such a group too, but with air above it).
fn starts(mesh: &TriMesh, bed: f64) -> Vec<u32> {
    // Vertices at one position are one point.
    let mut points: HashMap<[i64; 3], u32> = HashMap::new();
    let mut first: Vec<u32> = Vec::new();
    let point_of: Vec<u32> = mesh
        .positions
        .iter()
        .enumerate()
        .map(|(vertex, p)| {
            let cell = p.map(|c| (f64::from(c) / WELD_MM).round() as i64);
            *points.entry(cell).or_insert_with(|| {
                first.push(vertex as u32);
                (first.len() - 1) as u32
            })
        })
        .collect();
    let height = |point: u32| f64::from(mesh.positions[first[point as usize] as usize][2]);

    let mut group: Vec<u32> = (0..first.len() as u32).collect();
    let triangles: Vec<[u32; 3]> = (0..mesh.triangle_count())
        .filter_map(|triangle| {
            let at = |k: usize| {
                let vertex = *mesh.indices.get(triangle * 3 + k)? as usize;
                point_of.get(vertex).copied()
            };
            Some([at(0)?, at(1)?, at(2)?])
        })
        .collect();
    for points in &triangles {
        for k in 0..3 {
            let (a, b) = (points[k], points[(k + 1) % 3]);
            if (height(a) - height(b)).abs() <= LEVEL_MM {
                let (a, b) = (root(&mut group, a), root(&mut group, b));
                group[a.max(b) as usize] = a.min(b);
            }
        }
    }
    // Per group: has it a lower neighbour, and does the surface around it
    // look down (the sum of the areas seen from below).
    let mut fed = vec![false; first.len()];
    let mut down = vec![0.0_f64; first.len()];
    for (triangle, points) in triangles.iter().enumerate() {
        let (area, up) = corners(mesh, triangle).map_or((0.0, 0.0), facing_up);
        for k in 0..3 {
            let (a, b) = (points[k], points[(k + 1) % 3]);
            let (of_a, of_b) = (root(&mut group, a), root(&mut group, b));
            down[of_a as usize] -= area * up;
            if of_a != of_b {
                let higher = if height(a) < height(b) { of_b } else { of_a };
                fed[higher as usize] = true;
            }
        }
    }
    let mut found: Vec<u32> = (0..first.len() as u32)
        .filter(|&point| group[point as usize] == point)
        .filter(|&point| {
            !fed[point as usize] && down[point as usize] > 0.0 && height(point) > bed + LEVEL_MM
        })
        .collect();
    found.sort_by(|&a, &b| height(a).total_cmp(&height(b)).then(a.cmp(&b)));
    found.into_iter().map(|point| first[point as usize]).collect()
}

/// Meshes are f32: more digits than a tenth of a micrometre are noise.
fn rounded(v: f64) -> f64 {
    (v * 1e4).round() / 1e4
}

impl PrintSurfaces {
    /// The report as JSON, lengths in mm and areas in mm². Places are
    /// given where `model` has them: the same mesh before it was turned
    /// into its print pose.
    #[must_use]
    pub fn summary(&self, model: &TriMesh) -> Value {
        let middle = |triangle: u32| -> Option<[f64; 3]> {
            let [a, b, c] = corners(model, triangle as usize)?;
            Some(std::array::from_fn(|k| rounded((a[k] + b[k] + c[k]) / 3.0)))
        };
        let surface = |surface: &Surface| {
            let mut areas = json!({"total_mm2": rounded(surface.total())});
            for finish in Finish::ALL {
                areas[format!("{}_mm2", finish.name())] = json!(rounded(surface.of(finish)));
            }
            areas["widest_step"] = surface.widest_step.map_or(Value::Null, |step| {
                json!({
                    "width_mm": rounded(step.width_mm),
                    "slope_deg": rounded(step.slope_deg),
                    "at": middle(step.triangle),
                })
            });
            areas
        };
        let shorter = self.contact_mm[0].min(self.contact_mm[1]);
        let places: Vec<Value> = self
            .starts
            .iter()
            .take(MOST_STARTS)
            .filter_map(|&vertex| model.positions.get(vertex as usize))
            .map(|p| json!(p.map(|c| rounded(f64::from(c)))))
            .collect();
        json!({
            "height_mm": rounded(self.height_mm),
            "layers": self.layers,
            "contact": {
                "area_mm2": rounded(self.surface.bed),
                "size_mm": self.contact_mm.map(rounded),
            },
            "slender": (shorter > 0.0).then(|| rounded(self.height_mm / shorter)),
            "surface": surface(&self.surface),
            "visible": self.visible.as_ref().map(surface),
            "starts": {"count": self.starts.len(), "at": places},
        })
    }
}

#[cfg(test)]
mod tests;
