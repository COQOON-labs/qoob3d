//! Project parts and target values in scripts (docs/requirements/agent.md
//! AG-PJ-02/03, §2.1, ADR-0053): `part("Name", #{ depends: [..] }, |deps| …)`
//! and `value("id")`. The part option `mirror` declares a second part, the
//! mirror image of the first (AG-PJ-08); `visible` and `hidden` say which
//! of its faces are seen (AG-PJ-09).
//!
//! [`PartMode`] decides what `part` does: build every part in order (plain
//! script runs), only record the declarations (discovery in a worker,
//! without OCCT, ADR-0055), or build exactly one part from the BREP files of its dependencies
//! (worker process).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

use rhai::{Array, Dynamic, Engine, FnPtr, Map, NativeCallContext};

use super::api::{Rr, mirrored, plane_normal, runtime};
use super::{RunOptions, RunOutput, Shape, read_brep};
use qoob3d_core::project::{FaceRule, Faces, PrintPose};

/// What `part(name, options, closure)` does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PartMode {
    /// Calls every closure in declaration order with the parts built before
    /// it as `deps` and shows the result under the part's name.
    #[default]
    All,
    /// Records name and dependencies only. No closure runs and the CAD API
    /// is not registered, so declaring never calls OCCT.
    Declare,
    /// Builds only the part `name`; `deps` maps each of its dependencies to
    /// a BREP file. Other declarations are skipped.
    One { name: String, deps: BTreeMap<String, PathBuf> },
}

/// A part as declared by `part(...)`.
#[derive(Debug, Clone, PartialEq)]
pub struct DeclaredPart {
    pub name: String,
    pub depends: Vec<String>,
    /// How it lies on the bed for printing (`pose` option, AG-PJ-06).
    pub print: Option<PrintPose>,
    /// Its colour as `#RRGGBB`, or `#RRGGBBAA` if it is translucent (`color`
    /// option, AG-PJ-07, AG-PJ-10): shown in pictures, a filament in a
    /// slicer project.
    pub color: Option<String>,
    /// The part it prints with as one multi-colour object (`print_with`
    /// option, AG-PJ-07).
    pub print_with: Option<String>,
    /// Which of its faces are seen (`visible` and `hidden` options,
    /// AG-PJ-09).
    pub faces: Faces,
    /// The kits it is a piece of (`kit` option, AG-KT-01).
    pub kits: Vec<String>,
}

pub(super) fn register(engine: &mut Engine, output: &Rc<RefCell<RunOutput>>, options: &RunOptions) {
    let values = options.values.clone();
    let read = Rc::clone(output);
    engine.register_fn("value", move |id: &str| -> Rr<Dynamic> {
        let Some(v) = values.get(id) else {
            return Err(runtime(format!("value: unknown value id {id:?} (values/*.toml)")));
        };
        read.borrow_mut().values_read.insert(id.to_owned(), v.clone());
        Ok(dynamic(v))
    });

    let mode = options.parts.clone();
    let declared = Rc::clone(output);
    engine.register_fn(
        "part",
        move |ctx: NativeCallContext, name: &str, opts: Map, build: FnPtr| -> Rr<()> {
            let depends = depends(name, &opts)?;
            let print = print_pose(name, &opts)?;
            let (color, print_with) = (color(name, &opts)?, print_with(name, &opts)?);
            let mirror = mirror(name, &opts)?;
            let original = DeclaredPart {
                name: name.to_owned(),
                depends: depends.clone(),
                print,
                color,
                print_with,
                faces: faces(&format!("part {name:?}"), &opts)?,
                kits: kits(name, &opts)?,
            };
            let counterpart = mirror.as_ref().map(|mirror| mirror.part(&original));
            declared.borrow_mut().parts.extend(std::iter::once(original).chain(counterpart));
            let deps = match (&mode, &mirror) {
                (PartMode::Declare, _) => return Ok(()),
                // The counterpart alone: the mirror image of the built
                // original, its closure does not run again.
                (PartMode::One { name: wanted, deps: files }, Some(mirror))
                    if *wanted == mirror.name =>
                {
                    let original = from_files(&mirror.name, &[name.to_owned()], files)?
                        .remove(name)
                        .and_then(Dynamic::try_cast::<Shape>)
                        .ok_or_else(|| runtime(format!("part {name:?} was not built")))?;
                    let shape = mirrored(&original, mirror.normal)?;
                    declared.borrow_mut().shapes.push((mirror.name.clone(), shape));
                    return Ok(());
                }
                (PartMode::One { name: wanted, .. }, _) if wanted != name => return Ok(()),
                (PartMode::One { deps: files, .. }, _) => from_files(name, &depends, files)?,
                (PartMode::All, _) => built_before(name, &depends, &declared.borrow())?,
            };
            let result: Dynamic = build.call_within_context(&ctx, (deps,))?;
            let shape = result.try_cast::<Shape>().ok_or_else(|| {
                runtime(format!("part {name:?}: the closure must return a shape"))
            })?;
            let counterpart = match (&mode, &mirror) {
                (PartMode::All, Some(mirror)) => {
                    Some((mirror.name.clone(), mirrored(&shape, mirror.normal)?))
                }
                _ => None,
            };
            let mut output = declared.borrow_mut();
            output.shapes.push((name.to_owned(), shape));
            output.shapes.extend(counterpart);
            Ok(())
        },
    );
}

