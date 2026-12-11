use super::*;

/// WA-OP-06: the picture of the Dock is square, empty in its corners (the
/// margin of macOS icons) and opaque in its middle.
#[test]
fn wa_op_06_the_icon_is_a_square_picture_with_a_clear_margin() {
    let icon = icon().expect("the icon decodes");
    assert_eq!((icon.width, icon.height), (1024, 1024));
    assert_eq!(icon.rgba.len(), 1024 * 1024 * 4);
    let alpha = |x: usize, y: usize| icon.rgba[(y * 1024 + x) * 4 + 3];
    for (x, y) in [(0, 0), (1023, 0), (0, 1023), (1023, 1023), (40, 512), (512, 40)] {
        assert_eq!(alpha(x, y), 0, "({x}, {y}) is in the margin");
    }
    assert_eq!(alpha(512, 512), 255, "the middle is painted");
    assert_eq!(alpha(160, 512), 255, "the plate reaches Apple's 824 px square");
}

/// The entries of an `.icns` file: four bytes of type, then the entry's
/// length (with these eight bytes) as a big-endian number.
fn entries(icns: &[u8]) -> Vec<(String, &[u8])> {
    assert_eq!(&icns[..4], b"icns");
    let number = |at: usize| {
        let bytes: [u8; 4] = icns[at..at + 4].try_into().expect("four bytes");
        usize::try_from(u32::from_be_bytes(bytes)).expect("a length")
    };
    assert_eq!(number(4), icns.len(), "the header names the file's length");
    let mut found = Vec::new();
    let mut at = 8;
    while at < icns.len() {
        let length = number(at + 4);
        assert!(length >= 8 && at + length <= icns.len(), "entry at {at} fits the file");
        let kind = String::from_utf8_lossy(&icns[at..at + 4]).into_owned();
        found.push((kind, &icns[at + 8..at + length]));
        at += length;
    }
    found
}

/// WA-OP-06: the bundle's icon file holds a picture for every size from the
/// 16 pt of a list in the Finder to the 512 pt at double resolution.
/// `iconutil` stores the two smallest as packed ARGB, the others as PNG.
#[test]
fn wa_op_06_the_icon_file_holds_every_size_of_the_finder() {
    let found = entries(ICNS);
    for kind in ["ic04", "ic05"] {
        let packed = found.iter().find(|(found, _)| found == kind);
        let data = packed.unwrap_or_else(|| panic!("{kind} (16 and 32 px) is missing")).1;
        assert_eq!(&data[..4], b"ARGB", "{kind}");
    }
    // Type → pixels (Apple's icon types with PNG data).
    let sizes = [
        ("ic11", 32),
        ("ic12", 64),
        ("ic07", 128),
        ("ic13", 256),
        ("ic08", 256),
        ("ic14", 512),
        ("ic09", 512),
        ("ic10", 1024),
    ];
    for (kind, pixels) in sizes {
        let data = found
            .iter()
            .find(|(found, _)| found == kind)
            .unwrap_or_else(|| panic!("{kind} is missing"))
            .1;
        assert_eq!(&data[..8], b"\x89PNG\r\n\x1a\n", "{kind} is a PNG");
        // The header chunk follows the signature: width and height.
        let side = |at: usize| u32::from_be_bytes(data[at..at + 4].try_into().expect("4 bytes"));
        assert_eq!((side(16), side(20)), (pixels, pixels), "{kind}");
    }
}

/// WA-OP-05: what the Finder needs to start the app and to show its icon.
#[test]
fn wa_op_05_the_property_list_names_executable_icon_and_version() {
    let plist = info_plist();
    let entry = |key: &str, text: &str| format!("\t<key>{key}</key>\n\t<string>{text}</string>\n");
    for (key, text) in [
        ("CFBundleExecutable", "qoob3d"),
        ("CFBundleIconFile", "qoob3d.icns"),
        ("CFBundleIdentifier", "com.coqoon.qoob3d"),
        ("CFBundleName", "QOOB3D"),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleShortVersionString", env!("CARGO_PKG_VERSION")),
    ] {
        assert!(plist.contains(&entry(key, text)), "{key}:\n{plist}");
    }
    assert!(plist.contains("<key>NSHighResolutionCapable</key>\n\t<true/>"), "{plist}");
    assert!(plist.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist "));
    assert!(plist.ends_with("</dict>\n</plist>\n"));
}
