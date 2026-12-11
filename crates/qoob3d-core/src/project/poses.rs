//! Candidate print poses of a part (AG-PR-03, ADR-0002): which of its
//! sides could lie on the bed, and how it prints in each.
//!
//! The candidates are the directions of its largest flat areas (a part
//! lies well on a flat face), the six directions of the axes, and the
//! pose it has now. Each is measured like the print report
//! ([`crate::mesh::printing`]) and then judged:
//!
//! - rules a pose must keep ([`Rejected`]): a flat face on the bed, room on
//!   the bed and below the printer's height, no support on a visible face;
//! - a cost in mm² for the rest ([`Candidate::cost_mm2`]): surface that is
//!   seen and comes out marked, support that is hidden, places that begin
//!   in the air.
//!
//! A turn about Z changes nothing of this (the export turns a long part
//! onto the bed, AG-SV-11), so a candidate is one direction that points
//! down, reached by one turn.

use std::collections::HashMap;

use super::pose::{ARRANGE_GAP_MM, PrintPose, turn_to_fit};
use crate::mesh::TriMesh;
use crate::mesh::printing::{PrintSurfaces, Printing};

/// Flat areas of a part that become candidates, the largest first.
pub const MOST_FLATS: usize = 12;
/// The cells of normals that are looked at, the largest first.
const MOST_CELLS: usize = 256;
/// Cells of normals per unit: about 1.4° wide.
const CELLS: f64 = 40.0;
/// Normals within this angle are one direction, degrees.
const SAME_DEG: f64 = 2.0;
/// A flat area is a candidate from this share of the whole surface on.
const LEAST_SHARE: f64 = 0.005;
/// Less area than this is none, mm²: slivers of the mesh.
const NO_AREA_MM2: f64 = 0.01;
/// What a place that begins in the air costs, mm²: a support of its own.
pub const START_MM2: f64 = 10.0;
/// What a mm² of terraces costs on a face that is seen.
pub const STEPPED_COST: f64 = 0.5;
/// What a mm² of support costs on a face that is not seen.
pub const HIDDEN_SUPPORT_COST: f64 = 0.3;

/// The bed a pose must fit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bed {
    /// Width and depth, mm.
    pub size: [f32; 2],
    /// The zone at the front left corner that stays empty, mm.
    pub corner: [f32; 2],
    /// The largest print height, mm.
    pub height: f32,
}

/// Why a pose is out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// No flat face lies on the bed.
    NoFlatContact,
    /// The footprint has no room on the bed at any turn about Z.
    DoesNotFitTheBed,
    /// Higher than the printer prints.
    TooHigh,
    /// A face the part declares visible needs support.
    SupportOnVisibleFaces,
}

impl Rejected {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::NoFlatContact => "no_flat_contact",
            Self::DoesNotFitTheBed => "does_not_fit_the_bed",
            Self::TooHigh => "too_high",
            Self::SupportOnVisibleFaces => "support_on_visible_faces",
        }
    }
}

/// One pose of a part, measured and judged.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// The turns of the pose, as the part option `pose` takes them: none,
    /// one, or those of the pose the part has now.
    pub rotate: Vec<([f64; 3], f64)>,
    /// The direction of the model that points to the bed.
    pub down: [f64; 3],
    /// Whether this is the pose the part has now.
    pub current: bool,
    pub surfaces: PrintSurfaces,
    /// The box of the part in this pose, mm.
    pub size_mm: [f64; 3],
    /// What the pose costs, mm²: see the module.
    pub cost_mm2: f64,
    /// The rules it breaks; empty for a pose that can be printed so.
    pub rejected: Vec<Rejected>,
}

type V = [f64; 3];

fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `v` with unit length and without noise in its last digits; `None` for
/// no direction.
fn unit(v: V) -> Option<V> {
    let length = dot(v, v).sqrt();
    if !(length > 0.0 && length.is_finite()) {
        return None;
    }
    // A face that lies in an axis plane has a normal with zeros.
    let snapped = v.map(|c| if (c / length).abs() < 1e-6 { 0.0 } else { c / length });
    let length = dot(snapped, snapped).sqrt();
    Some(snapped.map(|c| c / length + 0.0))
}

