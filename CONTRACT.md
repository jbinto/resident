# CONTRACT — wire protocol v0

JSON-lines over stdin/stdout. One request object per line in; one response object per line out.
Responses may interleave across requests (concurrent execution) — `id` correlates. At most
`--workers` requests run at once (default: one per CPU thread); further lines wait unread on stdin,
so a caller may pipe any number of requests without the daemon buffering them. stderr is
for logs only (never protocol). A future unix-socket transport will reuse these shapes.

`--ram-index` holds the store's inverted index in memory (8 bytes a posting, built at open and
after each write the daemon publishes). Every answer is identical to the mapped daemon's; a store
whose postings do not fit the in-memory key fails at open with `unsupported`.

## Envelope

Request: `{"id": "<caller string>", "verb": "<verb>", ...params}`
Success: `{"id": "...", "ok": true, ...result}`
Error:   `{"id": "...", "ok": false, "error": {"kind": "<kind>", "message": "<human text>"}}`

Error kinds: `store_missing` · `store_version_mismatch` · `config_mismatch` · `bad_request` ·
`unsupported` · `internal`. A malformed line (unparseable JSON, missing id) gets an error with
`"id": null`. The process never exits on bad input; it exits on EOF of stdin or a fatal store
condition (after emitting an error).

## Stamp

Every query answer (`match`, `candidates`, `span`, `crosscheck`, `passages`, `discover`) also
carries `"stamp"`: what produced it, so two answers can be compared and a banked one rerun.

```
"stamp": {"engine": "resident", "version": "<semver>", "commit": "<git sha>|unknown",
  "dirty": bool,
  "store": {"path", "generation", "config_id", "resources", "postings"},
  "b_store": {...as store...} | null,
  "query_profile": {"source": "default"|"env", "env": "<RESIDENT_QUERY_PROFILE>"?,
    "overridden": bool, "min_hits_unfiltered": N, "min_hits_filtered_exclusive": N,
    "min_match_duration_seconds": s, "min_sec_with_match": f, "time_factor": [lo, hi],
    "pitch_factor": [lo, hi], "query_range": N, "hit_part_max_size": N, "hit_part_divider": N,
    "residual_tolerance_bins": N | null},
  "request": {"verb": "...", ...every parameter with its default filled in}}
```

`query_profile` gives the gate values in effect, not a name: `RESIDENT_QUERY_PROFILE` (read once per
process; keys `min_dur`, `min_hits`, `min_filtered`, `residual_tolerance`) loosens three of them or
changes multiline peeling, and such an answer is not comparable with a default one.
`residual_tolerance=N` (off by default) makes multiline peeling also drop every residual hit within
N time bins of an accepted line, not only that line's own filtered hits (±`query_range`), so a line
at another speed crossing a strong match cannot score on the strong match's near-line hits.
`request` echoes the bounds that say what an empty answer means (window, `k`, targets, exclusions,
flags); inline `prints` are counted as `inline_prints`, not echoed. `passages`/`discover` keep their
`snapshot` unchanged beside the stamp. `ping` also reports `commit`, `dirty` and `query_profile`.
The stamp is deterministic for one build, store generation and environment, so the determinism rule
below still holds; a different build or profile changes it on purpose.

The CLI keeps printing bare arrays for `candidates`, `span` and `crosscheck` (callers parse them).
`--envelope` on `candidates`, `span`, `crosscheck`, `passages` and `discover` prints the daemon's
result body instead, stamp included.

## Rejections (on request)

`match`, `candidates`, `span` and `crosscheck` take `"rejections": true` (CLI `--rejections`, with
`--envelope`). The answer then also carries why the references the probe touched gave no line:

```
"rejections": {"references_touched": N, "references_rejected": N,
  "by_gate": {"<gate>": N, ...}, "after_line_by_gate": {"<gate>": N, ...},
  "listed": [{"ref_key": "...", "region": [s, s], "gate": "<gate>", "raw_hits": N,
    "lines_before": N, "time_factor": f?, "pitch_factor": f?, "filtered_hits": N?,
    "q_start": s?, "q_stop": s?, "ref_start": s?, "ref_stop": s?, "sec_with_match": f?}, ...],
  "listed_cut": N}
```

