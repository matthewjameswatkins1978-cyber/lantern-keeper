//! Engine-independent export for Lantern Keeper data.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use chrono::Utc;
use serde_json::Value;
use sha2::{Digest, Sha256};
use surrealdb::types::SurrealValue as _;
use surrealdb::types::{Array, Datetime, Object, Value as SurrealValue};
use thiserror::Error;

use crate::connection::SurrealStore;
use crate::logical::{EXPORT_FORMAT, EXPORT_GROUPS, LogicalRecord, write_logical_export};

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("export query failed: {0}")]
    Query(#[source] surrealdb::Error),
    #[error(
        "export table '{table}' does not exist although this export's migrate chain creates it — the store's schema catalog was lost in the reader's process or the table was dropped; refusing to write a silently-empty backup"
    )]
    MissingTable { table: String },
    #[error("export migrate chain failed: {0}")]
    MigrateChain(String),
    #[error("export filesystem operation failed: {0}")]
    Filesystem(#[source] std::io::Error),
    #[error("export manifest/record encoding failed: {0}")]
    Json(#[source] serde_json::Error),
    #[error("restore manifest is invalid: {0}")]
    InvalidManifest(String),
    #[error("restore statement {statement} rejected for {table}: {detail}")]
    RestoreRejected {
        table: String,
        statement: usize,
        detail: String,
    },
    #[error("restore query failed for {table}: {source}")]
    RestoreQuery {
        table: String,
        #[source]
        source: Box<surrealdb::Error>,
    },
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ExportSummary {
    pub format: &'static str,
    pub directory: PathBuf,
    pub tables: Vec<String>,
    pub record_count: usize,
    pub record_counts: BTreeMap<String, usize>,
    pub export_hash: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct RestoreSummary {
    pub format: String,
    pub directory: PathBuf,
    pub tables: Vec<String>,
    /// Records read from the export files (created now plus already present).
    pub record_count: usize,
    /// Records created in the target store during this restore.
    pub created: usize,
    /// Records the target store already held and this restore left untouched.
    pub skipped: usize,
    /// True when the target holds every exported record id. Content equality
    /// is proven separately by re-exporting and comparing `export_hash`.
    pub verified: bool,
    /// True when the export manifest records an operator-held write fence.
    pub fenced: bool,
    /// Caller-supplied fence id from the manifest, if the export was fenced.
    pub fence_id: Option<String>,
}

/// Outcome of checking a target store against an export directory without
/// writing anything. This is the evidence primitive for "the backup restores",
/// as distinct from "a backup file exists".
#[derive(Debug, Clone, serde::Serialize)]
pub struct RestoreVerification {
    pub format: String,
    pub directory: PathBuf,
    pub tables: Vec<String>,
    /// Exported record ids the export describes.
    pub expected: usize,
    /// How many of those ids the target store actually holds.
    pub present: usize,
    /// Table -> exported record ids absent from the target, bounded per table
    /// by [`MISSING_SAMPLE_LIMIT`].
    pub missing: BTreeMap<String, Vec<String>>,
    /// True when a `missing` list was truncated by the bound, so `missing` is a
    /// sample rather than the full set of absent ids.
    pub missing_truncated: bool,
    pub verified: bool,
}

/// Maximum absent record ids reported per table, so verification stays bounded
/// even when a restore is badly incomplete.
pub const MISSING_SAMPLE_LIMIT: usize = 20;

/// Records written per restore transaction. A batch commits whole or not at all;
/// larger batches amortise the commit fsync further at the cost of a bigger
/// rollback unit.
pub const RESTORE_BATCH_RECORDS: usize = 100;

/// One record read back from an export directory.
/// Refuse an access principal that carries no role, by name, before any write.
///
/// Kept as its own function so the rule can be tested directly rather than only through a
/// hand-crafted export directory: the refusal is the security property, and a rule that can only
/// be exercised by fabricating a file format is a rule nobody will pin.
fn require_principal_roles(table: &str, records: &[&ExportRecord]) -> Result<(), ExportError> {
    if table != "access_principal" {
        return Ok(());
    }
    for record in records {
        let role = record.record.get("role").and_then(Value::as_str);
        // Presence is not enough: a row carrying `role: "superuser"` would restore cleanly and then
        // refuse at decode, so restore would be fail-open for garbage while read is fail-closed
        // (Ember R2). The guard parses, using the same strict parser the decoder uses, so an
        // unreadable role is refused at the boundary where the operator can still act on it.
        let parsed = role.and_then(lighting_core::identity::PrincipalRole::parse);
        if parsed.is_none() {
            let detail = match role {
                Some(value) => format!("carries the unrecognised role {value:?}"),
                None => "carries no role".to_owned(),
            };
            return Err(ExportError::InvalidManifest(format!(
                "access principal {} {detail}; schema {} requires an explicit, recognised role (owner|steward|ordinary|enroller|broker), so this export must be imported with an operator-supplied role mapping rather than restored with an inferred one",
                record.key,
                crate::schema::NATIVE_SCHEMA_VERSION
            )));
        }
    }
    Ok(())
}

struct ExportRecord {
    table: String,
    key: String,
    record: Value,
}

/// An export directory that passed manifest and content-hash verification.
struct ExportContents {
    format: String,
    export_hash: String,
    generated_at: Option<String>,
    schema_version: Option<u64>,
    record_counts: BTreeMap<String, usize>,
    fenced: bool,
    fence_id: Option<String>,
    records: Vec<ExportRecord>,
}

impl ExportContents {
    fn descriptor(&self) -> SnapshotDescriptor {
        SnapshotDescriptor {
            export_hash: self.export_hash.clone(),
            generated_at: self.generated_at.clone(),
            fenced: self.fenced,
            fence_id: self.fence_id.clone(),
            schema_version: self.schema_version,
            record_counts: self.record_counts.clone(),
            records: self.records.len(),
        }
    }
}

impl SurrealStore {
    /// Export the current store as newline-delimited JSON grouped by stable
    /// conceptual domains. Surreal-specific values are converted to JSON so
    /// the result remains readable without the original storage engine.
    pub async fn export_to(
        &self,
        directory: impl AsRef<Path>,
    ) -> Result<ExportSummary, ExportError> {
        self.export_inner(directory, None).await
    }

    /// Export while the caller holds an operator-controlled write fence.
    ///
    /// The fence itself lives outside this crate: whoever calls this method
    /// guarantees no concurrent writers for the duration of the call
    /// (see the v1.1 hosted contract). The manifest records
    /// `"fenced": true` plus the caller-supplied `fence_id`; an unfenced
    /// [`Self::export_to`] export records no `fenced` key at all, so its
    /// bytes are unchanged by this addition.
    pub async fn export_fenced_to(
        &self,
        directory: impl AsRef<Path>,
        fence_id: &str,
    ) -> Result<ExportSummary, ExportError> {
        self.export_inner(directory, Some(fence_id)).await
    }

    async fn export_inner(
        &self,
        directory: impl AsRef<Path>,
        fence: Option<&str>,
    ) -> Result<ExportSummary, ExportError> {
        let directory = directory.as_ref().to_path_buf();
        tokio::fs::create_dir_all(&directory)
            .await
            .map_err(ExportError::Filesystem)?;

        // LK-R3-EXPORT-VISIBILITY-001: run the subset migrate chain HERE, not
        // only in the CLI entry point, so every caller sees the same catalog
        // the export reads (production main.rs export_data ran it before this
        // call; tests that used export_to as a read shortcut did not, and the
        // missing-table guard below fired on them). The subset chain is the
        // documented export/restore init chain — bridge_intent (11) and
        // identity (14) stay out, so a fresh-store export still under-declares
        // its version exactly as the schema gate records.
        self.initialise_schema()
            .await
            .map_err(|e| ExportError::MigrateChain(e.to_string()))?;
        crate::source_store::SurrealSourceRepository::new(self.clone())
            .migrate()
            .await
            .map_err(|e| ExportError::MigrateChain(e.to_string()))?;
        crate::memory_path_store::SurrealMemoryPathRepository::new(self.clone())
            .migrate()
            .await
            .map_err(|e| ExportError::MigrateChain(e.to_string()))?;
        crate::memory_store::SurrealMemoryRepository::new(self.clone())
            .migrate()
            .await
            .map_err(|e| ExportError::MigrateChain(e.to_string()))?;
        crate::ledger_store::SurrealLedgerRepository::new(self.clone())
            .migrate()
            .await
            .map_err(|e| ExportError::MigrateChain(e.to_string()))?;
        crate::epistemic_store::SurrealEpistemicRepository::new(self.clone())
            .migrate()
            .await
            .map_err(|e| ExportError::MigrateChain(e.to_string()))?;
        crate::authority_store::SurrealAuthorityRepository::new(self.clone())
            .migrate()
            .await
            .map_err(|e| ExportError::MigrateChain(e.to_string()))?;
        crate::receipt_store::SurrealReceiptRepository::new(self.clone())
            .migrate()
            .await
            .map_err(|e| ExportError::MigrateChain(e.to_string()))?;

        let mut records = Vec::new();
        for (_, table_names) in EXPORT_GROUPS {
            for table in table_names {
                // LK-R3-EXPORT-VISIBILITY-001: a table this export's own migrate
                // chain just created cannot legitimately be missing — if it is,
                // the store's schema catalog was lost (observed live: embedded
                // surrealkv node-registry archival sweeps catalog AND row
                // visibility after the writing process dies). Treating that as
                // an empty table produced silent zero-record backups, exit 0.
                let required = SUBSET_CHAIN_TABLES.contains(table);
                for record in select_table(self, table, required).await? {
                    records.push(LogicalRecord {
                        table: (*table).to_owned(),
                        record: object_to_json(record),
                    });
                }
            }
        }
        let schema_version = self
            .schema_version()
            .await
            .map_err(|error| ExportError::InvalidManifest(error.to_string()))?;

        // One writer for the format, shared with conversion from a foreign
        // representation, so there is a single definition of the grouping and the
        // hash order that restore verifies.
        write_logical_export(
            &directory,
            &records,
            schema_version,
            "Lantern Keeper SurrealDB logical records",
            fence,
        )
        .await
    }

    /// Restore a logical export into a schema-initialised store.
    ///
    /// The manifest content hash is recomputed in export order and the restore
    /// is refused before any write on mismatch, so truncated or corrupt exports
    /// fail closed instead of restoring partial state. A recorded fence is
    /// reported in the summary; it is not enforced here (enforcement belongs to
    /// the hosted write path).
    ///
    /// A record is created only when the target does not already hold that
    /// exported record id. Replaying or resuming the same directory is
    /// therefore idempotent and an interrupted restore can be re-run to
    /// completion. Existing records are never overwritten: this restore is
    /// additive, and repairing a divergent target is a separate, explicit
    /// decision rather than a side effect of recovery.
    ///
    /// After writing, every exported record id is re-checked against the target
    /// and reported as [`RestoreSummary::verified`]. The caller owns the choice
    /// of target store; normal restore drills must use a fresh isolated
    /// database.
    pub async fn restore_from(
        &self,
        directory: impl AsRef<Path>,
    ) -> Result<RestoreSummary, ExportError> {
        let directory = directory.as_ref();
        let contents = SurrealStore::read_export(directory).await?;

        // Records are grouped per table and written in bounded transaction batches.
        // One statement per record paid a commit fsync per record (measured at
        // 23.9 ms/record on the durable embedded lane); one transaction per batch
        // pays it once per batch. A batch commits whole or not at all, so a failure
        // never leaves a half-applied group behind, and `created` counts only
        // batches that actually committed.
        let mut tables: Vec<String> = Vec::new();
        let mut created = 0usize;
        let mut skipped = 0usize;

        let mut grouped: BTreeMap<&str, Vec<&ExportRecord>> = BTreeMap::new();
        for record in &contents.records {
            grouped
                .entry(record.table.as_str())
                .or_default()
                .push(record);
        }

        for (table, records) in grouped {
            // A principal without a role is refused BY NAME before any write, whatever schema
            // version the export claims. Defaulting it would be the one thing this schema change
            // must never do: Ordinary silently demotes a steward, Steward grants authority, and
            // neither is visible in a passing restore. An older export therefore needs an
            // operator-supplied role mapping, which is a deliberate action rather than an
            // inferred one.
            require_principal_roles(table, &records)?;

            tables.push(table.to_owned());
            let held = self.existing_keys(table).await?;
            let mut pending: Vec<&ExportRecord> = Vec::new();
            for record in records {
                if held.contains(&record.key) {
                    skipped += 1;
                } else {
                    pending.push(record);
                }
            }

            for batch in pending.chunks(RESTORE_BATCH_RECORDS) {
                let mut statement = String::from("BEGIN TRANSACTION;\n");
                for (index, record) in batch.iter().enumerate() {
                    statement.push_str(&format!(
                        "CREATE {table}:`{}` CONTENT $record{index};\n",
                        record.key
                    ));
                }
                statement.push_str("COMMIT TRANSACTION;");

                let mut query = self.query(statement);
                for (index, record) in batch.iter().enumerate() {
                    let mut restorable = record.record.clone();
                    if let Some(object) = restorable.as_object_mut() {
                        object.insert("id".to_owned(), Value::String(record.key.clone()));
                    }
                    query =
                        query.bind((format!("record{index}"), json_to_surreal(&restorable, None)));
                }
                let mut response = query.await.map_err(|source| ExportError::RestoreQuery {
                    table: table.to_owned(),
                    source: Box::new(source),
                })?;
                // A rejected statement inside the transaction rolls the whole batch
                // back, so the batch must not be counted as created.
                if let Some((statement_index, error)) = response
                    .take_errors()
                    .into_iter()
                    .min_by_key(|(index, _)| *index)
                {
                    return Err(ExportError::RestoreRejected {
                        table: table.to_owned(),
                        statement: statement_index,
                        detail: error.to_string(),
                    });
                }
                created += batch.len();
            }
        }

        let verification = self.verify_records(directory, &contents).await?;

        Ok(RestoreSummary {
            format: contents.format,
            directory: directory.to_path_buf(),
            tables,
            record_count: contents.records.len(),
            created,
            skipped,
            verified: verification.verified,
            fenced: contents.fenced,
            fence_id: contents.fence_id,
        })
    }

    /// Check a target store against an export directory without writing.
    ///
    /// Verifies the manifest content hash, then checks that the target holds
    /// every exported record id. Use it to prove a restore, to measure how far
    /// an interrupted restore got, or to audit a store before cutover.
    pub async fn verify_restored_from(
        &self,
        directory: impl AsRef<Path>,
    ) -> Result<RestoreVerification, ExportError> {
        let directory = directory.as_ref();
        let contents = SurrealStore::read_export(directory).await?;
        self.verify_records(directory, &contents).await
    }

    /// Read and content-verify an export directory without touching the store.
    async fn read_export(directory: &Path) -> Result<ExportContents, ExportError> {
        let manifest_path = directory.join("manifest.json");
        let manifest_text = tokio::fs::read_to_string(&manifest_path)
            .await
            .map_err(ExportError::Filesystem)?;
        let manifest: Value = serde_json::from_str(&manifest_text).map_err(ExportError::Json)?;
        if manifest.get("format").and_then(Value::as_str) != Some(EXPORT_FORMAT) {
            return Err(ExportError::InvalidManifest(format!(
                "expected format {EXPORT_FORMAT}"
            )));
        }
        // Schema version is enforced here, before any write. An export from a
        // newer schema is refused rather than partially restored: the older
        // binary cannot know what the newer records mean, and a silent partial
        // restore is worse than a refusal. Older exports are judged by what they
        // actually CONTAIN rather than by their number: see the role check below,
        // which refuses an access principal that carries no role.
        if let Some(export_version) = manifest.get("schema_version").and_then(Value::as_i64) {
            let native_version = crate::schema::NATIVE_SCHEMA_VERSION;
            if export_version > native_version {
                return Err(ExportError::InvalidManifest(format!(
                    "export schema_version {export_version} is newer than this build supports ({native_version}); upgrade the binary instead of restoring into an older schema"
                )));
            }
        }
        let fenced = manifest
            .get("fenced")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let fence_id = manifest
            .get("fence_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        // Verify-then-restore: recompute the export content hash in the exact
        // order export_to hashed it, and refuse to write anything on mismatch.
        {
            let mut verifier = Sha256::new();
            for file_name in [
                "ledger.ndjson",
                "projects.ndjson",
                "relations.ndjson",
                "epistemic.ndjson",
                "memories.ndjson",
            ] {
                let bytes = tokio::fs::read(directory.join(file_name))
                    .await
                    .map_err(ExportError::Filesystem)?;
                verifier.update(&bytes);
            }
            let actual = format!("{:x}", verifier.finalize());
            let expected = manifest
                .get("export_hash")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ExportError::InvalidManifest("manifest has no export_hash".to_owned())
                })?;
            if actual != expected {
                return Err(ExportError::InvalidManifest(
                    "export content hash mismatch: directory contents do not match manifest export_hash (truncated or corrupt export)"
                        .to_owned(),
                ));
            }
        }
        let files = manifest
            .get("files")
            .and_then(Value::as_array)
            .ok_or_else(|| ExportError::InvalidManifest("files must be an array".to_owned()))?;

        let mut records = Vec::new();
        for file in files {
            let file_name = file
                .as_str()
                .ok_or_else(|| ExportError::InvalidManifest("file name must be text".to_owned()))?;
            if file_name == "manifest.json" || !file_name.ends_with(".ndjson") {
                continue;
            }
            let path = directory.join(file_name);
            let contents = tokio::fs::read_to_string(&path)
                .await
                .map_err(ExportError::Filesystem)?;
            for (line_number, line) in contents.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let envelope: Value = serde_json::from_str(line).map_err(|error| {
                    ExportError::InvalidManifest(format!(
                        "{} line {} is not valid JSON: {error}",
                        path.display(),
                        line_number + 1
                    ))
                })?;
                let table = envelope
                    .get("table")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ExportError::InvalidManifest("record has no table".to_owned())
                    })?;
                if !is_export_table(table) {
                    return Err(ExportError::InvalidManifest(format!(
                        "table {table:?} is not restorable"
                    )));
                }
                let record = envelope.get("record").ok_or_else(|| {
                    ExportError::InvalidManifest("record envelope has no record".to_owned())
                })?;
                let record_id = record.get("id").and_then(Value::as_str).ok_or_else(|| {
                    ExportError::InvalidManifest(format!("{table} record has no text id"))
                })?;
                records.push(ExportRecord {
                    table: table.to_owned(),
                    key: restore_key(table, record_id)?,
                    record: record.clone(),
                });
            }
        }

        let mut record_counts: BTreeMap<String, usize> = BTreeMap::new();
        for record in &records {
            *record_counts.entry(record.table.clone()).or_default() += 1;
        }
        let export_hash = manifest
            .get("export_hash")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let generated_at = manifest
            .get("generated_at")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let schema_version = manifest.get("schema_version").and_then(Value::as_u64);

        Ok(ExportContents {
            format: EXPORT_FORMAT.to_owned(),
            export_hash,
            generated_at,
            schema_version,
            record_counts,
            fenced,
            fence_id,
            records,
        })
    }

    /// Record keys the target table currently holds, in one query.
    async fn existing_keys(&self, table: &str) -> Result<BTreeSet<String>, ExportError> {
        let records: Vec<surrealdb::types::Object> =
            match self.query(format!("SELECT * FROM {table};")).await {
                Ok(mut response) => match response.take(0) {
                    Ok(records) => records,
                    Err(error) if error.to_string().contains("does not exist") => {
                        return Ok(BTreeSet::new());
                    }
                    Err(source) => {
                        return Err(ExportError::RestoreQuery {
                            table: table.to_owned(),
                            source: Box::new(source),
                        });
                    }
                },
                Err(error) if error.to_string().contains("does not exist") => {
                    return Ok(BTreeSet::new());
                }
                Err(source) => {
                    return Err(ExportError::RestoreQuery {
                        table: table.to_owned(),
                        source: Box::new(source),
                    });
                }
            };

        let mut keys = BTreeSet::new();
        for record in records {
            let value = object_to_json(record);
            if let Some(id) = value.get("id").and_then(Value::as_str)
                && let Ok(key) = restore_key(table, id)
            {
                keys.insert(key);
            }
        }
        Ok(keys)
    }

    /// Presence check of every exported record id against this store.
    async fn verify_records(
        &self,
        directory: &Path,
        contents: &ExportContents,
    ) -> Result<RestoreVerification, ExportError> {
        let mut by_table: BTreeMap<&str, Vec<&ExportRecord>> = BTreeMap::new();
        for record in &contents.records {
            by_table
                .entry(record.table.as_str())
                .or_default()
                .push(record);
        }

        let mut tables = Vec::new();
        let mut expected = 0usize;
        let mut present = 0usize;
        let mut missing: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut missing_truncated = false;

        for (table, records) in by_table {
            tables.push(table.to_owned());
            let held = self.existing_keys(table).await?;
            let mut absent = Vec::new();
            for record in records {
                expected += 1;
                if held.contains(&record.key) {
                    present += 1;
                } else if absent.len() < MISSING_SAMPLE_LIMIT {
                    absent.push(format!("{table}:{}", record.key));
                } else {
                    missing_truncated = true;
                }
            }
            if !absent.is_empty() {
                missing.insert(table.to_owned(), absent);
            }
        }

        Ok(RestoreVerification {
            format: contents.format.clone(),
            directory: directory.to_path_buf(),
            tables,
            expected,
            present,
            verified: missing.is_empty(),
            missing,
            missing_truncated,
        })
    }
}