fn same(a: V, b: V) -> bool {
    dot(a, b) >= SAME_DEG.to_radians().cos()
}

/// The area and the unit normal of triangle `triangle`.
fn facing(mesh: &TriMesh, triangle: usize) -> Option<(f64, V)> {
    let at = |k: usize| {
        let vertex = *mesh.indices.get(triangle * 3 + k)? as usize;
        Some(mesh.positions.get(vertex)?.map(f64::from))
    };
    let (a, b, c) = (at(0)?, at(1)?, at(2)?);
    let (u, v): (V, V) =
        (std::array::from_fn(|k| b[k] - a[k]), std::array::from_fn(|k| c[k] - a[k]));
    let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
    let length = dot(n, n).sqrt();
    (length > 0.0).then(|| (length / 2.0, n.map(|c| c / length)))
}

/// The directions in which `mesh` has its largest flat areas, the largest
/// first: the outward normals, each with its area.
fn flats(mesh: &TriMesh) -> Vec<(V, f64)> {
    // The area of every small cell of directions, with the sum of its
    // normals weighted by area.
    let mut cells: HashMap<[i32; 3], (V, f64)> = HashMap::new();
    let mut whole = 0.0;
    for triangle in 0..mesh.triangle_count() {
        let Some((area, normal)) = facing(mesh, triangle) else { continue };
        let cell = cells.entry(normal.map(|c| (c * CELLS).round() as i32)).or_default();
        for (sum, n) in cell.0.iter_mut().zip(normal) {
            *sum += n * area;
        }
        cell.1 += area;
        whole += area;
    }
    let mut cells: Vec<([i32; 3], (V, f64))> = cells.into_iter().collect();
    // The order of a hash map is none: by area, then by the cell.
    cells.sort_by(|a, b| b.1.1.total_cmp(&a.1.1).then(a.0.cmp(&b.0)));
    cells.truncate(MOST_CELLS);
    // A face whose normals fall on the border of two cells is one area.
    let mut merged: Vec<(V, f64)> = Vec::new();
    for (_, (sum, area)) in cells {
        let Some(direction) = unit(sum) else { continue };
        match merged.iter_mut().find(|(other, _)| unit(*other).is_some_and(|o| same(o, direction)))
        {
            Some((other, total)) => {
                for k in 0..3 {
                    other[k] += sum[k];
                }
                *total += area;
            }
            None => merged.push((sum, area)),
        }
    }
    merged.sort_by(|a, b| b.1.total_cmp(&a.1));
    merged
        .into_iter()
        .filter(|(_, area)| *area >= LEAST_SHARE * whole)
        .filter_map(|(sum, area)| Some((unit(sum)?, area)))
        .take(MOST_FLATS)
        .collect()
}

/// The one turn that brings the direction `down` of the model to the bed:
/// `(unit axis, degrees)`, the axis written with its largest part
/// positive; `None` if it points there already.
#[must_use]
pub fn turn_down(down: [f64; 3]) -> Option<([f64; 3], f64)> {
    let down = unit(down)?;
    // The cosine of the angle to -Z.
    let cos = -down[2];
    if cos >= 1.0 - 1e-12 {
        return None;
    }
    if cos <= -1.0 + 1e-12 {
        return Some(([1.0, 0.0, 0.0], 180.0));
    }
    // down x -Z.
    let axis = unit([-down[1], down[0], 0.0])?;
    let degrees = cos.acos().to_degrees();
    let largest = if axis[0].abs() >= axis[1].abs() { axis[0] } else { axis[1] };
    // Six digits are a tenth of a micrometre on a metre.
    let degrees = (degrees * 1e6).round() / 1e6;
    Some(if largest < 0.0 { (axis.map(|c| -c + 0.0), -degrees) } else { (axis, degrees) })
}

/// Whether `posed` has room on `bed`, as it lies or turned about Z, as an
/// export lays it (AG-SV-11).
fn fits(posed: &TriMesh, size: V, bed: &Bed) -> bool {
    let room = bed.size.map(|side| f64::from(side - 2.0 * ARRANGE_GAP_MM));
    (size[0] <= room[0] && size[1] <= room[1])
        || turn_to_fit(&[posed], bed.size, ARRANGE_GAP_MM, bed.corner).is_some()
}