Gates, in the voter's order: `min_hits_unfiltered` (fewer raw hits than the floor), `factor` (time or
pitch factor out of range), `min_hits_filtered`, `min_match_duration`, `reference_span` (the line's
hits span no reference time), `min_sec_with_match`, and `line_limit` (multiline stopped after `k`
lines: a cap, not a failed test). One record is kept per touched reference and probe region whose
vote ended without a line (`lines_before` 0, counted in `by_gate`) or without another line (the
multiline residual, `after_line_by_gate`). Each record carries every measurement the voter had made
when it stopped, so a near-miss is placed (a 4-second clip is `min_match_duration` with its probe and
reference seconds and factors). `region` is the probe region's first and last print. Counts cover
every record; `listed` holds the strongest 100 (most raw hits, then fewer lines before, then
resource) and `listed_cut` the rest, because a whole-store question touches thousands of references
with a few hits each. A crosscheck reports only its target set. Asking never changes the answer's
other fields; absent or false, nothing is added. `passages` and `discover` do not take the flag.

## Identity

Resources are keyed by **caller-supplied opaque strings** (`key`). The fixtures use corpus
paths as keys (from the dump metadata). Internal integer ids never appear on the wire.

## Time units

All times on the wire are **seconds** (f64), converted from internal time bins at the edge
(conversion spec: ENGINE-FACTS.md §time). Windows are `[start, stop)` seconds.

## Verbs

### ping
`{}` → `{"engine": "<name>", "version": "<semver>", "store": {"path": "...", "generation": "...",
"resources": N, "postings": N, "config_id": "..."} | null}`
Store block is null iff no store is attached (which is itself only legal for `ping`/`ingest`).

### match — jar-equivalent question: probe prints vs the whole store
```
{"prints": [[hash, t, f], ...] | "prints_path": "<path to .tdb>",
 "k": 10, "evidence": false, "multi_line": false}
```
→ `{"rows": [{"ref_key": "...", "q_start": s, "q_stop": s, "ref_start": s, "ref_stop": s,
"score": int, "time_factor": f, "pitch_factor": f, "sec_with_match": f, "evidence": {...}?},
...], "total_before_k": N}`
Rows sorted score-desc then ref_key; truncated to `k`; `total_before_k` is how many rows there were
before the cut (with `multi_line`, each reference also stops after `k` lines of its own, so the
count is of those). Semantics = ENGINE-FACTS §matcher.
No self-exclusion (callers do that), no merging, no score floor. `multi_line` is off by
default and preserves jar parity when absent/false. When true, accepted lines are removed from
each reference's residual hit cloud and the same voter is applied again; ranked secondary rows
may therefore repeat a `ref_key` at distinct offsets.

`evidence` (here and in `span`/`crosscheck`/`passages` segments) is
`{"hits": [{"q_t", "ref_t", "q_seconds", "ref_seconds", "original_hash", "matched_hash", "q_f",
"ref_f"}, ...], "offset_top": [{"bin", "count"}, ...] (top 10), "per_second": [{"second", "count"}, ...],
"fit": {"y1", "y2", "x1", "x2", "slope", "offset", "x1_q_f", "x1_ref_f"}}`. Hits are the line's
filtered hits with both frequency bins, so pitch can be read from every hit. `fit` is the voter's
line in time bins: modal offsets `y1`/`y2` of the first and last parts at probe times `x1`/`x2`,
`slope`, `offset` (`time_factor = 1/(1-slope)`), and the bins of the one hit at `x1` that the pitch
factor is read from.

### candidates — which references a probe contains, with coverage both ways
```
{"prints": [[hash, t, f], ...] | "prints_path": "<.tdb>" | "audio_path": "<file>",
 "window": [t0, t1] | null, "k": 5, "targets": ["key", ...] | null}
```
→ `{"candidates": [{"ref_key": "...", "matched_hits": N, "query_matched_seconds": s,
"reference_matched_seconds": s, "query_coverage": f, "reference_coverage": f,
"query_supported_seconds": s, "reference_supported_seconds": s,
"query_supported_coverage": f, "reference_supported_coverage": f, "offset_seconds": s, "time_factor": f, "pitch_factor": f,
"relation": "full" | "query_within_reference" | "reference_within_query" | "partial",
"lines": [{"q_start": s, "q_stop": s, "ref_start": s, "ref_stop": s, "score": int,
"time_factor": f, "pitch_factor": f, "sec_with_match": f}, ...],
"support": [{"line": i, "q_start": s, "q_stop": s, "ref_start": s, "ref_stop": s, "hits": N}, ...],
"time_factor_range": [f, f], "pitch_factor_range": [f, f]}, ...], "total_before_k": N,
"probe": {"prints": N, "duration_seconds": s, "regions": N, "regions_skipped": N}}`

