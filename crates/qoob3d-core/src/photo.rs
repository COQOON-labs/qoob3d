//! What a photo says about its camera (AG-PH-01, ADR-0058): pixel size as
//! displayed, focal length and its 35 mm equivalent, camera and lens names,
//! read from JPEG, HEIF/HEIC and PNG files by hand: the header, the EXIF
//! block (a TIFF structure) and nothing of the pixels. [`solve`] finds the
//! camera of a photo from points whose place in the model is known.
//!
//! A reader of foreign bytes: every offset and count is checked against
//! what was read, nothing is allocated beyond the limits below, and a file
//! that does not hold together is an error, never a panic.

mod exif;
mod heif;
pub mod optics;
pub mod outline;
pub mod solve;

use std::io::{Read, Seek, SeekFrom};

use thiserror::Error;

/// The diagonal of the 35 mm film frame (36 x 24 mm), mm: a "35 mm
/// equivalent" focal length sees on the image diagonal what that lens sees
/// on this one.
pub const FILM_DIAGONAL_MM: f64 = 43.266_615_305_567_87;

/// Largest EXIF block read (JPEG allows 64 KiB; HEIF and PNG more).
const MAX_EXIF_BYTES: u64 = 1 << 20;
/// Largest `meta` box of a HEIF file read.
const MAX_META_BYTES: u64 = 8 << 20;
/// Segments, chunks or boxes looked at before a file counts as malformed.
const MAX_PIECES: usize = 10_000;

#[derive(Debug, Error)]
pub enum PhotoError {
    #[error("not a JPEG, HEIF/HEIC or PNG file")]
    Unsupported,
    #[error("the {0} file is damaged: {1}")]
    Malformed(&'static str, &'static str),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Heif,
    Png,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Jpeg => "jpeg",
            Format::Heif => "heif",
            Format::Png => "png",
        }
    }
}

/// Where a 35 mm equivalent focal length comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocalSource {
    /// The EXIF tag `FocalLengthIn35mmFilm`.
    Exif,
    /// Focal length and sensor size (EXIF focal plane resolution).
    Sensor,
}

/// What a photo file says about the picture and its camera.
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoInfo {
    pub format: Format,
    /// Width and height in pixels as the picture is displayed (turned as
    /// its orientation says).
    pub size: [u32; 2],
    /// The EXIF orientation (1 to 8), if the file has one.
    pub orientation: Option<u16>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    /// `DateTimeOriginal` as the camera wrote it.
    pub taken: Option<String>,
    /// The focal length of the lens, mm.
    pub focal_mm: Option<f64>,
    /// The 35 mm equivalent focal length, mm.
    pub focal_35mm: Option<(f64, FocalSource)>,
    /// The digital zoom factor, if the camera states one.
    pub digital_zoom: Option<f64>,
    /// The distance the camera focused at, m.
    pub subject_distance_m: Option<f64>,
}

impl PhotoInfo {
    /// The vertical field of view of the displayed picture in degrees, from
    /// the 35 mm equivalent focal length.
    pub fn fov_y_deg(&self) -> Option<f64> {
        let (focal, _) = self.focal_35mm?;
        let [w, h] = self.size.map(f64::from);
        Some(solve::fov_y(focal * w.hypot(h) / FILM_DIAGONAL_MM, h).to_degrees())
    }
}

/// What the container says: stored pixel size, the EXIF block and whether
/// the container itself turns the picture by a quarter (HEIF `irot`).
struct Container {
    format: Format,
    stored: [u32; 2],
    exif: Option<Vec<u8>>,
    quarter_turned: Option<bool>,
}

/// Reads the facts of the photo in `file` (`len` bytes long).
///
/// # Errors
/// Not one of the supported formats, a damaged file, or reading fails.
pub fn read<R: Read + Seek>(file: &mut R, len: u64) -> Result<PhotoInfo, PhotoError> {
    let mut head = [0u8; 12];
    let got = read_up_to(file, &mut head)?;
    let head = &head[..got];
    let container = if head.starts_with(&[0xFF, 0xD8]) {
        jpeg(file, len)?
    } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(file, len)?
    } else if head.len() == 12 && &head[4..8] == b"ftyp" {
        heif::read(file, len)?
    } else {
        return Err(PhotoError::Unsupported);
    };
    let exif = container.exif.as_deref().and_then(exif::parse).unwrap_or_default();
    // A container that turns the picture itself overrules the EXIF tag.
    let turned = container
        .quarter_turned
        .unwrap_or_else(|| exif.orientation.is_some_and(|o| (5..=8).contains(&o)));
    let [w, h] = container.stored;
    let focal_35mm = exif
        .focal_35mm
        .map(|focal| (focal, FocalSource::Exif))
        .or_else(|| exif.focal_from_sensor(container.stored).map(|f| (f, FocalSource::Sensor)));
    Ok(PhotoInfo {
        format: container.format,
        size: if turned { [h, w] } else { [w, h] },
        orientation: exif.orientation,
        make: exif.make,
        model: exif.model,
        lens: exif.lens,
        taken: exif.taken,
        focal_mm: exif.focal_mm,
        focal_35mm,
        digital_zoom: exif.digital_zoom,
        subject_distance_m: exif.subject_distance_m,
    })
}