/// `options.kit`: one kit name or an array of them (AG-KT-01).
fn kits(name: &str, options: &Map) -> Rr<Vec<String>> {
    let Some(value) = options.get("kit") else { return Ok(Vec::new()) };
    let invalid = || {
        runtime(format!(
            "part {name:?}: kit must be a kit name or an array of them, like \"Quinam\", got \
             {value}"
        ))
    };
    let names: Vec<Dynamic> = match value.read_lock::<Array>() {
        Some(list) => list.iter().cloned().collect(),
        None => vec![value.clone()],
    };
    let kits: Vec<String> = names
        .into_iter()
        .map(|kit| kit.into_string().ok().filter(|kit| !kit.is_empty()))
        .collect::<Option<_>>()
        .ok_or_else(invalid)?;
    if kits.is_empty() {
        return Err(invalid());
    }
    Ok(kits)
}

/// `options.depends` as part names (missing = none).
fn depends(name: &str, options: &Map) -> Rr<Vec<String>> {
    let Some(list) = options.get("depends") else { return Ok(Vec::new()) };
    let invalid = || runtime(format!("part {name:?}: depends must be an array of part names"));
    let list = list.read_lock::<Array>().ok_or_else(invalid)?;
    list.iter().map(|d| d.clone().into_string().map_err(|_| invalid())).collect()
}

/// Most copies of one part: the service copies the mesh once per piece when
/// it exports a kit or a slicer project, outside the limits of a worker.
const MAX_COPIES: i64 = 1000;

/// `options.pose`: `#{ rotate: ["x", 180], count: 2 }`, where `rotate` is
/// one `[axis, degrees]` or an array of them (applied in order) and both
/// keys are optional (AG-PJ-06).
fn print_pose(name: &str, options: &Map) -> Rr<Option<PrintPose>> {
    let Some(value) = options.get("pose") else { return Ok(None) };
    let error = |what: &str| runtime(format!("part {name:?}: pose {what}"));
    let Some(map) = value.read_lock::<Map>() else {
        return Err(error("must be a map like #{ rotate: [\"x\", 180], count: 2 }"));
    };
    if let Some(key) = map.keys().find(|k| !["rotate", "count"].contains(&k.as_str())) {
        return Err(error(&format!("has the unknown key {key:?}; known: rotate, count")));
    }
    let mut pose = PrintPose::default();
    if let Some(count) = map.get("count") {
        pose.count = count
            .as_int()
            .ok()
            .filter(|n| (1..=MAX_COPIES).contains(n))
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| {
                error(&format!("count must be a whole number from 1 to {MAX_COPIES}"))
            })?;
    }
    if let Some(rotate) = map.get("rotate") {
        pose.rotate = turns(&format!("part {name:?}: pose"), rotate)?;
    }
    Ok(Some(pose))
}

