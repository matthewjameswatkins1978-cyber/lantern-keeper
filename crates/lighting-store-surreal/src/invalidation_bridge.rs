//! Bridge: store-produced snapshot diffs to per-family invalidation batches.
//!
//! [`crate::export::diff_snapshots`] is the producer side of D5: a
//! [`ChangeSet`] names which record ids changed between two content-verified
//! exports. This module turns that into the consumer shape
//! [`lighting_core::ChangeBatch`] values, one per content family, and classifies
//! every changed table so a consumer can never mistake an unmodelled change
//! for a clean delta.
//!
//! Design rules, agreed as the LK-R2 producer/consumer contract:
//!
//! - `truncated` is unknown, not small: the whole diff is refused.
//! - Authority changes are not content changes. A grant change flips
//!   authorization for any key, so reuse is refused globally even when every
//!   content row is byte-identical (the caller re-derives `permissions` from
//!   live provider state; the diff only signals that it must).
//! - Rule definitions follow the same pattern through `rule_revision`.
//! - Tables outside the exhaustive known list are unknown, not irrelevant:
//!   they refuse globally, so a future schema cannot silently widen the
//!   surface this consumer trusts.
//! - Rows are built only from tables whose payload carries semantic keys.
//!   `epistemic_claim` is content-shaped but is NOT in this consumer's input
//!   space: a `Row` is `(record_id, key, value, state: BeliefState)` and the
//!   bridge builds rows exclusively from `belief`. A claim change therefore
//!   cannot alter any answer `materialize`/`reuse` can produce, which is the
//!   same argument that keeps `memory_item` outside this consumer.
//!
//!   This replaced a global refusal, and the replacement is narrow on
//!   purpose. The earlier refusal was right while "may a claim become a Row?"
//!   was undecided; it became over-broad once the answer was "for this
//!   consumer, never", because a claim-only diff made every cached belief
//!   answer unusable for no measured reason. The distinguishing question is
//!   not `is this epistemically interesting?` but `can it change a Row this
//!   consumer materializes?`, and only `belief` can.
//!
//!   The conservative half is preserved and load-bearing: a consumer that DOES
//!   map claims to Rows (stance/polarity to `BeliefState` is a cognitive
//!   decision, not a persistence one) must reclassify `epistemic_claim` as
//!   `Content` for itself, exactly as a soft-memory facade must reclassify
//!   `memory_item`. `TableClass::UnmappedContent` stays in the enum for that
//!   case and for any future content table whose significance is genuinely
//!   unsettled -- see `no_current_table_is_unmapped`, which fails if the class
//!   is quietly retired.
//!
//! Payloads come from the snapshots themselves via
//! [`crate::export::record_in_snapshot`]; the persistence layer deliberately
//! does not decode domain semantics, so belief decoding lives here.
//!
//! `Row` carries no stale flag, so a stale-flip with unchanged value and
//! state arrives as a `before == after` edit. That edit must never be
//! deduplicated as "no change": its existence is what marks the key dirty
//! and forces rematerialisation (Ember read-only review of 16778d5,
//! observation 1). The NonEpistemic framing for `memory_item` holds only
//! for this Row-materialize consumer — a soft-memory-lane facade is a
//! different consumer and must reclassify for itself (observation 2).

use std::path::Path;

use lighting_core::{Belief, ChangeBatch, Edit, QueryStamp, Row, SemanticKey};

use crate::export::{ChangeSet, record_in_snapshot};

/// How one changed table classifies for the key-based invalidation consumer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableClass {
    /// Payloads carry semantic keys: precise per-record edits are built.
    Content,
    /// Content-shaped but no settled Row semantics: global refusal.
    UnmappedContent,
    /// Grant/credential/principal state: global refusal.
    Authority,
    /// Rule definitions: global refusal (the stamp's `rule_revision` is the
    /// channel, this diff is the signal to re-derive it).
    Rules,
    /// Provably outside this consumer's input space: [`lighting_core::materialize`]
    /// and `reuse` consume only Rows built from `Content` tables, so these
    /// tables cannot alter an answer by construction.
    NonEpistemic,
}

