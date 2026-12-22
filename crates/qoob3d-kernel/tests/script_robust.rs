//! The script kernel after the Damen 5009 project (docs/requirements/agent.md
//! §6.6, AG-SC-25…34): robust booleans on freeform bodies, repair, and the
//! operations a printed kit from an imported model needed. Every expected
//! value is derived by hand next to the assertion.
//!
//! The freeform body of these tests is a smooth loft (B-spline faces), the
//! closest synthetic relative of an imported hull. The real hull is checked
//! by the opt-in acceptance test of the app (`tests/acceptance.rs`).
//!
//! Tolerances: `VOL` = 1e-6 relative (exact or adaptively integrated
//! B-reps), `POS` = 1e-6 mm for boxes and points, as in `tests/script.rs`.

use std::path::{Path, PathBuf};

use qoob3d_kernel::script::{RunOptions, RunOutput, ScriptError, Shape, export_step, run};

const VOL: f64 = 1e-6;
const POS: f64 = 1e-6;

fn run_in(dir: Option<&Path>, source: &str) -> Result<RunOutput, ScriptError> {
    let options = RunOptions { project_dir: dir.map(Path::to_path_buf), ..RunOptions::default() };
    run(source, &options)
}

fn run_ok(source: &str) -> RunOutput {
    run_in(None, source).unwrap_or_else(|e| panic!("script failed: {e}\n--- script ---\n{source}"))
}

fn run_err(source: &str) -> ScriptError {
    match run_in(None, source) {
        Ok(out) => panic!("script must fail, printed {:?}\n{source}", out.printed),
        Err(e) => e,
    }
}

fn shape<'a>(out: &'a RunOutput, name: &str) -> &'a Shape {
    &out.shapes.iter().find(|(n, _)| n == name).unwrap_or_else(|| panic!("no shape {name}")).1
}

fn printed(out: &RunOutput, line: usize) -> f64 {
    let text = out.printed.get(line).unwrap_or_else(|| panic!("no line {line}: {:?}", out.printed));
    text.trim().parse().unwrap_or_else(|e| panic!("line {line} {text:?}: {e}"))
}

fn assert_rel(actual: f64, expected: f64, tol: f64, what: &str) {
    let rel = (actual - expected).abs() / expected.abs();
    assert!(rel < tol, "{what}: got {actual}, expected {expected} (rel {rel:e} >= {tol:e})");
}

fn assert_bbox(s: &Shape, min: [f64; 3], max: [f64; 3], what: &str) {
    let (a, b) = s.bbox();
    let close = (0..3).all(|k| (a[k] - min[k]).abs() < POS && (b[k] - max[k]).abs() < POS);
    assert!(close, "bbox of {what}: got {a:?}..{b:?}, expected {min:?}..{max:?}");
}

/// Fresh project folder `<tmp>/script-robust/<test>`.
fn project(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("script-robust").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("lib")).expect("create project");
    dir
}

/// A smooth hull-like loft: rounded sections of changing size at
/// z = 0, 20, 40, 60 (B-spline faces).
const HULL: &str = "let hull = loft([rounded_rect(40, 20, 6).at_z(0), \
     rounded_rect(50, 26, 8).at_z(20), rounded_rect(46, 24, 7).at_z(40), \
     rounded_rect(36, 18, 5).at_z(60)], #{ smooth: true });";

// ===========================================================================
// AG-SC-03: a caught geometry error reads as its message
// ===========================================================================

#[test]
fn ag_sc_03_a_caught_geometry_error_reads_as_its_message() {
    // Finding 3.3: `catch (e)` printed "qoob3d_kernel::script::api::GeometryFault".
    let out = run_ok(
        "try { let x = box(1, 1, 1) - box(1, 1, 1).move(10, 0, 0); } \
         catch (e) { print(`${e}`); print(e); }",
    );
    for line in &out.printed {
        assert!(line.starts_with("cut failed: removed no material"), "{:?}", out.printed);
    }
    assert_eq!(out.printed.len(), 2);
}

#[test]
fn ag_sc_02_ordinary_nested_expressions_in_functions_run_in_every_build() {
    // Finding 3.4: "Expression exceeds maximum complexity" for this line
    // inside a function in a debug build (Rhai's default depth differs).
    let out = run_ok(
        "fn pin(p) { cylinder(1, 2).move(p[0], p[1], p[2]) }\n\
         fn tools(list, f, zw) {\n\
             let tools = [];\n\
             for p in list { tools.push(pin([p[0] * f, p[1] * f, zw])); }\n\
             tools\n\
         }\n\
         print(tools([[1, 2], [3, 4]], 0.5, 7).len());",
    );
    assert_eq!(out.printed, ["2"]);
}

#[test]
fn ag_sc_03_lines_printed_before_an_error_are_kept() {
    // Finding 3.3: a failing run returned none of its printed lines.
    let failure = qoob3d_kernel::script::run_keeping_prints(
        "print(\"before\");\nlet x = box(1, 1, 1) - box(1, 1, 1).move(10, 0, 0);",
        &RunOptions::default(),
    )
    .expect_err("the cut must fail");
    assert_eq!(failure.printed, ["before"]);
    assert!(matches!(failure.error, ScriptError::Geometry { line: 2, .. }), "{:?}", failure.error);
}

// ===========================================================================
// AG-SC-25: volumes and booleans on freeform bodies
// ===========================================================================

#[test]
fn ag_sc_25_the_volume_of_a_freeform_body_is_exact() {
    // A smooth loft through three equal circles is a cylinder with B-spline
    // faces: V = π · 10² · 40.
    let out = run_ok(
        "let c = loft([circle(20).at_z(0), circle(20).at_z(20), circle(20).at_z(40)], \
         #{ smooth: true });\nshow(c, \"c\");",
    );
    assert_rel(shape(&out, "c").volume(), std::f64::consts::PI * 100.0 * 40.0, VOL, "cylinder");
}

