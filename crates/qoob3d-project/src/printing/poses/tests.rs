//! AG-PR-03, AG-MC-31: the candidate poses of the parts of a project, as
//! the tool `pose_candidates` answers them and `render-project --poses`
//! reads them.

use std::collections::HashMap;

use qoob3d_core::ShapeMesh;
use qoob3d_core::mesh::TriMesh;
use qoob3d_core::mesh::printing::Printing;
use qoob3d_core::project::poses::Bed;
use serde_json::{Value, json};

use super::{Asked, Poses, flag, from_flag, option, printer, rank, warnings};
use crate::printing::Declared;
use crate::scene::Shown;

const X: [f64; 3] = [1.0, 0.0, 0.0];
const Y: [f64; 3] = [0.0, 1.0, 0.0];

/// A box with a corner in the origin, its faces counter-clockwise from
/// outside.
fn block(name: &str, [a, b, c]: [f32; 3]) -> Shown {
    let p = |x: usize, y: usize, z: usize| [[0.0, a][x], [0.0, b][y], [0.0, c][z]];
    let faces = [
        [p(0, 0, 1), p(1, 0, 1), p(1, 1, 1), p(0, 1, 1)],
        [p(0, 0, 0), p(0, 1, 0), p(1, 1, 0), p(1, 0, 0)],
        [p(1, 0, 0), p(1, 1, 0), p(1, 1, 1), p(1, 0, 1)],
        [p(0, 0, 0), p(0, 0, 1), p(0, 1, 1), p(0, 1, 0)],
        [p(0, 1, 0), p(0, 1, 1), p(1, 1, 1), p(1, 1, 0)],
        [p(0, 0, 0), p(1, 0, 0), p(1, 0, 1), p(0, 0, 1)],
    ];
    let mut mesh = TriMesh::default();
    for face in faces {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(face);
        mesh.normals.extend([[0.0, 0.0, 1.0]; 4]);
        mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Shown { name: name.to_owned(), mesh: ShapeMesh { faces: mesh, ..ShapeMesh::default() } }
}

/// The declarations as `/status` lists them.
fn declared(parts: Value) -> HashMap<String, Declared> {
    serde_json::from_value(parts).unwrap()
}

/// A bed of 200 x 200 mm, 100 mm high, without a corner zone.
fn asked(listed: usize) -> Asked {
    let bed = Bed { size: [200.0, 200.0], corner: [0.0, 0.0], height: 100.0 };
    Asked { printing: Printing::default(), printer: "test", bed, listed }
}

#[test]
fn ag_pr_03_the_turns_read_as_the_part_option_pose() {
    assert_eq!(option(&[]), None);
    assert_eq!(option(&[(X, 180.0)]).as_deref(), Some("#{ rotate: [\"x\", 180] }"));
    // A turn about a negative axis is the turn the other way.
    assert_eq!(option(&[([0.0, -1.0, 0.0], 90.0)]).as_deref(), Some("#{ rotate: [\"y\", -90] }"));
    assert_eq!(
        option(&[(X, 90.0), ([0.0, 0.0, 1.0], 22.5)]).as_deref(),
        Some("#{ rotate: [[\"x\", 90], [\"z\", 22.5]] }")
    );
    assert_eq!(
        option(&[([0.6, -0.8, 0.0], 35.264_389_682_754_654)]).as_deref(),
        Some("#{ rotate: [[0.6, -0.8, 0], 35.26439] }")
    );
}

#[test]
fn ag_mc_31_the_poses_survive_the_flag_of_render_project() {
    let poses = vec![Vec::new(), vec![(X, 180.0)], vec![(X, 90.0), (Y, -45.5)]];
    let text = flag(&poses);
    assert_eq!(text, "-;1,0,0,180;1,0,0,90+0,1,0,-45.5");
    assert_eq!(from_flag(&text), Ok(Poses(poses)));
    // An axis is made a unit vector.
    assert_eq!(from_flag("0,0,2,90"), Ok(Poses(vec![vec![([0.0, 0.0, 1.0], 90.0)]])));
    let thirteen = vec!["-"; 13].join(";");
    for bad in ["", "1,0,0", "1,0,0,90,1", "0,0,0,90", "1,0,0,x", "1,0,0,inf", &thirteen] {
        assert!(from_flag(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn ag_pr_03_the_bed_is_the_printers() {
    let (id, bed) = printer(None).unwrap();
    assert_eq!(id, "bambu-lab-p1s");
    assert_eq!(bed.size, [256.0, 256.0]);
    assert!(bed.height > 200.0, "{bed:?}");
    assert!(printer(Some("no-such-printer")).unwrap_err().contains("bambu-lab-p1s"));
}

#[test]
fn ag_pr_03_parts_are_ranked_with_their_declarations() {
    let shown = [block("Tall", [10.0, 20.0, 30.0]), block("Pin", [2.0, 2.0, 5.0])];
    let declared = declared(json!({
        "Tall": {"state": "built"},
        "Pin": {"print_with": "Tall"},
    }));
    let ranked = rank(&shown, &declared, &asked(2));
    let tall = &ranked[0].report;
    // A box needs no support in any pose: it lies on its largest face,
    // 20 x 30, turned about y so that its 10 mm side is the height.
    assert_eq!(tall["part"], "Tall");
    assert_eq!(tall["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(tall["more"], 4, "six sides of a box, two listed");
    let best = &tall["candidates"][0];
    assert_eq!((best["rank"].clone(), best["ok"].clone()), (json!(1), json!(true)));
    assert_eq!(best["cost_mm2"], 0.0);
    assert_eq!(best["contact"]["area_mm2"], 600.0);
    assert_eq!(best["height_mm"], 10.0);
    assert!(best["pose"].as_str().unwrap().contains("\"y\""), "{best}");
    // As modelled it stands on its smallest face: the last of the six.
    assert_eq!(tall["current"]["rank"], 5, "{tall}");
    assert_eq!(tall["current"]["pose"], Value::Null);
    // A part that prints inside another has no pose of its own.
    assert_eq!(ranked[1].report["print_with"], "Tall");
    assert!(ranked[1].candidates.is_empty());
    // Equal costs in another order are no finding.
    assert_eq!(warnings(&ranked), ["Pin prints inside Tall: it lies as that part does"]);
}

#[test]
fn ag_pr_03_warnings_name_a_pose_that_breaks_a_rule() {
    let shown = [block("Mast", [10.0, 10.0, 150.0]), block("Deck", [300.0, 300.0, 300.0])];
    // The mast as modelled is higher than the bed; its pose turns the deck.
    let declared =
        declared(json!({"Mast": {}, "Deck": {"pose": {"rotate": [[X, 90.0]], "count": 1}}}));
    let ranked = rank(&shown, &declared, &asked(6));
    let all = warnings(&ranked);
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[0].starts_with("Mast: the pose it has now ranks"), "{all:?}");
    assert!(all[0].contains("breaks too_high"), "{all:?}");
    assert!(all[1].starts_with("Deck: no pose keeps every rule"), "{all:?}");
    let current = &ranked[0].report["current"];
    assert_eq!(
        (current["ok"].clone(), current["rejected"].clone()),
        (json!(false), json!(["too_high"]))
    );
    let deck = &ranked[1].report["candidates"][0];
    assert_eq!(deck["ok"], false);
    assert!(deck["rejected"].as_array().unwrap().contains(&json!("does_not_fit_the_bed")));
}
