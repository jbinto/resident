//! CANDIDATES on real fixture prints: an excerpt is covered on the probe side only, a whole
//! stored recording on both sides, and coverage comes from matched spans, not from scores.

use std::path::Path;

use resident_core::config::{TIME_BIN_SECONDS, seconds_to_bin};
use resident_core::{Fingerprint, Relation, Store, candidates, load_dump_dir, probe_window};

#[test]
fn coverage_both_ways_names_the_relation() {
    let dump = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/store-dump");
    let mut resources = load_dump_dir(&dump).expect("fixture dump");
    let mix = resources[0].clone();
    // A 90-second recording cut out of the first mix, stored as its own resource.
    let (from, to) = (
        seconds_to_bin(600.0).unwrap(),
        seconds_to_bin(690.0).unwrap(),
    );
    let mut cut = mix.clone();
    cut.meta.key = "cut".into();
    cut.meta.duration = 90.0;
    cut.prints = mix
        .prints
        .iter()
        .filter(|print| print.t >= from && print.t < to)
        .map(|print| Fingerprint::new(print.hash, print.t - from, print.f))
        .collect();
    cut.meta.declared_prints = cut.prints.len() as u64;
    resources.push(cut.clone());
    let root = tempfile::tempdir().unwrap();
    let store = Store::build(root.path(), resources).unwrap();

    // The whole cut as a probe: it is all of "cut" and a small part of the mix.
    let found = candidates(&store, &cut.prints, Some(90.0), 5).unwrap();
    let by_key = |key: &str| found.iter().find(|found| found.ref_key == key).unwrap();
    let whole = by_key("cut");
    assert_eq!(whole.relation, Relation::Full);
    assert!(whole.query_coverage > 0.8 && whole.reference_coverage > 0.8);
    assert!(whole.offset_seconds.abs() < 0.1);
    let source = by_key(&mix.meta.key);
    assert_eq!(source.relation, Relation::QueryWithinReference);
    assert!(source.query_coverage > 0.8);
    assert!(source.reference_coverage < 0.1);
    assert!(
        (source.offset_seconds - 600.0).abs() < 1.0,
        "{}",
        source.offset_seconds
    );
    assert!((source.time_factor - 1.0).abs() < 0.01);

    // A 20-second window of the mix: an excerpt of both the mix and the cut.
    let (window, duration) = probe_window(mix.prints.clone(), Some((620.0, 640.0)), None).unwrap();
    assert_eq!(duration, Some(20.0));
    let found = candidates(&store, &window, duration, 5).unwrap();
    let cut_row = found.iter().find(|found| found.ref_key == "cut").unwrap();
    assert_eq!(cut_row.relation, Relation::QueryWithinReference);
    assert!(cut_row.reference_coverage < 0.4);
    assert!(
        (cut_row.offset_seconds + 600.0).abs() < 1.0,
        "{}",
        cut_row.offset_seconds
    );
}

/// A reference that shares only one second in four with the probe (as an instrumental shares the
/// beat under a vocal) spans the whole probe, so span coverage calls it the same recording. Its
/// hits never form dense runs, so supported coverage, and the relation, say shared material.
#[test]
fn a_sparse_line_is_partial_not_full() {
    let dump = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/store-dump");
    let mut resources = load_dump_dir(&dump).expect("fixture dump");
    let mix = resources[0].clone();
    let (from, to) = (
        seconds_to_bin(600.0).unwrap(),
        seconds_to_bin(690.0).unwrap(),
    );
    let one_second = (1.0 / TIME_BIN_SECONDS) as u32;
    let cut: Vec<_> = mix
        .prints
        .iter()
        .filter(|print| print.t >= from && print.t < to)
        .map(|print| Fingerprint::new(print.hash, print.t - from, print.f))
        .collect();
    let mut thin = mix.clone();
    thin.meta.key = "thin".into();
    thin.meta.duration = 90.0;
    thin.prints = cut
        .iter()
        .copied()
        .filter(|print| (print.t / one_second).is_multiple_of(4))
        .collect();
    thin.meta.declared_prints = thin.prints.len() as u64;
    resources.push(thin);
    let root = tempfile::tempdir().unwrap();
    let store = Store::build(root.path(), resources).unwrap();

    let found = candidates(&store, &cut, Some(90.0), 5).unwrap();
    let thin = found.iter().find(|found| found.ref_key == "thin").unwrap();
    assert!(
        thin.query_coverage > 0.8 && thin.reference_coverage > 0.8,
        "the sparse line spans the probe: {thin:?}"
    );
    assert!(
        thin.query_supported_coverage < 0.35 && thin.reference_supported_coverage < 0.35,
        "but its hits are not dense: {thin:?}"
    );
    assert_eq!(thin.relation, Relation::Partial);
    // The dense source keeps its relation.
    let source = found
        .iter()
        .find(|found| found.ref_key == mix.meta.key)
        .unwrap();
    assert_eq!(source.relation, Relation::QueryWithinReference);
    assert!(source.query_supported_coverage > 0.8, "{source:?}");
}

