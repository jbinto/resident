# ARCHITECTURE — current implementation

Resident is a Rust 2024 workspace:

- `core/` (`resident-core`) owns fingerprint/config types, typed errors, dump parsing, storage,
  matching, and extraction.
- `resident/` is the CLI and JSON-lines process edge. It may use `anyhow`; core does not.

The pinned Panako-compatible configuration lives in `core/src/config.rs`. Time is stored as
integer transform bins and converted to seconds only at an API edge. Fingerprints are the
plain fact tuple `(hash: u64, t: u32, f: u16)`; Panako resource ids are import metadata, not
engine identity.

## Code map

| module | responsibility |
|---|---|
| `core/src/config.rs`, `fingerprint.rs`, `dump.rs` | pinned domain, conversions, dump grammar |
| `core/src/store.rs`, `mmap_view.rs` | generations, shards, forward/inverted access |
| `core/src/matcher.rs`, `span.rs` | oracle voter, evidence, one/cross-store questions |
| `core/src/passage.rs` | directional passage identity, support spans, geometry stitching |
| `core/src/extract.rs` | bounded native audio analysis and ordered print emission |
| `resident/src/daemon.rs` | concurrent typed JSON-lines process edge |
| `resident/src/durations.rs` | authoritative duration validation and metadata publication |
| `resident/src/refingerprint.rs` | resumable parallel corpus dump production |
| `resident/src/ab_compare.rs` | cutover agreement reports and evidence |
| `resident/src/verify.rs`, `extract_verify.rs` | fixture acceptance commands |

## Store

A store root contains `CURRENT`, immutable JSON generation manifests in `generations/`,
immutable binary files in `shards/`, and the writers' `LOCK`. `CURRENT` is replaced atomically only after every shard
and the new manifest have been synced. Readers retain their mappings when a later generation
is published.

Resources are assigned deterministically across 64 shards. Each little-endian shard has a
fixed header followed by three directly mapped regions:

1. forward postings sorted by `(resource, time, hash, frequency)`;
2. a distinct-hash index of `(hash, hit start, hit count)`;
3. compact inverted hits sorted by `(hash, resource, time, frequency)`.

The forward range for each resource is recorded in the manifest. A hash lookup binary-searches
each shard index and reads only matching hit ranges. The fixture generation is 168 MiB for
3,208,323 postings, which projects to about 21 GiB at production count.

A pair-restricted match materializes hits only from the target resource's key-selected shard,
filtering other resources that share it. It also probes the 64 hash indexes for global range
presence: Panako-compatible iteration order depends on the global matching-hash count even though
unrelated hits never enter the target voter. Unrestricted fan-out materializes all matching hits.
Both paths therefore feed the same ordered target hits to the voter.
`candidates` with `targets` (TARGETED-CANDIDATES) does the same for a set of targets in one batched
walk: it gathers only the targets' shards, keeps their resources' hits in `lookup_table` order, and
asks the other shards only whether the hashes not yet seen occur there (in a dense store almost
none are left after the targets' shards). Each target's row equals its row in an unbounded answer.

### RAM index (opt-in)

`daemon --ram-index` builds `core/src/ram_index.rs` at open and after every daemon write: the live
inverted postings of every segment, held in process memory and partitioned by hash rather than by
resource. A 34-bit hash names one of 64 partitions (top 6 bits) and one of 2^20 buckets in it (next
20 bits); each posting is one sorted `u64` key `suffix:8 | shard:6 | rank:16 | t:24 | f:10`, where
`rank` orders resource ids within their shard. A ±2 lookup reads one bucket (rarely two) instead of
binary-searching 64 shard indexes, and touches no mapped page, so the minor faults of a cold
mapping go away. It returns the mapped lookup's hits in the mapped order (shard-major, then hash,
resource, time, frequency), so every caller's answers are unchanged (the targets-only table included); a test holds them equal across
segments and tombstones. Cost: 8 bytes a posting plus 256 MiB of bucket offsets, and about 0.5
core-seconds per 23.5 million postings to build. Postings that do not fit the key (over 65,536
resources in one shard, t at or past 2^24 bins, f past 1,023) fail the open with `unsupported`
instead of falling back. Forward postings stay mapped.

`core/src/mmap_view.rs` is the sole unsafe-code exception. Its invariant is that published
shard paths are immutable and the backing file remains open for the mapping's lifetime.

