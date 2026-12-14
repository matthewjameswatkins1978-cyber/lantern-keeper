use crate::SurrealStore;

/// Highest native schema version this build writes and restores.
///
/// A restore refuses an export whose manifest declares a newer version, because
/// the older binary cannot know what the newer schema means. Restoring an older
/// export is allowed: its records still satisfy the current schema, and migrations
/// have already run on the target.
pub const NATIVE_SCHEMA_VERSION: i64 = 14;

/// Canonical tables required for a store to be considered fully initialized.
///
/// The `schema_version` field on `__lighting_schema:bootstrap` records the
/// highest applied migration label, NOT proof that every earlier canonical
/// migration ran. Checking this table set against `INFO FOR DB` distinguishes
/// full canonical initialization from a direct high-version partial migration
/// (such as running `SurrealIdentityRepository::migrate()` alone) without
/// introducing a second migration ledger.
pub const CANONICAL_TABLES: &[&str] = &[
    // source_store
    "source",
    // memory_path_store
    "project",
    "episode",
    "marker",
    "episode_project",
    "episode_marker",
    "episode_project_relation",
    "episode_marker_relation",
    // memory_store
    "memory",
    // ledger_store
    "ledger_event",
    // epistemic_store
    "epistemic_claim",
    "belief",
    "belief_revision",
    "context_pack",
    "memory_item",
    "trace",
    "proposal",
    "memory_relation",
    "predicate_definition",
    "dimension_definition",
    "correction_idempotency",
    // authority_store
    "authority_grant",
    "authority_revocation",
    // receipt_store
    "receipt",
    // bridge_intent_store
    "bridge_intent",
    // identity_store
    "access_principal",
    "access_credential",
    "access_grant",
];

/// Canonical `(table, index)` pairs required for a store to be considered
/// fully initialized.
///
/// Table existence alone is not sufficient: if a migration fails partway
/// through (for example, `DEFINE INDEX ... UNIQUE` rejected over duplicate
/// keys), the table can exist while its required constraint/index does not.
pub const CANONICAL_INDEXES: &[(&str, &str)] = &[
    // source_store
    ("source", "source_fingerprint"),
    // memory_path_store
    ("marker", "marker_lookup_key"),
    ("episode_project", "episode_project_unique"),
    ("episode_marker", "episode_marker_unique"),
    ("episode_project_relation", "episode_project_rel_unique"),
    ("episode_marker_relation", "episode_marker_rel_unique"),
    // memory_store
    ("memory", "memory_project"),
    ("memory", "memory_status"),
    ("memory", "memory_kind"),
    ("memory", "memory_fts"),
    // ledger_store
    ("ledger_event", "ledger_event_idempotency"),
    ("ledger_event", "ledger_event_source_received"),
    // epistemic_store
    ("epistemic_claim", "epistemic_claim_dedupe"),
    ("belief", "belief_stale"),
    ("belief", "belief_scope"),
    ("belief_revision", "belief_revision_belief"),
    ("memory_item", "memory_item_dedupe"),
    ("memory_item", "memory_item_scope"),
    ("memory_relation", "memory_relation_dedupe"),
    ("memory_relation", "memory_relation_resolved"),
    ("predicate_definition", "predicate_definition_key"),
    ("dimension_definition", "dimension_definition_key"),
    ("correction_idempotency", "correction_idempotency_key"),
    // receipt_store
    ("receipt", "receipt_hash_index"),
    // bridge_intent_store
    ("bridge_intent", "bridge_intent_intent_id"),
    // identity_store
    ("access_principal", "access_principal_unique"),
    ("access_credential", "access_credential_token"),
    ("access_credential", "access_credential_principal"),
    ("access_grant", "access_grant_principal"),
];

