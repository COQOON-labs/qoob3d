//! Headless smoke test: renders a cube offscreen and checks the pixels.
//! Skipped when no GPU adapter is available, unless QOOB3D_REQUIRE_GPU is set.
//! Set `QOOB3D_TEST_IMAGE_DIR` to also write the frame as PNG.

use qoob3d_core::{ShapeMesh, TriMesh};
use qoob3d_render::headless::{HeadlessGpu, read_rgba8};
use qoob3d_render::{COLOR_FORMAT, Camera, SceneOptions, ViewportRenderer, wgpu};

const W: u32 = 320;
const H: u32 = 200;

/// The scene rendered without grid, fitted; `None` without a GPU.
fn rendered(scene: &ShapeMesh, name: &str) -> Option<Vec<u8>> {
    let mut camera = Camera::default();
    camera.fit(scene.faces.bounds().expect("a scene with faces"), W as f32 / H as f32);
    rendered_with(scene, name, &camera, None)
}

/// The scene from `camera` without grid, cut by `section` if given; `None`
/// without a GPU.
fn rendered_with(
    scene: &ShapeMesh,
    name: &str,
    camera: &Camera,
    section: Option<[f32; 4]>,
) -> Option<Vec<u8>> {
    let options = SceneOptions { show_grid: false, section, ..SceneOptions::new(None) };
    rendered_as(scene, name, camera, &options)
}

/// The scene from `camera` as `options` say; `None` without a GPU.
fn rendered_as(
    scene: &ShapeMesh,
    name: &str,
    camera: &Camera,
    options: &SceneOptions<'_>,
) -> Option<Vec<u8>> {
    let gpu = match HeadlessGpu::new() {
        Ok(gpu) => gpu,
        // `cargo xtask check` sets QOOB3D_REQUIRE_GPU so the test cannot pass
        // silently there (ADR-0013); elsewhere (e.g. CI without a software
        // rasteriser) a missing GPU skips it.
        Err(err) if std::env::var_os("QOOB3D_REQUIRE_GPU").is_some() => {
            panic!("GPU required but unavailable: {err}")
        }
        Err(err) => {
            eprintln!("skipping: {err}");
            return None;
        }
    };
    let (device, queue) = (&gpu.device, &gpu.queue);
    assert_eq!(COLOR_FORMAT, wgpu::TextureFormat::Rgba8UnormSrgb);

    let mut renderer = ViewportRenderer::new(device);
    renderer.set_scene(device, scene);
    let (view, recreated) = renderer.render(device, queue, [W, H], camera, options);
    assert!(recreated);
    let pixels = read_rgba8(device, queue, view.texture());
    if let Ok(dir) = std::env::var("QOOB3D_TEST_IMAGE_DIR") {
        write_png(&format!("{dir}/{name}.png"), &pixels);
    }
    Some(pixels)
}

fn pixel(pixels: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2]]
}

#[test]
fn cube_is_drawn_over_background() {
    let scene = ShapeMesh { faces: cube(20.0), ..Default::default() };
    let Some(pixels) = rendered(&scene, "offscreen_cube") else { return };
    let center = pixel(&pixels, W / 2, H / 2);
    let corner = pixel(&pixels, 2, 2);
    let luminance = |p: [u8; 3]| p.iter().map(|&c| c as u32).sum::<u32>();

    assert!(luminance(corner) < 3 * 80, "background should be dark, got {corner:?}");
    assert!(
        luminance(center) > luminance(corner) + 3 * 40,
        "cube should be clearly brighter than background: center {center:?}, corner {corner:?}"
    );
}

