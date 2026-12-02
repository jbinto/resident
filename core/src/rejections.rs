//! Why an answer holds nothing for a reference (asked with `rejections: true`). The voter drops a
//! touched reference at its first failed gate; this report keeps every such drop counted by gate
//! and lists the strongest of them with the measurement that failed, so "asked and nothing" can
//! be told apart: no shared hashes, a line at an out-of-range speed, a line too short, too sparse.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{Gate, Rejection, Result, Store, Voted};

/// At most this many rejected votes are listed, strongest (most raw hits) first; the counts by
/// gate always cover every one. A whole-store question touches thousands of references, most with
/// a handful of hits, so an unbounded list would dwarf the answer.
pub const REJECTIONS_LISTED: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RejectionReport {
    /// References with at least one hit in any region (accepted or not).
    pub references_touched: usize,
    /// Touched references with no accepted line anywhere in the answer (before any `k` cut).
    pub references_rejected: usize,
    /// Votes that found no line at all, per (reference, region), by the gate that stopped them.
    pub by_gate: BTreeMap<Gate, usize>,
    /// Votes that ended after at least one accepted line (the multiline residual), by gate.
    pub after_line_by_gate: BTreeMap<Gate, usize>,
    /// The strongest rejected votes, by raw hits (then fewer lines before, key, region).
    pub listed: Vec<RejectedVote>,
    /// Rejected votes not listed (beyond `REJECTIONS_LISTED`).
    pub listed_cut: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RejectedVote {
    pub ref_key: String,
    /// The probe region (its first and last print, in probe seconds) this vote ran on.
    pub region: [f64; 2],
    #[serde(flatten)]
    pub rejection: Rejection,
}

/// Fold each region's votes into one report. `keep` filters references (a crosscheck target set);
/// rejections of references it refuses are not counted.
pub fn report(
    store: &Store,
    regions: impl IntoIterator<Item = ([f64; 2], Voted)>,
    keep: impl Fn(u32) -> bool,
) -> Result<RejectionReport> {
    let mut touched = BTreeSet::new();
    let mut accepted = BTreeSet::new();
    let mut by_gate = BTreeMap::new();
    let mut after_line_by_gate = BTreeMap::new();
    let mut rejected = Vec::new();
    for (region, voted) in regions {
        for id in voted.accepted.into_iter().filter(|&id| keep(id)) {
            touched.insert(id);
            accepted.insert(id);
        }
        for rejection in voted.rejections {
            if !keep(rejection.resource_id) {
                continue;
            }
            touched.insert(rejection.resource_id);
            let counts = if rejection.lines_before == 0 {
                &mut by_gate
            } else {
                &mut after_line_by_gate
            };
            *counts.entry(rejection.gate).or_insert(0) += 1;
            rejected.push((region, rejection));
        }
    }
    rejected.sort_by(|(region_a, a), (region_b, b)| {
        b.raw_hits
            .cmp(&a.raw_hits)
            .then_with(|| a.lines_before.cmp(&b.lines_before))
            .then_with(|| a.resource_id.cmp(&b.resource_id))
            .then_with(|| region_a[0].total_cmp(&region_b[0]))
    });
    let listed_cut = rejected.len().saturating_sub(REJECTIONS_LISTED);
    rejected.truncate(REJECTIONS_LISTED);
    let mut listed = Vec::with_capacity(rejected.len());
    for (region, rejection) in rejected {
        listed.push(RejectedVote {
            ref_key: store.resource_by_id(rejection.resource_id)?.key.clone(),
            region,
            rejection,
        });
    }
    Ok(RejectionReport {
        references_touched: touched.len(),
        references_rejected: touched.difference(&accepted).count(),
        by_gate,
        after_line_by_gate,
        listed,
        listed_cut,
    })
}

/// A probe region's extent on its own clock: its first and last print, in seconds.
pub fn region_extent(prints: &[crate::Fingerprint]) -> [f64; 2] {
    let first = prints.iter().map(|print| print.t).min().unwrap_or(0);
    let last = prints.iter().map(|print| print.t).max().unwrap_or(0);
    [
        crate::config::bins_to_seconds(first),
        crate::config::bins_to_seconds(last),
    ]
}