fn json_to_surreal(value: &Value, key: Option<&str>) -> SurrealValue {
    match value {
        Value::Object(object) => SurrealValue::Object(Object::from_iter(
            object
                .iter()
                .map(|(name, value)| (name.clone(), json_to_surreal(value, Some(name)))),
        )),
        Value::Array(values) => SurrealValue::Array(Array::from(
            values
                .iter()
                .map(|value| json_to_surreal(value, None))
                .collect::<Vec<_>>(),
        )),
        Value::String(text) if key.is_some_and(is_datetime_field) => {
            match text
                .parse::<chrono::DateTime<chrono::FixedOffset>>()
                .ok()
                .map(|value| value.with_timezone(&Utc))
            {
                Some(value) => SurrealValue::Datetime(Datetime::from(value)),
                None => value.clone().into_value(),
            }
        }
        _ => value.clone().into_value(),
    }
}

fn is_datetime_field(field: &str) -> bool {
    matches!(
        field,
        "created_at"
            | "issued_at"
            | "expires_at"
            | "revoked_at"
            | "requested_at"
            | "updated_at"
            | "generated_at"
            | "received_at"
            | "known_at"
            | "recorded_at"
            | "observed_at"
            | "valid_from"
            | "valid_to"
            | "valid_until"
            | "superseded_at"
            | "stale_since"
            | "decided_at"
            | "processed_at"
    )
}

