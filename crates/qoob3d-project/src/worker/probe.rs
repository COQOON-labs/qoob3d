//! Worker jobs that write nothing (R4, agent.md §4.2–4.3): one check of a
//! check file (AG-CK-01..03), a throwaway script (AG-SV-05), the measures
//! of one or two parts (AG-SV-06), and what a part or check file declares
//! (ADR-0055). `Request::deps` maps the built parts to their BREP files.

use std::path::Path;
use std::time::Instant;

use qoob3d_core::project::Values;
use qoob3d_kernel::script::{self, CheckOptions, RunOptions, Shape};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{PartDeclaration, PartError, Request, io_error, load_error};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Probe {
    /// Runs the check `name` of `Request::file`. `declared` are the parts
    /// of the project as declared: `print_report("Name")` reads the print
    /// pose and the visible faces from them (AG-SC-41).
    Check {
        name: String,
        #[serde(default)]
        declared: Vec<PartDeclaration>,
    },
    /// Runs `source`; `part("Name")` returns the built parts. With
    /// `meshes`, the shown shapes are also written there as `<i>.qmsh`
    /// (AG-MC-12: pictures of throwaway shapes).
    Run {
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        meshes: Option<std::path::PathBuf>,
        #[serde(default)]
        declared: Vec<PartDeclaration>,
    },
    /// Measures the first part, and against the second if there is one.
    Measure { parts: Vec<String> },
    /// What the two parts share: `{volume, bbox}` (AG-SV-12).
    Common { parts: Vec<String> },
    /// What `Request::file` declares: a [`super::Declaration`].
    Declare,
}

pub(super) fn answer(request: &Request, probe: &Probe) -> Result<Value, PartError> {
    match probe {
        Probe::Check { name, declared } => check(request, name, declared),
        Probe::Run { source, meshes, declared } => {
            run(request, source, meshes.as_deref(), declared)
        }
        Probe::Measure { parts } => measure(request, parts),
        Probe::Common { parts } => common(request, parts),
        Probe::Declare => declare(request),
    }
}

/// The declarations of `Request::file`.
fn declare(request: &Request) -> Result<Value, PartError> {
    let file = request.file.as_deref().ok_or_else(|| load_error("declare without a file"))?;
    Ok(json!(super::declaration_of(&request.dir, file)?))
}

/// `{min, max, size}` of the bounding box of `shape`.
pub(super) fn bbox(shape: &Shape) -> Value {
    let (min, max) = shape.bbox();
    json!({"min": min, "max": max, "size": std::array::from_fn::<f64, 3, _>(|i| max[i] - min[i])})
}

/// The measures of one shape (AG-SV-05/06).
fn measures(shape: &Shape) -> Value {
    json!({
        "volume": shape.volume(),
        "area": shape.area(),
        "bbox": bbox(shape),
        "center": shape.center(),
        "valid": shape.is_valid(),
        "solids": shape.solid_count(),
    })
}

fn options(
    request: &Request,
    only: Option<Vec<String>>,
    declared: &[PartDeclaration],
) -> Result<RunOptions, PartError> {
    let values = Values::load(&request.dir).map_err(load_error)?;
    let built = request.deps.iter().map(|(n, p)| (n.clone(), request.dir.join(p))).collect();
    let declared = declared.iter().map(PartDeclaration::declared).collect();
    Ok(RunOptions {
        project_dir: Some(request.dir.clone()),
        values: values.iter().map(|v| (v.id.clone(), v.value.clone())).collect(),
        check: CheckOptions { built, declared, only },
        mesh: request.mesh,
        ..RunOptions::default()
    })
}

/// `{expectations, error?, parts_read, duration_s}` of one check.
fn check(request: &Request, name: &str, declared: &[PartDeclaration]) -> Result<Value, PartError> {
    let start = Instant::now();
    let file = request.file.as_deref().ok_or_else(|| load_error("check without a file"))?;
    let text = std::fs::read_to_string(request.dir.join(file)).map_err(|e| io_error(file, e))?;
    let options = options(request, Some(vec![name.to_owned()]), declared)?;
    let output = script::run_keeping_prints(&text, &options)
        .map_err(|f| PartError::failed_run(Some(file), f))?;
    let printed = output.printed;
    let Some(check) = output.checks.into_iter().find(|c| c.name == name) else {
        return Err(load_error(format!("{}: no check {name:?}", file.display())));
    };
    let expectations: Vec<Value> = check
        .expectations
        .iter()
        .map(|e| {
            json!({
                "text": e.text,
                "passed": e.passed,
                "actual": e.actual,
                "expected": e.expected,
                "tol": e.tol,
            })
        })
        .collect();
    Ok(json!({
        "expectations": expectations,
        "error": check.error.as_ref().map(|e| PartError::script(Some(file), e)),
        "parts_read": check.parts_read,
        "printed": printed,
        "duration_s": start.elapsed().as_secs_f64(),
    }))
}

