//! The MCP tool `kit_report` (AG-KT-02): a kit of single-colour pieces as
//! a whole. A piece is what prints as one object: a part, or with
//! `multicolor` a host with the parts that print inside it (`print_with`),
//! measured together without the faces where they lie against each other
//! (`qoob3d_core::mesh::contact`). Per piece its colours, its bodies, how
//! its seen faces print in its declared pose, the rank of that pose among
//! the pose candidates, its plate; over the kit the totals two variants of
//! a split are compared by, and the problems by kind in the order they
//! cost, the worst first. Computed in this process like `print_report`,
//! with the slicer plan of the service and, if asked, its `/overlaps`.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::bail;
use qoob3d_core::TriMesh;
use qoob3d_core::contact::contacts;
use qoob3d_core::mesh::printing::{PrintSurfaces, Printing, Surface};
use qoob3d_core::project::poses::{Bed, Candidate, candidates};
use qoob3d_core::project::{PrintPose, color_text, parse_color};
use serde_json::{Value, json};

use super::printing::settings;
use crate::client::{Client, ProjectDir, START_TIMEOUT, service_command_from_env};
use crate::printing::poses::{self, option};
use crate::printing::{self, Declared};
use crate::scene;
use crate::service::slicer::{self, Plan};

mod problems;

use problems::{Kind, Problem};

/// Longest wait for `/overlaps`: its own budget is 15 minutes, the parts
/// may need building first.
const OVERLAPS_TIMEOUT: Duration = Duration::from_secs(3600);
/// Longest wait for the declarations of all files, and the margin of the
/// answer over it.
const DISCOVERY_WAIT: Duration = Duration::from_secs(60);
const MARGIN: Duration = Duration::from_secs(10);
/// A pose that costs this much less than the declared one is worth naming.
const BETTER_MM2: f64 = 1.0;
/// Faces of one object this close lie against each other, mm.
const CONTACT_MM: f64 = 0.05;
/// Filament slots of the printer's AMS unless asked: an AMS or AMS lite.
const SLOTS: u64 = 4;
/// Most slots: four units of four.
const MOST_SLOTS: u64 = 16;
/// Most names in one warning.
const NAMED: usize = 10;

fn rounded(value: f64) -> f64 {
    (value * 100.0).round() / 100.0 + 0.0
}

/// The arguments of a call, checked.
struct Request {
    kit: Option<String>,
    parts: Vec<String>,
    printing: Printing,
    printer: Option<String>,
    multicolor: bool,
    overlaps: bool,
    slots: usize,
}

fn flag(args: &Value, name: &str) -> Result<bool, String> {
    match &args[name] {
        Value::Null => Ok(false),
        Value::Bool(on) => Ok(*on),
        _ => Err(format!("{name} must be true or false")),
    }
}

impl Request {
    fn parse(args: &Value) -> Result<Self, String> {
        let kit = match &args["kit"] {
            Value::Null => None,
            Value::String(kit) if !kit.is_empty() => Some(kit.clone()),
            _ => return Err("kit must be the name of a kit (option kit of part)".to_owned()),
        };
        let parts: Vec<String> = match &args["parts"] {
            Value::Null => Vec::new(),
            Value::Array(names) => names
                .iter()
                .map(|n| n.as_str().map(str::to_owned).ok_or("parts must be part names"))
                .collect::<Result<_, _>>()?,
            _ => return Err("parts must be a list of part names".to_owned()),
        };
        if kit.is_some() && !parts.is_empty() {
            return Err("give kit or parts, not both".to_owned());
        }
        let printer = match &args["printer"] {
            Value::Null => None,
            Value::String(id) => Some(id.clone()),
            _ => return Err("printer must be a printer id, e.g. bambu-lab-p1s".to_owned()),
        };
        poses::printer(printer.as_deref())?;
        let slots = match &args["slots"] {
            Value::Null => SLOTS,
            given => given.as_u64().filter(|n| (1..=MOST_SLOTS).contains(n)).ok_or_else(|| {
                format!("slots must be the filament slots of the printer, 1 to {MOST_SLOTS}")
            })?,
        };
        Ok(Self {
            kit,
            parts,
            printing: settings(args)?,
            printer,
            multicolor: flag(args, "multicolor")?,
            overlaps: flag(args, "overlaps")?,
            slots: slots as usize,
        })
    }
}