/// `/overlaps` (AG-SV-12) measures with [`qoob3d_kernel::script::common`]:
/// it must see what the scripts' `common` sees.
#[test]
fn ag_sc_25_the_common_volume_of_an_overlap_is_measured_like_common_in_scripts() {
    let common = |out: &RunOutput| {
        qoob3d_kernel::script::common(shape(out, "a"), shape(out, "b")).expect("common")
    };
    // A copy 0.00001 mm higher shares all but that with the hull; the exact
    // operation finds nothing.
    let out =
        run_ok(&format!("{HULL}\nshow(hull, \"a\"); show(hull.move(0.0, 0.0, 0.00001), \"b\");"));
    let (volume, bounds) = common(&out);
    assert_rel(volume, shape(&out, "a").volume(), 1e-5, "nearly the same place");
    let (min, max) = bounds.expect("a box around the common volume");
    assert!((max[2] - min[2] - 60.0).abs() < 0.01, "the whole height: {min:?}..{max:?}");

    // Here the tolerant operation finds nothing: a slab that begins
    // 0.00002 mm above the bottom of a loft. Its lower 10 mm lie between a
    // section of 40 x 20 mm and one of 60 mm diameter.
    let out = run_ok(
        "show(loft([rect(40, 20).at_z(0), circle(30).at_z(20), \
           rounded_rect(46, 24, 7).at_z(40)], #{ smooth: true }), \"a\");\n\
         show(box(200.0, 200.0, 10.0).move(0.0, 0.0, 0.00002), \"b\");",
    );
    let volume = common(&out).0;
    assert!((8000.0 * 0.9..28_274.0).contains(&volume), "the slab cuts the loft: {volume}");

    // One of them finds only a part, or too much: near coinciding faces
    // decide. What is right shows with the second body 0.004 mm away from
    // that place, where nothing coincides.
    let mixed = "loft([rect(40, 20).at_z(0), circle(30).at_z(20), \
         rounded_rect(46, 24, 7).at_z(40)], #{ smooth: true })";
    let round = "loft([circle(20).at_z(0), circle(30).at_z(20), circle(26).at_z(40), \
         circle(10).at_z(60)], #{ smooth: true })";
    let bar = "box(4, 60, 60).move(0, 45, 0)";
    for (what, a, b) in [
        // The tolerant operation finds the cube only, not the slab.
        (
            "two bodies",
            format!("union([{mixed}, box(5, 5, 5).move(60, 0, 0)])"),
            "box(200.0, 200.0, 10.0).move(0.0, 0.0, 0.00002)".to_owned(),
        ),
        // The exact one finds two and a half times what is there.
        (
            "too much",
            round.to_owned(),
            format!("(box(200.0, 200.0, 10.0).move(0.0, 0.0, 20.00002) + {bar})"),
        ),
        // Both miss nearly all of a mirrored copy.
        ("a mirrored copy", mixed.to_owned(), format!("{mixed}.mirror(\"yz\")")),
    ] {
        let out = run_ok(&format!(
            "let a = {a};\nlet b = {b};\nshow(a, \"a\"); show(b, \"b\");\n\
             show(common(a, b.move(0.002, 0.002, 0.004)), \"clear\");"
        ));
        let clear = shape(&out, "clear").volume();
        assert!(clear > 5000.0, "{what}: {clear}");
        assert_rel(common(&out).0, clear, 2e-3, what);
    }

    // Moving a body aside must part its faces at every slope, the one of a
    // 3-4-5 triangle too.
    for angle in [0.0, -53.130_102_354_155_98] {
        let out = run_ok(&format!(
            "let a = {mixed};\nlet b = box(30, 60, 30);\n\
             show(a.rotate(\"y\", {angle:?}), \"a\");\n\
             show(b.move(0.0, 0.0, 0.00002).rotate(\"y\", {angle:?}), \"b\");\n\
             show(common(a, b.move(0.0, 0.0, 0.004)), \"clear\");"
        ));
        let clear = shape(&out, "clear").volume();
        assert!(clear > 20_000.0, "{clear}");
        assert_rel(common(&out).0, clear, 2e-3, &format!("turned by {angle}"));
    }

    // Bodies that only touch, or are apart, share nothing.
    for z in [-3.0, -4.0] {
        let out = run_ok(&format!(
            "{HULL}\nshow(hull, \"a\"); show(box(9, 9, 3).move(0, 0, {z}), \"b\");"
        ));
        assert_eq!(common(&out), (0.0, None), "a box with its floor at {z}");
    }
}

#[test]
fn ag_sc_25_cuts_of_a_freeform_body_add_up_and_are_valid() {
    // Slabs between and exactly at the section planes of the loft (where
    // an exact cut of the real hull lost half of its result): common and
    // cut of each slab add up to the body, and both are valid.
    let out = run_ok(&format!(
        "{HULL}\nshow(hull, \"hull\");\n\
         for z in [[-1, 20], [20, 40], [10, 50], [40, 61]] {{\n\
             let slab = box(100, 100, z[1] - z[0]).move(0, 0, z[0]);\n\
             let inside = hull & slab;\n\
             let outside = hull - slab;\n\
             print(inside.volume() + outside.volume());\n\
             print(inside.is_valid() && outside.is_valid());\n\
         }}"
    ));
    let whole = shape(&out, "hull").volume();
    for k in 0..4 {
        assert_rel(printed(&out, 2 * k), whole, 1e-5, &format!("slab {k}: inside + outside"));
        assert_eq!(out.printed[2 * k + 1], "true", "slab {k} valid");
    }
}

#[test]
fn ag_sc_25_a_union_keeps_the_extent_of_every_input() {
    let out = run_ok(&format!(
        "{HULL}\nlet deck = box(30, 14, 3).move(0, 0, 59);\nshow(union([hull, deck]), \"u\");"
    ));
    let (_, max) = shape(&out, "u").bbox();
    assert!((max[2] - 62.0).abs() < POS, "the deck reaches z = 62: {max:?}");
}

#[test]
fn ag_sc_25_fuzzy_is_an_option_of_every_boolean() {
    // Boxes 1e-4 mm apart touch with fuzzy 1e-3: one solid of 2000 mm³.
    let out = run_ok(
        "let a = box(10, 10, 10);\nlet b = box(10, 10, 10).move(10.0001, 0, 0);\n\
         show(union([a, b], #{ fuzzy: 0.001 }), \"u\");\n\
         show(cut(a, box(4, 4, 20).move(5, 0, -5), #{ fuzzy: 0.001 }), \"c\");\n\
         show(common(a, box(4, 4, 20).move(5, 0, -5), #{ fuzzy: 0.001 }), \"m\");",
    );
    assert_eq!(shape(&out, "u").solid_count(), 1);
    assert_rel(shape(&out, "u").volume(), 2000.0, 1e-4, "fused boxes");
    // The tool covers x ∈ [3, 7] ∩ [−5, 5] = [3, 5], y ∈ [−2, 2]: 2 · 4 · 10 = 80.
    assert_rel(shape(&out, "c").volume(), 1000.0 - 80.0, VOL, "cut");
    assert_rel(shape(&out, "m").volume(), 80.0, VOL, "common");
    let e = run_err("let x = union([box(1, 1, 1)], #{ fuzz: 1 });");
    assert!(e.to_string().contains("unknown option \"fuzz\""), "{e}");
}

/// The BREP file of the shape `name` shown by `source`, as bytes.
fn brep_of(source: &str, name: &str, file: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("script-robust").join(file);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
    shape(&run_ok(source), name).write_brep(&path).expect("write brep");
    std::fs::read(&path).expect("read brep")
}

#[test]
fn ag_sc_25_a_boolean_leaves_its_operands_as_they_were() {
    // Damen 5009 (Quinam): in one run the first `common(prism, hull)` gave
    // the inlay, every later common with the same prism the whole prism.
    // OCCT's booleans add 2D curves to the edges of their arguments and
    // raise tolerances in place unless they run non-destructively, and
    // ShapeFix and SameParameter (repair after booleans, `heal`) change
    // edges in place; the prism shares its edges with the profile and every
    // copy. Oracle: the same script with and without these operations
    // writes the same operands, byte for byte (the BREP holds every curve
    // and tolerance).
    let operands = format!(
        "{HULL}\nlet prism = extrude(polygon([[-6.0, 10.0], [6.0, 10.0], [10.0, 50.0], \
         [-2.0, 50.0]]), 30.0).rotate(\"x\", 90).mirror(\"xz\").move(0, 5, 0);"
    );
    let untouched = format!("{operands}\nshow(prism, \"prism\");\nshow(hull, \"hull\");");
    let used = format!(
        "{operands}\nlet a = common(prism, hull);\nlet b = hull - prism;\n\
         let c = union([hull, prism]);\nlet h = heal(hull, 0.01);\nlet k = heal(prism, 0.01);\n\
         show(prism, \"prism\");\nshow(hull, \"hull\");"
    );
    for name in ["prism", "hull"] {
        let before = brep_of(&untouched, name, &format!("operands-{name}-before.brep"));
        let after = brep_of(&used, name, &format!("operands-{name}-after.brep"));
        assert!(before == after, "{name} changed by common, cut, union or heal");
    }
}

// ===========================================================================
// AG-SC-26: defects and heal
// ===========================================================================

#[test]
fn ag_sc_26_a_valid_shape_has_no_defects_and_heals_into_itself() {
    let out = run_ok(&format!(
        "{HULL}\nprint(defects(hull).len());\nlet h = heal(hull);\nshow(hull, \"hull\");\n\
         show(h, \"h\");\nprint(h.is_valid());"
    ));
    assert_eq!(out.printed, ["0", "true"]);
    assert_rel(shape(&out, "h").volume(), shape(&out, "hull").volume(), 1e-7, "healed volume");
}

#[test]
fn ag_sc_26_heal_needs_a_positive_tolerance() {
    let e = run_err("let h = heal(box(1, 1, 1), 0);");
    assert!(e.to_string().contains("heal: tolerance must be a positive number"), "{e}");
}

// ===========================================================================
// AG-SC-27: outline and fill_voids
// ===========================================================================

