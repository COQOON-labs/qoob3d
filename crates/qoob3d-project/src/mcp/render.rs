//! The tool `render` (AG-MC-04): `qoob3d render-project` in a child process,
//! so neither the renderer's output nor a GPU failure reaches the protocol
//! on stdout. The PNG lands in `out/renders/` and comes back as an image;
//! several views come back as one contact sheet (AG-MC-09). Instead of a
//! view the picture can be taken by the camera of a photo (AG-MC-17); a
//! section cuts the bodies open (AG-MC-18) and `thin_mm` marks walls that
//! are too thin to print (AG-MC-19). A picture can do without the bed and
//! its grid on a transparent background or show the edges only (AG-MC-22),
//! and lie over a photo of the project (AG-MC-23). `print_surfaces` colours
//! the faces by how they print (AG-MC-28).

use std::ops::RangeInclusive;
use std::path::Path;
use std::process::{Command, Stdio};

use qoob3d_core::mesh::printing::Printing;
use qoob3d_core::project::layout;
use serde_json::{Value, json};

use super::camera::Camera;
use super::files;
use crate::printing;

/// The view table (ADR-0006, +Z up): `(view, direction the camera looks
/// along, axis that is up in the image)`. The same table is in `guide.md`.
const VIEWS: [(&str, &str, &str); 7] = [
    ("iso", "-X +Y -Z (from the front right top corner)", "+Z"),
    ("front", "+Y", "+Z"),
    ("back", "-Y", "+Z"),
    ("left", "+X", "+Z"),
    ("right", "-X", "+Z"),
    ("top", "-Z", "+Y"),
    ("bottom", "+Z", "-Y"),
];
/// Views of a contact sheet (AG-MC-09).
const SHEET_VIEWS: std::ops::RangeInclusive<usize> = 2..=6;
/// Default image size (AG-RD-01).
const SIZE: [u64; 2] = [1024, 768];
/// Sides of an image.
pub(super) const SIDES: RangeInclusive<u64> = 16..=8192;
/// Sides of a picture of which only a part is rendered (AG-MC-30).
const CROPPED_SIDES: RangeInclusive<u64> = 16..=32768;
/// The colour of the edges in an edges-only picture (theme `OUTLINE`).
const EDGE_COLOR: &str = "#FFE600";
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding (RFC 4648 §4).
fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| (n << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            let index = (n >> (18 - 6 * i)) & 63;
            out.push(if i <= chunk.len() { char::from(ALPHABET[index as usize]) } else { '=' });
        }
    }
    out
}

/// A row of [`VIEWS`].
type View = (&'static str, &'static str, &'static str);

/// The row of the view `name`.
fn known(name: &str) -> Result<&'static View, String> {
    let names: Vec<&str> = VIEWS.iter().map(|v| v.0).collect();
    VIEWS
        .iter()
        .find(|v| v.0 == name)
        .ok_or_else(|| format!("unknown view {name:?}: use one of {}", names.join(", ")))
}

/// The name of one view: `value`, or `default` without it.
pub(super) fn view(value: &Value, default: &str) -> Result<&'static str, String> {
    match value {
        Value::Null => known(default).map(|v| v.0),
        Value::String(name) => known(name).map(|v| v.0),
        _ => Err("view must be the name of a view, e.g. \"iso\"".to_owned()),
    }
}

/// The views asked for: `views` (a contact sheet) or the single `view`,
/// `default` without both.
fn views(args: &Value, default: &str) -> Result<Vec<&'static View>, String> {
    let sheet = match &args["views"] {
        Value::Null => return Ok(vec![known(args["view"].as_str().unwrap_or(default))?]),
        Value::Array(names) => names,
        _ => return Err("views must be an array of view names".to_owned()),
    };
    if !SHEET_VIEWS.contains(&sheet.len()) {
        return Err(format!(
            "views takes 2 to 6 views, got {}; for one view use `view`",
            sheet.len()
        ));
    }
    sheet
        .iter()
        .map(|name| known(name.as_str().ok_or("views must be an array of view names")?))
        .collect()
}

/// `value` as a point `[x, y, z]`.
pub(super) fn point(value: &Value, what: &str) -> Result<[f64; 3], String> {
    value
        .as_array()
        .and_then(|a| a.iter().map(Value::as_f64).collect::<Option<Vec<_>>>())
        .and_then(|numbers| <[f64; 3]>::try_from(numbers).ok())
        .ok_or_else(|| format!("{what} must be [x, y, z] in mm"))
}

