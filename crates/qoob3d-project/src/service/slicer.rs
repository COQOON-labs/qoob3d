//! A kit as a slicer project (AG-SV-10, ADR-0034): the exported parts as
//! objects on the plates of a Bambu Studio project, each in the filament of
//! its colour. Two ways to print in colour:
//!
//! - one colour per plate (default): every part is an object of its own,
//!   and parts of different colours never share a plate, so no plate needs
//!   a filament change;
//! - multi-colour objects (`multicolor`): a part that declares `print_with`
//!   prints inside its host as one object with several filaments. A plate
//!   holds objects that need the same filaments, so only the plates of
//!   multi-colour objects change filaments.
//!
//! An object that has no room on the bed as it is posed is turned about Z
//! until it has (AG-SV-11); what fits only in the middle of the bed has its
//! plate for itself.

use std::path::Path;

use qoob3d_core::TriMesh;
use qoob3d_core::export::bambu::{self, PRESETS, Presets, Project, ProjectObject, ProjectPart};
use qoob3d_core::fs::write_atomic;
use qoob3d_core::printer::{DEFAULT_PRINTER_ID, PrinterProfile};
use qoob3d_core::project::{Lying, Placement, PrintPose, lying, plates};
use serde_json::{Value, json};

use super::mesh_detail;

/// The colour of parts that declare none: a light grey.
const UNDECLARED_COLOR: [u8; 4] = [0xC8, 0xC8, 0xC8, 0xFF];

/// One exported part with what it declares for printing.
pub(crate) struct Part {
    pub(crate) name: String,
    pub(crate) mesh: TriMesh,
    pub(crate) pose: Option<PrintPose>,
    /// sRGB and opacity; not opaque is a translucent filament (AG-SV-13).
    pub(crate) color: Option<[u8; 4]>,
    pub(crate) print_with: Option<String>,
}

/// Why a project was not written.
pub(crate) enum Refused {
    /// The request does not make a project; the message says why.
    Request(String),
    Io(String),
}

/// The printer a project is laid out for: bed, height and the names of
/// its presets in the slicer.
pub(crate) struct Printer {
    bed: [f32; 2],
    /// The zone at the bed's front left corner that must stay empty.
    corner: [f32; 2],
    height: f32,
    presets: &'static Presets,
}

/// The printer `id` (default: the default printer of the database). Only
/// printers whose presets are known can carry a project.
pub(crate) fn printer(id: Option<&str>) -> Result<Printer, String> {
    let id = id.unwrap_or(DEFAULT_PRINTER_ID);
    if let (Some(profile), Some(presets)) = (PrinterProfile::by_id(id), Presets::by_id(id)) {
        let corner = profile.corner_zone();
        Ok(Printer { bed: profile.size(), corner, height: profile.max_height_mm, presets })
    } else {
        let known: Vec<&str> = PRESETS.iter().map(|p| p.id).collect();
        Err(format!("no slicer project for printer {id:?}; known: {}", known.join(", ")))
    }
}

/// One object before it is placed: posed meshes with their filaments.
pub(crate) struct Posed {
    pub(crate) name: String,
    /// (part name, mesh, filament from 1)
    pub(crate) meshes: Vec<(String, TriMesh, usize)>,
    pub(crate) footprint: [f32; 2],
    /// Degrees it was turned about Z to lie on the bed (AG-SV-11).
    pub(crate) turned: Option<f64>,
    /// It fits only in the middle of a plate for itself.
    pub(crate) alone: bool,
}

/// A kit laid out on plates, before anything is written: the filament
/// slot of every part (from 1), the filament colours, and the objects with
/// their places. `kit_report` reads the plates from it (AG-KT-02).
pub(crate) struct Plan {
    pub(crate) slots: Vec<usize>,
    pub(crate) filaments: Vec<[u8; 4]>,
    pub(crate) objects: Vec<Posed>,
    pub(crate) placed: Vec<Placement>,
}

