//! The faces of a part that are seen (AG-PJ-09): the part options `visible`
//! and `hidden`, rules that pick triangles by the direction they look into
//! and by a box around them. The print report gives the finish of these
//! faces on their own (`mesh::printing`), so a part can ask that what is
//! seen has no terraces and no marks of support.
//!
//! Rules are in the coordinates the part is modelled in, not in its print
//! pose: what is seen does not change with the way the part is printed.

use serde::{Deserialize, Serialize};

use crate::mesh::TriMesh;

/// Slack of the angle and the box of a rule, degrees and mm.
const SLACK: f64 = 1e-6;

/// Triangles that look into `facing` (within `within_deg` of it) and whose
/// middle lies in `bounds`. A rule without either picks every triangle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaceRule {
    /// Unit direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facing: Option<[f64; 3]>,
    /// Widest angle between a face's normal and `facing`, degrees.
    #[serde(default = "FaceRule::within", skip_serializing_if = "FaceRule::is_usual")]
    pub within_deg: f64,
    /// Lowest and highest corner of the box.
    #[serde(default, rename = "box", skip_serializing_if = "Option::is_none")]
    pub bounds: Option<[[f64; 3]; 2]>,
}

impl FaceRule {
    /// The angle of a rule that names none.
    pub const WITHIN_DEG: f64 = 45.0;

    fn within() -> f64 {
        Self::WITHIN_DEG
    }

    /// Whether a rule's angle is the usual one and need not be written;
    /// serde hands the field over by reference.
    fn is_usual(within_deg: &impl PartialEq<f64>) -> bool {
        *within_deg == Self::WITHIN_DEG
    }

    /// Every triangle.
    #[must_use]
    pub fn all() -> Self {
        Self { facing: None, within_deg: Self::WITHIN_DEG, bounds: None }
    }

    fn picks(&self, normal: [f64; 3], middle: [f64; 3]) -> bool {
        let looks = self.facing.is_none_or(|facing| {
            let along: f64 = (0..3).map(|k| facing[k] * normal[k]).sum();
            along.clamp(-1.0, 1.0).acos().to_degrees() <= self.within_deg + SLACK
        });
        let inside = self.bounds.is_none_or(|[lo, hi]| {
            (0..3).all(|k| middle[k] >= lo[k] - SLACK && middle[k] <= hi[k] + SLACK)
        });
        looks && inside
    }

    /// This rule on the other side of the plane through the origin with
    /// the unit normal `n` along an axis.
    fn mirrored(&self, n: [f64; 3]) -> Self {
        let across = |v: [f64; 3]| -> [f64; 3] {
            let along: f64 = (0..3).map(|k| v[k] * n[k]).sum();
            // + 0.0: no negative zero in a declaration.
            std::array::from_fn(|k| v[k] - 2.0 * along * n[k] + 0.0)
        };
        let bounds = self.bounds.map(|[lo, hi]| {
            let (a, b) = (across(lo), across(hi));
            [std::array::from_fn(|k| a[k].min(b[k])), std::array::from_fn(|k| a[k].max(b[k]))]
        });
        Self { facing: self.facing.map(across), within_deg: self.within_deg, bounds }
    }
}

/// What a part says about its faces: seen is what a `visible` rule picks
/// and no `hidden` rule does. With `hidden` rules alone everything else is
/// seen.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Faces {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub visible: Vec<FaceRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<FaceRule>,
}

impl Faces {
    /// Whether the part says anything about its faces.
    #[must_use]
    pub fn is_declared(&self) -> bool {
        !(self.visible.is_empty() && self.hidden.is_empty())
    }

    /// For every triangle of `mesh` (in the coordinates the part is
    /// modelled in) whether it is seen; `None` if nothing is declared.
    #[must_use]
    pub fn mask(&self, mesh: &TriMesh) -> Option<Vec<bool>> {
        if !self.is_declared() {
            return None;
        }
        let seen = (0..mesh.triangle_count())
            .map(|triangle| {
                let corner = |k: usize| {
                    let vertex = *mesh.indices.get(triangle * 3 + k)? as usize;
                    Some(mesh.positions.get(vertex)?.map(f64::from))
                };
                let (Some(a), Some(b), Some(c)) = (corner(0), corner(1), corner(2)) else {
                    return false;
                };
                let (u, v): ([f64; 3], [f64; 3]) =
                    (std::array::from_fn(|k| b[k] - a[k]), std::array::from_fn(|k| c[k] - a[k]));
                let n = [
                    u[1] * v[2] - u[2] * v[1],
                    u[2] * v[0] - u[0] * v[2],
                    u[0] * v[1] - u[1] * v[0],
                ];
                let length = n.iter().map(|c| c * c).sum::<f64>().sqrt();
                if length <= 0.0 {
                    return false;
                }
                let normal = n.map(|c| c / length);
                let middle = std::array::from_fn(|k| (a[k] + b[k] + c[k]) / 3.0);
                let picked = |rules: &[FaceRule]| rules.iter().any(|r| r.picks(normal, middle));
                (self.visible.is_empty() || picked(&self.visible)) && !picked(&self.hidden)
            })
            .collect();
        Some(seen)
    }

    /// The same faces of the mirror image of the part (AG-PJ-08).
    #[must_use]
    pub fn mirrored(&self, normal: [f64; 3]) -> Self {
        let each = |rules: &[FaceRule]| rules.iter().map(|rule| rule.mirrored(normal)).collect();
        Self { visible: each(&self.visible), hidden: each(&self.hidden) }
    }
}

#[cfg(test)]
mod tests;
