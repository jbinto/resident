//! Rejections on request: a reference the probe touched but that gave no line is reported with the
//! gate it failed and the value that failed it, so an empty answer can be told apart from "no
//! shared hashes". Asking for them never changes the answer itself.

use std::path::Path;

use resident_core::config::{TIME_BIN_SECONDS, seconds_to_bin};
use resident_core::{
    Ask, Fingerprint, Gate, REJECTIONS_LISTED, RejectionReport, Store, candidates_answer,
    crosscheck_answer, load_dump_dir, span_answer,
};

fn fixture() -> (tempfile::TempDir, Store, Vec<Fingerprint>, String) {
    let dump = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/store-dump");
    let resources = load_dump_dir(&dump).expect("fixture dump");
    let mix = resources[0].clone();
    let root = tempfile::tempdir().unwrap();
    let store = Store::build(root.path(), resources).unwrap();
    (root, store, mix.prints, mix.meta.key)
}

/// `[from, to)` seconds of a stored recording, moved to start at probe time zero and stretched in
/// time by `stretch` (hashes are kept: a synthetic speed change).
fn excerpt(prints: &[Fingerprint], from: f64, to: f64, stretch: f64) -> Vec<Fingerprint> {
    let (from, to) = (seconds_to_bin(from).unwrap(), seconds_to_bin(to).unwrap());
    prints
        .iter()
        .filter(|print| print.t >= from && print.t < to)
        .map(|print| {
            let t = (f64::from(print.t - from) * stretch).round() as u32;
            Fingerprint::new(print.hash, t, print.f)
        })
        .collect()
}

fn counted(report: &RejectionReport) -> usize {
    report.by_gate.values().sum::<usize>() + report.after_line_by_gate.values().sum::<usize>()
}

fn listed_for<'a>(report: &'a RejectionReport, key: &str) -> &'a resident_core::RejectedVote {
    report
        .listed
        .iter()
        .find(|vote| vote.ref_key == key)
        .unwrap_or_else(|| panic!("{key} not listed: {report:#?}"))
}

#[test]
fn a_four_second_clip_is_rejected_for_its_duration() {
    let (_root, store, mix, key) = fixture();
    let probe = excerpt(&mix, 600.0, 604.0, 1.0);
    let plain = candidates_answer(&store, &probe, Some(4.0), None, 5, false).unwrap();
    let asked = candidates_answer(&store, &probe, Some(4.0), None, 5, true).unwrap();
    assert!(
        plain.candidates.is_empty(),
        "a 4 s clip must not pass the 5 s gate"
    );
    assert!(plain.rejections.is_none());
    assert_eq!(
        asked.candidates, plain.candidates,
        "asking changes nothing else"
    );

    let report = asked.rejections.unwrap();
    let vote = listed_for(&report, &key);
    assert_eq!(vote.rejection.gate, Gate::MinMatchDuration);
    assert_eq!(vote.rejection.lines_before, 0);
    let (q_start, q_stop) = (
        vote.rejection.q_start.unwrap(),
        vote.rejection.q_stop.unwrap(),
    );
    assert!(q_stop - q_start < 5.0 && q_stop - q_start > 2.0, "{vote:?}");
    let offset = vote.rejection.ref_start.unwrap() - q_start;
    assert!(
        (offset - 600.0).abs() < 1.0,
        "the near-miss is placed: {vote:?}"
    );
    assert!((vote.rejection.time_factor.unwrap() - 1.0).abs() < 0.01);
    assert!(vote.rejection.filtered_hits.unwrap() > 5);
    assert!(vote.rejection.raw_hits >= vote.rejection.filtered_hits.unwrap());
    assert!(report.by_gate[&Gate::MinMatchDuration] >= 1);
    assert_eq!(report.references_rejected, report.references_touched);
    assert_eq!(counted(&report), report.listed.len() + report.listed_cut);
    // The strongest are listed first.
    assert!(
        report
            .listed
            .windows(2)
            .all(|w| w[0].rejection.raw_hits >= w[1].rejection.raw_hits)
    );
    assert!(report.listed.len() <= REJECTIONS_LISTED);
}

#[test]
fn a_line_at_an_out_of_range_speed_is_rejected_with_its_factor() {
    let (_root, store, mix, key) = fixture();
    // Stretched by 1.5: the reference runs at 1/1.5 of the probe's speed, a time factor of 0.75.
    let probe = excerpt(&mix, 600.0, 640.0, 1.5);
    let duration = f64::from(probe.iter().map(|p| p.t).max().unwrap()) * TIME_BIN_SECONDS;
    let asked = candidates_answer(
        &store,
        &probe,
        Some(duration),
        Some(std::slice::from_ref(&key)),
        5,
        true,
    )
    .unwrap();
    assert!(asked.candidates.is_empty(), "{:?}", asked.candidates);
    let report = asked.rejections.unwrap();
    let vote = listed_for(&report, &key);
    assert_eq!(vote.rejection.gate, Gate::Factor, "{vote:?}");
    let time_factor = vote.rejection.time_factor.unwrap();
    assert!((time_factor - 0.75).abs() < 0.02, "{time_factor}");
    assert!(
        vote.rejection.filtered_hits.is_none(),
        "the factor gate comes first"
    );
    // Only the target was voted.
    assert!(report.listed.iter().all(|vote| vote.ref_key == key));
}

#[test]
fn span_and_crosscheck_report_rejections_without_changing_their_answers() {
    let (_root, store, _mix, key) = fixture();
    let ask = |rejections, multi_line| Ask {
        k: 25,
        evidence: false,
        multi_line,
        rejections,
    };
    // Four seconds of the mix against itself: too short for any line.
    let window = Some((600.0, 604.0));
    for multi_line in [false, true] {
        let plain =
            span_answer(&store, &store, &key, window, &key, ask(false, multi_line)).unwrap();
        let asked = span_answer(&store, &store, &key, window, &key, ask(true, multi_line)).unwrap();
        assert!(plain.segments.is_empty() && plain.rejections.is_none());
        assert_eq!(asked.segments, plain.segments);
        let report = asked.rejections.unwrap();
        assert_eq!(
            listed_for(&report, &key).rejection.gate,
            Gate::MinMatchDuration
        );

        let window = Some((600.0, 660.0));
        let plain = crosscheck_answer(
            &store,
            &store,
            &key,
            window,
            None,
            ask(false, multi_line),
            false,
        )
        .unwrap();
        let asked = crosscheck_answer(
            &store,
            &store,
            &key,
            window,
            None,
            ask(true, multi_line),
            false,
        )
        .unwrap();
        assert_eq!(asked.matches, plain.matches);
        let report = asked.rejections.unwrap();
        assert!(report.references_touched >= plain.total_before_k);
        assert_eq!(
            report.references_touched - report.references_rejected,
            plain.total_before_k,
            "every reference with a segment is touched and not rejected"
        );
        assert_eq!(counted(&report), report.listed.len() + report.listed_cut);
    }
}