fn is_export_table(table: &str) -> bool {
    matches!(
        table,
        "source"
            | "episode"
            | "marker"
            | "ledger_event"
            | "authority_grant"
            | "authority_revocation"
            | "receipt"
            | "project"
            | "episode_project_relation"
            | "episode_marker_relation"
            | "epistemic_claim"
            | "belief"
            | "belief_revision"
            | "memory_item"
            | "memory_relation"
            | "access_principal"
            | "access_credential"
            | "access_grant"
            | "trace"
            | "proposal"
            | "predicate_definition"
            | "dimension_definition"
            | "context_pack"
            | "correction_idempotency"
            | "bounded_receipt"
            | "bounded_cas"
            | "bridge_intent"
            | "memory"
    )
}

fn restore_key(table: &str, record_id: &str) -> Result<String, ExportError> {
    let prefix = format!("{table}:");
    let suffix = record_id.strip_prefix(&prefix).ok_or_else(|| {
        ExportError::InvalidManifest(format!(
            "record ID {record_id:?} does not belong to {table}"
        ))
    })?;
    let suffix = suffix.strip_prefix('`').unwrap_or(suffix);
    let suffix = suffix.strip_suffix('`').unwrap_or(suffix);
    if suffix.is_empty()
        || !suffix.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.' | ':')
        })
    {
        return Err(ExportError::InvalidManifest(format!(
            "record ID {record_id:?} contains an unsafe record key"
        )));
    }
    Ok(suffix.to_owned())
}