/// AG-PJ-07: a part that declares a colour is drawn in it; the theme's body
/// colour stays for the others.
#[test]
fn a_tinted_part_is_drawn_in_its_colour() {
    let plain = ShapeMesh { faces: cube(20.0), ..Default::default() };
    let red = plain.clone().tinted(Some([0xC0, 0x20, 0x20, 255]));
    let (Some(plain), Some(red)) =
        (rendered(&plain, "offscreen_plain"), rendered(&red, "offscreen_red"))
    else {
        return;
    };
    let [r, g, b] = pixel(&red, W / 2, H / 2).map(i32::from);
    assert!(r > g + 60 && r > b + 60, "the tinted cube is red: {:?}", [r, g, b]);
    let [r, g, b] = pixel(&plain, W / 2, H / 2).map(i32::from);
    assert!(
        (r - g).abs() < 40 && r < b + 40,
        "the plain cube keeps the theme colour: {:?}",
        [r, g, b]
    );
    assert_eq!(pixel(&red, 2, 2), pixel(&plain, 2, 2), "the background is the same");
}

/// The pixel where `camera` shows the world point `p`.
fn pixel_at(pixels: &[u8], camera: &Camera, p: [f32; 3]) -> [u8; 3] {
    let ndc = camera.project(p.into(), W as f32 / H as f32).expect("in front of the camera");
    let x = ((ndc.x * 0.5 + 0.5) * W as f32) as u32;
    let y = ((0.5 - ndc.y * 0.5) * H as f32) as u32;
    pixel(pixels, x.min(W - 1), y.min(H - 1))
}

/// The orange of cut material, against the grey of a lit face.
fn is_cut_colour(p: [u8; 3]) -> bool {
    let [r, g, b] = p.map(i32::from);
    r > 180 && r > g + 60 && g > b + 40
}

/// AG-MC-18: a section cuts bodies at a plane; the material in the plane
/// shows in the flat cut colour, a cavity shows its inside.
#[test]
fn a_section_fills_the_cut_material_and_opens_the_cavity() {
    // A cube of 20 mm (z from 0 to 20) with a cavity of 10 mm in its middle.
    let mut hollow = cube(20.0);
    let mut cavity = cube(10.0);
    for p in &mut cavity.positions {
        p[2] += 5.0;
    }
    let base = hollow.positions.len() as u32;
    hollow.positions.extend(&cavity.positions);
    hollow.normals.extend(cavity.normals.iter().map(|n| n.map(|c| -c)));
    // Reversed winding: the skin of the cavity faces into it.
    hollow.indices.extend(
        cavity
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|t| [t[0] + base, t[2] + base, t[1] + base]),
    );
    let scene = ShapeMesh { faces: hollow, ..Default::default() };
    // From +X, looking at the plane x = 0; what lies at x > 0 is cut away.
    let mut camera = Camera::default();
    camera.look_from([1.0, 0.0, 0.0].into());
    camera.fit(scene.faces.bounds().expect("bounds"), W as f32 / H as f32);
    let section = Some([1.0, 0.0, 0.0, 0.0]);
    let (Some(cut), Some(whole)) = (
        rendered_with(&scene, "offscreen_section", &camera, section),
        rendered_with(&scene, "offscreen_section_off", &camera, None),
    ) else {
        return;
    };
    // The wall between skin and cavity (y from 5 to 10) is cut material.
    for wall in [[0.0, 7.5, 10.0], [0.0, -7.5, 10.0], [0.0, 0.0, 2.5], [0.0, 0.0, 17.5]] {
        let p = pixel_at(&cut, &camera, wall);
        assert!(is_cut_colour(p), "the wall at {wall:?} is cut material, got {p:?}");
    }
    // In the middle one looks into the cavity, at its lit far side.
    let middle = pixel_at(&cut, &camera, [0.0, 0.0, 10.0]);
    assert!(!is_cut_colour(middle), "the cavity is open, got {middle:?}");
    let [r, g, b] = middle.map(i32::from);
    assert!((r - g).abs() < 40 && r + g + b > 3 * 40, "a lit grey face, got {middle:?}");
    // Without the section the same pixels show the closed outside.
    for p in [[10.0, 7.5, 10.0], [10.0, 0.0, 10.0]] {
        assert!(!is_cut_colour(pixel_at(&whole, &camera, p)), "no cut without a section");
    }
    assert_eq!(pixel(&cut, 2, 2), pixel(&whole, 2, 2), "the background is the same");
}