/// `rotate` of a pose: one `[axis, degrees]` or an array of them, applied
/// in order. `what` starts the error message.
pub(super) fn turns(what: &str, rotate: &Dynamic) -> Rr<Vec<([f64; 3], f64)>> {
    let invalid = || runtime(format!("{what} rotate must be [axis, degrees] or a list of them"));
    let list = rotate.read_lock::<Array>().ok_or_else(invalid)?;
    // One pair, or a list of pairs.
    let pairs: Vec<Dynamic> = if list.first().is_some_and(Dynamic::is_array) {
        list.to_vec()
    } else {
        vec![rotate.clone()]
    };
    let mut turns = Vec::new();
    for pair in pairs {
        let p = pair.read_lock::<Array>().filter(|p| p.len() == 2).ok_or_else(invalid)?;
        let deg = super::api::finite(&p[1], &format!("{what} rotate degrees"))?;
        turns.push((super::api::axis(&p[0])?, deg));
    }
    Ok(turns)
}

/// The options `visible` and `hidden` (AG-PJ-09): which faces are seen.
/// Each is `"all"`, one rule or an array of rules; a rule is
/// `#{ facing, within, box }` with at least `facing` or `box`. `what`
/// starts the error message.
pub(super) fn faces(what: &str, options: &Map) -> Rr<Faces> {
    let rules = |key: &str| -> Rr<Vec<FaceRule>> {
        let Some(value) = options.get(key) else { return Ok(Vec::new()) };
        let what = format!("{what}: {key}");
        if let Some(list) = value.read_lock::<Array>() {
            return list.iter().map(|rule| face_rule(&what, rule)).collect();
        }
        Ok(vec![face_rule(&what, value)?])
    };
    Ok(Faces { visible: rules("visible")?, hidden: rules("hidden")? })
}

fn face_rule(what: &str, value: &Dynamic) -> Rr<FaceRule> {
    let form = "must be \"all\" or rules like #{ facing: \"+z\", within: 45, box: [[x, y, z], \
                [x, y, z]] }";
    if value.clone().into_string().is_ok_and(|text| text == "all") {
        return Ok(FaceRule::all());
    }
    let Some(map) = value.read_lock::<Map>() else {
        return Err(runtime(format!("{what} {form}, got {value}")));
    };
    if let Some(key) = map.keys().find(|k| !["facing", "within", "box"].contains(&k.as_str())) {
        return Err(runtime(format!(
            "{what} has the unknown key {key:?}; known: facing, within, box"
        )));
    }
    let facing = map.get("facing").map(|v| direction(what, v)).transpose()?;
    let within_deg = match map.get("within") {
        Some(v) => super::api::finite(v, &format!("{what}: within"))?,
        None => FaceRule::WITHIN_DEG,
    };
    if !(within_deg > 0.0 && within_deg <= 180.0) {
        return Err(runtime(format!("{what}: within must be degrees from 0 to 180")));
    }
    if map.contains_key("within") && facing.is_none() {
        return Err(runtime(format!("{what}: within needs facing")));
    }
    let bounds = match map.get("box") {
        None => None,
        Some(v) => {
            let corners = v.read_lock::<Array>().filter(|a| a.len() == 2).ok_or_else(|| {
                runtime(format!("{what}: box must be two corners [[x, y, z], [x, y, z]]"))
            })?;
            let (a, b) = (
                super::api::point(&corners[0], &format!("{what}: box corner"))?,
                super::api::point(&corners[1], &format!("{what}: box corner"))?,
            );
            Some([std::array::from_fn(|k| a[k].min(b[k])), std::array::from_fn(|k| a[k].max(b[k]))])
        }
    };
    if facing.is_none() && bounds.is_none() {
        return Err(runtime(format!("{what} {form}: a rule needs facing or box")));
    }
    Ok(FaceRule { facing, within_deg, bounds })
}

