//! Candidate print poses of the parts of a project (AG-PR-03): the
//! candidates of `qoob3d_core::project::poses` for every shown mesh, with
//! the faces its part declares visible and the bed of a printer, as the
//! JSON the MCP tool `pose_candidates` answers. The contact sheet of the
//! candidates is drawn by `render-project --poses` in the app; [`flag`]
//! and [`from_flag`] carry them there.

use std::collections::HashMap;

use qoob3d_core::mesh::printing::Printing;
use qoob3d_core::printer::{DEFAULT_PRINTER_ID, PrinterProfile};
use qoob3d_core::project::PrintPose;
use qoob3d_core::project::poses::{Bed, Candidate, candidates};
use serde_json::{Value, json};

use super::{Declared, Turns};
use crate::scene::Shown;

/// Candidates listed per part: by default, and at most (the cells of a
/// contact sheet).
pub const LISTED: usize = 6;
pub const MOST_LISTED: usize = 12;
/// Most warnings of one answer.
const MOST_WARNINGS: usize = 20;
/// A pose is tall from this ratio of height to the shorter side of its
/// contact with the bed.
const SLENDER: f64 = 5.0;

/// What to rank by.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub printing: Printing,
    /// The id of the printer and its bed.
    pub printer: &'static str,
    pub bed: Bed,
    /// Candidates listed per part.
    pub listed: usize,
}

/// The bed of the printer `id` of the printer database (default: its
/// default printer).
///
/// # Errors
/// No printer has that id.
pub fn printer(id: Option<&str>) -> Result<(&'static str, Bed), String> {
    let id = id.unwrap_or(DEFAULT_PRINTER_ID);
    let profile = PrinterProfile::by_id(id).ok_or_else(|| {
        format!("no printer {id:?} in the printer database; the default is {DEFAULT_PRINTER_ID}")
    })?;
    // The exclusion zones of the printers are boxes at the bed's origin.
    let corner =
        profile.exclude_area.iter().fold([0.0f32; 2], |c, p| [c[0].max(p[0]), c[1].max(p[1])]);
    Ok((profile.id, Bed { size: profile.size(), corner, height: profile.max_height_mm }))
}

/// One part with its candidates, the best first.
#[derive(Debug, Clone)]
pub struct Ranked {
    pub name: String,
    /// The part it prints inside, if any: then it has no pose of its own.
    pub print_with: Option<String>,
    pub candidates: Vec<Candidate>,
    /// `{part, candidates: [..], more, current}`.
    pub report: Value,
}

/// A number as a script writes it: six digits, no trailing zeros.
fn plain(value: f64) -> String {
    let rounded = (value * 1e6).round() / 1e6;
    format!("{}", rounded + 0.0)
}

/// The turns as the value of the part option `pose`, e.g.
/// `#{ rotate: ["x", 180] }`; `None` without turns: no option is needed.
#[must_use]
pub fn option(rotate: &[([f64; 3], f64)]) -> Option<String> {
    let turn = |&(axis, degrees): &([f64; 3], f64)| {
        let named = [("x", [1.0, 0.0, 0.0]), ("y", [0.0, 1.0, 0.0]), ("z", [0.0, 0.0, 1.0])];
        for (name, unit) in named {
            if axis == unit {
                return format!("[\"{name}\", {}]", plain(degrees));
            }
            if axis == unit.map(|c: f64| -c) {
                return format!("[\"{name}\", {}]", plain(-degrees));
            }
        }
        let axis: Vec<String> = axis.iter().map(|&c| plain(c)).collect();
        format!("[[{}], {}]", axis.join(", "), plain(degrees))
    };
    match rotate {
        [] => None,
        [one] => Some(format!("#{{ rotate: {} }}", turn(one))),
        many => {
            let turns: Vec<String> = many.iter().map(turn).collect();
            Some(format!("#{{ rotate: [{}] }}", turns.join(", ")))
        }
    }
}

fn rounded(v: f64) -> f64 {
    (v * 1e4).round() / 1e4 + 0.0
}

/// A candidate as JSON: its rank and judgement, then the numbers of the
/// print report.
fn listed(candidate: &Candidate, rank: usize, model: &qoob3d_core::mesh::TriMesh) -> Value {
    let mut entry = json!({
        "rank": rank,
        "ok": candidate.rejected.is_empty(),
        "rejected": candidate.rejected.iter().map(|rule| rule.name()).collect::<Vec<_>>(),
        "cost_mm2": rounded(candidate.cost_mm2),
        "current": candidate.current,
        "rotate": candidate.rotate,
        "pose": option(&candidate.rotate),
        "down": candidate.down.map(rounded),
        "size_mm": candidate.size_mm.map(rounded),
    });
    if let (Some(entry), Value::Object(numbers)) =
        (entry.as_object_mut(), candidate.surfaces.summary(model))
    {
        entry.extend(numbers);
    }
    entry
}