fn object_to_json(object: surrealdb::types::Object) -> Value {
    Value::Object(
        object
            .into_inner()
            .into_iter()
            .map(|(key, value)| (key, value.into_json_value()))
            .collect(),
    )
}

/// Tables the export path's own migrate chain creates (source 1, memory_path
/// 2..3, memory 5, ledger 6, epistemic 9..12, authority 10, receipt 10 — the
/// export/restore init chain; bridge_intent 11 and identity 14 are NOT part
/// of it, so their tables may legitimately be absent on a fresh store).
const SUBSET_CHAIN_TABLES: [&str; 24] = [
    "source",
    "project",
    "episode",
    "marker",
    "episode_project",
    "episode_marker",
    "episode_project_relation",
    "episode_marker_relation",
    "memory",
    "ledger_event",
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
    "authority_grant",
    "authority_revocation",
    "receipt",
];

async fn select_table(
    store: &SurrealStore,
    table: &str,
    required: bool,
) -> Result<Vec<surrealdb::types::Object>, ExportError> {
    let missing_table = |_error: surrealdb::Error| {
        if required {
            Err(ExportError::MissingTable {
                table: table.to_owned(),
            })
        } else {
            Ok(Vec::new())
        }
    };
    let mut result = match store.query(format!("SELECT * FROM {table}")).await {
        Ok(result) => result,
        Err(error) if error.to_string().contains("does not exist") => {
            return missing_table(error);
        }
        Err(error) => return Err(ExportError::Query(error)),
    };
    match result.take(0) {
        Ok(records) => Ok(records),
        Err(error) if error.to_string().contains("does not exist") => missing_table(error),
        Err(error) => Err(ExportError::Query(error)),
    }
}