/// A direction: `"+x"`, `"-x"`, `"x"` and so on, or a vector `[x, y, z]`.
fn direction(what: &str, value: &Dynamic) -> Rr<[f64; 3]> {
    let Ok(name) = value.clone().into_string() else {
        return super::api::axis(value);
    };
    let (sign, axis) = match name.strip_prefix('-') {
        Some(axis) => (-1.0, axis),
        None => (1.0, name.strip_prefix('+').unwrap_or(&name)),
    };
    let unit = match axis {
        "x" => [1.0, 0.0, 0.0],
        "y" => [0.0, 1.0, 0.0],
        "z" => [0.0, 0.0, 1.0],
        _ => {
            return Err(runtime(format!(
                "{what}: facing must be \"+x\", \"-x\", \"+y\", \"-y\", \"+z\", \"-z\" or \
                 [x, y, z], got {name:?}"
            )));
        }
    };
    // + 0.0: no negative zero in a declaration.
    Ok(unit.map(|c: f64| sign * c + 0.0))
}

/// `options.color`: `"#RRGGBB"`, `"#RRGGBBAA"` (a translucent material)
/// or a colour name, stored in upper case as `#RRGGBB`, and as `#RRGGBBAA`
/// when it is translucent (AG-PJ-07, AG-PJ-10).
fn color(name: &str, options: &Map) -> Rr<Option<String>> {
    let Some(value) = options.get("color") else { return Ok(None) };
    let text = value.clone().into_string().unwrap_or_default();
    match qoob3d_core::project::parse_color(&text) {
        Some([_, _, _, 0]) => Err(runtime(format!(
            "part {name:?}: color {value} has the opacity 00, nobody would see the part: the \
             last two digits go from 01 (almost clear) to FF (opaque)"
        ))),
        Some([r, g, b, u8::MAX]) => Ok(Some(format!("#{r:02X}{g:02X}{b:02X}"))),
        Some([r, g, b, a]) => Ok(Some(format!("#{r:02X}{g:02X}{b:02X}{a:02X}"))),
        None => {
            let names: Vec<&str> =
                qoob3d_core::project::COLOR_NAMES.iter().map(|(name, _)| *name).collect();
            Err(runtime(format!(
                "part {name:?}: color must be \"#RRGGBB\" (like \"#C0392B\"), \"#RRGGBBAA\" \
                 with an opacity for a translucent material (like \"#303A4280\") or one of {}, \
                 got {value}",
                names.join(", ")
            )))
        }
    }
}

/// `options.print_with`: the name of the part this one prints with as one
/// multi-colour object (AG-PJ-07). Whether that part exists is checked when
/// a kit is exported, because parts of other files are not known here.
fn print_with(name: &str, options: &Map) -> Rr<Option<String>> {
    let Some(value) = options.get("print_with") else { return Ok(None) };
    match value.clone().into_string() {
        Ok(host) if !host.is_empty() && host != name => Ok(Some(host)),
        _ => Err(runtime(format!(
            "part {name:?}: print_with must be the name of another part, got {value}"
        ))),
    }
}

/// The part option `mirror`: the counterpart of a part on the other side
/// of a plane through the origin (AG-PJ-08).
struct Mirror {
    /// Name of the counterpart.
    name: String,
    normal: [f64; 3],
}

