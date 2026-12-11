//! How the parts of a project print (AG-PR-02): every part's mesh is
//! turned into the print pose it declares and measured by
//! `qoob3d_core::mesh::printing`, with the faces it declares visible
//! reported on their own (AG-PJ-09). The MCP tool `print_report` answers
//! with it and `render-project` colours the model by it; both read the
//! declarations from `/status` and the meshes from [`crate::scene`].

use std::collections::HashMap;
use std::ops::RangeInclusive;

use anyhow::Context as _;
use qoob3d_core::mesh::printing::{PrintSurfaces, Printing};
use qoob3d_core::project::{Faces, PrintPose};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::Client;
use crate::scene::Shown;

pub mod poses;

/// Most warnings of one report.
const MOST_WARNINGS: usize = 20;

/// What the settings may be: layer height in mm, the overhang limit in
/// degrees from the horizontal, the step width in mm.
pub const LAYER_MM: RangeInclusive<f64> = 0.01..=5.0;
pub const OVERHANG_DEG: RangeInclusive<f64> = 0.0..=90.0;
pub const STEP_MM: RangeInclusive<f64> = 0.01..=100.0;

/// The settings as the value of `render-project --print-surfaces`:
/// `LAYER,OVERHANG,STEP`.
#[must_use]
pub fn flag(printing: Printing) -> String {
    format!("{},{},{}", printing.layer_mm, printing.overhang_deg, printing.step_mm)
}

/// Reads what [`flag`] writes.
///
/// # Errors
/// Not three numbers, or one outside its range.
pub fn from_flag(text: &str) -> Result<Printing, String> {
    let form = "LAYER,OVERHANG,STEP: layer height in mm, overhang limit in degrees, step in mm";
    let numbers: Vec<f64> = text
        .split(',')
        .map(|n| n.trim().parse::<f64>().map_err(|e| format!("'{n}': {e} ({form})")))
        .collect::<Result<_, _>>()?;
    let [layer_mm, overhang_deg, step_mm] = numbers[..] else {
        return Err(format!("'{text}' is not {form}"));
    };
    let within = |value: f64, range: &RangeInclusive<f64>, what: &str| {
        if range.contains(&value) {
            Ok(value)
        } else {
            Err(format!("{what} must be between {} and {}", range.start(), range.end()))
        }
    };
    Ok(Printing {
        layer_mm: within(layer_mm, &LAYER_MM, "the layer height")?,
        overhang_deg: within(overhang_deg, &OVERHANG_DEG, "the overhang limit")?,
        step_mm: within(step_mm, &STEP_MM, "the step width")?,
    })
}

/// What a part declares for printing (`/status`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Declared {
    #[serde(default)]
    pub pose: Option<PrintPose>,
    #[serde(default)]
    pub print_with: Option<String>,
    #[serde(flatten)]
    pub faces: Faces,
    /// `#RRGGBB` or `#RRGGBBAA` (AG-PJ-07).
    #[serde(default)]
    pub color: Option<String>,
    /// The kits it belongs to (AG-KT-01).
    #[serde(default)]
    pub kits: Vec<String>,
}

/// The declarations of all parts by name.
///
/// # Errors
/// The service does not answer, or its status has another form.
pub fn declared(client: &Client) -> anyhow::Result<HashMap<String, Declared>> {
    Ok(declared_in_order(client)?.into_iter().collect())
}

/// The declarations of all parts in build order (`/status`).
///
/// # Errors
/// The service does not answer, or its status has another form.
pub fn declared_in_order(client: &Client) -> anyhow::Result<Vec<(String, Declared)>> {
    #[derive(Deserialize)]
    struct Part {
        name: String,
        #[serde(flatten)]
        declared: Declared,
    }
    let answer = client.call("GET", "/status", None, crate::client::REQUEST_TIMEOUT)?;
    let parts = answer["result"]["parts"].clone();
    let parts: Vec<Part> = serde_json::from_value(parts).context("the parts of the status")?;
    Ok(parts.into_iter().map(|part| (part.name, part.declared)).collect())
}

