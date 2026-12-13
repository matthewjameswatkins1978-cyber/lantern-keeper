//! LK-R3-D shared fixture manifest — deterministic generation over the SIX
//! NAMED TABLES agreed with LK-R3-M (consumer review, 2026-12-13):
//! `belief`, `epistemic_claim`, `memory_item`, `access_principal`,
//! `access_credential`, `access_grant`.
//!
//! Deliberately OUT of scope: `memory`, `memory_relation`, `belief_revision`
//! (permanently incompatible, D3 §7 — including it would invite synthesised
//! lineage) and the churn-heavy non-epistemic tables.
//!
//! Determinism contract (docs/lk-r3-d-shared-fixture-manifest.md, DRAFT v1):
//! - every timestamp that reaches the export is seed-pinned: `Utc::now()` is
//!   not called anywhere in this file, including identity rows;
//! - ids are deterministic: `identifier_type::new` accepts any non-blank
//!   string, and the post-construction override is REQUIRED because
//!   `Claim::new`/`Belief::new`/`MemoryItem::new` assign `Uuid::new_v4()`
//!   internally and `store_*` binds the struct id into both the row and the
//!   payload JSON;
//! - the before/after pair is generated from two seeds into TWO FRESH STORES —
//!   never by mutating one store between exports;
//! - timestamps are strictly increasing with stride >= 1s and vocabulary is
//!   per-record distinct (no ties: the LK-R3-M corpus-scale variance lesson).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, TimeZone, Utc};
use lighting_core::epistemic::{
    Belief, Claim, MemoryItem, MemoryItemKind, NewBelief, NewClaim, NewMemoryItem, PredicateStatus,
    Stance, TrustClass,
};
use lighting_core::identity::{
    AccessPrincipal, Credential, CredentialState, PrincipalRole, PrincipalState, ScopeGrant,
    credential_fingerprint,
};
use lighting_core::{BeliefId, ClaimId, EpistemicRepository, MemoryItemId, PrincipalId, Scope};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealIdentityRepository, SurrealLedgerRepository,
    SurrealMemoryPathRepository, SurrealMemoryRepository, SurrealSourceRepository, SurrealStore,
};
use uuid::Uuid;

/// Records per table. Small enough to read, large enough that a tie or a
/// stale timestamp shows up in the hash rather than in a sample of one.
const RECORDS: usize = 12;
/// Seconds between record timestamps — strictly increasing, no ties.
const STRIDE_SECONDS: i64 = 1;
/// The six named tables, in the consumer's scope agreement.
const SIX_TABLES: [&str; 6] = [
    "belief",
    "epistemic_claim",
    "memory_item",
    "access_principal",
    "access_credential",
    "access_grant",
];

/// One side of the fixture. `revise_belief` changes one belief's value and
/// `extra_claim` appends one claim — the minimal before/after delta whose
/// changed tables are derivable from the export pair alone.
struct SideSpec {
    records: usize,
    revise_belief: Option<usize>,
    extra_claim: bool,
}

fn base_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
        .single()
        .expect("fixed seed base timestamp is valid")
}

/// Seed-pinned timestamp for record `index`: strictly increasing, stride 1s.
fn ts(index: usize) -> DateTime<Utc> {
    base_time() + Duration::seconds(index as i64 * STRIDE_SECONDS)
}

fn scope_for(index: usize) -> Scope {
    [
        ("workshop".to_owned(), "lantern".to_owned()),
        ("record".to_owned(), format!("{index:04}")),
    ]
    .into_iter()
    .collect()
}

fn scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-r3d-fixture-{label}-{}",
        Uuid::new_v4().simple()
    ))
}

async fn open_fixture_store(
    label: &str,
) -> Result<(SurrealStore, PathBuf), Box<dyn std::error::Error>> {
    let path = scratch(label);
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path.clone();
    config.namespace = "r3d_fixture".to_owned();
    config.database = "fixture".to_owned();
    config.username.clear();
    config.password.clear();
    let store = SurrealStore::connect(&config).await?;
    store.initialise_schema().await?;
    SurrealSourceRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryPathRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealMemoryRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealLedgerRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealEpistemicRepository::new(store.clone())
        .migrate()
        .await?;
    SurrealIdentityRepository::new(store.clone())
        .migrate()
        .await?;
    Ok((store, path))
}

