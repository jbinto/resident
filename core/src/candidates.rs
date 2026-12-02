//! CANDIDATES: which stored references a probe contains, and how much of each side the match
//! covers. A geometric summary over the unchanged multiline voter; naming and judgement stay with
//! the caller (docs/SCOPE.md).
//!
//! Coverage comes two ways. Span coverage is the union of the lines' first-to-last-hit spans: a
//! sparse line of a few dozen hits can span most of a short window. Supported coverage counts only
//! seconds inside dense runs of hits, the passages' support rule (consecutive hits at most 1.5 s
//! apart on both clocks), so a sparse line covers little. `relation` reads supported coverage.

use std::collections::BTreeMap;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::config::TIME_BIN_SECONDS;
use crate::passage::support_from_hits;
use crate::rejections::{RejectionReport, region_extent, report};
use crate::{Ask, Error, Fingerprint, MatchRow, Matcher, Result, Store, SupportSpan, Voted};

/// Probe regions, as `crosscheck`'s: each votes independently, so one reference can match at
/// several offsets and a long probe can hold several references.
const REGION_SECONDS: f64 = 30.0;
/// A side counts as covered once this fraction of its duration is supported (dense runs of hits).
/// Measured on a 3,984-file library: same-title duplicates reach 0.58-0.99, a vocal against its own
/// instrumental or a cappella at most 0.47 (span coverage put many of those at 0.7-0.9).
pub const COVERED_FRACTION: f64 = 0.5;

/// Which side of the match is (mostly) covered: geometry, not a verdict on identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    /// Both sides covered: the same recording, start to end.
    Full,
    /// The probe is covered but the reference is not: the probe is an excerpt of it.
    QueryWithinReference,
    /// The reference is covered but the probe is not: the probe contains it.
    ReferenceWithinQuery,
    /// Neither side covered: shared material (an edit, a version, a sample, a short overlap).
    Partial,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub ref_key: String,
    /// Sum of accepted line scores over all regions.
    pub matched_hits: usize,
    pub query_matched_seconds: f64,
    pub reference_matched_seconds: f64,
    /// Matched seconds over the probe duration, and over the reference's stored duration.
    pub query_coverage: f64,
    pub reference_coverage: f64,
    /// Seconds inside dense support runs of the lines' hits, on each clock (passages' rule).
    pub query_supported_seconds: f64,
    pub reference_supported_seconds: f64,
    /// Supported seconds over the probe duration, and over the reference's stored duration.
    pub query_supported_coverage: f64,
    pub reference_supported_coverage: f64,
    /// From the highest-scoring line: reference time minus probe time at its start, in seconds.
    pub offset_seconds: f64,
    pub time_factor: f64,
    pub pitch_factor: f64,
    pub relation: Relation,
    /// Every accepted line, ordered by probe start then reference start: WHERE the reference sits
    /// on the probe, at what speed. The summary fields above are computed from these lines.
    pub lines: Vec<CandidateLine>,
    /// The stretches that carry evidence (the support runs behind the `*_supported_*` fields),
    /// on both clocks, ordered by probe start. `line` indexes `lines`.
    pub support: Vec<CandidateSupport>,
    /// Smallest and largest factor over `lines` (the summary's factors are the best line's).
    pub time_factor_range: [f64; 2],
    pub pitch_factor_range: [f64; 2],
}

/// One accepted line of one probe region: the voter's row, kept whole.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CandidateLine {
    pub q_start: f64,
    pub q_stop: f64,
    pub ref_start: f64,
    pub ref_stop: f64,
    pub score: usize,
    pub time_factor: f64,
    pub pitch_factor: f64,
    pub sec_with_match: f64,
}

/// A dense run of one line's hits (consecutive hits at most 1.5 s apart on both clocks).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CandidateSupport {
    pub line: usize,
    pub q_start: f64,
    pub q_stop: f64,
    pub ref_start: f64,
    pub ref_stop: f64,
    pub hits: usize,
}

