use super::*;

fn fit(sigma: f64, reach: f64, pinhole_rms_px: f64) -> solve::K1Fit {
    solve::K1Fit { sigma, reach, pinhole_rms_px, free_focal: None }
}

#[test]
fn ag_mc_32_k1_is_trusted_only_when_it_is_fixed_and_lowers_the_error() {
    // The first run with a real photo: +0.179 ± 0.071, reach 0.75, an error
    // of 1.8 px that k1 lowers little.
    let warning = k1_warning(0.179, fit(0.071, 0.75, 1.9), 1.8).expect("a warning");
    assert!(warning.contains("only from 1.90 to 1.80 px"), "{warning}");
    assert!(warning.contains("reading errors only"), "{warning}");
    // The second run, lines only, focal_mm 54 given: k1 lowers the error by
    // 18 %, but the focal length found without k1 does as well.
    let given = solve::K1Fit { free_focal: Some((1.80, 56.85)), ..fit(0.163, 0.74, 2.12) };
    let warning = k1_warning(0.335, given, 1.80).expect("a warning");
    assert!(warning.contains("takes up the focal length given"), "{warning}");
    assert!(warning.contains("56.9 mm") && warning.contains("1.80 px"), "{warning}");
    assert_eq!(k1_warning(0.335, fit(0.163, 0.74, 2.12), 1.80), None, "lens solved");
    // Within two sigma of 0 that is said first.
    let warning = k1_warning(0.1, fit(0.06, 0.75, 1.9), 1.8).expect("a warning");
    assert!(warning.contains("not told apart from 0"), "{warning}");
    // Pixels near the middle only.
    let warning = k1_warning(-0.1, fit(0.01, 0.4, 3.0), 1.0).expect("a warning");
    assert!(warning.contains("40 %"), "{warning}");
    // Fixed, a clear gain, far enough out: no warning.
    assert_eq!(k1_warning(-0.1, fit(0.01, 0.75, 3.0), 1.0), None);
    assert_eq!(k1_warning(-0.1, fit(0.01, 0.75, 1.0 * K1_GAIN + 0.01), 1.0), None);
}
