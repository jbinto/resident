//! A loosened `RESIDENT_QUERY_PROFILE` changes answers, so it must change the answer's stamp: the
//! gate values in effect, not a profile name. The variable is read once per process, so this is a
//! process test: the same question asked by two processes, one with the variable set.

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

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

fn crosscheck(root: &Path, profile: Option<&str>) -> Value {
    let key = "/corpus/wefunk/shows/1236/audio.m4a";
    let mut command = Command::new(env!("CARGO_BIN_EXE_resident"));
    command
        .args([
            "crosscheck",
            "--envelope",
            "--k",
            "3",
            "--a-key",
            key,
            "--store",
        ])
        .arg(root)
        .env_remove("RESIDENT_QUERY_PROFILE");
    if let Some(profile) = profile {
        command.env("RESIDENT_QUERY_PROFILE", profile);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn a_loosened_profile_is_stamped_with_its_gate_values() {
    let root = tempfile::tempdir().unwrap();
    fixture_store(root.path());
    let plain = crosscheck(root.path(), None);
    let loose = crosscheck(root.path(), Some("min_dur=2,min_hits=6,min_filtered=4"));

    let profile = &plain["stamp"]["query_profile"];
    assert_eq!(profile["source"], "default");
    assert_eq!(profile["overridden"], false);
    assert!(profile.get("env").is_none());
    assert_eq!(profile["min_hits_unfiltered"], 10);
    assert_eq!(profile["min_hits_filtered_exclusive"], 5);
    assert_eq!(profile["min_match_duration_seconds"], 5.0);

    let profile = &loose["stamp"]["query_profile"];
    assert_eq!(profile["source"], "env");
    assert_eq!(profile["env"], "min_dur=2,min_hits=6,min_filtered=4");
    assert_eq!(profile["overridden"], true);
    assert_eq!(profile["min_hits_unfiltered"], 6);
    assert_eq!(profile["min_hits_filtered_exclusive"], 4);
    assert_eq!(profile["min_match_duration_seconds"], 2.0);

    // Everything else about the two answers' provenance is the same.
    for field in ["store", "request", "commit", "engine"] {
        assert_eq!(plain["stamp"][field], loose["stamp"][field], "{field}");
    }
    assert_eq!(plain["stamp"]["request"]["k"], 3);
    assert!(plain["matches"].as_array().is_some_and(|m| !m.is_empty()));
}
