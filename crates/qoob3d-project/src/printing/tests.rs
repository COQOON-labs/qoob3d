//! AG-PR-02: the report of a part in the pose it declares. Areas are
//! derived by hand next to the assertions.

use std::collections::HashMap;

use qoob3d_core::ShapeMesh;
use qoob3d_core::mesh::TriMesh;
use qoob3d_core::mesh::printing::Printing;
use serde_json::{Value, json};

use super::{Asked, Declared, flag, from_flag, measure, warnings};
use crate::scene::Shown;

type P = [f32; 3];

/// A body from flat, convex faces, counter-clockwise from outside.
fn solid(name: &str, faces: &[[P; 4]]) -> Shown {
    let mut mesh = TriMesh::default();
    for face in faces {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(face);
        mesh.normals.extend([[0.0, 0.0, 1.0]; 4]);
        mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Shown { name: name.to_owned(), mesh: ShapeMesh { faces: mesh, ..ShapeMesh::default() } }
}

/// 10 x 20 x 30 mm with a corner in the origin.
fn block(name: &str) -> Shown {
    let p = |x: usize, y: usize, z: usize| [[0.0, 10.0][x], [0.0, 20.0][y], [0.0, 30.0][z]];
    solid(
        name,
        &[
            [p(0, 0, 1), p(1, 0, 1), p(1, 1, 1), p(0, 1, 1)],
            [p(0, 0, 0), p(0, 1, 0), p(1, 1, 0), p(1, 0, 0)],
            [p(1, 0, 0), p(1, 1, 0), p(1, 1, 1), p(1, 0, 1)],
            [p(0, 0, 0), p(0, 0, 1), p(0, 1, 1), p(0, 1, 0)],
            [p(0, 1, 0), p(0, 1, 1), p(1, 1, 1), p(1, 1, 0)],
            [p(0, 0, 0), p(1, 0, 0), p(1, 0, 1), p(0, 0, 1)],
        ],
    )
}

/// A ramp 100 mm long in x and 20 mm wide that rises to 10 mm: its slope
/// is atan(0.1) = 5.71°, the layers of 0.2 mm stand back by 2 mm. The two
/// triangular sides are written as quads with a doubled corner.
fn ramp(name: &str) -> Shown {
    let (a, b, c) = ([0.0, 0.0, 0.0], [100.0, 0.0, 0.0], [100.0, 0.0, 10.0]);
    let back = |p: P| [p[0], 20.0, p[2]];
    solid(
        name,
        &[
            [a, c, back(c), back(a)],
            [a, back(a), back(b), b],
            [b, back(b), back(c), c],
            [a, b, c, c],
            [back(a), back(c), back(b), back(b)],
        ],
    )
}

/// The declarations as `/status` lists them.
fn declared(parts: Value) -> HashMap<String, Declared> {
    let parts: HashMap<String, Declared> = serde_json::from_value(parts).unwrap();
    parts
}

fn close(value: &Value, expected: f64) -> bool {
    value.as_f64().is_some_and(|found| (found - expected).abs() < 1e-3)
}

#[test]
fn ag_pr_02_a_part_is_measured_in_the_pose_it_declares() {
    let shown = [block("Free"), block("Lying")];
    // Lying is turned about x by 90°: its 10 x 30 face lies on the bed.
    let declared = declared(json!({
        "Free": {"state": "built"},
        "Lying": {"pose": {"rotate": [[[1.0, 0.0, 0.0], 90.0]], "count": 2}},
    }));
    let printed = measure(&shown, &declared, &Asked::default());
    let [free, lying] = &printed[..] else { panic!("two parts, got {}", printed.len()) };
    assert_eq!(free.report["part"], "Free");
    assert_eq!(free.report["posed"], "as_modelled");
    assert!(close(&free.report["height_mm"], 30.0), "{}", free.report);
    assert!(close(&free.report["surface"]["bed_mm2"], 200.0), "{}", free.report);
    assert_eq!(lying.report["posed"], "declared");
    assert_eq!(lying.report["rotate"], json!([[[1.0, 0.0, 0.0], 90.0]]));
    assert!(close(&lying.report["height_mm"], 20.0), "{}", lying.report);
    assert!(close(&lying.report["surface"]["bed_mm2"], 300.0), "{}", lying.report);
    assert!(close(&lying.report["surface"]["top_mm2"], 300.0), "{}", lying.report);
    // Nothing is declared as seen.
    assert!(lying.report["visible"].is_null(), "{}", lying.report);
    assert!(lying.seen.is_none());
    assert_eq!(warnings(&printed), Vec::<String>::new());
}

#[test]
fn ag_pr_02_asked_turns_replace_the_declared_pose() {
    let shown = [block("Lying")];
    let declared = declared(json!({
        "Lying": {"pose": {"rotate": [[[1.0, 0.0, 0.0], 90.0]], "count": 1}},
    }));
    // About y by 90°: the 20 x 30 face lies on the bed, the body is 10 high.
    let asked = Asked { rotate: Some(vec![([0.0, 1.0, 0.0], 90.0)]), ..Asked::default() };
    let printed = measure(&shown, &declared, &asked);
    let report = &printed[0].report;
    assert_eq!(report["posed"], "asked");
    assert!(close(&report["height_mm"], 10.0), "{report}");
    assert!(close(&report["surface"]["bed_mm2"], 600.0), "{report}");
    // 10 mm in layers of 0.25 mm.
    let asked = Asked {
        printing: Printing { layer_mm: 0.25, ..Printing::default() },
        rotate: asked.rotate,
    };
    assert_eq!(measure(&shown, &declared, &asked)[0].report["layers"], 40);
}

#[test]
fn ag_pr_02_a_part_that_prints_with_another_lies_as_its_host_does() {
    let shown = [block("Inlay")];
    let declared = declared(json!({
        "Host": {"pose": {"rotate": [[[1.0, 0.0, 0.0], 90.0]], "count": 1}},
        "Inlay": {"print_with": "Host"},
    }));
    let printed = measure(&shown, &declared, &Asked::default());
    let report = &printed[0].report;
    assert_eq!(report["posed"], "declared");
    assert_eq!(report["print_with"], "Host");
    assert!(close(&report["height_mm"], 20.0), "{report}");
    let warned = warnings(&printed);
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(warned[0].starts_with("Inlay prints inside another part"), "{warned:?}");
}

#[test]
fn ag_pr_02_warnings_name_visible_faces_that_print_badly() {
    // The slope is the face that is seen: 20 mm x sqrt(100² + 10²) mm.
    let slope = 20.0 * 10_100.0_f64.sqrt();
    let shown = [ramp("Deck")];
    let seen = json!({"Deck": {"visible": [{"facing": [0.0, 0.0, 1.0]}]}});
    let printed = measure(&shown, &declared(seen.clone()), &Asked::default());
    let report = &printed[0].report;
    assert!(close(&report["visible"]["total_mm2"], slope), "{report}");
    assert!(close(&report["visible"]["stepped_mm2"], slope), "{report}");
    assert!(close(&report["visible"]["widest_step"]["width_mm"], 2.0), "{report}");
    assert_eq!(printed[0].seen.as_ref().map(|seen| seen.iter().filter(|s| **s).count()), Some(2));
    let warned = warnings(&printed);
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(
        warned[0].starts_with(
            "Deck: 2010.0 mm² of its visible faces are stepped (terraces up to 2.00 mm"
        ),
        "{warned:?}"
    );

    // On its back the slope looks down at 5.71°: it needs support, and the
    // body stands on the one edge that was its top.
    let asked = Asked { rotate: Some(vec![([1.0, 0.0, 0.0], 180.0)]), ..Asked::default() };
    let printed = measure(&shown, &declared(seen), &asked);
    let report = &printed[0].report;
    assert!(close(&report["visible"]["overhang_mm2"], slope), "{report}");
    assert!(close(&report["visible"]["stepped_mm2"], 0.0), "{report}");
    let warned = warnings(&printed);
    assert!(
        warned.iter().any(|w| w.starts_with("Deck: 2010.0 mm² of its visible faces need support")),
        "{warned:?}"
    );

    // Without a declaration nothing is said about the same slope.
    let printed = measure(&shown, &HashMap::new(), &Asked::default());
    assert!(close(&printed[0].report["surface"]["stepped_mm2"], slope));
    assert_eq!(warnings(&printed), Vec::<String>::new());
}

#[test]
fn ag_pr_02_a_part_on_an_edge_has_no_flat_face_on_the_bed() {
    let asked = Asked { rotate: Some(vec![([1.0, 0.0, 0.0], 45.0)]), ..Asked::default() };
    let printed = measure(&[block("Tilted")], &HashMap::new(), &asked);
    assert!(close(&printed[0].report["surface"]["bed_mm2"], 0.0));
    assert_eq!(warnings(&printed), ["Tilted: no flat face lies on the bed in this pose"]);
}

#[test]
fn ag_pr_02_the_settings_survive_the_flag_of_render_project() {
    let printing = Printing { layer_mm: 0.12, overhang_deg: 50.0, step_mm: 0.6 };
    assert_eq!(flag(printing), "0.12,50,0.6");
    assert_eq!(from_flag(&flag(printing)), Ok(printing));
    assert_eq!(from_flag("0.2, 45, 0.4"), Ok(Printing::default()));
    for bad in
        ["", "0.2", "0.2,45", "0.2,45,0.4,1", "a,45,0.4", "0,45,0.4", "0.2,91,0.4", "0.2,45,0"]
    {
        assert!(from_flag(bad).is_err(), "{bad:?}");
    }
}
