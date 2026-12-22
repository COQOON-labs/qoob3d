# Test fixtures

## `bambu_two_objects.3mf`

Written by Bambu Studio 02.09.01.70 (`BambuStudio --export-3mf`) from two binary STLs that
`qoob3d export --format stl` wrote for parts of the reference project `models/`. It is a
third-party file: deflated ZIP entries, the production extension (`p:path` components in
`3D/Objects/object_*.model`), component and build item transforms, thumbnails and slicer
metadata.

| Object | Source | Shape | Size (mm) | Volume (mm³) | Faces | Edges |
| --- | --- | --- | --- | --- | --- | --- |
| `Block.stl` | `box(40, 30, 10)` | box | 40 × 30 × 10 | 12000 | 6 | 12 |
| `Angle.stl` | `extrude(polygon([[0, 0], [30, 0], [30, 4], [4, 4], [4, 20], [0, 20]]), 15)` | L-profile prism | 30 × 20 × 15 | 2760 | 8 | 18 |

Bambu Studio centres each mesh on its own origin and places it with the component and build
item transforms; both objects stand on z = 0.

## `photo/`

Seven pictures of 64 × 48 pixels for the photo reader (`tests/photo.rs`), none of them
written by QOOB3D: the JPEG and PNG files by Pillow 12.3 (little-endian EXIF), the HEIC
files by macOS `sips -s format heic <jpg> --out <heic>` from the JPEG of the same name
(big-endian EXIF in an `Exif` item, the quarter turn as an `irot` property).

| File | EXIF |
| --- | --- |
| `upright.jpg`, `upright.png`, `upright.heic` | Make `Qoob Optics`, Model `Testcam 5`, Orientation 1, DateTimeOriginal `2026:08:14 10:22:33`, FocalLength 57/10, FocalLengthIn35mmFilm 26, PixelX/YDimension 64/48, LensModel `Testcam 5 back camera 5.7mm f/1.8` |
| `turned.jpg`, `turned.heic` | the same with Orientation 6 (displayed 48 × 64) |
| `sensor.jpg` | no FocalLengthIn35mmFilm; FocalPlaneX/YResolution 6400/76 and 4800/57 per cm (a sensor of 7.6 × 5.7 mm, diagonal 9.5 mm) |
| `plain.jpg` | no EXIF block |

The Pillow calls, for a picture `im` and `e = Image.Exif()`, `sub = e.get_ifd(0x8769)`:
`e[0x010F]`, `e[0x0110]`, `e[0x0112]`, `sub[0x9003]`, `sub[0x920A] = IFDRational(57, 10)`,
`sub[0xA002]`, `sub[0xA003]`, `sub[0xA434]`, `sub[0xA405] = 26` or
`sub[0xA20E] = IFDRational(6400, 76)`, `sub[0xA20F] = IFDRational(4800, 57)`, `sub[0xA210] = 3`;
then `im.save(path, exif=e, quality=60)`.
