//! Renderer without a window (ADR-0013): the built parts of a project as a
//! PNG, so humans and the coding agent can inspect results as images. A
//! picture is taken from named views, orthographic and fitted, or from the
//! camera of a photo (AG-MC-17); a section cuts the bodies open (AG-MC-18).

use std::path::Path;

use anyhow::{Context as _, bail};
use glam::Vec3;
use qoob3d_core::photo::optics::Optics;
use qoob3d_core::{Aabb, ShapeMesh};
use qoob3d_render::headless::{HeadlessGpu, read_rgba8};
use qoob3d_render::{Camera, Projection, SceneOptions, ViewPreset, ViewportRenderer};
use serde_json::{Value, json};

/// Half the diagonal of the 35 mm film frame (36 x 24 mm), mm.
const FILM_HALF_DIAGONAL_MM: f64 = 21.633_307_652_783_937;
/// Largest side of the pinhole picture behind a distorted one, pixels.
const MAX_CANVAS: f64 = 8192.0;

/// Where a picture is taken from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shot {
    /// A named view: orthographic, fitted to what is shown.
    View(ViewPreset),
    /// The camera of a photo: perspective, nothing fitted.
    Photo(PhotoCamera),
}

impl Shot {
    /// The label of the shot on a contact sheet and in messages.
    pub fn name(&self) -> &'static str {
        match self {
            Shot::View(view) => view.name(),
            Shot::Photo(_) => "camera",
        }
    }
}

/// A pinhole camera in model coordinates (mm, +Z up): it stands at `eye`,
/// looks at `target` with +Z up in the image, then rolled by `roll_deg`
/// clockwise about its viewing direction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhotoCamera {
    pub eye: [f32; 3],
    pub target: [f32; 3],
    pub roll_deg: f32,
    pub lens: Lens,
    /// What the lens adds to the pinhole: a principal point away from the
    /// middle and radial distortion (AG-MC-24).
    pub optics: Optics,
}

/// The angle a camera sees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Lens {
    /// Vertical field of view in degrees.
    FovDeg(f64),
    /// Focal length as 35 mm equivalent, mm: the image diagonal sees what
    /// the diagonal of a 36 x 24 mm frame sees behind that lens (the
    /// definition of the EXIF value `FocalLengthIn35mmFilm`).
    FocalMm(f64),
}

impl Lens {
    /// The vertical field of view in radians for an image of `size` pixels.
    pub fn fov_y(self, size: [u32; 2]) -> f64 {
        match self {
            Lens::FovDeg(deg) => deg.to_radians(),
            Lens::FocalMm(focal) => {
                let (w, h) = (f64::from(size[0]), f64::from(size[1]));
                let half_diagonal = FILM_HALF_DIAGONAL_MM / focal;
                2.0 * (half_diagonal * h / w.hypot(h)).atan()
            }
        }
    }
}

/// A cut through the bodies parallel to an origin plane, as `section` of
/// the script API names them: `axis` is the plane's normal (0 = x for
/// `"yz"`, 1 = y for `"xz"`, 2 = z for `"xy"`), `offset` its place on it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Section {
    pub axis: usize,
    pub offset: f32,
}

impl Section {
    /// The plane for the renderer and whether the positive side is cut
    /// away: the side `shot` looks from, so it looks at the cut. A photo is
    /// taken from the place of its camera at `eye`, the positive side for a
    /// camera in the plane. A view without perspective is seen from
    /// infinitely far: its direction decides, and `eye` only for a plane
    /// that is seen edge-on.
    fn towards(self, shot: Shot, eye: Vec3) -> ([f32; 4], bool) {
        let from = match shot {
            Shot::View(view) => view.eye_direction()[self.axis],
            Shot::Photo(_) => 0.0,
        };
        let positive = if from == 0.0 { eye[self.axis] >= self.offset } else { from > 0.0 };
        let sign = if positive { 1.0 } else { -1.0 };
        let mut plane = [0.0; 4];
        plane[self.axis] = sign;
        plane[3] = sign * self.offset;
        (plane, positive)
    }

