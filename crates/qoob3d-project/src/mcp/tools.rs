//! The tools of the MCP server (AG-MC-02): their schemas for `tools/list`
//! and `tools/call`. Most tools forward to the project service over HTTP
//! and hand its JSON envelope through; guide, reference, files and render
//! are answered here in the same envelope.

use std::time::{Duration, Instant};

use qoob3d_core::project::layout;
use serde_json::{Map, Value, json};

use super::resources::api_reference;
use super::{
    INVALID_PARAMS, RpcError, Scope, Server, bodies, edges, files, fit, kit, photo, printing,
    render,
};
use crate::client::{self, Client, ProjectDir, START_TIMEOUT, segment, service_command_from_env};

/// Requests that do not wait for workers.
const QUICK: Duration = Duration::from_secs(30);
/// Requests that build first and answer when done.
const LONG: Duration = Duration::from_secs(3600);
/// Margin over `wait_s` for the answer of a waiting request.
const WAIT_MARGIN: Duration = Duration::from_secs(30);
/// `wait_s` of build, check and run_script when the caller gives none.
const DEFAULT_WAIT_S: f64 = 60.0;

/// JSON type of a tool argument.
#[derive(Clone, Copy)]
enum Kind {
    Text,
    Number,
    Integer,
    Flag,
    Names,
    /// A job id: integer or string.
    Id,
    /// A task state the agent may set (AG-TK-02): never `done`, `rejected`.
    AgentState,
    /// A box `{min: [x, y, z], max: [x, y, z]}`.
    Region,
    /// A photo camera: `{eye, target, roll_deg?}` or `{rotation,
    /// translation}`, a lens, `image_size`, `center`, `k1`.
    Camera,
    /// A section plane `{plane, offset}`.
    Section,
    /// Points of a photo: `[{pixel: [u, v], model: [x, y, z], name?}]`.
    Matches,
    /// Lines of the model with pixels along them in a photo:
    /// `[{model: [[x, y, z], …], pixels: [[u, v], …], name?}]`.
    Lines,
    /// Files to write: `[{path, content}]`.
    Files,
    /// Turns `[axis, degrees]` or a list of them.
    Turns,
    /// `true` or print settings `{layer_mm?, overhang_deg?, step_mm?}`.
    PrintSurfaces,
    /// A part of a picture `{x, y, width, height}` in pixels.
    Crop,
    /// Numbers `[a, b, …]`.
    Numbers,
}

