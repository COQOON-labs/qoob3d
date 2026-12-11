//! The photo tools (AG-MC-20, AG-MC-21, ADR-0058): `photo_info` reads what
//! a photo in the project says about its camera, `camera_solve` finds the
//! camera of a photo from points whose place in the model is known. Its
//! `camera` is the argument of `render`, so the model can be pictured as
//! the photo shows the original. The fine adjustment (AG-MC-32) adds lines
//! of the model with pixels along them, a camera to start from and `k1`.

use std::path::Path;

use qoob3d_core::photo::optics::Optics;
use qoob3d_core::photo::solve::{self, Edge, Lens, Match, Pinhole, Refine, SolveError};
use qoob3d_core::photo::{self, FocalSource};
use serde_json::{Value, json};

use super::camera::Camera;

/// A point or a line is far off when its error is more than this many
/// times the rms of all, and more than `OUTLIER_PX`.
const OUTLIER_TIMES: f64 = 3.0;
const OUTLIER_PX: f64 = 2.0;
/// Most far-off points and lines a warning names.
const OUTLIERS_NAMED: usize = 3;
/// Pixels that reach less far from the middle towards the corners leave
/// `k1` a guess at the edges of the picture.
const K1_REACH: f64 = 0.5;
/// A `k1` the pinhole's error must exceed its own by this factor: one that
/// lowers the error less takes up differences between model and photo.
const K1_GAIN: f64 = 1.15;

/// Rounded to `digits` decimals: more would be noise of the adjustment.
fn rounded(value: f64, digits: i32) -> f64 {
    let scale = 10f64.powi(digits);
    // Adding zero turns −0 into 0.
    (value * scale).round() / scale + 0.0
}

/// `photo_info {path}`: `{path, format, width, height}` as displayed and,
/// as far as the file has them, `orientation`, `make`, `model`,
/// `lens_model`, `taken`, `focal_mm`, `focal_35mm` with
/// `focal_35mm_source`, `fov_deg`, `digital_zoom`, `subject_distance_m`;
/// and warnings.
pub(super) fn info(file: &Path, relative: &str) -> Result<(Value, Vec<String>), String> {
    let failed = |e: &dyn std::fmt::Display| format!("{relative:?}: {e}");
    let mut opened = std::fs::File::open(file).map_err(|e| failed(&e))?;
    let len = opened.metadata().map_err(|e| failed(&e))?.len();
    let photo = photo::read(&mut opened, len).map_err(|e| failed(&e))?;
    let mut result = json!({
        "path": relative,
        "format": photo.format.name(),
        "width": photo.size[0],
        "height": photo.size[1],
    });
    let mut set = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            result[key] = value;
        }
    };
    set("orientation", photo.orientation.map(Value::from));
    set("make", photo.make.clone().map(Value::from));
    set("model", photo.model.clone().map(Value::from));
    set("lens_model", photo.lens.clone().map(Value::from));
    set("taken", photo.taken.clone().map(Value::from));
    set("focal_mm", photo.focal_mm.map(|v| json!(rounded(v, 3))));
    set("focal_35mm", photo.focal_35mm.map(|(v, _)| json!(rounded(v, 2))));
    set(
        "focal_35mm_source",
        photo.focal_35mm.map(|(_, source)| match source {
            FocalSource::Exif => json!("exif"),
            FocalSource::Sensor => json!("sensor size"),
        }),
    );
    set("fov_deg", photo.fov_y_deg().map(|v| json!(rounded(v, 4))));
    set("digital_zoom", photo.digital_zoom.map(|v| json!(rounded(v, 3))));
    set("subject_distance_m", photo.subject_distance_m.map(|v| json!(rounded(v, 3))));

    let mut warnings = Vec::new();
    if photo.focal_35mm.is_none() {
        warnings.push(
            "the file states no focal length that can be compared with a picture size: let \
             camera_solve find the lens (at least 6 points)"
                .to_owned(),
        );
    }
    if let Some(zoom) = photo.digital_zoom.filter(|zoom| *zoom > 1.01) {
        warnings.push(format!(
            "digital zoom {zoom:.2}: cameras differ in whether focal_35mm includes it; let \
             camera_solve find the lens or compare both"
        ));
    }
    Ok((result, warnings))
}

/// A number of `args[key]` above zero, `None` if it is not given.
fn positive(args: &Value, key: &str) -> Result<Option<f64>, String> {
    match &args[key] {
        Value::Null => Ok(None),
        value => value
            .as_f64()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(Some)
            .ok_or_else(|| format!("{key} must be a number above 0")),
    }
}

/// `value` as `N` numbers.
fn numbers<const N: usize>(value: &Value) -> Option<[f64; N]> {
    let numbers: Vec<f64> = value.as_array()?.iter().map(Value::as_f64).collect::<Option<_>>()?;
    numbers.try_into().ok()
}

