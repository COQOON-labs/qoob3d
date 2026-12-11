//! The MCP tool `fit_sample` (AG-MC-33, ADR-0002): writes the part file of
//! a fit sample into the project, a plate with through holes of growing
//! clearance and loose pins to try in them, and assumed clearances in
//! `values/fit.toml`. Printed and tried once per printer and filament, the
//! clearances become measured values that the joints of the project read.

use std::path::Path;

use serde_json::{Value, json};

/// The part file, the values file and the part the sample declares.
pub(super) const PART_FILE: &str = "parts/fit_sample.rhai";
pub(super) const VALUES_FILE: &str = "values/fit.toml";
pub(super) const PART: &str = "Fit sample";
/// The font of the labels, written beside its licence when it is missing.
const FONT: (&str, &[u8]) = (
    "lib/examples/DejaVuSans-Bold.ttf",
    include_bytes!("../../../../docs/script-api/lib/examples/DejaVuSans-Bold.ttf"),
);
const FONT_LICENCE: (&str, &[u8]) = (
    "lib/examples/DejaVuSans-Bold.LICENSE.txt",
    include_bytes!("../../../../docs/script-api/lib/examples/DejaVuSans-Bold.LICENSE.txt"),
);

/// The clearances per side a sample has without `clearances`, mm.
const CLEARANCES: [f64; 7] = [0.0, 0.05, 0.1, 0.15, 0.2, 0.25, 0.3];
/// Most holes on one plate.
const MOST_HOLES: usize = 12;

/// The values before the sample is printed: typical of FDM.
const VALUES: &str = "\
# Clearance per side of a pin in a hole, mm, as hole(d, l, clearance) takes it.
# Assumed until the fit sample (parts/fit_sample.rhai) is printed and tried:
# then write what fits, the printer and filament as source, status \"measured\".

# The smallest clearance at which a pin goes in when pressed and holds.
[fit.press]
value = 0.1
source = \"typical of FDM, before the fit sample is printed\"
status = \"assumption\"

# The smallest clearance at which a pin slides in and turns freely.
[fit.slip]
value = 0.2
source = \"typical of FDM, before the fit sample is printed\"
status = \"assumption\"
";

/// What to do next, the answer's `next`.
const NEXT: &str = "Build it and export it (export {parts: [\"Fit sample\"], format: \"3mf\"}); \
    the human prints it flat as it lies, tries a pin in every hole from the top and says which \
    holes fit (the number at a hole is its clearance in hundredths of a mm). Then write \
    values/fit.toml: fit.press, the smallest clearance at which a pin goes in pressed and \
    holds, and fit.slip, the smallest at which it slides and turns, with status \"measured\" \
    and printer and filament as source. Joints read them: hole(d, l, value(\"fit.slip\")).";

/// The arguments of a call, checked.
#[derive(Debug, PartialEq)]
pub(super) struct Sample {
    pub(super) pin_d: f64,
    pub(super) depth: f64,
    pub(super) clearances: Vec<f64>,
    pub(super) labels: bool,
}

/// A number of `args` within `range`, or `default` without it.
fn number(
    args: &Value,
    key: &str,
    range: std::ops::RangeInclusive<f64>,
    default: f64,
) -> Result<f64, String> {
    match &args[key] {
        Value::Null => Ok(default),
        given => given.as_f64().filter(|v| range.contains(v)).ok_or_else(|| {
            format!("{key} must be a number from {} to {} mm", range.start(), range.end())
        }),
    }
}

impl Sample {
    pub(super) fn parse(args: &Value) -> Result<Self, String> {
        let pin_d = number(args, "pin_d", 0.5..=20.0, 3.0)?;
        let depth = number(args, "depth", 1.0..=20.0, 4.0)?;
        let wrong = || {
            format!(
                "clearances must be 1 to {MOST_HOLES} numbers from 0 to 1 mm (per side), e.g. \
                 [0, 0.05, 0.1]"
            )
        };
        let clearances = match &args["clearances"] {
            Value::Null => CLEARANCES.to_vec(),
            Value::Array(given) if (1..=MOST_HOLES).contains(&given.len()) => given
                .iter()
                .map(|c| c.as_f64().filter(|c| (0.0..=1.0).contains(c)))
                .collect::<Option<_>>()
                .ok_or_else(wrong)?,
            _ => return Err(wrong()),
        };
        let labels = match &args["labels"] {
            Value::Null => true,
            Value::Bool(labels) => *labels,
            _ => return Err("labels must be true or false".to_owned()),
        };
        Ok(Self { pin_d, depth, clearances, labels })
    }

