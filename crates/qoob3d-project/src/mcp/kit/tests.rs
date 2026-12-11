use serde_json::json;

use super::{Request, pieces};
use crate::printing::Declared;

fn declared(kits: &[&str]) -> Declared {
    Declared { kits: kits.iter().map(|k| (*k).to_owned()).collect(), ..Declared::default() }
}

fn project() -> Vec<(String, Declared)> {
    vec![
        ("Hull".to_owned(), declared(&["MAI"])),
        ("Mast".to_owned(), declared(&["MAI", "Quinam"])),
        ("Stand".to_owned(), declared(&[])),
    ]
}

fn request(args: &serde_json::Value) -> Request {
    Request::parse(args).unwrap_or_else(|e| panic!("{args}: {e}"))
}

#[test]
fn ag_kt_02_a_kit_is_the_parts_that_name_it_in_build_order() {
    let all = project();
    let names = |args| pieces(&request(&args), &all).map_err(|e| e.to_string());
    assert_eq!(names(json!({"kit": "MAI"})), Ok(vec!["Hull".to_owned(), "Mast".to_owned()]));
    assert_eq!(names(json!({"kit": "Quinam"})), Ok(vec!["Mast".to_owned()]));
    assert_eq!(names(json!({"parts": ["Stand"]})), Ok(vec!["Stand".to_owned()]));
    assert_eq!(names(json!({})).map(|n| n.len()), Ok(3));
    let unknown = names(json!({"kit": "TTS"})).unwrap_err();
    assert!(unknown.contains("the kits are MAI, Quinam"), "{unknown}");
    let missing = names(json!({"parts": ["Keel"]})).unwrap_err();
    assert!(missing.contains("no part Keel"), "{missing}");
    let none = vec![("Stand".to_owned(), declared(&[]))];
    let without = pieces(&request(&json!({"kit": "MAI"})), &none).unwrap_err().to_string();
    assert!(without.contains("no part declares the option kit"), "{without}");
}

#[test]
fn ag_kt_02_kit_report_refuses_what_it_cannot_read() {
    for (args, says) in [
        (json!({"kit": "MAI", "parts": ["Hull"]}), "not both"),
        (json!({"kit": ""}), "name of a kit"),
        (json!({"kit": 3}), "name of a kit"),
        (json!({"parts": "Hull"}), "list of part names"),
        (json!({"printer": "nope"}), "no printer"),
        (json!({"multicolor": "yes"}), "multicolor must be"),
        (json!({"overlaps": 1}), "overlaps must be"),
        (json!({"layer_mm": 0}), "layer_mm"),
    ] {
        let error = Request::parse(&args).err().unwrap_or_default();
        assert!(error.contains(says), "{args}: {error:?}");
    }
    let asked = request(&json!({"kit": "MAI", "multicolor": true, "overlaps": true}));
    assert!(asked.multicolor && asked.overlaps);
    assert_eq!(asked.kit.as_deref(), Some("MAI"));
}

#[test]
fn ag_kt_02_slots_are_the_filament_slots_of_the_printer() {
    assert_eq!(request(&json!({})).slots, 4);
    assert_eq!(request(&json!({"slots": 8})).slots, 8);
    for bad in [json!({"slots": 0}), json!({"slots": 17}), json!({"slots": "4"})] {
        let error = Request::parse(&bad).err().unwrap_or_default();
        assert!(error.contains("slots must be"), "{bad}: {error}");
    }
}

#[test]
fn ag_kt_02_pairs_overlaps_could_not_compare_are_named() {
    let found = json!({
        "failed": [{"a": "Deck", "b": "Inlay", "kind": "crash", "message": "worker died"}],
        "unchecked": [["Hull", "Mast"], ["Hull", "Rail"]],
    });
    let warnings = super::problems::unchecked(&found);
    assert_eq!(
        warnings,
        [
            "overlaps: Deck and Inlay could not be compared (crash: worker died)",
            "overlaps: 2 pair(s) not reached in 15 minutes, call overlaps for them: Hull and \
             Mast, Hull and Rail",
        ]
    );
    assert!(super::problems::unchecked(&json!({"failed": [], "unchecked": []})).is_empty());
}

#[test]
fn ag_kt_02_problems_are_grouped_by_kind_the_worst_first() {
    use super::problems::{Kind, Problem, by_kind};
    let problem = |kind, size: f64, text: &str| Problem::new(kind, size, text.to_owned());
    let mut all = vec![
        problem(Kind::SeenTerraces, 5.0, "terraces"),
        problem(Kind::SeenSupport, 18.0, "small"),
        problem(Kind::StartsInAir, 3.0, "starts"),
        problem(Kind::SeenSupport, 9639.0, "large"),
    ];
    all.extend((0..6).map(|i| problem(Kind::Overlaps, f64::from(i), &format!("o{i}"))));
    let kinds = by_kind(all);
    let names: Vec<&str> = kinds.iter().filter_map(|k| k["kind"].as_str()).collect();
    assert_eq!(names, ["overlaps", "seen_support", "starts_in_air", "seen_terraces"]);
    assert_eq!(kinds[0]["worst"], json!(["o5", "o4", "o3", "o2", "o1"]));
    assert_eq!((&kinds[0]["count"], &kinds[0]["more"]), (&json!(6), &json!(1)));
    assert_eq!(kinds[1]["worst"], json!(["large", "small"]));
    assert_eq!((&kinds[1]["total"], &kinds[1]["unit"]), (&json!(9657.0), &json!("mm²")));
}

#[test]
fn ag_kt_02_what_lies_within_half_a_layer_of_the_bed_prints_on_it() {
    let mut skin = qoob3d_core::TriMesh {
        positions: vec![[0.0, 0.0, 39.626], [1.0, 0.0, 39.655], [0.0, 1.0, 39.8], [0.0, 0.0, 50.0]],
        ..qoob3d_core::TriMesh::default()
    };
    super::on_bed(&mut skin, [0.0, 0.0, -1.0], 0.1);
    let heights: Vec<f32> = skin.positions.iter().map(|p| p[2]).collect();
    assert_eq!(heights, [39.626, 39.626, 39.8, 50.0]);
    // Lying on its side (+x to the bed) the same holds along x.
    let mut side = qoob3d_core::TriMesh {
        positions: vec![[5.0, 0.0, 0.0], [4.95, 1.0, 0.0], [4.0, 0.0, 1.0]],
        ..qoob3d_core::TriMesh::default()
    };
    super::on_bed(&mut side, [1.0, 0.0, 0.0], 0.1);
    let xs: Vec<f32> = side.positions.iter().map(|p| p[0]).collect();
    assert_eq!(xs, [5.0, 5.0, 4.0]);
}