/// Fills `buf` as far as the file goes; the bytes read.
fn read_up_to<R: Read>(file: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        match file.read(&mut buf[got..])? {
            0 => break,
            n => got += n,
        }
    }
    Ok(got)
}

/// `count` bytes at `offset`, if the file (`len` bytes) holds them and they
/// are at most `limit`.
fn bytes_at<R: Read + Seek>(
    file: &mut R,
    len: u64,
    offset: u64,
    count: u64,
    limit: u64,
) -> std::io::Result<Option<Vec<u8>>> {
    if count > limit || offset.checked_add(count).is_none_or(|end| end > len) {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0; count as usize];
    Ok((read_up_to(file, &mut bytes)? == bytes.len()).then_some(bytes))
}

/// JPEG: the segments up to the image data. `APP1` with `Exif\0\0` is the
/// EXIF block, a start-of-frame segment has the size.
fn jpeg<R: Read + Seek>(file: &mut R, len: u64) -> Result<Container, PhotoError> {
    let damaged = |what| PhotoError::Malformed("JPEG", what);
    let (mut at, mut stored, mut exif) = (2u64, None, None);
    for _ in 0..MAX_PIECES {
        let Some(head) = bytes_at(file, len, at, 4, 4)? else { break };
        if head[0] != 0xFF {
            return Err(damaged("a segment does not start with FF"));
        }
        let marker = head[1];
        match marker {
            // Fill bytes and markers without a length.
            0xFF => {
                at += 1;
                continue;
            }
            0x01 | 0xD0..=0xD8 => {
                at += 2;
                continue;
            }
            // Image data or the end: nothing of interest follows.
            0xD9 | 0xDA => break,
            _ => {}
        }
        let size = u64::from(u16::from_be_bytes([head[2], head[3]]));
        if size < 2 {
            return Err(damaged("a segment is shorter than its length field"));
        }
        let (payload, count) = (at + 4, size - 2);
        let frame = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if frame && stored.is_none() {
            let bytes = bytes_at(file, len, payload, 5, 5)?.ok_or(damaged("the frame is cut"))?;
            let side = |i: usize| u32::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
            stored = Some([side(3), side(1)]);
        } else if marker == 0xE1 && exif.is_none() {
            let bytes = bytes_at(file, len, payload, count, MAX_EXIF_BYTES)?
                .ok_or(damaged("a segment is cut"))?;
            exif = bytes.strip_prefix(b"Exif\0\0").map(<[u8]>::to_vec);
        }
        at = payload + count;
    }
    let stored = stored.ok_or(damaged("no frame with the picture's size"))?;
    Ok(Container { format: Format::Jpeg, stored, exif, quarter_turned: None })
}

/// PNG: the chunks; `IHDR` has the size, `eXIf` the EXIF block.
fn png<R: Read + Seek>(file: &mut R, len: u64) -> Result<Container, PhotoError> {
    let damaged = |what| PhotoError::Malformed("PNG", what);
    let (mut at, mut stored, mut exif) = (8u64, None, None);
    for _ in 0..MAX_PIECES {
        let Some(head) = bytes_at(file, len, at, 8, 8)? else { break };
        let count = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
        let payload = at + 8;
        match &head[4..8] {
            b"IHDR" => {
                let bytes = bytes_at(file, len, payload, 8, 8)?.ok_or(damaged("IHDR is cut"))?;
                let side = |i: usize| {
                    u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]])
                };
                stored = Some([side(0), side(4)]);
            }
            b"eXIf" => exif = bytes_at(file, len, payload, count, MAX_EXIF_BYTES)?,
            b"IEND" => break,
            _ => {}
        }
        // Data and its CRC.
        at = payload + count + 4;
    }
    let stored = stored.ok_or(damaged("no IHDR chunk"))?;
    Ok(Container { format: Format::Png, stored, exif, quarter_turned: None })
}

#[cfg(test)]
mod tests;