/// Exhaustive classification of the known export surface.
///
/// Returns `None` for anything not on the list — unknown families refuse
/// globally, so drift between this list and a future export schema fails
/// closed instead of silently passing changes through.
pub fn classify(table: &str) -> Option<TableClass> {
    match table {
        "belief" => Some(TableClass::Content),
        // Outside this consumer's input space, not unmapped: Rows come only from `belief`, so a
        // claim change cannot alter an answer here. A claim-as-Row consumer must reclassify it.
        "epistemic_claim" => Some(TableClass::NonEpistemic),
        "authority_grant"
        | "authority_revocation"
        | "access_principal"
        | "access_credential"
        | "access_grant" => Some(TableClass::Authority),
        "predicate_definition" | "dimension_definition" => Some(TableClass::Rules),
        "source"
        | "episode"
        | "marker"
        | "ledger_event"
        | "receipt"
        | "project"
        | "episode_project_relation"
        | "episode_marker_relation"
        | "belief_revision"
        | "memory_item"
        | "memory_relation"
        | "trace"
        | "proposal"
        | "context_pack"
        | "correction_idempotency"
        | "bounded_receipt"
        | "bounded_cas"
        | "bridge_intent"
        | "memory" => Some(TableClass::NonEpistemic),
        _ => None,
    }
}

/// Why a whole diff is refused for this consumer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GlobalRefusal {
    /// The report is a sample, not a delta: unknown, not small.
    Truncated,
    /// A table outside the exhaustive known list changed.
    UnknownFamily { table: String },
    /// Epistemic content without settled Row semantics changed.
    UnmappedContent { table: String },
    /// Authority state changed: every cached answer may be unauthorized now.
    AuthorityChanged { tables: Vec<String> },
    /// Rule definitions changed: answers must be recomputed under a
    /// freshly derived `rule_revision`.
    RulesChanged { tables: Vec<String> },
}

/// One content family's precise delta as a consumer batch.
#[derive(Debug, Clone, PartialEq)]
pub struct FamilyBatch {
    /// The export table this batch was built from (e.g. `belief`).
    pub family: String,
    pub batch: ChangeBatch,
}

/// The classified result of one snapshot pair.
#[derive(Debug, Clone, PartialEq)]
pub struct BridgeOutcome {
    /// Per-family content batches. Empty when nothing content-shaped
    /// changed, and empty whenever `refusals` is non-empty.
    pub batches: Vec<FamilyBatch>,
    /// Non-empty means reuse must be refused globally, whatever the
    /// batches say.
    pub refusals: Vec<GlobalRefusal>,
}

impl BridgeOutcome {
    /// True when the consumer must refuse reuse outright.
    pub fn refuses(&self) -> bool {
        !self.refusals.is_empty()
    }
}

/// A bridge failure: always fail closed, never half-build a batch.
#[derive(Debug)]
pub enum BridgeError {
    /// The caller's stamp does not name the snapshot this diff starts from.
    StampMismatch { stamp: String, diff_from: String },
    /// A diff entry does not parse as `table:key` for its own table.
    MalformedEntry { table: String, entry: String },
    /// A named record is absent from the snapshot that must hold it.
    MissingPayload { table: String, entry: String },
    /// The payload is not the domain record the table promises.
    Decode {
        table: String,
        entry: String,
        detail: String,
    },
    /// A belief payload lacks usable subject/predicate keys.
    SemanticKey { entry: String, detail: String },
    /// The snapshot directory could not be read.
    Snapshot { detail: String },
}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StampMismatch { stamp, diff_from } => write!(
                formatter,
                "stamp names snapshot {stamp:?} but the diff starts from {diff_from:?}"
            ),
            Self::MalformedEntry { table, entry } => {
                write!(
                    formatter,
                    "diff entry {entry:?} does not belong to table {table:?}"
                )
            }
            Self::MissingPayload { table, entry } => write!(
                formatter,
                "record {entry:?} named by the diff is missing from its snapshot ({table:?})"
            ),
            Self::Decode {
                table,
                entry,
                detail,
            } => write!(
                formatter,
                "cannot decode {entry:?} from {table:?}: {detail}"
            ),
            Self::SemanticKey { entry, detail } => {
                write!(
                    formatter,
                    "record {entry:?} has no usable semantic key: {detail}"
                )
            }
            Self::Snapshot { detail } => write!(formatter, "snapshot unreadable: {detail}"),
        }
    }
}