/// AG-MC-17: the camera of a photo shows a point where the pinhole model
/// puts it.
#[test]
fn a_photo_camera_shows_the_cube_where_it_stands() {
    let scene =
        ShapeMesh { faces: cube(20.0), ..Default::default() }.tinted(Some([200, 30, 30, 255]));
    // 200 mm in front of the cube's face y = -10, at half its height; a
    // vertical field of view of 2 atan(0.1): 40 mm of height at 200 mm, so
    // the cube of 20 mm fills the middle half of the image height.
    let eye = [0.0, -210.0, 10.0];
    let camera = Camera::looking(eye.into(), [0.0, 0.0, 10.0].into(), 0.0, 2.0 * 0.1f32.atan())
        .expect("eye and target differ");
    let Some(pixels) = rendered_with(&scene, "offscreen_photo", &camera, None) else { return };
    let is_cube = |p: [u8; 3]| i32::from(p[0]) > i32::from(p[1]) + 60;
    assert!(is_cube(pixel(&pixels, W / 2, H / 2)), "the cube is in the middle");
    // Top and bottom edge of the cube at a quarter and three quarters of
    // the height (y down): 5 px inside it is cube, 5 px outside background.
    let (top, bottom) = (H / 4, 3 * H / 4);
    assert!(is_cube(pixel(&pixels, W / 2, top + 5)) && is_cube(pixel(&pixels, W / 2, bottom - 5)));
    assert!(
        !is_cube(pixel(&pixels, W / 2, top - 5)) && !is_cube(pixel(&pixels, W / 2, bottom + 5))
    );
    // 20 mm wide is half the image height in pixels: H / 2 = 100 px.
    let (left, right) = (W / 2 - H / 4, W / 2 + H / 4);
    assert!(is_cube(pixel(&pixels, left + 5, H / 2)) && is_cube(pixel(&pixels, right - 5, H / 2)));
    assert!(
        !is_cube(pixel(&pixels, left - 5, H / 2)) && !is_cube(pixel(&pixels, right + 5, H / 2))
    );
}

/// The camera of the tests below: 200 mm in front of the face y = -10 of
/// the 20 mm cube, at half its height, 40 mm of height at that distance:
/// the face covers the columns 110 to 210 and the rows 50 to 150.
fn front_camera() -> Camera {
    Camera::looking([0.0, -210.0, 10.0].into(), [0.0, 0.0, 10.0].into(), 0.0, 2.0 * 0.1f32.atan())
        .expect("eye and target differ")
}

fn rgba(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * W + x) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
}

/// AG-MC-22: without a backdrop there is nothing but the bodies, and the
/// rest of the picture is transparent, also where the bed and its grid
/// would be.
#[test]
fn without_a_backdrop_only_the_bodies_are_opaque() {
    let scene =
        ShapeMesh { faces: cube(20.0), ..Default::default() }.tinted(Some([200, 30, 30, 255]));
    let bed = qoob3d_core::PrinterProfile::default_profile().bed();
    let options = SceneOptions { backdrop: false, ..SceneOptions::new(Some(&bed)) };
    let Some(pixels) = rendered_as(&scene, "offscreen_plain", &front_camera(), &options) else {
        return;
    };
    let inside = rgba(&pixels, W / 2, H / 2);
    assert!(inside[3] == 255 && i32::from(inside[0]) > i32::from(inside[1]) + 60, "{inside:?}");
    // Beside and above the cube, and below it where the bed lies in the
    // usual picture (the horizon is row 100, the bed below it).
    for (x, y) in [(20, 20), (300, 100), (160, 30), (40, 180), (160, 190), (300, 160)] {
        assert_eq!(rgba(&pixels, x, y), [0, 0, 0, 0], "({x}, {y}) is empty");
    }
    // With the backdrop every pixel is opaque.
    let usual = SceneOptions::new(Some(&bed));
    let pixels = rendered_as(&scene, "offscreen_backdrop", &front_camera(), &usual).expect("gpu");
    assert!(pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255), "the backdrop is opaque");
}

