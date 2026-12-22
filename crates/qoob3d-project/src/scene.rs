//! The meshes of a project as a picture or a measurement needs them
//! (AG-RD-01, AG-MC-12): the built parts in their colours, or the shapes a
//! throwaway script shows, each with its name. `render-project` draws
//! them, the MCP tool `camera_edges` projects their edges (AG-MC-25).

use std::time::Duration;

use anyhow::{Context as _, bail};
use qoob3d_core::ShapeMesh;
use serde_json::{Value, json};

use crate::client::{BUILD_TIMEOUT, Client, ProjectDir};

/// Margin over the build wait for the answer of the build request.
const ANSWER_MARGIN: Duration = Duration::from_secs(30);

/// One part, or one shape a script shows, with its mesh.
#[derive(Debug, Clone)]
pub struct Shown {
    pub name: String,
    pub mesh: ShapeMesh,
}

/// The meshes of the shapes the script `source` shows: `/run` writes them
/// into `.qoob3d/run/<job>/`, which is removed once they are read.
///
/// # Errors
/// The service does not answer, the script fails or shows nothing, a mesh
/// file cannot be read.
pub fn script(client: &Client, project: &ProjectDir, source: &str) -> anyhow::Result<Vec<Shown>> {
    let body = json!({"source": source, "meshes": true, "wait_s": BUILD_TIMEOUT.as_secs()});
    let answer = client.call("POST", "/run", Some(&body), BUILD_TIMEOUT + ANSWER_MARGIN)?;
    if answer["ok"] != json!(true) {
        bail!("{}", answer["error"]["message"].as_str().unwrap_or("the script failed"));
    }
    let shapes = answer["result"]["shapes"].as_array().context("the script did not finish")?;
    let mut shown = Vec::new();
    let mut folders = std::collections::BTreeSet::new();
    for shape in shapes {
        let relative = shape["mesh"].as_str().context("a shape without mesh")?;
        let path = project.dir().join(relative);
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let mesh = qoob3d_core::qmesh::read(&bytes).with_context(|| path.display().to_string())?;
        let name = shape["name"].as_str().unwrap_or_default().to_owned();
        shown.push(Shown { name, mesh });
        if let Some(folder) = path.parent() {
            folders.insert(folder.to_path_buf());
        }
    }
    for folder in folders {
        let _ = std::fs::remove_dir_all(folder);
    }
    if shown.is_empty() {
        bail!("the script shows no shape: call show(shape, \"name\")");
    }
    Ok(shown)
}

/// The meshes of `parts` (all if empty), built first if needed.
///
/// # Errors
/// The service does not answer or refuses the build, a part is unknown or
/// failed to build (named), there is no part.
pub fn parts(
    client: &Client,
    project: &ProjectDir,
    parts: &[String],
) -> anyhow::Result<Vec<Shown>> {
    let wanted = if parts.is_empty() { Value::Null } else { json!(parts) };
    let body = json!({"parts": wanted, "wait_s": BUILD_TIMEOUT.as_secs()});
    let answer = client.call("POST", "/build", Some(&body), BUILD_TIMEOUT + ANSWER_MARGIN)?;
    if answer["ok"] != json!(true) {
        bail!("{}", answer["error"]["message"].as_str().unwrap_or("the build was refused"));
    }
    let built = answer["result"]["parts"]
        .as_object()
        .with_context(|| format!("build not finished after {} s", BUILD_TIMEOUT.as_secs()))?;
    let names: Vec<&String> =
        if parts.is_empty() { built.keys().collect() } else { parts.iter().collect() };
    // Parts that declare a colour are drawn in it (AG-PJ-07).
    let colors: std::collections::HashMap<String, [u8; 4]> = client
        .status()?
        .into_iter()
        .filter_map(|p| Some((p.name, qoob3d_core::project::parse_color(p.color.as_deref()?)?)))
        .collect();
    let mut shown = Vec::new();
    for name in names {
        let part = &built[name.as_str()];
        if part["state"] == "failed" {
            let message = part["error"]["message"].as_str().unwrap_or_default();
            bail!("part {name} failed to build: {message}");
        }
        let color = colors.get(name.as_str()).copied();
        shown.push(Shown { name: name.clone(), mesh: client.mesh(name)?.mesh.tinted(color) });
    }
    if shown.is_empty() {
        bail!("no part of {} to render", project.dir().display());
    }
    Ok(shown)
}