/// An authoritative observation point for change tracking.
///
/// In v1 this is a fenced export directory: the descriptor is the contract and a
/// directory is one implementation of it. An unfenced snapshot is *not*
/// authoritative for change tracking, because concurrent writers can commit
/// between the records it reads.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SnapshotDescriptor {
    /// Content address over every exported file, as recorded in the manifest.
    pub export_hash: String,
    pub generated_at: Option<String>,
    pub fenced: bool,
    pub fence_id: Option<String>,
    pub schema_version: Option<u64>,
    pub record_counts: BTreeMap<String, usize>,
    pub records: usize,
}

/// What changed between two snapshots.
///
/// Record ids only: a payload is fetched from either snapshot on demand rather
/// than retained twice, so the report stays small and nothing is duplicated out
/// of the canonical store. Ids are reported as `table:key` with the key
/// unquoted, matching how a restore reads an exported id; quote the key in
/// SurrealQL when it contains characters outside `[A-Za-z0-9_]`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ChangeSet {
    /// `export_hash` of the earlier snapshot.
    pub from: String,
    /// `export_hash` of the later snapshot.
    pub to: String,
    pub added: BTreeMap<String, Vec<String>>,
    pub removed: BTreeMap<String, Vec<String>>,
    pub changed: BTreeMap<String, Vec<String>>,
    /// True when a report list was bounded, so that list is a sample rather than
    /// the complete set of affected ids.
    pub truncated: bool,
}