#[test]
fn ag_sc_27_outline_drops_the_holes_of_a_profile() {
    let out = run_ok("print(outline(rect(20, 20) - circle(10)).area());");
    assert_rel(printed(&out, 0), 400.0, VOL, "outline area");
}

#[test]
fn ag_sc_27_fill_voids_fills_a_closed_cavity() {
    // A 4 mm cube cut out of the middle of a 10 mm cube leaves a void.
    let out = run_ok(
        "let hollow = box(10, 10, 10) - box(4, 4, 4).move(0, 0, 3);\n\
         show(hollow, \"hollow\");\nshow(fill_voids(hollow), \"filled\");",
    );
    assert_rel(shape(&out, "hollow").volume(), 1000.0 - 64.0, VOL, "hollow");
    assert_rel(shape(&out, "filled").volume(), 1000.0, VOL, "filled");
}

// ===========================================================================
// AG-SC-28: on with an offset, split, on_bed
// ===========================================================================

#[test]
fn ag_sc_28_on_places_a_profile_on_a_parallel_plane() {
    // "yz" at x = 7: the normal is +X, the profile spans y, z ∈ [−1, 1].
    let out = run_ok(
        "show(extrude(on(\"yz\", rect(2, 2), 7), 1), \"a\");\n\
         show(extrude(on(\"xz\", rect(2, 2), -3), 1), \"b\");\n\
         show(extrude(on(\"xy\", rect(2, 2), 5), 1), \"c\");",
    );
    assert_bbox(shape(&out, "a"), [7.0, -1.0, -1.0], [8.0, 1.0, 1.0], "yz");
    // "xz": normal −Y, so the extrusion runs from y = −3 to −4.
    assert_bbox(shape(&out, "b"), [-1.0, -4.0, -1.0], [1.0, -3.0, 1.0], "xz");
    assert_bbox(shape(&out, "c"), [-1.0, -1.0, 5.0], [1.0, 1.0, 6.0], "xy");
}

#[test]
fn ag_sc_28_split_returns_both_sides_of_a_plane() {
    let out = run_ok(
        "let parts = split(box(10, 10, 10), \"xy\", 4);\nshow(parts[0], \"below\");\n\
         show(parts[1], \"above\");\nlet side = split(box(10, 10, 10), \"yz\", 1);\n\
         show(side[0], \"left\");",
    );
    assert_rel(shape(&out, "below").volume(), 400.0, VOL, "below");
    assert_rel(shape(&out, "above").volume(), 600.0, VOL, "above");
    assert_bbox(shape(&out, "left"), [-5.0, -5.0, 0.0], [1.0, 5.0, 10.0], "left of x = 1");
    let e = run_err("let p = split(box(10, 10, 10), \"xy\", 12);");
    assert!(e.to_string().contains("split failed: the plane at 12 does not cut the shape"), "{e}");
}

#[test]
fn ag_sc_28_on_bed_stands_a_shape_on_the_bed_centred() {
    let out = run_ok("show(on_bed(sphere(10).move(5, 6, 7)), \"s\");");
    assert_bbox(shape(&out, "s"), [-5.0, -5.0, 0.0], [5.0, 5.0, 10.0], "sphere on the bed");
}

// ===========================================================================
// AG-SC-29: named solids of a STEP file
// ===========================================================================

/// A STEP file with two solids named `A` (10 mm cube) and `B` (2 × 3 × 4).
fn named_step(dir: &Path) {
    let out = run_ok("show(box(10, 10, 10), \"a\");\nshow(box(2, 3, 4).move(20, 0, 0), \"b\");");
    let path = dir.join("lib/two.step");
    export_step(&out.shapes, &path).expect("write STEP");
    let text = std::fs::read_to_string(&path).expect("read STEP");
    let mut names = ["'A'", "'B'"].into_iter();
    let named: Vec<String> = text
        .split_inclusive('\n')
        .map(|line| match line.find("MANIFOLD_SOLID_BREP('") {
            Some(at) => {
                let name = names.next().expect("two solids");
                let rest = &line[at + "MANIFOLD_SOLID_BREP('".len()..];
                let close = rest.find('\'').expect("closing quote");
                format!("{}MANIFOLD_SOLID_BREP({name}{}", &line[..at], &rest[close + 1..])
            }
            None => line.to_owned(),
        })
        .collect();
    assert!(names.next().is_none(), "the writer wrote both solids");
    std::fs::write(&path, named.concat()).expect("write named STEP");
}

#[test]
fn ag_sc_29_import_step_picks_solids_by_name() {
    let dir = project("named");
    named_step(&dir);
    let out = run_in(
        Some(&dir),
        "print(step_names(\"lib/two.step\"));\nshow(import_step(\"lib/two.step\", \"B\"), \"b\");\n\
         show(import_step(\"lib/two.step\", [\"A\", \"B\"]), \"ab\");\n\
         show(import_step(\"lib/two.step\"), \"all\");",
    )
    .expect("named import");
    assert_eq!(out.printed, ["[\"A\", \"B\"]"]);
    assert_rel(shape(&out, "b").volume(), 24.0, VOL, "B");
    assert_eq!(shape(&out, "ab").solid_count(), 2);
    assert_rel(shape(&out, "all").volume(), 1024.0, VOL, "both");
    assert_eq!(out.files_read, [PathBuf::from("lib/two.step")], "read once, recorded once");
    let e = run_in(Some(&dir), "let x = import_step(\"lib/two.step\", \"C\");").expect_err("no C");
    assert!(e.to_string().contains("has no solid named \"C\"; it has A, B"), "{e}");
}

// ===========================================================================
// AG-SC-30: group, AG-SC-31: offset, AG-SC-32: heights, AG-SC-33: smooth loft
// ===========================================================================

#[test]
fn ag_sc_30_group_keeps_the_shapes_without_a_boolean() {
    // Two cubes overlapping by half: grouped 2 · 1000, fused 1500.
    let out = run_ok(
        "let a = box(10, 10, 10);\nlet b = a.move(5, 0, 0);\n\
         show(group([a, b]), \"g\");\nshow(union([a, b]), \"u\");",
    );
    assert_eq!(shape(&out, "g").solid_count(), 2);
    assert_rel(shape(&out, "g").volume(), 2000.0, VOL, "group");
    assert_rel(shape(&out, "u").volume(), 1500.0, VOL, "union");
}

#[test]
fn ag_sc_31_offset_grows_a_solid_with_round_edges() {
    // A cube a = 10 grown by d = 1: a³ + 6 a² d (faces) + 3 π a d² (12 quarter
    // cylinders) + 4/3 π d³ (8 eighth spheres).
    let out = run_ok(
        "show(offset(box(10, 10, 10), 1), \"o\");\nshow(offset(box(10, 10, 10), -1), \"i\");",
    );
    let pi = std::f64::consts::PI;
    assert_rel(
        shape(&out, "o").volume(),
        1000.0 + 600.0 + 30.0 * pi + 4.0 / 3.0 * pi,
        VOL,
        "grown",
    );
    assert_rel(shape(&out, "i").volume(), 512.0, VOL, "shrunk: 8³");
}

#[test]
fn ag_sc_32_heights_maps_the_top_of_a_shape() {
    // A step: z = 5 for x < 0, z = 8 for x > 0 (x ∈ [−5, 5], y ∈ [−5, 5]).
    let out = run_ok(
        "let s = box(10, 10, 5) + box(5, 10, 3).move(2.5, 0, 5);\n\
         let h = heights(s, [-4, -4], [4, 6], 2);\nprint(h.len());\nprint(h[0].len());\n\
         print(h[0][0]);\nprint(h[0][4]);\nprint(h[4][0]);",
    );
    // y = −4, −2, 0, 2, 4, 6: six rows; x = −4 … 4: five points.
    assert_eq!(out.printed[..2], ["6", "5"]);
    assert_rel(printed(&out, 2), 5.0, VOL, "left");
    assert_rel(printed(&out, 3), 8.0, VOL, "right");
    // The last row lies at y = 6: past the shape, nothing is hit.
    let out = run_ok("print(heights(box(10, 10, 5), [0, 6], [0, 6], 1)[0][0] == ());");
    assert_eq!(out.printed, ["true"]);
}