impl Plan {
    /// How many plates the objects take.
    pub(crate) fn plates(&self) -> usize {
        self.placed.iter().map(|p| p.plate + 1).max().unwrap_or(0)
    }
}

/// Lays `parts` out on the plates of `printer`, as [`export`] writes them.
pub(crate) fn plan(parts: &[Part], multicolor: bool, printer: &Printer) -> Result<Plan, Refused> {
    let bed = printer.bed;
    let mut filaments: Vec<[u8; 4]> = Vec::new();
    let slots: Vec<usize> = parts
        .iter()
        .map(|p| {
            let color = p.color.unwrap_or(UNDECLARED_COLOR);
            filaments.iter().position(|&c| c == color).unwrap_or_else(|| {
                filaments.push(color);
                filaments.len() - 1
            }) + 1
        })
        .collect();

    let objects =
        if multicolor { together(parts, &slots, printer)? } else { apart(parts, &slots, printer) };
    let sizes: Vec<[f32; 2]> = objects.iter().map(|o| o.footprint).collect();
    // A plate holds objects that need the same filaments: no plate changes
    // filaments more often than its objects ask for.
    let mut sets: Vec<Vec<usize>> = Vec::new();
    let groups: Vec<usize> = objects
        .iter()
        .map(|o| {
            let mut set: Vec<usize> = o.meshes.iter().map(|m| m.2).collect();
            set.sort_unstable();
            set.dedup();
            sets.iter().position(|s| *s == set).unwrap_or_else(|| {
                sets.push(set);
                sets.len() - 1
            })
        })
        .collect();
    let alone: Vec<bool> = objects.iter().map(|o| o.alone).collect();
    let placed = plates(&sizes, &groups, &alone, bed, printer.corner);
    Ok(Plan { slots, filaments, objects, placed })
}

/// Writes `parts` as a Bambu Studio project to `out`; what the file holds.
pub(super) fn export(
    parts: &[Part],
    multicolor: bool,
    printer: &Printer,
    out: &Path,
) -> Result<Value, Refused> {
    let bed = printer.bed;
    let Plan { slots, filaments, objects, placed } = plan(parts, multicolor, printer)?;
    let project = Project {
        objects: objects
            .iter()
            .zip(&placed)
            .map(|(o, place)| ProjectObject {
                name: o.name.clone(),
                parts: o
                    .meshes
                    .iter()
                    .map(|(name, mesh, filament)| ProjectPart {
                        name: name.clone(),
                        mesh,
                        filament: *filament,
                    })
                    .collect(),
                plate: place.plate,
                centre: place.centre,
            })
            .collect(),
        filaments: filaments.clone(),
        bed,
        height: printer.height,
        presets: printer.presets,
    };
    write_atomic(out, &bambu::bambu_project(&project))
        .map_err(|e| Refused::Io(format!("{}: {e}", out.display())))?;

    let kit =
        Kit { parts, slots: &slots, filaments: &filaments, objects: &objects, placed: &placed };
    Ok(report(&kit, multicolor, printer, out))
}

/// A kit laid out on plates: the parts with their filament slots, the
/// filament colours, and the objects with their places.
struct Kit<'a> {
    parts: &'a [Part],
    slots: &'a [usize],
    filaments: &'a [[u8; 4]],
    objects: &'a [Posed],
    placed: &'a [Placement],
}

