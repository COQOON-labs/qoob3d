//! AG-MC-27, AG-MC-28, AG-MC-31: the arguments of `print_report`, of
//! `print_surfaces` and of `pose_candidates`.

use qoob3d_core::mesh::printing::Printing;
use serde_json::json;

use super::{Candidates, Request, surfaces, turns};

const X: [f64; 3] = [1.0, 0.0, 0.0];
const Z: [f64; 3] = [0.0, 0.0, 1.0];

#[test]
fn ag_mc_27_rotate_is_one_turn_or_a_list_of_turns() {
    assert_eq!(turns(&json!(null)), Ok(None));
    assert_eq!(turns(&json!(["x", 180])), Ok(Some(vec![(X, 180.0)])));
    assert_eq!(turns(&json!([["x", 90], ["z", -45.5]])), Ok(Some(vec![(X, 90.0), (Z, -45.5)])));
    // An axis as a vector is made a unit vector, alone or in a list.
    assert_eq!(turns(&json!([[0, 0, 2], 90])), Ok(Some(vec![(Z, 90.0)])));
    assert_eq!(turns(&json!([[[0, 0, 2], 90], ["x", 1]])), Ok(Some(vec![(Z, 90.0), (X, 1.0)])));
    for bad in [
        json!("x"),
        json!([]),
        json!(["x"]),
        json!(["w", 90]),
        json!(["x", "90"]),
        json!([[0, 0, 0], 90]),
        json!([["x", 90], ["z"]]),
        json!(["x", 90, 1]),
    ] {
        assert!(turns(&bad).is_err(), "{bad}");
    }
}

#[test]
fn ag_mc_27_the_arguments_are_checked() {
    let request =
        Request::parse(&json!({"parts": ["Hull"], "layer_mm": 0.12, "rotate": ["x", 180]}));
    let request = request.unwrap();
    assert_eq!(request.parts, ["Hull"]);
    assert_eq!(request.asked.printing, Printing { layer_mm: 0.12, ..Printing::default() });
    assert_eq!(request.asked.rotate, Some(vec![(X, 180.0)]));
    let usual = Request::parse(&json!({})).unwrap();
    assert_eq!((usual.asked.printing, usual.asked.rotate), (Printing::default(), None));
    for bad in [
        json!({"layer_mm": 0}),
        json!({"layer_mm": "0.2"}),
        json!({"overhang_deg": 91}),
        json!({"step_mm": -1}),
        json!({"parts": ["Hull"], "source": "show(box(1, 1, 1), \"b\")"}),
        json!({"rotate": "x"}),
    ] {
        assert!(Request::parse(&bad).is_err(), "{bad}");
    }
}

#[test]
fn ag_mc_28_print_surfaces_is_a_switch_or_the_settings() {
    assert_eq!(surfaces(&json!(null)), Ok(None));
    assert_eq!(surfaces(&json!(false)), Ok(None));
    assert_eq!(surfaces(&json!(true)), Ok(Some(Printing::default())));
    assert_eq!(surfaces(&json!({})), Ok(Some(Printing::default())));
    assert_eq!(
        surfaces(&json!({"layer_mm": 0.08, "step_mm": 0.2})),
        Ok(Some(Printing { layer_mm: 0.08, overhang_deg: 45.0, step_mm: 0.2 }))
    );
    for bad in [json!("yes"), json!(1), json!({"layer": 0.2}), json!({"overhang_deg": 120})] {
        assert!(surfaces(&bad).is_err(), "{bad}");
    }
}

#[test]
fn ag_mc_31_the_arguments_of_pose_candidates_are_checked() {
    let usual = Candidates::parse(&json!({})).unwrap();
    assert_eq!(usual.asked.listed, 6);
    assert_eq!(usual.asked.printer, "bambu-lab-p1s");
    assert_eq!((usual.picture, usual.view), (false, "iso"));
    let asked = json!({"parts": ["Hull"], "max": 12, "picture": true, "view": "bottom",
        "printer": "bambu-lab-a1-mini", "layer_mm": 0.12});
    let asked = Candidates::parse(&asked).unwrap();
    assert_eq!((asked.asked.listed, asked.picture, asked.view), (12, true, "bottom"));
    assert_eq!(asked.asked.printing, Printing { layer_mm: 0.12, ..Printing::default() });
    assert_eq!(asked.asked.bed.size, [180.0, 180.0]);
    // A script's shapes may be drawn: it is known only later how many.
    assert!(
        Candidates::parse(&json!({"source": "show(box(1, 1, 1), \"b\")", "picture": true})).is_ok()
    );
    for bad in [
        json!({"max": 0}),
        json!({"max": 13}),
        json!({"max": 2.5}),
        json!({"picture": "yes"}),
        json!({"picture": true}),
        json!({"parts": ["A", "B"], "picture": true}),
        json!({"view": "side"}),
        json!({"printer": "no-such-printer"}),
        json!({"printer": 1}),
        json!({"overhang_deg": 91}),
    ] {
        assert!(Candidates::parse(&bad).is_err(), "{bad}");
    }
}