/// AG-MC-22: an edges-only picture shows the edges in the given colour, the
/// bodies not at all, and no edge behind a body.
#[test]
fn edges_only_draws_the_visible_edges_and_no_body() {
    // The outlines of the front face (y = -10) and of the back face
    // (y = 10). Seen from the front the far one lies inside the near one
    // (at 210 / 230 of its size): hidden by the front face.
    let square = |y: f32| {
        [[-10.0, y, 0.0], [10.0, y, 0.0], [10.0, y, 20.0], [-10.0, y, 20.0], [-10.0, y, 0.0]]
    };
    let mut edges = qoob3d_core::Polylines::default();
    for y in [-10.0, 10.0] {
        edges.points.extend(square(y));
        edges.starts.push(edges.points.len() as u32);
    }
    let scene = ShapeMesh { faces: cube(20.0), edges, ..Default::default() };
    let options = SceneOptions {
        backdrop: false,
        show_grid: false,
        edges_only: Some([1.0, 1.0, 0.0]),
        ..SceneOptions::new(None)
    };
    let Some(pixels) = rendered_as(&scene, "offscreen_edges", &front_camera(), &options) else {
        return;
    };
    // A line of 1.3 px on the border of two pixels covers 0.65 of each:
    // at least half covered, and yellow (premultiplied with that cover).
    let yellow = |p: [u8; 4]| p[0] > 150 && p[1] > 150 && p[2] < 60 && p[3] >= 128;
    // The near outline: columns 110 and 210, rows 50 and 150.
    for (x, y) in [(110, 100), (210, 100), (160, 50), (160, 150)] {
        let hit = (-1i32..=1).any(|d| {
            yellow(rgba(&pixels, (x as i32 + d) as u32, y))
                || yellow(rgba(&pixels, x, (y as i32 + d) as u32))
        });
        assert!(hit, "the edge through ({x}, {y}) is drawn");
    }
    // The face itself is not painted, and the far outline (columns
    // 160 ± 50 * 210 / 230 = 114 and 206, rows 100 ± 46 = 54 and 146) is
    // hidden behind it.
    for (x, y) in [(160, 100), (130, 70), (114, 100), (206, 100), (160, 54), (160, 146)] {
        assert_eq!(rgba(&pixels, x, y), [0, 0, 0, 0], "({x}, {y}) shows nothing");
    }
}

/// AG-MC-24: a lens shift moves the whole picture: by `s` in normalised
/// device coordinates that is `s * W / 2` pixels to the right and
/// `s * H / 2` pixels up.
#[test]
fn a_lens_shift_moves_the_picture() {
    let scene =
        ShapeMesh { faces: cube(20.0), ..Default::default() }.tinted(Some([200, 30, 30, 255]));
    // 0.25 * 160 = 40 px to the right, 0.3 * 100 = 30 px down.
    let options =
        SceneOptions { show_grid: false, lens_shift: [0.25, -0.3], ..SceneOptions::new(None) };
    let Some(pixels) = rendered_as(&scene, "offscreen_shift", &front_camera(), &options) else {
        return;
    };
    let is_cube = |x: u32, y: u32| {
        let p = pixel(&pixels, x, y);
        i32::from(p[0]) > i32::from(p[1]) + 60
    };
    // The face covered the columns 110 to 210 and the rows 50 to 150: now
    // 150 to 250 and 80 to 180.
    assert!(is_cube(155, 130) && is_cube(245, 130) && is_cube(200, 85) && is_cube(200, 175));
    assert!(!is_cube(145, 130) && !is_cube(255, 130) && !is_cube(200, 75) && !is_cube(200, 185));
}

