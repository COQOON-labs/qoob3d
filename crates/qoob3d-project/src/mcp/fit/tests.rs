use serde_json::json;

use super::*;

#[test]
fn ag_mc_33_the_arguments_have_defaults_and_bounds() {
    let sample = Sample::parse(&json!({})).expect("defaults");
    assert_eq!(
        sample,
        Sample { pin_d: 3.0, depth: 4.0, clearances: CLEARANCES.to_vec(), labels: true }
    );
    let given = json!({"pin_d": 2, "depth": 6.5, "clearances": [0.1, 0], "labels": false});
    let sample = Sample::parse(&given).expect("given");
    assert_eq!(
        sample,
        Sample { pin_d: 2.0, depth: 6.5, clearances: vec![0.1, 0.0], labels: false }
    );
    // The numbers reach the script as Rhai floats.
    let script = sample.script(VALUES_FILE);
    assert!(script.contains("let d = 2.0;") && script.contains("let depth = 6.5;"), "{script}");
    assert!(script.contains("let clearances = [0.1, 0.0];"), "{script}");
    assert!(script.contains("let labels = false;"), "{script}");

    for (args, word) in [
        (json!({"pin_d": 0.4}), "pin_d"),
        (json!({"depth": 21}), "depth"),
        (json!({"clearances": [0.1, 1.5]}), "clearances"),
        (json!({"clearances": vec![0.1; 13]}), "clearances"),
        (json!({"clearances": "0.1"}), "clearances"),
        (json!({"labels": 1}), "labels"),
    ] {
        let error = Sample::parse(&args).expect_err(word);
        assert!(error.contains(word), "{args}: {error}");
    }
}