#[test]
fn ag_sc_33_a_smooth_loft_bulges_where_a_ruled_one_is_straight() {
    // Ruled through circles d 10, 20, 10 (h 20 each): two frustums,
    // V = 2 · π h / 3 (R² + R r + r²) = 2 · π · 20 / 3 · (100 + 50 + 25).
    let out = run_ok(
        "let p = [circle(10).at_z(0), circle(20).at_z(20), circle(10).at_z(40)];\n\
         show(loft(p), \"ruled\");\nshow(loft(p, #{ smooth: true }), \"smooth\");",
    );
    let ruled = 2.0 * std::f64::consts::PI * 20.0 / 3.0 * 175.0;
    assert_rel(shape(&out, "ruled").volume(), ruled, VOL, "ruled");
    let smooth = shape(&out, "smooth").volume();
    assert!(smooth > ruled * 1.01, "the smooth loft bulges: {smooth} vs {ruled}");
    assert!(shape(&out, "smooth").is_valid());
}

// ===========================================================================
// AG-SC-22: the bed face counts whatever its curved neighbours report
// ===========================================================================

#[test]
fn ag_sc_22_the_cut_face_of_a_freeform_body_on_the_bed_is_the_bed_face() {
    // Finding 1.9: a split freeform piece stood on z = 0 but bed_area was 0.
    let out = run_ok(&format!(
        "{HULL}\nlet top = on_bed(split(hull, \"xy\", 30)[1]);\nshow(top, \"top\");\n\
         print(bed_area(top));\nprint(faces(top).bottom().area());\n\
         print(section(hull, \"xy\", 30).area());"
    ));
    // Split and section compute their intersection curves on the B-spline
    // faces separately; the two faces differ by a few µm along the edge.
    let cut = printed(&out, 2);
    assert_rel(printed(&out, 0), cut, 1e-3, "bed area is the cut face");
    assert_rel(printed(&out, 1), cut, 1e-3, "bottom() selects the cut face");
}

// ===========================================================================
// AG-SC-34: mesh_report, AG-PJ-06: the pose option of a part
// ===========================================================================

#[test]
fn ag_sc_34_mesh_report_tells_what_a_slicer_finds() {
    let out = run_ok(
        "let r = mesh_report(box(10, 10, 10));\nprint(r.watertight);\nprint(r.triangles);\n\
         print(r.open_edges);\nprint(r.volume);",
    );
    assert_eq!(out.printed[..3], ["true", "12", "0"]);
    assert_rel(printed(&out, 3), 1000.0, 1e-5, "mesh volume");
}

// AG-SC-39: thin_walls. The wall behind a surface point is the way along
// the inward normal to the far side of the body.

#[test]
fn ag_sc_39_thin_walls_finds_the_fin_and_not_the_block() {
    // A block 20 x 20 x 10 with a fin 0.3 thick, 10 long and 5 high on top.
    let out = run_ok(
        "let s = union([box(20, 20, 10), box(0.3, 10, 5).move(0, 0, 10)]);\n\
         let t = thin_walls(s, 0.4);\nprint(t.area);\nprint(t.thinnest);\n\
         print(t.at[2] > 10.0);\nprint(t.bbox.min[2] > 10.0);\nprint(t.bbox.size[0]);\n\
         let wide = thin_walls(s, 0.2);\nprint(wide.area);\nprint(wide.thinnest);\n\
         print(wide.bbox == ());",
    );
    // Both big faces of the fin, 10 x 5 each; its narrow faces have 10 mm
    // or the whole block behind them.
    assert_rel(printed(&out, 0), 100.0, 1e-6, "thin area: both faces of the fin");
    assert_rel(printed(&out, 1), 0.3, 1e-6, "the thinnest wall");
    assert_eq!(out.printed[2..4], ["true", "true"], "the thin place is on the fin");
    assert_rel(printed(&out, 4), 0.3, 1e-6, "the box of the thin places spans the fin");
    // Nothing is thinner than 0.2: no area, no box, the same thinnest wall.
    assert!(printed(&out, 5).abs() < 1e-9, "no area below 0.2 mm: {:?}", out.printed);
    assert_rel(printed(&out, 6), 0.3, 1e-6, "the thinnest wall does not depend on the limit");
    assert_eq!(out.printed[7], "true");
}

#[test]
fn ag_sc_39_thin_walls_measures_a_shelled_box_and_rejects_a_bad_limit() {
    // Walls and floor 0.5 thick: nothing below 0.4, everything below 0.6
    // except the rim (its wall is the 19.5 mm below it).
    let shell = "let s = box(20, 20, 20) - box(19, 19, 20).move(0, 0, 0.5);";
    let out = run_ok(&format!(
        "{shell}\nprint(thin_walls(s, 0.4).area);\nprint(thin_walls(s, 0.4).thinnest);\n\
         print(thin_walls(s, 0.6).area);"
    ));
    assert!(printed(&out, 0).abs() < 1e-9, "0.5 mm walls pass 0.4: {:?}", out.printed);
    assert_rel(printed(&out, 1), 0.5, 1e-6, "the wall of the shell");
    // Outside: four walls 20 x 20 and the bottom; inside: four walls
    // 19 x 19.5 and the floor 19 x 19. Corner strips look into the
    // neighbouring wall, which is thicker than the limit along that ray.
    let all = 5.0 * 400.0 + 4.0 * 19.0 * 19.5 + 361.0;
    let thin = printed(&out, 2);
    assert!(thin > 0.9 * all && thin <= all + 1e-6, "thin area {thin} of {all}");
    for bad in ["0", "-1", "parse_float(\"NaN\")"] {
        match run_err(&format!("{shell}\nthin_walls(s, {bad});")) {
            ScriptError::Runtime { line, .. } => assert_eq!(line, 2, "limit {bad}"),
            other => panic!("limit {bad}: {other:?}"),
        }
    }
}

// AG-SC-40: the strip beside a sharp edge and the worst places.

#[test]
fn ag_sc_40_thin_walls_lists_the_worst_places_thinnest_first() {
    // Two fins on a block, 10 x 5 each: 0.3 mm thick at x = 10, 0.2 at x = -10.
    let out = run_ok(
        "let s = union([box(40, 10, 10), box(0.3, 10, 5).move(10, 0, 10),\n\
           box(0.2, 10, 5).move(-10, 0, 10)]);\n\
         let t = thin_walls(s, 0.4);\nprint(t.worst.len());\n\
         for w in t.worst { print(w.thickness); print(w.area); print(w.at[0]); \
           print(w.bbox.size[0]); print(w.bbox.min[2] > 10.0); }\n\
         print(t.area);\nprint(thin_walls(box(10, 10, 10), 0.4).worst.len());",
    );
    assert_eq!(out.printed[0], "2", "one place per fin: {:?}", out.printed);
    for (first, wall, x) in [(1, 0.2, -10.0), (6, 0.3, 10.0)] {
        assert_rel(printed(&out, first), wall, 1e-6, "the wall of the fin");
        assert_rel(printed(&out, first + 1), 100.0, 1e-6, "both faces of one fin");
        let at = printed(&out, first + 2);
        assert!((at - x).abs() <= wall / 2.0 + 1e-6, "measured on the fin at {x}: {at}");
        assert_rel(printed(&out, first + 3), wall, 1e-6, "the box spans the fin");
        assert_eq!(out.printed[first + 4], "true", "the place is on the fin");
    }
    assert_rel(printed(&out, 11), 200.0, 1e-6, "the places together are the thin area");
    assert_eq!(out.printed[12], "0", "nothing thin, no place");
}

