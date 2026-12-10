-- LK-12A explicit source aliases (additive; applied by Work at deployment,
-- never provisioned by this migration file alone).
--
-- RELEASE ORDERING (load-bearing):
--   1. Apply this migration BEFORE deploying any worker build that probes
--      `source_alias` (the hosted search/context alias lane). That worker
--      queries this table on ordinary searches; against a pre-0005 schema
--      the query errors and search fails closed with an explicit
--      missing-schema message — never a silent empty result.
--   2. Rollback in reverse order: roll the worker back first (earlier
--      builds never query this table); this table and index may then be
--      left in place harmlessly or dropped. NEVER drop them before the
--      worker rollback.
--
-- An alias is an explicit, per-scope pointer from a normalized name to one
-- or more source IDs. It is not a title, not body text, and not authority:
-- resolving it never promotes a note, and the same alias may legitimately
-- point at several sources in one scope (an ambiguity callers must
-- disclose, never silently resolve by recency).
--
-- `alias_norm` is produced by `normalize_alias` in the store seam
-- (Unicode lowercase, whitespace collapsed) so lookups are exact-equality
-- point reads on the PRIMARY KEY index — never a scan over the corpus or
-- source titles. No separate lookup index is needed: the
-- (scope_hash, alias_norm, source_id) PRIMARY KEY already serves the
-- exact-equality prefix. `memory_item_source_scope` serves the second
-- half of the alias join (SEARCH by scope+source per alias row), so
-- resolution examines O(alias rows) notes, not the whole scope. Writers
-- must store the normalized form; readers normalize the cue the same way.

CREATE TABLE IF NOT EXISTS source_alias (
    scope_hash  TEXT NOT NULL,
    alias_norm  TEXT NOT NULL,
    source_id   TEXT NOT NULL REFERENCES source (id),
    created_at  TEXT NOT NULL,
    PRIMARY KEY (scope_hash, alias_norm, source_id)
);
CREATE INDEX IF NOT EXISTS memory_item_source_scope ON memory_item (scope_hash, source_id);
