use sha2::{Digest, Sha256};

pub const SAMPLE_RATE: u32 = 16_000;
pub const TIME_RESOLUTION: u32 = 128;
pub const TIME_BIN_SECONDS: f64 = TIME_RESOLUTION as f64 / SAMPLE_RATE as f64;
pub const TIMESTAMP_LATENCY_SAMPLES: u32 = 12_464;
pub const TIMESTAMP_LATENCY_SECONDS: f64 = TIMESTAMP_LATENCY_SAMPLES as f64 / SAMPLE_RATE as f64;
pub const MIN_FREQUENCY_HZ: f64 = 110.0;
pub const MAX_FREQUENCY_HZ: f64 = 7_040.0;
pub const REFERENCE_FREQUENCY_HZ: f64 = 440.0;
pub const BANDS_PER_OCTAVE: f64 = 85.0;
pub const QUERY_RANGE: u64 = 2;
pub const MIN_HITS_UNFILTERED: usize = 10;
pub const MIN_HITS_FILTERED_EXCLUSIVE: usize = 5;
pub const MIN_MATCH_DURATION_SECONDS: f64 = 5.0;
pub const MIN_SECONDS_WITH_MATCH: f64 = 0.2;
pub const MIN_TIME_FACTOR: f64 = 0.8;
pub const MAX_TIME_FACTOR: f64 = 1.2;
pub const MIN_FREQUENCY_FACTOR: f64 = 0.8;
pub const MAX_FREQUENCY_FACTOR: f64 = 1.2;
pub const HIT_PART_MAX_SIZE: usize = 250;
pub const HIT_PART_DIVIDER: usize = 5;
pub const MAX_HASH: u64 = (1_u64 << 34) - 1;
pub const MAX_FREQUENCY_BIN: u16 = 512;

const IDENTITY: &str = concat!(
    "panako-v0;sr=16000;step=128;latency=12464;freq=110:7040:440;bpo=85;",
    "filters=103:25;fp-time=2:33;fp-freq=1:128;query-range=2;",
    "hits=10:5;duration=5;coverage=.2;time-factor=.8:1.2;freq-factor=.8:1.2"
);

/// Query-time gates. Extraction identity (`config_id`) never changes; a query profile
/// may loosen these via `RESIDENT_QUERY_PROFILE="min_dur=2,min_hits=6,min_filtered=4"`.
/// `residual_tolerance=N` (off by default) changes multiline peeling: see the field.
#[derive(Clone, Copy, Debug)]
pub struct QueryProfile {
    pub min_hits_unfiltered: usize,
    pub min_hits_filtered_exclusive: usize,
    pub min_match_duration_seconds: f64,
    /// Multiline only. After a line is accepted, also drop from the residual every hit within
    /// this many time bins of that line (anywhere in the region), not just the line's own
    /// filtered hits (±QUERY_RANGE). A line at another speed crossing a strong match then cannot
    /// score on the strong match's near-line hits (the "voter echo"). `None` keeps exact removal.
    pub residual_tolerance_bins: Option<u32>,
}

pub static QUERY_PROFILE: std::sync::LazyLock<QueryProfile> = std::sync::LazyLock::new(|| {
    let mut p = QueryProfile {
        min_hits_unfiltered: MIN_HITS_UNFILTERED,
        min_hits_filtered_exclusive: MIN_HITS_FILTERED_EXCLUSIVE,
        min_match_duration_seconds: MIN_MATCH_DURATION_SECONDS,
        residual_tolerance_bins: None,
    };
    if let Ok(spec) = std::env::var("RESIDENT_QUERY_PROFILE") {
        for kv in spec.split(',').filter(|s| !s.is_empty()) {
            let (k, v) = kv
                .split_once('=')
                .expect("RESIDENT_QUERY_PROFILE: key=value");
            match k {
                "min_dur" => p.min_match_duration_seconds = v.parse().expect("min_dur"),
                "min_hits" => p.min_hits_unfiltered = v.parse().expect("min_hits"),
                "min_filtered" => p.min_hits_filtered_exclusive = v.parse().expect("min_filtered"),
                "residual_tolerance" => {
                    p.residual_tolerance_bins = Some(v.parse().expect("residual_tolerance"));
                }
                other => panic!("RESIDENT_QUERY_PROFILE: unknown key {other}"),
            }
        }
    }
    p
});

