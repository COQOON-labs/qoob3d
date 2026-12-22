//! HEIF/HEIC (ISO/IEC 23008-12 on the ISO base media file format): the
//! `meta` box lists the items of the file. The picture's size is the
//! largest `ispe` property (the tiles, the thumbnail and auxiliary images
//! are smaller), a quarter turn is an `irot` property, and the EXIF block
//! is the item of type `Exif`, found through `iinf` and `iloc`.

use std::io::{Read, Seek};

use super::{Container, Format, MAX_EXIF_BYTES, MAX_META_BYTES, MAX_PIECES, PhotoError, bytes_at};

/// A reader over a box's payload that never leaves it.
struct Bytes<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Bytes<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let slice = self.bytes.get(self.at..self.at.checked_add(count)?)?;
        self.at += count;
        Some(slice)
    }

    /// A big-endian number of `size` bytes (0 to 8; 0 reads as 0).
    fn number(&mut self, size: usize) -> Option<u64> {
        if size > 8 {
            return None;
        }
        Some(self.take(size)?.iter().fold(0, |n, b| (n << 8) | u64::from(*b)))
    }

    /// The next box: its type and payload.
    fn child(&mut self) -> Option<([u8; 4], &'a [u8])> {
        let start = self.at;
        let size = self.number(4)?;
        let kind: [u8; 4] = self.take(4)?.try_into().ok()?;
        let end = match size {
            0 => self.bytes.len(),
            1 => start.checked_add(usize::try_from(self.number(8)?).ok()?)?,
            n => start.checked_add(usize::try_from(n).ok()?)?,
        };
        let payload = self.bytes.get(self.at..end)?;
        self.at = end;
        Some((kind, payload))
    }
}

/// The boxes directly in `bytes`.
fn children(bytes: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut reader = Bytes { bytes, at: 0 };
    std::iter::from_fn(|| reader.child()).take(MAX_PIECES).collect()
}

/// The id of the item of type `Exif` in an `iinf` box.
fn exif_item(iinf: &[u8]) -> Option<u64> {
    let mut reader = Bytes { bytes: iinf, at: 0 };
    let version = reader.number(1)?;
    reader.take(3)?;
    reader.number(if version == 0 { 2 } else { 4 })?;
    children(&iinf[reader.at..]).into_iter().find_map(|(kind, entry)| {
        let mut reader = Bytes { bytes: entry, at: 0 };
        let version = reader.number(1)?;
        reader.take(3)?;
        // Versions 0 and 1 have no item type.
        let id = reader.number(match version {
            2 => 2,
            3 => 4,
            _ => return None,
        })?;
        reader.take(2)?;
        (&kind == b"infe" && reader.take(4)? == b"Exif").then_some(id)
    })
}

/// File offset and length of the first extent of item `wanted` in an
/// `iloc` box, if it is stored in the file itself.
fn extent(iloc: &[u8], wanted: u64) -> Option<(u64, u64)> {
    let mut reader = Bytes { bytes: iloc, at: 0 };
    let version = reader.number(1)?;
    reader.take(3)?;
    let sizes = reader.number(2)?;
    let nibble = |shift: u32| ((sizes >> shift) & 0xF) as usize;
    let (offset_size, length_size, base_size, index_size) =
        (nibble(12), nibble(8), nibble(4), nibble(0));
    let wide = version >= 2;
    let items = reader.number(if wide { 4 } else { 2 })?;
    for _ in 0..items.min(MAX_PIECES as u64) {
        let id = reader.number(if wide { 4 } else { 2 })?;
        let method = if version >= 1 { reader.number(2)? & 0xF } else { 0 };
        reader.number(2)?;
        let base = reader.number(base_size)?;
        let extents = reader.number(2)?;
        let mut first = None;
        for _ in 0..extents {
            if version >= 1 {
                reader.number(index_size)?;
            }
            let offset = reader.number(offset_size)?;
            let length = reader.number(length_size)?;
            first.get_or_insert((base.checked_add(offset)?, length));
        }
        if id == wanted {
            // Method 0: an offset into the file.
            return first.filter(|_| method == 0);
        }
    }
    None
}

/// Reads the `meta` box of the HEIF file and the EXIF item it names.
pub(super) fn read<R: Read + Seek>(file: &mut R, len: u64) -> Result<Container, PhotoError> {
    let damaged = |what| PhotoError::Malformed("HEIF", what);
    let (mut at, mut meta) = (0u64, None);
    for _ in 0..MAX_PIECES {
        let Some(head) = bytes_at(file, len, at, 8, 8)? else { break };
        let small = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
        let (header, size) = match small {
            0 => (8, len - at),
            1 => {
                let wide = bytes_at(file, len, at + 8, 8, 8)?.ok_or(damaged("a box is cut"))?;
                (16, u64::from_be_bytes(wide.try_into().unwrap_or_default()))
            }
            n => (8, n),
        };
        if size < header {
            return Err(damaged("a box is shorter than its header"));
        }
        if &head[4..8] == b"meta" {
            meta = bytes_at(file, len, at + header, size - header, MAX_META_BYTES)?;
            break;
        }
        at = at.checked_add(size).ok_or(damaged("a box ends beyond the file"))?;
    }
    let meta = meta.ok_or(damaged("no meta box that can be read"))?;
    // A full box: version and flags come first.
    let boxes = children(meta.get(4..).unwrap_or_default());
    let find = |kind: &[u8; 4]| boxes.iter().find(|(k, _)| k == kind).map(|(_, payload)| *payload);

    let properties = find(b"iprp")
        .map(children)
        .and_then(|inner| inner.into_iter().find(|(k, _)| k == b"ipco"))
        .map(|(_, ipco)| children(ipco))
        .unwrap_or_default();
    let side =
        |b: &[u8], i: usize| b.get(i..i + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]));
    let stored = properties
        .iter()
        .filter(|(kind, _)| kind == b"ispe")
        .filter_map(|(_, ispe)| Some([side(ispe, 4)?, side(ispe, 8)?]))
        .max_by_key(|[w, h]| u64::from(*w) * u64::from(*h))
        .ok_or(damaged("no picture size (ispe)"))?;
    let quarter_turned = properties
        .iter()
        .find(|(kind, _)| kind == b"irot")
        .is_some_and(|(_, irot)| irot.first().is_some_and(|angle| angle & 1 == 1));

    let located = find(b"iinf").and_then(exif_item).and_then(|id| extent(find(b"iloc")?, id));
    let exif = match located {
        // The item starts with the offset of the TIFF header behind it.
        Some((offset, length)) if length > 4 => {
            bytes_at(file, len, offset, length, MAX_EXIF_BYTES)?.and_then(|item| {
                let skip = u32::from_be_bytes([item[0], item[1], item[2], item[3]]);
                item.get(4usize.checked_add(usize::try_from(skip).ok()?)?..).map(<[u8]>::to_vec)
            })
        }
        _ => None,
    };
    Ok(Container { format: Format::Heif, stored, exif, quarter_turned: Some(quarter_turned) })
}
