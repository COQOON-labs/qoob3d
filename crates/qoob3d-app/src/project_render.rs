//! `qoob3d render-project` (AG-RD-01, ADR-0054): what an agent looks at.
//! The service (started on demand) builds the selected parts if they are
//! stale; their cached meshes are rendered headless, orthographic, with the
//! camera fitted to them. Several views become one contact sheet with a
//! label per view (AG-MC-09). A picture can also be taken from the camera
//! of a photo (AG-MC-17), cut open by a section (AG-MC-18) and with the
//! walls thinner than a limit marked (AG-MC-19), or with the faces
//! coloured by how they print (AG-MC-28). The candidate poses of one part
//! become a contact sheet of cells numbered by rank (AG-MC-31).

mod sheet;
mod underlay;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use qoob3d_core::ShapeMesh;
use qoob3d_core::mesh::printing::{Finish, Printing};
use qoob3d_core::mesh::thickness::{Measure, ThinPlace, WORST_PLACES};
use qoob3d_core::project::PrintPose;
use serde_json::{Value, json};

use crate::headless_render::{self, Look, Shot, Underlay};
use qoob3d_project::RENDER_DETAILS;
use qoob3d_project::client::{Client, ProjectDir, START_TIMEOUT, service_command_from_env};
use qoob3d_project::printing::{Asked, Declared, Turns};
use qoob3d_project::scene::{self, Shown};

/// What to render.
#[derive(Debug, Clone)]
pub enum Scene {
    /// These parts (all if empty), built first if they are stale.
    Parts(Vec<String>),
    /// The shapes a throwaway script shows (AG-MC-12).
    Script(PathBuf),
}

/// The colour of walls thinner than the limit (#FF00C8): no part is
/// likely to declare it.
const THIN_COLOR: [u8; 3] = [0xFF, 0x00, 0xC8];

/// The colours of a picture of the print surfaces (AG-MC-28,
/// `docs/design/theme.md`): faces on the bed, shallow slopes with terraces,
/// faces that need support, and everything that prints clean.
const PRINT_COLORS: [(Finish, &str, [u8; 3]); 3] = [
    (Finish::Bed, "bed", [0x2F, 0x80, 0xED]),
    (Finish::Stepped, "stepped", [0xF2, 0xA9, 0x00]),
    (Finish::Overhang, "overhang", [0xE5, 0x48, 0x4D]),
];
const PRINT_CLEAN: [u8; 3] = [0xC8, 0xCC, 0xD0];

/// The longest side of an image; a picture may be larger if only a part
/// of it is rendered (AG-MC-30).
pub const MAX_SIDE: u32 = 8192;

/// How the scene is pictured.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    /// One shot as it is, several as a contact sheet.
    pub shots: Vec<Shot>,
    /// Size of one shot in pixels; with `look.crop` the size of the whole
    /// picture, of which the crop is rendered.
    pub size: [u32; 2],
    pub look: Look,
    /// Mark the walls thinner than this many mm (AG-MC-19).
    pub thin_mm: Option<f64>,
    /// Leave out this many mm beside every sharp edge when measuring the
    /// walls (AG-SC-40); 0 measures everything.
    pub thin_edge_mm: f64,
    /// Colour the faces by how they print with these settings (AG-MC-28).
    pub print: Option<Printing>,
    /// A photo under the picture and how much the model covers it
    /// (AG-MC-23); one shot only.
    pub underlay: Option<(PathBuf, f32)>,
    /// One cell per pose of the one part shown, coloured by how it prints
    /// in that pose (AG-MC-31).
    pub poses: Option<Vec<Turns>>,
}

/// Meshes are f32: more digits than a tenth of a micrometre are noise.
fn mm(v: f64) -> f64 {
    (v * 1e4).round() / 1e4
}

fn boxed(b: &qoob3d_core::Aabb) -> Value {
    json!({"min": b.min.map(|v| mm(f64::from(v))), "max": b.max.map(|v| mm(f64::from(v)))})
}

fn place(place: &ThinPlace) -> Value {
    json!({
        "thinnest_mm": mm(place.thinnest.0),
        "at": place.thinnest.1.map(mm),
        "area_mm2": mm(place.area_mm2),
        "bbox": boxed(&place.bounds),
    })
}