/// `{shapes: [{name, …measures, mesh?}], printed}` of a throwaway script;
/// with `meshes` each shape's mesh is written to `<meshes>/<i>.qmsh`.
fn run(
    request: &Request,
    source: &str,
    meshes: Option<&Path>,
    declared: &[PartDeclaration],
) -> Result<Value, PartError> {
    let output = script::run_keeping_prints(source, &options(request, None, declared)?)
        .map_err(|f| PartError::failed_run(None, f))?;
    if let Some(folder) = meshes {
        let full = request.dir.join(folder);
        std::fs::create_dir_all(&full).map_err(|e| io_error(&full, e))?;
    }
    let shapes = output
        .shapes
        .iter()
        .enumerate()
        .map(|(i, (name, shape))| {
            let mut m = measures(shape);
            m["name"] = json!(name);
            if let Some(folder) = meshes {
                let relative = folder.join(format!("{i}.qmsh"));
                let mesh = request.mesh;
                let tessellated =
                    shape.mesh_with_angle(mesh.deflection_mm, mesh.angle_deg).map_err(|e| {
                        PartError::new(
                            super::ErrorKind::Script,
                            format!("{name}: meshing failed: {e}"),
                        )
                    })?;
                let path = request.dir.join(&relative);
                std::fs::write(&path, qoob3d_core::qmesh::write(&tessellated))
                    .map_err(|e| io_error(&path, e))?;
                m["mesh"] = json!(relative);
            }
            Ok(m)
        })
        .collect::<Result<Vec<Value>, PartError>>()?;
    Ok(json!({"shapes": shapes, "printed": output.printed}))
}

/// The built part `name` of the request.
fn built(request: &Request, name: &String) -> Result<Shape, PartError> {
    let brep =
        request.deps.get(name).ok_or_else(|| load_error(format!("part {name:?} is not built")))?;
    let path = request.dir.join(brep);
    script::read_brep(&path).map_err(|e| io_error(&path, e))
}

/// `{volume, bbox}` of what `parts[0]` and `parts[1]` share: 0 and no box
/// if they are apart or only touch.
fn common(request: &Request, parts: &[String]) -> Result<Value, PartError> {
    let [a, b] = parts else { return Err(load_error("common needs two parts")) };
    let (a, b) = (built(request, a)?, built(request, b)?);
    let failed = |e| PartError::new(super::ErrorKind::Script, format!("overlaps: {e}"));
    let (volume, bounds) = script::common(&a, &b).map_err(failed)?;
    let bbox = bounds.map(|(min, max)| {
        json!({"min": min, "max": max,
            "size": std::array::from_fn::<f64, 3, _>(|i| max[i] - min[i])})
    });
    Ok(json!({"volume": volume, "bbox": bbox}))
}

/// Shapes no farther apart than this may overlap, mm: OCCT returns the
/// distance of overlapping freeform bodies with rounding noise, not as 0.
const TOUCHING: f64 = 1e-6;

/// The measures of `parts[0]`, with `distance` and `common_volume` to
/// `parts[1]` if given.
fn measure(request: &Request, parts: &[String]) -> Result<Value, PartError> {
    let load = |name: &String| built(request, name);
    let a = load(parts.first().ok_or_else(|| load_error("measure without a part"))?)?;
    let mut result = measures(&a);
    if let Some(b) = parts.get(1) {
        let b = load(b)?;
        let failed = |e| PartError::new(super::ErrorKind::Script, format!("measure: {e}"));
        let distance = script::distance(&a, &b).map_err(failed)?;
        // Apart: nothing in common, and no boolean that could only fail.
        let common = if distance > TOUCHING {
            0.0
        } else {
            script::common_volume(&a, &b).map_err(failed)?
        };
        result["distance"] = json!(distance);
        result["common_volume"] = json!(common);
    }
    Ok(result)
}