Ingest compares canonical per-resource content hashes. Identical resources are no-ops;
replacement and retirement reconstruct and rewrite only affected shards, reusing every other
content-addressed shard. The current and immediately previous manifest are retained, and
unreferenced derived shards are removed after publication. Existing mappings remain valid on
the Linux deployment target even when an old path is unlinked.

Every whole-store build goes through one shard-by-shard path: resources are sorted by key and
numbered, then each shard's prints are requested only when that shard is written and dropped
after it. `merge` uses it with the input stores' forward postings as the source, and a first CLI
ingest of a dump directory (`build_from_dump_dir`) uses the print files, decoded in parallel per
shard. A resource always
lives in its key-selected shard, so output shard N is written from the inputs' shard N alone. Peak
memory is about one shard of postings, and the result is byte-identical to a build of the union.

### Segments (appends and tombstones)

A store may be a list of segments (manifest version 2). A segment is one immutable set of 64
key-sharded shard files in the layout above, plus tombstones: `(resource id, shard, postings)`
entries whose postings in that segment no longer count. A version-1 manifest is the one-segment,
no-tombstone case and is what every whole-store build still writes.
`core/src/store/segments.rs` holds the writers:

- `append` writes only the incoming resources, as a new segment. New keys take the next ids; a
  replaced key keeps its id, its old copy is tombstoned and the new one goes in the new segment. No
  existing shard is rewritten, so a nightly batch costs its own postings, not the touched shards.
- `tombstone` retires keys by adding tombstones; nothing is rewritten.
- `compact` merges segments shard by shard (peak memory about one shard of theirs), keeping ids and
  dropping tombstoned postings; shard files whose content already exists are reused, not rewritten.
  Due merges run after an append or tombstone unless deferred: a segment at least half dead is
  rewritten alone, and four segments in one size tier (tiers are ×4 apart from 2^20 live postings)
  merge into one. `compact --all` merges everything into a version-1 store.

The invariant: a segmented store answers exactly as the store a full compaction would write, and
that store is the one in-place `ingest`/`retire` would have written (same ids, shard bytes, manifest
and generation). Reads keep it by restoring one-store order: a shard's hits for a hash range are
gathered from every segment, tombstoned resources dropped, and sorted back into
`(hash, resource, time, frequency)`, the order one shard holds, so the voter sees the same hit
sequence and `has_match` sees the same global population. A segment with no tombstones in a shard
pays nothing for them; one segment without tombstones takes the old path unchanged.

Every writer (ingest, retire, append, tombstone, compact, set-durations, rehash-identities) holds an
exclusive OS lock on `<root>/LOCK`, so a second writer is refused rather than racing for ids; the
lock dies with its process. Publication order is: shard files written to a temp name, synced and
renamed; `shards/` synced; manifest written to a temp name, synced, renamed, `generations/` synced;
`CURRENT` swapped and the root synced; then unreferenced files collected (the previous generation
is kept). A writer stopped between any two steps leaves the last published generation intact, and
the next writer overwrites the dead one's temp files. A reader that opens while a writer publishes
twice can find files collected under it; `Store::open` then sees `CURRENT` moved and retries. An
open store maps its files, so a daemon request pinned to a generation finishes on it even after
the files are unlinked.

Legacy manifests may contain duration-coupled endpoint hashes. `rehash-identities` scans each
resource's forward postings, publishes a manifest marked `prints-v1`, and reuses every shard byte.
Once marked, passage output can read the manifest hash directly; unmarked stores compute the same
prints-only identity from forward postings for compatibility. Duration correction is a separate
metadata operation and changes the store generation, never the endpoint fingerprint identity.
`set-durations` performs that metadata publication only after a complete, expected-generation-pinned
JSONL map passes extent plausibility checks. It edits cloned manifest durations, reuses every shard,
atomically publishes, reopens, and compares all immutable resource facts as a postcondition.

## Matching

`core/src/matcher.rs` performs a ±2 hash lookup, groups hits by resource, fits Panako's
dominant offset line, applies factor/residual/duration/coverage gates, and returns stable
score-descending rows. An unrestricted question batches its lookups (`Store::lookup_table`)
and borrows the hit lists; a counting pass then sizes each resource and drops those under the
unfiltered gate before any hit is copied, and a placing pass writes the survivors' hits into one
contiguous buffer, in the order the reference path appended them. Each resource's hits are stably
sorted by probe time once; voting runs in parallel chunks over those slices, and the multiline
loop copies a resource's hits only after it finds a line. `core/src/matcher_reference.rs` keeps the
previous straightforward path as a test oracle; tests require byte-identical rows on crowded and
fixture stores. Evidence retains filtered hits, leading offset bins, and per-second density only
when requested.

