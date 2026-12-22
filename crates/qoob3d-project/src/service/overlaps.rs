//! `POST /overlaps` (AG-SV-12): the pairs of parts that share volume.
//! Parts printed in different filaments must not claim the same space, and
//! parts that are glued must not either. The parts are built if needed;
//! pairs whose boxes do not overlap are told apart here, every other pair
//! goes to a worker, which intersects the two.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use qoob3d_core::project::layout;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Answer, Failure, Service, body, unknown_job};
use crate::worker::{ErrorKind, PartError, Probe};

/// Volume two parts may share without being listed, mm³: what booleans
/// leave between faces that touch.
const MIN_MM3: f64 = 0.001;
/// Common volume thinner than this on average is parts that touch, with
/// what rounding and meshing leave between their faces, mm (AG-KT-02).
const MIN_MM: f64 = 0.05;
/// Boxes that overlap by less than this in one direction only touch, mm.
const TOUCH_MM: f64 = 1e-6;
/// After this long no further pair is started; the rest is `unchecked`.
const BUDGET: Duration = Duration::from_secs(900);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverlapsBody {
    #[serde(default)]
    parts: Option<Vec<String>>,
    #[serde(default)]
    min_mm3: Option<f64>,
    #[serde(default)]
    min_mm: Option<f64>,
}

/// How thick the common volume of two parts is on average: its volume
/// over the largest side of its box. A sliver along a slanted face has a
/// large box, so this is an upper bound of its thickness there.
fn thickness(volume: f64, bbox: &Value) -> f64 {
    let size: Vec<f64> =
        bbox["size"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
    let [x, y, z] = size[..] else { return f64::INFINITY };
    let side = (x * y).max(y * z).max(x * z);
    if side > 0.0 { volume / side } else { f64::INFINITY }
}

/// A built part: its BREP file and its box.
pub(super) struct Built {
    pub(super) name: String,
    pub(super) brep: PathBuf,
    bounds: Option<([f64; 3], [f64; 3])>,
}

impl Built {
    /// Whether the boxes of the two parts share volume (unknown boxes may).
    fn near(&self, other: &Self) -> bool {
        let (Some((lo, hi)), Some((other_lo, other_hi))) = (self.bounds, other.bounds) else {
            return true;
        };
        (0..3).all(|k| hi[k].min(other_hi[k]) - lo[k].max(other_lo[k]) > TOUCH_MM)
    }
}

impl Service {
    /// Builds `parts` (all if `None`) if needed: each with its BREP file.
    ///
    /// # Errors
    /// The project does not load, a part is unknown or did not build.
    pub(super) fn breps(
        &self,
        parts: Option<Vec<String>>,
        what: &str,
    ) -> Result<Vec<Built>, Failure> {
        let id = self.submit(parts.clone())?;
        self.wait(id, None);
        let st = self.lock();
        let job = st.jobs.get(&id).ok_or_else(|| unknown_job(id))?;
        if let Some(e) = &job.error {
            return Err(Failure::from(e.clone()));
        }
        let failures = job.failures();
        if !failures.is_empty() {
            let message = format!("not {what}, parts failed: {}", failures.join("; "));
            return Err(Failure::new(400, ErrorKind::Script, message));
        }
        let names = parts.unwrap_or_else(|| job.parts());
        Ok(names
            .into_iter()
            .map(|name| {
                let key = job.key(&name).unwrap_or_default();
                let brep = layout::cache_dir(&self.dir, &name).join(key).with_extension("brep");
                let bounds = job.bounds(&name);
                Built { name, brep, bounds }
            })
            .collect())
    }

    /// `POST /overlaps {parts?, min_mm3?, min_mm?}`: `{parts, pairs, checked,
    /// overlaps: [{a, b, volume_mm3, bbox}], touching: [{a, b, volume_mm3,
    /// thickness_mm}], failed: [{a, b, kind, message}], unchecked: [[a,
    /// b]], min_mm3, min_mm}`, the largest overlap first.
    pub(super) fn overlaps(&self, bytes: &[u8]) -> Answer {
        let request: OverlapsBody = body(bytes)?;
        let min_mm3 = request.min_mm3.unwrap_or(MIN_MM3);
        if !(min_mm3.is_finite() && min_mm3 >= 0.0) {
            return Err(Failure::bad_request("min_mm3 must be a volume in mm³, 0 or more"));
        }
        let min_mm = request.min_mm.unwrap_or(MIN_MM);
        if !(min_mm.is_finite() && min_mm >= 0.0) {
            return Err(Failure::bad_request("min_mm must be a thickness in mm, 0 or more"));
        }
        let mut names = request.parts;
        if let Some(names) = &mut names {
            names.sort();
            names.dedup();
            if names.len() < 2 {
                return Err(Failure::bad_request(
                    "overlaps needs two parts or more (or none: all)",
                ));
            }
        }
        let built = self.breps(names, "compared")?;
        let limits =
            self.snapshot(None).map_err(|m| PartError::new(ErrorKind::Load, m))?.config.limits;
        let pairs = built.len() * built.len().saturating_sub(1) / 2;
        let (mut overlaps, mut failed, mut unchecked) = (Vec::new(), Vec::new(), Vec::new());
        let mut touching = Vec::new();
        let mut checked = 0;
        let start = Instant::now();
        for (index, a) in built.iter().enumerate() {
            for b in built[index + 1..].iter().filter(|b| a.near(b)) {
                if start.elapsed() > BUDGET {
                    unchecked.push(json!([a.name, b.name]));
                    continue;
                }
                checked += 1;
                let probe = Probe::Common { parts: vec![a.name.clone(), b.name.clone()] };
                let deps = [a, b].map(|p| (p.name.clone(), p.brep.clone())).into();
                match self.probe(probe, None, deps, &limits, &AtomicBool::new(false)) {
                    Ok(common) => {
                        let volume = common["volume"].as_f64().unwrap_or(0.0);
                        let thick = thickness(volume, &common["bbox"]);
                        if volume > min_mm3 && thick < min_mm {
                            touching.push(json!({
                                "a": a.name,
                                "b": b.name,
                                "volume_mm3": (volume * 1e6).round() / 1e6,
                                "thickness_mm": (thick * 1e6).round() / 1e6,
                            }));
                        } else if volume > min_mm3 {
                            overlaps.push((
                                volume,
                                json!({
                                    "a": a.name,
                                    "b": b.name,
                                    "volume_mm3": (volume * 1e6).round() / 1e6,
                                    "bbox": common["bbox"],
                                }),
                            ));
                        }
                    }
                    Err(e) => failed.push(json!({
                        "a": a.name, "b": b.name, "kind": e.kind, "message": e.message,
                    })),
                }
            }
        }
        overlaps.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(json!({
            "parts": built.iter().map(|p| &p.name).collect::<Vec<_>>(),
            "pairs": pairs,
            "checked": checked,
            "overlaps": overlaps.into_iter().map(|(_, found)| found).collect::<Vec<Value>>(),
            "touching": touching,
            "failed": failed,
            "unchecked": unchecked,
            "min_mm3": min_mm3,
            "min_mm": min_mm,
        }))
    }
}