/// Maximum affected record ids reported per table per category.
pub const CHANGE_REPORT_LIMIT: usize = 100;

/// Describe an export directory as an authoritative observation point.
pub async fn describe_snapshot(
    directory: impl AsRef<Path>,
) -> Result<SnapshotDescriptor, ExportError> {
    let contents = SurrealStore::read_export(directory.as_ref()).await?;
    Ok(contents.descriptor())
}

/// Report which records differ between two export directories.
///
/// Both directories are content-verified first, so a mismatched or truncated
/// snapshot is refused instead of producing a plausible partial answer. The
/// comparison is by exported record payload, which means idempotency and receipt
/// state are part of the change surface: a refused replay that stamped a receipt
/// shows up as a change, which is what an invalidation consumer needs to see.
pub async fn diff_snapshots(
    from: impl AsRef<Path>,
    to: impl AsRef<Path>,
) -> Result<ChangeSet, ExportError> {
    let before = SurrealStore::read_export(from.as_ref()).await?;
    let after = SurrealStore::read_export(to.as_ref()).await?;

    let before_records = record_map(&before);
    let after_records = record_map(&after);

    let mut change_set = ChangeSet {
        from: before.export_hash.clone(),
        to: after.export_hash.clone(),
        added: BTreeMap::new(),
        removed: BTreeMap::new(),
        changed: BTreeMap::new(),
        truncated: false,
    };

    for ((table, key), payload) in &after_records {
        match before_records.get(&(table.clone(), key.clone())) {
            None => push_change(&mut change_set.added, table, key, &mut change_set.truncated),
            Some(previous) if previous != payload => push_change(
                &mut change_set.changed,
                table,
                key,
                &mut change_set.truncated,
            ),
            Some(_) => {}
        }
    }
    for (table, key) in before_records.keys() {
        if !after_records.contains_key(&(table.clone(), key.clone())) {
            push_change(
                &mut change_set.removed,
                table,
                key,
                &mut change_set.truncated,
            );
        }
    }

    Ok(change_set)
}

