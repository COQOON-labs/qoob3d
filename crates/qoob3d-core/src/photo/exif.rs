//! The EXIF block of a photo: a TIFF structure of directories with tagged
//! entries (CIPA DC-008, TIFF 6.0). Only the tags about the camera and its
//! lens are read; maker notes, thumbnails and the position are not.

use super::FILM_DIAGONAL_MM;

/// Entries of one directory looked at.
const MAX_ENTRIES: usize = 512;
/// Longest text taken from a tag.
const MAX_TEXT: usize = 128;

/// The tags read from an EXIF block.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Exif {
    pub(super) orientation: Option<u16>,
    pub(super) make: Option<String>,
    pub(super) model: Option<String>,
    pub(super) lens: Option<String>,
    pub(super) taken: Option<String>,
    pub(super) focal_mm: Option<f64>,
    pub(super) focal_35mm: Option<f64>,
    pub(super) digital_zoom: Option<f64>,
    pub(super) subject_distance_m: Option<f64>,
    /// `PixelXDimension`, `PixelYDimension`.
    pixels: [Option<f64>; 2],
    /// Pixels per unit on the sensor in x and y, and the unit in mm.
    plane: [Option<f64>; 2],
    plane_unit_mm: Option<f64>,
}

impl Exif {
    /// The 35 mm equivalent focal length from the focal length and the
    /// sensor size (pixels / focal plane resolution) of a picture stored
    /// with `stored` pixels.
    pub(super) fn focal_from_sensor(&self, stored: [u32; 2]) -> Option<f64> {
        let unit = self.plane_unit_mm?;
        let side = |k: usize| {
            let pixels = self.pixels[k].unwrap_or(f64::from(stored[k]));
            Some(pixels / self.plane[k]? * unit)
        };
        let diagonal = side(0)?.hypot(side(1)?);
        // From a phone (a few mm) to medium format.
        let focal = self.focal_mm? * FILM_DIAGONAL_MM / diagonal;
        ((1.0..=100.0).contains(&diagonal) && focal.is_finite()).then_some(focal)
    }
}

/// A TIFF structure and its byte order.
struct Tiff<'a> {
    bytes: &'a [u8],
    little: bool,
}

/// One entry of a directory: tag, type, count and where its 4 value bytes are.
struct Entry {
    tag: u16,
    kind: u16,
    count: u32,
    at: usize,
}

impl Tiff<'_> {
    fn u16_at(&self, at: usize) -> Option<u16> {
        let b: [u8; 2] = self.bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    }

    fn u32_at(&self, at: usize) -> Option<u32> {
        let b: [u8; 4] = self.bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    }

    /// The entries of the directory at `at`; what is cut off is left out.
    fn entries(&self, at: usize) -> Vec<Entry> {
        let count = usize::from(self.u16_at(at).unwrap_or(0)).min(MAX_ENTRIES);
        (0..count)
            .filter_map(|i| {
                let entry = at.checked_add(2 + 12 * i)?;
                Some(Entry {
                    tag: self.u16_at(entry)?,
                    kind: self.u16_at(entry + 2)?,
                    count: self.u32_at(entry + 4)?,
                    at: entry + 8,
                })
            })
            .collect()
    }

    /// Where the values of `entry` are: in the entry if they fit into its
    /// four bytes, else at the offset stored there.
    fn values(&self, entry: &Entry) -> Option<usize> {
        let size: usize = match entry.kind {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 => 4,
            5 | 10 => 8,
            _ => return None,
        };
        let total = size.checked_mul(usize::try_from(entry.count).ok()?)?;
        let at =
            if total <= 4 { entry.at } else { usize::try_from(self.u32_at(entry.at)?).ok()? };
        (at.checked_add(total)? <= self.bytes.len()).then_some(at)
    }

    /// The first value of `entry` as a number.
    fn number(&self, entry: &Entry) -> Option<f64> {
        if entry.count == 0 {
            return None;
        }
        let at = self.values(entry)?;
        let value = match entry.kind {
            1 | 7 => f64::from(*self.bytes.get(at)?),
            3 => f64::from(self.u16_at(at)?),
            4 => f64::from(self.u32_at(at)?),
            5 => f64::from(self.u32_at(at)?) / f64::from(self.u32_at(at + 4)?),
            9 => f64::from(self.u32_at(at)?.cast_signed()),
            10 => {
                f64::from(self.u32_at(at)?.cast_signed())
                    / f64::from(self.u32_at(at + 4)?.cast_signed())
            }
            _ => return None,
        };
        value.is_finite().then_some(value)
    }

    /// A number that is a size, a length or a factor: above zero.
    fn positive(&self, entry: &Entry) -> Option<f64> {
        self.number(entry).filter(|v| *v > 0.0)
    }

    /// The text of `entry` up to its first NUL, without control characters.
    fn text(&self, entry: &Entry) -> Option<String> {
        if entry.kind != 2 {
            return None;
        }
        let at = self.values(entry)?;
        let count = usize::try_from(entry.count).ok()?.min(MAX_TEXT);
        let bytes = self.bytes.get(at..at + count)?;
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        let text: String =
            String::from_utf8_lossy(&bytes[..end]).chars().filter(|c| !c.is_control()).collect();
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

/// The camera tags of the TIFF structure `bytes`; `None` if it is none.
pub(super) fn parse(bytes: &[u8]) -> Option<Exif> {
    let little = match bytes.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let tiff = Tiff { bytes, little };
    if tiff.u16_at(2)? != 42 {
        return None;
    }
    let mut exif = Exif::default();
    let mut sub = None;
    for entry in tiff.entries(usize::try_from(tiff.u32_at(4)?).ok()?) {
        match entry.tag {
            0x010F => exif.make = tiff.text(&entry),
            0x0110 => exif.model = tiff.text(&entry),
            0x0112 => {
                exif.orientation =
                    tiff.number(&entry).map(|v| v as u16).filter(|v| (1..=8).contains(v));
            }
            0x8769 => sub = tiff.number(&entry).map(|v| v as usize),
            _ => {}
        }
    }
    // The EXIF directory proper; it is visited once, so no loop of
    // pointers can keep the reader busy.
    for entry in sub.map(|at| tiff.entries(at)).unwrap_or_default() {
        match entry.tag {
            0x9003 => exif.taken = tiff.text(&entry),
            0x9206 => exif.subject_distance_m = tiff.positive(&entry),
            0x920A => exif.focal_mm = tiff.positive(&entry),
            0xA002 => exif.pixels[0] = tiff.positive(&entry),
            0xA003 => exif.pixels[1] = tiff.positive(&entry),
            0xA20E => exif.plane[0] = tiff.positive(&entry),
            0xA20F => exif.plane[1] = tiff.positive(&entry),
            0xA210 => {
                exif.plane_unit_mm = match tiff.number(&entry).map(|v| v as u16) {
                    Some(2) => Some(25.4),
                    Some(3) => Some(10.0),
                    Some(4) => Some(1.0),
                    Some(5) => Some(0.001),
                    _ => None,
                };
            }
            0xA404 => exif.digital_zoom = tiff.positive(&entry),
            0xA405 => exif.focal_35mm = tiff.positive(&entry),
            0xA434 => exif.lens = tiff.text(&entry),
            _ => {}
        }
    }
    Some(exif)
}
