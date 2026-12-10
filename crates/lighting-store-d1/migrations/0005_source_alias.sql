-- LK-12A explicit source aliases (additive; applied by Work at deployment,
-- never provisioned by this migration file alone).
--
-- An alias is an explicit, per-scope pointer from a normalized name to one
-- or more source IDs. It is not a title, not body text, and not authority:
-- resolving it never promotes a note, and the same alias may legitimately
-- point at several sources in one scope (an ambiguity callers must
-- disclose, never silently resolve by recency).
--
-- `alias_norm` is produced by `normalize_alias` in the store seam
-- (Unicode lowercase, whitespace collapsed) so lookups are exact-equality
-- point reads on this index — never a scan over the corpus or source
-- titles. Writers must store the normalized form; readers normalize the
-- cue the same way.

CREATE TABLE IF NOT EXISTS source_alias (
    scope_hash  TEXT NOT NULL,
    alias_norm  TEXT NOT NULL,
    source_id   TEXT NOT NULL REFERENCES source (id),
    created_at  TEXT NOT NULL,
    PRIMARY KEY (scope_hash, alias_norm, source_id)
);
CREATE INDEX IF NOT EXISTS source_alias_lookup ON source_alias (scope_hash, alias_norm);
