//! Command-line interface: the app (optionally with `--project`), the
//! project commands for agents and scripts (ADR-0053) and the smoke test of
//! the quality harness (ADR-0013).

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use qoob3d_project::RENDER_PROJECT;
use qoob3d_project::printing::poses::Poses;
use qoob3d_render::ViewPreset;

use qoob3d_core::mesh::printing::Printing;
use qoob3d_core::photo::optics::Optics;

use crate::headless_render::{Lens, Look, PhotoCamera, Section, Shot};
use crate::project_render::{Picture, Scene};

#[derive(Debug, Parser)]
#[command(name = "qoob3d", version, about = "QOOB3D – parametric CAD for FDM printing")]
#[command(args_conflicts_with_subcommands = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Open the script project in this folder (with `qoob3d.toml`) and show
    /// its parts live (WA-OP-01).
    #[arg(long, value_name = "DIR", conflicts_with = "smoke_test")]
    pub project: Option<PathBuf>,

    /// Start the real app, drive it with synthetic input, verify the effect
    /// and exit with code 0 (ok) or 1 (failure). A watchdog catches hangs.
    #[arg(long)]
    pub smoke_test: bool,
}

/// Script project commands (ADR-0053, docs/requirements/agent.md §2–3).
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the project service for DIR (HTTP on 127.0.0.1, AG-SV-01).
    Serve { dir: PathBuf },
    /// Build worker process of the service (AG-PJ-05); talks JSON lines on stdin/stdout.
    #[command(hide = true)]
    Worker,
    /// Build all parts of DIR uncached twice and print seconds, peak worker
    /// memory, triangles and mesh bytes per part (AG-PF-06).
    Bench { dir: PathBuf },
    /// Create a project skeleton in DIR (AG-SV-08).
    Init { dir: PathBuf },
    /// Write QOOB3D.app into DIR around a copy of this executable: the app
    /// for the Finder and the Dock (macOS, WA-OP-05).
    Bundle {
        #[arg(default_value = "/Applications")]
        dir: PathBuf,
        /// Link to this executable instead of copying it, so the app is
        /// always the latest build (for developers).
        #[arg(long)]
        link: bool,
    },
    /// Render the built parts of DIR headless into a PNG (AG-RD-01).
    #[command(name = RENDER_PROJECT)]
    RenderProject(Box<RenderArgs>),
    /// MCP server over stdio for the project in DIR (default: the working
    /// directory, AG-MC-01), or with --root for every project directly
    /// under ROOT, where it can also create projects (AG-MC-13).
    Mcp {
        dir: Option<PathBuf>,
        #[arg(long, value_name = "ROOT", conflicts_with = "dir")]
        root: Option<PathBuf>,
    },
    #[command(flatten)]
    Project(ProjectCommand),
}