/// A whole `candidates` answer: the rows, how many references there were before the `k` cut, and
/// the probe as it was asked (the duration coverage divides by, and its regions).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CandidatesAnswer {
    pub candidates: Vec<Candidate>,
    pub total_before_k: usize,
    pub probe: ProbeSummary,
    /// Only when asked: the references the probe touched that gave no line, and why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rejections: Option<RejectionReport>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProbeSummary {
    pub prints: usize,
    /// Coverage's denominator: the window's length, else the audio's duration, else the prints'
    /// extent.
    pub duration_seconds: f64,
    /// 30-second regions holding prints; `regions_skipped` of them held fewer than 2 and were not
    /// voted, so nothing in them could match.
    pub regions: usize,
    pub regions_skipped: usize,
}

/// Rank the references `prints` matches, best first (matched hits, then key), at most `k`.
/// `query_duration` is the probe's length in seconds; without it, the prints' own extent is used.
pub fn candidates(
    store: &Store,
    prints: &[Fingerprint],
    query_duration: Option<f64>,
    k: usize,
) -> Result<Vec<Candidate>> {
    Ok(candidates_answer(store, prints, query_duration, None, k, false)?.candidates)
}

/// `candidates` (or, with `targets`, `candidates_among`) with everything the answer knows about
/// itself: the count before the `k` cut, the probe's regions and, with `rejections`, the
/// references it touched that gave no line.
pub fn candidates_answer(
    store: &Store,
    prints: &[Fingerprint],
    query_duration: Option<f64>,
    targets: Option<&[String]>,
    k: usize,
    rejections: bool,
) -> Result<CandidatesAnswer> {
    let ids = match targets {
        Some([]) => return Err(Error::BadRequest("targets must not be empty".into())),
        Some(targets) => Some(
            targets
                .iter()
                .map(|key| store.resource(key).map(|resource| resource.id))
                .collect::<Result<Vec<u32>>>()?,
        ),
        None => None,
    };
    ranked(store, prints, query_duration, k, ids.as_deref(), rejections)
}

/// `candidates` scored against `targets` only (TARGETED-CANDIDATES): a pair check of a probe
/// against references the caller already suspects. Each target's row is the row an unbounded
/// `candidates` gives it, field for field; targets the probe does not match are absent. Only the
/// targets' shards are gathered and voted, so the cost follows the targets, not the store.
pub fn candidates_among(
    store: &Store,
    prints: &[Fingerprint],
    query_duration: Option<f64>,
    targets: &[String],
    k: usize,
) -> Result<Vec<Candidate>> {
    Ok(candidates_answer(store, prints, query_duration, Some(targets), k, false)?.candidates)
}

