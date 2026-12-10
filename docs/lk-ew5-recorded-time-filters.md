# LK-EW5 — recorded-time windows and exact byte spans (29 November 2026)

Status: hosted-surface slice on `lk/ew5-temporal-spans`, based on
`origin/lk/easy-wins-candidate` @ `5b89232` (EW1 + EW2, both CI-green), so this
work composes with the recall lanes and previews rather than beside them.
No deploy, no production write, no schema change, no dependency change.

## Naming discipline first

The hosted schema records `created_at`, `known_at` and `updated_at`. It has **no
validity columns** — nothing that says a fact was true over an interval. So this
slice deliberately exposes **`recorded_after` / `recorded_before`**, never
`as_of` or `valid_at`, and the doc says plainly that hosted cannot answer "what
was true then" until the schema carries validity. A field named `as_of` over
`updated_at` would have been a lie with good manners.

## What is implemented

**Recorded-time windows on the existing reads** (`lantern_list_notes`,
`lantern_context`):

- half-open: `recorded_after` inclusive, `recorded_before` exclusive;
- applied *after* the existing predicates, so `archived = 0` (notes) and
  `stale = 0` (beliefs) still hold — a window narrows what is current, it cannot
  resurrect what was superseded or archived;
- values are bound parameters and validated as canonical UTC timestamps
  (`YYYY-MM-DDTHH:MM:SS.nnnnnnnnnZ`); **malformed or natural-language dates are a
  typed `invalid` error, not a silent no-op** — "unknown dates stay unknown"
  means refusing, never approximating;
- inverted ranges are refused (an empty window is almost always a typo); equal
  bounds are allowed and select nothing;
- no window supplied ⇒ the read is byte-identical to before (the old functions
  remain as thin wrappers);
- the applied window is echoed in the response so a caller can see what happened.

**Exact byte spans** (`lantern_get_source`):

- optional `offset` + `max_bytes` return one slice, cut on a UTF-8 boundary;
- response carries `content_bytes`, `span_start`, `span_end`, `next_offset`,
  `truncated`, so a client can hydrate in steps without guessing;
- no `max_bytes` ⇒ the whole exact byte string, exactly as before;
- `offset` without `max_bytes` is refused: it would silently return the whole
  tail and look bounded.

Composition with EW2 is deliberate: the preview is for *discovery*, the byte cap
is for *hydration*, and both report their own truncation honestly.

## Proof (all synthetic)

`crates/lighting-store-d1/tests/recorded_window.rs` — 5 tests against real SQLite:

- half-open bounds: `[22, 24)` returns the 22nd only, and an archived note on
  the 23rd stays invisible;
- an empty window is byte-identical to no window (delegation is real);
- a window cannot widen scope (the identically timed scope-B note stays out) and
  cannot surface a superseded belief;
- windowed search keeps the content filter and binds both bounds as parameters;
- an out-of-range window returns nothing rather than falling back to unfiltered.

`crates/lantern-mcp-core` — 5 new unit tests: canonical-timestamp shape and range
rejection (including `23rd`, a 20-character form, month 13, day 32, hour 24), window
parsing/refusal, byte-cap resume (`first.text + second.text == content`), UTF-8
boundary snapping (`é`/`🏮` never split; a 1-byte cap yields an empty span with
`span_end = 0`), and `get_source` argument rules.

Totals at this commit: mcp-core 35 tests, store-d1 suites green (including the
new 5), `cargo fmt --all -- --check` clean, `clippy -D warnings` clean for both
crates, worker workspace `check --tests` clean.

## Deliberately excluded, with reasons

- **No validity windows.** No schema support; refusing beats pretending.
- **Timestamp validation is shape-level, not calendrical.** A day of 31 passes in
  any month. That is deliberate: the filter only ever narrows a scoped read, so a
  loose-but-monotonic bound cannot widen results or leak data; a strict calendar
  check would add failure modes without a safety gain.
- **No heading/section retrieval.** `source_outline` is native-only today; a
  section tool on the hosted surface is a product decision, not a fixture. This
  is the next EW5 increment, not a silent gap.
- **No stored-time index.** Windows narrow an already-indexed scope scan; at
  production volume the next measurement is whether a `(scope_hash, created_at)`
  index pays for itself — a migration, so owner-gated.
- **No temporal ranking.** A window filters; it does not make recency a scoring
  signal. That would change ranking semantics and needs its own labelled proof.

## Range for review

`git log origin/lk/easy-wins-candidate..lk/ew5-temporal-spans` shows only the EW5
delta; the branch's base contains EW1/EW2 by design, and should not be re-read as
part of this change.

## Addendum — hosted section retrieval (the next increment above, delivered)

`lantern_get_section` (candidate, not deployed) closes the "no
heading/section retrieval" exclusion using the **same** native outline
parser (`lighting_core::parse_outline`) — no second Markdown authority on
the hosted surface, and no schema change: the worker fetches exact bytes
through the existing scope-confined `source_bytes` read, then matches
headings by trimmed Unicode-lowercase/whitespace-folded equality. Every
matching section is returned (capped at eight) with `ambiguous: true`
when the heading repeats — duplicates are disclosed, never resolved to
the first. Each section's text is byte-bounded via the existing
`source_span` (UTF-8-safe, resumable), default 16 KiB per section, max
1 MiB per section — and a hard 256 KiB aggregate cap across all sections
in one response (`budget_truncated`/`omitted_sections` disclose any cut;
`next_offset` is absolute in the source, resumed via `lantern_get_source`
with that offset on the same `source_id`). A
heading absent from an existing source is an honest zero-match, not an
error; a source outside the caller's scope stays `NotFound`, exactly as
`lantern_get_source`. Fenced-code heading lookalikes cannot match.
Proof: mcp-core parse/match/cap tests (54 lib tests green), worker
native + wasm32 checks green; no deploy, no production write.