/// Turns as a pose holds them: `(unit axis, degrees)`, applied in order.
pub type Turns = Vec<([f64; 3], f64)>;

/// How to measure: the print settings, and turns that replace the pose
/// every part declares (a question of the kind "what if it lay like this").
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Asked {
    pub printing: Printing,
    pub rotate: Option<Turns>,
}

/// One part, measured.
#[derive(Debug, Clone)]
pub struct Printed {
    pub name: String,
    pub surfaces: PrintSurfaces,
    /// Which triangles are seen, if the part says so.
    pub seen: Option<Vec<bool>>,
    /// `{part, posed, rotate, print_with?, …}` with the summary of the
    /// surfaces.
    pub report: Value,
}

/// Measures every shown mesh in its print pose. A name without a
/// declaration (the shape of a throwaway script) is measured as it stands.
#[must_use]
pub fn measure(
    shown: &[Shown],
    declared: &HashMap<String, Declared>,
    asked: &Asked,
) -> Vec<Printed> {
    shown
        .iter()
        .map(|Shown { name, mesh }| {
            let own = declared.get(name);
            // A part that prints inside another lies as its host does.
            let host = own.and_then(|d| d.print_with.as_ref()).and_then(|h| declared.get(h));
            let pose = host.or(own).and_then(|d| d.pose.as_ref());
            let (posed, rotate) = match (&asked.rotate, pose) {
                (Some(rotate), _) => ("asked", rotate.clone()),
                (None, Some(pose)) => ("declared", pose.rotate.clone()),
                (None, None) => ("as_modelled", Vec::new()),
            };
            let model = &mesh.faces;
            let seen = own.and_then(|d| d.faces.mask(model));
            let lying = PrintPose { rotate: rotate.clone(), count: 1 }.apply(model);
            let surfaces = lying.print_surfaces(asked.printing, seen.as_deref());
            let mut report = surfaces.summary(model);
            report["part"] = json!(name);
            report["posed"] = json!(posed);
            report["rotate"] = json!(rotate);
            if let Some(host) = own.and_then(|d| d.print_with.as_ref()) {
                report["print_with"] = json!(host);
            }
            Printed { name: name.clone(), surfaces, seen, report }
        })
        .collect()
}

/// The settings of a report as JSON.
#[must_use]
pub fn settings(printing: Printing) -> Value {
    json!({
        "layer_mm": printing.layer_mm,
        "overhang_deg": printing.overhang_deg,
        "step_mm": printing.step_mm,
    })
}

/// What a reader of the report should not miss: visible faces with
/// terraces or under support, parts that begin in the air or stand on no
/// flat face.
#[must_use]
pub fn warnings(printed: &[Printed]) -> Vec<String> {
    let mut all = Vec::new();
    for part in printed {
        let (name, surfaces) = (&part.name, &part.surfaces);
        if let Some(seen) = &surfaces.visible {
            if seen.stepped > 0.0 {
                let widest = seen.widest_step.map_or(0.0, |step| step.width_mm);
                all.push(format!(
                    "{name}: {:.1} mm² of its visible faces are stepped (terraces up to \
                     {widest:.2} mm wide): turn the part, use thinner layers, or split it",
                    seen.stepped
                ));
            }
            if seen.overhang > 0.0 {
                all.push(format!(
                    "{name}: {:.1} mm² of its visible faces need support, which leaves marks",
                    seen.overhang
                ));
            }
        }
        if !surfaces.starts.is_empty() {
            all.push(format!(
                "{name}: printing begins in the air at {} place(s) (starts): they need support \
                 whatever their slope",
                surfaces.starts.len()
            ));
        }
        if surfaces.surface.bed <= 0.0 && part.report.get("print_with").is_none() {
            all.push(format!("{name}: no flat face lies on the bed in this pose"));
        } else if part.report.get("print_with").is_some() {
            all.push(format!(
                "{name} prints inside another part: its faces against that part are counted \
                 as free surface"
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

#[cfg(test)]
mod tests;