/// What the project holds: filaments, plates, objects and warnings.
fn report(kit: &Kit<'_>, multicolor: bool, printer: &Printer, out: &Path) -> Value {
    let Kit { parts, slots, filaments, objects, placed } = *kit;
    let bed = printer.bed;
    let plate_count = placed.iter().map(|p| p.plate + 1).max().unwrap_or(1);
    let mut warnings = Vec::new();
    let details: Vec<Value> = objects
        .iter()
        .zip(placed)
        .map(|(o, place)| {
            let meshes: Vec<Value> = o
                .meshes
                .iter()
                .map(|(name, mesh, filament)| {
                    let mut d = mesh_detail(mesh);
                    d["part"] = json!(name);
                    d["filament"] = json!(filament);
                    d
                })
                .collect();
            if !place.fits {
                warnings.push(no_room(o, printer));
            }
            let mut detail = json!({
                "object": o.name,
                "plate": place.plate + 1,
                "size": o.footprint,
                "fits": place.fits,
                "watertight": meshes.iter().all(|m| m["watertight"] == json!(true)),
                "parts": meshes,
            });
            if let Some(deg) = o.turned {
                detail["turned_deg"] = json!(deg);
            }
            detail
        })
        .collect();
    let plate_list: Vec<Value> = (0..plate_count)
        .map(|plate| {
            let on_plate = || objects.iter().zip(placed).filter(move |(_, p)| p.plate == plate);
            let mut used: Vec<usize> =
                on_plate().flat_map(|(o, _)| o.meshes.iter().map(|m| m.2)).collect();
            used.sort_unstable();
            used.dedup();
            json!({
                "plate": plate + 1,
                "filaments": used,
                "objects": on_plate().map(|(o, _)| o.name.as_str()).collect::<Vec<_>>(),
            })
        })
        .collect();
    let filament_list: Vec<Value> = filaments
        .iter()
        .enumerate()
        .map(|(i, c)| {
            json!({
                "filament": i + 1,
                "color": qoob3d_core::project::color_text(*c),
                "translucent": c[3] != u8::MAX,
                "preset": printer.presets.filament_for(*c),
                "parts": parts
                    .iter()
                    .zip(slots)
                    .filter(|(_, slot)| **slot == i + 1)
                    .map(|(p, _)| p.name.as_str())
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    if parts.iter().any(|p| p.color.is_none()) {
        warnings.push("parts without color print in a light grey filament".to_owned());
    }
    warnings.extend(translucent_warning(filaments, printer));
    json!({
        "file": out.file_name().map(|f| f.to_string_lossy().into_owned()),
        "slicer": "Bambu Studio",
        "multicolor": multicolor,
        "printer": printer.presets.id,
        "presets": {
            "printer": printer.presets.printer_name(),
            "process": printer.presets.process_name(),
            "filament": printer.presets.filament_name(),
        },
        "bed": bed,
        "filaments": filament_list,
        "plates": plate_list,
        "objects": details,
        "warnings": warnings,
    })
}

/// The warning about an object that fits at no turn.
fn no_room(object: &Posed, printer: &Printer) -> String {
    let ([x, y], bed, corner) = (object.footprint, printer.bed, printer.corner);
    let why = if x > bed[0] || y > bed[1] || corner == [0.0; 2] {
        format!("is larger than the bed of {:.0} x {:.0} mm", bed[0], bed[1])
    } else {
        format!(
            "has no room on the bed of {:.0} x {:.0} mm beside the {:.0} x {:.0} mm that stay \
             empty at its front left corner",
            bed[0], bed[1], corner[0], corner[1]
        )
    };
    format!("{} ({x:.0} x {y:.0} mm) {why} and fits at no turn about Z", object.name)
}

/// The warning about the translucent ones of `filaments` (AG-SV-13): which
/// material is translucent, the colour does not say.
fn translucent_warning(filaments: &[[u8; 4]], printer: &Printer) -> Option<String> {
    let clear: Vec<String> = filaments
        .iter()
        .enumerate()
        .filter(|(_, c)| c[3] != u8::MAX)
        .map(|(i, c)| format!("{} ({})", i + 1, qoob3d_core::project::color_text(*c)))
        .collect();
    (!clear.is_empty()).then(|| {
        format!(
            "filament {} is translucent and named as {}: choose the material you print it in \
             (PETG, another PLA) in the slicer; how clear it gets depends on walls, infill and \
             layer height, not on the opacity of the colour",
            clear.join(", "),
            printer.presets.translucent_name()
        )
    })
}

fn footprint(meshes: &[TriMesh]) -> [f32; 2] {
    let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for b in meshes.iter().filter_map(TriMesh::bounds) {
        for k in 0..2 {
            lo[k] = lo[k].min(b.min[k]);
            hi[k] = hi[k].max(b.max[k]);
        }
    }
    if lo[0] > hi[0] { [0.0; 2] } else { [hi[0] - lo[0], hi[1] - lo[1]] }
}

fn copies(name: &str, count: u32) -> impl Iterator<Item = String> + '_ {
    (1..=count).map(move |i| if count > 1 { format!("{name} {i}") } else { name.to_owned() })
}

/// The posed meshes of one object as they lie on the bed, their footprint
/// and how they lie (AG-SV-11). What fits at no turn stays as it is posed.
fn laid(meshes: Vec<TriMesh>, printer: &Printer) -> (Vec<TriMesh>, [f32; 2], Lying) {
    let size = footprint(&meshes);
    let all: Vec<&TriMesh> = meshes.iter().collect();
    let as_posed = Lying { turned: None, alone: false };
    let lies = lying(&all, size, printer.bed, printer.corner).unwrap_or(as_posed);
    let Some(deg) = lies.turned else {
        return (meshes, size, lies);
    };
    let turned = PrintPose { rotate: vec![([0.0, 0.0, 1.0], deg)], count: 1 }.apply_all(&all);
    // In a row a quarter turn swaps the sides, without the noise of the turn.
    let size = if lies.alone { footprint(&turned) } else { [size[1], size[0]] };
    (turned, size, lies)
}

/// Every part an object of its own, in its own pose.
fn apart(parts: &[Part], slots: &[usize], printer: &Printer) -> Vec<Posed> {
    parts
        .iter()
        .zip(slots)
        .flat_map(|(part, &slot)| {
            let pose = part.pose.clone().unwrap_or_default();
            let (mut meshes, footprint, lies) = laid(vec![pose.apply(&part.mesh)], printer);
            let mesh = meshes.pop().unwrap_or_default();
            copies(&part.name, pose.count)
                .map(move |name| Posed {
                    name,
                    meshes: vec![(part.name.clone(), mesh.clone(), slot)],
                    footprint,
                    turned: lies.turned,
                    alone: lies.alone,
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Parts with `print_with` inside their host, posed with it.
fn together(parts: &[Part], slots: &[usize], printer: &Printer) -> Result<Vec<Posed>, Refused> {
    for part in parts {
        let Some(host) = &part.print_with else { continue };
        let refuse = |why: &str| {
            Err(Refused::Request(format!("{} prints with {host}, which {why}", part.name)))
        };
        match parts.iter().find(|p| p.name == *host) {
            None => return refuse("is not among the exported parts"),
            Some(h) if h.print_with.is_some() => return refuse("prints with another part itself"),
            Some(_) => {}
        }
    }
    Ok(parts
        .iter()
        .zip(slots)
        .filter(|(part, _)| part.print_with.is_none())
        .flat_map(|(host, &slot)| {
            let guests: Vec<(&Part, usize)> = parts
                .iter()
                .zip(slots)
                .filter(|(p, _)| p.print_with.as_deref() == Some(host.name.as_str()))
                .map(|(p, &s)| (p, s))
                .collect();
            let pose = host.pose.clone().unwrap_or_default();
            let mut together: Vec<&TriMesh> = vec![&host.mesh];
            together.extend(guests.iter().map(|(p, _)| &p.mesh));
            let (posed, footprint, lies) = laid(pose.apply_all(&together), printer);
            let names = std::iter::once((host.name.clone(), slot))
                .chain(guests.iter().map(|(p, s)| (p.name.clone(), *s)));
            let meshes: Vec<(String, TriMesh, usize)> =
                names.zip(posed).map(|((name, slot), mesh)| (name, mesh, slot)).collect();
            copies(&host.name, pose.count)
                .map(|name| Posed {
                    name,
                    meshes: meshes.clone(),
                    footprint,
                    turned: lies.turned,
                    alone: lies.alone,
                })
                .collect::<Vec<_>>()
        })
        .collect())
}