/// Every query-time gate value in effect for this process, as numbers, with where they came from.
/// Stamped on every answer: two answers are comparable only if their profiles are equal, and
/// `RESIDENT_QUERY_PROFILE` (read once per process) is otherwise invisible in the output.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EffectiveProfile {
    /// `"default"` (the pinned Panako values) or `"env"` (`RESIDENT_QUERY_PROFILE` was set).
    pub source: String,
    /// The variable's raw value when `source` is `"env"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// True when any gate differs from the pinned default (looser or tighter).
    pub overridden: bool,
    pub min_hits_unfiltered: usize,
    /// A line needs MORE than this many filtered hits.
    pub min_hits_filtered_exclusive: usize,
    pub min_match_duration_seconds: f64,
    pub min_sec_with_match: f64,
    pub time_factor: [f64; 2],
    pub pitch_factor: [f64; 2],
    /// ±hash scan and line residual bound, in hash units and time bins.
    pub query_range: u64,
    pub hit_part_max_size: usize,
    pub hit_part_divider: usize,
    /// Multiline residual tolerance in time bins; null = exact removal (the default).
    pub residual_tolerance_bins: Option<u32>,
}

pub fn effective_profile() -> EffectiveProfile {
    let profile = *QUERY_PROFILE;
    let env = std::env::var("RESIDENT_QUERY_PROFILE").ok();
    EffectiveProfile {
        source: if env.is_some() { "env" } else { "default" }.to_owned(),
        env,
        overridden: profile.min_hits_unfiltered != MIN_HITS_UNFILTERED
            || profile.min_hits_filtered_exclusive != MIN_HITS_FILTERED_EXCLUSIVE
            || profile.min_match_duration_seconds != MIN_MATCH_DURATION_SECONDS
            || profile.residual_tolerance_bins.is_some(),
        min_hits_unfiltered: profile.min_hits_unfiltered,
        min_hits_filtered_exclusive: profile.min_hits_filtered_exclusive,
        min_match_duration_seconds: profile.min_match_duration_seconds,
        min_sec_with_match: MIN_SECONDS_WITH_MATCH,
        time_factor: [MIN_TIME_FACTOR, MAX_TIME_FACTOR],
        pitch_factor: [MIN_FREQUENCY_FACTOR, MAX_FREQUENCY_FACTOR],
        query_range: QUERY_RANGE,
        hit_part_max_size: HIT_PART_MAX_SIZE,
        hit_part_divider: HIT_PART_DIVIDER,
        residual_tolerance_bins: profile.residual_tolerance_bins,
    }
}

pub fn config_id() -> String {
    hex::encode(Sha256::digest(IDENTITY.as_bytes()))
}

pub fn bins_to_seconds(t: u32) -> f64 {
    f64::from(t) * TIME_BIN_SECONDS + TIMESTAMP_LATENCY_SECONDS
}

pub fn seconds_to_bin(seconds: f64) -> Option<u32> {
    if !seconds.is_finite() || seconds < TIMESTAMP_LATENCY_SECONDS {
        return None;
    }
    let bin = ((seconds - TIMESTAMP_LATENCY_SECONDS) / TIME_BIN_SECONDS).ceil();
    (bin <= f64::from(u32::MAX)).then_some(bin as u32)
}

pub fn bin_to_hz(f: u16) -> f64 {
    MIN_FREQUENCY_HZ * 2_f64.powf(f64::from(f) / BANDS_PER_OCTAVE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_time_grid_has_measured_latency() {
        assert!((bins_to_seconds(12) - 0.875).abs() < 1e-12);
        assert_eq!(seconds_to_bin(0.875), Some(12));
    }

    #[test]
    fn reference_frequency_is_on_expected_bin() {
        assert!((bin_to_hz(170) - REFERENCE_FREQUENCY_HZ).abs() < 1e-9);
    }
}
