-- ACCESS-001 §6 managed grant authority (additive, no 0001–0003 changes).
-- Applied by Work on deployment; nothing here provisions a database.
--
-- Provider-enforced access control: stable principal identity, credential
-- digest binding (SHA-256 of the bearer; the raw token is NEVER stored,
-- echoed or logged), active/revoked state, per-normalised-scope read/write
-- grants, an optimistic revision for concurrent grant/revoke, and a
-- separate access-operation idempotency receipt kind.
--
-- Truth semantics (ACCESS-001 §6):
-- - After the owner-authorised one-time cutover (schema_meta key
--   `access_managed_cutover` set by that explicit migration step, never by
--   this file), this store is authoritative: a managed revoked credential
--   or principal denies regardless of any legacy deployment secret, and a
--   database outage fails closed instead of falling back to secrets.
-- - Before cutover, legacy deployment secrets remain authoritative for
--   identities not present here, preserving current working connections.
--   No silent widening: absence of rows grants nothing.
--
-- `access_grant.scope_json` is the canonical JSON of the exact LK-normalised
-- scope (sorted keys), so grants compare bytewise and join deterministically.

CREATE TABLE IF NOT EXISTS access_principal (
    principal        TEXT PRIMARY KEY,
    workshop_steward INTEGER NOT NULL DEFAULT 0,
    -- active | revoked
    state            TEXT NOT NULL CHECK (state IN ('active', 'revoked')),
    revision         INTEGER NOT NULL DEFAULT 0,
    updated_at       TEXT NOT NULL,
    -- Set only by a successful CAS update to the request's unique receipt
    -- id; every follow-up statement in the mutation batch guards on it, so
    -- a missed CAS can never let unrelated statements apply (a revision
    -- match alone could be satisfied by a different prior mutation).
    cas_nonce        TEXT
);

CREATE TABLE IF NOT EXISTS access_credential (
    -- Lower-case hex SHA-256 of the bearer token: the binding identifier.
    token_sha256 TEXT PRIMARY KEY,
    principal    TEXT NOT NULL REFERENCES access_principal (principal),
    -- active | revoked (revocation is permanent; regrant never un-revokes
    -- a credential, it issues a fresh binding).
    state        TEXT NOT NULL CHECK (state IN ('active', 'revoked')),
    created_at   TEXT NOT NULL,
    revoked_at   TEXT
);

CREATE INDEX IF NOT EXISTS access_credential_principal
    ON access_credential (principal);

CREATE TABLE IF NOT EXISTS access_grant (
    principal  TEXT NOT NULL REFERENCES access_principal (principal),
    scope_json TEXT NOT NULL,
    can_read   INTEGER NOT NULL DEFAULT 1,
    can_write  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (principal, scope_json)
);

-- Same binding-not-global rule as remember/correction receipts: the
-- composite key is (principal, request_kind, caller idempotency key) and
-- the UNIQUE index makes a replayed access mutation collide benignly.
CREATE TABLE IF NOT EXISTS access_idempotency (
    key          TEXT PRIMARY KEY,
    principal    TEXT NOT NULL,
    request_kind TEXT NOT NULL,
    payload_hash TEXT NOT NULL,
    result_json  TEXT NOT NULL,
    created_at   TEXT NOT NULL
);

-- The binding is the composite key itself (principal|request_kind|caller
-- key) stored as the PRIMARY KEY, exactly like correction/remember
-- receipts; no separate index needed.

-- hosted-3: managed grant authority tables exist (empty). The cutover flag
-- is deliberately NOT set here; it is owner-authorised release work.
INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('schema_version', 'hosted-3');
