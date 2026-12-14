//! The logical export format, shared by store export and by conversion from a
//! foreign representation.
//!
//! One definition of the file grouping and hash order, because a writer that
//! emits a *nearly* right export is worse than one that emits none:
//! [`crate::SurrealStore::restore_from`] verifies a content hash over these exact
//! files in this exact order, so the grouping is a format contract, not an
//! implementation detail.

use std::{collections::BTreeMap, path::Path};

use chrono::Utc;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::export::{ExportError, ExportSummary};

pub const EXPORT_FORMAT: &str = "lantern-keeper-export-v1";

/// Files and the record families each one carries, in export and hash order.
pub const EXPORT_GROUPS: [(&str, &[&str]); 5] = [
    (
        "ledger.ndjson",
        &[
            "source",
            "episode",
            "marker",
            "ledger_event",
            "authority_grant",
            "authority_revocation",
            "receipt",
            // Durability and idempotency state. Omitting these let a restored
            // store silently re-accept replayed idempotency keys, so a migration
            // or recovery drill could double-apply a correction or a bounded
            // transition.
            "correction_idempotency",
            "bounded_receipt",
            "bounded_cas",
            "bridge_intent",
            "hosted_remember_replay",
            "hosted_history",
            "hosted_source_alias",
            // The access plane. Without these a native backup loses every
            // credential and grant, and a migrated enrolment arrives inert.
            "access_principal",
            "access_credential",
            "access_grant",
        ],
    ),
    ("projects.ndjson", &["project"]),
    (
        "relations.ndjson",
        &["episode_project_relation", "episode_marker_relation"],
    ),
    (
        "epistemic.ndjson",
        &[
            "epistemic_claim",
            "belief",
            "memory_item",
            "hosted_note",
            "memory_relation",
            "trace",
            "proposal",
            "predicate_definition",
            "dimension_definition",
            "belief_revision",
            "context_pack",
        ],
    ),
    ("memories.ndjson", &["memory"]),
];

/// One record destined for a logical export. `record` must carry a text `id`
/// whose key is safe for a restore (see the restore key rules).
#[derive(Debug, Clone)]
pub struct LogicalRecord {
    pub table: String,
    pub record: Value,
}

/// Write a content-addressed logical export from in-memory records.
///
/// Byte-compatible with [`crate::SurrealStore::export_to`]: the same file names,
/// the same per-file record order, and the same hash order, so a caller that
/// cannot read the store (a conversion from another representation) still
/// produces an export that `restore_from` accepts and that is indistinguishable
/// from a native one.
pub async fn write_logical_export(
    directory: impl AsRef<Path>,
    records: &[LogicalRecord],
    schema_version: Option<i64>,
    source_of_truth: &str,
    fence: Option<&str>,
) -> Result<ExportSummary, ExportError> {
    let directory = directory.as_ref().to_path_buf();
    tokio::fs::create_dir_all(&directory)
        .await
        .map_err(ExportError::Filesystem)?;

    let mut tables = Vec::new();
    let mut record_count = 0;
    let mut record_counts = BTreeMap::new();
    let mut export_hasher = Sha256::new();

    for (file_name, table_names) in EXPORT_GROUPS {
        let mut lines = Vec::new();
        for table in table_names {
            let matching = records
                .iter()
                .filter(|record| record.table == *table)
                .count();

            tables.push((*table).to_owned());
            record_count += matching;
            record_counts.insert((*table).to_owned(), matching);
            for record in records.iter().filter(|record| record.table == *table) {
                let mut line = Map::new();
                line.insert("table".to_owned(), Value::String((*table).to_owned()));
                line.insert("record".to_owned(), record.record.clone());
                lines.push(serde_json::to_string(&Value::Object(line)).map_err(ExportError::Json)?);
            }
        }

        let contents = if lines.is_empty() {
            String::new()
        } else {
            format!("{}\n", lines.join("\n"))
        };
        export_hasher.update(contents.as_bytes());
        tokio::fs::write(directory.join(file_name), contents)
            .await
            .map_err(ExportError::Filesystem)?;
    }

    let export_hash = format!("{:x}", export_hasher.finalize());

    let mut manifest = serde_json::json!({
        "format": EXPORT_FORMAT,
        "generated_at": Utc::now(),
        "source_of_truth": source_of_truth,
        "tables": tables,
        "record_count": record_count,
        "record_counts": record_counts,
        "schema_version": schema_version,
        "export_hash": export_hash,
        "files": [
            "manifest.json",
            "ledger.ndjson",
            "memories.ndjson",
            "relations.ndjson",
            "projects.ndjson",
            "epistemic.ndjson"
        ]
    });
    if let Some(fence_id) = fence {
        manifest["fenced"] = serde_json::json!(true);
        manifest["fence_id"] = serde_json::json!(fence_id);
    }
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(ExportError::Json)?;
    tokio::fs::write(directory.join("manifest.json"), manifest_bytes)
        .await
        .map_err(ExportError::Filesystem)?;

    // Transport metadata, NOT part of the logical manifest: pin exact bytes so
    // Git checkouts reproduce the export byte-for-byte under any core.autocrlf
    // setting. restore_from only reads files named in manifest["files"], so this
    // file cannot affect restore semantics or export_hash. Policy matches
    // scripts/lantern_git_export.py.
    tokio::fs::write(
        directory.join(".gitattributes"),
        "# Generated Lantern evidence: disable text/EOL conversion in this tree.\n* -text\n",
    )
    .await
    .map_err(ExportError::Filesystem)?;

    Ok(ExportSummary {
        format: EXPORT_FORMAT,
        directory,
        tables,
        record_count,
        record_counts,
        export_hash,
    })
}