/// Clients of the service of the project in the working directory
/// (AG-SV-02): they print the JSON envelope and exit with 1 on failure.
#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Build parts (all without names) and their dependencies.
    Build {
        parts: Vec<String>,
        /// Seconds to wait for the result; afterwards the job id is printed.
        #[arg(long, default_value_t = 300.0)]
        wait: f64,
    },
    /// Parts with build state and cache key, jobs, workers.
    Status,
    /// Write out/<part>.<format> (built first if needed).
    Export {
        #[arg(required = true)]
        parts: Vec<String>,
        /// stl, 3mf (one object per part) or step.
        #[arg(long)]
        format: String,
        /// One file out/KIT.<format> with all parts, each in its print pose
        /// and count, arranged on the bed (AG-SV-09).
        #[arg(long)]
        kit: Option<String>,
        /// Bed width for the arrangement of a kit (mm, default 256).
        #[arg(long)]
        bed_mm: Option<f32>,
        /// One Bambu Studio project out/PROJECT.3mf: all parts on plates,
        /// each in the filament of its colour (AG-SV-10).
        #[arg(long, conflicts_with_all = ["kit", "bed_mm"])]
        project: Option<String>,
        /// For --project: parts with `print_with` print inside their host
        /// as multi-colour objects (AMS); without it every plate holds
        /// parts of one colour.
        #[arg(long, requires = "project")]
        multicolor: bool,
        /// For --project: printer whose bed and presets the project uses,
        /// e.g. bambu-lab-p1s (default), bambu-lab-a1, bambu-lab-x1-carbon.
        #[arg(long, requires = "project")]
        printer: Option<String>,
    },
    /// Target values with source and status, and the assumptions.
    Values,
    /// Run checks (all without names) after building stale parts; exit 1
    /// if any failed (AG-CK-03).
    Check { names: Vec<String> },
    /// The task inbox, acting as the human (AG-SV-04).
    Task {
        #[command(subcommand)]
        command: TaskCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum TaskCommand {
    /// All tasks with their states.
    List,
    /// One task with body and log.
    Show { id: String },
    /// Create a task.
    New {
        title: String,
        /// task, requirement or idea.
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        body: Option<String>,
    },
    /// Set the state of a task; every transition is allowed.
    Set {
        id: String,
        state: String,
        #[arg(long)]
        note: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum View {
    Iso,
    Front,
    Back,
    Left,
    Right,
    Top,
    Bottom,
}

impl From<View> for ViewPreset {
    fn from(v: View) -> Self {
        match v {
            View::Iso => ViewPreset::Iso,
            View::Front => ViewPreset::Front,
            View::Back => ViewPreset::Back,
            View::Left => ViewPreset::Left,
            View::Right => ViewPreset::Right,
            View::Top => ViewPreset::Top,
            View::Bottom => ViewPreset::Bottom,
        }
    }
}

fn parse_region(s: &str) -> Result<[f32; 6], String> {
    let values: Vec<f32> = s
        .split(',')
        .map(|v| v.trim().parse::<f32>().map_err(|e| format!("'{v}': {e}")))
        .collect::<Result<_, _>>()?;
    let [x0, y0, z0, x1, y1, z1] = values[..] else {
        return Err("expected six numbers x0,y0,z0,x1,y1,z1".to_owned());
    };
    if !(x0 < x1 && y0 < y1 && z0 <= z1) || values.iter().any(|v| !v.is_finite()) {
        return Err("the region needs finite numbers with x0 < x1, y0 < y1, z0 <= z1".to_owned());
    }
    Ok([x0, y0, z0, x1, y1, z1])
}

/// The arguments of `render-project`.
#[derive(clap::Args, Debug)]
pub struct RenderArgs {
    pub dir: PathBuf,
    #[arg(long, value_name = "PNG")]
    pub out: PathBuf,
    #[arg(long, value_enum, default_value_t = View::Iso)]
    pub view: View,
    /// Several views, comma separated: one contact sheet with a label
    /// per view instead of `--view` (AG-MC-09).
    #[arg(long, value_enum, value_delimiter = ',', conflicts_with = "view")]
    pub views: Vec<View>,
    /// Image size, e.g. 1024x768.
    #[arg(long, value_parser = parse_size, default_value = "1024x768")]
    pub size: [u32; 2],
    /// Parts to show, comma separated; all without it.
    #[arg(long, value_delimiter = ',')]
    pub parts: Vec<String>,
    /// A throwaway script whose shown shapes are rendered instead of
    /// parts (AG-MC-12).
    #[arg(long, value_name = "RHAI", conflicts_with = "parts")]
    pub source: Option<PathBuf>,
    /// Frame this box instead of everything: x0,y0,z0,x1,y1,z1 in mm
    /// (a zoom, AG-MC-12).
    #[arg(long, value_parser = parse_region, allow_hyphen_values = true)]
    pub region: Option<[f32; 6]>,
    /// The camera of a photo instead of a view: eye and target as
    /// ex,ey,ez,tx,ty,tz in mm, perspective, nothing fitted (AG-MC-17).
    #[arg(
        long,
        value_parser = parse_camera,
        allow_hyphen_values = true,
        conflicts_with_all = ["view", "views", "region"]
    )]
    pub camera: Option<[f32; 6]>,
    /// For --camera: vertical field of view in degrees.
    #[arg(long, requires = "camera", conflicts_with = "focal", value_parser = parse_fov)]
    pub fov: Option<f64>,
    /// For --camera: focal length as 35 mm equivalent in mm (default 50).
    #[arg(long, requires = "camera", value_parser = parse_focal)]
    pub focal: Option<f64>,
    /// For --camera: roll about the viewing direction in degrees,
    /// clockwise seen from behind the camera.
    #[arg(long, requires = "camera", allow_hyphen_values = true, default_value_t = 0.0)]
    pub roll: f32,
    /// Cut the bodies open at a plane parallel to an origin plane:
    /// PLANE:OFFSET, e.g. yz:0 (x = 0) or xy:12.5 (z = 12.5); the side
    /// the camera stands on is cut away (AG-MC-18).
    #[arg(long, value_parser = parse_section, allow_hyphen_values = true)]
    pub section: Option<(usize, f32)>,
    /// Mark the walls thinner than this many mm (AG-MC-19).
    #[arg(long, value_name = "MM", value_parser = parse_thin)]
    pub thin: Option<f64>,
    /// With --thin: leave out this many mm beside every sharp edge, which
    /// is thin by that measure whatever the design (AG-SC-40).
    #[arg(long, value_name = "MM", requires = "thin", value_parser = parse_thin_edge)]
    pub thin_edge: Option<f64>,
    /// Colour the faces by how they print in the pose their part declares
    /// (AG-MC-28): on the bed, stepped, overhang. Optional settings
    /// LAYER,OVERHANG,STEP: layer height in mm, overhang limit in degrees
    /// from the horizontal, step width in mm (default 0.2,45,0.4).
    #[arg(
        long,
        value_name = "SETTINGS",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "0.2,45,0.4",
        value_parser = qoob3d_project::printing::from_flag,
        conflicts_with_all = ["thin", "edges"]
    )]
    pub print_surfaces: Option<Printing>,
    /// For --camera: the principal point of the lens as shares of the
    /// picture's width and height from its top left corner; 0.5,0.5 is the
    /// middle (AG-MC-24).
    #[arg(long, requires = "camera", value_name = "X,Y", value_parser = parse_center)]
    pub center: Option<[f64; 2]>,
    /// For --camera: the first radial distortion coefficient of the lens
    /// (k1 of OpenCV; negative for the barrel of a wide lens).
    #[arg(long, requires = "camera", allow_hyphen_values = true, value_parser = parse_k1)]
    pub k1: Option<f64>,
    /// For --camera: render only the part X,Y,WIDTH,HEIGHT of the picture,
    /// in its pixels from the top left corner (AG-MC-30). --size stays the
    /// size of the whole picture and may then be up to 32768 a side; the
    /// PNG has WIDTH x HEIGHT pixels.
    #[arg(long, requires = "camera", value_name = "X,Y,W,H", value_parser = parse_crop)]
    pub crop: Option<[u32; 4]>,
    /// Nothing but the bodies on a transparent background: no bed, grid or
    /// axes (AG-MC-22). One view only.
    #[arg(long)]
    pub plain: bool,
    /// Only the edges of the bodies, in this colour (#RRGGBB); the bodies
    /// still hide what is behind them (AG-MC-22).
    #[arg(long, value_name = "COLOR", value_parser = parse_rgb)]
    pub edges: Option<[u8; 3]>,
    /// A photo (PNG; JPEG and HEIC where the system tool `sips` exists)
    /// under the picture, which must have its aspect ratio (AG-MC-23).
    #[arg(long, value_name = "PHOTO")]
    pub underlay: Option<PathBuf>,
    /// For --underlay: how much the model covers the photo, 0 to 1
    /// (default 0.5, with --edges 1).
    #[arg(long, requires = "underlay", value_parser = parse_opacity)]
    pub opacity: Option<f64>,
    /// One cell per print pose of the one part shown (AG-MC-31): turns
    /// X,Y,Z,DEGREES joined by + (- for none), the poses joined by ;. In
    /// every cell the part lies on the bed in that pose, its faces coloured
    /// by how they print (settings of --print-surfaces); cells are labelled
    /// 1, 2, … in the order given.
    #[arg(
        long,
        value_name = "POSES",
        allow_hyphen_values = true,
        value_parser = qoob3d_project::printing::poses::from_flag,
        conflicts_with_all = ["camera", "views", "region", "section", "thin", "plain", "edges", "underlay"]
    )]
    pub poses: Option<Poses>,
}

