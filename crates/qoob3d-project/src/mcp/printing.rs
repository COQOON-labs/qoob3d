//! The MCP tool `print_report` (AG-MC-27) and the option `print_surfaces`
//! of `render` (AG-MC-28): how the parts come out of an FDM printer in
//! the poses they declare. The report is computed in this process by
//! [`crate::printing`] from the meshes of the built parts (or of a
//! throwaway script). `pose_candidates` (AG-MC-31) ranks the poses a part
//! could print in, and draws them with `render-project --poses`.

use std::collections::HashMap;

use qoob3d_core::mesh::printing::Printing;
use serde_json::{Value, json};

use super::render::{self as picture, number, object, point, shown};
use crate::client::{Client, ProjectDir, START_TIMEOUT, service_command_from_env};
use crate::printing::poses::{self, LISTED, MOST_LISTED};
use crate::printing::{self, Asked, LAYER_MM, OVERHANG_DEG, STEP_MM, Turns};
use crate::scene;

/// The print settings among `args`: `layer_mm`, `overhang_deg`, `step_mm`.
pub(super) fn settings(args: &Value) -> Result<Printing, String> {
    let default = Printing::default();
    Ok(Printing {
        layer_mm: number(&args["layer_mm"], "layer_mm", LAYER_MM)?.unwrap_or(default.layer_mm),
        overhang_deg: number(&args["overhang_deg"], "overhang_deg", OVERHANG_DEG)?
            .unwrap_or(default.overhang_deg),
        step_mm: number(&args["step_mm"], "step_mm", STEP_MM)?.unwrap_or(default.step_mm),
    })
}

/// `print_surfaces` of `render`: `true` for the usual settings, or
/// `{layer_mm?, overhang_deg?, step_mm?}`.
pub(super) fn surfaces(value: &Value) -> Result<Option<Printing>, String> {
    let form = "print_surfaces must be true or {layer_mm?, overhang_deg?, step_mm?}";
    match value {
        Value::Null | Value::Bool(false) => Ok(None),
        Value::Bool(true) => Ok(Some(Printing::default())),
        Value::Object(_) => {
            object(value, "print_surfaces", &["layer_mm", "overhang_deg", "step_mm"])?;
            settings(value).map(Some)
        }
        _ => Err(form.to_owned()),
    }
}

/// An axis as scripts spell it: `"x"`, `"y"`, `"z"` or `[x, y, z]`.
fn axis(value: &Value) -> Result<[f64; 3], String> {
    match value.as_str() {
        Some("x") => return Ok([1.0, 0.0, 0.0]),
        Some("y") => return Ok([0.0, 1.0, 0.0]),
        Some("z") => return Ok([0.0, 0.0, 1.0]),
        Some(other) => {
            return Err(format!(
                "a rotate axis must be \"x\", \"y\", \"z\" or [x, y, z], got {other:?}"
            ));
        }
        None => {}
    }
    let d = point(value, "a rotate axis")?;
    let length = d.iter().map(|c| c * c).sum::<f64>().sqrt();
    if length > 0.0 && length.is_finite() {
        Ok(d.map(|c| c / length))
    } else {
        Err("a rotate axis must not be [0, 0, 0]".to_owned())
    }
}

/// `rotate` as the part option `pose` takes it: one `[axis, degrees]` or a
/// list of them, applied in order.
fn turns(value: &Value) -> Result<Option<Turns>, String> {
    let form = "rotate must be [axis, degrees] or a list of them, e.g. [\"x\", 180]";
    let list = match value {
        Value::Null => return Ok(None),
        Value::Array(list) => list,
        _ => return Err(form.to_owned()),
    };
    let pairs: Vec<&Value> = if list.first().is_some_and(|first| {
        // `[[0, 0, 1], 90]` is one turn about a vector, not a list: the
        // first entry of a list is a pair that starts with an axis.
        first.as_array().is_some_and(|pair| pair.len() == 2 && !pair[0].is_number())
    }) {
        list.iter().collect()
    } else {
        vec![value]
    };
    pairs
        .into_iter()
        .map(|pair| {
            let pair = pair.as_array().filter(|pair| pair.len() == 2).ok_or(form)?;
            let degrees = pair[1].as_f64().filter(|deg| deg.is_finite()).ok_or(form)?;
            Ok((axis(&pair[0])?, degrees))
        })
        .collect::<Result<Turns, String>>()
        .map(Some)
}

/// The arguments of a call, checked.
struct Request {
    parts: Vec<String>,
    source: Option<String>,
    asked: Asked,
}

impl Request {
    fn parse(args: &Value) -> Result<Self, String> {
        let (parts, source) = shown(args, "print_report")?;
        let asked = Asked { printing: settings(args)?, rotate: turns(&args["rotate"])? };
        Ok(Self { parts, source, asked })
    }
}

/// `print_report {parts?, source?, layer_mm?, overhang_deg?, step_mm?,
/// rotate?}`: `{settings, parts: [{part, posed, rotate, height_mm, layers,
/// contact, slender, surface, visible, starts}]}` and warnings. The first
/// error is one of the arguments, the second of the project.
pub(super) fn report(
    project: &ProjectDir,
    args: &Value,
) -> Result<anyhow::Result<(Value, Vec<String>)>, String> {
    let request = Request::parse(args)?;
    Ok(measured(project, &request))
}

