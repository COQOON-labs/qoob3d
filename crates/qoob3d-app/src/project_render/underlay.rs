//! The photo under a picture (AG-MC-23, ADR-0058): decoded, turned as its
//! orientation says and scaled to the picture. PNG is decoded here; JPEG
//! and HEIC go through the system tool `sips` where it exists (macOS),
//! which writes a PNG with the stored pixels and the orientation.

use std::io::Cursor;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context as _, bail};
use qoob3d_core::photo::{self, Format};

/// The system's picture converter.
const SIPS: &str = "/usr/bin/sips";
/// Largest decoded photo: 100 megapixels of RGBA.
const MAX_BYTES: usize = 400_000_000;

/// Pixels as RGBA rows.
#[derive(Debug, Clone, PartialEq)]
struct Pixels {
    size: [usize; 2],
    rgba: Vec<u8>,
}

/// The PNG `bytes` as RGBA.
fn decoded(bytes: &[u8]) -> anyhow::Result<Pixels> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().context("reading the PNG header")?;
    let needed = reader.output_buffer_size().filter(|n| *n <= MAX_BYTES);
    let mut buffer = vec![0; needed.context("the picture is larger than 100 megapixels")?];
    let frame = reader.next_frame(&mut buffer).context("decoding the PNG")?;
    let size = [frame.width as usize, frame.height as usize];
    let pixels = &buffer[..frame.buffer_size()];
    let rgba: Vec<u8> = match frame.color_type {
        png::ColorType::Rgba => pixels.to_vec(),
        png::ColorType::Rgb => {
            pixels.as_chunks::<3>().0.iter().flat_map(|[r, g, b]| [*r, *g, *b, 255]).collect()
        }
        png::ColorType::Grayscale => pixels.iter().flat_map(|v| [*v, *v, *v, 255]).collect(),
        png::ColorType::GrayscaleAlpha => {
            pixels.as_chunks::<2>().0.iter().flat_map(|[v, a]| [*v, *v, *v, *a]).collect()
        }
        png::ColorType::Indexed => bail!("the PNG decoder left a palette"),
    };
    Ok(Pixels { size, rgba })
}

impl Pixels {
    fn at(&self, x: usize, y: usize) -> [u8; 4] {
        let i = (y * self.size[0] + x) * 4;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]]
    }

    /// The picture as it is displayed for the EXIF orientation
    /// `orientation` (1 to 8; anything else is upright).
    fn turned(self, orientation: u16) -> Self {
        let [w, h] = self.size;
        // The stored pixel shown at column x, row y of the displayed picture.
        let stored: fn(usize, usize, usize, usize) -> (usize, usize) = match orientation {
            2 => |x, y, w, _| (w - 1 - x, y),
            3 => |x, y, w, h| (w - 1 - x, h - 1 - y),
            4 => |x, y, _, h| (x, h - 1 - y),
            5 => |x, y, _, _| (y, x),
            6 => |x, y, _, h| (y, h - 1 - x),
            7 => |x, y, w, h| (w - 1 - y, h - 1 - x),
            8 => |x, y, w, _| (w - 1 - y, x),
            _ => return self,
        };
        let size = if orientation >= 5 { [h, w] } else { [w, h] };
        let mut rgba = Vec::with_capacity(self.rgba.len());
        for y in 0..size[1] {
            for x in 0..size[0] {
                let (sx, sy) = stored(x, y, w, h);
                rgba.extend(self.at(sx, sy));
            }
        }
        Self { size, rgba }
    }

    /// Scaled to `size`: every pixel is the mean of the pixels it covers
    /// (of the nearest one where the picture is enlarged).
    fn scaled(&self, size: [usize; 2]) -> Vec<u8> {
        self.scaled_part(size, [0, 0, size[0], size[1]])
    }

    /// The part `[x, y, width, height]` of the picture scaled to `size`,
    /// without scaling the rest.
    fn scaled_part(&self, size: [usize; 2], part: [usize; 4]) -> Vec<u8> {
        let span = |i: usize, from: usize, to: usize| {
            let start = (i * from / to).min(from - 1);
            (start, ((i + 1) * from).div_ceil(to).clamp(start + 1, from))
        };
        let [left, top, width, height] = part;
        let mut rgba = Vec::with_capacity(width * height * 4);
        for y in top..top + height {
            let (y0, y1) = span(y, self.size[1], size[1]);
            for x in left..left + width {
                let (x0, x1) = span(x, self.size[0], size[0]);
                let mut sum = [0u64; 3];
                for sy in y0..y1 {
                    for sx in x0..x1 {
                        let pixel = self.at(sx, sy);
                        for k in 0..3 {
                            sum[k] += u64::from(pixel[k]);
                        }
                    }
                }
                let count = ((y1 - y0) * (x1 - x0)) as u64;
                rgba.extend(sum.map(|v| ((v + count / 2) / count) as u8));
                rgba.push(255);
            }
        }
        rgba
    }
}

/// The photo `file` as a PNG: its own bytes, or what `sips` makes of a
/// JPEG or HEIC (written into `scratch` and removed again).
fn as_png(file: &Path, scratch: &Path) -> anyhow::Result<Vec<u8>> {
    let mut opened = std::fs::File::open(file)?;
    let len = opened.metadata()?.len();
    let format = photo::read(&mut opened, len)?.format;
    if format == Format::Png {
        return Ok(std::fs::read(file)?);
    }
    if !Path::new(SIPS).is_file() {
        bail!(
            "a {} photo is decoded by the macOS tool sips, which this system does not have: \
             convert the photo to PNG",
            format.name()
        );
    }
    std::fs::create_dir_all(scratch)?;
    let converted = scratch.join(format!("underlay-{}.png", std::process::id()));
    let done = Command::new(SIPS)
        .args(["-s", "format", "png"])
        .arg(file)
        .arg("--out")
        .arg(&converted)
        .stdin(Stdio::null())
        .output()
        .context("starting sips")?;
    let bytes = std::fs::read(&converted);
    let _ = std::fs::remove_file(&converted);
    if !done.status.success() {
        bail!("sips could not decode it: {}", String::from_utf8_lossy(&done.stderr).trim());
    }
    bytes.context("sips wrote no picture")
}

/// The photo `file` as opaque RGBA of `size` pixels, as it is displayed;
/// with `crop` only that part `[x, y, width, height]` of those pixels.
///
/// # Errors
/// The file is no photo, cannot be decoded here, or its aspect ratio is
/// not that of `size` (within a pixel).
pub(super) fn load(
    file: &Path,
    scratch: &Path,
    size: [u32; 2],
    crop: Option<[u32; 4]>,
) -> anyhow::Result<Vec<u8>> {
    let png = as_png(file, scratch)?;
    // `sips` hands the orientation on in the PNG it writes.
    let orientation = photo::read(&mut Cursor::new(&png), png.len() as u64)?.orientation;
    let shown = decoded(&png)?.turned(orientation.unwrap_or(1));
    let [w, h] = shown.size;
    let size = size.map(|v| v as usize);
    let fitting = (size[0] * h).div_ceil(w).abs_diff(size[1]) <= 1
        || (size[0] * h / w).abs_diff(size[1]) <= 1;
    if !fitting {
        bail!(
            "the photo is {w} x {h} pixels, the picture {} x {}: give the picture the photo's \
             aspect ratio, e.g. {} x {}",
            size[0],
            size[1],
            size[0],
            (size[0] * h + w / 2) / w
        );
    }
    Ok(match crop {
        Some(part) => shown.scaled_part(size, part.map(|v| v as usize)),
        None => shown.scaled(size),
    })
}

#[cfg(test)]
mod tests;