type RecordMap = BTreeMap<(String, String), String>;

fn record_map(contents: &ExportContents) -> RecordMap {
    contents
        .records
        .iter()
        .map(|record| {
            (
                (record.table.clone(), record.key.clone()),
                record.record.to_string(),
            )
        })
        .collect()
}

fn push_change(
    target: &mut BTreeMap<String, Vec<String>>,
    table: &str,
    key: &str,
    truncated: &mut bool,
) {
    let entries = target.entry(table.to_owned()).or_default();
    if entries.len() < CHANGE_REPORT_LIMIT {
        entries.push(format!("{table}:{key}"));
    } else {
        *truncated = true;
    }
}

/// Fetch one record's exported payload from a snapshot directory.
///
/// A [`ChangeSet`] names removed records by id and names the snapshot they were
/// removed from, so this is how a consumer reads a removed record's last known
/// content. The persistence layer returns the record exactly as exported instead
/// of decoding domain semantics (subject, predicate, holder) for it.
pub async fn record_in_snapshot(
    directory: impl AsRef<Path>,
    table: &str,
    key: &str,
) -> Result<Option<Value>, ExportError> {
    let contents = SurrealStore::read_export(directory.as_ref()).await?;
    Ok(contents
        .records
        .iter()
        .find(|record| record.table == table && record.key == key)
        .map(|record| record.record.clone()))
}