impl Mirror {
    /// The counterpart of `original`: made from it alone, in its colour and
    /// with its host, lying on the bed as its mirror image. The mirror
    /// image of a turn by `a` about the axis `n` is the turn by `-a` about
    /// the mirrored axis.
    fn part(&self, original: &DeclaredPart) -> DeclaredPart {
        let n = self.normal;
        let across = |axis: [f64; 3]| -> [f64; 3] {
            let along = axis[0] * n[0] + axis[1] * n[1] + axis[2] * n[2];
            // + 0.0: no negative zero in a declaration.
            std::array::from_fn(|k| axis[k] - 2.0 * along * n[k] + 0.0)
        };
        let print = original.print.as_ref().map(|pose| PrintPose {
            rotate: pose.rotate.iter().map(|(axis, deg)| (across(*axis), -deg + 0.0)).collect(),
            count: pose.count,
        });
        DeclaredPart {
            name: self.name.clone(),
            depends: vec![original.name.clone()],
            print,
            color: original.color.clone(),
            print_with: original.print_with.clone(),
            faces: original.faces.mirrored(n),
            kits: original.kits.clone(),
        }
    }
}

/// `options.mirror`: a plane `"xy"`, `"xz"` or `"yz"`, or `#{ plane, name }`
/// with the name of the counterpart (default `<name>_mirror`).
fn mirror(name: &str, options: &Map) -> Rr<Option<Mirror>> {
    let Some(value) = options.get("mirror") else { return Ok(None) };
    let error = |what: &str| runtime(format!("part {name:?}: mirror {what}"));
    let planes = "must be \"xy\", \"xz\" or \"yz\", or #{ plane: \"xz\", name: \"Other\" }";
    let (plane, other) = if let Some(map) = value.read_lock::<Map>() {
        if let Some(key) = map.keys().find(|k| !["plane", "name"].contains(&k.as_str())) {
            return Err(error(&format!("has the unknown key {key:?}; known: plane, name")));
        }
        let plane = map.get("plane").and_then(|p| p.clone().into_string().ok());
        let other = match map.get("name") {
            None => None,
            Some(other) => match other.clone().into_string() {
                Ok(other) if !other.is_empty() && other != name => Some(other),
                _ => return Err(error("name must be another name than the part's")),
            },
        };
        (plane, other)
    } else {
        (value.clone().into_string().ok(), None)
    };
    let normal = plane.as_deref().and_then(plane_normal).ok_or_else(|| error(planes))?;
    Ok(Some(Mirror { name: other.unwrap_or_else(|| format!("{name}_mirror")), normal }))
}

/// `deps` from the BREP files the caller passed.
fn from_files(name: &str, depends: &[String], files: &BTreeMap<String, PathBuf>) -> Rr<Map> {
    let mut deps = Map::new();
    for d in depends {
        let Some(file) = files.get(d) else {
            return Err(runtime(format!("part {name:?}: dependency {d:?} was not built")));
        };
        let shape = read_brep(file).map_err(|e| runtime(format!("part {name:?}: {d:?}: {e}")))?;
        deps.insert(d.into(), Dynamic::from(shape));
    }
    Ok(deps)
}

/// `deps` from the parts this script built before `name`.
fn built_before(name: &str, depends: &[String], output: &RunOutput) -> Rr<Map> {
    let mut deps = Map::new();
    for d in depends {
        let Some((_, shape)) = output.shapes.iter().rev().find(|(n, _)| n == d) else {
            return Err(runtime(format!(
                "part {name:?}: dependency {d:?} must be declared before it"
            )));
        };
        deps.insert(d.into(), Dynamic::from(shape.clone()));
    }
    Ok(deps)
}

/// A TOML value (as JSON) as a script value.
pub(super) fn dynamic(v: &serde_json::Value) -> Dynamic {
    match v {
        serde_json::Value::Null => Dynamic::UNIT,
        serde_json::Value::Bool(b) => Dynamic::from_bool(*b),
        serde_json::Value::Number(n) => n
            .as_i64()
            .map_or_else(|| Dynamic::from_float(n.as_f64().unwrap_or(f64::NAN)), Dynamic::from_int),
        serde_json::Value::String(s) => Dynamic::from(s.clone()),
        serde_json::Value::Array(a) => Dynamic::from_array(a.iter().map(dynamic).collect()),
        serde_json::Value::Object(m) => {
            Dynamic::from_map(m.iter().map(|(k, v)| (k.into(), dynamic(v))).collect())
        }
    }
}