#[test]
fn ag_sc_40_the_edge_option_leaves_out_the_strip_beside_a_sharp_edge() {
    // A lens: what two cylinders of radius 20, 38 apart, share. It is 2 mm
    // thick in the middle, 12.5 wide and ends in two sharp edges of 36°;
    // its wall is below 1 mm in the last 1.8 mm before each edge.
    let lens = "let s = common(cylinder(40, 10), cylinder(40, 10).move(38, 0, 0));";
    let out = run_ok(&format!(
        "{lens}\nlet all = thin_walls(s, 1.0);\nprint(all.area);\nprint(all.worst.len());\n\
         let none = thin_walls(s, 1.0, #{{ edge: 3.0 }});\nprint(none.area);\n\
         print(none.worst.len());\nprint(none.bbox == ());\nprint(none.thinnest);\n\
         print(thin_walls(s, 1.0, #{{ edge: 0 }}) == all);\n\
         print(thin_walls(s, 1.0, #{{}}) == all);\n\
         let fin = union([box(20, 20, 10), box(0.3, 10, 5).move(0, 0, 10)]);\n\
         print(thin_walls(fin, 0.4, #{{ edge: 5.0 }}).area);"
    ));
    // Both sides of both tips, 10 high: at most 4 strips 1.8 mm wide (a bit
    // more along the arc), at least half of that at the sampled points.
    let thin = printed(&out, 0);
    assert!((36.0..=80.0).contains(&thin), "the tips are thin: {:?}", out.printed);
    assert_eq!(out.printed[1], "2", "one place per tip");
    // 3 mm before the edge the lens is 1.47 mm thick: nothing left.
    assert!(printed(&out, 2).abs() < 1e-9, "nothing thin beyond 3 mm: {:?}", out.printed);
    assert_eq!(out.printed[3..5], ["0", "true"]);
    let least = printed(&out, 5);
    assert!((1.0..=2.0).contains(&least), "the thinnest wall measured: {least}");
    assert_eq!(out.printed[6..8], ["true", "true"], "no strip is the measure of AG-SC-39");
    // A wall with parallel faces has no sharp edge behind it: the fin stays.
    assert_rel(printed(&out, 8), 100.0, 1e-6, "the fin, whatever the strip");
    for (bad, message) in [
        ("#{ edge: -1 }", "edge"),
        ("#{ edge: \"a\" }", "edge"),
        ("#{ strip: 1 }", "unknown option \"strip\"; known: edge"),
    ] {
        match run_err(&format!("{lens}\nthin_walls(s, 1.0, {bad});")) {
            ScriptError::Runtime { line, message: text, .. } => {
                assert_eq!(line, 2, "{bad}");
                assert!(text.contains(message), "{bad}: {text}");
            }
            other => panic!("{bad}: {other:?}"),
        }
    }
}

#[test]
fn ag_pj_06_the_pose_option_declares_how_a_part_is_printed() {
    use qoob3d_core::project::PrintPose;
    use qoob3d_kernel::script::PartMode;
    let declare = |source: &str| {
        let options = RunOptions { parts: PartMode::Declare, ..RunOptions::default() };
        run(source, &options)
    };
    let out = declare(
        "part(\"A\", #{ pose: #{ rotate: [\"x\", 180], count: 2 } }, |deps| box(1, 1, 1));\n\
         part(\"B\", #{ pose: #{ rotate: [[\"z\", 90], [[0, 1, 0], 45]] } }, |deps| box(1, 1, 1));\n\
         part(\"C\", #{}, |deps| box(1, 1, 1));",
    )
    .expect("declarations");
    assert_eq!(
        out.parts[0].print,
        Some(PrintPose { rotate: vec![([1.0, 0.0, 0.0], 180.0)], count: 2 })
    );
    let b = out.parts[1].print.as_ref().expect("B has a pose");
    assert_eq!(b.rotate, [([0.0, 0.0, 1.0], 90.0), ([0.0, 1.0, 0.0], 45.0)]);
    assert_eq!(b.count, 1);
    assert_eq!(out.parts[2].print, None);
    let most = declare("part(\"A\", #{ pose: #{ count: 1000 } }, |deps| box(1, 1, 1));");
    assert_eq!(most.expect("1000 copies").parts[0].print.as_ref().map(|p| p.count), Some(1000));
    for (bad, message) in [
        ("#{ pose: 1 }", "pose must be a map"),
        ("#{ pose: #{ count: 0 } }", "count must be a whole number from 1 to 1000"),
        // The service copies the mesh once per piece when it exports.
        ("#{ pose: #{ count: 1001 } }", "count must be a whole number from 1 to 1000"),
        ("#{ pose: #{ count: 4000000000 } }", "count must be a whole number from 1 to 1000"),
        ("#{ pose: #{ rotate: [\"q\", 1] } }", "axis must be"),
        ("#{ pose: #{ spin: 1 } }", "unknown key \"spin\""),
    ] {
        let e = declare(&format!("part(\"A\", {bad}, |deps| box(1, 1, 1));")).expect_err(bad);
        assert!(e.to_string().contains(message), "{bad}: {e}");
    }
}

#[test]
fn ag_pj_07_color_and_print_with_declare_the_filament_and_the_object_of_a_part() {
    use qoob3d_kernel::script::PartMode;
    let declare = |source: &str| {
        let options = RunOptions { parts: PartMode::Declare, ..RunOptions::default() };
        run(source, &options)
    };
    let out = declare(
        "part(\"House\", #{ color: \"#f4f4f4\" }, |deps| box(1, 1, 1));\n\
         part(\"Windows\", #{ color: \"#202020\", print_with: \"House\" }, |deps| box(1, 1, 1));\n\
         part(\"Plain\", #{}, |deps| box(1, 1, 1));\n\
         part(\"Named\", #{ color: \"Orange\" }, |deps| box(1, 1, 1));",
    )
    .expect("declarations");
    assert_eq!(out.parts[0].color.as_deref(), Some("#F4F4F4"), "stored in upper case");
    assert_eq!(out.parts[0].print_with, None);
    assert_eq!(out.parts[1].color.as_deref(), Some("#202020"));
    assert_eq!(out.parts[1].print_with.as_deref(), Some("House"));
    assert_eq!((out.parts[2].color.clone(), out.parts[2].print_with.clone()), (None, None));
    assert_eq!(out.parts[3].color.as_deref(), Some("#FFA500"), "a basic colour name");
    for (bad, message) in [
        ("#{ color: \"RAL 9016\" }", "color must be \"#RRGGBB\""),
        ("#{ color: 255 }", "color must be \"#RRGGBB\""),
        ("#{ color: \"#12345\" }", "or one of black, silver"),
        ("#{ print_with: 1 }", "print_with must be the name of another part"),
        ("#{ print_with: \"A\" }", "print_with must be the name of another part"),
    ] {
        let e = declare(&format!("part(\"A\", {bad}, |deps| box(1, 1, 1));")).expect_err(bad);
        assert!(e.to_string().contains(message), "{bad}: {e}");
    }
}

/// AG-KT-01: the part option `kit` puts a part into one kit or several; a
/// mirror image is in the kits of its original.
#[test]
fn ag_kt_01_kit_puts_a_part_into_kits() {
    use qoob3d_kernel::script::PartMode;
    let declare = |source: &str| {
        let options = RunOptions { parts: PartMode::Declare, ..RunOptions::default() };
        run(source, &options)
    };
    let out = declare(
        "part(\"Hull\", #{ kit: \"MAI\" }, |deps| box(1, 1, 1));\n\
         part(\"Mast\", #{ kit: [\"MAI\", \"Quinam\"], mirror: \"xz\" }, |deps| box(1, 1, 1));\n\
         part(\"Loose\", #{}, |deps| box(1, 1, 1));",
    )
    .expect("declarations");
    let kits: Vec<(&str, Vec<String>)> =
        out.parts.iter().map(|p| (p.name.as_str(), p.kits.clone())).collect();
    let owned = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        kits,
        [
            ("Hull", owned(&["MAI"])),
            ("Mast", owned(&["MAI", "Quinam"])),
            ("Mast_mirror", owned(&["MAI", "Quinam"])),
            ("Loose", Vec::new()),
        ]
    );
    for bad in ["#{ kit: 1 }", "#{ kit: \"\" }", "#{ kit: [] }", "#{ kit: [\"A\", 2] }"] {
        let e = declare(&format!("part(\"A\", {bad}, |deps| box(1, 1, 1));")).expect_err(bad);
        assert!(e.to_string().contains("kit must be a kit name or an array of them"), "{bad}: {e}");
    }
}

