// QOOB3D's own OCCT wrappers (ADR-0004).
//
// Rules for everything in this file:
// - every function catches Standard_Failure (which does NOT derive from
//   std::exception) and rethrows it as std::runtime_error, so cxx turns it
//   into a Rust `Err` instead of aborting the process (ADR-0004);
// - results are returned as flat buffers to keep the FFI surface small.
#pragma once

#include <memory>

#include <TopoDS_Shape.hxx>

#include "rust/cxx.h"

struct Qoob3dMesh;

Qoob3dMesh qoob3d_tessellate(const TopoDS_Shape &shape, double linear_deflection,
                             double angular_deflection);

// Sketch curves for region computations (ADR-0004), all in the local plane
// z = 0: lines (x0 y0 x1 y1), circles (cx cy r), arcs (cx cy r a0 a1, CCW).
struct Qoob3dCurves;

// Solid modelling (ADR-0004). Shapes stay on the thread that runs the script.
// Faces of the given profiles (keys are concatenated, `key_starts` has a
// sentinel), placed into the plane frame (origin u v n, 12 values).
std::unique_ptr<TopoDS_Shape> qoob3d_profile_faces(const Qoob3dCurves &curves,
                                                   rust::Slice<const uint32_t> keys,
                                                   rust::Slice<const uint32_t> key_starts,
                                                   rust::Slice<const double> frame);
// The face inside curves that form one closed outline without
// self-intersection, the first curve running counter-clockwise (neither is
// checked), in the plane z = 0. No General Fuse.
std::unique_ptr<TopoDS_Shape> qoob3d_outline_face(const Qoob3dCurves &curves);
std::unique_ptr<TopoDS_Shape> qoob3d_extrude(const TopoDS_Shape &faces,
                                             rust::Slice<const double> vector,
                                             bool symmetric);
std::unique_ptr<TopoDS_Shape> qoob3d_revolve(const TopoDS_Shape &faces,
                                             rust::Slice<const double> axis, double angle);
// Ruled loft through the outer wires of `faces` (in order); optional tip
// points (empty slice or x y z) before and after.
std::unique_ptr<TopoDS_Shape> qoob3d_loft(const TopoDS_Shape &faces,
                                          rust::Slice<const double> start_point,
                                          rust::Slice<const double> end_point, bool ruled);
// op: 0 fuse, 1 cut (a − b), 2 common. Compounds count as lists of
// arguments, so a batch of shapes is one operation. `fuzzy` > 0 treats
// geometry closer than it as touching, < 0 uses the tolerance of freeform
// inputs (0 for analytic ones); `parallel` uses OCCT's thread pool. On
// freeform faces an invalid result is repaired.
std::unique_ptr<TopoDS_Shape> qoob3d_boolean(const TopoDS_Shape &a, const TopoDS_Shape &b,
                                             uint32_t op, double fuzzy, bool parallel);
// The same on planar faces in the plane z = 0 (profile algebra, AG-PF-02).
// Result: a compound of faces; an empty result is an error.
std::unique_ptr<TopoDS_Shape> qoob3d_profile_boolean(const TopoDS_Shape &a, const TopoDS_Shape &b,
                                                     uint32_t op);
// Distance between two shapes (0 if they touch or overlap). Exact up to
// `max`; beyond it a lower bound (the distance of the bounding boxes).
double qoob3d_distance(const TopoDS_Shape &a, const TopoDS_Shape &b, double max);
// Volume; `relative_error` > 0 integrates adaptively up to that error.
double qoob3d_volume(const TopoDS_Shape &shape, double relative_error);
bool qoob3d_is_valid(const TopoDS_Shape &shape);
// Whether any face is not a plane, cylinder, cone, sphere or torus.
bool qoob3d_has_freeform(const TopoDS_Shape &shape);
// The solids of a shape (compounds are flattened).
uint32_t qoob3d_solid_count(const TopoDS_Shape &shape);

// ---- Script kernel (ADR-0053). Placement and validation live in Rust.

// kind 0 box (corner x y z, size dx dy dz), 1 cylinder (r h), 2 sphere (r),
// 3 cone (r1 r2 h), 4 torus (R r); axis Z through the origin.
std::unique_ptr<TopoDS_Shape> qoob3d_primitive(uint32_t kind, rust::Slice<const double> dims);
// kind 0 translate (dx dy dz), 1 rotate (axis x y z, angle rad), 2 mirror at
// the plane through the origin (normal x y z), 3 scale about the origin (f),
// 4 from the XY plane into a plane frame (origin u v n, 12 values).
std::unique_ptr<TopoDS_Shape> qoob3d_transform(const TopoDS_Shape &shape, uint32_t kind,
                                               rust::Slice<const double> params);
// An empty compound; `qoob3d_compound_add` appends a shape (compounds flattened).
std::unique_ptr<TopoDS_Shape> qoob3d_compound();
void qoob3d_compound_add(TopoDS_Shape &compound, const TopoDS_Shape &part);

// Edges (or faces) of a shape in the order of TopExp::MapShapes (index i + 1).
struct Qoob3dElements;
Qoob3dElements qoob3d_elements(const TopoDS_Shape &shape, bool faces);
// Fillet (or symmetric chamfer) of the edges with map indices `edges`.
std::unique_ptr<TopoDS_Shape> qoob3d_fillet(const TopoDS_Shape &shape,
                                            rust::Slice<const uint32_t> edges, double size,
                                            bool chamfer);