impl RenderArgs {
    /// What is rendered: the shapes of the script or the parts.
    pub fn scene(&self) -> Scene {
        match &self.source {
            Some(file) => Scene::Script(file.clone()),
            None => Scene::Parts(self.parts.clone()),
        }
    }

    /// How it is pictured: the camera of a photo, else the views.
    pub fn picture(&self) -> Picture {
        let shots = match self.camera {
            Some([ex, ey, ez, tx, ty, tz]) => vec![Shot::Photo(PhotoCamera {
                eye: [ex, ey, ez],
                target: [tx, ty, tz],
                roll_deg: self.roll,
                lens: self
                    .fov
                    .map_or(Lens::FocalMm(self.focal.unwrap_or(DEFAULT_FOCAL_MM)), Lens::FovDeg),
                optics: Optics {
                    center: self.center.unwrap_or([0.5, 0.5]),
                    k1: self.k1.unwrap_or(0.0),
                },
            })],
            None if self.views.is_empty() => vec![Shot::View(self.view.into())],
            None => self.views.iter().map(|v| Shot::View((*v).into())).collect(),
        };
        let frame = self
            .region
            .map(|r| qoob3d_core::Aabb { min: [r[0], r[1], r[2]], max: [r[3], r[4], r[5]] });
        let section = self.section.map(|(axis, offset)| Section { axis, offset });
        let look = Look { frame, section, plain: self.plain, edges: self.edges, crop: self.crop };
        let opacity = self.opacity.unwrap_or(if self.edges.is_some() { 1.0 } else { 0.5 });
        let underlay = self.underlay.clone().map(|photo| (photo, opacity as f32));
        let thin_edge_mm = self.thin_edge.unwrap_or(0.0);
        Picture {
            shots,
            size: self.size,
            look,
            thin_mm: self.thin,
            thin_edge_mm,
            print: self.print_surfaces,
            underlay,
            poses: self.poses.clone().map(|Poses(poses)| poses),
        }
    }
}