/// AG-PJ-10: a colour with an opacity declares a translucent material.
#[test]
fn ag_pj_10_a_color_with_an_opacity_declares_a_translucent_part() {
    use qoob3d_kernel::script::PartMode;
    let declare = |source: &str| {
        let options = RunOptions { parts: PartMode::Declare, ..RunOptions::default() };
        run(source, &options)
    };
    let out = declare(
        "part(\"Glass\", #{ color: \"#303a4280\" }, |deps| box(1, 1, 1));\n\
         part(\"Solid\", #{ color: \"#303A42FF\" }, |deps| box(1, 1, 1));\n\
         part(\"Pane\", #{ color: \"clear\" }, |deps| box(1, 1, 1));",
    )
    .expect("declarations");
    assert_eq!(out.parts[0].color.as_deref(), Some("#303A4280"), "stored in upper case");
    assert_eq!(out.parts[1].color.as_deref(), Some("#303A42"), "opaque has six digits");
    assert_eq!(out.parts[2].color.as_deref(), Some("#FFFFFF40"), "glass without a colour");
    for (bad, message) in [
        ("#{ color: \"#303A4200\" }", "opacity 00"),
        ("#{ color: \"#303A428\" }", "\"#RRGGBBAA\""),
        ("#{ color: \"glass\" }", "teal, aqua, clear"),
    ] {
        let e = declare(&format!("part(\"A\", {bad}, |deps| box(1, 1, 1));")).expect_err(bad);
        assert!(e.to_string().contains(message), "{bad}: {e}");
    }
}

// AG-PJ-08: the part option `mirror` declares the counterpart of a part.

/// A davit on the port side: 10 x 20 x 30 at x 0..10, y 5..25.
const DAVIT: &str = "box(10, 20, 30).move(5, 15, 0)";

#[test]
fn ag_pj_08_mirror_declares_the_counterpart_as_a_part_of_its_own() {
    use qoob3d_core::project::PrintPose;
    use qoob3d_kernel::script::PartMode;
    let declare = |source: &str| {
        let options = RunOptions { parts: PartMode::Declare, ..RunOptions::default() };
        run(source, &options)
    };
    let out = declare(&format!(
        "part(\"Davit\", #{{ mirror: \"xz\", color: \"orange\", print_with: \"Deck\",\n\
           pose: #{{ rotate: [[\"x\", 90], [\"y\", 30], [[0, 0, 1], 10]], count: 2 }} }}, \
           |deps| {DAVIT});\n\
         part(\"Crane\", #{{ depends: [\"Davit\"], \
           mirror: #{{ plane: \"yz\", name: \"Crane SB\" }} }}, |deps| {DAVIT});\n\
         part(\"Plain\", #{{}}, |deps| {DAVIT});"
    ))
    .expect("declarations");
    let names: Vec<&str> = out.parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Davit", "Davit_mirror", "Crane", "Crane SB", "Plain"]);
    // The counterpart is made from its original and from nothing else.
    assert_eq!(out.parts[1].depends, ["Davit"]);
    assert_eq!(out.parts[3].depends, ["Crane"]);
    assert_eq!(out.parts[2].depends, ["Davit"], "the original keeps its own");
    // It has the colour and the host of its original, and lies on the bed
    // as its mirror image: a turn about an axis in the mirror plane (x, z)
    // runs the other way, about the axis across it (y) the same way.
    assert_eq!(out.parts[1].color.as_deref(), Some("#FFA500"));
    assert_eq!(out.parts[1].print_with.as_deref(), Some("Deck"));
    assert_eq!(
        out.parts[0].print,
        Some(PrintPose {
            rotate: vec![([1.0, 0.0, 0.0], 90.0), ([0.0, 1.0, 0.0], 30.0), ([0.0, 0.0, 1.0], 10.0)],
            count: 2
        })
    );
    let mirrored = out.parts[1].print.clone().expect("the pose of the counterpart");
    assert_eq!(mirrored.count, 2);
    // A turn by a about the axis n is the turn by -a about -n.
    let turn = |(axis, deg): &([f64; 3], f64)| axis.map(|c| c * deg);
    let turns: Vec<[f64; 3]> = mirrored.rotate.iter().map(turn).collect();
    assert_eq!(turns, [[-90.0, 0.0, 0.0], [0.0, 30.0, 0.0], [0.0, 0.0, -10.0]]);
    assert_eq!((out.parts[3].print.clone(), out.parts[3].color.clone()), (None, None));

    for (bad, message) in [
        ("#{ mirror: \"x\" }", "mirror must be \"xy\", \"xz\" or \"yz\""),
        ("#{ mirror: 1 }", "mirror must be \"xy\", \"xz\" or \"yz\""),
        ("#{ mirror: #{ name: \"B\" } }", "mirror must be \"xy\", \"xz\" or \"yz\""),
        ("#{ mirror: #{ plane: \"xz\", name: \"A\" } }", "name must be another name"),
        ("#{ mirror: #{ plane: \"xz\", name: \"\" } }", "name must be another name"),
        ("#{ mirror: #{ plane: \"xz\", side: 1 } }", "unknown key \"side\""),
    ] {
        let e = declare(&format!("part(\"A\", {bad}, |deps| box(1, 1, 1));")).expect_err(bad);
        assert!(e.to_string().contains(message), "{bad}: {e}");
    }
}

#[test]
fn ag_pj_08_the_counterpart_is_the_mirror_image_of_its_original() {
    use qoob3d_kernel::script::PartMode;
    // A davit with a foot towards +x, so the mirror image differs from it.
    let davit = format!("{DAVIT} + box(4, 4, 2).move(12, 23, 0)");
    let source = format!(
        "part(\"Davit\", #{{ mirror: \"xz\" }}, |deps| {davit});\n\
         part(\"Both\", #{{ depends: [\"Davit\", \"Davit_mirror\"] }}, \
           |deps| group([deps[\"Davit\"], deps[\"Davit_mirror\"]]));"
    );
    // A plain run builds both, and later parts can depend on the counterpart.
    let out = run_ok(&source);
    let volume = 10.0 * 20.0 * 30.0 + 4.0 * 4.0 * 2.0;
    assert_bbox(shape(&out, "Davit"), [0.0, 5.0, 0.0], [14.0, 25.0, 30.0], "the original");
    assert_bbox(shape(&out, "Davit_mirror"), [0.0, -25.0, 0.0], [14.0, -5.0, 30.0], "mirrored");
    assert_rel(shape(&out, "Davit_mirror").volume(), volume, VOL, "the same volume");
    assert!(
        shape(&out, "Davit_mirror").is_valid() && shape(&out, "Davit_mirror").solid_count() == 1
    );
    assert_bbox(shape(&out, "Both"), [0.0, -25.0, 0.0], [14.0, 25.0, 30.0], "both sides");
    // The foot is at y -25..-21 now, not at -9..-5: a mirror image, no move.
    let probe = run_ok("show(box(4, 4, 2).move(12, -23, 0), \"probe\");");
    let (shared, _) =
        qoob3d_kernel::script::common(shape(&out, "Davit_mirror"), shape(&probe, "probe"))
            .expect("common");
    assert_rel(shared, 32.0, VOL, "where the mirrored foot is");

    // A worker builds the counterpart alone, from the BREP of its original:
    // the closure does not run again (it would fail here).
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("script-robust");
    std::fs::create_dir_all(&folder).expect("folder");
    let brep = folder.join("davit.brep");
    shape(&out, "Davit").write_brep(&brep).expect("write brep");
    let alone = "part(\"Davit\", #{ mirror: \"xz\" }, |deps| throw \"not again\");";
    let one = |name: &str, deps: &[(&str, &Path)]| {
        let deps = deps.iter().map(|(n, p)| ((*n).to_owned(), p.to_path_buf())).collect();
        let parts = PartMode::One { name: name.to_owned(), deps };
        run(alone, &RunOptions { parts, ..RunOptions::default() })
    };
    let built = one("Davit_mirror", &[("Davit", &brep)]).expect("the counterpart alone");
    assert_eq!(built.shapes.len(), 1, "only the counterpart");
    assert_bbox(shape(&built, "Davit_mirror"), [0.0, -25.0, 0.0], [14.0, -5.0, 30.0], "alone");
    assert_rel(shape(&built, "Davit_mirror").volume(), volume, VOL, "the same volume");
    // Without the original's BREP it says what is missing.
    let missing = one("Davit_mirror", &[]).expect_err("no original");
    assert!(missing.to_string().contains("\"Davit\" was not built"), "{missing}");
    // The original alone is built by its closure, as ever.
    assert!(one("Davit", &[]).expect_err("the closure").to_string().contains("not again"));
}

