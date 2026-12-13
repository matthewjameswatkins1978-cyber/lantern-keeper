//! LK-EW6 capture identity — store-level dedupe is the whole capture, not text.
//!
//! Lucy's HOLD on `693f6fd` found that `MemoryItem::new` built `dedupe_key`
//! from kind + content only, and the Surreal store looked that key up globally
//! and returned the previous decoded row *before* any scope or holder check. So
//! identical text from another scope or holder could return the wrong record,
//! and an unbound legacy row could swallow a newly bound capture.
//!
//! This file proves the fixed rule, on one recorded store, with every expected
//! value computed rather than assumed:
//!
//! * dedupe identity is kind + normalized scope + holder + visible holders +
//!   content, so identical text in another scope, another holder, another ACL,
//!   or with no scope at all is a *different* record;
//! * an identical capture still replays the recorded row (dedupe preserved);
//! * a replay never rewrites the recorded ACL;
//! * legacy/unbound captures keep their own identity and never resolve to a
//!   bound record, and never absorb one;
//! * authorization still follows each row's own stored ACL, not the shared text.
//!
//! The second test records the native-vs-hosted trust boundary as a dependency
//! fact: the hosted worker cannot reach these native capture APIs at all.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use lighting_core::{
    EpistemicRepository, MemoryItem, MemoryItemId, MemoryItemKind, MemoryItemSearch, Scope,
    ScopedMemoryAccess, ScopedMemoryQuery,
};
use lighting_service::EpistemicService;
use lighting_service::epistemic_dto::MemoryItemRequest;
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealMemoryPathRepository, SurrealSourceRepository,
    SurrealStore,
};
use uuid::Uuid;

/// One sentence, captured many times under different identities. Nothing below
/// can be explained by distinguishing on the text.
const TEXT: &str = "bounded retrieval policy: read with limit + 1 and report capped";

fn test_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-capture-identity-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "ew6_capture".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn scope(pairs: &[(&str, &str)]) -> Scope {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect::<BTreeMap<String, String>>()
}

struct Harness {
    service: EpistemicService,
    repo: Arc<SurrealEpistemicRepository>,
}

async fn harness() -> Result<Harness, Box<dyn std::error::Error + Send + Sync>> {
    let store = SurrealStore::connect(&embedded_config(test_path())).await?;
    store.initialise_schema().await?;
    let repo = Arc::new(SurrealEpistemicRepository::new(store.clone()));
    repo.migrate().await?;
    let source_repo = Arc::new(SurrealSourceRepository::new(store.clone()));
    source_repo.migrate().await?;
    let memory_path_repo = Arc::new(SurrealMemoryPathRepository::new(store.clone()));
    memory_path_repo.migrate().await?;
    let service = EpistemicService::new_with_evidence(repo.clone(), source_repo, memory_path_repo);
    Ok(Harness { service, repo })
}

async fn capture(
    harness: &Harness,
    scope: Option<Scope>,
    holder: &str,
    visible_to_holders: &[&str],
) -> Result<MemoryItem, Box<dyn std::error::Error + Send + Sync>> {
    capture_content(harness, scope, holder, visible_to_holders, TEXT).await
}

async fn capture_content(
    harness: &Harness,
    scope: Option<Scope>,
    holder: &str,
    visible_to_holders: &[&str],
    content: &str,
) -> Result<MemoryItem, Box<dyn std::error::Error + Send + Sync>> {
    harness
        .service
        .remember_soft(MemoryItemRequest {
            kind: MemoryItemKind::Lesson,
            content: content.to_owned(),
            source_id: None,
            episode_id: None,
            originator_actor_id: Some("matthew".to_owned()),
            transmitter_actor_id: None,
            holder_actor_id: Some(holder.to_owned()),
            scope,
            lesson_applicability: None,
            visible_to_holders: visible_to_holders
                .iter()
                .map(|holder| (*holder).to_owned())
                .collect(),
            salience: 0.7,
        })
        .await
        .map_err(|error| format!("capture failed: {error}").into())
}

/// Capture with no scope, no holder and no visible holders: the pre-scope shape
/// a legacy row has, and the only shape allowed to replay a legacy row.
async fn capture_unbound(
    harness: &Harness,
    content: &str,
) -> Result<MemoryItem, Box<dyn std::error::Error + Send + Sync>> {
    harness
        .service
        .remember_soft(MemoryItemRequest {
            kind: MemoryItemKind::Lesson,
            content: content.to_owned(),
            source_id: None,
            episode_id: None,
            originator_actor_id: Some("matthew".to_owned()),
            transmitter_actor_id: None,
            holder_actor_id: None,
            scope: None,
            visible_to_holders: Vec::new(),
            lesson_applicability: None,
            salience: 0.7,
        })
        .await
        .map_err(|error| format!("capture failed: {error}").into())
}