/// Ranks the poses of every shown mesh. A name without a declaration (the
/// shape of a throwaway script) has no visible faces and no pose yet; a
/// part that prints inside another is named without candidates.
#[must_use]
pub fn rank(shown: &[Shown], declared: &HashMap<String, Declared>, asked: &Asked) -> Vec<Ranked> {
    shown
        .iter()
        .map(|Shown { name, mesh }| {
            let own = declared.get(name);
            let print_with = own.and_then(|d| d.print_with.clone());
            if let Some(host) = &print_with {
                let report = json!({"part": name, "print_with": host, "candidates": [], "more": 0});
                return Ranked { name: name.clone(), print_with, candidates: Vec::new(), report };
            }
            let model = &mesh.faces;
            let seen = own.and_then(|d| d.faces.mask(model));
            let current = own.and_then(|d| d.pose.clone()).unwrap_or_default();
            let current = PrintPose { count: 1, ..current };
            let found =
                candidates(model, seen.as_deref(), &current, asked.printing, Some(&asked.bed));
            let entries: Vec<Value> = found
                .iter()
                .enumerate()
                .take(asked.listed)
                .map(|(i, candidate)| listed(candidate, i + 1, model))
                .collect();
            let now = found.iter().position(|candidate| candidate.current);
            let report = json!({
                "part": name,
                "more": found.len().saturating_sub(entries.len()),
                "candidates": entries,
                "current": now.map(|i| json!({
                    "rank": i + 1,
                    "of": found.len(),
                    "ok": found[i].rejected.is_empty(),
                    "rejected": found[i].rejected.iter().map(|rule| rule.name()).collect::<Vec<_>>(),
                    "cost_mm2": rounded(found[i].cost_mm2),
                    "pose": option(&found[i].rotate),
                })),
            });
            Ranked { name: name.clone(), print_with, candidates: found, report }
        })
        .collect()
}

/// How the option of a candidate reads in a sentence.
fn spelt(candidate: &Candidate) -> String {
    option(&candidate.rotate)
        .map_or_else(|| "as modelled".to_owned(), |pose| format!("pose: {pose}"))
}

/// What a reader should not miss: a part whose pose is not the best one, a
/// part no pose suits, a best pose that stands tall on a small foot.
#[must_use]
pub fn warnings(ranked: &[Ranked]) -> Vec<String> {
    let mut all = Vec::new();
    for part in ranked {
        let name = &part.name;
        if let Some(host) = &part.print_with {
            all.push(format!("{name} prints inside {host}: it lies as that part does"));
            continue;
        }
        let Some(best) = part.candidates.first() else { continue };
        if !best.rejected.is_empty() {
            let rules: Vec<&str> = best.rejected.iter().map(|rule| rule.name()).collect();
            all.push(format!(
                "{name}: no pose keeps every rule (the best one breaks {}): split the part, \
                 give it a flat face to lie on, or declare fewer faces visible",
                rules.join(", ")
            ));
            continue;
        }
        let now = part.candidates.iter().position(|candidate| candidate.current);
        if let Some(now) = now.filter(|&now| now > 0) {
            let current = &part.candidates[now];
            let why = if current.rejected.is_empty() {
                format!("costs {:.1} mm²", current.cost_mm2)
            } else {
                let rules: Vec<&str> = current.rejected.iter().map(|rule| rule.name()).collect();
                format!("breaks {}", rules.join(", "))
            };
            // Equal poses in another order are no finding.
            if !current.rejected.is_empty() || current.cost_mm2 - best.cost_mm2 >= 1.0 {
                all.push(format!(
                    "{name}: the pose it has now ranks {} of {} ({why}); the best, {}, costs \
                     {:.1} mm²",
                    now + 1,
                    part.candidates.len(),
                    spelt(best),
                    best.cost_mm2
                ));
            }
        }
        let [a, b] = best.surfaces.contact_mm;
        if a.min(b) > 0.0 && best.size_mm[2] / a.min(b) > SLENDER {
            all.push(format!(
                "{name}: the best pose stands {:.1} mm high on a contact of {a:.1} x {b:.1} mm: \
                 it may wobble or come off the bed",
                best.size_mm[2]
            ));
        }
    }
    if all.len() > MOST_WARNINGS {
        let more = all.len() - MOST_WARNINGS;
        all.truncate(MOST_WARNINGS);
        all.push(format!("{more} more warnings are left out: name fewer parts"));
    }
    all
}

/// Poses as the value of `render-project --poses`: the turns of a pose as
/// `X,Y,Z,DEGREES` joined by `+` (`-` for none), the poses joined by `;`.
#[must_use]
pub fn flag(poses: &[Turns]) -> String {
    let pose = |turns: &Turns| {
        if turns.is_empty() {
            return "-".to_owned();
        }
        let turns: Vec<String> =
            turns.iter().map(|([x, y, z], degrees)| format!("{x},{y},{z},{degrees}")).collect();
        turns.join("+")
    };
    poses.iter().map(pose).collect::<Vec<_>>().join(";")
}

/// The poses of `render-project --poses`, in their order.
#[derive(Debug, Clone, PartialEq)]
pub struct Poses(pub Vec<Turns>);

/// Reads what [`flag`] writes.
///
/// # Errors
/// A turn that is not four numbers, an axis without length, or more poses
/// than a sheet has cells.
pub fn from_flag(text: &str) -> Result<Poses, String> {
    let form = "poses are turns X,Y,Z,DEGREES joined by + (- for none), the poses joined by ;";
    let turn = |text: &str| -> Result<([f64; 3], f64), String> {
        let numbers: Vec<f64> = text
            .split(',')
            .map(|n| n.trim().parse::<f64>().map_err(|e| format!("'{n}': {e} ({form})")))
            .collect::<Result<_, _>>()?;
        let [x, y, z, degrees] = numbers[..] else {
            return Err(format!("'{text}' is not a turn: {form}"));
        };
        let length = (x * x + y * y + z * z).sqrt();
        if !(length > 0.0 && length.is_finite() && degrees.is_finite()) {
            return Err(format!("'{text}' has no axis or no angle: {form}"));
        }
        Ok(([x / length, y / length, z / length], degrees))
    };
    let poses: Vec<Turns> = text
        .split(';')
        .map(|pose| match pose.trim() {
            "-" => Ok(Vec::new()),
            turns => turns.split('+').map(turn).collect(),
        })
        .collect::<Result<_, String>>()?;
    if poses.len() > MOST_LISTED {
        return Err(format!("{} poses: a sheet shows at most {MOST_LISTED}", poses.len()));
    }
    Ok(Poses(poses))
}

#[cfg(test)]
mod tests;
