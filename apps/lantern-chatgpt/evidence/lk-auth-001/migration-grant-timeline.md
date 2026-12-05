# LK-AUTH-001 — Standing-grant migration timeline (witness evidence chain, gate 2c)

Permanent companion to `evidence-migration.json`, answering the witness
review's finding that the standing grant's `sha256Before: null` leaves the
most important record in the migration without a documented before-state.
This note records what is provable, what is attested, and what is not
restorable. It does not manufacture evidence.

## Facts provable from committed artifacts

- `evidence/lk-auth-001/evidence-kv-predeploy.txt` (pre-deploy inventory,
  taken 2026-12-05 before the gateway deploy, names + expirations + grant
  metadata only): `grant:lantern-chat:YwsCUx0kP41srMsA` carried KV
  expiration `1796595217` (2026-12-06T22:13:37Z) at that point.
- `evidence/lk-auth-001/evidence-migration.json`: the clean pass (start
  `2026-12-05T12:18:36Z`, end ~`12:28:00Z`) recorded the grant as
  `verified-already-migrated` — zero writes — and all 8 client records as
  rewritten with per-record before/after hashes.
- `evidence/lk-auth-001/evidence-migration-reproducible-hashes.json`
  (this commit): all 9 keys re-read live after propagation; the grant
  shows no `expiresAt`, TTL absent, sorted-key canonical hash recorded.
- Deploy ordering is corroborated by the deployment record itself:
  Worker version `02b3403a-…` created `2026-12-05T12:06:30Z`, before the
  first migration attempt — deploy-first-then-migrate held.

## Timeline of the standing grant (attested by the operator session; the
first run's stdout was not persisted to a file)

- `~12:12:04Z` — first migration run started (the clean pass logs that
  follow are its successor). The grant was read first (grants-first
  order). Its stored record at that moment had 15 fields including
  `expiresAt: 1796595217` — the same value already public in the
  pre-deploy list.
- The run deep-verified the intended transformed record in memory
  (`parsed(before) minus expiresAt === parsed(after)`), then executed
  a single `kv key put` of the transformed record: value without
  `expiresAt`, no `--expiration`/TTL, grant KV metadata (`clientId`,
  `resource`, `redirectUri`) re-supplied per the provider's
  `grantPutOptions` semantics.
- The run's immediate post-put re-read FAILED its deep-equal: production
  Cloudflare KV is eventually consistent, and the read returned a stale
  replica — the pre-put value still showing `expiresAt` and the old
  entry. The run therefore aborted before touching any client record,
  having made exactly one put (the grant).
- Two failure side effects, disclosed:
  1. The failed assertion printed the parsed grant record to the
     operator's session console — encrypted/wrapped ciphertext fields
     only (`encryptedProps`, `previousRefreshTokenWrappedKey` and opaque
     ids); no plaintext credential or bearer. Nothing was written to any
     file, repo, or message. The committed tool (`migrate-durability.mjs`)
     sanitizes assertion failures to labels, so this cannot recur. The
     exposed ciphertext is not copied further.
  2. The incident revealed stale-replica behavior the staging suite
     (Miniflare, strongly consistent) cannot express; the committed tool
     now polls post-put reads up to 150 s until the re-read equals what
     was written AND the TTL is absent from the key list.
- `~12:16–12:18Z` — after the propagation window, fresh reads showed the
  put had in fact landed: 14 fields (no `expiresAt`), key-list TTL absent,
  grant metadata byte-matching the record's `clientId` and the pre-list
  values.
- `12:18:36Z` — clean pass started, found the grant field already absent,
  and re-verified without touching the record (result
  `verified-already-migrated`, with post-list TTL-absent and metadata
  checks).

## What is NOT restorable, and is honestly recorded as such

- The grant's pre-put stored bytes were not saved to any file before the
  first run's mutation, so `sha256Before` cannot be computed post-hoc and
  remains `null` in `evidence-migration.json`. The one-field-only property
  for the grant rests on the first run's in-memory deep verification and
  on the corroborating live state above (14 fields now; the 15th was
  `expiresAt` with the value already public in the pre-deploy list); it
  does not rest on a before/after hash pair. The witness records this as
  partial, and this note preserves that finding rather than displacing it.

## Hash-basis notes (witness finding a)

- `evidence-migration.json`'s `sha256Before`/`sha256After` use
  `sha256(Buffer.from(JSON.stringify(JSON.parse(storedBytes))))` — a
  key-order-preserving parse-and-restringify, reproducible in JavaScript
  from the same stored bytes, but not cross-implementation canonical.
- `evidence-migration-reproducible-hashes.json` adds, for every key in
  the current state, a sorted-key canonical hash with the exact algorithm
  documented, so any third party can recompute from a fresh read
  regardless of stored key order.