async fn scoped_ids(
    harness: &Harness,
    scope: &Scope,
    actor: &str,
) -> Result<BTreeSet<String>, Box<dyn std::error::Error + Send + Sync>> {
    let access = ScopedMemoryAccess::new(scope.clone(), actor.to_owned())
        .map_err(|error| format!("access is invalid: {error}"))?;
    let result = harness
        .repo
        .search_memory_items_scoped(&ScopedMemoryQuery {
            phrase: None,
            limit: 32,
            access,
        })
        .await?;
    Ok(result
        .items
        .iter()
        .map(|item| item.id.to_string())
        .collect::<BTreeSet<String>>())
}

#[test]
fn scoped_soft_memory_capture_identity_is_not_content() -> Result<(), Box<dyn std::error::Error>> {
    let worker = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(run_capture_identity())
        })?;
    match worker.join() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error.to_string().into()),
        Err(_) => Err("capture identity test thread panicked".into()),
    }
}

async fn run_capture_identity() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let harness = harness().await?;
    let alpha = scope(&[("project", "alpha")]);
    // Same project, different workspace: a scope that overlaps but never equals.
    let beta = scope(&[("project", "alpha"), ("workspace", "beta")]);

    let owner = capture(&harness, Some(alpha.clone()), "matthew", &[]).await?;

    // 1. An identical capture replays the recorded row: dedupe still works, and
    //    a narrow scope is not turned into a per-capture duplicate machine.
    let replay = capture(&harness, Some(alpha.clone()), "matthew", &[]).await?;
    assert_eq!(
        replay.id, owner.id,
        "an identical capture must replay the recorded row"
    );

    // 2. Same text, same holder, different scope.
    let other_scope = capture(&harness, Some(beta.clone()), "matthew", &[]).await?;
    assert_ne!(
        other_scope.id, owner.id,
        "another scope must never return this scope's record"
    );
    assert_eq!(
        other_scope.scope,
        Some(beta.clone()),
        "the returned record must carry the requested scope"
    );

    // 3. Same text, same scope, different holder.
    let other_holder = capture(&harness, Some(alpha.clone()), "lucy-untrusted", &[]).await?;
    assert_ne!(
        other_holder.id, owner.id,
        "another holder must never return this holder's record"
    );
    assert_eq!(
        other_holder.holder_actor_id.as_deref(),
        Some("lucy-untrusted"),
        "the returned record must carry the requesting holder"
    );

    // 4. Same text, same scope, same holder, changed visible-holder set.
    let granted = capture(&harness, Some(alpha.clone()), "matthew", &["muse-ember"]).await?;
    assert_ne!(
        granted.id, owner.id,
        "a changed visible-holder set is a different capture, not the old record"
    );
    assert_eq!(
        granted.visible_to_holders,
        vec!["muse-ember".to_owned()],
        "a capture must never inherit or rewrite another capture's ACL"
    );
    assert!(
        owner.visible_to_holders.is_empty(),
        "the ungranted record's ACL must stay untouched: {:?}",
        owner.visible_to_holders
    );

    // 5. Bound versus unbound: identical text, no scope at all.
    let unbound = capture(&harness, None, "matthew", &[]).await?;
    assert_ne!(
        unbound.id, owner.id,
        "an unbound capture must never resolve to a bound record"
    );
    assert!(
        unbound.scope.is_none() && unbound.scope_key.is_none(),
        "an unbound capture must stay unbound: {:?}",
        unbound.scope
    );
    let unbound_replay = capture(&harness, None, "matthew", &[]).await?;
    assert_eq!(
        unbound_replay.id, unbound.id,
        "unbound identities still dedupe against themselves"
    );

    // 6. Enumerate the store rather than trusting the calls above: one row per
    //    capture identity, and content alone identifies none of them.
    let all = harness
        .repo
        .search_memory_items(&MemoryItemSearch {
            phrase: None,
            include_archived: true,
            limit: 0,
        })
        .await?;
    let identical: Vec<&MemoryItem> = all.iter().filter(|item| item.content == TEXT).collect();
    let mut keys: Vec<&str> = identical
        .iter()
        .map(|item| item.dedupe_key.as_str())
        .collect();
    keys.sort_unstable();
    keys.dedup();
    // owner, other_scope, other_holder, granted, unbound. Both replays resolved
    // to existing rows, so they must not appear twice.
    assert_eq!(
        identical.len(),
        5,
        "one row per distinct capture identity: {keys:?}"
    );
    assert_eq!(
        keys.len(),
        5,
        "content alone must not identify a capture: {keys:?}"
    );

    // 7. Authorization follows each row's own stored ACL, not the shared text.
    let matthew_ids = scoped_ids(&harness, &alpha, "matthew").await?;
    assert!(
        matthew_ids.contains(&owner.id.to_string())
            && matthew_ids.contains(&granted.id.to_string()),
        "the owner must read both of its own captures: {matthew_ids:?}"
    );
    assert!(
        !matthew_ids.contains(&other_holder.id.to_string()),
        "the owner must not read another holder's capture: {matthew_ids:?}"
    );
    let ember_ids = scoped_ids(&harness, &alpha, "muse-ember").await?;
    assert_eq!(
        ember_ids,
        BTreeSet::from([granted.id.to_string()]),
        "an explicitly visible holder reads exactly the granting row"
    );
    let lucy_ids = scoped_ids(&harness, &alpha, "lucy-untrusted").await?;
    assert_eq!(
        lucy_ids,
        BTreeSet::from([other_holder.id.to_string()]),
        "a holder reads only its own capture, never the same text captured elsewhere"
    );

    println!(
        "ew6-capture-identity stored_rows={} identical_text_rows={} distinct_identities={} replay_pairs=2",
        all.len(),
        identical.len(),
        keys.len()
    );
    Ok(())
}