/// What `tool` shows: the `parts` (all if empty) or the shapes of the
/// throwaway script `source`.
pub(super) fn shown(args: &Value, tool: &str) -> Result<(Vec<String>, Option<String>), String> {
    let parts: Vec<String> = match &args["parts"] {
        Value::Null => Vec::new(),
        Value::Array(names) => names
            .iter()
            .map(|n| n.as_str().map(str::to_owned).ok_or("parts must be an array of part names"))
            .collect::<Result<_, _>>()?,
        _ => return Err("parts must be an array of part names".to_owned()),
    };
    let source = match &args["source"] {
        Value::Null => None,
        Value::String(_) if !parts.is_empty() => {
            return Err(format!("{tool} takes parts or source, not both"));
        }
        Value::String(s) => Some(s.clone()),
        _ => return Err("source must be a Rhai script".to_owned()),
    };
    Ok((parts, source))
}

/// `value` as a number in `range`, `None` if it is not given.
pub(super) fn number(
    value: &Value,
    what: &str,
    range: RangeInclusive<f64>,
) -> Result<Option<f64>, String> {
    if value.is_null() {
        return Ok(None);
    }
    value.as_f64().filter(|n| range.contains(n)).map(Some).ok_or_else(|| {
        format!("{what} must be a number between {} and {}", range.start(), range.end())
    })
}

/// `value` as an object with no other keys than `keys`, `None` if it is
/// not given: a misspelt key must not silently mean its default.
pub(super) fn object<'a>(
    value: &'a Value,
    what: &str,
    keys: &[&str],
) -> Result<Option<&'a serde_json::Map<String, Value>>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let object = value
        .as_object()
        .ok_or_else(|| format!("{what} must be an object with {}", keys.join(", ")))?;
    match object.keys().find(|key| !keys.contains(&key.as_str())) {
        Some(unknown) => Err(format!("{what} has no {unknown:?}: it takes {}", keys.join(", "))),
        None => Ok(Some(object)),
    }
}

/// The planes of a section and the view that looks at each cut.
const SECTIONS: [(&str, &str); 3] = [("yz", "right"), ("xz", "front"), ("xy", "top")];

/// `(plane, offset, view that looks at the cut)` from `section: {plane,
/// offset}` (AG-MC-18).
fn section(args: &Value) -> Result<Option<(&'static str, f64, &'static str)>, String> {
    let Some(section) = object(&args["section"], "section", &["plane", "offset"])? else {
        return Ok(None);
    };
    let plane = section.get("plane").and_then(Value::as_str).unwrap_or_default();
    let Some((plane, view)) = SECTIONS.iter().find(|(name, _)| *name == plane) else {
        return Err("section.plane must be \"xy\", \"xz\" or \"yz\"".to_owned());
    };
    let offset = section.get("offset").unwrap_or(&Value::Null);
    let offset = number(offset, "section.offset", -1e6..=1e6)?
        .ok_or("section.offset must be a number: where the plane is on its normal, in mm")?;
    Ok(Some((plane, offset, view)))
}

/// Longest file name of a render before the part list is replaced by its
/// hash (finding 3.2: 17 part names exceeded the file system's limit).
const MAX_NAME: usize = 96;

/// `--region` from `region: {min: [x, y, z], max: [x, y, z]}`.
fn region(args: &Value) -> Result<Option<String>, String> {
    let region = &args["region"];
    if region.is_null() {
        return Ok(None);
    }
    let (min, max) = (point(&region["min"], "region.min")?, point(&region["max"], "region.max")?);
    if !(min[0] < max[0] && min[1] < max[1] && min[2] <= max[2]) {
        return Err("region: min must be below max in x and y, not above it in z".to_owned());
    }
    let all: Vec<String> = min.iter().chain(&max).map(f64::to_string).collect();
    Ok(Some(all.join(",")))
}

/// The file name of a render: the views and parts, or a hash of them when
/// that would be too long.
pub(super) fn file_name(views: &[&str], parts: &[String]) -> String {
    let safe = |name: &str| -> String {
        name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
    };
    let plain: Vec<String> =
        views.iter().map(|v| (*v).to_owned()).chain(parts.iter().map(|p| safe(p))).collect();
    let name = plain.join("-");
    if name.len() <= MAX_NAME {
        return name;
    }
    format!("{}-{}-parts-{:016x}", views.join("-"), parts.len(), fnv(&name))
}