`Matcher::ask` returns a question's whole answer (`Voted`): the rows, the count before the `k` cut,
and, only when asked, a `Rejection` per touched resource whose vote ended without a line: the first
gate it failed and every value the voter had measured by then. The voter already computes those
values; the counting pass records resources under the unfiltered gate only when asked, so the
default path pays one branch per touched resource. `core/src/rejections.rs` folds per-region
records into the wire report (counts by gate, the strongest 100 listed).

The off-by-default `multi_line` mode applies that unchanged voter repeatedly to each resource.
Hits accepted by one line are removed by exact evidence identity; the residual cloud is voted
again until it cannot pass or the applicable limit has survived. All surviving rows are
ranked by score, so one reference may appear at multiple offsets. The default `match`, `span`,
and `crosscheck` paths do not enter this loop.

A matcher may skip named resources (crosscheck `skip_self`, discover's self key and exclusions).
Their hits are dropped before voting, after the global-presence test, so the matching-hash
population, and with it every other resource's hit order and answer, is unchanged.

Compatibility-specific behavior—duplicate probe hashes, Java float arithmetic, and Java
`HashMap` tie iteration—is contained in this module. Store ordering and public result ordering
remain deterministic and independent of those quirks.

## Store-to-store queries

`span` and `crosscheck` read A from the forward order and divide long ranges into independent
30-second evidence regions. Their core entry points take separate A and B stores, reject
different config identities, read probe regions only from A, and resolve targets only in B.
The original one-store functions are wrappers passing the same snapshot twice.

Each region uses the same voter; no adjacent results are merged. With `multi_line` absent or
false, one dominant result per reference and region preserves the original behavior. The
opt-in path peels the region's residual cloud and emits its lines score-ranked inside that
chronological region. `crosscheck` queries all targets once per region, in parallel, then
groups segments by reference; `k` still limits final references, not regional lines. A full
7,500-second fixture resource crosschecks the 3.2M-posting store in about 0.5 seconds on the
development Mac. CLI `--b-store` and daemon `"b_store"` open an immutable target generation
for the request; absence keeps the original attached-store behavior.

## Passage observations

`core/src/passage.rs` is an additive higher-level evidence lane over the unchanged multiline voter.
`passages` answers one A→B pair; `discover` exhaustively fans A out over a target snapshot rather
than applying `crosscheck`'s ranking limit. Both retain store generations and endpoint content
hashes so a consumer can bank immutable observations and supersede them after audio or algorithm
changes without re-extracting fingerprints.

The `passage-v3` question geometry uses 12-second regions every
8 seconds, anchored at zero. Compatibility `span`/`crosscheck` retain their original non-overlapping
30-second regions. Passage construction deduplicates exact filtered hits repeated by overlapping
regions, then turns them into evidence-dense support runs. A run breaks when either clock goes more
than 1.5 seconds without another filtered hit.
Region-local lines join one alignment track only when both clocks move forward. The ordinary rule
allows an envelope gap of at most 20 seconds, endpoint-offset change of at most 2 seconds, and
time/pitch-factor changes of at most 0.03. A locked continuation may bridge a 30-second hole only
when offset changes by at most 0.5 seconds and both factors by at most 0.01. Those constants define
`passage-v3`; changing one requires a new profile. A stitched
envelope may contain a hole, but that hole remains visible between support entries and is never
reported as matched audio.

Passages are then partitioned into top-level questions and preserved alternate alignments. A
candidate whose query envelope is at least 80% contained by a passage with at least four times its
matched hits becomes that passage's alternate. Strong competing layers, partial overlaps, and
non-contained alignments stay top-level. A near-total, zero-offset, unit-factor diagonal is marked as
a `same_audio_candidate`; it is not automatically excluded because signal evidence cannot distinguish
an encoding revision from an intentional full rebroadcast.

The result is deliberately directional and non-exclusive. It proves that the matched corpus audio
is present at the reported support; it neither treats missing reverse evidence as a rejection nor
claims that another simultaneous component is absent. Corpus-global recurrence classes, names,
human decisions, and typed timeline containment stay outside resident.

Passage endpoint hashes cover canonical stored fingerprints only. Duration is separately mutable
resource metadata: Panako's cached-store path can overwrite it with a constant, and correcting that
fact must not change passage identity.

## Process edge

`resident daemon --store PATH [--workers N] [--ram-index]` reads one JSON request per stdin line. N plain request
threads (default: one per Rayon thread) execute requests concurrently, each handing its parallel
work to the global Rayon pool; a bounded queue of N lines sits between stdin and them, so a caller
that floods stdin is held back rather than buffered. Requests are never Rayon tasks themselves: a
Rayon worker blocked in one request's parallel loop would steal the next request and nest it on
the same stack (a flood of crosschecks overflowed it). It can still steal another in-flight
request's parallel work, so nesting is bounded by N, not by the backlog. A mutex writes each complete JSON response
as one stdout line. Readers
clone an `Arc<Store>` snapshot under a short lock and do not hold the lock while matching.
Generation writers are serialized, publish a new store, then replace the shared `Arc`; older
requests finish on their prior mappings. Malformed input and unknown verbs produce typed wire
errors without stopping the process. Logs, when added, use stderr only.

## Extraction

`core/src/extract.rs` shells out to ffmpeg only for the pinned mono 16 kHz signed-PCM decode
front. Decoded PCM is streamed into an auto-deleting disk spool, then read through fixed
196,608-sample cores with 12,469 samples of analysis context on either side. The transform
itself is safe Rust and depends on `rustfft`, not Gaborator or JNI. One zero-padded forward
spectrum per core is shared across 510 parallel analysis bands. Each band applies Gaborator
v1's truncated Gaussian response, performs an inverse FFT, and samples on the reference
power-of-two coefficient cadence before the wrapper-compatible 128-sample pooling.
FFT plans are cached process-wide; transform scratch is retained per Rayon worker and zeroed
before reuse. Concurrent extraction requests share immutable plans but never scratch memory.

The event stage intentionally preserves two observable JGaborator/Panako behaviors: the
225-frame circular-buffer delay (analysis support is 12,469 samples for scheduling) and a
max filter constructed for 4096 values but fed a 510-band row. The latter's zero tail and
deque update order are isolated in `lemire_vertical_max_row`; the horizontal pass consumes these
vertical maxima exactly as Panako does. This compatibility sequence is covered by fixture
validation rather than “corrected.” Triplet selection and 34-bit hash packing then follow
Panako directly. The event detector retains 25 frames and the triplet packer retains the
66-frame lookahead needed to finish one first point. Fingerprints are emitted through a sink
in canonical order, so auxiliary RAM is independent of input and output duration; callers
that need one JSON array still choose to collect the result.

`validate-stream` compares the bounded path with whole-file decode byte-for-byte across all
22 real windows. It also stitches three fixture windows into 36 seconds so the gate crosses
an internal core boundary and proves overlap plus final-window flush behavior.

## Batch re-fingerprinting

`resident refingerprint` reads a strict JSONL manifest and assigns each line its stable dump
resource id. A manifest SHA-256 marker binds an output directory to those exact bytes.
Extraction uses a Rayon pool capped by `--jobs`; each worker calls the bounded streaming
extractor and writes prints directly to an id-specific `.tdb.partial`.

The print file is synced and renamed first. Its four-line metadata file is synced and renamed
last, making metadata the completion marker. Resume validates id, key, print grammar, and
declared count before skipping a resource; an orphan partial or print file is overwritten.
Decode failures remain incomplete, are retried on restart, and are written in manifest order
to an atomically replaced `failures.jsonl`. Progress is one stderr line per configured number
of resources; the machine-readable exit summary is one JSON object on stdout.

## Store agreement

`resident ab-compare` opens and identifies two immutable store generations, then replays
either external `.tdb` probes or named store-resource windows against each independently.
One side's unknown source key is a reported question divergence; malformed probes and store
integrity errors abort the run.

For every reference row, the report records presence, query/reference span intersection-over-
union, both scores, and signed B-minus-A score delta. A question agrees when reference sets are
identical, both spans intersect for every row, and score deltas fit `--max-score-delta`
(zero by default). All questions remain in the pretty JSON report; a severity-ranked shortlist
puts missing rows and non-overlapping spans ahead of score drift. `--evidence NAME` reruns
that named question with both complete evidence-bearing row sets embedded.
