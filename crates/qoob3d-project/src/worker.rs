//! `qoob3d worker` (AG-PJ-05, docs/requirements/agent.md §2.1, ADR-0053): the
//! process that runs OCCT for project builds. It reads one JSON request per
//! line from stdin and answers one JSON line per job on stdout, staying warm
//! between jobs. The service owns limits and replaces a worker that crashes
//! or is killed. Declaration discovery of part and check files runs here as
//! well (`Probe::Declare`, ADR-0055): the service never evaluates scripts.
//!
//! OCCT's STEP translator prints to stdout too, so answers are framed: every
//! answer line contains `{"job":` and the service ignores everything before
//! it and every line without it.

use std::collections::BTreeMap;
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Instant;

use qoob3d_core::project::layout;
use qoob3d_core::project::{self, Faces, KeyInputs, Mesh, PrintPose, Values, file_digest};
use qoob3d_core::qmesh;
use qoob3d_kernel::script::{self, PartMode, RunOptions, ScriptError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod probe;
#[cfg(test)]
mod tests;

pub(crate) use self::probe::Probe;

/// Enters every cache key (§2.1): another program version rebuilds.
const PROGRAM_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Marks the start of an answer in the worker's stdout.
pub(crate) const ANSWER_MARK: &str = "{\"job\":";
/// Rhai operations allowed for declaring the parts of one file: top-level
/// code is meant to be declarations, not computations (AG-HD-02).
const DECLARE_MAX_OPERATIONS: u64 = 1_000_000;

/// Version of what a cache entry holds; 2: the `.json` has `watertight`,
/// 3: `files_read` (AG-SC-24), 4: `mesh`, `printed`, watertight judged on
/// the exported form.
const ENTRY_VERSION: u32 = 4;

/// SHA-256 of the kernel's sources at build time (WS-PRE-02, `build.rs`).
pub(crate) const KERNEL_FINGERPRINT: &str = env!("QOOB3D_KERNEL_FINGERPRINT");

/// The program part of a cache key: the program version, the kernel
/// fingerprint, the entry version and the tessellation settings (AG-PF-05,
/// WS-PRE-02), so changing any of them rebuilds.
pub(crate) fn key_version(mesh: &Mesh) -> String {
    format!(
        "{PROGRAM_VERSION} kernel {KERNEL_FINGERPRINT} entry {ENTRY_VERSION} mesh {} {}",
        mesh.deflection_mm, mesh.angle_deg
    )
}

/// One job: build `part`, with `step` write the shapes of `deps` as STEP, or
/// with `probe` answer a question about the built parts `deps`.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Request {
    pub(crate) job: u64,
    pub(crate) dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) part: Option<String>,
    /// Declaring file of `part`; without it the worker searches `parts/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) file: Option<PathBuf>,
    /// BREP files of the dependencies (or of the shapes to export).
    #[serde(default)]
    pub(crate) deps: BTreeMap<String, PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) step: Option<PathBuf>,
    /// Tessellation of the cached mesh (AG-PF-05); STL and 3MF are exported
    /// from that mesh.
    #[serde(default)]
    pub(crate) mesh: Mesh,
    /// Folder that takes the cache entry instead of the project cache
    /// (`qoob3d bench`, AG-PF-06).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cache: Option<PathBuf>,
    /// Check, throwaway script or measure (R4); writes nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) probe: Option<Probe>,
}

/// The answer to one job; `job` comes first, see [`ANSWER_MARK`].
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Answer {
    pub(crate) job: u64,
    pub(crate) ok: bool,
    /// Cache key of the built part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) key: Option<String>,
    /// Contents of the cache `.json` of the built part, or the result of a probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) meta: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<PartError>,
}

/// Why a part did not build (AG-PJ-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ErrorKind {
    /// The script failed (syntax, runtime, geometry, operation limit).
    Script,
    /// The project could not be read (values, imports, declarations).
    Load,
    /// Writing the cache or an export failed.
    Io,
    TimeLimit,
    MemoryLimit,
    /// The worker died without the service killing it.
    Crash,
    /// A dependency failed.
    Dependency,
    Cancelled,
    /// Service requests: unknown endpoint, part or job; malformed request.
    NotFound,
    BadRequest,
    /// No or a wrong token, an `Origin` header or a foreign `Host` (AG-HD-03).
    Forbidden,
    /// Review or save refused: parts or checks are not green (AG-TK-04, AG-SV-07).
    Gate,
    /// `git` failed or the project is no repository (AG-SV-07).
    Git,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PartError {
    pub(crate) kind: ErrorKind,
    pub(crate) message: String,
    /// Script file relative to the project, for script errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) column: Option<usize>,
    /// Lines the script printed before it failed (AG-SC-03): often the clue.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) printed: Vec<String>,
}