/// Writes `spec`'s records. Every timestamp comes from `ts(index)`; no
/// wall-clock is read anywhere on this path.
async fn populate(store: &SurrealStore, spec: &SideSpec) -> Result<(), Box<dyn std::error::Error>> {
    let epistemic = SurrealEpistemicRepository::new(store.clone());
    let identity = SurrealIdentityRepository::new(store.clone());

    for index in 0..spec.records {
        let at = ts(index);
        let suffix = if spec.revise_belief == Some(index) {
            "-revised"
        } else {
            ""
        };

        let mut belief = Belief::new(NewBelief {
            holder_key: format!("holder-{:02}", index % 3),
            subject_key: format!("subject-{index:03}"),
            predicate_key: format!("predicate-{index:03}"),
            current_value: format!("value-{index:03}{suffix}"),
            scope: scope_for(index),
            confidence: 0.9,
            trust_class: TrustClass::Direct,
            known_from: at,
            valid_from: Some(at),
            created_at: at,
        })?;
        belief.id = BeliefId::new(format!("r3d-belief-{index:04}"))?;
        epistemic.store_belief(belief).await?;

        let mut claim = Claim::new(NewClaim {
            episode_id: None,
            source_id: None,
            evidence_span: None,
            subject_key: format!("subject-{index:03}"),
            predicate_key: Some(format!("predicate-{index:03}")),
            predicate_candidate: None,
            predicate_status: PredicateStatus::Resolved,
            value: format!("value-{index:03}"),
            scope: scope_for(index),
            polarity: true,
            originator_actor_id: "r3d-fixture".to_owned(),
            speaker_actor_id: "r3d-fixture".to_owned(),
            transmitter_actor_id: None,
            holder_actor_id: None,
            stance: Stance::Endorsing,
            framing_path: Vec::new(),
            confidence: 0.9,
            known_at: at,
            valid_from: Some(at),
            valid_to: None,
            extractor: "r3d-fixture".to_owned(),
            extractor_version: "v0".to_owned(),
            created_at: at,
        })?;
        claim.id = ClaimId::new(format!("r3d-claim-{index:04}"))?;
        epistemic.store_claim(claim).await?;

        let mut item = MemoryItem::new(NewMemoryItem {
            episode_id: None,
            source_id: None,
            kind: MemoryItemKind::Idea,
            content: format!("fixture memory item {index:03} token-{index:03} lattice"),
            originator_actor_id: Some("r3d-fixture".to_owned()),
            transmitter_actor_id: None,
            holder_actor_id: Some(format!("holder-{:02}", index % 3)),
            scope: Some(scope_for(index)),
            visible_to_holders: Vec::new(),
            salience: 0.5,
            created_at: at,
        })?;
        item.id = MemoryItemId::new(format!("r3d-memory-item-{index:04}"))?;
        epistemic.store_memory_item(item).await?;

        let principal = PrincipalId::new(format!("r3d-principal-{index:04}"))?;
        identity
            .upsert_principal(&AccessPrincipal {
                role: PrincipalRole::Ordinary,
                id: principal.clone(),
                state: PrincipalState::Active,
                revision: 1,
                updated_at: at,
            })
            .await?;
        identity
            .bind_credential(&Credential {
                token_sha256: credential_fingerprint(&format!("r3d-secret-{index:04}"))?,
                principal: principal.clone(),
                state: CredentialState::Active,
                created_at: at,
                revoked_at: None,
            })
            .await?;
        identity
            .set_grant(&principal, &ScopeGrant::new(scope_for(index), true, true)?)
            .await?;
    }

    if spec.extra_claim {
        let index = spec.records;
        let at = ts(index);
        let mut claim = Claim::new(NewClaim {
            episode_id: None,
            source_id: None,
            evidence_span: None,
            subject_key: format!("subject-{index:03}"),
            predicate_key: Some(format!("predicate-{index:03}")),
            predicate_candidate: None,
            predicate_status: PredicateStatus::Resolved,
            value: format!("value-{index:03}"),
            scope: scope_for(index),
            polarity: true,
            originator_actor_id: "r3d-fixture".to_owned(),
            speaker_actor_id: "r3d-fixture".to_owned(),
            transmitter_actor_id: None,
            holder_actor_id: None,
            stance: Stance::Endorsing,
            framing_path: Vec::new(),
            confidence: 0.9,
            known_at: at,
            valid_from: Some(at),
            valid_to: None,
            extractor: "r3d-fixture".to_owned(),
            extractor_version: "v0".to_owned(),
            created_at: at,
        })?;
        claim.id = ClaimId::new(format!("r3d-claim-{index:04}"))?;
        epistemic.store_claim(claim).await?;
    }

    Ok(())
}

