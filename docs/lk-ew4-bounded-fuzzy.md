# LK-EW4 — bounded typo tolerance, exact-first (29 November 2026)

Status: hosted-surface slice on `lk/ew4-fuzzy-cues`, branched from
`lk/ew5-temporal-spans` @ `9ad0998` (EW1 + EW2 + EW5, all CI-green below it).
No deploy, no production write, no schema, no dependency change, no native
files.

## Design, and why it is built this way

Exact retrieval runs first, unchanged. Typo tolerance is a **fallback**, taken
only when the exact pass produced no items:

1. The exact/prefix lanes read with the caller's own scope hash, the same
   `archived = 0` / `stale = 0` predicates and the same 128-row clamp.
2. Only if that pass yields nothing does a second probe run, with `LIKE`
   patterns built from the first four characters of each long query token.
   Same scope, same statement builder, same clamp — the fallback inherits the
   caller's authorisation and never widens it.
3. Candidates are scored in memory over that shortlist. Distance is never a SQL
   predicate: the database only ever sees `LIKE` patterns.

Preference is therefore structural, not a tie-break: a fuzzy candidate can
never outrank an exact hit, because the fuzzy pass does not run when exact hits
exist. Within the fallback, an exact token match scores two and a tolerated typo
one, so the ordering is still exact-first.

## Admissibility ladder

| token length | tolerated edits |
| --- | --- |
| < 5 | none — different words, not typos |
| >= 5 | 1 |
| >= 8 on BOTH sides | 2 — the shorter side alone decides |

Distance is optimal string alignment, so an adjacent transposition
(`herno` → `heron`, `pochaed` → `pochade`) costs one edit rather than two.

## Disclosure

- response: `fuzzy_fallback: true|false` — which pass answered;
- item: `match_kind: "exact" | "fuzzy"`.

Both are additive. Nothing was renamed or removed from existing responses.

## Limits (stated, not implied)

- **The prefix probe is fallible by construction.** A typo inside the first four
  characters (`copxer`) makes the raw prefix miss the true token, so the
  fallback never sees the candidate. Bounded and honest beats unbounded and
  pretending.
- Short tokens never enter the fuzzy pass, so `ct` will not find `cat`.
- **No alias or translation dictionary.** Welsh/English pairing is an
  owner-approved product asset; the fixture carries the case, the product does
  not invent the mapping. `crimson boulder` against Welsh-only content stays a
  no-match for exactly this reason.
- A fuzzy hit is a retrieval hint, never a claim that the stored text says what
  the caller typed. `match_kind: "fuzzy"` exists so a client can ask rather than
  assert.

## Measurement

`crates/lantern-mcp-core/tests/fuzzy_cue_bench.rs`, six cues against the
committed synthetic `bench/deep-recall` pack:

```text
cues                       gold            exact                            with fallback                    fallbackRows  kind
copper heron shelf nine    doc-heron       ["doc-heron", "doc-distractor"]  ["doc-heron", "doc-distractor"]             2  exact
chisels north drawer       doc-stonecutter ["doc-stonecutter"]             ["doc-stonecutter"]                         1  exact
coopper herrons            doc-heron       []                               ["doc-heron"]                               1  fuzzy
pochaede                   doc-pochade     []                               ["doc-pochade"]                             1  fuzzy
crimson boulder            -               []                               []                                          0  fuzzy-attempt
zebra giraffe              -               []                               []                                          0  fuzzy-attempt

summary: cases=6 recovered=2 silent_when_exact=2 false_positives=0
         exact_rows=3 with_fallback_rows=5
```

Reading it honestly:

- **2 cues recovered** that exact matching could not answer, both disclosed as
  `fuzzy`.
- **2 cues never engaged the fallback** because exact matching already answered.
  That is the structural preference, observed rather than asserted.
- **0 false positives** on the negative cues.
- `with_fallback_rows` counts items returned by the with-fallback path, exact and
  fuzzy together — not rows the fallback added. The fuzzy contribution is the two
  recovered cues.
- The bench `kind` column reads `fuzzy-attempt` for a cue where the fallback ran
  and answered nothing (`crimson boulder`, `zebra giraffe`), while the production
  `fuzzy_fallback` field means the fallback *answered*. Same vocabulary, two
  scopes: the bench reports attempts, the service reports outcomes.
- Cost is **one returned item** per recovered cue in this fixture, on a pool of
  seven documents. That is a small-corpus number; the probe is bounded by the
  same 128-row clamp, and a production-size cost measurement is still owed.

## Verification

- `cargo test -p lantern-mcp-core` (unit + `fuzzy_cue_bench`).
- `cargo fmt --all -- --check`, `cargo clippy ... -D warnings` for the touched
  crates, worker workspace `check --tests`.