/// A row captured before scope binding existed must still replay as itself.
///
/// Two failure modes are guarded here at once. A key shape that no longer
/// matches pre-scope rows turns every legitimately repeated capture into a
/// duplicate; a key shape that can be spoofed lets a different capture absorb
/// this one's row. The store resolves the key as a lookup hint only and returns
/// a row only when [`MemoryItem::shares_capture_identity`] accepts the whole
/// capture, so the legacy key shape is safe to keep.
#[test]
fn legacy_unbound_rows_still_replay() -> Result<(), Box<dyn std::error::Error>> {
    let worker = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(run_legacy_replay())
        })?;
    match worker.join() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error.to_string().into()),
        Err(_) => Err("legacy replay test thread panicked".into()),
    }
}

/// Build a memory item exactly as the pre-scope constructor did: no scope, no
/// scope key, no visible holders, and a content-only `Kind|content` dedupe key.
fn legacy_row(id: MemoryItemId, content: &str, archived: bool) -> MemoryItem {
    MemoryItem {
        id,
        episode_id: None,
        source_id: None,
        kind: MemoryItemKind::Lesson,
        content: content.to_owned(),
        originator_actor_id: Some("matthew".to_owned()),
        transmitter_actor_id: None,
        holder_actor_id: None,
        scope: None,
        visible_to_holders: Vec::new(),
        scope_key: None,
        salience: 0.7,
        reinforcement_count: 0,
        last_reinforced_at: None,
        pinned: false,
        archived,
        created_at: chrono::Utc::now(),
        lesson_applicability: None,
        dedupe_key: format!("{:?}|{content}", MemoryItemKind::Lesson),
    }
}