#[test]
fn ag_sc_22_a_face_a_few_nanometres_above_the_lowest_point_still_lies_on_the_bed() {
    // Finding 1.9: the cut face of the bow pieces lay 20 nm above the lowest
    // point of their freeform faces, and bed_area was 0. Here a sphere dips
    // 20 nm below the bottom of a box: the bottom is the bed face, minus
    // the cap's footprint π (2 r h) ≈ 6e-4 mm².
    let out = run_ok(
        "let s = box(20, 20, 10) + sphere(10).move(0, 0, 4.99998);\nprint(bed_area(s));\n\
         print(faces(s).bottom().area());\nprint(edges(s).bottom().len());",
    );
    assert_rel(printed(&out, 0), 400.0, 1e-5, "bed area");
    assert_rel(printed(&out, 1), 400.0, 1e-5, "bottom() faces");
    assert!(printed(&out, 2) >= 4.0, "bottom() edges: {:?}", out.printed);
}

// AG-PJ-09 and AG-SC-41: the faces of a part that are seen, and how its
// surface prints.

/// A ramp on the bed: 100 long in x, 20 wide (y from -20 to 0), rising by
/// 10° to 17.633 mm at x = 100. Its slope has 20 · 100 / cos 10° mm².
const RAMP: &str = "extrude(polygon([[0, 0], [100, 0], [100, 17.632698]]), 20).rotate(\"x\", 90)";
const RAMP_SLOPE: f64 = 2030.853;

#[test]
fn ag_pj_09_visible_and_hidden_declare_the_faces_that_are_seen() {
    use qoob3d_core::project::{FaceRule, Faces};
    use qoob3d_kernel::script::PartMode;
    let declare = |source: &str| {
        let options = RunOptions { parts: PartMode::Declare, ..RunOptions::default() };
        run(source, &options)
    };
    let out = declare(
        "part(\"Hull\", #{ mirror: \"xz\",\n\
           visible: [#{ facing: \"-z\", within: 80 }, #{ box: [[10, 30, 5], [0, 2, 0]] },\n\
                     #{ facing: [0, 3, 4], box: [[0, 0, 0], [1, 1, 1]] }],\n\
           hidden: #{ facing: \"+y\" } }, |deps| box(1, 1, 1));\n\
         part(\"Deck\", #{ visible: \"all\" }, |deps| box(1, 1, 1));\n\
         part(\"Plain\", #{}, |deps| box(1, 1, 1));",
    )
    .expect("declarations");
    let rule = |facing, within_deg, bounds| FaceRule { facing, within_deg, bounds };
    assert_eq!(
        out.parts[0].faces,
        Faces {
            visible: vec![
                rule(Some([0.0, 0.0, -1.0]), 80.0, None),
                // The corners of a box in any order.
                rule(None, 45.0, Some([[0.0, 2.0, 0.0], [10.0, 30.0, 5.0]])),
                rule(Some([0.0, 0.6, 0.8]), 45.0, Some([[0.0; 3], [1.0; 3]])),
            ],
            hidden: vec![rule(Some([0.0, 1.0, 0.0]), 45.0, None)],
        }
    );
    // The counterpart across the xz plane shows the mirrored faces.
    assert_eq!(out.parts[1].name, "Hull_mirror");
    assert_eq!(out.parts[1].faces, out.parts[0].faces.mirrored([0.0, 1.0, 0.0]));
    assert_eq!(out.parts[1].faces.hidden[0].facing, Some([0.0, -1.0, 0.0]));
    assert_eq!(out.parts[2].faces, Faces { visible: vec![FaceRule::all()], hidden: Vec::new() });
    assert!(!out.parts[3].faces.is_declared());

    for (bad, message) in [
        ("#{ visible: 1 }", "visible must be \"all\" or rules like"),
        ("#{ visible: \"some\" }", "visible must be \"all\" or rules like"),
        ("#{ visible: #{} }", "a rule needs facing or box"),
        ("#{ hidden: [#{ facing: \"up\" }] }", "hidden: facing must be \"+x\""),
        ("#{ visible: #{ facing: \"+z\", angle: 3 } }", "unknown key \"angle\""),
        ("#{ visible: #{ facing: \"+z\", within: 0 } }", "within must be degrees from 0 to 180"),
        ("#{ visible: #{ box: [[0, 0, 0], [1, 1, 1]], within: 20 } }", "within needs facing"),
        ("#{ visible: #{ box: [[0, 0, 0]] } }", "box must be two corners"),
        ("#{ visible: #{ facing: [0, 0, 0] } }", "axis must not be [0, 0, 0]"),
    ] {
        let e = declare(&format!("part(\"A\", {bad}, |deps| box(1, 1, 1));")).expect_err(bad);
        assert!(e.to_string().contains(message), "{bad}: {e}");
        assert!(e.to_string().contains("part \"A\"") || message.starts_with("axis"), "{bad}: {e}");
    }
}

#[test]
fn ag_sc_41_print_report_tells_how_the_surface_of_a_shape_prints() {
    let out = run_ok(&format!(
        "let ramp = {RAMP};\n\
         let r = print_report(ramp);\n\
         print(r.surface.stepped_mm2); print(r.surface.widest_step.width_mm);\n\
         print(r.surface.widest_step.slope_deg); print(r.surface.bed_mm2); print(r.layers);\n\
         print(r.height_mm); print(r.contact.size_mm[1]); print(r.slender);\n\
         print(r.surface.overhang_mm2); print(r.starts.count);\n\
         print(r.visible == ()); print(r.surface.total_mm2);\n\
         // Upside down the slope looks down at 10°: all of it needs support.\n\
         let r = print_report(ramp, #{{ rotate: [\"x\", 180] }});\n\
         print(r.surface.overhang_mm2); print(r.surface.stepped_mm2); print(r.surface.top_mm2);\n\
         // Layers of 0.05 mm step back by 0.05 / tan 10° = 0.284 mm: no terraces.\n\
         print(print_report(ramp, #{{ layer: 0.05 }}).surface.stepped_mm2);\n\
         print(print_report(ramp, #{{ step: 1.2 }}).surface.stepped_mm2);\n\
         // The slope is what is seen; turned by 10° about y it is level.\n\
         let seen = #{{ facing: \"+z\", within: 30 }};\n\
         print(print_report(ramp, #{{ visible: seen }}).visible.stepped_mm2);\n\
         let r = print_report(ramp, #{{ visible: seen, rotate: [\"y\", 10] }});\n\
         print(r.visible.top_mm2); print(r.visible.stepped_mm2); print(r.visible.total_mm2);"
    ));
    assert_rel(printed(&out, 0), RAMP_SLOPE, 1e-5, "the slope is stepped");
    assert_rel(printed(&out, 1), 1.1343, 1e-4, "0.2 / tan 10°");
    assert_rel(printed(&out, 2), 10.0, 1e-5, "slope");
    assert_rel(printed(&out, 3), 2000.0, 1e-6, "bed");
    assert_eq!(out.printed[4], "89", "17.633 mm in layers of 0.2 mm");
    assert_rel(printed(&out, 5), 17.6327, 1e-5, "height");
    assert_rel(printed(&out, 6), 20.0, 1e-6, "contact in y");
    assert_rel(printed(&out, 7), 17.6327 / 20.0, 1e-4, "height by the shorter side");
    assert_eq!(&out.printed[8..11], ["0.0", "0", "true"], "no overhang, no start, nothing visible");
    // Bed, slope, back wall 20 · h and two sides of 100 · h / 2.
    assert_rel(printed(&out, 11), 2000.0 + RAMP_SLOPE + 120.0 * 17.632_698, 1e-5, "total");
    assert_rel(printed(&out, 12), RAMP_SLOPE, 1e-5, "upside down: overhang");
    assert_eq!(out.printed[13], "0.0", "upside down: no steps");
    assert_rel(printed(&out, 14), 2000.0, 1e-6, "upside down: the base is the top");
    assert_eq!(&out.printed[15..17], ["0.0", "0.0"], "fine layers, or a lax limit");
    assert_rel(printed(&out, 17), RAMP_SLOPE, 1e-5, "the visible slope is stepped");
    assert_rel(printed(&out, 18), RAMP_SLOPE, 1e-5, "turned it is a level top");
    assert_eq!(out.printed[19], "0.0");
    assert_rel(printed(&out, 20), RAMP_SLOPE, 1e-5, "what is seen stays the same");

    for (bad, message) in [
        ("#{ layers: 0.2 }", "unknown option \"layers\"; known: layer, overhang, step, rotate"),
        ("#{ layer: 0 }", "layer must be a positive number"),
        ("#{ step: -1 }", "step must be a positive number"),
        ("#{ overhang: 91 }", "overhang must be degrees from 0 to 90"),
        ("#{ rotate: \"x\" }", "rotate must be [axis, degrees] or a list of them"),
        ("#{ visible: #{} }", "print_report: visible"),
    ] {
        let e = run_err(&format!("print_report(box(1, 1, 1), {bad});"));
        assert!(e.to_string().contains(message), "{bad}: {e}");
    }
}

