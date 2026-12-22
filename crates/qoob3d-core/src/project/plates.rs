//! Colours and plates of a kit (AG-PJ-07, AG-SV-10): which filament a part
//! prints in, and how the parts of a kit are spread over the plates of a
//! slicer project.

use super::pose::{ARRANGE_GAP_MM, fits_centred, turn_to_fit};
use crate::mesh::TriMesh;

/// The colour names scripts may use instead of `#RRGGBB`: the sixteen basic
/// web colours, `orange` and `grey`, each with its opacity (255: opaque),
/// and `clear`, glass without a colour of its own.
pub const COLOR_NAMES: &[(&str, [u8; 4])] = &[
    ("black", [0x00, 0x00, 0x00, 0xFF]),
    ("silver", [0xC0, 0xC0, 0xC0, 0xFF]),
    ("gray", [0x80, 0x80, 0x80, 0xFF]),
    ("grey", [0x80, 0x80, 0x80, 0xFF]),
    ("white", [0xFF, 0xFF, 0xFF, 0xFF]),
    ("maroon", [0x80, 0x00, 0x00, 0xFF]),
    ("red", [0xFF, 0x00, 0x00, 0xFF]),
    ("orange", [0xFF, 0xA5, 0x00, 0xFF]),
    ("purple", [0x80, 0x00, 0x80, 0xFF]),
    ("fuchsia", [0xFF, 0x00, 0xFF, 0xFF]),
    ("green", [0x00, 0x80, 0x00, 0xFF]),
    ("lime", [0x00, 0xFF, 0x00, 0xFF]),
    ("olive", [0x80, 0x80, 0x00, 0xFF]),
    ("yellow", [0xFF, 0xFF, 0x00, 0xFF]),
    ("navy", [0x00, 0x00, 0x80, 0xFF]),
    ("blue", [0x00, 0x00, 0xFF, 0xFF]),
    ("teal", [0x00, 0x80, 0x80, 0xFF]),
    ("aqua", [0x00, 0xFF, 0xFF, 0xFF]),
    ("clear", [0xFF, 0xFF, 0xFF, 0x40]),
];

/// `#RRGGBB`, `#RRGGBBAA` or one of [`COLOR_NAMES`] (any case) as sRGB
/// bytes and the opacity (255: opaque; less: a translucent material,
/// AG-PJ-10); `None` for anything else.
pub fn parse_color(text: &str) -> Option<[u8; 4]> {
    if let Some((_, rgba)) = COLOR_NAMES.iter().find(|(name, _)| name.eq_ignore_ascii_case(text)) {
        return Some(*rgba);
    }
    let hex = text.strip_prefix('#')?;
    if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?, if hex.len() == 8 { byte(6)? } else { 0xFF }])
}

/// How a colour is spelt: `#RRGGBB`, and `#RRGGBBAA` if it is translucent.
pub fn color_text([r, g, b, a]: [u8; 4]) -> String {
    if a == 0xFF {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    }
}

/// How an object lies on a bed of its size (AG-SV-11).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lying {
    /// Degrees it is turned about Z, if it is.
    pub turned: Option<f64>,
    /// Its box has no room in the rows of [`plates`]: it needs a plate for
    /// itself and lies in its middle, where its outline has room.
    pub alone: bool,
}

/// How an object of `meshes` with the extents `size` (x, y, mm) lies on
/// `bed` with the empty zone `corner`: as it is if a row of an empty plate
/// has room for it, else after a quarter turn, else in the middle of a
/// plate for itself, turned only if it must be. `None` if it has no room
/// at any turn. The one rule for the plates and for the poses that are
/// judged by them (AG-PR-03).
pub fn lying(
    meshes: &[&TriMesh],
    [w, d]: [f32; 2],
    bed: [f32; 2],
    corner: [f32; 2],
) -> Option<Lying> {
    let in_a_row = |size: [f32; 2]| plates(&[size], &[0], &[false], bed, corner)[0].fits;
    if in_a_row([w, d]) {
        return Some(Lying { turned: None, alone: false });
    }
    if in_a_row([d, w]) {
        return Some(Lying { turned: Some(90.0), alone: false });
    }
    if fits_centred(meshes, bed, ARRANGE_GAP_MM, corner) {
        return Some(Lying { turned: None, alone: true });
    }
    let deg = turn_to_fit(meshes, bed, ARRANGE_GAP_MM, corner)?;
    Some(Lying { turned: Some(deg), alone: true })
}

