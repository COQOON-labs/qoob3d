//! The problems of a kit report by kind (AG-KT-02): the kinds in the order
//! they cost, in each the count, the sum where sizes add up, and the worst
//! entries first.

use serde_json::{Value, json};

use super::Piece;
use crate::printing::poses::option;

/// Entries listed per kind; the rest is counted.
const WORST: usize = 5;

/// What a problem is about, in the order the kinds cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    FilamentChanges,
    AmsSlots,
    Overlaps,
    SeenSupport,
    StartsInAir,
    OffBed,
    PoseNotBest,
    NoGoodPose,
    SeenTerraces,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::FilamentChanges => "filament_changes",
            Self::AmsSlots => "ams_slots",
            Self::Overlaps => "overlaps",
            Self::SeenSupport => "seen_support",
            Self::StartsInAir => "starts_in_air",
            Self::OffBed => "off_bed",
            Self::PoseNotBest => "pose_not_best",
            Self::NoGoodPose => "no_good_pose",
            Self::SeenTerraces => "seen_terraces",
        }
    }

    /// The unit of the sizes if they add up to a total.
    fn unit(self) -> Option<&'static str> {
        match self {
            Self::Overlaps => Some("mm³"),
            Self::SeenSupport | Self::SeenTerraces => Some("mm²"),
            Self::PoseNotBest => Some("mm² more than the best poses"),
            Self::StartsInAir => Some("places"),
            Self::FilamentChanges | Self::AmsSlots | Self::OffBed | Self::NoGoodPose => None,
        }
    }
}

/// One problem: its kind, how large it is (worst first), what it says.
#[derive(Debug, Clone)]
pub(super) struct Problem {
    kind: Kind,
    /// The size for one copy of the piece.
    size: f64,
    /// How many copies have it: the total counts each.
    copies: u32,
    /// It cannot be printed so: worse than any size.
    breaks_rule: bool,
    text: String,
}

impl Problem {
    pub(super) fn new(kind: Kind, size: f64, text: String) -> Self {
        Self { kind, size, copies: 1, breaks_rule: false, text }
    }
}

/// How a piece that prints `copies` times prints: support and starts on
/// what is seen, its pose, terraces.
pub(super) fn of_piece(name: &str, piece: &Piece, copies: u32) -> Vec<Problem> {
    let mut all = Vec::new();
    let seen = piece.seen();
    if seen.overhang > 0.0 {
        all.push(Problem::new(
            Kind::SeenSupport,
            seen.overhang,
            format!(
                "{name}: {:.1} mm² of its seen faces need support, which leaves marks",
                seen.overhang
            ),
        ));
    }
    let starts = piece.surfaces.starts.len();
    if starts > 0 {
        all.push(Problem::new(
            Kind::StartsInAir,
            starts as f64,
            format!("{name}: printing begins in the air at {starts} place(s)"),
        ));
    }
    if let Some((best, current, now)) = piece.better() {
        let why = if current.rejected.is_empty() {
            format!("costs {:.1} mm²", current.cost_mm2)
        } else {
            let rules: Vec<&str> = current.rejected.iter().map(|r| r.name()).collect();
            format!("breaks {}", rules.join(", "))
        };
        let spelt =
            option(&best.rotate).map_or_else(|| "as modelled".to_owned(), |p| format!("pose: {p}"));
        // A pose that breaks a rule may cost less than the best one.
        let more = (current.cost_mm2 - best.cost_mm2).max(0.0);
        let text = format!(
            "{name}: its pose ranks {} of {} ({why}); the best, {spelt}, costs {:.1} mm²",
            now + 1,
            piece.candidates.len(),
            best.cost_mm2
        );
        let breaks_rule = !current.rejected.is_empty();
        all.push(Problem { breaks_rule, ..Problem::new(Kind::PoseNotBest, more, text) });
    } else if piece.candidates.first().is_some_and(|best| !best.rejected.is_empty()) {
        all.push(Problem::new(
            Kind::NoGoodPose,
            0.0,
            format!(
                "{name}: no pose keeps every rule: split the piece, give it a flat face to lie \
                 on, or declare fewer faces visible"
            ),
        ));
    }
    if seen.stepped > 0.0 {
        let widest = seen.widest_step.map_or(0.0, |step| step.width_mm);
        all.push(Problem::new(
            Kind::SeenTerraces,
            seen.stepped,
            format!(
                "{name}: {:.1} mm² of its seen faces are stepped (terraces up to {widest:.2} mm \
                 wide)",
                seen.stepped
            ),
        ));
    }
    for problem in &mut all {
        problem.copies = copies;
    }
    all
}

/// The overlaps `/overlaps` found.
pub(super) fn overlapping(found: &Value) -> Vec<Problem> {
    found["overlaps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|pair| {
            let volume = pair["volume_mm3"].as_f64().unwrap_or(0.0);
            Problem::new(
                Kind::Overlaps,
                volume,
                format!(
                    "{} and {} share {volume:.1} mm³: cut one out of the other",
                    pair["a"].as_str().unwrap_or_default(),
                    pair["b"].as_str().unwrap_or_default()
                ),
            )
        })
        .collect()
}

/// The pairs `/overlaps` could not compare, named.
pub(super) fn unchecked(found: &Value) -> Vec<String> {
    let mut all: Vec<String> = found["failed"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|pair| {
            format!(
                "overlaps: {} and {} could not be compared ({}: {})",
                pair["a"].as_str().unwrap_or_default(),
                pair["b"].as_str().unwrap_or_default(),
                pair["kind"].as_str().unwrap_or_default(),
                pair["message"].as_str().unwrap_or_default()
            )
        })
        .collect();
    let late: Vec<String> = found["unchecked"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|pair| {
            let name = |i: usize| pair[i].as_str().unwrap_or_default().to_owned();
            format!("{} and {}", name(0), name(1))
        })
        .collect();
    if !late.is_empty() {
        let named: Vec<&str> = late.iter().map(String::as_str).collect();
        all.push(format!(
            "overlaps: {} pair(s) not reached in 15 minutes, call overlaps for them: {}",
            late.len(),
            super::listed(&named)
        ));
    }
    all
}

/// The problems by kind in the order they cost: `[{kind, count, total?,
/// unit?, worst, more}]`, in each what breaks a rule first, then the
/// largest. The total counts every copy of a piece.
pub(super) fn by_kind(mut all: Vec<Problem>) -> Vec<Value> {
    all.sort_by(|a, b| {
        a.kind.cmp(&b.kind).then(b.breaks_rule.cmp(&a.breaks_rule)).then(b.size.total_cmp(&a.size))
    });
    let mut kinds: Vec<Value> = Vec::new();
    for group in all.chunk_by(|a, b| a.kind == b.kind) {
        let kind = group[0].kind;
        let mut entry = json!({
            "kind": kind.name(),
            "count": group.len(),
            "worst": group.iter().take(WORST).map(|p| p.text.as_str()).collect::<Vec<_>>(),
            "more": group.len().saturating_sub(WORST),
        });
        if let Some(unit) = kind.unit() {
            let total: f64 = group.iter().map(|p| p.size * f64::from(p.copies)).sum();
            entry["total"] = json!(super::rounded(total));
            entry["unit"] = json!(unit);
        }
        kinds.push(entry);
    }
    kinds
}