fn ranked(
    store: &Store,
    prints: &[Fingerprint],
    query_duration: Option<f64>,
    k: usize,
    targets: Option<&[u32]>,
    rejections: bool,
) -> Result<CandidatesAnswer> {
    if prints.is_empty() {
        return Err(Error::BadRequest("probe prints must not be empty".into()));
    }
    if k == 0 {
        return Err(Error::BadRequest("k must be greater than zero".into()));
    }
    let t_min = prints.iter().map(|print| print.t).min().expect("nonempty");
    let t_max = prints.iter().map(|print| print.t).max().expect("nonempty");
    let query_duration = query_duration.unwrap_or(f64::from(t_max - t_min + 1) * TIME_BIN_SECONDS);
    if !query_duration.is_finite() || query_duration <= 0.0 {
        return Err(Error::BadRequest("query duration must be positive".into()));
    }

    let region_bins = (REGION_SECONDS / TIME_BIN_SECONDS) as u32;
    let mut regions = BTreeMap::<u32, Vec<Fingerprint>>::new();
    for &print in prints {
        regions
            .entry((print.t - t_min) / region_bins)
            .or_default()
            .push(print);
    }
    let regions: Vec<Vec<Fingerprint>> = regions.into_values().collect();
    let probe = ProbeSummary {
        prints: prints.len(),
        duration_seconds: query_duration,
        regions: regions.len(),
        regions_skipped: regions.iter().filter(|prints| prints.len() < 2).count(),
    };
    let hashes: Vec<u64> = regions.iter().flatten().map(|print| print.hash).collect();
    // A target-only table keeps the store-wide presence of every hash, which orders the voter's
    // hits (Panako's hash-map capacity), so the targets' rows are unchanged.
    let table = match targets {
        Some(ids) => store.lookup_table_among(&hashes, ids)?,
        None => store.lookup_table(&hashes)?,
    };
    let matcher = Matcher::new(store);
    let all = store.resources().len().max(1);
    let ask = Ask {
        k: all,
        evidence: true,
        multi_line: true,
        rejections,
    };
    let voted: Vec<Result<([f64; 2], Voted)>> = regions
        .par_iter()
        .filter(|prints| prints.len() >= 2)
        .map(|prints| {
            Ok((
                region_extent(prints),
                matcher.ask(prints, ask, None, Some(&table))?,
            ))
        })
        .collect();
    let voted = voted.into_iter().collect::<Result<Vec<_>>>()?;

    let mut by_key = BTreeMap::<String, Vec<MatchRow>>::new();
    for (_, region) in &voted {
        for row in &region.rows {
            by_key
                .entry(row.ref_key.clone())
                .or_default()
                .push(row.clone());
        }
    }
    let rejections = if rejections {
        Some(report(store, voted, |_| true)?)
    } else {
        None
    };
    let mut found = Vec::with_capacity(by_key.len());
    for (ref_key, mut lines) in by_key {
        lines.sort_by(|a, b| {
            a.q_start
                .total_cmp(&b.q_start)
                .then_with(|| a.ref_start.total_cmp(&b.ref_start))
                .then_with(|| b.score.cmp(&a.score))
        });
        // Duration metadata can be wrong (Panako's cached-store constant); a reference lasts at
        // least until its last stored print.
        let resource = store.resource(&ref_key)?;
        let reference_duration = resource
            .duration
            .max(crate::config::bins_to_seconds(resource.t_max));
        let query_matched_seconds =
            union_seconds(lines.iter().map(|line| (line.q_start, line.q_stop)));
        let reference_matched_seconds =
            union_seconds(lines.iter().map(|line| (line.ref_start, line.ref_stop)));
        let support: Vec<(usize, SupportSpan)> = lines
            .iter()
            .enumerate()
            .flat_map(|(index, line)| {
                let hits = line.evidence.as_ref().map_or(&[][..], |e| &e.hits[..]);
                support_from_hits(hits)
                    .into_iter()
                    .map(move |span| (index, span))
            })
            .collect();
        let query_supported_seconds =
            union_seconds(support.iter().map(|(_, span)| (span.a_start, span.a_stop)));
        let reference_supported_seconds =
            union_seconds(support.iter().map(|(_, span)| (span.b_start, span.b_stop)));
        let query_coverage = (query_matched_seconds / query_duration).min(1.0);
        let reference_coverage = fraction(reference_matched_seconds, reference_duration);
        let query_supported_coverage = (query_supported_seconds / query_duration).min(1.0);
        let reference_supported_coverage =
            fraction(reference_supported_seconds, reference_duration);
        let best = lines
            .iter()
            .max_by(|a, b| {
                a.score
                    .cmp(&b.score)
                    .then_with(|| b.q_start.total_cmp(&a.q_start))
            })
            .expect("a reference has at least one line");
        let relation = match (
            query_supported_coverage >= COVERED_FRACTION,
            reference_supported_coverage >= COVERED_FRACTION,
        ) {
            (true, true) => Relation::Full,
            (true, false) => Relation::QueryWithinReference,
            (false, true) => Relation::ReferenceWithinQuery,
            (false, false) => Relation::Partial,
        };
        let range = |value: fn(&MatchRow) -> f64| {
            lines
                .iter()
                .map(value)
                .fold([f64::INFINITY, f64::NEG_INFINITY], |[lo, hi], v| {
                    [lo.min(v), hi.max(v)]
                })
        };
        let time_factor_range = range(|line| line.time_factor);
        let pitch_factor_range = range(|line| line.pitch_factor);
        let mut support: Vec<CandidateSupport> = support
            .into_iter()
            .map(|(line, span)| CandidateSupport {
                line,
                q_start: span.a_start,
                q_stop: span.a_stop,
                ref_start: span.b_start,
                ref_stop: span.b_stop,
                hits: span.hits,
            })
            .collect();
        support.sort_by(|a, b| {
            a.q_start
                .total_cmp(&b.q_start)
                .then_with(|| a.ref_start.total_cmp(&b.ref_start))
                .then_with(|| a.line.cmp(&b.line))
        });
        found.push(Candidate {
            matched_hits: lines.iter().map(|line| line.score).sum(),
            offset_seconds: best.ref_start - best.q_start,
            time_factor: best.time_factor,
            pitch_factor: best.pitch_factor,
            time_factor_range,
            pitch_factor_range,
            lines: lines
                .iter()
                .map(|line| CandidateLine {
                    q_start: line.q_start,
                    q_stop: line.q_stop,
                    ref_start: line.ref_start,
                    ref_stop: line.ref_stop,
                    score: line.score,
                    time_factor: line.time_factor,
                    pitch_factor: line.pitch_factor,
                    sec_with_match: line.sec_with_match,
                })
                .collect(),
            support,
            ref_key,
            query_matched_seconds,
            reference_matched_seconds,
            query_coverage,
            reference_coverage,
            query_supported_seconds,
            reference_supported_seconds,
            query_supported_coverage,
            reference_supported_coverage,
            relation,
        });
    }
    found.sort_by(|a, b| {
        b.matched_hits
            .cmp(&a.matched_hits)
            .then_with(|| a.ref_key.cmp(&b.ref_key))
    });
    let total_before_k = found.len();
    found.truncate(k);
    Ok(CandidatesAnswer {
        candidates: found,
        total_before_k,
        probe,
        rejections,
    })
}