fn seed_json(records: usize, revise_belief: Option<usize>, extra_claim: bool) -> serde_json::Value {
    serde_json::json!({
        "format": "lantern-fixture-seed/v0",
        "record_count": records,
        "timestamp_base": "2026-01-01T00:00:00Z",
        "timestamp_stride_s": STRIDE_SECONDS,
        "revised_belief_index": revise_belief,
        "extra_claim": extra_claim,
        "tables": [
            "access_credential", "access_grant", "access_principal",
            "belief", "epistemic_claim", "memory_item"
        ],
        "excluded_tables": [
            "belief_revision", "memory", "memory_relation",
            "receipt", "bounded_receipt", "bounded_cas", "trace", "bridge_intent"
        ],
        "id_shapes": {
            "belief": "r3d-belief-0000",
            "epistemic_claim": "r3d-claim-0000",
            "memory_item": "r3d-memory-item-0000",
            "access_principal": "r3d-principal-0000",
            "access_credential": "fingerprint of r3d-secret-0000",
            "access_grant": "derived from access_principal + scope"
        }
    })
}

/// Reads every `.ndjson` line of an export directory, grouped by the line's
/// `table` field. Line-level identity: a changed payload is a changed line.
fn read_table_lines(
    dir: &Path,
) -> Result<HashMap<String, HashSet<String>>, Box<dyn std::error::Error>> {
    let mut map: HashMap<String, HashSet<String>> = HashMap::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("ndjson") {
            continue;
        }
        for line in std::fs::read_to_string(&path)?.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let value: serde_json::Value = serde_json::from_str(line)?;
            let table = value
                .get("table")
                .and_then(|table| table.as_str())
                .ok_or("export line is missing its table field")?
                .to_owned();
            map.entry(table).or_default().insert(line.to_owned());
        }
    }
    Ok(map)
}

/// Tables whose line sets differ between two export directories. Derived from
/// the pair alone — no hidden state, which is what the consumer's ChangeSet
/// derivation requires.
fn changed_tables(before: &Path, after: &Path) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let before_lines = read_table_lines(before)?;
    let after_lines = read_table_lines(after)?;
    let mut tables: Vec<String> = before_lines
        .keys()
        .chain(after_lines.keys())
        .cloned()
        .collect::<HashSet<String>>()
        .into_iter()
        .filter(|table| {
            before_lines.get(table).unwrap_or(&HashSet::new())
                != after_lines.get(table).unwrap_or(&HashSet::new())
        })
        .collect();
    tables.sort();
    Ok(tables)
}

/// Regeneration gate: the same seed into three fresh stores must produce
/// three byte-identical export directories (equal `export_hash`), and the
/// scope must be exactly the six named tables with `belief_revision` absent.
#[tokio::test]
async fn r3d_fixture_regenerates_byte_identically_three_times()
-> Result<(), Box<dyn std::error::Error>> {
    let mut hashes = Vec::new();
    let mut count_snapshots = Vec::new();

    for run in 0..3 {
        let (store, store_path) = open_fixture_store(&format!("regen-{run}")).await?;
        populate(
            &store,
            &SideSpec {
                records: RECORDS,
                revise_belief: None,
                extra_claim: false,
            },
        )
        .await?;
        let export_dir = scratch(&format!("regen-export-{run}"));
        let summary = store.export_to(&export_dir).await?;
        eprintln!(
            "regen run {run}: export_hash={} counts={:?}",
            summary.export_hash, summary.record_counts
        );
        hashes.push(summary.export_hash.clone());
        count_snapshots.push(summary.record_counts.clone());
        drop(store);
        let _ = std::fs::remove_dir_all(&store_path);
        let _ = std::fs::remove_dir_all(&export_dir);
    }

    assert_eq!(
        hashes[0], hashes[1],
        "regeneration must be byte-identical: run 0 and run 1 differ"
    );
    assert_eq!(
        hashes[1], hashes[2],
        "instrument stability gate: three consecutive runs must agree"
    );
    assert_eq!(
        count_snapshots[0], count_snapshots[1],
        "record counts must be identical across regenerations"
    );

    let counts = &count_snapshots[0];
    for table in SIX_TABLES {
        assert_eq!(
            counts.get(table),
            Some(&RECORDS),
            "table {table} must hold exactly {RECORDS} records; actual counts: {counts:?}"
        );
    }
    assert_eq!(
        counts.get("belief_revision").copied().unwrap_or(0),
        0,
        "belief_revision is permanently out of scope (D3 §7); actual counts: {counts:?}"
    );

    Ok(())
}