fn measured(project: &ProjectDir, request: &Request) -> anyhow::Result<(Value, Vec<String>)> {
    let client = Client::connect(project, &service_command_from_env(), START_TIMEOUT)?;
    // The shapes of a script are no parts: nothing is declared for them.
    let (shown, declared) = if let Some(source) = &request.source {
        (scene::script(&client, project, source)?, HashMap::new())
    } else {
        let shown = scene::parts(&client, project, &request.parts)?;
        (shown, printing::declared(&client)?)
    };
    let printed = printing::measure(&shown, &declared, &request.asked);
    let result = json!({
        "settings": printing::settings(request.asked.printing),
        "parts": printed.iter().map(|part| part.report.clone()).collect::<Vec<_>>(),
    });
    Ok((result, printing::warnings(&printed)))
}

/// The size of one cell of the sheet of `pose_candidates`.
const CELL: [u32; 2] = [480, 360];

/// The arguments of `pose_candidates`, checked.
struct Candidates {
    parts: Vec<String>,
    source: Option<String>,
    asked: poses::Asked,
    picture: bool,
    view: &'static str,
}

impl Candidates {
    fn parse(args: &Value) -> Result<Self, String> {
        let (parts, source) = shown(args, "pose_candidates")?;
        let (printer, bed) = poses::printer(match &args["printer"] {
            Value::Null => None,
            Value::String(id) => Some(id),
            _ => return Err("printer must be a printer id, e.g. bambu-lab-p1s".to_owned()),
        })?;
        let most = MOST_LISTED as f64;
        let listed = number(&args["max"], "max", 1.0..=most)?;
        let listed = match listed {
            Some(n) if n.fract() == 0.0 => n as usize,
            Some(_) => return Err(format!("max must be a whole number from 1 to {most}")),
            None => LISTED,
        };
        let picture = match &args["picture"] {
            Value::Null | Value::Bool(false) => false,
            Value::Bool(true) => true,
            _ => return Err("picture must be true or false".to_owned()),
        };
        if picture && source.is_none() && parts.len() != 1 {
            return Err("picture draws the candidates of one part: name exactly one".to_owned());
        }
        let view = picture::view(&args["view"], "iso")?;
        let asked = poses::Asked { printing: settings(args)?, printer, bed, listed };
        Ok(Self { parts, source, asked, picture, view })
    }
}

/// What a call answers: the result, its warnings and maybe a picture.
pub(super) type Answer = (Value, Vec<String>, Option<String>);

/// `pose_candidates {parts?, source?, layer_mm?, overhang_deg?, step_mm?,
/// printer?, max?, picture?, view?}`: `{settings, printer, bed, parts: [{part,
/// candidates: [{rank, ok, rejected, cost_mm2, current, pose, rotate,
/// down, size_mm, …}], more, current}]}`, warnings and, with `picture`,
/// the listed candidates of the one part as a contact sheet. The first
/// error is one of the arguments, the second of the project.
pub(super) fn candidates(
    project: &ProjectDir,
    args: &Value,
) -> Result<anyhow::Result<Answer>, String> {
    let request = Candidates::parse(args)?;
    Ok(ranked(project, &request))
}

fn ranked(project: &ProjectDir, request: &Candidates) -> anyhow::Result<Answer> {
    let client = Client::connect(project, &service_command_from_env(), START_TIMEOUT)?;
    // The shapes of a script are no parts: nothing is declared for them.
    let (shown, declared) = if let Some(source) = &request.source {
        (scene::script(&client, project, source)?, HashMap::new())
    } else {
        let shown = scene::parts(&client, project, &request.parts)?;
        (shown, printing::declared(&client)?)
    };
    let asked = &request.asked;
    let ranked = poses::rank(&shown, &declared, asked);
    let bed = asked.bed;
    let mut result = json!({
        "settings": printing::settings(asked.printing),
        "printer": asked.printer,
        "bed": {"size_mm": bed.size, "corner_mm": bed.corner, "height_mm": bed.height},
        "parts": ranked.iter().map(|part| part.report.clone()).collect::<Vec<_>>(),
    });
    let warnings = poses::warnings(&ranked);
    if !request.picture {
        return Ok((result, warnings, None));
    }
    let [part] = &ranked[..] else {
        anyhow::bail!(
            "picture draws the candidates of one part, and the script shows {} shapes",
            ranked.len()
        );
    };
    if let Some(host) = &part.print_with {
        anyhow::bail!("{} prints inside {host} and has no pose of its own", part.name);
    }
    let turns: Vec<Turns> = part
        .candidates
        .iter()
        .take(asked.listed)
        .map(|candidate| candidate.rotate.clone())
        .collect();
    let flag = poses::flag(&turns);
    let name = picture::file_name(&["poses", request.view], std::slice::from_ref(&part.name));
    let settings = printing::flag(asked.printing);
    let relative =
        format!("out/renders/{name}-{:016x}.png", picture::fnv(&format!("{flag} {settings}")));
    let mut flags = vec![
        format!("--view={}", request.view),
        format!("--size={}x{}", CELL[0], CELL[1]),
        format!("--print-surfaces={settings}"),
        format!("--poses={flag}"),
    ];
    if request.source.is_none() {
        flags.push(format!("--parts={}", part.name));
    }
    let (png, details) =
        picture::child(project.dir(), &relative, &flags, request.source.as_deref())
            .map_err(anyhow::Error::msg)?;
    result["picture"] = json!({
        "path": relative,
        "view": request.view,
        "cells": turns.len(),
        "cell": {"width": CELL[0], "height": CELL[1]},
        "colors": details["poses"]["colors"],
    });
    Ok((result, warnings, Some(png)))
}

#[cfg(test)]
mod tests;