// Hollow solid, wall inward, the faces with map indices `open_faces` removed.
std::unique_ptr<TopoDS_Shape> qoob3d_shell(const TopoDS_Shape &shape,
                                           rust::Slice<const uint32_t> open_faces,
                                           double thickness);
double qoob3d_area(const TopoDS_Shape &shape);
rust::Vec<double> qoob3d_center(const TopoDS_Shape &shape);
// Tight bounding box xmin ymin zmin xmax ymax zmax.
rust::Vec<double> qoob3d_bbox(const TopoDS_Shape &shape);
// Points (x y z) where the half-line from `origin` along `direction` crosses
// faces, sorted by distance.
rust::Vec<double> qoob3d_ray(const TopoDS_Shape &shape, rust::Slice<const double> origin,
                             rust::Slice<const double> direction);
// Circle of `radius` swept along the polyline `points` (x y z), corners
// rounded with `bend_radius`.
std::unique_ptr<TopoDS_Shape> qoob3d_pipe(rust::Slice<const double> points, double radius,
                                          double bend_radius);
void qoob3d_write_step(const TopoDS_Shape &shape, rust::Str path);
// Polyhedral solids from an indexed mesh (mesh import, ADR-0034): one vertex
// per point, one line edge per edge, so faces share their edges; the faces,
// their loops and the solids are computed and checked in Rust. No
// BRepCheck here: it costs seconds on big meshes, and the build reports
// validity anyway.
struct Qoob3dPolyhedron;
std::unique_ptr<TopoDS_Shape> qoob3d_polyhedron(const Qoob3dPolyhedron &p);
// OCCT's native BREP text format (cache entries, AG-PJ-04).
void qoob3d_write_brep(const TopoDS_Shape &shape, rust::Str path);
std::unique_ptr<TopoDS_Shape> qoob3d_read_brep(rust::Str path);

// ---- Script API additions: profiles, selections, sections, print analysis.

// The region within `distance` of the planar faces in z = 0 (positive), or
// the points of them deeper than −`distance` (negative): outlines move
// outward with round corners, holes shrink. An empty result is an error.
std::unique_ptr<TopoDS_Shape> qoob3d_profile_offset(const TopoDS_Shape &faces, double distance);
// Length (edges) or area (faces) of the elements with the map indices.
rust::Vec<double> qoob3d_element_sizes(const TopoDS_Shape &shape, bool faces,
                                       rust::Slice<const uint32_t> indices);
// Smallest distance of each of these elements to `point` (x y z).
rust::Vec<double> qoob3d_element_distances(const TopoDS_Shape &shape, bool faces,
                                           rust::Slice<const uint32_t> indices,
                                           rust::Slice<const double> point);
// The cut of the shape with the plane of the frame (origin u v n, 12
// values) as faces in the local plane z = 0. No cut is an error.
std::unique_ptr<TopoDS_Shape> qoob3d_section(const TopoDS_Shape &shape,
                                             rust::Slice<const double> frame);
// Area of the planar faces that lie in the lowest z of the shape, facing down.
double qoob3d_bed_area(const TopoDS_Shape &shape);
// Area whose outward normal is closer than `max_angle` (rad) to −Z, without
// the faces counted by `qoob3d_bed_area`. Planar faces exact, curved faces
// from a fine mesh with the true normals, triangles split at the limit.
double qoob3d_overhang_area(const TopoDS_Shape &shape, double max_angle);

// ---- Robustness and repair (ADR-0053).

// The elements BRepCheck_Analyzer finds defective, at most `limit`: kind
// (0 vertex, 1 edge, 2 wire, 3 face, 4 shell, 5 solid), index in
// TopExp::MapShapes of that kind, the statuses as text, the bounding box
// (6 values each). Empty for a valid shape.
struct Qoob3dDefects;
Qoob3dDefects qoob3d_defects(const TopoDS_Shape &shape, uint32_t limit);
// ShapeFix with the precision `tolerance` (gaps, small edges, wires), then
// same-domain faces merged. The result must contain a solid.
std::unique_ptr<TopoDS_Shape> qoob3d_heal(const TopoDS_Shape &shape, double tolerance);
// All solids of a STEP file as a compound; `names` gets the STEP name of
// each solid in TopExp order (empty where the file has none).
std::unique_ptr<TopoDS_Shape> qoob3d_read_step_named(rust::Str path,
                                                     rust::Vec<rust::String> &names);
// The solids with these 0-based TopExp indices as a compound.
std::unique_ptr<TopoDS_Shape> qoob3d_pick_solids(const TopoDS_Shape &shape,
                                                 rust::Slice<const uint32_t> indices);
// The planar faces without their holes.
std::unique_ptr<TopoDS_Shape> qoob3d_profile_outline(const TopoDS_Shape &faces);
// Every solid reduced to its outer shell: inner voids filled.
std::unique_ptr<TopoDS_Shape> qoob3d_fill_voids(const TopoDS_Shape &shape);
// The solid grown (distance > 0) or shrunk by `distance`, arcs at convex edges.
std::unique_ptr<TopoDS_Shape> qoob3d_offset_shape(const TopoDS_Shape &shape, double distance);
// Highest z on vertical lines through a grid (NaN where nothing is hit).
rust::Vec<double> qoob3d_heights(const TopoDS_Shape &shape, double x0, double y0, double dx,
                                 double dy, uint32_t nx, uint32_t ny);