    /// `bounds` without the half that is cut away.
    fn kept(self, bounds: Aabb, positive: bool) -> Aabb {
        let mut kept = bounds;
        if positive {
            kept.max[self.axis] = kept.max[self.axis].min(self.offset);
        } else {
            kept.min[self.axis] = kept.min[self.axis].max(self.offset);
        }
        // A plane beside the bodies leaves nothing: keep the frame.
        if kept.min[self.axis] > kept.max[self.axis] { bounds } else { kept }
    }
}

/// What a picture shows besides the bodies as they are.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Look {
    /// Frame this box instead of everything (named views only).
    pub frame: Option<Aabb>,
    pub section: Option<Section>,
    /// Nothing but the bodies and their edges, the rest of the picture
    /// transparent: no bed, grid or axes (AG-MC-22).
    pub plain: bool,
    /// Only the edges of the bodies, in this sRGB colour; the bodies still
    /// hide what is behind them (AG-MC-22).
    pub edges: Option<[u8; 3]>,
    /// Only this part of a photo camera's picture is rendered (AG-MC-30):
    /// `[x, y, width, height]` in pixels of the whole picture from its top
    /// left corner. The camera is that of the whole picture.
    pub crop: Option<[u32; 4]>,
}

impl Look {
    /// The pixels of the image a picture of `size` gives: the crop's, or
    /// all of them.
    #[must_use]
    pub fn shown(&self, size: [u32; 2]) -> [u32; 2] {
        self.crop.map_or(size, |[_, _, width, height]| [width, height])
    }
}

/// A photo under the picture (AG-MC-23).
#[derive(Debug, Clone, PartialEq)]
pub struct Underlay {
    /// The photo as opaque sRGB RGBA of the picture's size.
    pub rgba: Vec<u8>,
    /// How much of the model covers the photo, 0 to 1.
    pub opacity: f32,
}

fn to_linear(byte: u8) -> f32 {
    let c = f32::from(byte) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn to_srgb(linear: f32) -> u8 {
    let l = linear.clamp(0.0, 1.0);
    let c = if l <= 0.003_130_8 { 12.92 * l } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
    (c * 255.0).round() as u8
}

/// A picture without backdrop comes from the renderer with its colours
/// multiplied by alpha (in linear light): PNG wants them straight.
fn straightened(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = f32::from(pixel[3]) / 255.0;
        if pixel[3] != 0 && pixel[3] != 255 {
            for channel in &mut pixel[..3] {
                *channel = to_srgb(to_linear(*channel) / alpha);
            }
        }
    }
}

/// The model picture `rgba` (premultiplied) laid over the photo.
fn laid_over(rgba: &mut [u8], underlay: &Underlay) {
    let decoded: [f32; 256] = std::array::from_fn(|byte| to_linear(byte as u8));
    let photo = underlay.rgba.as_chunks::<4>().0;
    for (pixel, below) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(photo) {
        let covered = underlay.opacity * f32::from(pixel[3]) / 255.0;
        for k in 0..3 {
            let model = decoded[usize::from(pixel[k])] * underlay.opacity;
            pixel[k] = to_srgb(model + decoded[usize::from(below[k])] * (1.0 - covered));
        }
        pixel[3] = 255;
    }
}

/// One rendered shot: sRGB-encoded RGBA and what the camera did.
pub(crate) struct Image {
    pub(crate) rgba: Vec<u8>,
    /// `{view}` of a named view; eye, target and the vertical field of view
    /// of a photo camera; with a section, the side that was cut away.
    pub(crate) details: Value,
}