/// The candidate that points `down` to the bed with the turns `rotate`.
fn judged(
    mesh: &TriMesh,
    seen: Option<&[bool]>,
    printing: Printing,
    bed: Option<&Bed>,
    (rotate, down): (Vec<([f64; 3], f64)>, V),
) -> Candidate {
    let posed = PrintPose { rotate: rotate.clone(), count: 1 }.apply(mesh);
    let surfaces = posed.print_surfaces(printing, seen);
    let size_mm = posed
        .bounds()
        .map_or([0.0; 3], |b| std::array::from_fn(|k| f64::from(b.max[k]) - f64::from(b.min[k])));
    let mut rejected = Vec::new();
    if surfaces.surface.bed < NO_AREA_MM2 {
        rejected.push(Rejected::NoFlatContact);
    }
    if let Some(bed) = bed {
        if !fits(&posed, size_mm, bed) {
            rejected.push(Rejected::DoesNotFitTheBed);
        }
        if size_mm[2] > f64::from(bed.height) {
            rejected.push(Rejected::TooHigh);
        }
    }
    if surfaces.visible.is_some_and(|visible| visible.overhang >= NO_AREA_MM2) {
        rejected.push(Rejected::SupportOnVisibleFaces);
    }
    // A part that says nothing is seen from everywhere.
    let seen = surfaces.visible.unwrap_or(surfaces.surface);
    let cost_mm2 = seen.overhang
        + STEPPED_COST * seen.stepped
        + HIDDEN_SUPPORT_COST * (surfaces.surface.overhang - seen.overhang).max(0.0)
        + START_MM2 * surfaces.starts.len() as f64;
    Candidate { rotate, down, current: false, surfaces, size_mm, cost_mm2, rejected }
}

/// The poses `mesh` could be printed in, the best first: those that keep
/// every rule by their cost, then by the larger contact with the bed and
/// the lower height; after them those that break a rule, the fewest
/// first. `seen` says for every triangle whether it is visible, `current`
/// is the pose the part has now (always among the candidates), `bed` the
/// bed they must fit (`None`: any size).
#[must_use]
pub fn candidates(
    mesh: &TriMesh,
    seen: Option<&[bool]>,
    current: &PrintPose,
    printing: Printing,
    bed: Option<&Bed>,
) -> Vec<Candidate> {
    if mesh.is_empty() {
        return Vec::new();
    }
    let now = unit(current.down()).unwrap_or([0.0, 0.0, -1.0]);
    let mut downs: Vec<V> = vec![now];
    let axes = [[0.0, 0.0, -1.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
    let axes = axes.into_iter().chain([[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]]);
    for down in flats(mesh).into_iter().map(|(normal, _)| normal).chain(axes) {
        if !downs.iter().any(|known| same(*known, down)) {
            downs.push(down);
        }
    }
    let mut found: Vec<Candidate> = downs
        .into_iter()
        .enumerate()
        .map(|(i, down)| {
            // The pose of now keeps its own turns.
            let rotate =
                if i == 0 { current.rotate.clone() } else { turn_down(down).into_iter().collect() };
            let mut candidate = judged(mesh, seen, printing, bed, (rotate, down));
            candidate.current = i == 0;
            candidate
        })
        .collect();
    // To a hundredth of a mm²: the noise of f32 meshes must not rank.
    let cents = |v: f64| (v * 100.0).round() as i64;
    found.sort_by(|a, b| {
        a.rejected
            .len()
            .cmp(&b.rejected.len())
            .then(cents(a.cost_mm2).cmp(&cents(b.cost_mm2)))
            .then(cents(b.surfaces.surface.bed).cmp(&cents(a.surfaces.surface.bed)))
            .then(cents(a.size_mm[2]).cmp(&cents(b.size_mm[2])))
            .then(b.current.cmp(&a.current))
    });
    found
}

#[cfg(test)]
mod tests;