impl PartError {
    pub(crate) fn new(kind: ErrorKind, message: impl ToString) -> Self {
        Self {
            kind,
            message: message.to_string(),
            file: None,
            line: None,
            column: None,
            printed: Vec::new(),
        }
    }

    /// A script error with the lines printed before it.
    pub(crate) fn failed_run(file: Option<&Path>, failure: script::RunFailure) -> Self {
        Self { printed: failure.printed, ..Self::script(file, &failure.error) }
    }

    /// A script error in `file` (`None`: a throwaway script).
    fn script(file: Option<&Path>, error: &ScriptError) -> Self {
        let (ScriptError::Syntax { line, column, .. }
        | ScriptError::Runtime { line, column, .. }
        | ScriptError::Geometry { line, column, .. }
        | ScriptError::Limit { line, column, .. }) = error;
        Self {
            kind: ErrorKind::Script,
            message: error.to_string(),
            file: file.map(|f| f.display().to_string()),
            line: Some(*line),
            column: Some(*column),
            printed: Vec::new(),
        }
    }
}

/// What a part or check file declares, without running any closure: the
/// answer to `Probe::Declare` (ADR-0055).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Declaration {
    pub(crate) parts: Vec<PartDeclaration>,
    pub(crate) checks: Vec<String>,
}

/// One `part(...)` of a file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PartDeclaration {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) depends: Vec<String>,
    /// How it lies on the bed for printing (AG-PJ-06).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) print: Option<PrintPose>,
    /// `#RRGGBB`, or `#RRGGBBAA` with an opacity (AG-PJ-07, AG-PJ-10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) color: Option<String>,
    /// The part it prints with as one object (AG-PJ-07).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) print_with: Option<String>,
    /// Which of its faces are seen (AG-PJ-09).
    #[serde(default)]
    pub(crate) faces: Faces,
    /// The kits it is a piece of (AG-KT-01).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) kits: Vec<String>,
}

impl PartDeclaration {
    /// The declaration as the script kernel has it.
    pub(crate) fn declared(&self) -> script::DeclaredPart {
        script::DeclaredPart {
            name: self.name.clone(),
            depends: self.depends.clone(),
            print: self.print.clone(),
            color: self.color.clone(),
            print_with: self.print_with.clone(),
            faces: self.faces.clone(),
            kits: self.kits.clone(),
        }
    }
}

/// What `text` (the part or check file `file`) declares, in
/// `PartMode::Declare` with the size limits of AG-HD-02.
///
/// # Errors
/// The script fails: a load error naming the file, with the position.
pub(crate) fn declaration(dir: &Path, file: &Path, text: &str) -> Result<Declaration, PartError> {
    let options = RunOptions {
        max_operations: DECLARE_MAX_OPERATIONS,
        project_dir: Some(dir.to_owned()),
        parts: PartMode::Declare,
        ..RunOptions::default()
    };
    let output = script::run(text, &options).map_err(|e| {
        let mut error = PartError::script(Some(file), &e);
        error.kind = ErrorKind::Load;
        error.message = format!("{}: {e}", file.display());
        error
    })?;
    Ok(Declaration {
        parts: output
            .parts
            .into_iter()
            .map(|p| PartDeclaration {
                name: p.name,
                depends: p.depends,
                print: p.print,
                color: p.color,
                print_with: p.print_with,
                faces: p.faces,
                kits: p.kits,
            })
            .collect(),
        checks: output.checks.into_iter().map(|c| c.name).collect(),
    })
}

/// What the part or check file `file` (relative to `dir`) declares.
///
/// # Errors
/// The file cannot be read or fails: a load error naming it.
pub(crate) fn declaration_of(dir: &Path, file: &Path) -> Result<Declaration, PartError> {
    let text = std::fs::read_to_string(dir.join(file))
        .map_err(|e| load_error(format!("{}: {e}", file.display())))?;
    declaration(dir, file, &text)
}

/// How much lower than its service a worker runs (nice): OCCT keeps every
/// core busy during a build, and the service must still answer at once
/// (WS-PRE-01, ADR-0055).
const NICER_BY: i32 = 10;

