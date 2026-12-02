//! Evidence keeps each hit's frequency bins and the voter's own line fit, so a caller can compute
//! pitch from every hit (not only the one at x1) and re-derive the row's factors from the fit.

use std::path::Path;

use resident_core::config::{QUERY_RANGE, bin_to_hz, seconds_to_bin};
use resident_core::{Fingerprint, Matcher, Store, load_dump_dir};

#[test]
fn evidence_carries_frequency_bins_and_the_line_fit() {
    let dump = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/store-dump");
    let resources = load_dump_dir(&dump).expect("fixture dump");
    let mix = resources[0].clone();
    let root = tempfile::tempdir().unwrap();
    let store = Store::build(root.path(), resources).unwrap();

    // 20 s of the mix with every print 10 bins higher: a synthetic pitch shift (hashes kept).
    let (from, to) = (
        seconds_to_bin(600.0).unwrap(),
        seconds_to_bin(620.0).unwrap(),
    );
    let probe: Vec<Fingerprint> = mix
        .prints
        .iter()
        .filter(|print| print.t >= from && print.t < to)
        .map(|print| Fingerprint::new(print.hash, print.t - from, print.f + 10))
        .collect();
    let rows = Matcher::new(&store)
        .match_resource_multiline(&probe, &mix.meta.key, 5, true)
        .unwrap();
    let row = rows.first().expect("the shifted excerpt still matches");
    let evidence = row.evidence.as_ref().unwrap();

    // Every hit says where it sits in frequency on both sides: 10 bins apart.
    assert_eq!(evidence.hits.len(), row.score);
    assert!(evidence.hits.iter().all(|hit| hit.q_f == hit.ref_f + 10));
    let expected_pitch = bin_to_hz(0) / bin_to_hz(10);
    assert!(
        (row.pitch_factor - expected_pitch).abs() < 1e-3,
        "{}",
        row.pitch_factor
    );

    // The fit reproduces the row: its factors, and the residual gate over every kept hit.
    let fit = &evidence.fit;
    assert!(fit.x2 > fit.x1);
    assert!((fit.slope - (fit.y2 - fit.y1) as f64 / f64::from(fit.x2 - fit.x1)).abs() < 1e-6);
    assert!((fit.offset - (fit.y1 as f64 - fit.slope * f64::from(fit.x1))).abs() < 1e-2);
    assert!((row.time_factor - 1.0 / (1.0 - fit.slope)).abs() < 1e-6);
    let pitch = (bin_to_hz(fit.x1_ref_f) as f32 / bin_to_hz(fit.x1_q_f) as f32) as f64;
    assert_eq!(row.pitch_factor, pitch, "pitch is read off the hit at x1");
    let at_x1 = evidence
        .hits
        .iter()
        .find(|hit| hit.q_t == fit.x1 && i64::from(hit.ref_t) - i64::from(hit.q_t) == fit.y1)
        .expect("the x1 hit is on the line");
    assert_eq!((at_x1.q_f, at_x1.ref_f), (fit.x1_q_f, fit.x1_ref_f));
    for hit in &evidence.hits {
        let delta = i64::from(hit.ref_t) - i64::from(hit.q_t);
        let predicted = fit.slope * f64::from(hit.q_t) + fit.offset;
        assert!((delta as f64 - predicted).abs() <= QUERY_RANGE as f64 + 1e-3);
    }
}