/// FNV-1a: stable across runs, unlike the std hasher.
pub(super) fn fnv(text: &str) -> u64 {
    text.bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// `key` of `args` as one of `choices`, the first without it.
fn choice(args: &Value, key: &str, choices: [&'static str; 2]) -> Result<&'static str, String> {
    match &args[key] {
        Value::Null => Ok(choices[0]),
        value => choices
            .into_iter()
            .find(|choice| value.as_str() == Some(choice))
            .ok_or_else(|| format!("{key} must be {:?} or {:?}", choices[0], choices[1])),
    }
}

/// The size of the image: `width` and `height`, or what the aspect ratio
/// `ratio` of a photo makes of one of them (of 1024 for its longer side
/// without both). Both given must have that ratio within a pixel. A side
/// lies in `sides`.
pub(super) fn image_size(
    args: &Value,
    ratio: Option<[f64; 2]>,
    sides: &RangeInclusive<u64>,
) -> Result<[u64; 2], String> {
    let side = |key: &str| match &args[key] {
        Value::Null => Ok(None),
        v => v.as_u64().filter(|n| sides.contains(n)).map(Some).ok_or_else(|| {
            format!("{key} must be an integer between {} and {}", sides.start(), sides.end())
        }),
    };
    let (width, height) = (side("width")?, side("height")?);
    let Some([w, h]) = ratio else {
        return Ok([width.unwrap_or(SIZE[0]), height.unwrap_or(SIZE[1])]);
    };
    let scaled = |side: u64, from: f64, to: f64| {
        ((side as f64 * to / from).round() as u64).clamp(*sides.start(), *sides.end())
    };
    match (width, height) {
        (Some(width), Some(height)) if scaled(width, w, h).abs_diff(height) <= 1 => {
            Ok([width, height])
        }
        (Some(width), Some(height)) => Err(format!(
            "width {width} and height {height} do not have the aspect ratio of the photo              ({w} x {h}): with this width the height is {}",
            scaled(width, w, h)
        )),
        (Some(width), None) => Ok([width, scaled(width, w, h)]),
        (None, Some(height)) => Ok([scaled(height, h, w), height]),
        (None, None) if w >= h => Ok([SIZE[0], scaled(SIZE[0], w, h)]),
        (None, None) => Ok([scaled(SIZE[0], h, w), SIZE[0]]),
    }
}

/// `crop: {x, y, width, height}` (AG-MC-30): the part of a camera's
/// picture to render, in pixels of that picture from its top left corner.
fn crop(args: &Value, camera: bool) -> Result<Option<[u64; 4]>, String> {
    const KEYS: [&str; 4] = ["x", "y", "width", "height"];
    let Some(crop) = object(&args["crop"], "crop", &KEYS)? else { return Ok(None) };
    if !camera {
        return Err(
            "crop is a part of a photo camera's picture: give camera, or frame a view with region"
                .to_owned(),
        );
    }
    let mut sides = [0; 4];
    for (side, key) in sides.iter_mut().zip(KEYS) {
        let least = if key.len() == 1 { 0 } else { *SIDES.start() };
        *side = crop
            .get(key)
            .and_then(Value::as_u64)
            .filter(|n| (least..=*CROPPED_SIDES.end()).contains(n))
            .ok_or_else(|| {
                format!(
                    "crop.{key} must be an integer of at least {least}: crop is {{x, y, width, \
                     height}} in pixels of the picture"
                )
            })?;
    }
    if let Some(key) = KEYS[2..]
        .iter()
        .zip(&sides[2..])
        .find_map(|(key, side)| (side > SIDES.end()).then_some(key))
    {
        return Err(format!("crop.{key} must be at most {}: the image is the crop", SIDES.end()));
    }
    Ok(Some(sides))
}

/// A photo under the picture: its project path, its file, and how much
/// the model covers it.
struct Underlay {
    relative: String,
    file: std::path::PathBuf,
    opacity: Option<f64>,
    /// As displayed, pixels.
    size: [f64; 2],
}

impl Underlay {
    /// `underlay` and `opacity` of `args` for the project in `dir`.
    fn parse(dir: &Path, args: &Value) -> Result<Option<Self>, String> {
        let opacity = number(&args["opacity"], "opacity", 0.0..=1.0)?;
        let relative = match &args["underlay"] {
            Value::Null if opacity.is_some() => {
                return Err("opacity is how much the model covers an underlay: give one".into());
            }
            Value::Null => return Ok(None),
            Value::String(path) => path.clone(),
            _ => return Err("underlay must be the project path of a photo".to_owned()),
        };
        let file = files::photo(dir, &relative)?;
        let failed = |e: &dyn std::fmt::Display| format!("{relative:?}: {e}");
        let mut opened = std::fs::File::open(&file).map_err(|e| failed(&e))?;
        let len = opened.metadata().map_err(|e| failed(&e))?.len();
        let photo = qoob3d_core::photo::read(&mut opened, len).map_err(|e| failed(&e))?;
        Ok(Some(Self { relative, file, opacity, size: photo.size.map(f64::from) }))
    }
}

/// What a call of `render` asks for, checked.
struct Request {
    /// The views; none with a camera.
    views: Vec<&'static View>,
    camera: Option<Camera>,
    /// Without bed, grid and axes, on a transparent background.
    plain: bool,
    /// The colour of an edges-only picture.
    edges: Option<String>,
    underlay: Option<Underlay>,
    /// Plane and offset.
    section: Option<(&'static str, f64)>,
    thin_mm: Option<f64>,
    thin_edge_mm: Option<f64>,
    /// Colour the faces by how they print (AG-MC-28).
    print: Option<Printing>,
    parts: Vec<String>,
    source: Option<String>,
    region: Option<String>,
    /// The picture of the camera or the view, pixels.
    size: [u64; 2],
    /// The part of it that is rendered: x, y, width, height (AG-MC-30).
    crop: Option<[u64; 4]>,
}

impl Request {
    fn parse(dir: &Path, args: &Value) -> Result<Self, String> {
        let (parts, source) = shown(args, "render")?;
        let camera = Camera::parse(&args["camera"])?;
        if camera.is_some()
            && let Some(other) =
                ["view", "views", "region"].iter().find(|key| !args[**key].is_null())
        {
            return Err(format!("render takes camera or {other}, not both"));
        }
        let plain = choice(args, "background", ["scene", "transparent"])? == "transparent";
        let edges = match (choice(args, "style", ["solid", "edges"])?, &args["edge_color"]) {
            ("edges", Value::Null) => Some(EDGE_COLOR.to_owned()),
            ("edges", Value::String(color))
                if color.len() == 7
                    && color.starts_with('#')
                    && color[1..].bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                Some(color.clone())
            }
            ("edges", _) => return Err("edge_color must be a colour \"#RRGGBB\"".to_owned()),
            (_, Value::Null) => None,
            _ => return Err("edge_color is the colour of style \"edges\"".to_owned()),
        };
        let underlay = Underlay::parse(dir, args)?;
        if !args["views"].is_null() && (plain || underlay.is_some()) {
            return Err("a transparent background and an underlay take one view, not views".into());
        }
        // The picture has the aspect ratio of the photo it is compared with.
        let photo = underlay.as_ref().map(|underlay| underlay.size);
        let of_camera = camera.as_ref().and_then(|camera| camera.image_size);
        if let (Some([pw, ph]), Some([iw, ih])) = (photo, of_camera)
            && (pw * ih / (ph * iw) - 1.0).abs() > 0.005
        {
            return Err(format!(
                "camera.image_size {iw} x {ih} does not have the aspect ratio of the underlay                  ({pw} x {ph} as displayed)"
            ));
        }
        let crop = crop(args, camera.is_some())?;
        // Of a larger picture than an image may be, a part still fits one.
        let sides = if crop.is_some() { &CROPPED_SIDES } else { &SIDES };
        let size = image_size(args, photo.or(of_camera), sides)?;
        if let Some([x, y, w, h]) = crop
            && (x + w > size[0] || y + h > size[1])
        {
            return Err(format!(
                "crop {{x: {x}, y: {y}, width: {w}, height: {h}}} does not lie in the picture \
                 of {} x {} pixels (width, height)",
                size[0], size[1]
            ));
        }
        let thin_mm = number(&args["thin_mm"], "thin_mm", 0.01..=100.0)?;
        let thin_edge_mm = number(&args["thin_edge_mm"], "thin_edge_mm", 0.0..=100.0)?;
        if thin_edge_mm.is_some() && thin_mm.is_none() {
            return Err("thin_edge_mm is the strip thin_mm leaves out: give thin_mm too".into());
        }
        let print = super::printing::surfaces(&args["print_surfaces"])?;
        if print.is_some() && (thin_mm.is_some() || edges.is_some()) {
            return Err(
                "print_surfaces colours the faces: not with thin_mm or style \"edges\"".to_owned()
            );
        }
        let section = section(args)?;
        // A section is looked at from the front of its cut.
        let default = section.map_or(VIEWS[0].0, |(_, _, view)| view);
        let views = if camera.is_some() { Vec::new() } else { views(args, default)? };
        Ok(Self {
            views,
            camera,
            plain,
            edges,
            underlay,
            section: section.map(|(plane, offset, _)| (plane, offset)),
            thin_mm,
            thin_edge_mm,
            print,
            parts,
            source,
            region: region(args)?,
            size,
            crop,
        })
    }

    /// The names of the shots: the views, or `camera`.
    fn names(&self) -> Vec<&'static str> {
        if self.camera.is_some() {
            return vec!["camera"];
        }
        self.views.iter().map(|view| view.0).collect()
    }

    /// The flags of `render-project` after the folder and the PNG; the
    /// script of `source` is not among them.
    fn flags(&self) -> Vec<String> {
        let mut flags = match &self.camera {
            Some(camera) => camera.flags(),
            None => vec![format!("--views={}", self.names().join(","))],
        };
        if self.plain {
            flags.push("--plain".to_owned());
        }
        flags.extend(self.edges.as_ref().map(|color| format!("--edges={color}")));
        if let Some(underlay) = &self.underlay {
            flags.push(format!("--underlay={}", underlay.file.display()));
            flags.extend(underlay.opacity.map(|opacity| format!("--opacity={opacity}")));
        }
        flags.push(format!("--size={}x{}", self.size[0], self.size[1]));
        flags.extend(self.crop.map(|[x, y, w, h]| format!("--crop={x},{y},{w},{h}")));
        if !self.parts.is_empty() {
            flags.push(format!("--parts={}", self.parts.join(",")));
        }
        flags.extend(self.region.as_ref().map(|region| format!("--region={region}")));
        flags.extend(self.section.map(|(plane, offset)| format!("--section={plane}:{offset}")));
        flags.extend(self.thin_mm.map(|thin| format!("--thin={thin}")));
        flags.extend(self.thin_edge_mm.map(|edge| format!("--thin-edge={edge}")));
        flags.extend(self.print.map(|print| format!("--print-surfaces={}", printing::flag(print))));
        flags
    }

    /// The file name of the picture without extension: what is shown and
    /// how, so different pictures do not replace each other.
    fn stem(&self) -> String {
        let mut shown: Vec<String> = self.names().iter().map(|name| (*name).to_owned()).collect();
        // A camera has no name: its numbers make it one.
        shown.extend(
            self.camera
                .as_ref()
                .map(|camera| format!("{:08x}", fnv(&camera.flags().join(" ")) as u32)),
        );
        if self.plain {
            shown.push("plain".to_owned());
        }
        shown.extend(self.edges.as_ref().map(|color| format!("edges_{}", &color[1..])));
        shown.extend(self.underlay.as_ref().map(|underlay| {
            let opacity = underlay.opacity.map_or(String::new(), |o| format!("_{o}"));
            format!("over_{:08x}{opacity}", fnv(&underlay.relative) as u32)
        }));
        shown.extend(self.section.map(|(plane, offset)| format!("cut_{plane}_{offset}")));
        // The same pixels of a larger picture show something else.
        shown.extend(
            self.crop.map(|[x, y, w, h]| format!("crop_{x}_{y}_{w}_{h}_of_{}", self.size[0])),
        );
        shown.extend(self.thin_mm.map(|thin| format!("thin_{thin}")));
        shown.extend(self.thin_edge_mm.map(|edge| format!("edge_{edge}")));
        shown.extend(self.print.map(|print| format!("print_{}", printing::flag(print))));
        let safe: Vec<String> = shown
            .iter()
            .map(|s| s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect())
            .collect();
        let shown: Vec<&str> = safe.iter().map(String::as_str).collect();
        match &self.source {
            // A script has no name: its text makes it one.
            Some(text) => file_name(&shown, &[format!("script-{}", text.len()), text.clone()]),
            None => file_name(&shown, &self.parts),
        }
    }

    /// One entry per shot for the result: where the camera looks, and what
    /// the renderer said about the shot (`details`, the cut-away side).
    fn shots(&self, details: &Value) -> Vec<Value> {
        if self.camera.is_some() {
            let shot = &details["views"][0];
            return vec![if shot.is_object() { shot.clone() } else { json!({"view": "camera"}) }];
        }
        self.views
            .iter()
            .enumerate()
            .map(|(i, (view, looks_along, up))| {
                let mut shot = json!({"view": view, "looks_along": looks_along, "up": up});
                if let Some(cut_away) = details["views"][i]["cut_away"].as_str() {
                    shot["cut_away"] = json!(cut_away);
                }
                shot
            })
            .collect()
    }
}

/// `render {view?, views?, camera?, section?, thin_mm?, parts?, source?,
/// region?, width?, height?}`: the result `{path, views: [{view,
/// looks_along, up}], width, height}` (and `view` for a single one) and the
/// PNG as base64. Several views give one contact sheet; `source` renders
/// the shapes a throwaway script shows, `region` frames a box instead of
/// everything (AG-MC-12). With `camera` the one entry of `views` is the
/// camera (eye, target, roll, vertical field of view); with `section` every
/// view names the side that is `cut_away`; `thin_mm` adds `thin`. With
/// `crop` the image is that part of the camera's picture, and the result
/// names both: `crop` and `picture` (AG-MC-30).
pub(super) fn render(dir: &Path, args: &Value) -> Result<(Value, String), String> {
    let request = Request::parse(dir, args)?;
    let relative = format!("out/renders/{}.png", request.stem());
    let (png, details) = child(dir, &relative, &request.flags(), request.source.as_deref())?;
    // The image is the crop, if there is one.
    let [width, height] = request.crop.map_or(request.size, |[_, _, w, h]| [w, h]);
    let mut result = json!({
        "path": relative,
        "views": request.shots(&details),
        "width": width,
        "height": height,
    });
    if let Some([x, y, w, h]) = request.crop {
        result["crop"] = json!({"x": x, "y": y, "width": w, "height": h});
        result["picture"] = json!({"width": request.size[0], "height": request.size[1]});
    }
    if let [single] = request.names()[..] {
        result["view"] = json!(single);
    }
    for found in ["thin", "print"] {
        if !details[found].is_null() {
            result[found] = details[found].clone();
        }
    }
    if request.plain || request.underlay.is_some() {
        // Over a photo nothing of the scene's backdrop is drawn either.
        result["background"] =
            json!(if request.underlay.is_some() { "underlay" } else { "transparent" });
    }
    if let Some(underlay) = &request.underlay {
        result["underlay"] = json!(underlay.relative);
    }
    Ok((result, png))
}

/// Runs `render-project` for the project in `dir` with `flags` (and the
/// throwaway script `source`) into `relative`, a path in the project.
/// Returns the PNG as base64 and the details the child printed.
pub(super) fn child(
    dir: &Path,
    relative: &str,
    flags: &[String],
    source: Option<&str>,
) -> Result<(String, Value), String> {
    let out = dir.join(relative);
    let io = |e: std::io::Error| format!("{relative}: {e}");
    if let Some(folder) = out.parent() {
        std::fs::create_dir_all(folder).map_err(io)?;
    }
    let exe = std::env::current_exe().map_err(io)?;
    let mut command = Command::new(exe);
    command.arg(crate::RENDER_PROJECT).arg(dir).arg("--out").arg(&out).args(flags);
    let script = layout::data_dir(dir)
        .join(layout::RUN_DIR)
        .join(format!("render-{}.rhai", std::process::id()));
    if let Some(text) = source {
        if let Some(folder) = script.parent() {
            std::fs::create_dir_all(folder).map_err(io)?;
        }
        std::fs::write(&script, text).map_err(io)?;
        command.arg("--source").arg(&script);
    }
    // `output` reads the child's stdout into memory: nothing of it reaches
    // the protocol.
    let done = command.stdin(Stdio::null()).output();
    if source.is_some() {
        // The picture is made either way; a script left behind is only noise.
        if let Err(e) = std::fs::remove_file(&script) {
            tracing::warn!("removing {}: {e}", script.display());
        }
    }
    let done = done.map_err(io)?;
    if !done.status.success() {
        let stderr = String::from_utf8_lossy(&done.stderr);
        // Log lines come before the error of the process.
        let message = stderr.rfind("Error: ").map_or(&*stderr, |i| &stderr[i + 7..]);
        return Err(format!("render failed: {}", message.trim()));
    }
    let png = std::fs::read(&out).map_err(io)?;
    let stdout = String::from_utf8_lossy(&done.stdout);
    let details = stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(crate::RENDER_DETAILS))
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .unwrap_or(Value::Null);
    Ok((base64(&png), details))
}