`lines` are every accepted line behind the row (each region's multiline rows, ordered by probe
start, then reference start, then score), so a caller can say which probe seconds match which
reference seconds at what speed; the summary fields are computed from exactly these lines.
`support` lists the dense runs (the `*_supported_*` rule below) of each line on both clocks, by probe
start; `line` indexes `lines`. The factor ranges span every line; the summary's factors stay the
best line's. These fields are additive: every summary field is unchanged.

The probe is cut into 30-second regions on its own clock; each region runs the multiline voter
against the attached store, and lines are grouped by reference. Matched seconds are the union of
the lines' spans on each clock; coverage divides them by the probe duration (the window's length,
else the extracted audio's duration, else the prints' extent) and by the reference's duration
(never less than its last stored print). `offset_seconds`, `time_factor` and `pitch_factor` come
from the reference's highest-scoring line. Span coverage (`*_coverage`) is the union of the lines'
first-to-last-hit spans, so a sparse line can span much of a window. Supported coverage
(`*_supported_*`) counts only seconds inside dense runs of a line's hits (consecutive hits at most
1.5 s apart on both clocks: the passages' support rule), so a sparse line covers little.
`relation` says which sides reach 50% supported coverage: `full` (both), `query_within_reference`
(the probe is an excerpt), `reference_within_query` (the probe contains the reference), `partial`
(neither: an edit, a version, a sample, a short overlap, a vocal against its instrumental). It is
geometry, not a verdict on identity; naming stays with the caller. Rows sort by `matched_hits`,
then key, truncated to `k`; `total_before_k` counts the references before the cut. `probe` is the
probe as asked: its print count, the duration coverage divides by, and its 30-second regions, of
which `regions_skipped` held fewer than two prints and were not voted. With `audio_path`, the window is cut from the whole file's prints, so
the window keeps its analysis context. With `targets`, only those stored keys are scored (a pair
check): each target's row is exactly its row in an unbounded answer, targets the probe does not
match are absent, an unknown key is an error, and `k` still caps the rows. CLI: `resident
candidates --store S (--prints-path P | --audio A) [--start s --stop s] [--k N] [--target KEY ...]`.

### span — store-vs-store: A's stored prints over a window, against B
```
{"a_key": "...", "a_window": [t0, t1] | null, "b_key": "...",
 "b_store": "/optional/target/store", "evidence": false, "multi_line": false}
```
→ `{"segments": [{"a_start": s, "a_stop": s, "b_start": s, "b_stop": s, "score": int,
"time_factor": f, "pitch_factor": f, "evidence": {...}?}, ...]}`
Probe = A's stored prints in the window (forward order), matched against B only. `null` window
= all of A. The probe is divided into independent 30-second regions. Absent/false
`multi_line` emits the single Panako-compatible voter result from each region. When true, the
same residual peeling as `match` emits all accepted lines, ranked score-first within their
region; region order remains chronological and adjacent results are not merged.
When `b_store` is absent/null, both resources come from the daemon's attached store. When
present, A is still read from the attached store and B is read from that target store.
Both stores must have the same fingerprint config identity or the request fails with
`config_mismatch`.

### crosscheck — store-vs-store fan-out: A against many
```
{"a_key": "...", "a_window": [t0, t1] | null, "targets": "all" | ["key", ...],
 "b_store": "/optional/target/store", "k": 25, "evidence": false, "multi_line": false,
 "skip_self": false}
```
→ `{"matches": [{"ref_key": "...", "segments": [...as span...], "score_total": int}, ...],
"total_before_k": N}`
Internally batched/parallel; one request, one response. Sorted score_total-desc, truncated to
`k`; `total_before_k` counts the references before the cut. This verb is why the protocol is coarse: the N-way loop lives inside the engine, never as
N wire calls.
`b_store` has the same probe-A/target-B and config-identity semantics as `span`. Target
keys and `"all"` are resolved only in B. `multi_line` has the same per-region semantics as
`span`; `k` remains the final reference limit, while every accepted line contributes a
segment and to that reference's `score_total`.
`skip_self: true` (CLI `--skip-self`) never votes B's resource whose key equals `a_key`, when B
has one: a store checked against itself spends nothing on its own diagonal, and `k` counts only
other references. Every other reference's segments are identical to the unskipped answer, because
the skipped postings still count toward the global matching-hash population.