/// `(name, kind, required, description)`.
type Arg = (&'static str, Kind, bool, &'static str);
/// `(name, description, arguments)`.
type Tool = (&'static str, &'static str, &'static [Arg]);

const WAIT: Arg = (
    "wait_s",
    Kind::Number,
    false,
    "Seconds to wait for the result (default 60). If it takes longer the answer is {job, \
     state}; poll it with the tool job.",
);

/// The project a tool works on, in a workspace (AG-MC-13). Not `project`:
/// that is the slicer project file of `export`.
const IN_PROJECT: Arg =
    ("in_project", Kind::Text, true, "Name of the project to work on, from project_list.");
/// Tools that need no project.
const GLOBAL: [&str; 3] = ["guide", "api_reference", "camera_solve"];
/// The tools only a workspace server has (AG-MC-14, AG-MC-15).
const WORKSPACE_TOOLS: [Tool; 2] = [
    (
        "project_list",
        "The projects of the workspace: every folder directly under its root that holds \
         qoob3d.toml. Their names are the in_project of the other tools.",
        &[],
    ),
    (
        "project_create",
        "Create a new, empty project in the workspace: a new folder with qoob3d.toml, parts/, \
         lib/, values/, checks/, tasks/ and a Git repository. Refused if a file or folder of \
         that name exists.",
        &[(
            "name",
            Kind::Text,
            true,
            "Folder name of the project, e.g. \"cable-clip\": 1 to 64 bytes, no slashes, not \
             starting with a dot.",
        )],
    ),
];

const TOOLS: [Tool; 29] = [
    (
        "project_status",
        "Parts with build state (current, outdated, failed, never_built), checks with state \
         (passed, failed, stale, never_run), jobs and workers of the project.",
        &[],
    ),
    (
        "guide",
        "The workflow guide: project layout, the work loop, rules, errors. Read it first.",
        &[],
    ),
    (
        "api_reference",
        "The script API reference (Rhai CAD functions with examples). Read the sections you \
         need before writing a script.",
        &[(
            "search",
            Kind::Text,
            false,
            "Return only the sections whose heading or text contains this string \
             (case-insensitive), e.g. \"fillet\". Without it: the whole reference.",
        )],
    ),
    (
        "task_list",
        "The tasks, requirements and ideas of the human: id, title, kind, state, parts, checks.",
        &[(
            "state",
            Kind::Text,
            false,
            "Only tasks in this state: open, in_progress, blocked, review, done or rejected.",
        )],
    ),
    (
        "task_get",
        "One task with its body (the human's words) and its log, and `project`: the part and \
         check names of the project with their states.",
        &[("id", Kind::Text, true, "Task id, e.g. T-0001.")],
    ),
    (
        "task_create",
        "Create a task file in tasks/ (state open).",
        &[
            ("title", Kind::Text, true, "Short title; the file name is derived from it."),
            ("kind", Kind::Text, false, "task (default), requirement or idea."),
            ("body", Kind::Text, false, "Markdown text of the task."),
            ("parts", Kind::Names, false, "Parts that must be built and current for review."),
            ("checks", Kind::Names, false, "Checks that must have passed for review."),
        ],
    ),
    (
        "task_update",
        "Change the state of a task, bind parts and checks to it and/or add a note to its log, \
         as the agent. Allowed: open -> in_progress, in_progress -> blocked (note = your \
         question), blocked -> in_progress, in_progress -> review (gate: at least one part and \
         one check bound, parts current, checks passed; an idea needs a note only), review -> \
         in_progress. Only the human sets done or rejected.",
        &[
            ("id", Kind::Text, true, "Task id, e.g. T-0001."),
            ("state", Kind::AgentState, false, "The new state."),
            ("note", Kind::Text, false, "Log entry; required for blocked (the question)."),
            (
                "parts",
                Kind::Names,
                false,
                "Replaces the parts bound to the task (the ones you built for it); only while \
                 the task is open or in_progress.",
            ),
            (
                "checks",
                Kind::Names,
                false,
                "Replaces the checks bound to the task; only while it is open or in_progress.",
            ),
        ],
    ),
    (
        "file_list",
        "Project files the file tools may read: qoob3d.toml and .rhai, .toml, .md files under \
         parts/, lib/, values/, checks/, tasks/. `imports` lists the reference files there \
         (.step, .stp, .stl, .3mf) with their size; scripts read them with import_step and \
         import_mesh.",
        &[("dir", Kind::Text, false, "Only this folder, e.g. \"parts\" or \"lib/util\".")],
    ),
    (
        "file_read",
        "Read a project file (at most 1 MiB).",
        &[("path", Kind::Text, true, "Path relative to the project, e.g. parts/box.rhai.")],
    ),
    (
        "file_write",
        "Create or replace a project file (at most 1 MiB): qoob3d.toml or a .rhai, .toml, .md \
         file under parts/, lib/, values/, checks/. Task files are not writable. A part or \
         check file answers with what it declares (declared: parts, checks) or its load_error, \
         a lib/ file with the load_errors of all part and check files.",
        &[
            ("path", Kind::Text, true, "Path relative to the project, e.g. parts/box.rhai."),
            ("content", Kind::Text, true, "The whole new content of the file."),
        ],
    ),
    (
        "files_write",
        "Create or replace several project files in one call (at most 200, each at most 1 MiB), \
         with the rules of file_write. All are checked before the first is written: if one is \
         refused, none is written. Answer: files: [{path, bytes, declared | load_error | \
         note}] in the order given, and load_errors of all part and check files if a lib/ \
         file was among them.",
        &[(
            "files",
            Kind::Files,
            true,
            "[{path, content}]: project-relative path and the whole new content of each file.",
        )],
    ),
    (
        "build",
        "Build parts and their dependencies in worker processes. Result per part: state (built, \
         cached, failed), volume, bbox, valid, error with file, line, column.",
        &[("parts", Kind::Names, false, "Part names; all parts without it."), WAIT],
    ),
    (
        "job",
        "State, progress and result of a job that build, check or run_script returned.",
        &[
            ("id", Kind::Id, true, "The job id."),
            ("cancel", Kind::Flag, false, "true: cancel the job."),
        ],
    ),
    (
        "run_script",
        "Run a throwaway script in a worker to answer a question: part(\"Name\") returns a built \
         part, value(\"id\") a value. Nothing is written. Result: the shapes given to show() \
         with volume, area, bbox, center, valid, solids, and the printed lines.",
        &[("source", Kind::Text, true, "The Rhai script."), WAIT],
    ),
    (
        "measure",
        "Volume, area, bbox, center, valid and solids of part a; with b also the smallest \
         distance and the common volume (an overlap is a finding, not an error).",
        &[("a", Kind::Text, true, "Part name."), ("b", Kind::Text, false, "Second part name.")],
    ),
    (
        "overlaps",
        "All pairs of parts that share volume: parts printed in different colours, or glued \
         together, must not claim the same space. The parts are built first if needed; pairs \
         whose boxes do not overlap are told apart at once, the others are intersected. Answer: \
         {parts, pairs, checked, overlaps: [{a, b, volume_mm3, bbox}] (largest first; render \
         the bbox as region to look at it), failed: [{a, b, kind, message}], unchecked: [[a, \
         b]] (not reached in 15 minutes: call again with fewer parts), touching: [{a, b, \
         volume_mm3, thickness_mm}] (faces that meet with what rounding leaves)}. A part that prints \
         inside its host (print_with) must be cut out of the host: it is listed like any other.",
        &[
            ("parts", Kind::Names, false, "Part names, two or more; default: all parts."),
            (
                "min_mm3",
                Kind::Number,
                false,
                "Common volume in mm³ a pair may have without being listed (default 0.001, \
                 what touching faces leave).",
            ),
            (
                "min_mm",
                Kind::Number,
                false,
                "Common volume thinner than this on average (volume over the largest side of \
                 its box) is listed as touching, not as overlap (default 0.05 mm).",
            ),
        ],
    ),
    (
        "check",
        "Build stale parts, then run the checks of checks/*.rhai. Result per check: state, \
         every expectation with text, actual, expected, tol, and a script error if any.",
        &[("names", Kind::Names, false, "Check names; all checks without it."), WAIT],
    ),
    (
        "render",
        "Render built parts (stale ones are built first), or the shapes a throwaway script \
         shows, as a PNG image: orthographic views with the camera fitted to what is rendered \
         or to a region, or the perspective picture of a photo camera at a position you give \
         (to compare the model with a photo). A section cuts the bodies open, thin_mm marks \
         walls too thin to print. Returns the image, its path under out/renders/, the bbox of \
         the rendered parts and per view where the camera looks along and which axis is up.",
        &[
            ("view", Kind::Text, false, "iso (default), front, back, left, right, top or bottom."),
            (
                "views",
                Kind::Names,
                false,
                "2 to 6 views, e.g. [\"iso\", \"front\", \"top\"]: one contact sheet image with \
                 a label per view instead of `view`; width and height are the size of one view.",
            ),
            ("parts", Kind::Names, false, "Part names; all parts without it."),
            (
                "source",
                Kind::Text,
                false,
                "A throwaway script instead of parts: its show(shape, name) shapes are rendered \
                 (part(\"Name\") and value(\"id\") work as in run_script). Nothing is written.",
            ),
            (
                "region",
                Kind::Region,
                false,
                "Zoom: frame this box {min: [x, y, z], max: [x, y, z]} (mm) instead of everything.",
            ),
            (
                "camera",
                Kind::Camera,
                false,
                "A photo camera instead of view, views and region: {eye: [x, y, z], target: \
                 [x, y, z]} in model mm, perspective, nothing is fitted. The lens is focal_mm \
                 (35 mm equivalent, EXIF FocalLengthIn35mmFilm; default 50) or fov_deg (vertical \
                 field of view); +Z is up in the image, roll_deg turns the camera clockwise \
                 about its viewing direction. Give width and height the aspect ratio of the \
                 photo. The pose of photogrammetry works as well: {rotation: [[..], [..], \
                 [..]], translation: [tx, ty, tz]} instead of eye, target and roll_deg (model \
                 to camera as in OpenCV and COLMAP: x right, y down, z along the view), with \
                 focal_px, the principal point center: [cx, cy] and image_size: [w, h] (the \
                 picture those pixels refer to; it also gives width and height their ratio), \
                 and the lens's first radial distortion k1.",
            ),
            (
                "section",
                Kind::Section,
                false,
                "Cut the bodies open: {plane: \"yz\", offset: 0} is the plane x = 0, \"xz\" \
                 is y = offset, \"xy\" is z = offset (mm). The side the camera stands on is \
                 cut away and the cut through material is filled orange. Without view, views \
                 or camera the view looks straight at the cut (yz: right, xz: front, xy: top).",
            ),
            (
                "thin_mm",
                Kind::Number,
                false,
                "Mark in magenta where a wall is thinner than this many mm, e.g. 0.4 for one \
                 line of a 0.4 mm nozzle. The result gets thin: {area_mm2, thinnest_mm, \
                 thinnest_at, bbox, parts: [{part, area_mm2, thinnest_mm, places, worst: \
                 [{thinnest_mm, at, area_mm2, bbox}]}]}: per part its thin places, the \
                 thinnest first (at most 5); render a bbox as region to look closer.",
            ),
            (
                "thin_edge_mm",
                Kind::Number,
                false,
                "With thin_mm: do not measure the strip of this many mm beside sharp edges \
                 (a wedge, a chamfer, the rim of a rounding), where every body is thin. Walls \
                 with parallel faces are measured as before. Default 0: everything.",
            ),
            (
                "print_surfaces",
                Kind::PrintSurfaces,
                false,
                "true: colour the model by how each face prints in the pose its part declares \
                 (the model stays where it is modelled): blue lies on the bed, amber is a \
                 shallow slope with terraces, red looks down and needs support; grey prints \
                 clean. On a part that declares visible faces the colours are pale where it \
                 is not seen. Or {layer_mm?, overhang_deg?, step_mm?} for other settings than \
                 0.2, 45, 0.4. The result gets print: {settings, colors, parts, warnings}, the \
                 parts as print_report answers them. Not together with thin_mm or style \
                 \"edges\".",
            ),
            (
                "background",
                Kind::Text,
                false,
                "\"transparent\": nothing but the bodies and their edges, no bed, grid or \
                 axes, the rest of the PNG transparent (to lay it over a photo yourself); \
                 \"scene\" is the default.",
            ),
            (
                "style",
                Kind::Text,
                false,
                "\"edges\": only the visible edges of the bodies as lines (edge_color), the \
                 bodies themselves are not painted; \"solid\" is the default.",
            ),
            (
                "edge_color",
                Kind::Text,
                false,
                "Colour of style edges, \"#RRGGBB\" (default #FFE600).",
            ),
            (
                "underlay",
                Kind::Text,
                false,
                "A photo of the project under the picture, e.g. lib/photos/R07.jpg (see \
                 file_list photos), with camera or one view: the model is drawn over it \
                 without bed and grid. width and height follow the photo's aspect ratio \
                 (1024 on its longer side without both).",
            ),
            (
                "opacity",
                Kind::Number,
                false,
                "With underlay: how much the model covers the photo, 0 to 1 (default 0.5, \
                 with style edges 1).",
            ),
            (
                "width",
                Kind::Integer,
                false,
                "Image width in pixels (default 1024; from height and the photo's ratio with \
                 underlay or camera.image_size).",
            ),
            ("height", Kind::Integer, false, "Image height in pixels (default 768; as width)."),
            (
                "crop",
                Kind::Crop,
                false,
                "With camera: render only this part {x, y, width, height} of the camera's \
                 picture, in pixels of the picture width x height from its top left corner. \
                 The camera and its lens stay those of the whole picture, so a detail gets \
                 all the pixels: with a crop, width and height may be up to 32768 (the crop \
                 itself at most 8192 a side). An underlay is cut to the same part. The result \
                 gets crop and picture: {width, height}; width and height are the image's.",
            ),
        ],
    ),
    (
        "photo_info",
        "What a photo in the project says about its camera: picture size as displayed, focal \
         length, its 35 mm equivalent (focal_35mm: the focal_mm of render and camera_solve) and \
         field of view, camera and lens model, from the EXIF data of a JPEG, HEIC/HEIF or PNG \
         file. The human puts photos into lib/; file_list shows them as photos.",
        &[("path", Kind::Text, true, "Project-relative path, e.g. lib/photos/R06.jpg.")],
    ),
    (
        "camera_solve",
        "Find the camera of a photo from points whose place in the model is known: where it \
         stood, where it looked and, without focal_mm or fov_deg, its focal length. Give at \
         least 4 points with a lens, 6 without, spread over the picture and not all in one \
         plane; more points average out reading errors. The answer has camera (use it as \
         camera of render with the same width:height to picture the model as the photo shows \
         the original), rms_px and per point where the camera puts it and the error, \
         alternative if a second camera fits nearly as well, and warnings. The pinhole has no \
         lens distortion and looks through the middle of the picture: use the uncropped photo. \
         Fine adjustment: lines (a line of the model and pixels anywhere along it in the \
         photo, each pixel one equation; camera_edges with model_points gives the model \
         lines) refine what points alone leave some pixels off, start adjusts a camera found \
         before, solve_k1 finds the lens distortion too (then camera has k1, with k1_sigma, \
         k1_reach and rms_px_without_k1, with a given lens also without_k1_focal_found; \
         k1_sigma covers reading errors only, not differences between model and photo or a \
         focal length given wrong, which k1 can take up: a warning says when the pixels do \
         not fix it, a focal length found does as well, or it lowers the error little). Points or pixels far off the \
         others are weighted down (Huber) and named in a warning, not left out. Example of a \
         refinement that keeps the lens: {width, height, start: <camera of the last answer>, \
         lines: [...], focal_mm: 54}; with fov_deg in start but no focal_mm the focal length \
         is searched again.",
        &[
            (
                "width",
                Kind::Number,
                true,
                "Width in pixels of the picture the pixel coordinates refer to (the photo, or \
                 the copy you measured on; only the scale must match the points).",
            ),
            ("height", Kind::Number, true, "Its height in pixels."),
            (
                "points",
                Kind::Matches,
                false,
                "[{pixel: [u, v], model: [x, y, z], name?}]: pixel from the top left corner of \
                 the displayed picture (u right, v down), model in mm as measure, bbox or the \
                 script give it. Needed without start.",
            ),
            (
                "lines",
                Kind::Lines,
                false,
                "[{model: [[x, y, z], …], pixels: [[u, v], …], name?}]: a line of the model \
                 (2 or more points, a polyline) and pixels where the photo shows it, anywhere \
                 along it, not only at its ends. Straight sharp edges are best; an outline of a \
                 round body moves with the camera. Answered per line: pixels, rms_px, max_px.",
            ),
            (
                "start",
                Kind::Camera,
                false,
                "A camera found before (the camera of an earlier answer, as render takes it): \
                 only it is adjusted, no search; points may then be left out. Its center and k1 \
                 are kept, its lens is where the search for the focal length begins: give \
                 focal_mm (or fov_deg) beside start to keep the lens.",
            ),
            (
                "solve_k1",
                Kind::Flag,
                false,
                "true: also find k1, the radial distortion of the lens (needs 6 points, or 12 \
                 equations with start: a point gives two, a pixel on a line one).",
            ),
            (
                "focal_mm",
                Kind::Number,
                false,
                "The lens as 35 mm equivalent focal length (focal_35mm of photo_info): kept, \
                 not solved.",
            ),
            ("fov_deg", Kind::Number, false, "Or the vertical field of view in degrees."),
        ],
    ),
    (
        "camera_edges",
        "The edges of the model as a photo camera sees them, as lines in pixels: outlines \
         (where a body ends against what is behind it), creases (two visible faces meet at an \
         angle) and borders (the rim of an open mesh), hidden parts removed. Compare them with \
         the edges you measured in the photo: a distance in pixels is, at the line's depth, \
         depth_mm / focal_px mm per pixel on the model. Answer: {width, height, focal_px, \
         lines: [{kind, part, length_px, depth_mm: [near, far], pixels: [[u, v], …]}], short, \
         dropped}, pixels from the top left corner (u right, v down), the longest line first. \
         No picture is rendered; render with the same camera shows it.",
        &[
            (
                "camera",
                Kind::Camera,
                true,
                "The camera as render takes it: {eye, target, roll_deg?} or {rotation, \
                 translation}, a lens (focal_mm, fov_deg or focal_px with image_size), center, \
                 k1; what camera_solve answers.",
            ),
            (
                "width",
                Kind::Integer,
                false,
                "Width in pixels of the picture the lines are given in: the photo you measure \
                 on (default 1024, or from height and camera.image_size).",
            ),
            ("height", Kind::Integer, false, "Its height in pixels (default 768; as width)."),
            (
                "parts",
                Kind::Names,
                false,
                "Part names whose lines are listed; default: all parts. Every part hides what \
                 is behind it, named or not, as in the photo.",
            ),
            (
                "source",
                Kind::Text,
                false,
                "Instead of parts: a Rhai script whose shown shapes are taken (as in render).",
            ),
            (
                "kinds",
                Kind::Names,
                false,
                "Only these kinds of lines: \"outline\", \"crease\", \"border\". Default: all.",
            ),
            (
                "min_px",
                Kind::Number,
                false,
                "Leave out lines shorter than this many pixels (default 8).",
            ),
            (
                "max_lines",
                Kind::Integer,
                false,
                "Keep the longest lines, this many at most (default 200, up to 2000); dropped \
                 counts the rest.",
            ),
            (
                "crease_deg",
                Kind::Number,
                false,
                "Faces that meet at more than this angle make a crease (default 25); raise it \
                 to leave out the facets of coarse round bodies.",
            ),
            (
                "model_points",
                Kind::Flag,
                false,
                "true: every line also has model: [[x, y, z], …], the same points on the model \
                 in mm. Default false.",
            ),
        ],
    ),
    (
        "bodies",
        "The separate bodies of every part with their place and size, as a slicer gets them: \
         groups of triangles that hang together. A part that should be one piece and is \
         several has a loose piece (a box that floats above its mast, a rail that misses the \
         deck). Answer: {parts: [{part, bodies, voids, volume_mm3, list: [{volume_mm3, \
         size_mm, bbox: {min, max}, center, triangles, closed, box_gap_mm, void?}], more}]}, \
         the largest body first; box_gap_mm is how far its box is from the box of the nearest \
         other body of the part (0: they touch or overlap, which still is no joint); void: an \
         enclosed hollow. Warnings name every part that is more than one body. Render a bbox \
         as region to look at a body.",
        &[
            ("parts", Kind::Names, false, "Part names; default: all parts."),
            (
                "source",
                Kind::Text,
                false,
                "Instead of parts: a Rhai script whose shown shapes are taken (as in render).",
            ),
            (
                "max_bodies",
                Kind::Integer,
                false,
                "List at most this many bodies per part (default 20, up to 200); more counts \
                 the rest.",
            ),
        ],
    ),
    (
        "print_report",
        "How the parts come out of an FDM printer, each in the print pose it declares (option \
         pose of part; a part with print_with lies as its host does). Per part: height and \
         layers, the contact with the bed (contact: {area_mm2, size_mm}; slender = height over \
         the shorter side of the contact), and its surface in mm² by how it prints: bed_mm2 \
         (on the plate), top_mm2 (level, closed by the top pattern), wall_mm2 (even layer \
         lines), stepped_mm2 (a shallow rising slope: terraces wider than step_mm, the widest \
         in widest_step: {width_mm, slope_deg, at}) and overhang_mm2 (looks down, flatter \
         than overhang_deg: needs support, which leaves marks). visible gives the same for \
         the faces the part declares as seen (part options visible and hidden), or null. \
         starts are places where printing would begin in the air (count, at). Places are in \
         model coordinates, as render shows them. Answer: {settings, parts: [{part, posed: \
         \"declared\" | \"asked\" | \"as_modelled\", rotate, …}]} and warnings for what a \
         reader should not miss. render with print_surfaces shows the same in colours. No \
         slicer runs: support that stands on the part and seams are not judged.",
        &[
            ("parts", Kind::Names, false, "Part names; default: all parts."),
            (
                "source",
                Kind::Text,
                false,
                "Instead of parts: a Rhai script whose shown shapes are measured as they \
                 stand (as in render), e.g. to try a split before it is a part.",
            ),
            (
                "rotate",
                Kind::Turns,
                false,
                "Try another pose without changing the part: [axis, degrees] or a list of \
                 them, as the part option pose takes it, e.g. [\"x\", 180] or [[\"x\", 90], \
                 [\"z\", 45]]; axis is \"x\", \"y\", \"z\" or [x, y, z]. It replaces the pose of \
                 every part named.",
            ),
            ("layer_mm", Kind::Number, false, "Layer height in mm (default 0.2)."),
            (
                "overhang_deg",
                Kind::Number,
                false,
                "A face that looks down needs support if it is flatter than this many degrees \
                 from the horizontal (default 45).",
            ),
            (
                "step_mm",
                Kind::Number,
                false,
                "A rising slope counts as stepped if its layers stand back from each other by \
                 more than this many mm (default 0.4, one line of a 0.4 mm nozzle). The step \
                 is layer_mm / tan(slope).",
            ),
        ],
    ),
    (
        "pose_candidates",
        "The poses a part could print in, best first: lying on each of its large flat faces \
         and on the six sides of its box, each turned so it fits the printer's bed and height. \
         A candidate is ok unless it breaks a rule (rejected: no_flat_contact, \
         does_not_fit_the_bed, too_high, support_on_visible_faces); among the ok ones the \
         lowest cost_mm2 wins: overhang_mm2 + 0.5 x stepped_mm2 of the faces that are seen \
         (all faces if the part declares none visible), 0.3 x overhang_mm2 of hidden faces, \
         10 mm² per place that starts in the air. Ties go to the larger bed contact, then the \
         lower height. Answer: {settings, printer, bed, parts: [{part, candidates: [{rank, \
         ok, rejected, cost_mm2, current, pose, rotate, down, size_mm, height_mm, contact, \
         surface, visible, starts, …}], more, current: {rank, of, ok, pose}}]}; pose is the \
         part option to write (null: as modelled), down the model direction that faces the \
         bed. Warnings name a part whose pose is not the best and a best pose that stands \
         tall on a small foot. No slicer runs: compare the best few with picture.",
        &[
            ("parts", Kind::Names, false, "Part names; default: all parts."),
            (
                "source",
                Kind::Text,
                false,
                "Instead of parts: a Rhai script whose shown shapes are ranked (as in render).",
            ),
            ("layer_mm", Kind::Number, false, "Layer height in mm (default 0.2)."),
            (
                "overhang_deg",
                Kind::Number,
                false,
                "A face that looks down needs support if it is flatter than this many degrees \
                 from the horizontal (default 45).",
            ),
            (
                "step_mm",
                Kind::Number,
                false,
                "A rising slope counts as stepped if its layers stand back by more than this \
                 many mm (default 0.4).",
            ),
            (
                "printer",
                Kind::Text,
                false,
                "Printer id whose bed and height the poses must fit, default bambu-lab-p1s.",
            ),
            (
                "max",
                Kind::Integer,
                false,
                "Candidates listed per part (default 6, up to 12); more counts the rest.",
            ),
            (
                "picture",
                Kind::Flag,
                false,
                "true: also a contact sheet of the listed candidates of the one part named, \
                 each lying on the bed, numbered by rank, coloured as render with \
                 print_surfaces colours them.",
            ),
            (
                "view",
                Kind::Text,
                false,
                "The view of the picture: iso (default), or bottom to see the faces that look \
                 down; front, back, left, right, top.",
            ),
        ],
    ),
    (
        "export",
        "Write out/<part>.<format> for printing or exchange (parts are built first if needed), \
         STL and 3MF in each part's print pose (option pose of part). With kit: one file \
         out/<kit>.<format> with all parts, each count times, arranged on the bed. With \
         project: one Bambu Studio project out/<project>.3mf with all parts on plates, each in \
         the filament of its colour (option color of part). The answer lists per file the \
         size, triangles, whether the mesh is watertight, and warnings.",
        &[
            ("parts", Kind::Names, false, "Part names (parts or from_kit is needed)."),
            ("from_kit", Kind::Text, false, "Adds the parts of this kit (option kit of part)."),
            ("format", Kind::Text, true, "stl, 3mf (one object per part) or step."),
            ("kit", Kind::Text, false, "File name of one file with all parts (stl or 3mf)."),
            ("bed_mm", Kind::Number, false, "Bed width for arranging a kit (default 256)."),
            ("project", Kind::Text, false, "File name of a Bambu Studio project (format 3mf)."),
            (
                "multicolor",
                Kind::Flag,
                false,
                "For project: parts with print_with print inside their host as one multi-colour \
                 object (AMS). Default false: every part its own object, one colour per plate.",
            ),
            (
                "printer",
                Kind::Text,
                false,
                "For project: printer id (bed and presets), default bambu-lab-p1s; a wrong \
                 id answers with the known ones.",
            ),
        ],
    ),
    ("values", "All target values with source and status, and the ids that are assumptions.", &[]),
    (
        "save_state",
        "Run all checks and, if every part builds and every check passes, commit the project \
         files with Git. Refused with kind gate otherwise.",
        &[("message", Kind::Text, true, "The commit message.")],
    ),
    (
        "fit_sample",
        "Write a fit sample into the project: parts/fit_sample.rhai declares the part \
         \"Fit sample\", a plate (depth thick) with a row of through holes for a pin of pin_d, \
         each with one of the clearances per side and its number engraved (hundredths of a \
         mm), and as many loose pins on a foot. values/fit.toml gets fit.press 0.1 and \
         fit.slip 0.2 as assumptions, unless it is there or another file of values/ defines \
         them. Printed once per printer and \
         filament and tried by the human, the clearances that fit become measured values \
         that joints read: hole(d, l, value(\"fit.slip\")). Answer: {part, files, clearances, \
         pin_d, depth, next}. Refused when parts/fit_sample.rhai is there: change it with \
         file_write.",
        &[
            ("pin_d", Kind::Number, false, "Pin diameter in mm (default 3, 0.5 to 20)."),
            (
                "depth",
                Kind::Number,
                false,
                "Plate thickness, the length a pin engages, in mm (default 4, 1 to 20).",
            ),
            (
                "clearances",
                Kind::Numbers,
                false,
                "Clearances per side in mm, one hole each (default 0 to 0.3 in steps of \
                 0.05; 1 to 12 numbers from 0 to 1).",
            ),
            (
                "labels",
                Kind::Flag,
                false,
                "Engrave the clearances (default true; the font is copied into lib/examples/ \
                 if missing).",
            ),
        ],
    ),
    (
        "kit_report",
        "A kit of single-colour pieces as a whole (option kit of part). A piece is what prints \
         as one object: a part, or with multicolor a host with its guests (print_with), \
         measured together without the faces where they lie against each other. Per piece its \
         colour, filaments, bodies, how its seen faces print in its declared pose (all faces \
         if it declares no visible ones), the rank of that pose among the pose candidates and \
         the best pose if it is clearly better, its plate and whether it fits the bed. Answer: \
         {kit, settings, printer, multicolor, slots, totals: {pieces, colours, plates, \
         multicolour_pieces, seen_overhang_mm2, seen_stepped_mm2, starts, overlaps}, problems: \
         [{kind, count, total?, unit?, worst (first what breaks a rule, then the largest), more}] with the kinds in the \
         order they cost (filament_changes, ams_slots, overlaps, seen_support, starts_in_air, \
         off_bed, pose_not_best, no_good_pose, seen_terraces), pieces: [{part, color, count, \
         bodies, seen_declared, seen_overhang_mm2, seen_stepped_mm2, starts, height_mm, \
         layers, filaments, plate, fits, pose: {rank, of, ok, rejected, cost_mm2, pose}, \
         best?, guests?, print_with?}], overlaps?}. Compare two variants of a split by their \
         totals, which count every copy of a piece (pieces list them once); plates are laid out as export with project does.",
        &[
            ("kit", Kind::Text, false, "The kit; default: the parts named, else all parts."),
            ("parts", Kind::Names, false, "Instead of kit: part names."),
            (
                "printer",
                Kind::Text,
                false,
                "Printer id whose bed the poses and plates must fit, default bambu-lab-p1s.",
            ),
            ("layer_mm", Kind::Number, false, "Layer height in mm (default 0.2)."),
            (
                "overhang_deg",
                Kind::Number,
                false,
                "A face that looks down needs support if it is flatter than this many degrees \
                 from the horizontal (default 45).",
            ),
            (
                "step_mm",
                Kind::Number,
                false,
                "A rising slope counts as stepped if its layers stand back by more than this \
                 many mm (default 0.4).",
            ),
            (
                "multicolor",
                Kind::Flag,
                false,
                "Pieces with print_with print inside their host as one object, as export with \
                 multicolor does (default false: every piece on its own).",
            ),
            (
                "overlaps",
                Kind::Flag,
                false,
                "Also intersect the pieces (as the tool overlaps; may take minutes).",
            ),
            (
                "slots",
                Kind::Integer,
                false,
                "Filament slots of the printer (default 4, an AMS): a plate that needs more is a \
                 problem.",
            ),
        ],
    ),
];

/// The schema of `points` of `camera_solve`.
fn matches_schema() -> Value {
    let numbers = |n: u32| json!({"type": "array", "items": {"type": "number"}, "minItems": n, "maxItems": n});
    json!({
        "type": "array",
        "items": {
            "type": "object",
            "properties": {
                "pixel": numbers(2),
                "model": numbers(3),
                "name": {"type": "string"},
            },
            "required": ["pixel", "model"],
            "additionalProperties": false,
        },
    })
}

/// The schema of `lines` of `camera_solve`.
fn lines_schema() -> Value {
    let points = |n: u32, least: u32| json!({"type": "array", "minItems": least, "items": {"type": "array", "items": {"type": "number"}, "minItems": n, "maxItems": n}});
    json!({
        "type": "array",
        "items": {
            "type": "object",
            "properties": {
                "model": points(3, 2),
                "pixels": points(2, 1),
                "name": {"type": "string"},
            },
            "required": ["model", "pixels"],
            "additionalProperties": false,
        },
    })
}

fn schema((_, kind, _, description): &Arg) -> Value {
    let mut property = match kind {
        Kind::Text => json!({"type": "string"}),
        Kind::Number => json!({"type": "number"}),
        Kind::Integer => json!({"type": "integer"}),
        Kind::Flag => json!({"type": "boolean"}),
        Kind::Names => json!({"type": "array", "items": {"type": "string"}}),
        Kind::Numbers => json!({"type": "array", "items": {"type": "number"}}),
        Kind::Id => json!({"type": ["integer", "string"]}),
        Kind::AgentState => {
            json!({"type": "string", "enum": ["in_progress", "blocked", "review"]})
        }
        Kind::Region => {
            let corner =
                json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3});
            json!({"type": "object", "properties": {"min": corner, "max": corner}, "required": ["min", "max"]})
        }
        Kind::Camera => {
            let numbers = |n: u32| json!({"type": "array", "items": {"type": "number"}, "minItems": n, "maxItems": n});
            let number = json!({"type": "number"});
            json!({
                "type": "object",
                "properties": {
                    "eye": numbers(3),
                    "target": numbers(3),
                    "roll_deg": number,
                    "rotation": {"type": "array", "items": numbers(3), "minItems": 3, "maxItems": 3},
                    "translation": numbers(3),
                    "fov_deg": number,
                    "focal_mm": number,
                    "focal_px": number,
                    "image_size": numbers(2),
                    "center": numbers(2),
                    "k1": number,
                },
                "additionalProperties": false,
            })
        }
        Kind::Matches => matches_schema(),
        Kind::Lines => lines_schema(),
        Kind::Files => json!({
            "type": "array",
            "minItems": 1,
            "maxItems": files::MAX_FILES,
            "items": {
                "type": "object",
                "properties": {"path": {"type": "string"}, "content": {"type": "string"}},
                "required": ["path", "content"],
                "additionalProperties": false,
            },
        }),
        Kind::Turns => json!({"type": "array", "minItems": 1}),
        Kind::PrintSurfaces => {
            let number = json!({"type": "number"});
            json!({
                "type": ["boolean", "object"],
                "properties": {"layer_mm": number, "overhang_deg": number, "step_mm": number},
                "additionalProperties": false,
            })
        }
        Kind::Crop => {
            let pixels = json!({"type": "integer", "minimum": 0});
            json!({
                "type": "object",
                "properties": {"x": pixels, "y": pixels, "width": pixels, "height": pixels},
                "required": ["x", "y", "width", "height"],
                "additionalProperties": false,
            })
        }
        Kind::Section => json!({
            "type": "object",
            "properties": {
                "plane": {"type": "string", "enum": ["xy", "xz", "yz"]},
                "offset": {"type": "number"},
            },
            "required": ["plane", "offset"],
            "additionalProperties": false,
        }),
    };
    property["description"] = json!(description);
    property
}

