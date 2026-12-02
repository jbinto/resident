//! Wherever an answer is cut to `k`, it says how many there were before the cut: a reference
//! that ranked below `k` is "not in the top k", never "absent". Each count must equal the length
//! of the same question asked without a binding `k`, and the cut rows must be its prefix.

use std::path::Path;

use resident_core::{
    Ask, Matcher, Store, candidates_answer, crosscheck_answer, load_dump_dir, load_prints,
};

fn fixture_store(root: &Path) -> Store {
    let dump = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/store-dump");
    Store::build(root, load_dump_dir(&dump).expect("fixture dump")).expect("fixture store")
}

#[test]
fn every_cut_list_counts_what_it_cut() {
    let root = tempfile::tempdir().unwrap();
    let store = fixture_store(root.path());
    // An oracle window known to match two references (fixtures/README.md, pair0).
    let probe =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/queries/pair0_t184/prints.tdb");
    let prints = load_prints(&probe).unwrap();
    let matcher = Matcher::new(&store);

    for multi_line in [false, true] {
        let ask = |k| Ask {
            k,
            evidence: false,
            multi_line,
            rejections: false,
        };
        let all = matcher.ask(&prints, ask(1_000), None, None).unwrap();
        let one = matcher.ask(&prints, ask(1), None, None).unwrap();
        assert!(all.rows.len() >= 2, "the case must cut something");
        assert_eq!(all.total_before_k, all.rows.len());
        assert_eq!(one.rows.len(), 1);
        // With multi_line a reference also stops after `k` lines of its own, so at k = 1 the
        // count is one line per reference (each reference's first line does not depend on k).
        let expected = if multi_line {
            let mut keys: Vec<_> = all.rows.iter().map(|row| &row.ref_key).collect();
            keys.sort();
            keys.dedup();
            keys.len()
        } else {
            all.rows.len()
        };
        assert_eq!(one.total_before_k, expected, "multi_line {multi_line}");
        assert_eq!(one.rows[0], all.rows[0]);
    }

    let all = candidates_answer(&store, &prints, None, None, 1_000, false).unwrap();
    let one = candidates_answer(&store, &prints, None, None, 1, false).unwrap();
    assert!(all.candidates.len() >= 2);
    assert_eq!(one.total_before_k, all.candidates.len());
    assert_eq!(one.candidates[..], all.candidates[..1]);
    assert_eq!(one.probe, all.probe);
    assert_eq!(one.probe.prints, prints.len());
    assert!(one.probe.regions >= 1);

    // A show that shares a record with another (verify's cross-store proof uses the pair).
    let a_key = "/corpus/wefunk/shows/0789/audio.m4a";
    for multi_line in [false, true] {
        let ask = |k| Ask {
            k,
            evidence: false,
            multi_line,
            rejections: false,
        };
        let window = None;
        let all =
            crosscheck_answer(&store, &store, a_key, window, None, ask(1_000), false).unwrap();
        let one = crosscheck_answer(&store, &store, a_key, window, None, ask(1), false).unwrap();
        assert!(all.matches.len() >= 2, "{}", all.matches.len());
        assert_eq!(one.total_before_k, all.matches.len());
        assert_eq!(one.matches[..], all.matches[..1]);
    }
}
