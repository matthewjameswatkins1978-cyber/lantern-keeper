# Section lookup and alias qualification

Baseline `91596b8`. This branch owns a synthetic fixture only. The reviewed
EW4 fuzzy and EW5 time-window and byte-range changes are upstream inputs.

The native source outline already extracts nested heading titles and byte
ranges. The fixture confirms that equal titles retain distinct ranges and
that UTF-8, CRLF and fenced-code exclusions survive slicing. Use the
existing outline and source ID for native callers. A hosted consumer can
apply the same parser after fetching an authorized source, and reuse the
existing EW5 byte-range path when that candidate is accepted. A duplicate
heading should return a choice of ranges or require a qualified heading
path. A missing title remains a miss. Avoid an unbounded cross-note scan.

The synthetic Welsh/English pilot compares the existing lexical tokenizer's
exact-label matches with one explicit bidirectional edge. Exact-only
matches one of five positive cases. Adding the two proposed pairs matches
all five and none of the three negative cases. The pilot keeps an exact
match in its own tier. These are fixture outcomes, with no measured hosted
latency or ranking claim.

Any runtime pilot needs named approval of the exact entries and provenance,
one expansion per complete label, authorization before lookup or hydration,
and the existing visibility and result caps. Equal candidates should remain
ambiguous. Cross-project denial, stale/archive filtering and truthful
truncation must be exercised at the real adapter before acceptance. The
fixture has no production dictionary, adapter hooks or database changes.
