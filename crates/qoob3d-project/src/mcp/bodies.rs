//! The MCP tool `bodies` (AG-MC-29): the separate bodies of every part
//! with their place and size, from the meshes of the built parts (or of a
//! throwaway script) as a slicer gets them. Computed in this process by
//! `qoob3d_core::mesh::bodies`.

use qoob3d_core::mesh::bodies::Body;
use serde_json::{Value, json};

use super::render::shown;
use crate::client::{Client, ProjectDir, START_TIMEOUT, service_command_from_env};
use crate::scene::{self, Shown};

/// How many bodies of a part are listed without `max_bodies`, and at most.
const LISTED: u64 = 20;
const MAX_LISTED: u64 = 200;
/// Most warnings of one answer.
const MOST_WARNINGS: usize = 20;

/// Meshes are f32: more digits than a tenth of a micrometre are noise.
fn mm(value: f64) -> f64 {
    // + 0.0: no negative zero in the answer.
    (value * 1e4).round() / 1e4 + 0.0
}

/// The arguments of a call, checked.
struct Request {
    parts: Vec<String>,
    source: Option<String>,
    listed: usize,
}

impl Request {
    fn parse(args: &Value) -> Result<Self, String> {
        let (parts, source) = shown(args, "bodies")?;
        let listed = match &args["max_bodies"] {
            Value::Null => LISTED,
            given => given.as_u64().filter(|n| (1..=MAX_LISTED).contains(n)).ok_or_else(|| {
                format!("max_bodies must be an integer between 1 and {MAX_LISTED}")
            })?,
        };
        Ok(Self { parts, source, listed: listed as usize })
    }
}

/// How far the box of `bodies[index]` is from the box of the nearest other
/// body that is no void; `None` if there is no other.
fn gap(bodies: &[Body], index: usize) -> Option<f64> {
    bodies
        .iter()
        .enumerate()
        .filter(|(other, body)| *other != index && !body.is_void())
        .map(|(_, other)| bodies[index].box_gap(other))
        .min_by(f64::total_cmp)
}

fn listed(bodies: &[Body], index: usize) -> Value {
    let body = &bodies[index];
    let mut entry = json!({
        "volume_mm3": mm(body.volume_mm3),
        "size_mm": body.size().map(mm),
        "bbox": {"min": body.bounds[0].map(mm), "max": body.bounds[1].map(mm)},
        "center": body.center.map(mm),
        "triangles": body.triangles,
        "closed": body.closed,
        "box_gap_mm": gap(bodies, index).map(mm),
    });
    if body.is_void() {
        entry["void"] = json!(true);
    }
    entry
}

/// One part: its bodies, the largest first, and what to say about them.
fn part(shown: &Shown, most: usize, warnings: &mut Vec<String>) -> Value {
    let name = &shown.name;
    let bodies = shown.mesh.faces.bodies();
    let solid: Vec<usize> = (0..bodies.len()).filter(|&i| !bodies[i].is_void()).collect();
    if let [.., smallest] = solid[..]
        && solid.len() > 1
    {
        let body = &bodies[smallest];
        let apart = gap(&bodies, smallest).map_or(String::new(), |gap| {
            if gap > 0.0 {
                format!(", {} mm from the next", mm(gap))
            } else {
                ", its box touches the next".to_owned()
            }
        });
        warnings.push(format!(
            "{name} is {} separate bodies: each prints as a piece of its own. The smallest has \
             {} mm³ at {:?}{apart}",
            solid.len(),
            mm(body.volume_mm3),
            body.center.map(mm),
        ));
    }
    let open = bodies.iter().filter(|body| !body.closed).count();
    if open > 0 {
        warnings.push(format!("{name}: {open} of its bodies are not closed"));
    }
    json!({
        "part": name,
        "bodies": solid.len(),
        "voids": bodies.len() - solid.len(),
        "volume_mm3": mm(bodies.iter().map(|body| body.volume_mm3).sum()),
        "list": (0..bodies.len().min(most)).map(|i| listed(&bodies, i)).collect::<Vec<_>>(),
        "more": bodies.len().saturating_sub(most),
    })
}

/// `bodies {parts?, source?, max_bodies?}`: `{parts: [{part, bodies, voids,
/// volume_mm3, list: [{volume_mm3, size_mm, bbox, center, triangles,
/// closed, box_gap_mm, void?}], more}]}` and warnings. The first error is
/// one of the arguments, the second of the project.
pub(super) fn bodies(
    project: &ProjectDir,
    args: &Value,
) -> Result<anyhow::Result<(Value, Vec<String>)>, String> {
    let request = Request::parse(args)?;
    Ok(found(project, &request))
}

fn found(project: &ProjectDir, request: &Request) -> anyhow::Result<(Value, Vec<String>)> {
    let client = Client::connect(project, &service_command_from_env(), START_TIMEOUT)?;
    let shown = match &request.source {
        Some(source) => scene::script(&client, project, source)?,
        None => scene::parts(&client, project, &request.parts)?,
    };
    let mut warnings = Vec::new();
    let parts: Vec<Value> =
        shown.iter().map(|shown| part(shown, request.listed, &mut warnings)).collect();
    if warnings.len() > MOST_WARNINGS {
        let more = warnings.len() - MOST_WARNINGS;
        warnings.truncate(MOST_WARNINGS);
        warnings.push(format!("{more} more warnings are left out: name fewer parts"));
    }
    Ok((json!({"parts": parts}), warnings))
}