### passages — geometry-bearing evidence for one resource pair
```
{"a_key": "...", "a_window": [t0, t1] | null, "b_key": "...",
 "b_store": "/optional/target/store", "evidence": false}
```
→ `{"snapshot": {"profile":"passage-v3", "direction":"a_to_b", "config_id":"...",
"a_generation":"...", "b_generation":"...", "a_key":"...", "a_content_hash":"..."},
"b_key":"...", "b_content_hash":"...", "passages":[...], "alternates":[...],
"same_audio_candidate": {...} | absent}`

Each passage has a deterministic `passage_id`, first-to-last `a_envelope`/`b_envelope`, explicit
`support` spans on both clocks, and a `quality` vector. The vector reports peak line score,
deduplicated matched hits, supported seconds, coverage within the A envelope, largest unsupported A gap,
segment/support counts, factor ranges, and minimum `sec_with_match`. Envelopes do **not** claim
that holes matched; only `support` does. All observations are presence evidence and non-exclusive:
a passage saying B is present underneath A does not say that no overlay is present.
`support` splits when consecutive accepted hits are more than 1.5 seconds apart on either clock;
the resulting small, often 1.5–2.2-second gaps are evidence-density thresholding rather than
analysis-block seams, and consumers may visually de-emphasize them but must not fill them as matched
support because real masking or changed audio can produce the same shape.

Passage mode uses 12-second query regions on an 8-second hop,
anchored at zero. Overlapping regions may repeat exact hits; the quality count deduplicates them.
The engine always uses evidence-bearing multiline matching internally. `evidence:true` additionally
returns the accepted raw region `segments` for diagnosis; passage identity is unchanged by the flag.
The request remains directional—A was probed against B—and absence of B→A is not negative evidence.

`passages` contains the primary record-grained questions. If a line occupies at least 80% of its
query envelope inside a primary with at least four times as many matched hits, it is retained in
`alternates` with that primary's id instead of becoming another top-level question. This is
presentation dominance, not rejection: equal-strength concurrent lines and lines outside the
primary occupancy remain primary. Exact repeated hits from overlapping windows are deduplicated.

Ordinary lines stitch across at most 20 seconds with the documented factor/offset tolerances. A
tightly locked alignment (offset within 0.5 seconds and time/pitch factor changes within 0.01) may
bridge up to 30 seconds, preserving the hole between `support` spans. This represents one continuing
alignment with missing evidence, never matched audio inside the hole.

`same_audio_candidate` marks a primary passage only when it supports at least 90% of both resources'
fingerprint extents, starts and stops within 2 seconds at offset zero, and all time/pitch factor
extrema are within 0.005 of 1. It is proposal-grade: the same signal facts can describe duplicate
encodings or a deliberate full rebroadcast, so resident does not retire, merge, or exclude either
resource automatically.

### discover — exhaustive directional passage fan-out
```
{"a_key": "...", "a_window": [t0, t1] | null, "targets": "all" | ["key", ...],
 "exclude_keys": ["known-sibling-key", ...],
 "b_store": "/optional/target/store", "evidence": false}
```
→ `{"snapshot": {...as passages...}, "matches":[{"ref_key":"...",
"ref_content_hash":"...", "passages":[...], "alternates":[...],
"same_audio_candidate": {...} | absent, "matched_hits":N,
"supported_seconds":s}, ...]}`

Discovery applies no top-`k` truncation. Matches sort by supported seconds, then deduplicated hits
and key; the exact self key plus caller-supplied exclusions are omitted. They are never voted, and
every other match is identical to what it would be without them, as with crosscheck `skip_self`. The CLI spells a bounded
target set as repeated `--target KEY` and exclusions as repeated `--exclude-key KEY`. Resident
cannot prove that differently encoded fingerprints are one logical audio revision; it marks strong
same-audio candidates and the caller must exclude every sibling key it has already blessed.
Discovery is exhaustive only for the stated A→B
snapshot and target set.
A bounded request may name every key in the pinned B snapshot; resident imposes no smaller numeric
chunk limit, so hundreds of repeated CLI `--target KEY` flags are supported and job-side chunking is
only for checkpoint granularity.
A corpus job that needs the union of both directions must also schedule corpus→A probes; reverse
absence must never erase a surviving forward observation.

### ingest
`{"dump_dir": "<dir with *.tdb + *_meta_data.txt>"}` or
`{"resources": [{"key": "...", "prints_path": "...", "duration": s}, ...], "replace": false}`
→ `{"generation": "...", "resources_added": N, "postings_added": N}`
Identical-content re-ingest of a present key: no-op (reported). Different content without
`replace: true`: error `bad_request`.
CLI `resident ingest --dump-dir` into a root without a store builds shard by shard: it reads
each resource's prints only when its shard is written, so peak memory is about one shard of
postings, and the store is byte-identical to an in-memory build. Appends into an existing store
load the incoming batch whole; build a large batch as its own store and `merge` it instead.