async fn run_legacy_replay() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    const LEGACY_TEXT: &str = "pre-ew6 lesson: bound reads report capped, never a total";
    const ARCHIVED_TEXT: &str = "pre-ew6 lesson: retired marker stays inert";
    let harness = harness().await?;
    let alpha = scope(&[("project", "alpha")]);

    // 1. The unbound key shape is byte-identical to the pre-scope key, which is
    //    the only reason a pre-existing row can be found again at all.
    let unbound = capture_unbound(&harness, TEXT).await?;
    assert_eq!(
        unbound.dedupe_key,
        format!("{:?}|{}", MemoryItemKind::Lesson, TEXT),
        "an unbound capture must keep the pre-scope dedupe key"
    );

    // 2. A row written before scope binding ignores the new fields entirely and
    //    is still found, decoded and returned as itself.
    let legacy_id = MemoryItemId::new(Uuid::new_v4().to_string())?;
    let stored = harness
        .repo
        .store_memory_item(legacy_row(legacy_id.clone(), LEGACY_TEXT, false))
        .await?;
    assert_eq!(stored.id, legacy_id, "the seeded legacy row must be stored");
    let replay = capture_unbound(&harness, LEGACY_TEXT).await?;
    assert_eq!(
        replay.id, legacy_id,
        "an identical unbound capture must replay the pre-existing row, not duplicate it"
    );

    // 3. A bound capture with the same text is a different record and must never
    //    be served the legacy row.
    let bound = capture_content(&harness, Some(alpha.clone()), "matthew", &[], LEGACY_TEXT).await?;
    assert_ne!(
        bound.id, legacy_id,
        "a bound capture must never absorb a legacy unbound row"
    );
    assert_ne!(
        bound.dedupe_key, stored.dedupe_key,
        "bound and legacy keys must never collide"
    );
    let matthew_ids = scoped_ids(&harness, &alpha, "matthew").await?;
    assert!(
        !matthew_ids.contains(&legacy_id.to_string()),
        "an unbound legacy row is readable only through the unscoped path: {matthew_ids:?}"
    );
    assert!(
        matthew_ids.contains(&bound.id.to_string()),
        "the bound capture is readable in its own scope: {matthew_ids:?}"
    );

    // 4. An archived legacy row replays as itself and stays inert: no duplicate,
    //    no resurrection into scoped reads.
    let archived_id = MemoryItemId::new(Uuid::new_v4().to_string())?;
    harness
        .repo
        .store_memory_item(legacy_row(archived_id.clone(), ARCHIVED_TEXT, true))
        .await?;
    let archived_replay = capture_unbound(&harness, ARCHIVED_TEXT).await?;
    assert_eq!(
        archived_replay.id, archived_id,
        "an archived legacy row must replay as itself rather than duplicate"
    );
    assert!(
        archived_replay.archived,
        "replay must not un-archive a retired row"
    );
    assert!(
        !scoped_ids(&harness, &alpha, "matthew")
            .await?
            .contains(&archived_id.to_string()),
        "an archived unbound row must never appear in a scoped read"
    );

    // 5. A replay whose capture identity no longer matches the row fails closed
    //    instead of rewriting the stored ACL. This is the revocation path: a
    //    changed visible-holder set is a new capture, never an edit.
    let granted = capture_content(
        &harness,
        Some(alpha.clone()),
        "matthew",
        &["muse-ember"],
        TEXT,
    )
    .await?;
    let mut revoking = granted.clone();
    revoking.visible_to_holders.clear();
    let refused = harness.repo.store_memory_item(revoking).await;
    let message = match refused {
        Ok(row) => panic!(
            "a changed capture identity must be refused, got row {}",
            row.id
        ),
        Err(error) => error.to_string(),
    };
    assert!(
        message.contains("different capture identity"),
        "the refusal must name the identity mismatch: {message}"
    );
    let ember_ids = scoped_ids(&harness, &alpha, "muse-ember").await?;
    assert!(
        ember_ids.contains(&granted.id.to_string()),
        "a refused replay must leave the granted ACL intact: {ember_ids:?}"
    );

    // 6. Enumerate: the legacy text exists once, in two identities (legacy row
    //    and bound capture), and the archived text exactly once.
    let all = harness
        .repo
        .search_memory_items(&MemoryItemSearch {
            phrase: None,
            include_archived: true,
            limit: 0,
        })
        .await?;
    let legacy_rows = all
        .iter()
        .filter(|item| item.content == LEGACY_TEXT)
        .count();
    let archived_rows = all
        .iter()
        .filter(|item| item.content == ARCHIVED_TEXT)
        .count();
    assert_eq!(
        legacy_rows, 2,
        "legacy text: one legacy row plus one bound capture"
    );
    assert_eq!(
        archived_rows, 1,
        "the archived legacy row must not duplicate"
    );

    // 7. No bound-key spoofing: a holder id containing the separator and commas
    //    cannot forge another capture's identity.
    let spoof_holder = format!("muse{}ember,matthew", '\u{1f}');
    let spoofed = capture_content(
        &harness,
        Some(alpha.clone()),
        "matthew",
        &[&spoof_holder],
        TEXT,
    )
    .await?;
    assert_ne!(
        spoofed.id, granted.id,
        "a crafted holder id must not collide with another capture"
    );
    assert_ne!(
        spoofed.dedupe_key, granted.dedupe_key,
        "the bound key must stay unambiguous for hostile holder ids"
    );

    println!(
        "ew6-legacy-replay legacy_rows={legacy_rows} archived_rows={archived_rows} \
         bound_key_distinct=true acl_rewrite_refused=true"
    );
    Ok(())
}

///
/// The authority-bearing inputs of `remember_soft` (`scope`, `holder_actor_id`,
/// `visible_to_holders`) are trusted local caller inputs. That is only defensible
/// because no network-facing surface can supply them: `lighting-worker` depends
/// on `lighting-core` and `lighting-store-d1`, never on `lighting-service`, and
/// its own remember path binds actor and scope from the authenticated principal.
/// This is a compile-time fact about the deployed graph, not a claim of hosted
/// enforcement for native-only code.
#[test]
fn hosted_worker_cannot_reach_native_capture_apis() {
    const WORKER_MANIFEST: &str = include_str!("../../../apps/lighting-worker/Cargo.toml");
    assert!(
        !WORKER_MANIFEST.contains("lighting-service"),
        "the hosted worker must not depend on the native service crate:\n{WORKER_MANIFEST}"
    );
    assert!(
        WORKER_MANIFEST.contains("lighting-store-d1"),
        "the hosted worker writes through the D1 store, whose remember identity is \
         principal + scope_hash + idempotency key:\n{WORKER_MANIFEST}"
    );
}