/// `kit_report {kit?, parts?, printer?, layer_mm?, overhang_deg?, step_mm?,
/// multicolor?, overlaps?, slots?}`: `{kit, settings, printer, multicolor,
/// slots, totals, problems: [{kind, count, total?, unit?, worst, more}],
/// pieces: [..], overlaps?}` and warnings. The first error is one of the
/// arguments, the second of the project.
pub(super) fn report(
    project: &ProjectDir,
    args: &Value,
) -> Result<anyhow::Result<(Value, Vec<String>)>, String> {
    let request = Request::parse(args)?;
    Ok(measured(project, &request))
}

/// The parts of the request in build order: the parts of the kit, the
/// parts named, or all parts.
fn pieces(request: &Request, all: &[(String, Declared)]) -> anyhow::Result<Vec<String>> {
    if let Some(kit) = &request.kit {
        let found: Vec<String> = all
            .iter()
            .filter(|(_, d)| d.kits.iter().any(|k| k == kit))
            .map(|(name, _)| name.clone())
            .collect();
        if found.is_empty() {
            let mut kits: Vec<&str> =
                all.iter().flat_map(|(_, d)| d.kits.iter().map(String::as_str)).collect();
            kits.sort_unstable();
            kits.dedup();
            if kits.is_empty() {
                bail!("no part is in kit {kit:?}: no part declares the option kit");
            }
            bail!("no part is in kit {kit:?}; the kits are {}", kits.join(", "));
        }
        return Ok(found);
    }
    if request.parts.is_empty() {
        return Ok(all.iter().map(|(name, _)| name.clone()).collect());
    }
    for name in &request.parts {
        if !all.iter().any(|(n, _)| n == name) {
            bail!("no part {name} in the project");
        }
    }
    Ok(request.parts.clone())
}

/// One part of the kit with what it declares.
struct Part<'a> {
    slicer: &'a slicer::Part,
    /// Its seen triangles: those it declares, or all.
    seen: Vec<bool>,
    seen_declared: bool,
}

/// The seen triangles of a part and whether it declares them.
type Seen = (Vec<bool>, bool);

/// What prints as one object: `members` index the parts, the host first.
struct Piece {
    members: Vec<usize>,
    surfaces: PrintSurfaces,
    candidates: Vec<Candidate>,
    bodies: usize,
}