    /// The part file: the numbers of this sample in a script the human
    /// may change.
    pub(super) fn script(&self) -> String {
        let clearances: Vec<String> = self.clearances.iter().map(|c| format!("{c:?}")).collect();
        let clearances = clearances.join(", ");
        format!(
            "\
// Fit sample: how much clearance a pin needs in a hole on this printer with
// this filament (written by the MCP tool fit_sample; change it freely).
// Print it flat as it lies and try a pin in every hole from the top. The
// number at a hole is its clearance per side in hundredths of a mm. Then
// write values/fit.toml: fit.press, the smallest clearance at which a pin
// goes in when pressed and holds; fit.slip, the smallest at which it slides
// in and turns; status \"measured\", printer and filament as source.
// Joints then read them: hole(d, l, value(\"fit.slip\")).

part(\"{PART}\", #{{}}, |deps| {{
    let d = {pin_d:?};              // pin diameter, mm
    let depth = {depth:?};          // plate thickness: the length a pin engages, mm
    let clearances = [{clearances}];   // per side, mm
    let labels = {labels};          // engrave the clearances in hundredths of a mm
    let font = \"{font}\";

    let widest = d;
    for c in clearances {{
        if d + 2.0 * c > widest {{ widest = d + 2.0 * c; }}
    }}
    let pitch = widest + 5.0;
    let w = clearances.len().to_float() * pitch;
    let h = widest + 11.0;
    let foot = d + 3.0;
    let tools = [];
    let pins = [];
    for i in 0..clearances.len() {{
        let c = clearances[i];
        let x = (i.to_float() + 0.5) * pitch;
        // Through the plate, half a millimetre beyond both faces.
        tools.push(hole(d, depth + 1.0, c).move(x, h - 2.5 - widest / 2.0, depth + 0.5));
        if labels {{
            let label = text(`${{(c * 100.0).round().to_int()}}`, #{{ font: font, height: 3.0, align: \"center\" }});
            tools.push(extrude(label, 1.0).move(x, 2.5, depth - 0.6));
        }}
        // A loose pin standing on a foot, longer than the plate is thick.
        pins.push(box(foot, foot, 1.5).move(x, -3.0 - foot / 2.0, 0.0));
        pins.push(pin(d, depth + 2.0).move(x, -3.0 - foot / 2.0, depth + 3.0));
    }}
    let plate = cut(box(w, h, depth).move(w / 2.0, h / 2.0, 0.0), tools);
    union([plate] + pins)
}});
",
            pin_d = self.pin_d,
            depth = self.depth,
            labels = self.labels,
            font = FONT.0,
        )
    }
}

/// Files to write: project-relative path and text.
pub(super) type Texts = Vec<(String, String)>;

/// The files of a sample: the part file, the values unless the project
/// has them, and the font of the labels unless it has it. `Err` names an
/// argument or a part file that is there; the warnings name what was kept.
pub(super) fn files(root: &Path, sample: &Sample) -> Result<(Texts, Vec<String>), String> {
    if root.join(PART_FILE).exists() {
        return Err(format!(
            "{PART_FILE} is there: change it with file_write (its numbers are at the top), or \
             ask the human to remove it for a new sample"
        ));
    }
    let mut files = vec![(PART_FILE.to_owned(), sample.script())];
    let mut warnings = Vec::new();
    if root.join(VALUES_FILE).exists() {
        warnings.push(format!(
            "{VALUES_FILE} is there and kept: fit.press and fit.slip must be in it for joints \
             that read them"
        ));
    } else {
        files.push((VALUES_FILE.to_owned(), VALUES.to_owned()));
    }
    Ok((files, warnings))
}

/// The font of the labels and its licence, written where they are missing.
/// `Err` if one cannot be written.
pub(super) fn font(root: &Path) -> Result<Vec<Value>, String> {
    let mut written = Vec::new();
    for (relative, bytes) in [FONT, FONT_LICENCE] {
        let path = super::files::confined(root, relative)?;
        if path.exists() {
            continue;
        }
        let io = |e: std::io::Error| format!("{relative}: {e}");
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(io)?;
        }
        qoob3d_core::fs::write_atomic(&path, bytes).map_err(io)?;
        written.push(json!({"path": relative, "bytes": bytes.len()}));
    }
    Ok(written)
}

/// The answer's `next`.
pub(super) fn next() -> &'static str {
    NEXT
}

#[cfg(test)]
mod tests;