impl std::error::Error for BridgeError {}

/// Classify a snapshot pair and build the consumer's batches.
///
/// `stamp.snapshot` must equal `change_set.from`: the batch is only ever
/// admissible against the snapshot the cached answers were computed from.
/// Payloads are read from `from_directory` for before-states and
/// `to_directory` for after-states; both are content-verified by the diff
/// producer already.
pub async fn bridge(
    change_set: &ChangeSet,
    from_directory: impl AsRef<Path>,
    to_directory: impl AsRef<Path>,
    stamp: &QueryStamp,
) -> Result<BridgeOutcome, BridgeError> {
    if stamp.snapshot != change_set.from {
        return Err(BridgeError::StampMismatch {
            stamp: stamp.snapshot.clone(),
            diff_from: change_set.from.clone(),
        });
    }
    if change_set.truncated {
        return Ok(BridgeOutcome {
            batches: Vec::new(),
            refusals: vec![GlobalRefusal::Truncated],
        });
    }

    let mut authority: Vec<String> = Vec::new();
    let mut rules: Vec<String> = Vec::new();
    let mut unmapped: Vec<String> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut content_tables: Vec<String> = Vec::new();

    let mut consider = |table: &str| match classify(table) {
        Some(TableClass::Content) => {
            if !content_tables.iter().any(|known| known == table) {
                content_tables.push(table.to_owned());
            }
        }
        Some(TableClass::Authority) => {
            if !authority.iter().any(|known| known == table) {
                authority.push(table.to_owned());
            }
        }
        Some(TableClass::Rules) => {
            if !rules.iter().any(|known| known == table) {
                rules.push(table.to_owned());
            }
        }
        Some(TableClass::UnmappedContent) => {
            if !unmapped.iter().any(|known| known == table) {
                unmapped.push(table.to_owned());
            }
        }
        Some(TableClass::NonEpistemic) => {}
        None => {
            if !unknown.iter().any(|known| known == table) {
                unknown.push(table.to_owned());
            }
        }
    };
    for table in change_set.added.keys() {
        consider(table);
    }
    for table in change_set.removed.keys() {
        consider(table);
    }
    for table in change_set.changed.keys() {
        consider(table);
    }

    let mut refusals = Vec::new();
    if !unknown.is_empty() {
        refusals.push(GlobalRefusal::UnknownFamily {
            table: unknown.join(", "),
        });
    }
    if !unmapped.is_empty() {
        refusals.push(GlobalRefusal::UnmappedContent {
            table: unmapped.join(", "),
        });
    }
    if !authority.is_empty() {
        authority.sort();
        refusals.push(GlobalRefusal::AuthorityChanged { tables: authority });
    }
    if !rules.is_empty() {
        rules.sort();
        refusals.push(GlobalRefusal::RulesChanged { tables: rules });
    }
    if !refusals.is_empty() {
        return Ok(BridgeOutcome {
            batches: Vec::new(),
            refusals,
        });
    }

    let from_directory = from_directory.as_ref();
    let to_directory = to_directory.as_ref();
    let mut batches = Vec::new();
    for table in content_tables {
        let mut edits = Vec::new();
        collect_side(
            from_directory,
            to_directory,
            &table,
            change_set
                .removed
                .get(&table)
                .map(Vec::as_slice)
                .unwrap_or_default(),
            Side::Before,
            &mut edits,
        )
        .await?;
        collect_side(
            from_directory,
            to_directory,
            &table,
            change_set
                .added
                .get(&table)
                .map(Vec::as_slice)
                .unwrap_or_default(),
            Side::After,
            &mut edits,
        )
        .await?;
        collect_side(
            from_directory,
            to_directory,
            &table,
            change_set
                .changed
                .get(&table)
                .map(Vec::as_slice)
                .unwrap_or_default(),
            Side::Both,
            &mut edits,
        )
        .await?;
        // Deterministic order: ids arrive in BTreeMap order already, but the
        // edit vector must be stable for equality assertions in tests.
        edits.sort_by(|left, right| {
            let id = |edit: &Edit| {
                edit.after
                    .as_ref()
                    .or(edit.before.as_ref())
                    .map(|row| row.record_id.clone())
                    .unwrap_or_default()
            };
            id(left).cmp(&id(right))
        });
        batches.push(FamilyBatch {
            family: table.clone(),
            batch: ChangeBatch {
                contract: stamp.clone(),
                from: change_set.from.clone(),
                complete: true,
                edits,
            },
        });
    }

    Ok(BridgeOutcome {
        batches,
        refusals: Vec::new(),
    })
}

