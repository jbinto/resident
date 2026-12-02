#![deny(unsafe_code)]

pub mod candidates;
pub mod config;
pub mod dump;
pub mod error;
pub mod extract;
pub mod fingerprint;
pub mod matcher;
mod mmap_view;
pub mod passage;
pub mod ram_index;
pub mod rejections;
pub mod span;
pub mod store;

pub use candidates::{
    COVERED_FRACTION, Candidate, CandidateLine, CandidateSupport, CandidatesAnswer, ProbeSummary,
    Relation, candidates, candidates_among, candidates_answer, probe_window,
};
pub use dump::{
    DumpResource, ResourceMeta, load_declared_prints, load_dump_dir, load_metadata, load_prints,
    scan_dump_dir,
};
pub use error::{Error, Result};
pub use extract::{
    Extraction, extract_audio, extract_audio_streaming, extract_audio_whole, extract_samples,
};
pub use fingerprint::Fingerprint;
pub use matcher::{Ask, DensityBin, Evidence, EvidenceHit, HistogramBin, MatchRow, Matcher, Voted};
pub use matcher::{Gate, LineFit, Rejection};
pub use passage::{
    PASSAGE_PROFILE, PairPassages, Passage, PassageAlternate, PassageDiscovery, PassageMatch,
    PassageQuality, PassageSnapshot, SameAudioCandidate, SupportSpan, discover_passages_between,
    passages_between,
};
pub use ram_index::RamIndexStats;
pub use rejections::{REJECTIONS_LISTED, RejectedVote, RejectionReport};
pub use span::{
    CrosscheckAnswer, CrosscheckMatch, Segment, SpanAnswer, crosscheck, crosscheck_answer,
    crosscheck_between, crosscheck_between_multiline, crosscheck_multiline, span, span_answer,
    span_between, span_between_multiline, span_multiline,
};
pub use store::{
    AppendStats, CompactStats, DurationPublishStats, DurationUpdate, IdentityRehashStats,
    IngestStats, LookupTable, ResourceInfo, RetireStats, Store, StoreStats, TombstoneStats,
};