/// Lowers the priority of this process by [`NICER_BY`], before any thread
/// starts (on Linux the value is per thread and new threads inherit it).
fn lower_priority() {
    use rustix::process::{getpriority_process, setpriority_process};
    let lowered = getpriority_process(None)
        .and_then(|now| setpriority_process(None, (now + NICER_BY).min(19)));
    if let Err(e) = lowered {
        tracing::warn!("worker keeps the priority of its service: {e}");
    }
}

/// Main loop of `qoob3d worker`.
///
/// # Errors
/// Writing to stdout failed (the service is gone).
pub fn run() -> anyhow::Result<()> {
    lower_priority();
    let (tx, requests) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
        // The service is gone: end at once, also in the middle of a job, so
        // an endless script never outlives its service.
        std::process::exit(0);
    });
    for line in requests {
        if line.trim().is_empty() {
            continue;
        }
        let answer = handle(&line);
        let mut out = std::io::stdout().lock();
        writeln!(out, "{}", serde_json::to_string(&answer)?)?;
        out.flush()?;
    }
    Ok(())
}

fn handle(line: &str) -> Answer {
    let request: Request = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => return failed(0, PartError::new(ErrorKind::Load, format!("bad request: {e}"))),
    };
    let job = request.job;
    match (&request.probe, &request.step, &request.part) {
        (Some(probe), ..) => match probe::answer(&request, probe) {
            Ok(meta) => Answer { job, ok: true, key: None, meta: Some(meta), error: None },
            Err(e) => failed(job, e),
        },
        (None, Some(out), _) => match write_step(&request, out) {
            Ok(()) => Answer { job, ok: true, key: None, meta: None, error: None },
            Err(e) => failed(job, e),
        },
        (None, None, Some(part)) => match build(&request, part) {
            Ok((key, meta)) => {
                Answer { job, ok: true, key: Some(key), meta: Some(meta), error: None }
            }
            Err(e) => failed(job, e),
        },
        (None, None, None) => {
            failed(job, PartError::new(ErrorKind::Load, "request without part, step or probe"))
        }
    }
}

fn failed(job: u64, error: PartError) -> Answer {
    Answer { job, ok: false, key: None, meta: None, error: Some(error) }
}

fn load_error(e: impl ToString) -> PartError {
    PartError::new(ErrorKind::Load, e)
}

fn io_error(path: &Path, e: impl std::fmt::Display) -> PartError {
    PartError::new(ErrorKind::Io, format!("{}: {e}", path.display()))
}