impl Piece {
    /// Its free surface in model coordinates with the seen mask: the
    /// meshes of its parts without the triangles that lie against another
    /// of them.
    fn skin(members: &[usize], parts: &[Part<'_>]) -> (TriMesh, Vec<bool>) {
        if let [one] = members {
            return (parts[*one].slicer.mesh.clone(), parts[*one].seen.clone());
        }
        let meshes: Vec<&TriMesh> = members.iter().map(|&i| &parts[i].slicer.mesh).collect();
        let against = contacts(&meshes, CONTACT_MM);
        let (mut skin, mut seen) = (TriMesh::default(), Vec::new());
        for ((mesh, inside), &i) in meshes.iter().zip(&against).zip(members) {
            let base = skin.positions.len() as u32;
            skin.positions.extend(&mesh.positions);
            skin.normals.extend(&mesh.normals);
            for (t, corners) in mesh.indices.as_chunks::<3>().0.iter().enumerate() {
                if !inside.get(t).copied().unwrap_or(false) {
                    skin.indices.extend(corners.iter().map(|c| c + base));
                    seen.push(parts[i].seen.get(t).copied().unwrap_or(true));
                }
            }
        }
        (skin, seen)
    }

    fn measure(members: Vec<usize>, parts: &[Part<'_>], asked: &Asked) -> Self {
        let host = &parts[members[0]].slicer;
        let (mut skin, seen) = Self::skin(&members, parts);
        let rotate = host.pose.as_ref().map(|p| p.rotate.clone()).unwrap_or_default();
        let current = PrintPose { rotate, count: 1 };
        on_bed(&mut skin, current.down(), asked.printing.layer_mm / 2.0);
        let surfaces = current.apply(&skin).print_surfaces(asked.printing, Some(&seen));
        let candidates = candidates(&skin, Some(&seen), &current, asked.printing, Some(&asked.bed));
        let bodies = host.mesh.bodies().iter().filter(|b| !b.is_void()).count();
        Self { members, surfaces, candidates, bodies }
    }

    /// What is seen of it.
    fn seen(&self) -> &Surface {
        self.surfaces.visible.as_ref().unwrap_or(&self.surfaces.surface)
    }

    /// The best pose and the current one with its rank, if the best is
    /// clearly better.
    fn better(&self) -> Option<(&Candidate, &Candidate, usize)> {
        let best = self.candidates.first()?;
        let now = self.candidates.iter().position(|c| c.current)?;
        let current = &self.candidates[now];
        let worse = !current.rejected.is_empty() || current.cost_mm2 - best.cost_mm2 >= BETTER_MM2;
        (now > 0 && best.rejected.is_empty() && worse).then_some((best, current, now))
    }
}

/// `skin` with every point less than `within` above the bed of the pose
/// whose `down` it is moved onto the bed. The slicer cuts the first layer
/// in its middle, so what lies lower prints on the bed: a guest that
/// reaches 0.03 mm below its host does not lift the host's bottom off it.
fn on_bed(skin: &mut TriMesh, down: [f64; 3], within: f64) {
    let depth = |p: &[f32; 3]| (0..3).map(|k| down[k] * f64::from(p[k])).sum::<f64>();
    let lowest = skin.positions.iter().map(depth).fold(f64::NEG_INFINITY, f64::max);
    for p in &mut skin.positions {
        let above = lowest - depth(p);
        if above > 0.0 && above < within {
            for k in 0..3 {
                p[k] += (down[k] * above) as f32;
            }
        }
    }
}

/// How to measure a piece.
struct Asked {
    printing: Printing,
    bed: Bed,
}

/// The parts of `names` with their meshes and declarations.
fn parts(
    client: &Client,
    project: &ProjectDir,
    names: &[String],
    declared: &HashMap<String, Declared>,
) -> anyhow::Result<(Vec<slicer::Part>, Vec<Seen>)> {
    Ok(scene::parts(client, project, names)?
        .into_iter()
        .map(|shown| {
            let own = declared.get(&shown.name);
            let mesh = shown.mesh.faces;
            let mask = own.and_then(|d| d.faces.mask(&mesh));
            let seen_declared = mask.is_some();
            let seen = mask.unwrap_or_else(|| vec![true; mesh.indices.len() / 3]);
            let slicer = slicer::Part {
                name: shown.name,
                pose: own.and_then(|d| d.pose.clone()),
                color: own.and_then(|d| d.color.as_deref()).and_then(parse_color),
                print_with: own.and_then(|d| d.print_with.clone()),
                mesh,
            };
            (slicer, (seen, seen_declared))
        })
        .unzip())
}

/// The pieces of the kit: with `multicolor` a host with its guests, else
/// every part on its own. A guest whose host is not in the kit is a piece
/// of its own.
fn grouped(parts: &[Part<'_>], multicolor: bool) -> Vec<Vec<usize>> {
    let host_of = |i: usize| -> Option<usize> {
        let host = parts[i].slicer.print_with.as_deref()?;
        multicolor.then(|| parts.iter().position(|p| p.slicer.name == host)).flatten()
    };
    (0..parts.len())
        .filter(|&i| host_of(i).is_none())
        .map(|host| {
            let mut members = vec![host];
            members.extend((0..parts.len()).filter(|&i| host_of(i) == Some(host)));
            members
        })
        .collect()
}

fn measured(project: &ProjectDir, request: &Request) -> anyhow::Result<(Value, Vec<String>)> {
    let client = Client::connect(project, &service_command_from_env(), START_TIMEOUT)?;
    settled(&client)?;
    let all = printing::declared_in_order(&client)?;
    let names = pieces(request, &all)?;
    let declared: HashMap<String, Declared> = all.into_iter().collect();
    let (laid, seen) = parts(&client, project, &names, &declared)?;
    let parts: Vec<Part<'_>> = laid
        .iter()
        .zip(seen)
        .map(|(slicer, (seen, seen_declared))| Part { slicer, seen, seen_declared })
        .collect();
    let (printer, bed) = poses::printer(request.printer.as_deref()).map_err(anyhow::Error::msg)?;
    let asked = Asked { printing: request.printing, bed };
    let pieces: Vec<Piece> = grouped(&parts, request.multicolor)
        .into_iter()
        .map(|members| Piece::measure(members, &parts, &asked))
        .collect();

    let mut warnings = Vec::new();
    let plan = plan(&laid, request.multicolor, printer, &mut warnings);
    let overlaps =
        if request.overlaps { Some(overlaps(&client, &names, &mut warnings)?) } else { None };
    let kit = Kit { request, parts: &parts, pieces: &pieces, plan: plan.as_ref() };
    warnings.extend(kit.warnings());
    let mut found = kit.problems();
    if let Some(overlaps) = &overlaps {
        found.extend(problems::overlapping(overlaps));
    }
    let mut result = json!({
        "kit": request.kit,
        "settings": printing::settings(request.printing),
        "printer": printer,
        "multicolor": request.multicolor,
        "slots": request.slots,
        "totals": kit.totals(overlaps.as_ref()),
        "problems": problems::by_kind(found),
        "pieces": pieces.iter().map(|piece| kit.piece(piece)).collect::<Vec<_>>(),
    });
    if let Some(found) = overlaps {
        result["overlaps"] = found;
    }
    Ok((result, warnings))
}

/// The plates of the slicer project; a warning instead if there are none.
fn plan(
    laid: &[slicer::Part],
    multicolor: bool,
    printer: &str,
    warnings: &mut Vec<String>,
) -> Option<Plan> {
    let why = match slicer::printer(Some(printer)) {
        Ok(slicer_printer) => match slicer::plan(laid, multicolor, &slicer_printer) {
            Ok(plan) => return Some(plan),
            Err(slicer::Refused::Request(why) | slicer::Refused::Io(why)) => why,
        },
        Err(why) => why,
    };
    warnings.push(format!("the plates are not counted: {why}"));
    None
}

/// Waits until the service knows the declarations of every file: `/status`
/// does not wait, and a kit is read from them.
fn settled(client: &Client) -> anyhow::Result<()> {
    let body = json!({"files": null, "wait_s": DISCOVERY_WAIT.as_secs()});
    let answer = client.call("POST", "/discover", Some(&body), DISCOVERY_WAIT + MARGIN)?;
    if answer["ok"] != json!(true) {
        bail!("{}", answer["error"]["message"].as_str().unwrap_or("discovery was refused"));
    }
    let open = answer["result"]["discovering"].as_array().map_or(0, Vec::len);
    if open > 0 {
        bail!("{open} file(s) are still read after {} s: call again", DISCOVERY_WAIT.as_secs());
    }
    Ok(())
}

/// `/overlaps` of the pieces: `{checked, overlaps: [{a, b, volume_mm3,
/// bbox}], touching: [..]}`; pairs that failed or were not reached become
/// a warning that names them.
fn overlaps(
    client: &Client,
    names: &[String],
    warnings: &mut Vec<String>,
) -> anyhow::Result<Value> {
    if names.len() < 2 {
        return Ok(json!({"checked": 0, "overlaps": [], "touching": []}));
    }
    let answer =
        client.call("POST", "/overlaps", Some(&json!({"parts": names})), OVERLAPS_TIMEOUT)?;
    if answer["ok"] != json!(true) {
        bail!("{}", answer["error"]["message"].as_str().unwrap_or("overlaps were refused"));
    }
    let found = &answer["result"];
    warnings.extend(problems::unchecked(found));
    Ok(json!({
        "checked": found["checked"],
        "overlaps": found["overlaps"],
        "touching": found["touching"],
    }))
}

/// `names` in a sentence: at most [`NAMED`], then how many more.
fn listed(names: &[&str]) -> String {
    let shown = names.iter().take(NAMED).copied().collect::<Vec<_>>().join(", ");
    match names.len().saturating_sub(NAMED) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// Everything one report reads.
struct Kit<'a> {
    request: &'a Request,
    parts: &'a [Part<'a>],
    pieces: &'a [Piece],
    plan: Option<&'a Plan>,
}

impl Kit<'_> {
    fn name(&self, index: usize) -> &str {
        &self.parts[index].slicer.name
    }

    /// How many times `piece` prints: the count of its host's pose.
    fn copies(&self, piece: &Piece) -> u32 {
        self.parts[piece.members[0]].slicer.pose.as_ref().map_or(1, |pose| pose.count)
    }

    /// The object of the plan the host of `piece` prints in.
    fn object(&self, piece: &Piece) -> Option<(&slicer::Posed, &qoob3d_core::project::Placement)> {
        let plan = self.plan?;
        let name = self.name(piece.members[0]);
        plan.objects
            .iter()
            .zip(&plan.placed)
            .find(|(o, _)| o.meshes.iter().any(|(part, _, _)| part == name))
    }

    /// The filaments of a piece with the parts in each, in slot order.
    fn filaments(&self, piece: &Piece) -> Vec<(String, Vec<&str>)> {
        let Some(plan) = self.plan else { return Vec::new() };
        let mut slots: Vec<(usize, Vec<&str>)> = Vec::new();
        for &i in &piece.members {
            let slot = plan.slots[i];
            match slots.iter_mut().find(|(s, _)| *s == slot) {
                Some((_, names)) => names.push(self.name(i)),
                None => slots.push((slot, vec![self.name(i)])),
            }
        }
        slots.sort_by_key(|(slot, _)| *slot);
        slots
            .into_iter()
            .map(|(slot, names)| (color_text(plan.filaments[slot - 1]), names))
            .collect()
    }

    fn piece(&self, piece: &Piece) -> Value {
        let host = &self.parts[piece.members[0]];
        let seen = piece.seen();
        let surfaces = &piece.surfaces;
        let mut entry = json!({
            "part": host.slicer.name,
            "color": host.slicer.color.map(color_text),
            "count": self.copies(piece),
            "bodies": piece.bodies,
            "seen_declared": host.seen_declared,
            "seen_overhang_mm2": rounded(seen.overhang),
            "seen_stepped_mm2": rounded(seen.stepped),
            "starts": surfaces.starts.len(),
            "height_mm": rounded(surfaces.height_mm),
            "layers": surfaces.layers,
        });
        if piece.members.len() > 1 {
            let guests: Vec<&str> = piece.members[1..].iter().map(|&i| self.name(i)).collect();
            entry["guests"] = json!(guests);
        } else if let Some(host) = &host.slicer.print_with {
            entry["print_with"] = json!(host);
            entry["prints_apart"] = json!(true);
        }
        if let Some((object, place)) = self.object(piece) {
            entry["filaments"] = json!(self.filaments(piece).len());
            entry["plate"] = json!(place.plate + 1);
            entry["fits"] = json!(place.fits);
            if let Some(deg) = object.turned {
                entry["turned_deg"] = json!(deg);
            }
        }
        if let Some(i) = piece.candidates.iter().position(|c| c.current) {
            let current = &piece.candidates[i];
            entry["pose"] = json!({
                "rank": i + 1,
                "of": piece.candidates.len(),
                "ok": current.rejected.is_empty(),
                "rejected": current.rejected.iter().map(|r| r.name()).collect::<Vec<_>>(),
                "cost_mm2": rounded(current.cost_mm2),
                "pose": option(&current.rotate),
            });
        }
        if let Some((best, _, _)) = piece.better() {
            entry["best"] =
                json!({"cost_mm2": rounded(best.cost_mm2), "pose": option(&best.rotate)});
        }
        entry
    }

    /// Pieces and colours without a plan of the plates: every piece with
    /// its copies, and the colours declared.
    fn unplanned(&self) -> (usize, usize, Value, usize) {
        let mut colours: Vec<Option<[u8; 4]>> = self.parts.iter().map(|p| p.slicer.color).collect();
        colours.sort_unstable();
        colours.dedup();
        let pieces = self.pieces.iter().map(|piece| self.copies(piece) as usize).sum();
        (pieces, colours.len(), Value::Null, 0)
    }

    fn totals(&self, overlaps: Option<&Value>) -> Value {
        // Every copy counts: two variants of a split are compared by this.
        let sum = |f: fn(&Surface) -> f64| -> f64 {
            self.pieces.iter().map(|p| f(p.seen()) * f64::from(self.copies(p))).sum()
        };
        let starts = |p: &Piece| p.surfaces.starts.len() * self.copies(p) as usize;
        let (pieces, colours, plates, multicolour) = self.plan.map_or_else(
            || self.unplanned(),
            |plan| {
                (
                    plan.objects.len(),
                    plan.filaments.len(),
                    json!(plan.plates()),
                    plan.objects.iter().filter(|o| filament_count(o) > 1).count(),
                )
            },
        );
        json!({
            "pieces": pieces,
            "colours": colours,
            "plates": plates,
            "multicolour_pieces": multicolour,
            "seen_overhang_mm2": rounded(sum(|s| s.overhang)),
            "seen_stepped_mm2": rounded(sum(|s| s.stepped)),
            "starts": self.pieces.iter().map(starts).sum::<usize>(),
            "overlaps": overlaps.map(|o| o["overlaps"].as_array().map_or(0, Vec::len)),
        })
    }

    /// One warning per kind of note, naming the parts.
    fn warnings(&self) -> Vec<String> {
        let mut all = Vec::new();
        let hosts = || self.pieces.iter().map(|p| &self.parts[p.members[0]]);
        let undeclared: Vec<&str> =
            hosts().filter(|p| !p.seen_declared).map(|p| p.slicer.name.as_str()).collect();
        if !undeclared.is_empty() {
            all.push(format!(
                "{} piece(s) declare no visible faces, so all their faces count as seen: {}",
                undeclared.len(),
                listed(&undeclared)
            ));
        }
        let split: Vec<String> = self
            .pieces
            .iter()
            .filter(|p| p.bodies > 1)
            .map(|p| format!("{} ({})", self.name(p.members[0]), p.bodies))
            .collect();
        if !split.is_empty() {
            let named: Vec<&str> = split.iter().map(String::as_str).collect();
            all.push(format!(
                "{} piece(s) are several separate bodies, each prints as a piece of its own \
                 (call bodies): {}",
                split.len(),
                listed(&named)
            ));
        }
        let apart: Vec<&str> = self
            .pieces
            .iter()
            .filter(|p| p.members.len() == 1)
            .map(|p| &self.parts[p.members[0]])
            .filter(|p| p.slicer.print_with.is_some())
            .map(|p| p.slicer.name.as_str())
            .collect();
        if !apart.is_empty() {
            all.push(format!(
                "{} part(s) declare print_with but print on their own without multicolor, \
                 where thin inlays rarely print well: report with multicolor, or model them as \
                 pieces: {}",
                apart.len(),
                listed(&apart)
            ));
        }
        if let Some(plan) = self.plan
            && plan.filaments.len() > self.request.slots
        {
            all.push(format!(
                "the kit needs {} filaments and the printer holds {}: swap spools between plates",
                plan.filaments.len(),
                self.request.slots
            ));
        }
        all
    }

    /// Every problem of the pieces, of every kind.
    fn problems(&self) -> Vec<Problem> {
        let mut all = Vec::new();
        for piece in self.pieces {
            let name = self.name(piece.members[0]);
            let filaments = self.filaments(piece);
            if filaments.len() > 1 {
                let named: Vec<String> = filaments
                    .iter()
                    .map(|(colour, parts)| format!("{colour} ({})", parts.join(", ")))
                    .collect();
                all.push(Problem::new(
                    Kind::FilamentChanges,
                    filaments.len() as f64,
                    format!(
                        "{name} prints in {} filaments: {}; the printer changes filament on \
                         every layer they share",
                        filaments.len(),
                        named.join(", ")
                    ),
                ));
            }
            all.extend(problems::of_piece(name, piece, self.copies(piece)));
        }
        if let Some(plan) = self.plan {
            all.extend(self.crowded(plan));
            let off = plan.objects.iter().zip(&plan.placed).filter(|(_, p)| !p.fits);
            for (object, _) in off {
                let [x, y] = object.footprint;
                all.push(Problem::new(
                    Kind::OffBed,
                    f64::from(x * y),
                    format!(
                        "{} ({x:.0} x {y:.0} mm) does not fit the bed at any turn about Z",
                        object.name
                    ),
                ));
            }
        }
        all
    }

    /// Plates that need more filaments than the printer holds.
    fn crowded(&self, plan: &Plan) -> Vec<Problem> {
        (0..plan.plates())
            .filter_map(|plate| {
                let mut used: Vec<usize> = plan
                    .objects
                    .iter()
                    .zip(&plan.placed)
                    .filter(|(_, p)| p.plate == plate)
                    .flat_map(|(o, _)| o.meshes.iter().map(|m| m.2))
                    .collect();
                used.sort_unstable();
                used.dedup();
                let colours: Vec<String> =
                    used.iter().map(|&slot| color_text(plan.filaments[slot - 1])).collect();
                (used.len() > self.request.slots).then(|| {
                    Problem::new(
                        Kind::AmsSlots,
                        used.len() as f64,
                        format!(
                            "plate {} needs {} filaments ({}), the printer holds {}",
                            plate + 1,
                            used.len(),
                            colours.join(", "),
                            self.request.slots
                        ),
                    )
                })
            })
            .collect()
    }
}

/// The filaments of an object of the plan.
fn filament_count(object: &slicer::Posed) -> usize {
    let mut slots: Vec<usize> = object.meshes.iter().map(|m| m.2).collect();
    slots.sort_unstable();
    slots.dedup();
    slots.len()
}

#[cfg(test)]
mod tests;