### operator-only store merge

```
resident merge --out NEW_STORE --store A --store B [--store C ...]
```

Writes a new store at `NEW_STORE`, which must not already hold one, containing every resource of the
inputs. Keys must be unique across the inputs, or the request is `bad_request` and nothing is
published. The result is exactly the store that one `ingest` of the union into an empty root would
build: the same resource ids (key order), shard bytes, manifest and generation. So every query
answer is the union store's. Inputs are only read. Output:
`{"store": {...stats...}, "inputs": [{...stats...}, ...]}`.

### operator-only appends, tombstones and compaction (SEGMENTS)

```
resident append --store S --dump-dir D [--replace] [--no-merge]
resident tombstone --store S --key K [--key K2 ...]
resident compact --store S [--all]
```

`append` adds the dump's resources as one new segment without rewriting any existing shard, then
runs due merges (`--no-merge` defers them). Changed keys need `--replace`; their old postings are
tombstoned. Output: `{"generation", "segments", "resources_added", "resources_replaced",
"resources_unchanged", "postings_added", "postings_written", "merges"}`. `tombstone` retires keys
without rewriting anything: `{"generation", "segments", "postings_retired", "postings_written",
"merges"}`. `compact` runs due merges, or with `--all` merges every segment into one plain store:
`{"generation", "segments_before", "segments", "merges", "postings_written", "postings_dropped"}`.
Every query answer on a segmented store equals the answer on the compacted store, which equals the
store in-place `ingest`/`retire` would have produced. On a segmented store, the in-place `ingest`
and `retire` verbs (CLI and daemon) return `bad_request`; use these, or `compact --all` first. A
second concurrent writer of any kind gets `bad_request` ("another writer holds …/LOCK").

### retire
`{"key": "..."}` → `{"generation": "...", "postings_removed": N}`
Unknown key: error `bad_request` (never a silent no-op).

### stats
`{}` → store totals + per-resource `{key, duration, postings, t_min, t_max}` list.

### operator-only identity rehash

`resident rehash-identities --store PATH` is deliberately a CLI maintenance operation, not a daemon
verb. It atomically republishes an unmarked legacy manifest with `prints-v1` hashes derived from
stored `(hash,t,f)` postings, reusing all shard files. Output is
`{"previous_generation":"...","generation":"...","resources_changed":N}`. Re-running it is a
no-op with identical generations and zero changed resources. It does not change duration metadata.

### operator-only duration publication

```
resident set-durations --store PATH --durations durations.jsonl \
  --expected-generation GENERATION
```

The strict JSONL input has exactly `{"key":"...","duration_seconds":s}` per line. It must cover
every manifest key exactly once and no unknown key. Durations must be finite and positive, no more
than 1 second before the final fingerprint timestamp, and may leave at most the greater of 10 seconds
or 1% of duration after it. Zero-posting resources have no extent check.

The store must already carry the `prints-v1` identity profile. A generation mismatch or invalid row
is `bad_request` and publishes nothing. Success atomically changes only duration metadata and the
store generation, reuses every shard, and verifies that fingerprint identity inputs are unchanged:

```json
{"previous_generation":"...","generation":"...","resources_changed":N,
 "content_hashes_unchanged":true,"shards_reused":true}
```

Re-running the complete file against the returned generation is a no-op. This is deliberately an
offline CLI maintenance operation rather than a concurrent daemon verb.

### extract — audio in, prints out (the extraction lane; SPEC §extraction)
`{"audio_path": "<file>"}` → `{"prints": [[hash, t, f], ...], "duration": s}`
Decode+resample to the pinned 16 kHz mono front, then transform → events → triplets → hash.
No store interaction.

### enroll — extract + ingest in one verb
`{"audio_path": "<file>", "key": "...", "replace": false}` →
`{"generation": "...", "postings_added": N, "duration": s}`

## Determinism

Same store generation + same request ⇒ byte-identical response (modulo `id`). Stable sort
orders everywhere; ties broken by key. This is load-bearing for fixture verification and for
consumer snapshot-diff workflows. A `passage_id` is derived from the profile, config, both endpoint
keys and content hashes, and support geometry (including span hits). It excludes mutable duration
metadata, scores, and factor extrema. It therefore remains stable across unrelated store-generation
changes while the response still records both snapshots.
