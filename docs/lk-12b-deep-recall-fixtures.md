# LK-12B — blinded human deep-recall fixture pack (29 November 2026)

Status: fixture preparation only, on `lk/ew2-recall-previews` (new commit).
Base `master` @ `91596b8` (DB4: SurrealDB 4.0.1 / SurrealKV 1.4.0). The
qualification comparison against EW3's BM25/identifier contract is **not** run
here — the job's runtime half is blocked by its prerequisite, exactly as the
queue states.

## What is committed

- `bench/deep-recall/docs.json` — 7 synthetic documents (no private memory).
- `bench/deep-recall/cases.json` — 12 blinded cases across multi-cue,
  partial-name, multilingual, temporal, negative, ambiguous and token-cost.
- `crates/lantern-mcp-core/tests/deep_recall_bench.rs` — the scoring harness.

Run:

```bash
cargo test -p lantern-mcp-core --test deep_recall_bench -- --nocapture
```

## Blinding

Each case carries `cues` (what a client would say) and `expected` (the gold
label). The harness ranks from `cues` and the document pool **only**, then reads
`expected` to score. A harness that consults the gold label while ranking is
grading itself, so the two phases are separate functions in the test and the
ordering is obvious in the source.

## Measured (this commit)

```text
id     class        expect    hit1  hit5 abstain   tok  hyd  ranked
dc-01  multi-cue    recall    true  true   false    69    0  ["doc-heron", "doc-distractor"]
dc-02  multi-cue    recall    true  true   false    42    0  ["doc-stonecutter"]
dc-03  partial-name recall    true  true   false    48    0  ["doc-pochade"]
dc-04  partial-name recall    true  true   false    48    0  ["doc-pochade"]
dc-05  partial-name abstain   false false   true     0    0  []
dc-06  multilingual recall    true  true   false    31    0  ["doc-welsh"]
dc-07  multilingual abstain   false false   true     0    0  []
dc-08  temporal     recall    true  true   false    34    0  ["doc-dated"]
dc-09  temporal     abstain   false false   true     0    0  []
dc-10  negative     abstain   false false   true     0    0  []
dc-11  ambiguous    recall    true  true   false    69    0  ["doc-heron", "doc-distractor"]
dc-12  token-cost   recall    true  true   false   472    1  ["doc-long", "doc-stonecutter"]

summary: cases=12 recall@1=8/8 recall@5=8/8 abstention=4/4 tokens=813 hydration_calls=1
```

`hydration_calls` counts returned items whose body exceeds the preview bound —
the extra call a caller pays only for items it actually opens. It is 1, for the
long ledger, which is the intended behaviour rather than a cost regression.

## What the fixture deliberately records as *absent* capability

- `pochaed` (transposed letters) abstains: the shared-prefix rule is stemming,
  not a spell corrector.
- `crimson boulder` against a Welsh-only body abstains: no translation lane
  exists, and the cue avoids any English word that would stem-match an English
  body (the word `stone` would match `stonecutter`). This case tests
  translation absence, not stemming reach.
- `around the 23rd` abstains while `2026-11-23` recalls: approximate dates stay
  unknown rather than being guessed at.

These are asserted, so a later change that silently starts "understanding"
paraphrase or dates will show up as a red fixture that must be justified, not
as a quietly improved score.

## Limits of this measurement

- It scores **selection over an already-fetched candidate set**. The `LIKE`
  fetch gate is measured separately in `recall_matrix` (`fetch-gate-limit`
  case); conflating the two would let a fetch miss look like a ranking miss.
- No semantic/embedding claims. `optional embeddings only if measured misses
  justify` — the misses above are recorded, not papered over.
- Baseline-versus-candidate comparison for EW3 requires EW3 to exist. When its
  lexical contract lands, the same pack absorbs a BM25/identifier lane by
  adding candidates; no fixture rewrite and no second harness.

## Verification

- `cargo test -p lantern-mcp-core --test deep_recall_bench` — 1 test, 12 cases,
  all expectations met; class-coverage assertion prevents an empty pack passing.
- `cargo fmt --all -- --check` and `cargo clippy --all-targets -- -D warnings`
  for `lantern-mcp-core`.