#[cfg(test)]
mod principal_role_guard {
    use super::*;
    use serde_json::json;

    fn record(key: &str, record: Value) -> ExportRecord {
        ExportRecord {
            table: "access_principal".to_owned(),
            key: key.to_owned(),
            record,
        }
    }

    #[test]
    fn a_principal_without_a_role_is_refused_by_name() {
        let bare = record("principal:muse", json!({ "principal": "principal:muse" }));
        let error = require_principal_roles("access_principal", &[&bare])
            .expect_err("a roleless principal must be refused");
        let text = error.to_string();
        assert!(
            text.contains("principal:muse"),
            "refusal must name the record, got: {text}"
        );
        assert!(
            text.contains("operator-supplied role mapping"),
            "refusal must say what the operator has to do, got: {text}"
        );
    }

    #[test]
    fn a_null_role_is_refused_like_a_missing_one() {
        let null_role = record(
            "principal:lucy",
            json!({ "principal": "principal:lucy", "role": null }),
        );
        assert!(require_principal_roles("access_principal", &[&null_role]).is_err());
    }

    #[test]
    fn an_unrecognised_role_is_refused_at_restore_not_only_at_decode() {
        // Ember R2: presence-only checking restored `role: "superuser"` and then refused it at
        // decode, so restore was fail-open for garbage while read was fail-closed. The guard now
        // parses with the same strict parser the decoder uses.
        let poisoned = record(
            "principal:mallory",
            json!({ "principal": "principal:mallory", "role": "superuser" }),
        );
        let error = require_principal_roles("access_principal", &[&poisoned])
            .expect_err("an unparseable role must be refused");
        let text = error.to_string();
        assert!(
            text.contains("superuser"),
            "refusal must quote the offending value, got: {text}"
        );
        assert!(
            text.contains("operator-supplied role mapping"),
            "refusal must say what the operator has to do, got: {text}"
        );
    }

    #[test]
    fn a_principal_with_a_role_passes_and_other_tables_are_untouched() {
        let with_role = record(
            "principal:lucy",
            json!({ "principal": "principal:lucy", "role": "steward" }),
        );
        assert!(require_principal_roles("access_principal", &[&with_role]).is_ok());

        let memory = ExportRecord {
            table: "memory_item".to_owned(),
            key: "m1".to_owned(),
            record: json!({ "content": "no role here" }),
        };
        assert!(require_principal_roles("memory_item", &[&memory]).is_ok());
    }
}