/// Builds `name` and writes its cache entry `<key>.{brep,qmsh,json}` (§2.1).
fn build(request: &Request, name: &str) -> Result<(String, Value), PartError> {
    let start = Instant::now();
    let dir = &request.dir;
    let values = Values::load(dir).map_err(load_error)?;
    let (file, depends) = locate(dir, request.file.as_deref(), name)?;
    let source = std::fs::read(dir.join(&file)).map_err(|e| io_error(&file, e))?;
    let text = String::from_utf8(source.clone())
        .map_err(|e| load_error(format!("{}: {e}", file.display())))?;
    let deps: BTreeMap<String, PathBuf> =
        request.deps.iter().map(|(n, p)| (n.clone(), dir.join(p))).collect();
    let dependency_keys = depends
        .iter()
        .map(|d| {
            deps.get(d)
                .and_then(|p| p.file_stem())
                .map(|s| s.to_string_lossy().into_owned())
                .ok_or_else(|| {
                    PartError::new(ErrorKind::Dependency, format!("dependency {d:?} was not built"))
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let options = RunOptions {
        project_dir: Some(dir.clone()),
        values: values.iter().map(|v| (v.id.clone(), v.value.clone())).collect(),
        parts: PartMode::One { name: name.to_owned(), deps },
        mesh: request.mesh,
        ..RunOptions::default()
    };
    let output = script::run_keeping_prints(&text, &options)
        .map_err(|f| PartError::failed_run(Some(&file), f))?;
    let Some((_, shape)) = output.shapes.iter().find(|(n, _)| n == name) else {
        return Err(load_error(format!("{}: part {name:?} was not built", file.display())));
    };
    // AG-HD-06: the key hashes the modules the engine resolved in this run,
    // not what a scan of the source guesses; AG-SC-24: and the files that
    // `import_step` and `import_mesh` read, after the modules.
    let modules = output
        .modules_read
        .iter()
        .chain(&output.files_read)
        .map(|m| project::read_digest(&dir.join(m)).map_err(|e| io_error(m, e)))
        .collect::<Result<Vec<_>, _>>()?;
    let key = project::cache_key(&KeyInputs {
        program_version: key_version(&request.mesh),
        part_file: file_digest(&source),
        modules,
        values_read: output.values_read.clone().into_iter().collect(),
        dependency_keys,
    });

    let folder =
        request.cache.as_ref().map_or_else(|| layout::cache_dir(dir, name), |c| c.join(name));
    std::fs::create_dir_all(&folder).map_err(|e| io_error(&folder, e))?;
    let base = folder.join(&key);
    let brep = base.with_extension("brep");
    shape.write_brep(&brep).map_err(|e| io_error(&brep, e))?;
    // Validity of the shape as cached, before meshing touches it.
    let valid = shape.is_valid();
    // A face OCCT cannot triangulate is a problem of the geometry, not of
    // the cache folder (finding 1.4 of the Damen 5009 project).
    let mesh =
        shape.mesh_with_angle(request.mesh.deflection_mm, request.mesh.angle_deg).map_err(|e| {
            let mut error =
                PartError::new(ErrorKind::Script, format!("part {name}: meshing failed: {e}"));
            error.file = Some(file.display().to_string());
            error
        })?;
    let qmsh = base.with_extension("qmsh");
    std::fs::write(&qmsh, qmesh::write(&mesh)).map_err(|e| io_error(&qmsh, e))?;
    // The FDM gate (ADR-0002): STL and 3MF are written from this mesh, and a
    // slicer needs it closed.
    // Judged on the welded form STL and 3MF are written in (findings of
    // the Damen 5009 project: the raw mesh flagged closed exports).
    let report = mesh.faces.export_report();
    let watertight = report.is_watertight();
    drop(mesh);

    let mut warnings = Vec::new();
    if !valid {
        warnings.push("the shape is not valid (BRepCheck); defects(shape) names the faces and edges, heal(shape) repairs most".to_owned());
    }
    if !watertight {
        warnings.push(format!(
            "the mesh is not watertight ({} open, {} non-manifold, {} flipped edges), a slicer may reject it",
            report.open_edges, report.non_manifold_edges, report.inconsistent_edges
        ));
    }
    let meta = json!({
        "volume": shape.volume(),
        "bbox": probe::bbox(shape),
        "valid": valid,
        "watertight": watertight,
        "mesh": {
            "triangles": report.triangles,
            "open_edges": report.open_edges,
            "non_manifold_edges": report.non_manifold_edges,
            "flipped_edges": report.inconsistent_edges,
        },
        "solids": shape.solid_count(),
        "duration_s": start.elapsed().as_secs_f64(),
        "values_read": output.values_read,
        "modules_read": output.modules_read,
        "files_read": output.files_read,
        "printed": output.printed,
        "warnings": warnings,
    });
    // The `.json` comes last and atomically: it marks the entry complete.
    let json_path = base.with_extension("json");
    qoob3d_core::fs::write_atomic(&json_path, meta.to_string().as_bytes())
        .map_err(|e| io_error(&json_path, e))?;
    Ok((key, meta))
}

/// The file declaring `name` and its dependencies.
fn locate(
    dir: &Path,
    file: Option<&Path>,
    name: &str,
) -> Result<(PathBuf, Vec<String>), PartError> {
    let files = match file {
        Some(f) => vec![f.to_owned()],
        None => project::part_files(dir).map_err(load_error)?,
    };
    for file in files {
        let text = std::fs::read_to_string(dir.join(&file)).map_err(|e| io_error(&file, e))?;
        let declared = declaration(dir, &file, &text)?;
        if let Some(part) = declared.parts.into_iter().find(|p| p.name == name) {
            return Ok((file, part.depends));
        }
    }
    Err(load_error(format!("no part {name:?} in the project")))
}

/// Writes the shapes of `request.deps` as one STEP file `out`.
fn write_step(request: &Request, out: &Path) -> Result<(), PartError> {
    let shapes = request
        .deps
        .iter()
        .map(|(name, brep)| {
            let path = request.dir.join(brep);
            script::read_brep(&path).map(|s| (name.clone(), s)).map_err(|e| io_error(&path, e))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let path = request.dir.join(out);
    script::export_step(&shapes, &path).map_err(|e| io_error(&path, e))
}