/// A pane of 20 x 20 mm, 1 mm thick, around y = `y` in front of the right
/// half of the cube (x from 0 to 20), in `color`.
fn pane(y: f32, color: [u8; 4]) -> ShapeMesh {
    let mut faces = cube(20.0);
    for p in &mut faces.positions {
        *p = [p[0] + 10.0, p[1] * 0.05 + y, p[2]];
    }
    ShapeMesh { faces, ..Default::default() }.tinted(Some(color))
}

const GLASS: [u8; 4] = [40, 80, 220, 128];

/// AG-RD-02: one looks through a translucent body at what is behind it,
/// through one layer of it, whatever the order of the bodies.
#[test]
fn one_looks_through_a_translucent_body() {
    let cube =
        ShapeMesh { faces: cube(20.0), ..Default::default() }.tinted(Some([200, 30, 30, 255]));
    // The pane at y = -40 is 170 mm from the eye: 100 px * 200 / 170 = 117.6 px
    // wide from column 160, the rows 100 ± 58.8. The cube's face covers the
    // columns 110 to 210.
    let glass = pane(-40.0, GLASS);
    let options = SceneOptions { show_grid: false, ..SceneOptions::new(None) };
    let picture = |parts: &[&ShapeMesh], name: &str| {
        rendered_as(&ShapeMesh::merge(parts.iter().copied()), name, &front_camera(), &options)
    };
    let Some(pixels) = picture(&[&cube, &glass], "offscreen_glass") else { return };
    let [red, through, beside, empty] = [(135, 100), (185, 100), (250, 100), (300, 100)]
        .map(|(x, y)| pixel(&pixels, x, y).map(i32::from));
    assert!(red[0] > red[1] + 60 && red[0] > red[2] + 60, "the cube beside the pane: {red:?}");
    // Through the pane the cube is still there, under the blue of the glass.
    assert!(through[0] > beside[0] + 30, "the cube shows through: {through:?} {beside:?}");
    assert!(through[2] > red[2] + 30, "under the glass: {through:?} {red:?}");
    assert!(through[0] + 30 < red[0], "which covers half of it: {through:?} {red:?}");
    // Beside the cube the pane lies over the background.
    assert!(beside[2] > empty[2] + 30, "glass over the background: {beside:?} {empty:?}");
    let opaque = pane(-40.0, [GLASS[0], GLASS[1], GLASS[2], 255]);
    let solid = picture(&[&cube, &opaque], "offscreen_glass_opaque").expect("gpu");
    let solid = pixel(&solid, 250, 100).map(i32::from);
    assert!(
        beside[2] + 30 < solid[2],
        "but only half as blue as an opaque pane: {beside:?} {solid:?}"
    );

    // The order of the bodies does not change the picture.
    let turned = picture(&[&glass, &cube], "offscreen_glass_first").expect("gpu");
    assert!(turned == pixels, "the pane first gives the same picture");
    // A second pane behind the first (smaller in the picture) adds nothing:
    // one layer of glass, then what is opaque.
    let second = pane(-30.0, GLASS);
    for parts in [[&cube, &glass, &second], [&second, &cube, &glass]] {
        let two = picture(&parts, "offscreen_glass_two").expect("gpu");
        for (x, y) in [(185, 100), (250, 100), (200, 60), (260, 140)] {
            assert_eq!(pixel(&two, x, y), pixel(&pixels, x, y), "({x}, {y}) with two panes");
        }
    }
}