/// The camera as the argument `camera` of `render`, with what its lens
/// adds to the pinhole (a principal point in pixels of `size`, `k1`).
fn camera(camera: &Pinhole, optics: Optics, size: [f64; 2]) -> Value {
    let mut value = json!({
        "eye": camera.eye.map(|v| rounded(v, 4)),
        "target": camera.target.map(|v| rounded(v, 4)),
        "roll_deg": rounded(camera.roll_deg, 5),
        "fov_deg": rounded(camera.fov_y_deg, 5),
    });
    if optics.k1 != 0.0 {
        value["k1"] = json!(rounded(optics.k1, 6));
    }
    if optics.center != [0.5, 0.5] {
        value["center"] =
            json!([rounded(optics.center[0] * size[0], 3), rounded(optics.center[1] * size[1], 3)]);
        value["image_size"] = json!(size);
    }
    value
}

/// `lines` of `camera_solve`: `[{model: [[x, y, z], …], pixels: [[u, v],
/// …], name?}]` and their names.
fn lines(value: &Value) -> Result<(Vec<Edge>, Vec<String>), String> {
    let listed = match value {
        Value::Null => return Ok((Vec::new(), Vec::new())),
        Value::Array(listed) => listed,
        _ => return Err("lines must be an array".to_owned()),
    };
    let mut edges = Vec::with_capacity(listed.len().min(solve::MAX_EDGES));
    let mut names = Vec::with_capacity(edges.capacity());
    for (i, line) in listed.iter().enumerate() {
        let wrong = || {
            format!(
                "lines[{i}] must be {{model: [[x, y, z], …] (at least 2), pixels: [[u, v], …] \
                 (at least 1)}} with an optional name"
            )
        };
        let entry = line.as_object().ok_or_else(wrong)?;
        if entry.keys().any(|key| !["model", "pixels", "name"].contains(&key.as_str())) {
            return Err(wrong());
        }
        let list = |key: &str| entry.get(key).and_then(Value::as_array).ok_or_else(wrong);
        let model: Vec<[f64; 3]> =
            list("model")?.iter().map(numbers::<3>).collect::<Option<_>>().ok_or_else(wrong)?;
        let pixels: Vec<[f64; 2]> =
            list("pixels")?.iter().map(numbers::<2>).collect::<Option<_>>().ok_or_else(wrong)?;
        edges.push(Edge { model, pixels });
        let name = entry.get("name").and_then(Value::as_str);
        names.push(name.map_or_else(|| format!("lines[{i}]"), str::to_owned));
    }
    Ok((edges, names))
}

/// The root mean square of `errors`.
fn rms(errors: &[f64]) -> f64 {
    (errors.iter().map(|e| e * e).sum::<f64>() / errors.len().max(1) as f64).sqrt()
}

/// `points` of `camera_solve` (none without it) and their names.
fn points(value: &Value) -> Result<(Vec<Match>, Vec<String>), String> {
    let listed = match value {
        Value::Null => return Ok((Vec::new(), Vec::new())),
        points => points.as_array().ok_or("points must be an array")?,
    };
    let mut matches = Vec::with_capacity(listed.len().min(solve::MAX_MATCHES));
    let mut names = Vec::with_capacity(matches.capacity());
    for (i, point) in listed.iter().enumerate() {
        let wrong = || {
            format!("points[{i}] must be {{pixel: [u, v], model: [x, y, z]}} with an optional name")
        };
        let entry = point.as_object().ok_or_else(wrong)?;
        if entry.keys().any(|key| !["pixel", "model", "name"].contains(&key.as_str())) {
            return Err(wrong());
        }
        let pixel = entry.get("pixel").and_then(numbers::<2>).ok_or_else(wrong)?;
        let model = entry.get("model").and_then(numbers::<3>).ok_or_else(wrong)?;
        matches.push(Match { pixel, model });
        let name = entry.get("name").and_then(Value::as_str);
        names.push(name.map_or_else(|| format!("points[{i}]"), str::to_owned));
    }
    Ok((matches, names))
}

/// The lens of `camera_solve`: `focal_mm` or `fov_deg` keep it, without
/// both it is solved.
fn lens(args: &Value, size: [f64; 2]) -> Result<Lens, String> {
    Ok(match (positive(args, "focal_mm")?, positive(args, "fov_deg")?) {
        (Some(_), Some(_)) => return Err("give focal_mm or fov_deg, not both".to_owned()),
        (Some(focal), None) => Lens::Given(solve::focal_px(focal, size)),
        (None, Some(fov)) if fov < 180.0 => {
            Lens::Given(0.5 * size[1] / (0.5 * fov.to_radians()).tan())
        }
        (None, Some(_)) => return Err("fov_deg must be below 180".to_owned()),
        (None, None) => Lens::Free,
    })
}