/// The walls of `shown` thinner than `min_mm`, marked in place; what was
/// found over all of them (area, thinnest wall, the box around the thin
/// places) and per part with a thin wall its worst places (AG-SC-40),
/// each mesh measured for itself.
fn mark_thin(shown: Vec<Shown>, min_mm: f64, measure: Measure) -> (Vec<ShapeMesh>, Value) {
    let mut area = 0.0;
    let mut thinnest: Option<(f64, [f64; 3])> = None;
    let mut bounds: Option<qoob3d_core::Aabb> = None;
    let mut parts = Vec::new();
    let marked = shown
        .into_iter()
        .map(|Shown { name, mesh }| {
            let thin = mesh.faces.thin_walls_with(min_mm, measure);
            area += thin.area_mm2;
            if let Some(found) = thin.thinnest
                && thinnest.is_none_or(|(least, _)| found.0 < least)
            {
                thinnest = Some(found);
            }
            if let Some(b) = thin.bounds {
                bounds = Some(bounds.map_or(b, |all| qoob3d_core::Aabb {
                    min: std::array::from_fn(|k| all.min[k].min(b.min[k])),
                    max: std::array::from_fn(|k| all.max[k].max(b.max[k])),
                }));
            }
            if !thin.places.is_empty() {
                parts.push(json!({
                    "part": name,
                    "area_mm2": mm(thin.area_mm2),
                    "thinnest_mm": thin.places.first().map(|worst| mm(worst.thinnest.0)),
                    "places": thin.places.len(),
                    "worst": thin.places.iter().take(WORST_PLACES).map(place).collect::<Vec<_>>(),
                }));
            }
            // On glass the marks would be hard to tell from what is behind.
            mesh.opaque().with_marked(&thin.triangles, THIN_COLOR)
        })
        .collect();
    let mut found = json!({
        "limit_mm": min_mm,
        "area_mm2": mm(area),
        "thinnest_mm": thinnest.map(|(wall, _)| mm(wall)),
        "thinnest_at": thinnest.map(|(_, at)| at.map(mm)),
        "bbox": bounds.as_ref().map(boxed),
        "color": hex(THIN_COLOR),
        "parts": parts,
    });
    if measure.edge_mm > 0.0 {
        found["edge_mm"] = json!(measure.edge_mm);
    }
    (marked, found)
}

fn hex(color: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2])
}

/// `color` on a face nobody sees: half way to the clean colour.
fn pale(color: [u8; 3]) -> [u8; 3] {
    std::array::from_fn(|k| ((u16::from(color[k]) + u16::from(PRINT_CLEAN[k])) / 2) as u8)
}

/// The meshes of `shown` coloured by how each face prints in the pose its
/// part declares, or in `rotate` (they stay where they are modelled), and
/// the report: settings, colours, the parts as `print_report` answers
/// them, warnings.
fn mark_print(
    shown: Vec<Shown>,
    declared: &HashMap<String, Declared>,
    printing: Printing,
    rotate: Option<Turns>,
) -> (Vec<ShapeMesh>, Value) {
    let asked = Asked { printing, rotate };
    let printed = qoob3d_project::printing::measure(&shown, declared, &asked);
    let marked = shown
        .into_iter()
        .zip(&printed)
        .map(|(shown, printed)| {
            let [r, g, b] = PRINT_CLEAN;
            let mut mesh = shown.mesh.tinted(Some([r, g, b, u8::MAX]));
            for (finish, _, color) in PRINT_COLORS {
                // Where a part says what is seen, the rest is pale.
                for seen in [true, false] {
                    let triangles: Vec<u32> = (0..printed.surfaces.finish.len())
                        .filter(|&t| printed.surfaces.finish[t] == finish)
                        .filter(|&t| printed.seen.as_ref().is_none_or(|s| s[t]) == seen)
                        .map(|t| t as u32)
                        .collect();
                    mesh = mesh.with_marked(&triangles, if seen { color } else { pale(color) });
                }
            }
            mesh
        })
        .collect();
    let mut colors = json!({"clean": hex(PRINT_CLEAN)});
    for (_, name, color) in PRINT_COLORS {
        colors[name] = json!(hex(color));
    }
    let found = json!({
        "settings": qoob3d_project::printing::settings(printing),
        "colors": colors,
        "parts": printed.iter().map(|part| part.report.clone()).collect::<Vec<_>>(),
        "warnings": qoob3d_project::printing::warnings(&printed),
    });
    (marked, found)
}

/// The contact sheet of `poses` of the one part in `shown` (AG-MC-31): in
/// every cell it lies on the bed in that pose, coloured by how it prints
/// there, seen from the one view of `picture`; the cells are labelled 1,
/// 2, … Returns the details: the views and the colours.
fn draw_poses(
    out: &Path,
    shown: Vec<Shown>,
    declared: &HashMap<String, Declared>,
    poses: &[Turns],
    picture: &Picture,
) -> anyhow::Result<Value> {
    let count = shown.len();
    let Ok([part]) = <[Shown; 1]>::try_from(shown) else {
        bail!("poses are drawn for one part, and {count} are shown: name one");
    };
    let [shot @ Shot::View(_)] = picture.shots[..] else {
        bail!("poses are drawn in one view");
    };
    if poses.is_empty() {
        bail!("no pose to draw");
    }
    let printing = picture.print.unwrap_or_default();
    let mut pixels = Vec::new();
    let mut views = Vec::new();
    let mut colors = Value::Null;
    for turns in poses {
        let (marked, found) =
            mark_print(vec![part.clone()], declared, printing, Some(turns.clone()));
        colors = found["colors"].clone();
        let marked: Vec<&ShapeMesh> = marked.iter().collect();
        let posed = PrintPose { rotate: turns.clone(), count: 1 }.apply_shapes(&marked);
        let scene = ShapeMesh::merge(&posed);
        for image in headless_render::render_shots(&scene, &[shot], picture.size, picture.look)? {
            pixels.push(image.rgba);
            views.push(image.details);
        }
    }
    let labels: Vec<String> = (1..=poses.len()).map(|rank| rank.to_string()).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let (sheet_size, sheet) = sheet::compose(&pixels, &labels, picture.size);
    headless_render::write_png(out, sheet_size, &sheet)
        .with_context(|| format!("writing {}", out.display()))?;
    println!("wrote {} (contact sheet of {} poses of {})", out.display(), poses.len(), part.name);
    Ok(json!({"views": views, "poses": {"part": part.name, "colors": colors}}))
}