/// The lens of `--camera` without `--fov` and `--focal`: a normal lens.
const DEFAULT_FOCAL_MM: f64 = 50.0;

fn parse_camera(s: &str) -> Result<[f32; 6], String> {
    let values: Vec<f32> = s
        .split(',')
        .map(|v| v.trim().parse::<f32>().map_err(|e| format!("'{v}': {e}")))
        .collect::<Result<_, _>>()?;
    let [ex, ey, ez, tx, ty, tz] = values[..] else {
        return Err("expected six numbers ex,ey,ez,tx,ty,tz".to_owned());
    };
    if values.iter().any(|v| !v.is_finite()) || (ex, ey, ez) == (tx, ty, tz) {
        return Err("the camera needs finite numbers and an eye away from its target".to_owned());
    }
    Ok([ex, ey, ez, tx, ty, tz])
}

fn number_in(s: &str, range: std::ops::RangeInclusive<f64>, what: &str) -> Result<f64, String> {
    s.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| range.contains(v))
        .ok_or_else(|| format!("'{s}' is not {what} between {} and {}", range.start(), range.end()))
}

fn parse_fov(s: &str) -> Result<f64, String> {
    number_in(s, 1.0..=170.0, "a field of view in degrees")
}

fn parse_focal(s: &str) -> Result<f64, String> {
    number_in(s, 4.0..=2000.0, "a focal length in mm")
}