/// Every observation, the largest error first: the error of every point
/// and of every pixel on a line, with its name.
fn observed(
    found: &solve::Solution,
    names: &[String],
    errors: &[f64],
    line_names: &[String],
) -> Vec<(f64, String)> {
    let mut all: Vec<(f64, String)> = names
        .iter()
        .zip(errors)
        .map(|(name, error)| (*error, name.clone()))
        .chain(line_names.iter().zip(&found.edge_errors).flat_map(|(name, errors)| {
            errors.iter().enumerate().map(move |(j, error)| (*error, format!("{name} pixels[{j}]")))
        }))
        .collect();
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    all
}

/// The warning that names the points and pixels on lines far off the
/// others (`observed`): likely misread, or another place than the one
/// named. The solution weighted them down already.
fn far_off(found: &solve::Solution, observed: &[(f64, String)]) -> Option<String> {
    let far = (OUTLIER_TIMES * found.rms_px).max(OUTLIER_PX);
    let named: Vec<String> = observed
        .iter()
        .take_while(|(error, _)| *error > far)
        .take(OUTLIERS_NAMED)
        .map(|(error, name)| format!("{name} ({error:.1} px)"))
        .collect();
    if named.is_empty() {
        return None;
    }
    Some(format!(
        "far off the others (more than {OUTLIER_TIMES} times the rms of {:.1} px): {}; they are \
         weighted down, not left out: read them again or leave them out",
        found.rms_px,
        named.join(", ")
    ))
}

/// Per line: its name, how many pixels it has and how far they are off.
fn line_answers(names: &[String], errors: &[Vec<f64>]) -> Value {
    let answers: Vec<Value> = names
        .iter()
        .zip(errors)
        .map(|(name, errors)| {
            json!({
                "name": name,
                "pixels": errors.len(),
                "rms_px": rounded(rms(errors), 2),
                "max_px": rounded(errors.iter().copied().fold(0.0, f64::max), 2),
            })
        })
        .collect();
    json!(answers)
}

/// What the lens found leaves open: an unusual `k1` or focal length, a
/// focal length found from points in one plane.
fn lens_warnings(
    found: &solve::Solution,
    lens: Lens,
    solve_k1: bool,
    focal_mm: f64,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if let Some(fit) = found.k1.filter(|_| solve_k1) {
        warnings.extend(k1_warning(found.optics.k1, fit, found.rms_px));
    }
    if solve_k1 && found.optics.k1.abs() > 0.5 {
        warnings.push(format!(
            "the k1 found, {:.3}, is unusual for a photo: check the points and lines, or leave \
             solve_k1 out",
            found.optics.k1
        ));
    }
    if found.flat && lens == Lens::Free {
        warnings.push(
            "the model points lie in one plane: focal length and distance are only weakly told \
             apart; give focal_mm from photo_info or add points off that plane"
                .to_owned(),
        );
    }
    if lens == Lens::Free && !(10.0..=600.0).contains(&focal_mm) {
        warnings.push(format!(
            "the focal length found, {focal_mm:.0} mm (35 mm equivalent), is unusual: check the \
             points or give focal_mm"
        ));
    }
    warnings
}

/// What the pixels leave open of the `k1` found: its sign, when it is
/// within two sigma of 0; whether it is the lens's, when a focal length
/// found does as well as a given one with `k1` or it lowers the error little
/// (`rms_px` is the error with it); or the edges of the picture, when no
/// pixel comes near them.
fn k1_warning(k1: f64, fit: solve::K1Fit, rms_px: f64) -> Option<String> {
    let reach = format!(
        "the pixels reach {:.0} % of the way from the middle to the corners",
        100.0 * fit.reach
    );
    if k1.abs() < 2.0 * fit.sigma {
        return Some(format!(
            "k1 {k1:.3} ± {:.3} is not told apart from 0 ({reach}; focal length, distance and \
             k1 stand in for each other): give focal_mm, add pixels near the edges of the \
             picture, or leave solve_k1 out",
            fit.sigma
        ));
    }
    if let Some((free, focal_mm)) = fit.free_focal.filter(|(free, _)| *free < K1_GAIN * rms_px) {
        return Some(format!(
            "k1 {k1:.3} takes up the focal length given: without k1 and with the focal length \
             found ({focal_mm:.1} mm) the error is {free:.2} px, with k1 {rms_px:.2} px; check \
             focal_mm, or solve without it and without solve_k1"
        ));
    }
    if fit.pinhole_rms_px < K1_GAIN * rms_px {
        return Some(format!(
            "k1 {k1:.3} lowers the error only from {:.2} to {rms_px:.2} px: it likely takes up \
             differences between the model and the photo, not the lens's (k1_sigma covers \
             reading errors only); leave solve_k1 out, or use lines the model has exactly",
            fit.pinhole_rms_px
        ));
    }
    (fit.reach < K1_REACH).then(|| {
        format!(
            "k1 {k1:.3} ± {:.3} is found where {reach}: towards the edges it is a guess; add \
             pixels there",
            fit.sigma
        )
    })
}