/// A probe made of two stretches of one recording (600-630 s, then 1200-1230 s) must say WHERE:
/// one line per stretch, each placing its probe seconds on the reference clock, with the support
/// runs inside their lines and the summary fields built from exactly these lines.
#[test]
fn lines_and_support_place_the_match_on_both_clocks() {
    let dump = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/store-dump");
    let resources = load_dump_dir(&dump).expect("fixture dump");
    let mix = resources[0].clone();
    let root = tempfile::tempdir().unwrap();
    let store = Store::build(root.path(), resources).unwrap();

    let stretch = |from_s: f64, to_s: f64, at_s: f64| {
        let (from, to) = (
            seconds_to_bin(from_s).unwrap(),
            seconds_to_bin(to_s).unwrap(),
        );
        let at = (at_s / TIME_BIN_SECONDS) as u32;
        mix.prints
            .iter()
            .filter(move |print| print.t >= from && print.t < to)
            .map(move |print| Fingerprint::new(print.hash, print.t - from + at, print.f))
            .collect::<Vec<_>>()
    };
    let mut probe = stretch(600.0, 630.0, 0.0);
    probe.extend(stretch(1200.0, 1230.0, 30.0));
    let found = candidates(&store, &probe, Some(60.0), 5).unwrap();
    let row = found
        .iter()
        .find(|row| row.ref_key == mix.meta.key)
        .unwrap();

    // Both stretches are placed: reference minus probe time is ~600 for the first, ~1170 for
    // the second (the second starts at probe second 30).
    let offsets: Vec<f64> = row.lines.iter().map(|l| l.ref_start - l.q_start).collect();
    let first = row
        .lines
        .iter()
        .find(|l| (l.ref_start - l.q_start - 600.0).abs() < 1.0)
        .unwrap_or_else(|| panic!("no line at offset 600: {offsets:?}"));
    assert!(
        first.q_start < 5.0 && first.q_stop > 20.0 && first.q_stop <= 31.0,
        "{first:?}"
    );
    let second = row
        .lines
        .iter()
        .find(|l| (l.ref_start - l.q_start - 1170.0).abs() < 1.0)
        .unwrap_or_else(|| panic!("no line at offset 1170: {offsets:?}"));
    assert!(second.q_start >= 29.0 && second.q_stop > 50.0, "{second:?}");
    assert!((second.ref_start - 1200.0).abs() < 5.0, "{second:?}");

    // Lines are ordered on the probe clock, and the summary is theirs.
    assert!(row.lines.windows(2).all(|w| w[0].q_start <= w[1].q_start));
    assert_eq!(
        row.matched_hits,
        row.lines.iter().map(|l| l.score).sum::<usize>()
    );
    let best = row.lines.iter().max_by_key(|l| l.score).unwrap();
    assert_eq!(row.offset_seconds, best.ref_start - best.q_start);
    let [tf_lo, tf_hi] = row.time_factor_range;
    assert!(tf_lo <= row.time_factor && row.time_factor <= tf_hi);
    let [pf_lo, pf_hi] = row.pitch_factor_range;
    assert!(pf_lo <= row.pitch_factor && row.pitch_factor <= pf_hi);

    // Every support run lies inside its line on both clocks, and the runs add up to the supported
    // seconds (they cannot overlap here: the two stretches are disjoint on both clocks).
    assert!(!row.support.is_empty());
    for run in &row.support {
        let line = &row.lines[run.line];
        assert!(
            run.q_start >= line.q_start && run.q_stop <= line.q_stop,
            "{run:?} {line:?}"
        );
        assert!(run.ref_start >= line.ref_start - 1e-9 && run.ref_stop <= line.ref_stop + 1e-9);
        assert!(run.hits >= 1);
    }
    let summed: f64 = row.support.iter().map(|run| run.q_stop - run.q_start).sum();
    assert!(
        (summed - row.query_supported_seconds).abs() < 1e-6,
        "{summed} vs {row:?}"
    );
    // No probe second between the two stretches carries support from the wrong line.
    for run in &row.support {
        let line = &row.lines[run.line];
        let offset = line.ref_start - line.q_start;
        assert!(
            (run.ref_start - run.q_start - offset).abs() < 2.0,
            "{run:?}"
        );
    }
}