/// AG-RD-02: without a backdrop a translucent body leaves the picture
/// partly transparent; in an edges-only picture and where a section cuts
/// it, it is a body like any other.
#[test]
fn a_translucent_body_without_backdrop_as_edges_and_cut() {
    let glass = pane(-40.0, GLASS);
    let plain = SceneOptions { backdrop: false, show_grid: false, ..SceneOptions::new(None) };
    let Some(pixels) = rendered_as(&glass, "offscreen_glass_plain", &front_camera(), &plain) else {
        return;
    };
    let [r, g, b, a] = rgba(&pixels, 220, 100);
    assert!(a.abs_diff(GLASS[3]) <= 2, "half transparent: {:?}", [r, g, b, a]);
    // Premultiplied in linear light, then encoded: not simply below alpha.
    assert!(b > r + 60 && b > g + 60, "blue: {:?}", [r, g, b, a]);
    assert_eq!(rgba(&pixels, 100, 100), [0, 0, 0, 0], "beside it nothing");

    // Edges only: the pane hides the far outline of the cube like a body.
    let square = [[-10.0, 10.0, 0.0], [10.0, 10.0, 0.0], [10.0, 10.0, 20.0], [-10.0, 10.0, 20.0]];
    let mut edges = qoob3d_core::Polylines::default();
    edges.points.extend(square);
    edges.starts.push(edges.points.len() as u32);
    let outline = ShapeMesh { edges, ..Default::default() };
    let lines = SceneOptions { edges_only: Some([1.0, 1.0, 0.0]), ..plain };
    let behind = |pane: &ShapeMesh, name: &str| {
        let scene = ShapeMesh::merge([&outline, pane]);
        rendered_as(&scene, name, &front_camera(), &lines).expect("gpu")
    };
    let opaque = pane(-40.0, [GLASS[0], GLASS[1], GLASS[2], 255]);
    let (seen, wanted) =
        (behind(&glass, "offscreen_glass_edges"), behind(&opaque, "offscreen_pane_edges"));
    assert!(seen == wanted, "glass hides edges as an opaque body does");
    // The outline's upper edge (z = 20 at y = 10: row 100 - 50 * 200 / 220 =
    // 54.5) shows left of the pane and not behind it.
    let drawn = |x: u32| (53..=56).any(|y| rgba(&seen, x, y)[3] >= 128);
    assert!(drawn(130) && !drawn(190), "the edge beside and behind the pane");

    // A section through the pane: the cut through the glass is filled.
    let mut camera = Camera::default();
    camera.look_from([1.0, 0.0, 0.0].into());
    let block = ShapeMesh { faces: cube(20.0), ..Default::default() }.tinted(Some(GLASS));
    camera.fit(block.faces.bounds().expect("bounds"), W as f32 / H as f32);
    let section = Some([1.0, 0.0, 0.0, 0.0]);
    let cut = rendered_with(&block, "offscreen_glass_cut", &camera, section).expect("gpu");
    let middle = pixel_at(&cut, &camera, [0.0, 0.0, 10.0]);
    assert!(is_cut_colour(middle), "cut glass is cut material: {middle:?}");
}

fn write_png(path: &str, rgba: &[u8]) {
    let file = std::io::BufWriter::new(std::fs::File::create(path).expect("create png"));
    let mut enc = png::Encoder::new(file, W, H);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().expect("png header").write_image_data(rgba).expect("png data");
}

/// Axis-aligned cube on the XY plane with flat normals, CCW from outside.
fn cube(size: f32) -> TriMesh {
    let h = size / 2.0;
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        ([0.0, 0.0, 1.0], [[-h, -h, size], [h, -h, size], [h, h, size], [-h, h, size]]),
        ([0.0, 0.0, -1.0], [[-h, -h, 0.0], [-h, h, 0.0], [h, h, 0.0], [h, -h, 0.0]]),
        ([1.0, 0.0, 0.0], [[h, -h, 0.0], [h, h, 0.0], [h, h, size], [h, -h, size]]),
        ([-1.0, 0.0, 0.0], [[-h, -h, 0.0], [-h, -h, size], [-h, h, size], [-h, h, 0.0]]),
        ([0.0, 1.0, 0.0], [[-h, h, 0.0], [-h, h, size], [h, h, size], [h, h, 0.0]]),
        ([0.0, -1.0, 0.0], [[-h, -h, 0.0], [h, -h, 0.0], [h, -h, size], [-h, -h, size]]),
    ];
    let mut mesh = TriMesh::default();
    for (normal, quad) in faces {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(quad);
        mesh.normals.extend([normal; 4]);
        mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    mesh
}