#[derive(Clone, Copy)]
enum Side {
    Before,
    After,
    Both,
}

fn bare_key(table: &str, entry: &str) -> Result<String, BridgeError> {
    let prefix = format!("{table}:");
    let key = entry
        .strip_prefix(&prefix)
        .ok_or_else(|| BridgeError::MalformedEntry {
            table: table.to_owned(),
            entry: entry.to_owned(),
        })?;
    let key = key.strip_prefix('`').unwrap_or(key);
    let key = key.strip_suffix('`').unwrap_or(key);
    if key.is_empty() {
        return Err(BridgeError::MalformedEntry {
            table: table.to_owned(),
            entry: entry.to_owned(),
        });
    }
    Ok(key.to_owned())
}

async fn collect_side(
    from_directory: &Path,
    to_directory: &Path,
    table: &str,
    ids: &[String],
    side: Side,
    edits: &mut Vec<Edit>,
) -> Result<(), BridgeError> {
    for entry in ids {
        let key = bare_key(table, entry)?;
        let before = match side {
            Side::Before | Side::Both => Some(payload(from_directory, table, &key, entry).await?),
            Side::After => None,
        };
        let after = match side {
            Side::After | Side::Both => Some(payload(to_directory, table, &key, entry).await?),
            Side::Before => None,
        };
        edits.push(Edit {
            before: match before {
                Some(value) => Some(row_from(table, entry, value)?),
                None => None,
            },
            after: match after {
                Some(value) => Some(row_from(table, entry, value)?),
                None => None,
            },
        });
    }
    Ok(())
}

async fn payload(
    directory: &Path,
    table: &str,
    key: &str,
    entry: &str,
) -> Result<serde_json::Value, BridgeError> {
    record_in_snapshot(directory, table, key)
        .await
        .map_err(|error| BridgeError::Snapshot {
            detail: format!("{entry}: {error}"),
        })?
        .ok_or_else(|| BridgeError::MissingPayload {
            table: table.to_owned(),
            entry: entry.to_owned(),
        })
}

fn row_from(table: &str, entry: &str, payload: serde_json::Value) -> Result<Row, BridgeError> {
    if table != "belief" {
        return Err(BridgeError::Decode {
            table: table.to_owned(),
            entry: entry.to_owned(),
            detail: "no Row mapping is settled for this table".to_owned(),
        });
    }
    let json = payload;
    let inner = json
        .get("payload")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| BridgeError::Decode {
            table: table.to_owned(),
            entry: entry.to_owned(),
            detail: "record carries no payload field".to_owned(),
        })?;
    let belief: Belief = serde_json::from_str(inner).map_err(|error| BridgeError::Decode {
        table: table.to_owned(),
        entry: entry.to_owned(),
        detail: error.to_string(),
    })?;
    let semantic =
        SemanticKey::new(&belief.subject_key, &belief.predicate_key).map_err(|error| {
            BridgeError::SemanticKey {
                entry: entry.to_owned(),
                detail: error.to_string(),
            }
        })?;
    Ok(Row {
        record_id: entry.to_owned(),
        key: semantic,
        value: belief.current_value,
        state: belief.state,
    })
}
