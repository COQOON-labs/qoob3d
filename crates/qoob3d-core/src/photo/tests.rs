use std::io::Cursor;

use super::*;

/// A TIFF structure with one directory and an EXIF directory behind it,
/// in either byte order: `(tag, type, count, value bytes)`; values longer
/// than four bytes go behind the directories.
fn tiff(
    little: bool,
    ifd0: &[(u16, u16, u32, Vec<u8>)],
    sub: &[(u16, u16, u32, Vec<u8>)],
) -> Vec<u8> {
    let u16b = |v: u16| if little { v.to_le_bytes() } else { v.to_be_bytes() };
    let u32b = |v: u32| if little { v.to_le_bytes() } else { v.to_be_bytes() };
    let first = 8u32;
    let second = first + 2 + 12 * (ifd0.len() as u32 + 1) + 4;
    let mut data_at = second + 2 + 12 * sub.len() as u32 + 4;
    let mut out = Vec::new();
    out.extend(if little { *b"II" } else { *b"MM" });
    out.extend(u16b(42));
    out.extend(u32b(first));
    let mut data = Vec::new();
    let mut directory = |entries: Vec<(u16, u16, u32, Vec<u8>)>, out: &mut Vec<u8>| {
        out.extend(u16b(entries.len() as u16));
        for (tag, kind, count, value) in entries {
            out.extend(u16b(tag));
            out.extend(u16b(kind));
            out.extend(u32b(count));
            if value.len() <= 4 {
                let mut inline = value.clone();
                inline.resize(4, 0);
                out.extend(inline);
            } else {
                out.extend(u32b(data_at));
                data_at += value.len() as u32;
                data.extend(value);
            }
        }
        out.extend(u32b(0));
    };
    let mut entries = ifd0.to_vec();
    entries.push((0x8769, 4, 1, u32b(second).to_vec()));
    directory(entries, &mut out);
    directory(sub.to_vec(), &mut out);
    out.extend(data);
    out
}

fn short(little: bool, v: u16) -> Vec<u8> {
    if little { v.to_le_bytes().to_vec() } else { v.to_be_bytes().to_vec() }
}

fn rational(little: bool, n: u32, d: u32) -> Vec<u8> {
    let b = |v: u32| if little { v.to_le_bytes() } else { v.to_be_bytes() };
    [b(n), b(d)].concat()
}