/// A part named as a string is measured as it is declared: in its print
/// pose, with its visible faces. So a check follows the part file.
#[test]
fn ag_sc_41_print_report_of_a_part_takes_its_pose_and_its_visible_faces() {
    use qoob3d_core::project::{FaceRule, Faces, PrintPose};
    use qoob3d_kernel::script::{CheckOptions, DeclaredPart};
    let part = format!(
        "part(\"Ramp\", #{{ pose: #{{ rotate: [\"y\", 10] }},\n\
           visible: #{{ facing: \"+z\", within: 30 }} }}, |deps| {RAMP});\n"
    );
    let asks = "let r = print_report(\"Ramp\");\n\
         print(r.visible.top_mm2); print(r.visible.stepped_mm2); print(r.surface.bed_mm2);\n\
         // What if it is printed as it is modelled?\n\
         let r = print_report(\"Ramp\", #{ rotate: [\"z\", 0] });\n\
         print(r.visible.stepped_mm2); print(r.surface.bed_mm2);\n\
         print(print_report(\"Ramp\", #{ hidden: \"all\" }).visible.total_mm2);";
    let expected = |out: &RunOutput| {
        assert_rel(printed(out, 0), RAMP_SLOPE, 1e-5, "in its pose the slope is a level top");
        assert_eq!(&out.printed[1..3], ["0.0", "0.0"], "no steps; it stands on an edge");
        assert_rel(printed(out, 3), RAMP_SLOPE, 1e-5, "as modelled the slope is stepped");
        assert_rel(printed(out, 4), 2000.0, 1e-6, "as modelled it lies on its base");
        assert_eq!(out.printed[5], "0.0", "the option replaces the declared faces");
    };
    // In one run with the part.
    let out = run_ok(&format!("{part}{asks}"));
    expected(&out);

    // In a check of a project: the part comes from its BREP file, its
    // declaration from the caller.
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("script-robust");
    std::fs::create_dir_all(&folder).expect("folder");
    let brep = folder.join("ramp.brep");
    shape(&out, "Ramp").write_brep(&brep).expect("write brep");
    let declared = DeclaredPart {
        name: "Ramp".to_owned(),
        depends: Vec::new(),
        print: Some(PrintPose { rotate: vec![([0.0, 1.0, 0.0], 10.0)], count: 1 }),
        color: None,
        print_with: None,
        kits: Vec::new(),
        faces: Faces {
            visible: vec![FaceRule {
                facing: Some([0.0, 0.0, 1.0]),
                within_deg: 30.0,
                bounds: None,
            }],
            hidden: Vec::new(),
        },
    };
    let check = CheckOptions {
        built: [("Ramp".to_owned(), brep.clone())].into(),
        declared: vec![declared],
        only: None,
    };
    let source = format!(
        "check(\"finish\", || {{\n{asks}\n\
           expect(print_report(\"Ramp\").visible.stepped_mm2 == 0.0, \"the slope has no steps\");\n\
         }});"
    );
    let out = run(&source, &RunOptions { check, ..RunOptions::default() }).expect("the check");
    expected(&out);
    assert!(out.checks[0].passed(), "{:?}", out.checks[0]);
    assert!(out.checks[0].parts_read.contains(&"Ramp".to_owned()), "the check read the part");

    // Without a declaration the part is measured as it stands.
    let check =
        CheckOptions { built: [("Ramp".to_owned(), brep)].into(), ..CheckOptions::default() };
    let bare =
        "let r = print_report(\"Ramp\"); print(r.surface.stepped_mm2); print(r.visible == ());";
    let out = run(bare, &RunOptions { check, ..RunOptions::default() }).expect("as it stands");
    assert_rel(printed(&out, 0), RAMP_SLOPE, 1e-5, "as it stands");
    assert_eq!(out.printed[1], "true");
    let e = run_err("print_report(\"Nothing\");");
    assert!(e.to_string().contains("part \"Nothing\" is not built and current"), "{e}");
}

/// A part that prints inside its host (`print_with`) lies as the host does,
/// as in the tool `print_report`; its seen faces stay its own.
#[test]
fn ag_sc_41_print_report_of_a_guest_takes_the_pose_of_its_host() {
    use qoob3d_kernel::script::CheckOptions;
    let guest = format!(
        "part(\"Guest\", #{{ print_with: \"Host\", visible: #{{ facing: \"+z\", within: 30 }} }}, \
         |deps| {RAMP});\n"
    );
    let host = |options: &str| format!("part(\"Host\", #{{ {options} }}, |deps| box(5, 5, 5));\n");
    let asks = "let r = print_report(\"Guest\");\n\
         print(r.visible.top_mm2); print(r.visible.stepped_mm2);\n\
         print(print_report(\"Guest\", #{ rotate: [\"z\", 0] }).visible.stepped_mm2);";
    let posed = host("pose: #{ rotate: [\"y\", 10] }");
    let level = |out: &RunOutput| {
        assert_rel(printed(out, 0), RAMP_SLOPE, 1e-5, "in the pose of the host the slope is level");
        assert_eq!(out.printed[1], "0.0", "and has no steps");
        assert_rel(printed(out, 2), RAMP_SLOPE, 1e-5, "the option replaces the pose");
    };
    let out = run_ok(&format!("{posed}{guest}{asks}"));
    level(&out);
    // A host without a pose prints as it is modelled, and so does its guest.
    let bare = run_ok(&format!("{}{guest}{asks}", host("")));
    assert_rel(printed(&bare, 1), RAMP_SLOPE, 1e-5, "as modelled the slope is stepped");

    // In a check of a project; the check depends on the pose of the host,
    // so it has read the host as well (it becomes stale with it).
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("script-robust");
    std::fs::create_dir_all(&folder).expect("folder");
    let brep = folder.join("guest.brep");
    shape(&out, "Guest").write_brep(&brep).expect("write brep");
    let check = CheckOptions {
        built: [("Guest".to_owned(), brep)].into(),
        declared: out.parts.clone(),
        only: None,
    };
    let source = format!("check(\"finish\", || {{\n{asks}\n}});");
    let out = run(&source, &RunOptions { check, ..RunOptions::default() }).expect("the check");
    level(&out);
    for part in ["Guest", "Host"] {
        assert!(out.checks[0].parts_read.contains(&part.to_owned()), "the check read {part}");
    }
}