/// `camera_solve {width, height, points?, lines?, start?, solve_k1?,
/// focal_mm?, fov_deg?}`: the camera that puts the model points on their
/// pixels and the lines through theirs, how well it does, and warnings
/// about what the points leave open.
pub(super) fn solve(args: &Value) -> Result<(Value, Vec<String>), String> {
    let side = |key: &str| positive(args, key)?.ok_or(format!("{key} must be a number above 0"));
    let size = [side("width")?, side("height")?];
    let (matches, names) = points(&args["points"])?;
    let lens = lens(args, size)?;
    let (edges, line_names) = lines(&args["lines"])?;
    let start = Camera::parse(&args["start"])
        .map_err(|e| e.replacen("camera", "start", 1))?
        .map(|start| start.view(size));
    let solve_k1 = match &args["solve_k1"] {
        Value::Null | Value::Bool(false) => false,
        Value::Bool(true) => true,
        _ => return Err("solve_k1 must be true or false".to_owned()),
    };
    let refine = Refine { start, k1: solve_k1 };
    let found = solve::solve_with(&matches, &edges, size, lens, refine).map_err(|e| match e {
        SolveError::TooFew { .. } if lens == Lens::Free => {
            format!("{e}; with focal_mm from photo_info 4 points are enough")
        }
        SolveError::TooFew { .. } => {
            format!("{e}; with start (a camera found before) pixels on lines are enough")
        }
        e => e.to_string(),
    })?;

    let errors: Vec<f64> = matches
        .iter()
        .zip(&found.projected)
        .map(|(m, p)| (m.pixel[0] - p[0]).hypot(m.pixel[1] - p[1]))
        .collect();
    let observed = observed(&found, &names, &errors, &line_names);
    let points: Vec<Value> = names
        .iter()
        .zip(&found.projected)
        .zip(&errors)
        .map(|((name, p), error)| {
            json!({
                "name": name,
                "projected": p.map(|v| rounded(v, 2)),
                "error_px": rounded(*error, 2),
            })
        })
        .collect();
    let focal_mm = found.camera.focal_35mm(size);
    let diagonal = size[0].hypot(size[1]);
    let mut result = json!({
        "camera": camera(&found.camera, found.optics, size),
        "width": args["width"],
        "height": args["height"],
        "focal_mm": rounded(focal_mm, 2),
        "lens": if lens == Lens::Free { "solved" } else { "given" },
        "rms_px": rounded(found.rms_px, 2),
        "rms_percent": rounded(100.0 * found.rms_px / diagonal, 3),
        "max_px": rounded(observed.first().map_or(0.0, |(error, _)| *error), 2),
        "distance_mm": rounded(found.distance, 2),
        "points": points,
    });
    if !edges.is_empty() {
        result["lines"] = line_answers(&line_names, &found.edge_errors);
    }
    if start.is_some() {
        result["refined"] = json!(true);
    }
    if solve_k1 {
        result["k1"] = json!("solved");
    }
    if let Some(fit) = found.k1 {
        result["k1_sigma"] = json!(rounded(fit.sigma, 4));
        result["k1_reach"] = json!(rounded(fit.reach, 2));
        result["rms_px_without_k1"] = json!(rounded(fit.pinhole_rms_px, 2));
        if let Some((free, focal_mm)) = fit.free_focal {
            result["without_k1_focal_found"] =
                json!({"rms_px": rounded(free, 2), "focal_mm": rounded(focal_mm, 2)});
        }
    }

    let mut warnings = Vec::new();
    warnings.extend(far_off(&found, &observed));
    warnings.extend(lens_warnings(&found, lens, solve_k1, focal_mm));
    // Half a percent of the diagonal: 25 pixels on a 12 megapixel photo.
    if let Some((error, name)) = observed.first().filter(|_| found.rms_px > 0.005 * diagonal) {
        warnings.push(format!(
            "the camera fits poorly (rms {:.1} px, {:.2} % of the diagonal): check the points, \
             the largest error is {error:.1} px at {name}",
            found.rms_px,
            100.0 * found.rms_px / diagonal,
        ));
    }
    if let Some((other, rms)) = &found.alternative {
        result["alternative"] =
            json!({"camera": camera(other, found.optics, size), "rms_px": rounded(*rms, 2)});
        warnings.push(
            "a second camera fits nearly as well (alternative): the points do not decide \
             between the two; add points that lie off the plane of the others"
                .to_owned(),
        );
    }
    Ok((result, warnings))
}

#[cfg(test)]
mod tests;