/// Renders `mesh` from `shot` into the PNG `out` and prints what it shows;
/// the details of the shot.
pub fn run(
    out: &Path,
    shot: Shot,
    size: [u32; 2],
    mesh: &ShapeMesh,
    look: Look,
    underlay: Option<&Underlay>,
) -> anyhow::Result<Value> {
    let report = mesh.faces.analyze();
    // Over a photo the model is rendered without a backdrop.
    let look = Look { plain: look.plain || underlay.is_some(), ..look };
    let mut image = render_shots(mesh, &[shot], size, look)?.pop().context("no view rendered")?;
    match underlay {
        Some(underlay) => laid_over(&mut image.rgba, underlay),
        None if look.plain => straightened(&mut image.rgba),
        None => {}
    }
    let shown = look.shown(size);
    write_png(out, shown, &image.rgba).with_context(|| format!("writing {}", out.display()))?;
    println!(
        "wrote {} ({}x{}, view {}) | triangles {} | edges {} | watertight {} | volume {:.3} mm³",
        out.display(),
        shown[0],
        shown[1],
        shot.name(),
        report.triangles,
        mesh.edges.len(),
        report.is_watertight(),
        report.volume_mm3
    );
    Ok(image.details)
}

/// The pinhole picture the renderer draws for a shot. For a named view
/// and a lens without distortion it is the picture itself; a distorted
/// picture is bent out of a pinhole picture that holds all it shows.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Canvas {
    size: [u32; 2],
    /// Focal length in pixels and the principal point in the canvas, in
    /// pixels from its top left corner; `None` for a named view.
    lens: Option<(f64, [f64; 2])>,
}

impl Canvas {
    /// The pinhole picture for a picture of `size` pixels taken with a
    /// focal length of `focal` pixels through `optics`, whose principal
    /// point is at `center` (pixels from the picture's top left corner;
    /// outside it for a part of a larger picture).
    fn of(size: [u32; 2], focal: f64, center: [f64; 2], optics: Optics) -> anyhow::Result<Self> {
        let (w, h) = (f64::from(size[0]), f64::from(size[1]));
        if optics.k1 == 0.0 {
            return Ok(Self { size, lens: Some((focal, center)) });
        }
        // What a pinhole sees of everything on the border of the picture.
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        let along = |n: u32, fixed: [f64; 2], axis: usize| {
            (0..=n).flat_map(move |i| {
                fixed.map(|other| {
                    let mut point = [other; 2];
                    point[axis] = f64::from(i);
                    point
                })
            })
        };
        for point in along(size[0], [0.0, h], 0).chain(along(size[1], [0.0, w], 1)) {
            let shown = [(point[0] - center[0]) / focal, (point[1] - center[1]) / focal];
            let seen = optics.undistorted(shown).with_context(|| {
                format!(
                    "k1 = {} folds the picture back before its border: no lens shows that much",
                    optics.k1
                )
            })?;
            for k in 0..2 {
                (lo[k], hi[k]) = (lo[k].min(seen[k]), hi[k].max(seen[k]));
            }
        }
        // One pixel around it for the sampling between pixels. The
        // principal point lies on a pixel corner, so a part of a picture
        // is drawn on the same pixels as the whole and bends alike.
        let before = |k: usize| (-focal * lo[k]).ceil() + 1.0;
        let side = |k: usize| before(k) + (focal * hi[k]).ceil() + 1.0;
        if side(0) > MAX_CANVAS || side(1) > MAX_CANVAS {
            bail!(
                "k1 = {} needs a pinhole picture of {} x {} pixels: render smaller",
                optics.k1,
                side(0),
                side(1)
            );
        }
        Ok(Self {
            size: [side(0) as u32, side(1) as u32],
            lens: Some((focal, [before(0), before(1)])),
        })
    }

    /// The vertical field of view (radians) and the lens shift of the
    /// camera that draws this canvas.
    fn lens(&self) -> Option<(f32, [f32; 2])> {
        let (focal, center) = self.lens?;
        let (w, h) = (f64::from(self.size[0]), f64::from(self.size[1]));
        let fov_y = 2.0 * (0.5 * h / focal).atan();
        // Normalised device coordinates: x right, y up, 2 across the picture.
        let shift = [(2.0 * center[0] - w) / w, (h - 2.0 * center[1]) / h];
        Some((fov_y as f32, shift.map(|v| v as f32)))
    }