/// The tools only a workspace server has.
fn own(workspace: bool) -> &'static [Tool] {
    if workspace { &WORKSPACE_TOOLS } else { &[] }
}

/// The arguments of the tool `name`: in a workspace every tool of a
/// project takes `in_project` first.
fn arguments(workspace: bool, name: &str, declared: &'static [Arg]) -> Vec<&'static Arg> {
    let bound = workspace && TOOLS.iter().any(|t| t.0 == name) && !GLOBAL.contains(&name);
    bound.then_some(&IN_PROJECT).into_iter().chain(declared).collect()
}

/// `tools/list`; a workspace server lists its own tools first.
pub(super) fn list(workspace: bool) -> Value {
    let tools: Vec<Value> = own(workspace)
        .iter()
        .chain(&TOOLS)
        .map(|(name, description, declared)| {
            let args = arguments(workspace, name, declared);
            let properties: Map<String, Value> =
                args.iter().map(|arg| (arg.0.to_owned(), schema(arg))).collect();
            let required: Vec<&str> = args.iter().filter(|a| a.2).map(|a| a.0).collect();
            json!({
                "name": name,
                "description": description,
                "inputSchema": {"type": "object", "properties": properties, "required": required,
                    "additionalProperties": false},
            })
        })
        .collect();
    json!({"tools": tools})
}

/// What a tool answers.
enum Reply {
    /// The envelope of the service, handed through.
    Envelope(Value),
    Result(Value),
    /// A result and warnings about it.
    Warned(Value, Vec<String>),
    /// A result, warnings about it and a PNG as base64.
    Image(Value, Vec<String>, String),
}

/// A tool call refused here: `kind` and `message` of the envelope's error.
pub(super) struct Refusal(pub(super) &'static str, pub(super) String);

/// The tools of one project.
struct Bound<'a> {
    project: &'a ProjectDir,
}

fn bad_request(message: String) -> Refusal {
    Refusal("bad_request", message)
}

/// The answer of a tool computed in this process (`camera_edges` and the
/// like): an error of the arguments is `bad_request`, a service that is
/// busy answers as for every tool, and a part that does not build, a
/// failed script or a blind camera is the tool's own error.
fn computed<T>(
    tool: &'static str,
    answer: Result<anyhow::Result<T>, String>,
    reply: impl FnOnce(T) -> Reply,
) -> Result<Reply, Refusal> {
    answer.map_err(bad_request)?.map(reply).map_err(|e| {
        let busy = client::error_kind(&e) == "busy";
        Refusal(if busy { "busy" } else { tool }, format!("{e:#}"))
    })
}

/// A result with its warnings.
fn warned((result, warnings): (Value, Vec<String>)) -> Reply {
    Reply::Warned(result, warnings)
}

/// Refuses a call with an argument the tool does not know (AG-MC-02: dropped
/// silently, `part` for `parts` would mean all parts) or without one it
/// needs. The unknown one first: it is mostly the reason for the missing one.
fn accepted(name: &str, declared: &[&Arg], args: &Value) -> Result<(), Refusal> {
    let mut given = args.as_object().into_iter().flat_map(Map::keys);
    if let Some(unknown) = given.find(|key| declared.iter().all(|arg| arg.0 != key.as_str())) {
        let known: Vec<&str> = declared.iter().map(|arg| arg.0).collect();
        let known = if known.is_empty() { "none".to_owned() } else { known.join(", ") };
        return Err(bad_request(format!(
            "{name}: unknown argument {unknown:?}; the tool takes: {known}"
        )));
    }
    match declared.iter().find(|arg| arg.2 && args[arg.0].is_null()) {
        Some(arg) => Err(bad_request(format!("{name}: the argument {:?} is missing", arg.0))),
        None => Ok(()),
    }
}

/// The arguments `keys` that are present, as a request body.
fn pick(args: &Value, keys: &[&str]) -> Value {
    let present = keys.iter().filter(|k| !args[**k].is_null());
    Value::Object(present.map(|k| ((*k).to_owned(), args[*k].clone())).collect())
}

impl Server {
    /// `tools/call`: one text content with the envelope `{ok, duration_s,
    /// warnings, result|error}`, `isError = !ok`; `render` adds the image.
    pub(super) fn call(&self, params: &Value) -> Result<Value, RpcError> {
        let name = params["name"].as_str().unwrap_or_default();
        let workspace = matches!(self.scope, Scope::Workspace(_));
        let Some((_, _, declared)) = own(workspace).iter().chain(&TOOLS).find(|t| t.0 == name)
        else {
            return Err((INVALID_PARAMS, format!("unknown tool {name:?}")));
        };
        let declared = arguments(workspace, name, declared);
        let none = json!({});
        let args = if params["arguments"].is_null() { &none } else { &params["arguments"] };
        let start = Instant::now();
        let reply = accepted(name, &declared, args).and_then(|()| self.dispatch(name, args));
        let warned = |result: Value, warnings: Vec<String>| {
            json!({"ok": true, "duration_s": start.elapsed().as_secs_f64(), "warnings": warnings,
                "result": result})
        };
        let done = |result: Value| warned(result, Vec::new());
        let (envelope, image) = match reply {
            Ok(Reply::Envelope(envelope)) => (envelope, None),
            Ok(Reply::Result(result)) => (done(result), None),
            Ok(Reply::Warned(result, warnings)) => (warned(result, warnings), None),
            Ok(Reply::Image(result, warnings, png)) => (warned(result, warnings), Some(png)),
            Err(Refusal(kind, message)) => (
                json!({"ok": false, "duration_s": start.elapsed().as_secs_f64(), "warnings": [],
                    "result": null, "error": {"kind": kind, "message": message}}),
                None,
            ),
        };
        let mut content = vec![json!({"type": "text", "text": envelope.to_string()})];
        if let Some(data) = image {
            content.push(json!({"type": "image", "data": data, "mimeType": "image/png"}));
        }
        Ok(json!({"content": content, "isError": envelope["ok"] != json!(true)}))
    }

    /// The tools without a project are answered here; every other one by
    /// the project of the server or, in a workspace, by the one the call
    /// names (opened per call: the server keeps no current project).
    fn dispatch(&self, name: &str, args: &Value) -> Result<Reply, Refusal> {
        let text = |key: &str| args[key].as_str().unwrap_or_default();
        let opened;
        let project = match (name, &self.scope) {
            ("guide", _) => return Ok(Reply::Result(json!({"text": self.guide()}))),
            ("api_reference", _) => {
                return match api_reference(args["search"].as_str()) {
                    Some(reference) => Ok(Reply::Result(json!({"text": reference}))),
                    None => Err(Refusal(
                        "not_found",
                        format!(
                            "no section of the script API reference contains {:?}",
                            text("search")
                        ),
                    )),
                };
            }
            ("camera_solve", _) => {
                return photo::solve(args)
                    .map(|(result, warnings)| Reply::Warned(result, warnings))
                    .map_err(bad_request);
            }
            ("project_list", Scope::Workspace(workspace)) => {
                return workspace.list().map(Reply::Result);
            }
            ("project_create", Scope::Workspace(workspace)) => {
                return workspace.create(text("name")).map(Reply::Result);
            }
            (_, Scope::Project(project)) => project,
            (_, Scope::Workspace(workspace)) => {
                opened = workspace.project(text("in_project"))?;
                &opened
            }
        };
        Bound { project }.dispatch(name, args)
    }
}

impl Bound<'_> {
    fn dispatch(&self, name: &str, args: &Value) -> Result<Reply, Refusal> {
        let dir = self.project.dir();
        let text = |key: &str| args[key].as_str().unwrap_or_default();
        let local = |result: Result<Value, String>| result.map(Reply::Result).map_err(bad_request);
        match name {
            "project_status" => self.service("GET", "/status", None, QUICK),
            "values" => self.service("GET", "/values", None, QUICK),
            "task_list" => self.task_list(args["state"].as_str()),
            "task_get" => self.task_get(text("id")),
            "task_create" => {
                let body = pick(args, &["title", "kind", "body", "parts", "checks"]);
                self.service("POST", "/task", Some(body), QUICK)
            }
            "task_update" => {
                // Whatever the caller sends: over MCP the role is the agent.
                let mut body = pick(args, &["state", "note", "parts", "checks"]);
                body["role"] = json!("agent");
                self.service("POST", &format!("/task/{}", segment(text("id"))), Some(body), QUICK)
            }
            "file_list" => local(files::list(dir, args["dir"].as_str())),
            "file_read" => local(files::read(dir, text("path"))),
            "photo_info" => files::photo(dir, text("path"))
                .and_then(|file| photo::info(&file, text("path")))
                .map(|(result, warnings)| Reply::Warned(result, warnings))
                .map_err(bad_request),
            "camera_edges" => computed("camera_edges", edges::edges(self.project, args), warned),
            "bodies" => computed("bodies", bodies::bodies(self.project, args), warned),
            "kit_report" => computed("kit_report", kit::report(self.project, args), warned),
            "print_report" => {
                computed("print_report", printing::report(self.project, args), warned)
            }
            "pose_candidates" => {
                computed("pose_candidates", printing::candidates(self.project, args), |answer| {
                    match answer {
                        (result, warnings, Some(png)) => Reply::Image(result, warnings, png),
                        (result, warnings, None) => Reply::Warned(result, warnings),
                    }
                })
            }
            "file_write" => match args["content"].as_str() {
                Some(content) => self.file_write(text("path"), content),
                None => Err(bad_request("file_write: content must be a string".to_owned())),
            },
            "files_write" => self.files_write(&args["files"]),
            "fit_sample" => self.fit_sample(args),
            "build" => self.waiting("/build", pick(args, &["parts", "wait_s"])),
            "check" => self.waiting("/check", pick(args, &["names", "wait_s"])),
            "run_script" => self.waiting("/run", pick(args, &["source", "wait_s"])),
            "job" => {
                let id = args["id"].as_str().map_or_else(|| args["id"].to_string(), str::to_owned);
                let path = format!("/job/{}", segment(&id));
                if args["cancel"] == json!(true) {
                    self.service("POST", &format!("{path}/cancel"), None, QUICK)
                } else {
                    self.service("GET", &path, None, QUICK)
                }
            }
            "measure" => self.service("POST", "/measure", Some(pick(args, &["a", "b"])), LONG),
            "overlaps" => self.service(
                "POST",
                "/overlaps",
                Some(pick(args, &["parts", "min_mm3", "min_mm"])),
                LONG,
            ),
            "export" => self.service(
                "POST",
                "/export",
                Some(pick(
                    args,
                    &[
                        "parts",
                        "format",
                        "from_kit",
                        "kit",
                        "bed_mm",
                        "project",
                        "multicolor",
                        "printer",
                    ],
                )),
                LONG,
            ),
            "save_state" => self.service("POST", "/save", Some(pick(args, &["message"])), LONG),
            "render" => {
                let (mut result, png) =
                    render::render(dir, args).map_err(|message| Refusal("render", message))?;
                // A script's shapes are not parts: their boxes are in run_script.
                if args["source"].is_null() {
                    result["bbox"] = self.bbox(&args["parts"])?;
                }
                Ok(Reply::Image(result, Vec::new(), png))
            }
            _ => Err(bad_request(format!("the tool {name:?} is not implemented"))),
        }
    }

    /// One request to the project service, started on demand (AG-MC-01).
    fn service(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<Reply, Refusal> {
        let unreachable = |e: anyhow::Error| Refusal(client::error_kind(&e), format!("{e:#}"));
        let client = Client::connect(self.project, &service_command_from_env(), START_TIMEOUT)
            .map_err(unreachable)?;
        client.call(method, path, body.as_ref(), timeout).map(Reply::Envelope).map_err(unreachable)
    }

    /// A request with `wait_s` (build, check, run): the default wait, and an
    /// HTTP timeout that outlasts it.
    fn waiting(&self, path: &str, mut body: Value) -> Result<Reply, Refusal> {
        let wait_s = body["wait_s"].as_f64().unwrap_or(DEFAULT_WAIT_S);
        body["wait_s"] = json!(wait_s);
        let wait = Duration::try_from_secs_f64(wait_s).unwrap_or(Duration::ZERO);
        self.service("POST", path, Some(body), wait + WAIT_MARGIN)
    }

    /// `file_write`; a part or check file comes back with what it declares
    /// (`declared: {parts, checks}`) or its `load_error`, a `lib/` file with
    /// the `load_errors` of all files, once the service has discovered them
    /// (ADR-0055). So `/status` shows the new parts afterwards. A script in a
    /// sub folder of `parts/` or `checks/` gets a `note` instead.
    fn file_write(&self, path: &str, content: &str) -> Result<Reply, Refusal> {
        let mut result = files::write(self.project.dir(), path, content).map_err(bad_request)?;
        let mut answer = json!({});
        self.discovered(std::slice::from_mut(&mut result), &mut answer);
        for (key, value) in answer.as_object().into_iter().flatten() {
            result[key] = value.clone();
        }
        Ok(Reply::Result(result))
    }

    /// `fit_sample {pin_d?, depth?, clearances?, labels?}` (AG-MC-33): the
    /// part file and the values of a fit sample, discovered as
    /// `files_write` discovers, and the font of the labels.
    fn fit_sample(&self, args: &Value) -> Result<Reply, Refusal> {
        let sample = fit::Sample::parse(args).map_err(bad_request)?;
        let root = self.project.dir();
        let fit::Written { files, warnings, next } =
            fit::files(root, &sample).map_err(bad_request)?;
        // The font first: the part is discovered with its labels.
        let font = if sample.labels { fit::font(root).map_err(bad_request)? } else { Vec::new() };
        let given: Vec<(&str, &str)> =
            files.iter().map(|(path, content)| (path.as_str(), content.as_str())).collect();
        let mut written = files::write_all(root, &given).map_err(bad_request)?;
        let mut answer = json!({});
        self.discovered(&mut written, &mut answer);
        written.extend(font);
        answer["part"] = json!(fit::PART);
        answer["files"] = json!(written);
        answer["clearances"] = json!(sample.clearances);
        answer["pin_d"] = json!(sample.pin_d);
        answer["depth"] = json!(sample.depth);
        answer["next"] = json!(next);
        Ok(Reply::Warned(answer, warnings))
    }

    /// `files_write {files: [{path, content}]}` (AG-MC-26): `{files:
    /// [{path, bytes, declared?, load_error?, note?}], load_errors?,
    /// discovering?, discovery_error?}`, with one discovery for all of them.
    fn files_write(&self, files: &Value) -> Result<Reply, Refusal> {
        let shape = || bad_request("files must be an array of {path, content}".to_owned());
        let given: Vec<(&str, &str)> = files
            .as_array()
            .ok_or_else(shape)?
            .iter()
            .map(|file| {
                let entry = file.as_object().filter(|entry| entry.len() == 2)?;
                Some((entry.get("path")?.as_str()?, entry.get("content")?.as_str()?))
            })
            .collect::<Option<_>>()
            .ok_or_else(shape)?;
        let mut written = files::write_all(self.project.dir(), &given).map_err(bad_request)?;
        let mut answer = json!({});
        self.discovered(&mut written, &mut answer);
        answer["files"] = json!(written);
        Ok(Reply::Result(answer))
    }

    /// What the service makes of the files just `written` (`{path, bytes}`
    /// each): a part or check file gets what it declares or its
    /// `load_error`, others a `note` where one helps; `answer` gets what
    /// concerns all of them (`load_errors` after a `lib/` script,
    /// `discovering`, `discovery_error`).
    fn discovered(&self, written: &mut [Value], answer: &mut Value) {
        let mut direct = Vec::new();
        let mut library = false;
        for file in written.iter_mut() {
            let path = file["path"].as_str().unwrap_or_default().to_owned();
            if path == layout::CONFIG_FILE {
                // Finding 3.5: an agent restarted the service to apply new limits.
                file["note"] = json!(
                    "[limits], [mesh] and [cache] apply from the next job; [workers] and \
                     [service] from the next start of the service"
                );
                continue;
            }
            let folder = path.split('/').next().unwrap_or_default();
            if !path.ends_with(".rhai") || !["parts", "checks", "lib"].contains(&folder) {
                continue;
            }
            if folder == "lib" {
                library = true;
            } else if path.matches('/').count() > 1 {
                // Sub folders are not searched (AG-PJ-01).
                file["note"] = json!(
                    "not discovered: only parts/*.rhai and checks/*.rhai (directly in the \
                     folder) are part and check files"
                );
            } else {
                direct.push(path);
            }
        }
        if direct.is_empty() && !library {
            return;
        }
        // A script in lib/ can change what every file declares.
        let files = if library { Value::Null } else { json!(direct) };
        // The files are written either way; a service that cannot say what
        // they declare is reported next to them.
        let found = match self.waiting("/discover", json!({"files": files})) {
            Ok(Reply::Envelope(envelope)) if envelope["ok"] == json!(true) => {
                envelope["result"].clone()
            }
            Ok(Reply::Envelope(envelope)) => {
                answer["discovery_error"] = envelope["error"].clone();
                return;
            }
            Err(Refusal(kind, message)) => {
                answer["discovery_error"] = json!({"kind": kind, "message": message});
                return;
            }
            Ok(_) => return,
        };
        let known = found["files"].as_array().cloned().unwrap_or_default();
        if library {
            let errors: Vec<&Value> =
                known.iter().filter(|f| f["state"] == "failed").map(|f| &f["error"]).collect();
            answer["load_errors"] = json!(errors);
        }
        for file in written.iter_mut().filter(|file| direct.iter().any(|d| file["path"] == **d)) {
            let Some(f) = known.iter().find(|f| f["file"] == file["path"]) else { continue };
            match f["state"].as_str() {
                Some("declared") => {
                    file["declared"] = json!({"parts": f["parts"], "checks": f["checks"]});
                }
                Some("failed") => file["load_error"] = f["error"].clone(),
                _ => {}
            }
        }
        if !found["discovering"].as_array().is_none_or(Vec::is_empty) {
            answer["discovering"] = found["discovering"].clone();
        }
    }

    /// `GET /task/<id>` plus `project`: names and states of the parts and
    /// checks from `/status`, so a new task needs no status call (AG-MC-10).
    fn task_get(&self, id: &str) -> Result<Reply, Refusal> {
        let mut reply = self.service("GET", &format!("/task/{}", segment(id)), None, QUICK)?;
        if let Reply::Envelope(envelope) = &mut reply
            && envelope["ok"] == json!(true)
            && let Reply::Envelope(status) = self.service("GET", "/status", None, QUICK)?
        {
            let states = |key: &str| -> Vec<Value> {
                let list = status["result"][key].as_array().into_iter().flatten();
                list.map(|e| json!({"name": e["name"], "state": e["state"]})).collect()
            };
            envelope["result"]["project"] =
                json!({"parts": states("parts"), "checks": states("checks")});
        }
        Ok(reply)
    }

    /// The bounding box `{min, max, size}` of `parts` (all if null) from
    /// their build results (AG-MC-09); the render has just built them.
    fn bbox(&self, parts: &Value) -> Result<Value, Refusal> {
        let body = json!({"parts": parts, "wait_s": DEFAULT_WAIT_S});
        let Reply::Envelope(built) = self.waiting("/build", body)? else {
            return Ok(Value::Null);
        };
        let selected = |name: &String| parts.as_array().is_none_or(|p| p.contains(&json!(name)));
        let results = built["result"]["parts"].as_object().into_iter().flatten();
        let boxes: Vec<&Value> =
            results.filter(|(name, _)| selected(name)).map(|(_, part)| &part["bbox"]).collect();
        let corner = |key: &str, pick: fn(f64, f64) -> f64| -> Option<Vec<f64>> {
            let axis = |i: usize| {
                boxes.iter().map(|b| b[key][i].as_f64()).reduce(|a, b| Some(pick(a?, b?)))?
            };
            (0..3).map(axis).collect()
        };
        let (Some(min), Some(max)) = (corner("min", f64::min), corner("max", f64::max)) else {
            return Ok(Value::Null);
        };
        let size: Vec<f64> = min.iter().zip(&max).map(|(lo, hi)| hi - lo).collect();
        Ok(json!({"min": min, "max": max, "size": size}))
    }

    /// `GET /tasks`, filtered by `state` here.
    fn task_list(&self, state: Option<&str>) -> Result<Reply, Refusal> {
        let mut reply = self.service("GET", "/tasks", None, QUICK)?;
        if let (Reply::Envelope(envelope), Some(state)) = (&mut reply, state)
            && let Some(tasks) = envelope["result"].as_array_mut()
        {
            tasks.retain(|t| t["state"] == state);
        }
        Ok(reply)
    }
}