/// Cut a probe to `[start, stop)` seconds of its own clock. Returns the prints inside and the
/// probe duration to measure coverage against: the window's length, else `whole_duration`.
pub fn probe_window(
    prints: Vec<Fingerprint>,
    window: Option<(f64, f64)>,
    whole_duration: Option<f64>,
) -> Result<(Vec<Fingerprint>, Option<f64>)> {
    let Some((start, stop)) = window else {
        return Ok((prints, whole_duration));
    };
    if !start.is_finite() || !stop.is_finite() || start < 0.0 || start >= stop {
        return Err(Error::BadRequest(
            "window must contain finite, non-negative increasing seconds".into(),
        ));
    }
    let from = crate::config::seconds_to_bin(start).unwrap_or(0);
    let to = crate::config::seconds_to_bin(stop).unwrap_or(u32::MAX);
    let inside: Vec<_> = prints
        .into_iter()
        .filter(|print| print.t >= from && print.t < to)
        .collect();
    if inside.is_empty() {
        return Err(Error::BadRequest("window contains no fingerprints".into()));
    }
    Ok((inside, Some(stop - start)))
}

fn fraction(seconds: f64, duration: f64) -> f64 {
    if duration > 0.0 {
        (seconds / duration).min(1.0)
    } else {
        0.0
    }
}

/// Total length of the union of `[start, stop]` intervals.
fn union_seconds(intervals: impl Iterator<Item = (f64, f64)>) -> f64 {
    let mut intervals: Vec<_> = intervals.collect();
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut total = 0.0;
    let mut current: Option<(f64, f64)> = None;
    for (start, stop) in intervals {
        match current {
            Some((_, end)) if start <= end => {
                current = current.map(|(s, e)| (s, e.max(stop)));
            }
            _ => {
                if let Some((s, e)) = current {
                    total += e - s;
                }
                current = Some((start, stop));
            }
        }
    }
    if let Some((s, e)) = current {
        total += e - s;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn union_merges_overlaps_and_keeps_gaps() {
        let total = union_seconds([(0.0, 10.0), (5.0, 12.0), (20.0, 25.0)].into_iter());
        assert!((total - 17.0).abs() < 1e-9);
        assert_eq!(union_seconds(std::iter::empty()), 0.0);
    }
}
