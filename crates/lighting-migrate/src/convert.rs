//! Deterministic conversion from a D1 export to a native logical export.
//!
//! The rule this module enforces: **a record is either converted with every field
//! accounted for, or refused with a named reason.** Nothing is dropped quietly, and
//! a field the native schema cannot carry is reported as a warning on a converted
//! record rather than pretended away.
//!
//! Two normalisations are load-bearing and are stated here rather than hidden:
//!
//! * **Timestamps** are normalised to RFC 3339 UTC. SQLite stores `2026-12-10
//!   12:00:00`; the native schema declares `datetime` and fails closed on a bare
//!   string, so an unparseable timestamp refuses the record instead of silently
//!   becoming text.
//! * **Record identity** is preserved where the exported id is safe for a restore,
//!   and derived deterministically from it otherwise. A derived id is always
//!   reported, never silent.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use lighting_store_surreal::LogicalRecord;
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::d1_sql::{D1Export, D1Row, D1Value};
use lighting_core::Scope;
use lighting_core::identity::{ScopeGrant, scope_fingerprint};
use lighting_store_surreal::identity_record_key;

/// Native schema version a converted export declares.
pub const NATIVE_SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Disposition {
    /// Every row of this family is carried into the named native table.
    Converted { native_table: String },
    /// No native home exists. Rows are counted and preserved in the source export.
    Incompatible { reason: String },
    /// Preserved as hosted evidence without asserting native provenance.
    Archived { reason: String },
    /// Recognised, but not a record family.
    Informational { reason: String },
    /// Not a family this converter knows. Treated as a refusal to convert.
    Unrecognised,
}

#[derive(Debug, Clone, Serialize)]
pub struct FamilyReport {
    pub d1_table: String,
    pub disposition: Disposition,
    pub rows_read: usize,
    pub rows_converted: usize,
    /// Rows also carried as verbatim hosted evidence in the recovery export.
    pub rows_archived: usize,
    /// Reason -> count. Non-zero means records were NOT converted.
    pub refused: BTreeMap<String, usize>,
    /// Reason -> count. Non-zero means records WERE converted with a stated limit.
    pub warnings: BTreeMap<String, usize>,
}

