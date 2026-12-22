//! AG-PJ-09: which triangles the rules of `visible` and `hidden` pick.

use super::{FaceRule, Faces};
use crate::mesh::TriMesh;

/// The cube 0..10: per face two triangles, in the order +z, −z, +x, −x, +y, −y.
fn cube() -> TriMesh {
    let p = |x: usize, y: usize, z: usize| [[0.0, 10.0][x], [0.0, 10.0][y], [0.0, 10.0][z]];
    let faces = [
        [p(0, 0, 1), p(1, 0, 1), p(1, 1, 1), p(0, 1, 1)],
        [p(0, 0, 0), p(0, 1, 0), p(1, 1, 0), p(1, 0, 0)],
        [p(1, 0, 0), p(1, 1, 0), p(1, 1, 1), p(1, 0, 1)],
        [p(0, 0, 0), p(0, 0, 1), p(0, 1, 1), p(0, 1, 0)],
        [p(0, 1, 0), p(0, 1, 1), p(1, 1, 1), p(1, 1, 0)],
        [p(0, 0, 0), p(1, 0, 0), p(1, 0, 1), p(0, 0, 1)],
    ];
    let mut mesh = TriMesh::default();
    for quad in faces {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(quad);
        mesh.normals.extend([[0.0, 0.0, 1.0]; 4]);
        mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    mesh
}

fn facing(direction: [f64; 3]) -> FaceRule {
    FaceRule { facing: Some(direction), ..FaceRule::all() }
}

/// The faces of the cube that are seen, as letters in the order of `cube`.
fn seen(faces: &Faces) -> String {
    let mask = faces.mask(&cube()).expect("declared");
    assert_eq!(mask.len(), 12);
    ["+z", "-z", "+x", "-x", "+y", "-y"]
        .iter()
        .enumerate()
        .filter(|(face, _)| {
            assert_eq!(mask[face * 2], mask[face * 2 + 1], "both triangles of a face");
            mask[face * 2]
        })
        .map(|(_, name)| *name)
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn ag_pj_09_a_rule_picks_faces_by_direction_and_by_a_box() {
    assert_eq!(Faces::default().mask(&cube()), None, "nothing declared");
    let only = |rule: FaceRule| seen(&Faces { visible: vec![rule], hidden: Vec::new() });
    assert_eq!(only(facing([0.0, 0.0, 1.0])), "+z");
    assert_eq!(only(facing([1.0, 0.0, 0.0])), "+x");
    // Halfway between +x and +z: both are 45° away, the usual angle.
    let between = [0.5_f64.sqrt(), 0.0, 0.5_f64.sqrt()];
    assert_eq!(only(facing(between)), "+z +x");
    assert_eq!(only(FaceRule { within_deg: 40.0, ..facing(between) }), "");
    assert_eq!(only(FaceRule { within_deg: 90.0, ..facing([0.0, 0.0, 1.0]) }), "+z +x -x +y -y");
    assert_eq!(only(FaceRule::all()), "+z -z +x -x +y -y");
    // The middle of a triangle decides: the box around the +x face.
    let at_x =
        FaceRule { bounds: Some([[9.0, -1.0, -1.0], [11.0, 11.0, 11.0]]), ..FaceRule::all() };
    assert_eq!(only(at_x.clone()), "+x");
    // Both conditions of one rule must hold.
    assert_eq!(only(FaceRule { facing: Some([0.0, 0.0, 1.0]), ..at_x.clone() }), "");
    assert_eq!(only(FaceRule { facing: Some([1.0, 0.0, 0.0]), ..at_x }), "+x");
}

#[test]
fn ag_pj_09_hidden_takes_faces_away_and_alone_leaves_the_rest() {
    let up = facing([0.0, 0.0, 1.0]);
    let sides = FaceRule { within_deg: 90.0, ..facing([0.0, 0.0, 1.0]) };
    let faces = Faces { visible: vec![sides, facing([0.0, 0.0, -1.0])], hidden: vec![up.clone()] };
    assert_eq!(seen(&faces), "-z +x -x +y -y", "any visible rule, no hidden rule");
    let faces = Faces { visible: Vec::new(), hidden: vec![up, facing([0.0, 0.0, -1.0])] };
    assert_eq!(seen(&faces), "+x -x +y -y", "hidden alone: everything else is seen");
}

/// The counterpart of a mirrored part shows the mirrored faces.
#[test]
fn ag_pj_09_the_rules_of_a_mirror_image_are_mirrored() {
    let rule = FaceRule {
        facing: Some([0.0, 1.0, 0.0]),
        within_deg: 30.0,
        bounds: Some([[0.0, 2.0, 0.0], [10.0, 12.0, 10.0]]),
    };
    let faces = Faces { visible: vec![rule], hidden: vec![facing([1.0, 0.0, 0.0])] };
    // Across the xz plane y changes its sign.
    let mirrored = faces.mirrored([0.0, 1.0, 0.0]);
    assert_eq!(mirrored.visible[0].facing, Some([0.0, -1.0, 0.0]));
    assert_eq!(mirrored.visible[0].within_deg, 30.0);
    assert_eq!(mirrored.visible[0].bounds, Some([[0.0, -12.0, 0.0], [10.0, -2.0, 10.0]]));
    assert_eq!(mirrored.hidden[0].facing, Some([1.0, 0.0, 0.0]));
    assert_eq!(mirrored.mirrored([0.0, 1.0, 0.0]), faces, "twice is the original");
}

/// The form a declaration has in the status of the service.
#[test]
fn ag_pj_09_rules_are_stored_with_their_names() {
    let faces = Faces {
        visible: vec![
            FaceRule { bounds: Some([[0.0; 3], [1.0, 2.0, 3.0]]), ..facing([0.0, 0.0, 1.0]) },
            FaceRule { within_deg: 80.0, ..facing([0.0, -1.0, 0.0]) },
        ],
        hidden: Vec::new(),
    };
    let json = serde_json::to_value(&faces).expect("serialises");
    assert_eq!(
        json,
        serde_json::json!({"visible": [
            {"facing": [0.0, 0.0, 1.0], "box": [[0.0, 0.0, 0.0], [1.0, 2.0, 3.0]]},
            {"facing": [0.0, -1.0, 0.0], "within_deg": 80.0},
        ]})
    );
    let back: Faces = serde_json::from_value(json).expect("reads back");
    assert_eq!(back, faces);
    assert_eq!(serde_json::to_value(Faces::default()).expect("serialises"), serde_json::json!({}));
}