/// The before/after pair: TWO seeds, TWO fresh stores, never a mutated store.
/// The pair must be diff-derivable from the exports alone, with changed
/// tables inside the six.
#[tokio::test]
async fn r3d_fixture_before_after_pair_from_two_seeds() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::env::var("R3D_FIXTURE_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| scratch("fixture-out"));
    std::fs::create_dir_all(&out_dir)?;

    // Side A: plain seed.
    let (store_a, path_a) = open_fixture_store("before").await?;
    populate(
        &store_a,
        &SideSpec {
            records: RECORDS,
            revise_belief: None,
            extra_claim: false,
        },
    )
    .await?;
    let export_before = out_dir.join("export-before");
    let summary_a = store_a.export_to(&export_before).await?;

    // Side B: modified seed into its OWN fresh store.
    let (store_b, path_b) = open_fixture_store("after").await?;
    populate(
        &store_b,
        &SideSpec {
            records: RECORDS,
            revise_belief: Some(3),
            extra_claim: true,
        },
    )
    .await?;
    let export_after = out_dir.join("export-after");
    let summary_b = store_b.export_to(&export_after).await?;

    assert_ne!(
        summary_a.export_hash, summary_b.export_hash,
        "a revised belief and an added claim must change the export hash"
    );
    assert_eq!(
        summary_a.record_counts.get("epistemic_claim"),
        Some(&RECORDS),
        "before side claim count"
    );
    assert_eq!(
        summary_b.record_counts.get("epistemic_claim"),
        Some(&(RECORDS + 1)),
        "after side must carry the added claim"
    );
    assert_eq!(
        summary_a.record_counts.get("belief"),
        summary_b.record_counts.get("belief"),
        "the revision changes a belief's value, not the belief count"
    );

    std::fs::write(
        out_dir.join("fixture-seed.json"),
        serde_json::to_vec_pretty(&seed_json(RECORDS, None, false))?,
    )?;
    std::fs::write(
        out_dir.join("fixture-seed-after.json"),
        serde_json::to_vec_pretty(&seed_json(RECORDS, Some(3), true))?,
    )?;

    // Check 7 of the pre-registered seam check, satisfied on our side first:
    // changed tables derived from the pair, inside the six, none excluded.
    let changed = changed_tables(&export_before, &export_after)?;
    for table in &changed {
        assert!(
            SIX_TABLES.contains(&table.as_str()),
            "changed table {table} is outside the six named tables (changed: {changed:?})"
        );
    }
    assert!(
        changed.contains(&"belief".to_owned()),
        "the revised belief must appear as changed (changed: {changed:?})"
    );
    assert!(
        changed.contains(&"epistemic_claim".to_owned()),
        "the added claim must appear as changed (changed: {changed:?})"
    );

    eprintln!("R3D_FIXTURE_BEFORE_HASH={}", summary_a.export_hash);
    eprintln!("R3D_FIXTURE_AFTER_HASH={}", summary_b.export_hash);
    eprintln!("R3D_FIXTURE_CHANGED_TABLES={changed:?}");
    eprintln!("R3D_FIXTURE_OUT={}", out_dir.display());

    drop(store_a);
    drop(store_b);
    let _ = std::fs::remove_dir_all(&path_a);
    let _ = std::fs::remove_dir_all(&path_b);

    Ok(())
}