fn parse_thin(s: &str) -> Result<f64, String> {
    number_in(s, 0.01..=100.0, "a wall thickness in mm")
}

fn parse_thin_edge(s: &str) -> Result<f64, String> {
    number_in(s, 0.0..=100.0, "a strip beside an edge in mm")
}

fn parse_k1(s: &str) -> Result<f64, String> {
    number_in(s, -10.0..=10.0, "a distortion coefficient")
}

fn parse_opacity(s: &str) -> Result<f64, String> {
    number_in(s, 0.0..=1.0, "an opacity")
}

fn parse_center(s: &str) -> Result<[f64; 2], String> {
    let share = |v: &str| number_in(v, -1.0..=2.0, "a share of the picture");
    let (x, y) = s.split_once(',').ok_or("expected X,Y, e.g. 0.5,0.5 for the middle")?;
    Ok([share(x)?, share(y)?])
}

fn parse_rgb(s: &str) -> Result<[u8; 3], String> {
    let hex = s.strip_prefix('#').filter(|hex| hex.len() == 6 && hex.is_ascii());
    let byte = |i: usize| hex.and_then(|hex| u8::from_str_radix(&hex[i..i + 2], 16).ok());
    match (byte(0), byte(2), byte(4)) {
        (Some(r), Some(g), Some(b)) => Ok([r, g, b]),
        _ => Err(format!("'{s}' is not a colour #RRGGBB")),
    }
}

/// `PLANE:OFFSET` as (axis of the plane's normal, offset).
fn parse_section(s: &str) -> Result<(usize, f32), String> {
    let expected = "expected PLANE:OFFSET with PLANE xy, xz or yz, e.g. yz:0";
    let (plane, offset) = s.split_once(':').ok_or(expected)?;
    let axis = match plane.trim() {
        "yz" => 0,
        "xz" => 1,
        "xy" => 2,
        _ => return Err(expected.to_owned()),
    };
    let offset = offset.trim().parse::<f32>().ok().filter(|v| v.is_finite()).ok_or(expected)?;
    Ok((axis, offset))
}

/// A picture larger than an image may be (`project_render::MAX_SIDE`) is
/// accepted here: `--crop` renders a part of it.
fn parse_size(s: &str) -> Result<[u32; 2], String> {
    let (w, h) = s.split_once(['x', 'X']).ok_or("expected WIDTHxHEIGHT, e.g. 1280x800")?;
    let parse = |v: &str| {
        v.trim()
            .parse::<u32>()
            .ok()
            .filter(|n| (16..=32768).contains(n))
            .ok_or_else(|| format!("'{v}' is not a size between 16 and 32768"))
    };
    Ok([parse(w)?, parse(h)?])
}

fn parse_crop(s: &str) -> Result<[u32; 4], String> {
    let values: Vec<u32> = s
        .split(',')
        .map(|v| v.trim().parse::<u32>().map_err(|e| format!("'{v}': {e}")))
        .collect::<Result<_, _>>()?;
    let [x, y, width, height] = values[..] else {
        return Err("expected four whole numbers X,Y,WIDTH,HEIGHT".to_owned());
    };
    let sides = 16..=crate::project_render::MAX_SIDE;
    if !sides.contains(&width) || !sides.contains(&height) {
        return Err(format!("a crop is between 16 and {} pixels a side", sides.end()));
    }
    Ok([x, y, width, height])
}

#[cfg(test)]
mod tests;