/// Where one footprint of a kit lies.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// Index of the plate, from 0.
    pub plate: usize,
    /// Centre of the footprint from the plate's front left corner, mm.
    pub centre: [f32; 2],
    /// False if the footprint is larger than the bed: it lies alone on its
    /// plate, centred, and has to be split or turned by the user.
    pub fits: bool,
}

/// One row of footprints on a plate.
struct Shelf {
    y: f32,
    depth: f32,
    x: f32,
}

struct Plate {
    group: usize,
    shelves: Vec<Shelf>,
    /// An oversized footprint has the plate for itself.
    full: bool,
}

/// Spreads footprints `sizes` (x, y extents, mm) over plates of `bed` mm
/// (width, depth), with [`ARRANGE_GAP_MM`] between footprints and to the
/// bed's edge. Footprints of different `groups` never share a plate (one
/// group per filament gives plates that print in one colour); plates follow
/// the order in which the groups first appear. Within a group the deepest
/// footprints are placed first, in rows from the front left corner.
/// `corner` (width, depth) is a zone at the front left corner that stays
/// empty, as printers have it for purging; `[0, 0]` for none. A footprint
/// marked in `alone` has a plate for itself, centred: an object that lies
/// so ([`Lying::alone`]), whose box may cover the corner zone its outline
/// stays clear of.
pub fn plates(
    sizes: &[[f32; 2]],
    groups: &[usize],
    alone: &[bool],
    bed: [f32; 2],
    corner: [f32; 2],
) -> Vec<Placement> {
    let gap = ARRANGE_GAP_MM;
    let usable = [bed[0] - 2.0 * gap, bed[1] - 2.0 * gap];
    let mut group_order: Vec<usize> = Vec::new();
    for &g in groups {
        if !group_order.contains(&g) {
            group_order.push(g);
        }
    }
    let rank = |g: usize| group_order.iter().position(|&o| o == g).unwrap_or(usize::MAX);
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by(|&a, &b| {
        rank(groups[a]).cmp(&rank(groups[b])).then(sizes[b][1].total_cmp(&sizes[a][1]))
    });

    let mut plates: Vec<Plate> = Vec::new();
    let mut placed = vec![Placement { plate: 0, centre: [0.0; 2], fits: true }; sizes.len()];
    for i in order {
        let [w, d] = sizes[i];
        if alone.get(i).copied().unwrap_or(false) {
            plates.push(Plate { group: groups[i], shelves: Vec::new(), full: true });
            let centre = [bed[0] / 2.0, bed[1] / 2.0];
            placed[i] = Placement { plate: plates.len() - 1, centre, fits: true };
            continue;
        }
        let spot = plates
            .iter_mut()
            .enumerate()
            .filter(|(_, p)| p.group == groups[i] && !p.full)
            .find_map(|(n, p)| place(p, w, d, usable, corner).map(|c| (n, c)));
        let spot = spot.or_else(|| {
            let mut plate = Plate { group: groups[i], shelves: Vec::new(), full: false };
            let at = place(&mut plate, w, d, usable, corner)?;
            plates.push(plate);
            Some((plates.len() - 1, at))
        });
        placed[i] = if let Some((plate, at)) = spot {
            Placement { plate, centre: [gap + at[0] + w / 2.0, gap + at[1] + d / 2.0], fits: true }
        } else {
            // No room even on an empty plate.
            plates.push(Plate { group: groups[i], shelves: Vec::new(), full: true });
            Placement { plate: plates.len() - 1, centre: [bed[0] / 2.0, bed[1] / 2.0], fits: false }
        };
    }
    placed
}

/// The front left corner for a footprint `w` × `d` on `plate`, in an
/// existing row or a new one; `None` if the plate has no room. Rows that
/// pass the empty `corner` zone start beside it; a footprint too wide for
/// that starts a row behind the zone.
fn place(
    plate: &mut Plate,
    w: f32,
    d: f32,
    usable: [f32; 2],
    corner: [f32; 2],
) -> Option<[f32; 2]> {
    let gap = ARRANGE_GAP_MM;
    for shelf in &mut plate.shelves {
        if d <= shelf.depth && shelf.x + w <= usable[0] {
            let at = [shelf.x, shelf.y];
            shelf.x += w + gap;
            return Some(at);
        }
    }
    let mut y = plate.shelves.last().map_or(0.0, |s| s.y + s.depth + gap);
    let mut x = if y < corner[1] { corner[0] } else { 0.0 };
    if x + w > usable[0] {
        (x, y) = (0.0, corner[1]);
    }
    if x + w > usable[0] || y + d > usable[1] {
        return None;
    }
    plate.shelves.push(Shelf { y, depth: d, x: x + w + gap });
    Some([x, y])
}

#[cfg(test)]
mod tests;