/// Renders the scene of the project in `dir` into the PNG `out`: one shot
/// as it is, several as a contact sheet of cells of the picture's size.
/// The last line on stdout is [`RENDER_DETAILS`] and a JSON object: the
/// shots (`views`) and, if asked for, what is thin (`thin`) or how the
/// surfaces print (`print`).
///
/// # Errors
/// No project, no service, an unknown or failed part (named), a failed
/// script, nothing to render, or the render itself fails.
pub fn run(dir: &Path, out: &Path, scene: &Scene, picture: &Picture) -> anyhow::Result<()> {
    let [width, height] = picture.size;
    if let Some([x, y, w, h]) = picture.look.crop
        && (u64::from(x) + u64::from(w) > u64::from(width)
            || u64::from(y) + u64::from(h) > u64::from(height))
    {
        bail!("the crop {x},{y},{w},{h} does not lie in the picture of {width} x {height} pixels");
    }
    let image = picture.look.shown(picture.size);
    if image.iter().any(|side| *side > MAX_SIDE) {
        bail!(
            "the picture is {} x {} pixels, more than {MAX_SIDE} a side: render a part of it \
             with --crop",
            image[0],
            image[1]
        );
    }
    let project = ProjectDir::open(dir)?;
    let client = Client::connect(&project, &service_command_from_env(), START_TIMEOUT)?;
    let shown = match scene {
        Scene::Parts(parts) => scene::parts(&client, &project, parts)?,
        Scene::Script(file) => {
            let source = std::fs::read_to_string(file)
                .with_context(|| format!("reading {}", file.display()))?;
            scene::script(&client, &project, &source)?
        }
    };
    if let Some(poses) = &picture.poses {
        // The shapes of a script are no parts: nothing is declared.
        let declared = match scene {
            Scene::Parts(_) => qoob3d_project::printing::declared(&client)?,
            Scene::Script(_) => HashMap::new(),
        };
        let details = draw_poses(out, shown, &declared, poses, picture)?;
        println!("{RENDER_DETAILS}{details}");
        return Ok(());
    }
    let mut details = json!({});
    let meshes = match (picture.thin_mm, picture.print) {
        (Some(min_mm), _) => {
            let measure = Measure { edge_mm: picture.thin_edge_mm };
            let (marked, found) = mark_thin(shown, min_mm, measure);
            details["thin"] = found;
            marked
        }
        (None, Some(printing)) => {
            // The shapes of a script are no parts: nothing is declared.
            let declared = match scene {
                Scene::Parts(_) => qoob3d_project::printing::declared(&client)?,
                Scene::Script(_) => HashMap::new(),
            };
            let (marked, found) = mark_print(shown, &declared, printing, None);
            details["print"] = found;
            marked
        }
        (None, None) => shown.into_iter().map(|shown| shown.mesh).collect(),
    };
    let scene = ShapeMesh::merge(&meshes);
    let size = picture.size;
    if let [single] = picture.shots[..] {
        let underlay = match &picture.underlay {
            Some((photo, opacity)) => {
                let scratch = qoob3d_core::project::layout::data_dir(dir)
                    .join(qoob3d_core::project::layout::RUN_DIR);
                let rgba = underlay::load(photo, &scratch, size, picture.look.crop)
                    .with_context(|| format!("the underlay {}", photo.display()))?;
                Some(Underlay { rgba, opacity: *opacity })
            }
            None => None,
        };
        let shown =
            headless_render::run(out, single, size, &scene, picture.look, underlay.as_ref())?;
        details["views"] = json!([shown]);
    } else {
        if picture.underlay.is_some() || picture.look.plain {
            bail!("a contact sheet has no transparent background and no underlay: take one view");
        }
        let images = headless_render::render_shots(&scene, &picture.shots, size, picture.look)?;
        let labels: Vec<&str> = picture.shots.iter().map(Shot::name).collect();
        let pixels: Vec<Vec<u8>> = images.iter().map(|image| image.rgba.clone()).collect();
        let (sheet_size, sheet) = sheet::compose(&pixels, &labels, size);
        headless_render::write_png(out, sheet_size, &sheet)
            .with_context(|| format!("writing {}", out.display()))?;
        println!("wrote {} (contact sheet of {})", out.display(), labels.join(", "));
        details["views"] = images.into_iter().map(|image| image.details).collect();
    }
    println!("{RENDER_DETAILS}{details}");
    Ok(())
}