/// A JPEG of `w` x `h` with the segments `before` in front of its frame.
fn jpeg_with(before: &[(u8, Vec<u8>)], w: u16, h: u16) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    let mut segment = |marker: u8, payload: &[u8]| {
        out.extend([0xFF, marker]);
        out.extend(((payload.len() + 2) as u16).to_be_bytes());
        out.extend(payload);
    };
    for (marker, payload) in before {
        segment(*marker, payload);
    }
    let mut frame = vec![8];
    frame.extend(h.to_be_bytes());
    frame.extend(w.to_be_bytes());
    frame.extend([3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
    // A progressive frame (SOF2) counts as well.
    segment(0xC2, &frame);
    out.extend([0xFF, 0xDA, 0, 2, 0xFF, 0xD9]);
    out
}

fn exif_segment(tiff: &[u8]) -> (u8, Vec<u8>) {
    (0xE1, [b"Exif\0\0".as_slice(), tiff].concat())
}

fn info(bytes: &[u8]) -> Result<PhotoInfo, PhotoError> {
    read(&mut Cursor::new(bytes), bytes.len() as u64)
}

/// AG-PH-01: both byte orders, segments before the EXIF block, a signed
/// rational and a text without its closing NUL.
#[test]
fn a_jpeg_is_read_in_both_byte_orders_behind_other_segments() {
    for little in [true, false] {
        let block = tiff(
            little,
            &[(0x010F, 2, 5, b"Maker".to_vec()), (0x0112, 3, 1, short(little, 8))],
            &[
                (0x920A, 5, 1, rational(little, 850, 10)),
                (0xA405, 3, 1, short(little, 127)),
                (0xA404, 5, 1, rational(little, 3, 2)),
                (0x9206, 5, 1, rational(little, 25, 10)),
            ],
        );
        let xmp = (0xE1, b"http://ns.adobe.com/xap/1.0/\0<x/>".to_vec());
        let jfif = (0xE0, b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0".to_vec());
        let photo = info(&jpeg_with(&[jfif, xmp, exif_segment(&block)], 600, 400)).expect("read");
        // Orientation 8 is a quarter turn: 400 wide, 600 high.
        assert_eq!(
            (photo.format, photo.size, photo.orientation),
            (Format::Jpeg, [400, 600], Some(8))
        );
        assert_eq!(photo.make.as_deref(), Some("Maker"), "little {little}");
        assert_eq!(photo.focal_mm, Some(85.0));
        assert_eq!(photo.focal_35mm, Some((127.0, FocalSource::Exif)));
        assert_eq!((photo.digital_zoom, photo.subject_distance_m), (Some(1.5), Some(2.5)));
    }
}

/// AG-PH-01: what an EXIF block claims is checked against its bytes.
#[test]
fn an_exif_block_that_points_outside_itself_gives_no_values() {
    // A focal length whose rational lies behind the end, one with a zero
    // denominator, an orientation that is none, and a text of control
    // characters only.
    let mut block = tiff(
        true,
        &[(0x0112, 3, 1, short(true, 42)), (0x0110, 2, 4, vec![1, 2, 3, 0])],
        &[(0x920A, 5, 1, rational(true, 50, 0)), (0xA405, 3, 0, vec![])],
    );
    let photo = info(&jpeg_with(&[exif_segment(&block)], 32, 16)).expect("read");
    assert_eq!((photo.size, photo.orientation, photo.model), ([32, 16], None, None));
    assert_eq!((photo.focal_mm, photo.focal_35mm), (None, None));
    // The EXIF directory pointer aimed far outside: no tags, no panic.
    let pointer = block.len() - 20;
    block[pointer..pointer + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    block.truncate(block.len() - 8);
    let photo = info(&jpeg_with(&[exif_segment(&block)], 32, 16)).expect("read");
    assert_eq!(photo.focal_mm, None);
    // No TIFF at all behind `Exif\0\0`.
    let photo = info(&jpeg_with(&[exif_segment(b"XX\0*")], 32, 16)).expect("read");
    assert_eq!((photo.size, photo.make), ([32, 16], None));
    // A directory that claims 65535 entries is read as far as it goes.
    let mut many = tiff(true, &[(0x0112, 3, 1, short(true, 3))], &[]);
    many[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
    let photo = info(&jpeg_with(&[exif_segment(&many)], 32, 16)).expect("read");
    assert_eq!(photo.orientation, Some(3));
}

#[test]
fn a_jpeg_without_a_frame_and_broken_containers_are_malformed() {
    let no_frame = [0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0xFF, 0xDA, 0, 2];
    assert!(matches!(info(&no_frame), Err(PhotoError::Malformed("JPEG", _))));
    let short_segment = [0xFF, 0xD8, 0xFF, 0xE0, 0, 1, 0, 0];
    assert!(matches!(info(&short_segment), Err(PhotoError::Malformed("JPEG", _))));
    let no_marker = [0xFF, 0xD8, 0x12, 0x34, 0, 4, 0, 0];
    assert!(matches!(info(&no_marker), Err(PhotoError::Malformed("JPEG", _))));
    let png_without_header = b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\xae\x42\x60\x82";
    assert!(matches!(info(png_without_header), Err(PhotoError::Malformed("PNG", _))));
    let heif_without_meta = b"\0\0\0\x0cftypheic\0\0\0\x08free";
    assert!(matches!(info(heif_without_meta), Err(PhotoError::Malformed("HEIF", _))));
    // A box that claims to be shorter than its own header.
    let heif_short_box = b"\0\0\0\x0cftypheic\0\0\0\x04free";
    assert!(matches!(info(heif_short_box), Err(PhotoError::Malformed("HEIF", _))));
}