    /// The picture of `size` pixels with its principal point at
    /// `out_center` that the lens `optics` makes of this pinhole picture
    /// `canvas`: every pixel is looked up where a pinhole sees it, between
    /// the four pixels around that place.
    fn bent(&self, canvas: &[u8], size: [u32; 2], out_center: [f64; 2], optics: Optics) -> Vec<u8> {
        let Some((focal, center)) = self.lens else { return canvas.to_vec() };
        let [cw, ch] = self.size.map(|v| v as usize);
        let mut out = Vec::with_capacity(size[0] as usize * size[1] as usize * 4);
        for row in 0..size[1] {
            for column in 0..size[0] {
                let shown = [
                    (f64::from(column) + 0.5 - out_center[0]) / focal,
                    (f64::from(row) + 0.5 - out_center[1]) / focal,
                ];
                let seen = optics.undistorted(shown).unwrap_or(shown);
                // In pixel indices of the canvas: its centres are at halves.
                let x = (center[0] + focal * seen[0] - 0.5).clamp(0.0, (cw - 1) as f64);
                let y = (center[1] + focal * seen[1] - 0.5).clamp(0.0, (ch - 1) as f64);
                let (x0, y0) = (x.floor() as usize, y.floor() as usize);
                let (x1, y1) = ((x0 + 1).min(cw - 1), (y0 + 1).min(ch - 1));
                let (fx, fy) = (x - x0 as f64, y - y0 as f64);
                for k in 0..4 {
                    let at = |px: usize, py: usize| f64::from(canvas[(py * cw + px) * 4 + k]);
                    let top = at(x0, y0) * (1.0 - fx) + at(x1, y0) * fx;
                    let bottom = at(x0, y1) * (1.0 - fx) + at(x1, y1) * fx;
                    out.push((top * (1.0 - fy) + bottom * fy).round() as u8);
                }
            }
        }
        out
    }
}

/// Where the principal point of `photo` lies in the image of a picture of
/// `size` pixels of which `crop` is shown, in pixels of that image.
fn principal_point(photo: &PhotoCamera, size: [u32; 2], crop: Option<[u32; 4]>) -> [f64; 2] {
    let corner = crop.map_or([0.0; 2], |[x, y, _, _]| [f64::from(x), f64::from(y)]);
    std::array::from_fn(|k| photo.optics.center[k] * f64::from(size[k]) - corner[k])
}

/// The camera of `shot` for a picture of `size` of which `crop` is shown,
/// looking at bodies with the bounds `bounds`, the pinhole picture it
/// draws, and what to say about it.
fn camera(
    shot: Shot,
    size: [u32; 2],
    crop: Option<[u32; 4]>,
    bounds: Aabb,
    frame: Aabb,
) -> anyhow::Result<(Camera, Canvas, Value)> {
    let aspect = size[0] as f32 / size[1] as f32;
    match shot {
        Shot::View(_) if crop.is_some() => {
            bail!("a crop is a part of a photo camera's picture: frame a view with a region")
        }
        Shot::View(view) => {
            let mut camera = Camera::default();
            camera.look_from(view.eye_direction());
            camera.projection = Projection::Orthographic;
            camera.fit_tight(frame, aspect);
            Ok((camera, Canvas { size, lens: None }, json!({"view": view.name()})))
        }
        Shot::Photo(photo) => {
            let fov_y = photo.lens.fov_y(size);
            let focal = 0.5 * f64::from(size[1]) / (0.5 * fov_y).tan();
            // The lens is that of the whole picture; only a part is drawn.
            let shown = crop.map_or(size, |[_, _, width, height]| [width, height]);
            let center = principal_point(&photo, size, crop);
            let canvas = Canvas::of(shown, focal, center, photo.optics)?;
            let (canvas_fov, _) = canvas.lens().context("a photo has a lens")?;
            let (eye, target) = (Vec3::from(photo.eye), Vec3::from(photo.target));
            let Some(camera) =
                Camera::looking(eye, target, photo.roll_deg.to_radians(), canvas_fov)
            else {
                bail!("the camera's eye and target are the same point");
            };
            // Depth-dependent details (near plane, grid, edge offsets)
            // follow the distance to the bodies, wherever the target is.
            let depth = (Vec3::from(bounds.center()) - eye).dot(camera.forward());
            let camera = camera.focused_at(depth.max(0.05 * bounds.radius()).max(1e-2));
            let mut details = json!({
                "view": "camera",
                "eye": photo.eye,
                "target": photo.target,
                "roll_deg": photo.roll_deg,
                "fov_deg": fov_y.to_degrees(),
                "projection": "perspective",
            });
            if photo.optics != Optics::default() {
                details["center"] = json!(photo.optics.center);
                details["k1"] = json!(photo.optics.k1);
            }
            if let Some(crop) = crop {
                details["crop"] = json!(crop);
            }
            Ok((camera, canvas, details))
        }
    }
}