impl FamilyReport {
    fn rows_refused(&self) -> usize {
        self.refused.values().sum()
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ConversionReport {
    pub families: Vec<FamilyReport>,
    pub rows_read: usize,
    pub rows_converted: usize,
    pub rows_refused: usize,
    pub rows_incompatible: usize,
    pub rows_archived: usize,
    pub ignored_statements: usize,
}

#[derive(Debug, Clone)]
pub struct ConversionOutcome {
    pub records: Vec<LogicalRecord>,
    pub report: ConversionReport,
}

impl ConversionOutcome {
    /// True only when every row was either converted or belongs to a family the
    /// converter knowingly does not carry. A refusal always makes this false.
    pub fn is_complete(&self) -> bool {
        // Incompatible families are data the conversion does not carry, so a
        // conversion with any of them is not complete - --require-complete passing
        // while four families are declared incompatible would be a lie in the CLI's
        // own vocabulary.
        self.report.rows_refused == 0
            && self.report.rows_incompatible == 0
            && !self
                .report
                .families
                .iter()
                .any(|family| matches!(family.disposition, Disposition::Unrecognised))
    }

    /// True when converted records carry a stated fidelity limit.
    pub fn has_warnings(&self) -> bool {
        self.report
            .families
            .iter()
            .any(|family| family.warnings.values().any(|count| *count > 0))
    }
}

/// Convert a parsed D1 export into native logical records plus a full report.
pub fn convert_d1_export(export: &D1Export) -> ConversionOutcome {
    let mut records = Vec::new();
    let mut families = Vec::new();
    let sources = index_rows(export.rows("source"), "id");
    let scoped_notes = index_rows(export.rows("memory_item"), "id");

    let mut d1_tables: Vec<&String> = export.tables.keys().collect();
    d1_tables.sort();

    for d1_table in d1_tables {
        let rows = export.rows(d1_table);
        let mut family = match disposition_for(d1_table) {
            Some(disposition) => FamilyReport {
                d1_table: d1_table.clone(),
                disposition,
                rows_read: rows.len(),
                rows_converted: 0,
                rows_archived: 0,
                refused: BTreeMap::new(),
                warnings: BTreeMap::new(),
            },
            None => FamilyReport {
                d1_table: d1_table.clone(),
                disposition: Disposition::Unrecognised,
                rows_read: rows.len(),
                rows_converted: 0,
                rows_archived: 0,
                refused: BTreeMap::new(),
                warnings: BTreeMap::new(),
            },
        };

        if let Disposition::Converted { native_table } = family.disposition.clone() {
            for row in rows {
                let target = if d1_table == "memory_item" && text(row, "kind") == Some("note") {
                    "hosted_note"
                } else {
                    &native_table
                };
                let result = match target {
                    "hosted_note" => convert_hosted_note(row, &sources),
                    "hosted_remember_replay" => convert_hosted_replay(row, &scoped_notes, &sources),
                    "hosted_source_alias" => convert_hosted_source_alias(row, &sources),
                    "epistemic_claim" => convert_epistemic_claim_or_relation(row),
                    _ => convert_row(target, row),
                };
                match result {
                    Ok(outcome) => {
                        for warning in outcome.warnings {
                            *family.warnings.entry(warning.to_owned()).or_default() += 1;
                        }
                        // Silent-loss channel (Ember H2a): a real export carries every
                        // hosted column, and the converter reads a subset. Naming the
                        // unread ones turns "we mapped what we know" into a visible list
                        // instead of an assumption.
                        let consumed = consumed_columns(target);
                        for column in row.values.keys() {
                            if !consumed.contains(&column.as_str()) {
                                let reason = format!("unmodelled_column:{column}");
                                *family.warnings.entry(reason).or_default() += 1;
                            }
                        }
                        records.push(outcome.record);
                        family.rows_converted += 1;
                    }
                    Err(reason) => {
                        if matches!(
                            target,
                            "hosted_remember_replay"
                                | "hosted_source_alias"
                                | "belief"
                                | "epistemic_claim"
                        ) {
                            // Also carried verbatim as hosted evidence (and still counted
                            // refused): a row the native model cannot carry losslessly is
                            // evidence to preserve whole, never a row to drop silently.
                            records.push(archive_hosted_row(d1_table, row));
                            family.rows_archived += 1;
                        }
                        *family.refused.entry(reason).or_default() += 1;
                    }
                }
            }
        } else if matches!(
            family.disposition,
            Disposition::Archived { .. } | Disposition::Incompatible { .. }
        ) {
            for row in rows {
                if is_known_history_row(d1_table, row) {
                    records.push(archive_hosted_row(d1_table, row));
                    family.rows_archived += 1;
                } else if matches!(family.disposition, Disposition::Archived { .. }) {
                    *family
                        .refused
                        .entry("unrecognised_history_layout".to_owned())
                        .or_default() += 1;
                }
            }
        } else if matches!(family.disposition, Disposition::Unrecognised) && !rows.is_empty() {
            family
                .refused
                .insert("unrecognised_family".to_owned(), rows.len());
        }

        families.push(family);
    }

    // Reference checks. A revision whose belief is absent, or an episode whose
    // source is absent, is a dangling record. The native schema has no foreign key,
    // so it restores happily and looks fine; the point of this check is to make the
    // breakage visible instead of discovering it during a retrieval review. It is a
    // warning, not a refusal: dropping the row would lose history the operator may
    // still want while deciding whether the gap matters.
    let identity_set = |table: &str| -> std::collections::BTreeSet<String> {
        export
            .rows(table)
            .iter()
            .filter_map(|row| match row.values.get("id") {
                Some(D1Value::Text(value)) => Some(value.clone()),
                _ => None,
            })
            .collect()
    };
    let belief_identities = identity_set("belief");
    let source_identities = identity_set("source");
    let dangling =
        |table: &str, column: &str, known: &std::collections::BTreeSet<String>| -> usize {
            export
                .rows(table)
                .iter()
                .filter(|row| match row.values.get(column) {
                    Some(D1Value::Text(value)) => !value.is_empty() && !known.contains(value),
                    _ => false,
                })
                .count()
        };
    for family in &mut families {
        match family.d1_table.as_str() {
            "belief_revision" => {
                let count = dangling("belief_revision", "belief_id", &belief_identities);
                if count > 0 {
                    family
                        .warnings
                        .insert("dangling_belief_reference".to_owned(), count);
                }
            }
            "episode" => {
                let count = dangling("episode", "source_id", &source_identities);
                if count > 0 {
                    family
                        .warnings
                        .insert("dangling_source_reference".to_owned(), count);
                }
            }
            _ => {}
        }
    }

    // Only the families whose native `scope` is derived from payload can lose
    // tenancy through the payload; a revision snapshot has no native scope field,
    // so warning about it there would be noise that hides the real cases.
    for family in &mut families {
        if !matches!(
            family.d1_table.as_str(),
            "epistemic_claim" | "belief" | "memory_item"
        ) {
            family.warnings.remove("scope_absent_in_payload");
        }
    }

    // Duplicate native identity: two exported rows can map onto the same record id (an
    // active and a revoked credential sharing a fingerprint is the realistic case).
    // Restore aborts with a transaction error that names no record at all, so the
    // duplicate is refused here, counted, and the surviving row keeps its identity.
    let mut seen: std::collections::BTreeSet<(String, String)> = std::collections::BTreeSet::new();
    let mut deduped: Vec<LogicalRecord> = Vec::new();
    for record in records {
        let id = record
            .record
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if seen.insert((record.table.clone(), id)) {
            deduped.push(record);
        } else {
            if let Some(family) = families
                .iter_mut()
                .find(|family| match record.table.as_str() {
                    "hosted_note" => family.d1_table == "memory_item",
                    "hosted_remember_replay" => family.d1_table == "remember_idempotency",
                    "hosted_source_alias" => family.d1_table == "source_alias",
                    "memory_relation" => family.d1_table == "epistemic_claim",
                    "hosted_history" => {
                        record.record["family"].as_str() == Some(family.d1_table.as_str())
                    }
                    _ => family.d1_table == record.table,
                })
            {
                *family
                    .refused
                    .entry("duplicate_identity".to_owned())
                    .or_default() += 1;
                if record.table == "hosted_history" {
                    family.rows_archived = family.rows_archived.saturating_sub(1);
                } else {
                    family.rows_converted = family.rows_converted.saturating_sub(1);
                }
            }
        }
    }
    let records = deduped;

    let report = ConversionReport {
        rows_read: families.iter().map(|family| family.rows_read).sum(),
        rows_converted: families.iter().map(|family| family.rows_converted).sum(),
        rows_refused: families.iter().map(FamilyReport::rows_refused).sum(),
        rows_incompatible: families
            .iter()
            .filter(|family| matches!(family.disposition, Disposition::Incompatible { .. }))
            .map(|family| family.rows_read)
            .sum(),
        rows_archived: families.iter().map(|family| family.rows_archived).sum(),
        ignored_statements: export.ignored_statements,
        families,
    };

    ConversionOutcome { records, report }
}

fn disposition_for(d1_table: &str) -> Option<Disposition> {
    let converted = |native: &str| {
        Some(Disposition::Converted {
            native_table: native.to_owned(),
        })
    };
    let incompatible = |reason: &str| {
        Some(Disposition::Incompatible {
            reason: reason.to_owned(),
        })
    };

    let archived = |reason: &str| {
        Some(Disposition::Archived {
            reason: reason.to_owned(),
        })
    };

    match d1_table {
        "source" => converted("source"),
        "episode" => converted("episode"),
        "epistemic_claim" => converted("epistemic_claim"),
        "belief" => converted("belief"),
        // Native BeliefRevision requires a trace_id and a transition_type that the hosted
        // row simply does not carry. Inventing them would fabricate provenance - the exact
        // thing identity-verbatim exists to prevent. Preserve its original evidence.
        "belief_revision" => archived(
            "native BeliefRevision requires trace_id and transition_type; the hosted row
             carries neither, and synthesising them would fabricate provenance",
        ),
        "trace" => converted("trace"),
        "memory_item" => converted("memory_item"),
        "correction_idempotency" => converted("correction_idempotency"),
        "remember_idempotency" => converted("hosted_remember_replay"),
        "mutation_receipt" => archived(
            "native receipt is a hash-chained record (receipt_hash plus \
             previous_receipt_hash); the hosted row carries no hashes, and \
             synthesising them would fabricate tamper evidence",
        ),
        "access_principal" | "access_credential" | "access_grant" => converted(d1_table),
        "access_idempotency" => incompatible(
            "control-plane replay receipts have no native family; the operation they \
             guard is a grant mutation, and inventing a receipt chain for it would \
             claim tamper evidence the hosted row never carried",
        ),
        "source_alias" => converted("hosted_source_alias"),
        "schema_meta" => Some(Disposition::Informational {
            reason: "a schema marker, not a record family".to_owned(),
        }),
        _ => None,
    }
}

fn index_rows<'a>(rows: &'a [D1Row], column: &str) -> BTreeMap<&'a str, Option<&'a D1Row>> {
    let mut indexed = BTreeMap::new();
    for row in rows {
        if let Some(id) = text(row, column) {
            indexed
                .entry(id)
                .and_modify(|record| *record = None)
                .or_insert(Some(row));
        }
    }
    indexed
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn hosted_scope_hash(row: &D1Row) -> Result<String, String> {
    let scope = required_text(row, "scope_hash")?;
    if !is_sha256(&scope) {
        return Err("noncanonical_hosted_scope_hash".to_owned());
    }
    Ok(scope)
}

fn hosted_record(table: &str, key: &str, mut object: Map<String, Value>) -> RowOutcome {
    object.insert("id".to_owned(), record_id_string(table, key).into());
    RowOutcome {
        record: LogicalRecord {
            table: table.to_owned(),
            record: Value::Object(object),
        },
        warnings: Vec::new(),
    }
}

fn host_note_bytes(
    row: &D1Row,
    sources: &BTreeMap<&str, Option<&D1Row>>,
) -> Result<(String, String), String> {
    let content = required_text(row, "content")?;
    if text(row, "payload") != Some(&content) {
        return Err("hosted_note_payload_content_disagreement".to_owned());
    }
    let source = required_text(row, "source_id")?;
    let source_row = sources
        .get(source.as_str())
        .copied()
        .flatten()
        .ok_or_else(|| "hosted_note_source_unresolved".to_owned())?;
    if !restore_safe(&source)
        || text(source_row, "content") != Some(&content)
        || convert_row("source", source_row).is_err()
    {
        return Err("hosted_note_source_unverified".to_owned());
    }
    Ok((source, content))
}

fn convert_hosted_note(
    row: &D1Row,
    sources: &BTreeMap<&str, Option<&D1Row>>,
) -> Result<RowOutcome, String> {
    let id = required_text(row, "id")?;
    if !restore_safe(&id) {
        return Err("hosted_note_id_not_restore_safe".to_owned());
    }
    let (source, content) = host_note_bytes(row, sources)?;
    let mut object = Map::new();
    object.insert("scope_hash".to_owned(), hosted_scope_hash(row)?.into());
    object.insert("content".to_owned(), content.clone().into());
    object.insert("payload".to_owned(), content.into());
    object.insert("kind".to_owned(), "note".into());
    object.insert("actor".to_owned(), required_text(row, "actor")?.into());
    object.insert("source_id".to_owned(), source.into());
    object.insert(
        "salience".to_owned(),
        required_float(row, "salience")?.into(),
    );
    object.insert(
        "archived".to_owned(),
        required_bool(row, "archived")?.into(),
    );
    object.insert(
        "created_at".to_owned(),
        required_timestamp(row, "created_at")?.into(),
    );
    Ok(hosted_record("hosted_note", &id, object))
}

fn convert_hosted_replay(
    row: &D1Row,
    notes: &BTreeMap<&str, Option<&D1Row>>,
    sources: &BTreeMap<&str, Option<&D1Row>>,
) -> Result<RowOutcome, String> {
    let scope = hosted_scope_hash(row)?;
    let principal = required_text(row, "principal")?;
    let caller_key = required_text(row, "idempotency_key")?;
    let key = required_text(row, "key")?;
    let payload_hash = required_text(row, "payload_hash")?;
    let result_json = required_text(row, "result_json")?;
    let created_at = required_timestamp(row, "created_at")?;
    if key != lighting_store_d1::idempotency_composite_key(&principal, &scope, &caller_key) {
        return Err("hosted_replay_key_disagreement".to_owned());
    }
    let envelope = lighting_store_d1::WRITE_ENVELOPE_VERSION;
    let result: Value = serde_json::from_str(&result_json)
        .map_err(|_| "hosted_replay_result_not_json".to_owned())?;
    let memory_id = lantern_mcp_core::deterministic_id("memory", &key, &payload_hash);
    let receipt_id = lantern_mcp_core::deterministic_id("receipt", &key, &payload_hash);
    if result["memory_id"].as_str() != Some(&memory_id)
        || result["receipt_id"].as_str() != Some(&receipt_id)
        || result["scope_hash"].as_str() != Some(&scope)
        || result["envelope_version"].as_str() != Some(envelope)
        || result["accepted_at"]
            .as_str()
            .and_then(normalize_timestamp)
            .as_ref()
            != Some(&created_at)
        || result["replayed"].as_bool() != Some(false)
    {
        return Err("hosted_replay_envelope_disagreement".to_owned());
    }
    let note = notes
        .get(memory_id.as_str())
        .copied()
        .flatten()
        .filter(|note| text(note, "kind") == Some("note"))
        .ok_or_else(|| "hosted_replay_note_unresolved".to_owned())?;
    let projection = convert_hosted_note(note, sources)?.record.record;
    let content_hash = lantern_mcp_core::sha256_hex(
        projection["content"]
            .as_str()
            .expect("validated note content"),
    );
    if projection["scope_hash"].as_str() != Some(&scope)
        || projection["actor"].as_str() != Some(&principal)
        || projection["created_at"].as_str() != Some(&created_at)
        || projection["source_id"] != result["source_id"]
        || projection["source_id"].as_str() != Some(&content_hash[..32])
        || lantern_mcp_core::remember_payload_hash(envelope, &key, &content_hash) != payload_hash
    {
        return Err("hosted_replay_note_disagreement".to_owned());
    }
    let id = lantern_mcp_core::sha256_hex(&key);
    let object = serde_json::json!({
        "key": key, "principal": principal, "scope_hash": scope, "idempotency_key": caller_key,
        "payload_hash": payload_hash, "result_json": result_json, "created_at": created_at,
    });
    Ok(hosted_record(
        "hosted_remember_replay",
        &id,
        object.as_object().expect("literal object").clone(),
    ))
}

fn convert_epistemic_claim_or_relation(row: &D1Row) -> Result<RowOutcome, String> {
    if let Some(raw_payload) = text(row, "payload")
        && let Ok(row_id) = required_text(row, "id")
    {
        if let Ok(claim) = serde_json::from_str::<lighting_core::Claim>(raw_payload)
            && claim.id.as_str() == row_id
        {
            if let Some(col_subject) = text(row, "subject_key")
                && !col_subject.is_empty()
                && col_subject != claim.subject_key
            {
                return Err("semantic_key_disagreement".to_owned());
            }
            if let Some(col_status) = text(row, "predicate_status") {
                let matches = matches!(
                    (
                        col_status.to_ascii_lowercase().as_str(),
                        claim.predicate_status
                    ),
                    ("unmapped", lighting_core::PredicateStatus::Unmapped)
                        | (
                            "candidate" | "proposed",
                            lighting_core::PredicateStatus::Candidate
                        )
                        | (
                            "resolved" | "accepted",
                            lighting_core::PredicateStatus::Resolved
                        )
                );
                if !matches {
                    return Err("status_key_disagreement".to_owned());
                }
            }
            let object = serde_json::json!({
                "id": record_id_string("epistemic_claim", claim.id.as_str()),
                "payload": raw_payload,
                "dedupe_key": claim.dedupe_key,
                "created_at": claim.created_at.to_rfc3339(),
            });
            return Ok(RowOutcome {
                record: LogicalRecord {
                    table: "epistemic_claim".to_owned(),
                    record: object,
                },
                warnings: Vec::new(),
            });
        }
        if let Ok(relation) = serde_json::from_str::<lighting_core::GraphRelation>(raw_payload)
            && relation.id.as_str() == row_id
        {
            let object = serde_json::json!({
                "id": record_id_string("memory_relation", relation.id.as_str()),
                "payload": raw_payload,
                "dedupe_key": relation.dedupe_key,
                "in_id": relation.in_id,
                "out_id": relation.out_id,
                "resolved": relation.resolved,
                "created_at": relation.created_at.to_rfc3339(),
            });
            return Ok(RowOutcome {
                record: LogicalRecord {
                    table: "memory_relation".to_owned(),
                    record: object,
                },
                warnings: vec!["routed_to_memory_relation"],
            });
        }
    }
    convert_row("epistemic_claim", row)
}

fn convert_hosted_source_alias(
    row: &D1Row,
    sources: &BTreeMap<&str, Option<&D1Row>>,
) -> Result<RowOutcome, String> {
    let scope_hash = hosted_scope_hash(row)?;
    let alias_norm = lighting_store_d1::normalize_alias(&required_text(row, "alias_norm")?);
    if alias_norm.is_empty() {
        return Err("hosted_source_alias_empty".to_owned());
    }
    let source_id = required_text(row, "source_id")?;
    if !restore_safe(&source_id)
        || !sources
            .get(source_id.as_str())
            .copied()
            .flatten()
            .is_some_and(|source_row| convert_row("source", source_row).is_ok())
    {
        return Err("hosted_source_alias_source_unresolved".to_owned());
    }
    let created_at = required_timestamp(row, "created_at")?;
    let id = lantern_mcp_core::sha256_hex(&format!("{scope_hash}|{alias_norm}|{source_id}"));
    let object = serde_json::json!({
        "scope_hash": scope_hash,
        "alias_norm": alias_norm,
        "source_id": source_id,
        "created_at": created_at,
    });
    Ok(hosted_record(
        "hosted_source_alias",
        &id,
        object.as_object().expect("literal object").clone(),
    ))
}

fn archive_hosted_row(family: &str, row: &D1Row) -> LogicalRecord {
    let source_row: Map<String, Value> = row
        .values
        .iter()
        .map(|(name, value)| (name.clone(), value.as_json()))
        .collect();
    let id =
        lantern_mcp_core::sha256_hex(&format!("{family}:{}", Value::Object(source_row.clone())));
    let object = Map::from_iter([
        ("family".to_owned(), family.into()),
        ("source_row".to_owned(), Value::Object(source_row)),
    ]);
    hosted_record("hosted_history", &id, object).record
}

fn is_known_history_row(family: &str, row: &D1Row) -> bool {
    let shape: &[&str] = match family {
        "belief_revision" => &[
            "id",
            "belief_id",
            "from_updated_at",
            "payload",
            "created_at",
        ],
        "mutation_receipt" => &[
            "receipt_id",
            "envelope_version",
            "principal",
            "scope_hash",
            "payload_hash",
            "staged",
            "accepted_at",
        ],
        "access_idempotency" => &[
            "key",
            "principal",
            "request_kind",
            "payload_hash",
            "result_json",
            "created_at",
        ],
        "source_alias" => &["scope_hash", "alias_norm", "source_id", "created_at"],
        _ => return false,
    };
    shape.iter().all(|name| row.values.contains_key(*name))
}

struct RowOutcome {
    record: LogicalRecord,
    warnings: Vec<&'static str>,
}

/// Validate a rebuilt payload against its native type.
///
/// The decode guard is what makes a wrong mapping harmless: it degrades to a counted
/// refusal instead of a store full of rows that native reads cannot decode (Ember F1).
fn require_decodes(payload: String, family: &str) -> Result<String, String> {
    let ok = match family {
        "epistemic_claim" => payload_decodes::<lighting_core::Claim>(&payload),
        "belief" => payload_decodes::<lighting_core::Belief>(&payload),
        "belief_revision" => payload_decodes::<lighting_core::BeliefRevision>(&payload),
        "memory_item" => payload_decodes::<lighting_core::MemoryItem>(&payload),
        _ => true,
    };
    if ok {
        Ok(payload)
    } else {
        Err(format!("payload_not_native_{family}"))
    }
}

/// Build a native `Claim` payload from a hosted row, per Mimo's three decisions:
/// the D1 id is embedded verbatim as canonical identity; the payload wins over a
/// disagreeing column, and a disagreement about the semantic key is a refusal rather
/// than a silent choice; absent hosted fields get a documented default, never an
/// invention that looks like data.
/// Build a native `Belief` payload from a hosted row, per Mimo's state-vocabulary decision.
///
/// `sound → active`. Hosted state `stale` becomes native state `active` **plus** the native
/// staleness triple preserved verbatim — never native `disputed`, because disputed means
/// "contested by a claim" and drives challenger/conflict semantics, so mapping staleness
/// onto it would make every stale row read as a live dispute.
///
/// Unknown hosted state vocabulary refuses by name rather than defaulting: a belief is a
/// truth claim, and inventing its state is the one thing this converter must not do.
/// Native `Scope` is string->string. A payload/column scope that is an object of
/// strings carries over verbatim; a present-but-unrepresentable scope (non-object,
/// or non-string values) refuses by name so the caller preserves the row verbatim
/// instead of silently dropping scope entries. Absent scope stays the empty object.
fn belief_scope_value(payload: &Value, row: &D1Row) -> Result<Value, String> {
    fn string_object(value: &Value) -> Option<Value> {
        let object = value.as_object()?;
        if object.values().all(|entry| entry.is_string()) {
            Some(value.clone())
        } else {
            None
        }
    }
    if let Some(scope) = payload.get("scope")
        && let Some(object) = string_object(scope)
    {
        return Ok(object);
    }
    if let Some(raw) = text(row, "scope")
        && let Ok(parsed) = serde_json::from_str::<Value>(raw)
        && let Some(object) = string_object(&parsed)
    {
        return Ok(object);
    }
    let payload_present = payload.get("scope").is_some_and(|scope| !scope.is_null());
    if payload_present || text(row, "scope").is_some() {
        return Err("belief_scope_unrepresentable".to_owned());
    }
    Ok(Value::Object(serde_json::Map::new()))
}

fn transform_belief(row: &D1Row) -> Result<String, String> {
    let hosted = required_text(row, "payload")?;
    let payload: Value =
        serde_json::from_str(&hosted).map_err(|_| "payload_not_json".to_owned())?;

    // Scope disagreement (Ember H2b, the part I had left open): the payload's scope and the
    // hosted scope column can disagree, and taking the payload silently would let the
    // tenancy a record lands in differ from the tenancy the host recorded. A scope is not a
    // tidiness detail - it decides who can read the record - so a disagreement refuses.
    if let (Some(payload_scope), Some(column_scope)) = (
        payload.get("scope").filter(|scope| scope.is_object()),
        text(row, "scope").and_then(|raw| serde_json::from_str::<Value>(raw).ok()),
    ) && payload_scope != &column_scope
    {
        return Err("scope_disagreement".to_owned());
    }
    let id = required_text(row, "id")?;
    let hosted_state = required_text(row, "state")?;
    let column_stale = required_bool(row, "stale").unwrap_or(false);
    // Hosted exports capitalise this vocabulary ("Active"); the native-payload
    // path already matches case-insensitively. Same words, case only - mapping
    // them is lossless, inventing a state for genuinely unknown words is not.
    let state_key = hosted_state.to_ascii_lowercase();
    let (state, stale) = match state_key.as_str() {
        "sound" => ("active", column_stale),
        "stale" => ("active", true),
        "active" | "superseded" | "archived" => (state_key.as_str(), column_stale),
        _ => return Err(format!("belief_state_unmapped:{hosted_state}")),
    };

    let scope = belief_scope_value(&payload, row)?;
    let scope_hash = {
        let normalised: Scope = scope
            .as_object()
            .map(|object| {
                object
                    .iter()
                    .filter_map(|(key, value)| {
                        value.as_str().map(|value| (key.clone(), value.to_owned()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        lighting_core::scope_hash(&normalised)
    };

    let updated_at = required_timestamp(row, "updated_at")?;
    let known_from = match payload.get("known_from").and_then(Value::as_str) {
        Some(raw) => {
            normalize_timestamp(raw).ok_or_else(|| "belief_known_from_unparseable".to_owned())?
        }
        None => updated_at.clone(),
    };
    let created_at = match payload.get("created_at").and_then(Value::as_str) {
        Some(raw) => {
            normalize_timestamp(raw).ok_or_else(|| "belief_created_at_unparseable".to_owned())?
        }
        None => updated_at.clone(),
    };
    // Hosted has no trust-class column. The honest value for a record that arrived BY
    // MIGRATION is native `TrustClass::MigratedCanonical` — the enum's own encoding for
    // exactly that, and a marker a consumer can CHECK instead of inferring provenance from
    // absence. Mimo's hazard, recorded here because it is the reason for the choice: an empty
    // native revision graph must never be read as "this key never changed", so a migrated
    // belief has to be identifiable as migrated rather than indistinguishable from an
    // ordinary belief that simply has no history.
    // A hosted trust_class outside the native vocabulary becomes native
    // `unknown` - uncertainty preserved explicitly, never upgraded to trust.
    let trust_class = match payload.get("trust_class").and_then(Value::as_str) {
        Some(raw)
            if matches!(
                raw.to_ascii_lowercase().as_str(),
                "direct"
                    | "derived"
                    | "migrated_canonical"
                    | "historical"
                    | "hypothesis"
                    | "unknown"
            ) =>
        {
            Value::String(raw.to_ascii_lowercase())
        }
        Some(_) => Value::String("unknown".to_owned()),
        None => Value::String("migrated_canonical".to_owned()),
    };
    let confidence = match payload.get("confidence") {
        Some(value) if value.is_number() => value.clone(),
        _ => serde_json::json!(0.5),
    };

    let native = serde_json::json!({
        "id": id,
        "holder_key": required_text(row, "holder_key")?,
        "subject_key": required_text(row, "subject_key")?,
        "predicate_key": required_text(row, "predicate_key")?,
        "current_value": required_text(row, "current_value")?,
        "scope": scope,
        "scope_hash": scope_hash,
        "state": state,
        "confidence": confidence,
        "trust_class": trust_class,
        "known_from": known_from,
        "known_to": Value::Null,
        "valid_from": Value::Null,
        "valid_to": Value::Null,
        "stale": stale,
        "stale_since": text(row, "stale_since")
            .and_then(normalize_timestamp)
            .map(Value::String),
        "stale_reason": text(row, "stale_reason"),
        "dependency_generation": required_int(row, "dependency_generation").unwrap_or(0),
        "created_at": created_at,
        "updated_at": updated_at,
    });
    Ok(native.to_string())
}

/// Build a native `MemoryItem` payload from a hosted row.
///
/// Two things here are deliberate rather than convenient:
///
/// * `scope` comes from `payload.scope` when it is an object, and stays `None` otherwise. The
///   native doctrine is that an unbound record is EXCLUDED from every scoped read rather than
///   defaulting to visible, and `scope_key` is therefore left absent too — deriving one here
///   would duplicate lighting-core's normalisation and quietly make migrated records visible
///   to scoped callers they were never granted to.
/// * `visible_to_holders` is empty, which the codebase uses for "grants nobody extra
///   visibility".
fn transform_memory_item(row: &D1Row, dedupe_key: &str) -> Result<String, String> {
    let hosted = required_text(row, "payload")?;
    let payload: Value =
        serde_json::from_str(&hosted).map_err(|_| "payload_not_json".to_owned())?;

    let id = required_text(row, "id")?;
    // Scope binding from the payload, using lighting_core's own normalisation: `scope_key` is
    // defined as the hash of the normalised scope, so it is derived exactly as the native
    // capture path derives it. Without it a migrated item is excluded from every scoped read
    // (Ember F-A3), which would make migrated lessons vanish from scoped packs entirely.
    let (scope, scope_key) = match payload.get("scope").filter(|scope| scope.is_object()) {
        Some(raw) => {
            let mut map: Scope = Scope::new();
            if let Some(object) = raw.as_object() {
                for (key, value) in object {
                    if let Some(value) = value.as_str() {
                        map.insert(key.clone(), value.to_owned());
                    }
                }
            }
            let normalised =
                lighting_core::normalize_scope(&map).map_err(|_| "scope_invalid".to_owned())?;
            let hash = lighting_core::scope_hash(&normalised);
            let rendered = Value::Object(
                normalised
                    .into_iter()
                    .map(|(key, value)| (key, Value::String(value)))
                    .collect(),
            );
            (Some(rendered), Some(hash))
        }
        None => (None, None),
    };
    // The hosted `scope_hash` column is NOT comparable with lighting_core::scope_hash: they
    // are different hash functions over the same scope (the hosted column is a synthetic
    // sh_* value), so comparing them refuses every real row. That is a check that always
    // fires, which is not a check. The native hash is derived from the payload scope - the
    // authority - and the hosted column is ignored deliberately. If a future hosted export
    // ever carries a lighting_core-style hash, a comparison can be reintroduced with evidence
    // that the two are the same function.

    let native = serde_json::json!({
        "id": id,
        "episode_id": payload.get("episode_id").cloned().unwrap_or(Value::Null),
        "source_id": payload.get("source_id").cloned().unwrap_or(Value::Null),
        "kind": required_text(row, "kind")?,
        "content": required_text(row, "content")?,
        "originator_actor_id": payload.get("originator_actor_id").cloned().unwrap_or(Value::Null),
        "transmitter_actor_id": payload.get("transmitter_actor_id").cloned().unwrap_or(Value::Null),
        "holder_actor_id": payload.get("holder_actor_id").cloned().unwrap_or(Value::Null),
        "scope": scope,
        "visible_to_holders": [],
        "scope_key": scope_key,
        "salience": required_float(row, "salience")?,
        "reinforcement_count": 0,
        "last_reinforced_at": Value::Null,
        "pinned": false,
        "archived": required_bool(row, "archived").unwrap_or(false),
        "created_at": required_timestamp(row, "created_at")?,
        "dedupe_key": dedupe_key,
    });
    Ok(native.to_string())
}

fn transform_claim(row: &D1Row) -> Result<String, String> {
    let hosted = required_text(row, "payload")?;
    let payload: Value =
        serde_json::from_str(&hosted).map_err(|_| "payload_not_json".to_owned())?;

    let id = required_text(row, "id")?;
    let value_text = required_text(row, "value")?;

    let payload_subject = payload
        .get("subject")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let column_subject = text(row, "subject_key").map(str::to_owned);
    // subject|predicate is the grouping key for targeted invalidation, so a
    // silent winner here would let two paths disagree about a record's group.
    if let (Some(payload_subject), Some(column_subject)) = (&payload_subject, &column_subject)
        && payload_subject != column_subject
    {
        return Err("semantic_key_disagreement".to_owned());
    }
    let subject_key = payload_subject
        .or(column_subject)
        .ok_or_else(|| "missing_subject_key".to_owned())?;

    // Native scope is string->string (and scope_hash below already hashes only
    // the string entries): keep exactly those entries. A present non-object
    // scope cannot be represented without inventing keys, so it refuses by
    // name and the caller preserves the row verbatim.
    let scope = match payload.get("scope") {
        None | Some(Value::Null) => Value::Object(serde_json::Map::new()),
        Some(Value::Object(object)) => Value::Object(
            object
                .iter()
                .filter(|(_, value)| value.is_string())
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        ),
        Some(_) => return Err("claim_scope_unrepresentable".to_owned()),
    };
    let scope_hash = {
        let normalised: Scope = scope
            .as_object()
            .map(|object| {
                object
                    .iter()
                    .filter_map(|(key, value)| {
                        value.as_str().map(|value| (key.clone(), value.to_owned()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        lighting_core::scope_hash(&normalised)
    };

    let predicate_key = text(row, "predicate_key").map(str::to_owned);
    // Mimo decision: proposed -> Candidate, accepted -> Resolved only when the row
    // actually carries a confirmed registry key (native semantics are Resolved iff a
    // registry predicate_key is present). A row whose columns contradict its own status
    // is refused by name rather than mapped to whichever field happens to be populated.
    // Both documented vocabularies (hosted proposed/accepted and native
    // candidate/resolved/unmapped - the pairing the native-payload path above
    // already accepts), matched case-insensitively under the same consistency
    // guards: resolved requires a registry key, unmapped requires its absence.
    let predicate_status =
        match text(row, "predicate_status").map(|status| status.to_ascii_lowercase()) {
            Some(status) if status == "accepted" || status == "resolved" => {
                if predicate_key.as_deref().map(str::is_empty).unwrap_or(true) {
                    return Err("status_key_disagreement".to_owned());
                }
                "resolved"
            }
            Some(status) if status == "proposed" || status == "candidate" => {
                if predicate_key.is_none() && text(row, "predicate_candidate").is_none() {
                    return Err("status_candidate_missing".to_owned());
                }
                "candidate"
            }
            Some(status) if status == "unmapped" => {
                if predicate_key.as_deref().is_some_and(|key| !key.is_empty()) {
                    return Err("status_key_disagreement".to_owned());
                }
                "unmapped"
            }
            // Unknown or absent hosted vocabulary is a refusal, never a silent default:
            // guessing here would write a status the host never asserted.
            _ => return Err("predicate_status_unmapped".to_owned()),
        };
    let dedupe_key = format!(
        "{}|{}|{}|{}",
        subject_key,
        predicate_key.as_deref().unwrap_or(""),
        scope_hash,
        value_text
    );

    let speaker = text(row, "speaker_actor_id").map(str::to_owned);
    let originator = payload
        .get("originator_actor_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| speaker.clone())
        .ok_or_else(|| "missing_originator_actor_id".to_owned())?;
    let speaker = speaker.unwrap_or_else(|| originator.clone());

    let confidence = match payload.get("confidence") {
        Some(value) if value.is_number() => value.clone(),
        _ => serde_json::json!(0.5),
    };
    let stance = match payload.get("stance").and_then(Value::as_str) {
        Some(raw)
            if matches!(
                raw.to_ascii_lowercase().as_str(),
                "neutral" | "endorsing" | "rejecting" | "unobserved" | "uncertain"
            ) =>
        {
            Value::String(raw.to_ascii_lowercase())
        }
        _ => Value::String("unobserved".to_owned()),
    };

    let native = serde_json::json!({
        "id": id,
        "episode_id": text(row, "episode_id"),
        "source_id": text(row, "source_id"),
        "evidence_span": Value::Null,
        "subject_key": subject_key,
        "predicate_key": predicate_key,
        "predicate_candidate": text(row, "predicate_candidate"),
        "predicate_status": predicate_status,
        "value": value_text,
        "scope": scope,
        "scope_hash": scope_hash,
        "polarity": required_bool(row, "polarity").unwrap_or(true),
        "originator_actor_id": originator,
        "speaker_actor_id": speaker,
        "transmitter_actor_id": text(row, "transmitter_actor_id"),
        "holder_actor_id": text(row, "holder_actor_id"),
        "stance": stance,
        "framing_path": [],
        "confidence": confidence,
        "known_at": required_timestamp(row, "known_at")
            .or_else(|_| required_timestamp(row, "created_at"))?,
        "valid_from": Value::Null,
        "valid_to": Value::Null,
        // Provenance, not invention: the D1 converter extracted these records.
        "extractor": "d1-import",
        "extractor_version": "1",
        "created_at": required_timestamp(row, "created_at")?,
        "dedupe_key": dedupe_key,
    });
    Ok(native.to_string())
}

/// Hosted columns this converter actually reads, per family.
///
/// Anything else in a real export is reported as `unmodelled_column:<name>` rather than
/// ignored. Several hosted columns are genuinely recoverable from the payload (subject,
/// predicate, holder) and several are not (scope_hash, predicate_status); the report now
/// says which rather than leaving an operator to diff two schemas by hand.
fn consumed_columns(native_table: &str) -> &'static [&'static str] {
    match native_table {
        "source" => &[
            "id",
            "kind",
            "title",
            "content",
            "fingerprint",
            "created_at",
        ],
        "episode" => &[
            "id",
            "title",
            "source_id",
            "start_byte",
            "end_byte",
            "created_at",
            "project_id",
        ],
        // Kept in step with transform_claim: a column it reads is modelled, and a
        // list that lags the transform reports noise instead of loss.
        "epistemic_claim" => &[
            "id",
            "payload",
            "dedupe_key",
            "created_at",
            "value",
            "subject_key",
            "predicate_key",
            "predicate_candidate",
            "predicate_status",
            "episode_id",
            "source_id",
            "speaker_actor_id",
            "transmitter_actor_id",
            "holder_actor_id",
            "polarity",
            "known_at",
        ],
        // Kept in step with transform_belief, for the same reason as claims.
        "belief" => &[
            "id",
            "payload",
            "state",
            "stale",
            "updated_at",
            "holder_key",
            "subject_key",
            "predicate_key",
            "current_value",
            "scope",
            "stale_since",
            "stale_reason",
            "dependency_generation",
        ],
        "belief_revision" => &[
            "id",
            "payload",
            "belief_id",
            "created_at",
            "from_updated_at",
        ],
        "trace" => &["id", "payload", "created_at"],
        "memory_item" => &[
            "id",
            // Read by transform_memory_item for the native `kind`, so its absence here was a
            // false `unmodelled_column:kind` warning on every memory row (Ember F-A4b).
            "kind",
            "payload",
            "content",
            "archived",
            "salience",
            "created_at",
        ],
        "correction_idempotency" => &["key", "payload_hash", "result_json", "created_at"],
        "access_principal" => &[
            "principal",
            "state",
            "revision",
            "updated_at",
            "workshop_steward",
            "cas_nonce",
        ],
        "access_credential" => &[
            "token_sha256",
            "principal",
            "state",
            "created_at",
            "revoked_at",
        ],
        "access_grant" => &["principal", "scope_json", "can_read", "can_write"],
        "hosted_note" => &[
            "id",
            "scope_hash",
            "content",
            "kind",
            "salience",
            "archived",
            "payload",
            "created_at",
            "source_id",
            "actor",
        ],
        "hosted_remember_replay" => &[
            "key",
            "principal",
            "scope_hash",
            "idempotency_key",
            "payload_hash",
            "result_json",
            "created_at",
        ],
        "hosted_source_alias" => &["scope_hash", "alias_norm", "source_id", "created_at"],
        _ => &[],
    }
}

fn convert_row(native_table: &str, row: &D1Row) -> Result<RowOutcome, String> {
    let mut warnings = Vec::new();
    let mut object = Map::new();

    match native_table {
        "source" => {
            object.insert("kind".to_owned(), required_text(row, "kind")?.into());
            object.insert("title".to_owned(), required_text(row, "title")?.into());
            object.insert("content".to_owned(), required_text(row, "content")?.into());
            object.insert(
                "fingerprint".to_owned(),
                required_text(row, "fingerprint")?.into(),
            );
            object.insert(
                "created_at".to_owned(),
                required_timestamp(row, "created_at")?.into(),
            );
        }
        "episode" => {
            object.insert("title".to_owned(), required_text(row, "title")?.into());
            object.insert(
                "source_id".to_owned(),
                required_text(row, "source_id")?.into(),
            );
            object.insert(
                "start_byte".to_owned(),
                required_int(row, "start_byte")?.into(),
            );
            object.insert("end_byte".to_owned(), required_int(row, "end_byte")?.into());
            object.insert(
                "created_at".to_owned(),
                required_timestamp(row, "created_at")?.into(),
            );
            if text(row, "project_id").is_some_and(|value| !value.is_empty()) {
                // The hosted export has no project family at all, so this reference
                // has no target to point at. Reported, not fabricated.
                warnings.push("project_reference_unresolved");
            }
        }
        "epistemic_claim" => {
            // Hosted claim payloads are not native-shaped. Rebuild under Mimo's decisions
            // and validate against the native type, so a mapping mistake is a counted
            // refusal rather than a row no read can decode.
            let payload = require_decodes(transform_claim(row)?, "epistemic_claim")?;
            object.insert("payload".to_owned(), payload.into());
            object.insert(
                "dedupe_key".to_owned(),
                required_text(row, "dedupe_key")?.into(),
            );
            object.insert(
                "created_at".to_owned(),
                required_timestamp(row, "created_at")?.into(),
            );
        }
        "belief" => {
            if let Some(raw_payload) = text(row, "payload")
                && let Ok(id) = required_text(row, "id")
                && let Ok(belief) = serde_json::from_str::<lighting_core::Belief>(raw_payload)
                && belief.id.as_str() == id
            {
                if let Some(column_scope) =
                    text(row, "scope").and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    && let Ok(native_scope) = serde_json::to_value(&belief.scope)
                    && column_scope != native_scope
                {
                    return Err("scope_disagreement".to_owned());
                }
                if let Some(hosted_state) = text(row, "state") {
                    let state_ok = match hosted_state.to_ascii_lowercase().as_str() {
                        "active" | "sound" => belief.state == lighting_core::BeliefState::Active,
                        "stale" => {
                            belief.state == lighting_core::BeliefState::Active && belief.stale
                        }
                        "superseded" => belief.state == lighting_core::BeliefState::Superseded,
                        "archived" => belief.state == lighting_core::BeliefState::Archived,
                        "disputed" => belief.state == lighting_core::BeliefState::Disputed,
                        _ => return Err(format!("belief_state_unmapped:{hosted_state}")),
                    };
                    if !state_ok {
                        return Err(format!("belief_state_unmapped:{hosted_state}"));
                    }
                }
                if !belief.scope.is_empty()
                    && let Ok(scope_value) = serde_json::to_value(&belief.scope)
                {
                    object.insert("scope".to_owned(), scope_value);
                }
                object.insert("payload".to_owned(), raw_payload.into());
                object.insert(
                    "state".to_owned(),
                    serde_json::to_value(belief.state).map_err(|_| "payload_not_json")?,
                );
                object.insert("stale".to_owned(), belief.stale.into());
                object.insert(
                    "updated_at".to_owned(),
                    belief.updated_at.to_rfc3339().into(),
                );
            } else {
                // Hosted belief payloads are not native-shaped and the state vocabulary
                // differs. Rebuild under Mimo's decision, then derive the projection columns
                // FROM the transformed payload so the row cannot disagree with itself.
                let payload = require_decodes(transform_belief(row)?, "belief")?;
                let decoded: Value =
                    serde_json::from_str(&payload).map_err(|_| "payload_not_json".to_owned())?;
                if let Some(scope) = payload_scope(&payload) {
                    object.insert("scope".to_owned(), scope);
                }
                object.insert("payload".to_owned(), payload.into());
                object.insert("state".to_owned(), decoded["state"].clone());
                object.insert("stale".to_owned(), decoded["stale"].clone());
                object.insert("updated_at".to_owned(), decoded["updated_at"].clone());
            }
        }
        "belief_revision" => {
            let payload = checked_payload(native_table, row, &mut warnings)?;
            object.insert("payload".to_owned(), payload.into());
            object.insert(
                "belief_id".to_owned(),
                required_text(row, "belief_id")?.into(),
            );
            object.insert(
                "created_at".to_owned(),
                required_timestamp(row, "created_at")?.into(),
            );
            if row.values.contains_key("from_updated_at") {
                // Native orders revisions by (belief_id, seq); the hosted
                // from_updated_at precondition has no column to live in.
                warnings.push("from_updated_at_dropped");
            }
        }
        "trace" => {
            object.insert("payload".to_owned(), required_text(row, "payload")?.into());
            object.insert(
                "created_at".to_owned(),
                required_timestamp(row, "created_at")?.into(),
            );
        }
        "memory_item" => {
            // Native memory_item has a UNIQUE dedupe_key that the hosted row does not carry.
            // Derived from the record identity here, and the `d1:` prefix is ALSO the
            // provenance marker for this family: MemoryItem has no trust_class and no
            // extractor field, so a converter-derived dedupe_key is the only native field
            // that can honestly say "this record arrived by migration". It is checkable
            // (starts_with("d1:")) rather than inferred from absence.
            let key = record_key("memory_item", row)?;
            let dedupe_key = format!("d1:{key}");
            let payload = require_decodes(transform_memory_item(row, &dedupe_key)?, "memory_item")?;
            // Decoded BEFORE the payload moves into the record, so the projection columns are
            // derived from the same text the store will read (a payload moved first and parsed
            // after is a borrow error, which is how the first attempt at this failed).
            let decoded: Value =
                serde_json::from_str(&payload).map_err(|_| "payload_not_json".to_owned())?;
            object.insert("payload".to_owned(), payload.into());
            object.insert("content".to_owned(), required_text(row, "content")?.into());
            object.insert(
                "archived".to_owned(),
                optional_bool(row, "archived", false)?.into(),
            );
            object.insert(
                "salience".to_owned(),
                required_float(row, "salience")?.into(),
            );
            object.insert(
                "created_at".to_owned(),
                required_timestamp(row, "created_at")?.into(),
            );
            object.insert("dedupe_key".to_owned(), dedupe_key.into());
            object.insert("visible_to_holders".to_owned(), Value::Array(Vec::new()));
            if decoded["scope_key"].is_null() {
                // Unbound: excluded from every scoped read. Reported, never silent.
                warnings.push("scope_binding_absent_fail_closed");
            } else {
                // The store filters scoped reads on this column, so the payload alone is not
                // enough: the binding has to be projected, exactly as the capture path does.
                object.insert("scope_key".to_owned(), decoded["scope_key"].clone());
            }
            if decoded["holder_actor_id"].is_null() {
                // The scoped read requires holder_actor_id = caller OR visible_to_holders
                // CONTAINS caller. A migrated row with no recorded holder stays invisible to
                // scoped reads even when its scope_key is correct. That is doctrine - no owner,
                // no visibility - and inventing a holder to force visibility would assert an
                // owner the host never recorded. It is counted here so the loss is explicit
                // rather than silent.
                warnings.push("holder_absent_scoped_reads_excluded");
            } else {
                // The scoped read filters on this COLUMN. A holder that exists only inside the
                // payload can never match `holder_actor_id = $holder`, so the converted row is
                // unreachable while looking perfectly converted (Ember F-A4) - the same
                // payload-versus-column mistake as scope_key, in the opposite direction.
                object.insert(
                    "holder_actor_id".to_owned(),
                    decoded["holder_actor_id"].clone(),
                );
            }
            warnings.push("dedupe_key_synthesized");
        }
        "correction_idempotency" => {
            // The hosted row carries exactly the fields of the native domain
            // record, so the payload is that record's own serialisation - not an
            // invented envelope.
            let created_at = required_timestamp(row, "created_at")?;
            let key = required_text(row, "key")?;
            let payload = serde_json::json!({
                "key": key,
                "payload_hash": required_text(row, "payload_hash")?,
                "result_json": required_text(row, "result_json")?,
                "created_at": created_at,
            });
            object.insert("key".to_owned(), key.into());
            object.insert("payload".to_owned(), payload.to_string().into());
            object.insert("created_at".to_owned(), created_at.into());
        }
        // The three access-plane families share their shape with the native
        // identity tables, so a migrated enrolment is usable rather than merely
        // present. Their record ids are derived exactly as
        // `SurrealIdentityRepository` derives them: a different id would collide
        // with the unique index and make the restore fail.
        "access_principal" => {
            object.insert(
                "principal".to_owned(),
                required_text(row, "principal")?.into(),
            );
            object.insert("state".to_owned(), required_text(row, "state")?.into());
            object.insert("revision".to_owned(), required_int(row, "revision")?.into());
            object.insert(
                "updated_at".to_owned(),
                required_timestamp(row, "updated_at")?.into(),
            );
            // Role is IMPORTED, not dropped. Hosted carries `workshop_steward` as a column on
            // access_principal, so the authoritative legacy model is already principal-scoped:
            // mapping it here matches that model instead of inventing a native-only convention.
            // A row without the flag is an ordinary principal, which is a statement about the
            // hosted row, not a default chosen for convenience.
            let is_steward = match row.values.get("workshop_steward") {
                None | Some(D1Value::Null) => false,
                Some(D1Value::Integer(value)) => *value != 0,
                Some(D1Value::Text(value)) => match value.trim() {
                    "0" | "false" | "" => false,
                    "1" | "true" => true,
                    // A flag we cannot read is REFUSED, not guessed: importing it as Ordinary
                    // would silently demote a steward, and as Steward would grant authority the
                    // hosted row may not carry. Refusal is counted; a guess is not.
                    _ => return Err("workshop_steward_unreadable".to_owned()),
                },
                Some(D1Value::Real(value)) => *value != 0.0,
            };
            object.insert(
                "role".to_owned(),
                lighting_core::identity::PrincipalRole::from_hosted_steward_flag(is_steward)
                    .as_str()
                    .into(),
            );
            if row.values.contains_key("cas_nonce") {
                warnings.push("cas_nonce_dropped");
            }
        }
        "access_credential" => {
            object.insert(
                "token_sha256".to_owned(),
                required_text(row, "token_sha256")?.into(),
            );
            object.insert(
                "principal".to_owned(),
                required_text(row, "principal")?.into(),
            );
            object.insert("state".to_owned(), required_text(row, "state")?.into());
            object.insert(
                "created_at".to_owned(),
                required_timestamp(row, "created_at")?.into(),
            );
            if !matches!(row.values.get("revoked_at"), None | Some(D1Value::Null)) {
                object.insert(
                    "revoked_at".to_owned(),
                    required_timestamp(row, "revoked_at")?.into(),
                );
            }
        }
        "access_grant" => {
            let scope = grant_scope(row)?;
            object.insert(
                "principal".to_owned(),
                required_text(row, "principal")?.into(),
            );
            object.insert(
                "can_read".to_owned(),
                required_bool(row, "can_read")?.into(),
            );
            object.insert(
                "can_write".to_owned(),
                required_bool(row, "can_write")?.into(),
            );
            object.insert(
                "scope".to_owned(),
                Value::Object(
                    scope
                        .into_iter()
                        .map(|(key, value)| (key, Value::String(value)))
                        .collect(),
                ),
            );
        }
        other => return Err(format!("no_mapping_for_{other}")),
    }

    let id = match access_identity_key(native_table, row)? {
        Some(key) => record_id_string(native_table, &key),
        None => {
            let (key, derived) = record_key_with_flag(native_table, row)?;
            if derived {
                warnings.push("record_id_derived");
            }
            record_id_string(native_table, &key)
        }
    };
    object.insert("id".to_owned(), Value::String(id));

    Ok(RowOutcome {
        record: LogicalRecord {
            table: native_table.to_owned(),
            record: Value::Object(object),
        },
        warnings,
    })
}

/// The identity column differs by family: idempotency rows are keyed by `key`.
fn identity_column(d1_table: &str) -> &'static str {
    if d1_table == "correction_idempotency" {
        "key"
    } else {
        "id"
    }
}

fn record_key(native_table: &str, row: &D1Row) -> Result<String, String> {
    record_key_with_flag(native_table, row).map(|(key, _)| key)
}

fn record_key_with_flag(native_table: &str, row: &D1Row) -> Result<(String, bool), String> {
    let column = identity_column(native_table);
    let raw = required_text(row, column)?;
    if raw.is_empty() {
        return Err("identity_missing".to_owned());
    }
    if restore_safe(&raw) {
        return Ok((raw, false));
    }
    // Deterministic derivation: the same input always yields the same id, so a
    // re-run produces a byte-identical export rather than duplicate records.
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    Ok((format!("d1-{:x}", hasher.finalize())[..35].to_owned(), true))
}

/// Mirrors the restore key rule: characters a restore path accepts unquoted.
fn restore_safe(value: &str) -> bool {
    !value.is_empty()
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.' | ':')
        })
}

fn text<'a>(row: &'a D1Row, column: &str) -> Option<&'a str> {
    match row.values.get(column) {
        Some(D1Value::Text(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn required_text(row: &D1Row, column: &str) -> Result<String, String> {
    match row.values.get(column) {
        Some(D1Value::Text(value)) if !value.is_empty() => Ok(value.clone()),
        Some(D1Value::Text(_)) => Err(format!("empty_{column}")),
        Some(D1Value::Null) => Err(format!("null_{column}")),
        Some(_) => Err(format!("not_text_{column}")),
        None => Err(format!("missing_{column}")),
    }
}

fn required_int(row: &D1Row, column: &str) -> Result<i64, String> {
    match row.values.get(column) {
        Some(D1Value::Integer(value)) => Ok(*value),
        Some(D1Value::Real(value)) if value.fract() == 0.0 => Ok(*value as i64),
        Some(D1Value::Null) => Err(format!("null_{column}")),
        Some(_) => Err(format!("not_numeric_{column}")),
        None => Err(format!("missing_{column}")),
    }
}

fn required_float(row: &D1Row, column: &str) -> Result<f64, String> {
    match row.values.get(column) {
        Some(D1Value::Integer(value)) => Ok(*value as f64),
        Some(D1Value::Real(value)) => Ok(*value),
        Some(D1Value::Null) => Err(format!("null_{column}")),
        Some(_) => Err(format!("not_numeric_{column}")),
        None => Err(format!("missing_{column}")),
    }
}

fn required_bool(row: &D1Row, column: &str) -> Result<bool, String> {
    match row.values.get(column) {
        Some(D1Value::Integer(value)) => Ok(*value != 0),
        Some(D1Value::Text(value)) => match value.to_ascii_lowercase().as_str() {
            "true" | "1" => Ok(true),
            "false" | "0" => Ok(false),
            _ => Err(format!("not_boolean_{column}")),
        },
        Some(D1Value::Null) => Err(format!("null_{column}")),
        Some(_) => Err(format!("not_boolean_{column}")),
        None => Err(format!("missing_{column}")),
    }
}

fn optional_bool(row: &D1Row, column: &str, fallback: bool) -> Result<bool, String> {
    match row.values.get(column) {
        None | Some(D1Value::Null) => Ok(fallback),
        Some(_) => required_bool(row, column),
    }
}

fn required_timestamp(row: &D1Row, column: &str) -> Result<String, String> {
    let raw = required_text(row, column)?;
    normalize_timestamp(&raw).ok_or_else(|| format!("timestamp_unparseable_{column}"))
}

/// Normalise a SQLite/ISO timestamp to RFC 3339 UTC.
pub fn normalize_timestamp(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Ok(parsed) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(
            parsed
                .with_timezone(&Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
        );
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, format) {
            return Some(
                Utc.from_utc_datetime(&naive)
                    .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
            );
        }
    }
    // A date with no time is REFUSED rather than widened to midnight. Ember H7: inventing
    // 00:00:00Z silently fabricates a precision the host never recorded, and a timestamp is
    // exactly the kind of field a consumer will compare against another record. Refusing is
    // counted and visible; midnight is a quiet lie.
    let _ = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d");
    None
}

/// A payload must decode as the native domain type, or the record must not be written.
///
/// Ember proved the failure mode this prevents: the native store parses `payload` as
/// the full domain struct, so a converted `memory_item` carrying the *hosted* payload
/// aborts the whole unscoped search with `missing field id` instead of being skipped.
/// One unconvertible record poisons every read of its family, which is far worse than
/// refusing it here with a name and a count.
fn checked_payload(
    native_table: &str,
    row: &D1Row,
    warnings: &mut Vec<&'static str>,
) -> Result<String, String> {
    let payload = required_text(row, "payload")?;
    let parsed: Value = serde_json::from_str(&payload).map_err(|_| "payload_not_json")?;
    let has_scope = parsed
        .get("scope")
        .map(|scope| scope.is_object())
        .unwrap_or(false);
    if !has_scope && matches!(native_table, "epistemic_claim" | "belief" | "memory_item") {
        warnings.push("scope_absent_in_payload");
    }
    let decodes = match native_table {
        "epistemic_claim" => payload_decodes::<lighting_core::Claim>(&payload),
        "belief" => payload_decodes::<lighting_core::Belief>(&payload),
        "belief_revision" => payload_decodes::<lighting_core::BeliefRevision>(&payload),
        "memory_item" => payload_decodes::<lighting_core::MemoryItem>(&payload),
        "trace" => payload_decodes::<lighting_core::Trace>(&payload),
        _ => true,
    };
    if !decodes {
        return Err(match native_table {
            "epistemic_claim" => "payload_not_native_epistemic_claim",
            "belief" => "payload_not_native_belief",
            "belief_revision" => "payload_not_native_belief_revision",
            "memory_item" => "payload_not_native_memory_item",
            "trace" => "payload_not_native_trace",
            _ => "payload_not_native",
        }
        .to_owned());
    }
    Ok(payload)
}

fn payload_decodes<T: serde::de::DeserializeOwned>(payload: &str) -> bool {
    serde_json::from_str::<T>(payload).is_ok()
}

/// Serialise a record id the way the store does.
///
/// SurrealDB quotes a record key that is not a bare identifier (`abc-def`, a
/// uuid), and the export stores exactly what the store produced. A converter that
/// wrote `table:key` unquoted would restore correctly and then diff as *changed*
/// against a native re-export of the same data, quietly poisoning every later
/// change-set comparison.
fn record_id_string(table: &str, key: &str) -> String {
    if key
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        format!("{table}:{key}")
    } else {
        format!("{table}:`{key}`")
    }
}

/// The store materialises `scope` on belief and claim rows from `payload.scope`.
/// Writing the same projection here keeps a converted snapshot comparable with a
/// native re-export: without it, every scope-bearing record would diff as changed
/// for a field the conversion never claimed to omit.
fn payload_scope(payload: &str) -> Option<Value> {
    serde_json::from_str::<Value>(payload)
        .ok()
        .and_then(|parsed| parsed.get("scope").cloned())
        .filter(Value::is_object)
}

/// Record id for the access-plane families, derived exactly as the identity store
/// derives it. Returning `None` means the family uses the ordinary `d1-` scheme.
fn access_identity_key(native_table: &str, row: &D1Row) -> Result<Option<String>, String> {
    match native_table {
        "access_principal" => Ok(Some(identity_record_key(&[
            "principal",
            &required_text(row, "principal")?,
        ]))),
        "access_credential" => Ok(Some(identity_record_key(&[
            "credential",
            &required_text(row, "token_sha256")?,
        ]))),
        "access_grant" => {
            let principal = required_text(row, "principal")?;
            let scope = normalize_grant_scope(&grant_scope(row)?)?;
            Ok(Some(identity_record_key(&[
                "grant",
                &principal,
                &scope_fingerprint(&scope),
            ])))
        }
        _ => Ok(None),
    }
}

/// Parse the hosted `scope_json` column into a scope map.
fn grant_scope(row: &D1Row) -> Result<Scope, String> {
    let raw = required_text(row, "scope_json")?;
    serde_json::from_str::<Scope>(&raw).map_err(|_| "scope_json_not_a_scope_map".to_owned())
}

/// Normalise a scope through the same constructor the identity store uses, so the
/// derived grant id matches the row a live enrolment would have produced.
fn normalize_grant_scope(scope: &Scope) -> Result<Scope, String> {
    ScopeGrant::new(scope.clone(), false, false)
        .map(|grant| grant.scope)
        .map_err(|error| format!("scope_invalid: {error}"))
}

/// Semantic canonical hash of a logical record set: the acceptance-grade parity
/// rule between a converter export and a native re-export of the same data.
///
/// Canonicalisation, and only this:
/// * records are sorted (input order is not material);
/// * object keys are sorted recursively (key order is not material);
/// * JSON-payload strings are parsed and canonicalised recursively, so a
///   timestamp inside a `payload` string is treated like a timestamp field;
/// * timestamp strings denoting the same instant in equivalent UTC encodings
///   (`+00:00` vs `Z`, fractional trailing zeros, SQLite space form) collapse
///   to one RFC 3339 UTC rendering via [`normalize_timestamp`].
///
/// Everything else is material and changes the hash: different instants,
/// different values, array order, missing/extra fields, non-timestamp strings.
/// A date-only string is never widened to midnight (see `normalize_timestamp`).
pub fn semantic_canonical_hash(records: &[LogicalRecord]) -> String {
    let mut lines: Vec<String> = records
        .iter()
        .map(|record| format!("{}\t{}", record.table, canonical_json(&record.record)))
        .collect();
    lines.sort();
    let mut hasher = Sha256::new();
    hasher.update(lines.join("\n").as_bytes());
    format!("{:x}", hasher.finalize())
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                integer.to_string()
            } else if let Some(unsigned) = number.as_u64() {
                unsigned.to_string()
            } else if let Some(float) = number.as_f64() {
                // 1.0 and 1 are the same JSON number value; converter and native
                // writers legitimately differ on which form they emit.
                if float.fract() == 0.0 && float.abs() < 9_007_199_254_740_992.0 {
                    (float as i64).to_string()
                } else {
                    serde_json::Number::from_f64(float)
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| number.to_string())
                }
            } else {
                number.to_string()
            }
        }
        Value::String(text) => serde_json::Value::String(canonical_string(text)).to_string(),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", inner.join(","))
        }
        Value::Object(object) => {
            let mut entries: Vec<(&String, &Value)> = object.iter().collect();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            let inner: Vec<String> = entries
                .into_iter()
                .map(|(key, entry)| {
                    format!(
                        "{}:{}",
                        serde_json::Value::String(key.clone()),
                        canonical_json(entry)
                    )
                })
                .collect();
            format!("{{{}}}", inner.join(","))
        }
    }
}

fn canonical_string(text: &str) -> String {
    let trimmed = text.trim();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
    {
        // Re-emit through canonical_json by way of a marker-free round trip:
        // parse again on demand in canonical_json itself is recursive, so here
        // we return the canonical rendering directly.
        return canonical_json(&parsed);
    }
    if is_timestamp_like(text)
        && let Some(normalised) = normalize_timestamp(text)
    {
        return normalised;
    }
    text.to_owned()
}

fn is_timestamp_like(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[..4].iter().all(|byte| byte.is_ascii_digit())
        && bytes[5..7].iter().all(|byte| byte.is_ascii_digit())
        && bytes[8..10].iter().all(|byte| byte.is_ascii_digit())
}