pub const BOOTSTRAP_QUERY: &str = r#"
DEFINE TABLE IF NOT EXISTS __lighting_schema SCHEMALESS;
UPSERT __lighting_schema:bootstrap MERGE {
    project: "Lantern Keeper",
    service: "Lighting",
    version: 1,
    updated_at: time::now()
};
"#;

/// Refuses to migrate a store whose recorded schema version is ahead of this
/// build's native version.
///
/// Runs BEFORE a migration's DDL so a future-version store is never mutated:
/// the refusal surfaces as a statement error in the query response (the same
/// transport-succeeds-but-statement-rejected shape the per-store
/// `refuse_statements` guards handle), which `?` propagates as a transport
/// error to the caller's existing typed `Migration`/`Query` variant. A store
/// with no recorded version passes — there is nothing to protect yet.
pub async fn guard_future_store(store: &SurrealStore) -> Result<(), surrealdb::Error> {
    // A store with no `__lighting_schema` table yet has no marker to protect:
    // the SELECT reports "does not exist" as a transport error (the same
    // shape export's select_table tolerates), and that is a pass, not a
    // failure. A future-version store always has the table, so this tolerance
    // cannot weaken the refusal.
    let mut response = match store
        .query(GUARD_QUERY)
        .bind(("native", NATIVE_SCHEMA_VERSION))
        .await
    {
        Ok(response) => response,
        Err(error) if error.to_string().contains("does not exist") => return Ok(()),
        Err(error) => return Err(error),
    };
    match response
        .take_errors()
        .into_iter()
        .min_by_key(|(index, _)| *index)
    {
        Some((_, error)) if error.to_string().contains("does not exist") => Ok(()),
        Some((_, error)) => Err(error),
        None => Ok(()),
    }
}

/// Records that a migration with version `own` has been applied, monotonically.
///
/// The stored value becomes `max(stored, own)` — an earlier-numbered migration
/// running after a later one can never regress the record (the gate's
/// regression), and each migrate passes ITS OWN version so a partial path
/// records the partial maximum rather than claiming a version whose DDL never
/// ran (no false promotion). Versions come from the Rust call sites, not from
/// SQL literals, so the next `NATIVE_SCHEMA_VERSION` bump cannot drift from
/// what the stores stamp. Runs AFTER the migration's DDL.
pub async fn stamp_schema_version(store: &SurrealStore, own: i64) -> Result<(), surrealdb::Error> {
    let mut response = store.query(STAMP_QUERY).bind(("own", own)).await?;
    if let Some((_, error)) = response
        .take_errors()
        .into_iter()
        .min_by_key(|(index, _)| *index)
    {
        return Err(error);
    }
    Ok(())
}

/// Refuses a response whose statements were rejected — `Query::await` reports
/// transport failures only, so an `Ok` response is not evidence that a
/// statement ran. A migration whose DDL was rejected must fail here, BEFORE
/// the monotone stamp, so a failed migration can never advance the marker.
pub fn require_no_statement_errors(
    response: &mut surrealdb::IndexedResults,
) -> Result<(), surrealdb::Error> {
    if let Some((_, error)) = response
        .take_errors()
        .into_iter()
        .min_by_key(|(index, _)| *index)
    {
        return Err(error);
    }
    Ok(())
}

const GUARD_QUERY: &str = r#"
LET $stored = (SELECT VALUE schema_version FROM __lighting_schema:bootstrap)[0];
IF $stored != NONE AND $stored > $native THEN
    THROW 'schema gate: stored schema version is ahead of this build; refusing to migrate a future-version store';
END;
"#;

const STAMP_QUERY: &str = r#"
DEFINE TABLE IF NOT EXISTS __lighting_schema SCHEMALESS;
LET $stored = (SELECT VALUE schema_version FROM __lighting_schema:bootstrap)[0];
UPSERT __lighting_schema:bootstrap MERGE {
    project: "Lantern Keeper",
    service: "Lighting",
    schema_version: math::max([$stored ?? 0, $own]),
    updated_at: time::now()
};
"#;
