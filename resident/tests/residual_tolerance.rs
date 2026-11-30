//! The optional multiline residual tolerance (`RESIDENT_QUERY_PROFILE=residual_tolerance=N`):
//! hits within N time bins of an accepted line cannot form another line. The probe is 30 s of a
//! stored recording whose prints are split in two by hash: one half on the true alignment, the
//! other displaced by 5 time bins (40 ms), the shape of a near-line echo. Exact removal (the
//! default) peels the true line and then accepts the echo as a second line 5 bins away; with a
//! 12-bin tolerance the echo's hits are explained by the first line and no second line appears.
//! The variable is read once per process, so this asks two processes.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const KEY: &str = "/corpus/wefunk/shows/1236/audio.m4a";

fn fixture_store(root: &Path) {
    let dump = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/store-dump");
    let status = Command::new(env!("CARGO_BIN_EXE_resident"))
        .args(["ingest", "--store"])
        .arg(root)
        .arg("--dump-dir")
        .arg(&dump)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "fixture ingest");
}

/// 30 s of KEY from 600 s, at probe time zero; odd hashes 5 bins late.
fn echo_probe() -> Vec<[u64; 3]> {
    let dump = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/store-dump");
    let resources = resident_core::load_dump_dir(&dump).unwrap();
    let source = resources.iter().find(|r| r.meta.key == KEY).unwrap();
    let from = resident_core::config::seconds_to_bin(600.0).unwrap();
    let to = resident_core::config::seconds_to_bin(630.0).unwrap();
    source
        .prints
        .iter()
        .filter(|print| print.t >= from && print.t < to)
        .map(|print| {
            let late = if print.hash % 2 == 1 { 5 } else { 0 };
            [
                print.hash,
                u64::from(print.t - from + 10 + late),
                u64::from(print.f),
            ]
        })
        .collect()
}

fn lines(root: &Path, profile: Option<&str>) -> (Vec<f64>, Value) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_resident"));
    command
        .args(["daemon", "--workers", "1", "--store"])
        .arg(root)
        .env_remove("RESIDENT_QUERY_PROFILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    if let Some(profile) = profile {
        command.env("RESIDENT_QUERY_PROFILE", profile);
    }
    let mut child = command.spawn().unwrap();
    let request = json!({"id": "m", "verb": "match", "prints": echo_probe(), "k": 10,
        "multi_line": true});
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    let output = child.wait_with_output().unwrap();
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(answer["ok"], true, "{answer}");
    let offsets = answer["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["ref_key"] == KEY)
        .map(|row| row["ref_start"].as_f64().unwrap() - row["q_start"].as_f64().unwrap())
        .collect();
    (offsets, answer["stamp"]["query_profile"].clone())
}

#[test]
fn a_near_line_echo_is_a_second_line_only_without_the_tolerance() {
    let root = tempfile::tempdir().unwrap();
    fixture_store(root.path());

    let (exact, profile) = lines(root.path(), None);
    assert!(profile["residual_tolerance_bins"].is_null());
    assert_eq!(exact.len(), 2, "exact removal accepts the echo: {exact:?}");
    let gap = (exact[0] - exact[1]).abs();
    assert!(
        (gap - 0.04).abs() < 0.017,
        "the two lines are 5 bins apart: {exact:?}"
    );

    let (tolerant, profile) = lines(root.path(), Some("residual_tolerance=12"));
    assert_eq!(profile["residual_tolerance_bins"], 12);
    assert_eq!(profile["overridden"], true);
    assert_eq!(tolerant.len(), 1, "the echo is explained: {tolerant:?}");
    assert!(
        exact
            .iter()
            .any(|offset| (offset - tolerant[0]).abs() < 1e-9),
        "the surviving line is one of the exact answer's lines"
    );
}
