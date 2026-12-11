//! The MCP tool `camera_edges` (AG-MC-25, ADR-0058): the visible outlines
//! and creases of the model as lines in the pixels of a photo camera, to
//! measure how far the model is from the edges in the photo. Computed in
//! this process from the meshes of the built parts (or of a throwaway
//! script); no picture is rendered.

use anyhow::Context as _;
use qoob3d_core::photo::outline::{Edges, Kind, Line, Settings, visible_edges_of};
use serde_json::{Value, json};

use super::camera::Camera;
use super::render::{image_size, number, shown};
use crate::client::{Client, ProjectDir, START_TIMEOUT, service_command_from_env};
use crate::scene;

/// The most lines one answer has.
const MAX_LINES: u64 = 2000;

/// The arguments of a call, checked.
struct Request {
    camera: Camera,
    size: [f64; 2],
    parts: Vec<String>,
    source: Option<String>,
    settings: Settings,
    kinds: Vec<Kind>,
    model: bool,
}

impl Request {
    fn parse(args: &Value) -> Result<Self, String> {
        let camera = Camera::parse(&args["camera"])?
            .ok_or("camera_edges needs camera: {eye, target} or {rotation, translation}")?;
        let [width, height] = image_size(args, camera.image_size, &super::render::SIDES)?;
        let (parts, source) = shown(args, "camera_edges")?;
        let default = Settings::default();
        let max_lines = match &args["max_lines"] {
            Value::Null => default.max_lines,
            given => {
                given.as_u64().filter(|n| (1..=MAX_LINES).contains(n)).ok_or_else(|| {
                    format!("max_lines must be an integer between 1 and {MAX_LINES}")
                })? as usize
            }
        };
        let settings = Settings {
            crease_deg: number(&args["crease_deg"], "crease_deg", 1.0..=179.0)?
                .unwrap_or(default.crease_deg),
            min_px: number(&args["min_px"], "min_px", 0.0..=10_000.0)?.unwrap_or(default.min_px),
            max_lines,
        };
        let all = [Kind::Outline, Kind::Crease, Kind::Border];
        let kinds = match &args["kinds"] {
            Value::Null => all.to_vec(),
            Value::Array(names) if !names.is_empty() => names
                .iter()
                .map(|name| all.into_iter().find(|kind| name.as_str() == Some(kind.name())))
                .collect::<Option<_>>()
                .ok_or("kinds must be an array of \"outline\", \"crease\", \"border\"")?,
            _ => return Err("kinds must be an array of \"outline\", \"crease\", \"border\"".into()),
        };
        let model = match &args["model_points"] {
            Value::Null => false,
            Value::Bool(model) => *model,
            _ => return Err("model_points must be true or false".into()),
        };
        Ok(Self {
            camera,
            size: [width as f64, height as f64],
            parts,
            source,
            settings,
            kinds,
            model,
        })
    }
}

fn rounded(value: f64, digits: i32) -> f64 {
    let scale = 10f64.powi(digits);
    // + 0.0: no negative zero in the answer.
    (value * scale).round() / scale + 0.0
}

fn line(line: &Line, names: &[String], model: bool) -> Value {
    let mut shown = json!({
        "kind": line.kind.name(),
        "part": names.get(line.mesh),
        "length_px": rounded(line.length_px, 1),
        "depth_mm": line.depth_mm.map(|d| rounded(d, 2)),
        "pixels": line.pixels.iter().map(|p| p.map(|c| rounded(c, 1))).collect::<Vec<_>>(),
    });
    if model {
        shown["model"] =
            line.points.iter().map(|p| p.map(|c| rounded(c, 3))).collect::<Vec<_>>().into();
    }
    shown
}

/// `camera_edges {camera, width?, height?, parts?, source?, kinds?, min_px?,
/// max_lines?, crease_deg?, model_points?}`: `{width, height, focal_px,
/// lines: [{kind, part, length_px, depth_mm: [near, far], pixels: [[u, v],
/// …], model?}], short, dropped}`, the longest line first, and warnings.
/// The first error is one of the arguments, the second of the project.
pub(super) fn edges(
    project: &ProjectDir,
    args: &Value,
) -> Result<anyhow::Result<(Value, Vec<String>)>, String> {
    let request = Request::parse(args)?;
    Ok(found(project, &request))
}

fn found(project: &ProjectDir, request: &Request) -> anyhow::Result<(Value, Vec<String>)> {
    let client = Client::connect(project, &service_command_from_env(), START_TIMEOUT)?;
    let mut warnings = Vec::new();
    let shown = match &request.source {
        Some(source) => scene::script(&client, project, source)?,
        None if request.parts.is_empty() => scene::parts(&client, project, &[])?,
        // Every part hides edges as in the photo, the named ones have lines.
        None => match scene::parts(&client, project, &[]) {
            Ok(all) => {
                let unknown =
                    request.parts.iter().find(|name| !all.iter().any(|s| s.name == **name));
                if let Some(name) = unknown {
                    anyhow::bail!("no part {name} in the project");
                }
                all
            }
            Err(error) => {
                warnings.push(format!(
                    "only the named parts hide edges, not every part builds: {error:#}"
                ));
                scene::parts(&client, project, &request.parts)?
            }
        },
    };
    let names: Vec<String> = shown.iter().map(|shown| shown.name.clone()).collect();
    let listed: Vec<bool> =
        names.iter().map(|name| request.parts.is_empty() || request.parts.contains(name)).collect();
    let meshes: Vec<_> = shown.iter().map(|shown| &shown.mesh.faces).collect();
    let view = request.camera.view(request.size);
    view.pinhole.extrinsics().context("the camera looks nowhere: eye and target are one point")?;
    let Edges { lines, short, dropped } =
        visible_edges_of(&meshes, &listed, &view, request.size, request.settings);
    let wanted: Vec<&Line> = lines.iter().filter(|l| request.kinds.contains(&l.kind)).collect();
    if wanted.is_empty() {
        warnings.push(
            "no edge of the model is in the picture: the camera looks past it, or it is too \
             small for min_px; render with this camera shows what it sees"
                .to_owned(),
        );
    }
    if dropped > 0 {
        warnings.push(format!(
            "{dropped} shorter lines are left out (max_lines {}): raise max_lines or min_px, \
             or name the parts",
            request.settings.max_lines
        ));
    }
    let result = json!({
        "width": request.size[0],
        "height": request.size[1],
        "focal_px": rounded(view.focal_px(request.size[1]), 2),
        "lines": wanted.iter().map(|l| line(l, &names, request.model)).collect::<Vec<_>>(),
        "short": short,
        "dropped": dropped,
    });
    Ok((result, warnings))
}