/// `mesh` once per shot, each `size` pixels (of which `look.crop` is
/// shown), with one GPU setup for all of them. Named views are orthographic and fitted to the box `look.frame`
/// (the whole mesh without one: a region zooms in); a section cuts away
/// the side of its plane the camera stands on.
pub(crate) fn render_shots(
    mesh: &ShapeMesh,
    shots: &[Shot],
    size: [u32; 2],
    look: Look,
) -> anyhow::Result<Vec<Image>> {
    let bounds = mesh.faces.bounds().context("nothing to render: the mesh is empty")?;
    let gpu = HeadlessGpu::new()?;
    let mut renderer = ViewportRenderer::new(&gpu.device);
    renderer.set_scene(&gpu.device, mesh);
    let bed = qoob3d_core::PrinterProfile::default_profile().bed();
    let mut images = Vec::with_capacity(shots.len());
    for &shot in shots {
        // Where the camera stands decides the side a section cuts away.
        let (mut camera, canvas, mut details) =
            camera(shot, size, look.crop, bounds, look.frame.unwrap_or(bounds))?;
        let mut options = SceneOptions::new(Some(&bed));
        options.backdrop = !look.plain;
        options.edges_only = look.edges.map(|color| color.map(to_linear));
        options.lens_shift = canvas.lens().map_or([0.0; 2], |(_, shift)| shift);
        if let Some(section) = look.section {
            let (plane, positive) = section.towards(shot, camera.eye());
            options.section = Some(plane);
            if look.frame.is_none() && matches!(shot, Shot::View(_)) {
                (camera, _, _) =
                    self::camera(shot, size, None, bounds, section.kept(bounds, positive))?;
            }
            let axis = ["x", "y", "z"][section.axis];
            let side = if positive { ">" } else { "<" };
            details["cut_away"] = json!(format!("{axis} {side} {}", section.offset));
        }
        let (texture_view, _) =
            renderer.render(&gpu.device, &gpu.queue, canvas.size, &camera, &options);
        let mut rgba = read_rgba8(&gpu.device, &gpu.queue, texture_view.texture());
        if let Shot::Photo(photo) = shot
            && photo.optics.k1 != 0.0
        {
            let center = principal_point(&photo, size, look.crop);
            rgba = canvas.bent(&rgba, look.shown(size), center, photo.optics);
        }
        images.push(Image { rgba, details });
    }
    Ok(images)
}

pub(crate) fn write_png(path: &Path, [w, h]: [u32; 2], rgba: &[u8]) -> anyhow::Result<()> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    // The texture is sRGB-encoded already.
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    encoder.write_header()?.write_image_data(rgba)?;
    Ok(())
}

#[cfg(test)]
mod tests;
