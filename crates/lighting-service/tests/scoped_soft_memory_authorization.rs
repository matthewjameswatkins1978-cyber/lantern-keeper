//! LK-EW6-IMPLEMENT-001 — adversarial authorization gates for scoped soft memory.
//!
//! Loads `fixtures/ew6-scope/adversarial-corpus.json` and proves the rules Lucy
//! accepted, in this order:
//!
//! * authorization is EXACT canonical scope equality; scope overlap never
//!   authorizes, so a same-project/different-workspace record stays denied;
//! * a generic access scope never widens access to a narrower record, and an
//!   unbound legacy record is never authorized at all;
//! * the holder must be the record's owner or appear in `visible_to_holders`;
//! * episode/project association links are NOT authorization;
//! * the bounded read uses a `limit + 1` fetch so `capped` is honest with no
//!   second COUNT;
//! * the service wiring in `compile_context_scoped` authorizes before relevance,
//!   so a stronger lexical match cannot rescue an unauthorized record, and a
//!   caller with no holder at all gets no soft memory.
//!
//! Every record in the corpus carries the same query cue, so no result below can
//! be explained by keyword luck.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use lighting_core::{
    Episode, EpisodeProjectLink, EpisodeTitle, EpistemicRepository, MemoryItemKind,
    MemoryItemSearch, MemoryPathRepository, NewSource, Project, ProjectLinkKind, ProjectName,
    ProjectStatus, Scope, ScopedMemoryAccess, ScopedMemoryQuery, Source, SourceContent, SourceKind,
    SourceRange, SourceRepository, SourceTitle, StoreSourceResult, memory_item_authorized,
};
use lighting_service::EpistemicService;
use lighting_service::epistemic_dto::{ContextCompileRequest, MemoryItemRequest};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealMemoryPathRepository, SurrealSourceRepository,
    SurrealStore,
};
use serde_json::Value;
use uuid::Uuid;

const CORPUS: &str = include_str!("../../../fixtures/ew6-scope/adversarial-corpus.json");
const SCHEMA: &str = "lantern-ew6-scope-adversarial-v1";

fn test_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-ew6-scope-{}",
        Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "ew6_scope".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

fn scope_from(value: &Value) -> Option<Scope> {
    if value.is_null() {
        return None;
    }
    let map: BTreeMap<String, String> = serde_json::from_value(value.clone()).expect("scope map");
    Some(map)
}

fn kind_of(value: &str) -> MemoryItemKind {
    match value {
        "lesson" => MemoryItemKind::Lesson,
        "open_loop" => MemoryItemKind::OpenLoop,
        other => panic!("unexpected fixture kind {other}"),
    }
}

struct Ready {
    service: EpistemicService,
    repo: Arc<SurrealEpistemicRepository>,
    ref_to_id: BTreeMap<String, String>,
}

async fn seed() -> Result<Ready, Box<dyn std::error::Error + Send + Sync>> {
    let corpus: Value = serde_json::from_str(CORPUS)?;
    assert_eq!(corpus["schema"].as_str(), Some(SCHEMA), "unexpected schema");

    let store = SurrealStore::connect(&embedded_config(test_path())).await?;
    store.initialise_schema().await?;
    let repo = Arc::new(SurrealEpistemicRepository::new(store.clone()));
    repo.migrate().await?;
    let source_repo = Arc::new(SurrealSourceRepository::new(store.clone()));
    source_repo.migrate().await?;
    let memory_path_repo = Arc::new(SurrealMemoryPathRepository::new(store.clone()));
    memory_path_repo.migrate().await?;
    let service = EpistemicService::new_with_evidence(
        repo.clone(),
        source_repo.clone(),
        memory_path_repo.clone(),
    );

    // An episode with a Primary project link proves that an association link is
    // not an authorization claim.
    let content =
        SourceContent::new("# alpha note\n\nbounded retrieval note used only to own an episode\n")
            .map_err(|error| format!("bad source content: {error}"))?;
    let stored = source_repo
        .store(Source::create(NewSource {
            kind: SourceKind::Markdown,
            title: SourceTitle::new("alpha note".to_owned())
                .map_err(|error| format!("bad title: {error}"))?,
            content: content.clone(),
        }))
        .await?;
    let source_id = match stored {
        StoreSourceResult::Stored(source) => source.id().clone(),
        StoreSourceResult::Duplicate { existing_id, .. } => existing_id,
    };
    let project = memory_path_repo
        .create_project(Project::new(
            ProjectName::new("alpha").map_err(|error| format!("bad project name: {error}"))?,
            ProjectStatus::Active,
        ))
        .await?;
    let episode = memory_path_repo
        .create_episode(Episode::new(
            EpisodeTitle::new("alpha note").map_err(|error| format!("bad episode: {error}"))?,
            SourceRange::new(source_id, 0, content.as_bytes().len(), &content)
                .map_err(|error| format!("bad range: {error}"))?,
        ))
        .await?;
    memory_path_repo
        .link_episode_project(EpisodeProjectLink::new(
            episode.id().clone(),
            project.id().clone(),
            ProjectLinkKind::Primary,
        ))
        .await?;

    let mut ref_to_id: BTreeMap<String, String> = BTreeMap::new();
    for item in corpus["items"].as_array().expect("items") {
        let linked = item.get("episode_link").is_some();
        let stored = service
            .remember_soft(MemoryItemRequest {
                kind: kind_of(item["kind"].as_str().expect("kind")),
                lesson_applicability: None,
                content: item["content"].as_str().expect("content").to_owned(),
                source_id: None,
                episode_id: linked.then(|| episode.id().as_str().to_owned()),
                originator_actor_id: Some("matthew".to_owned()),
                transmitter_actor_id: None,
                holder_actor_id: Some(item["holder"].as_str().expect("holder").to_owned()),
                scope: scope_from(&item["scope"]),
                visible_to_holders: item["visible_to_holders"]
                    .as_array()
                    .expect("visible list")
                    .iter()
                    .map(|value| value.as_str().expect("holder").to_owned())
                    .collect(),
                salience: 0.8,
            })
            .await?;
        ref_to_id.insert(
            item["ref"].as_str().expect("ref").to_owned(),
            stored.id.to_string(),
        );
    }

    // Cap fillers: five authorized records in the same scope as `access`.
    let cap = &corpus["cap"];
    let cap_scope = scope_from(&cap["scope"]);
    let cap_holder = cap["holder"].as_str().expect("cap holder").to_owned();
    for reference in cap["refs"].as_array().expect("cap refs") {
        let reference = reference.as_str().expect("ref").to_owned();
        let stored = service
            .remember_soft(MemoryItemRequest {
                kind: MemoryItemKind::Lesson,
                lesson_applicability: None,
                content: format!("bounded retrieval cap filler for {reference}"),
                source_id: None,
                episode_id: None,
                originator_actor_id: Some("matthew".to_owned()),
                transmitter_actor_id: None,
                holder_actor_id: Some(cap_holder.clone()),
                scope: cap_scope.clone(),
                visible_to_holders: Vec::new(),
                salience: 0.5,
            })
            .await?;
        ref_to_id.insert(reference, stored.id.to_string());
    }

    Ok(Ready {
        service,
        repo,
        ref_to_id,
    })
}

async fn scoped_ids(
    ready: &Ready,
    access: &ScopedMemoryAccess,
    limit: usize,
) -> Result<(BTreeSet<String>, bool), Box<dyn std::error::Error + Send + Sync>> {
    let result = ready
        .repo
        .search_memory_items_scoped(&ScopedMemoryQuery {
            phrase: None,
            limit,
            access: access.clone(),
        })
        .await?;
    let ids = result
        .items
        .iter()
        .map(|item| item.id.to_string())
        .collect::<BTreeSet<_>>();
    Ok((ids, result.capped))
}

/// The materialized reference path: one full scan filtered by the single
/// authorization rule. Used to prove the native SQL bound agrees with it.
async fn default_scoped_ids(
    ready: &Ready,
    access: &ScopedMemoryAccess,
    phrase: Option<&str>,
) -> Result<BTreeSet<String>, Box<dyn std::error::Error + Send + Sync>> {
    let rows = ready
        .repo
        .search_memory_items(&MemoryItemSearch {
            phrase: phrase.map(str::to_owned),
            include_archived: false,
            limit: 0,
        })
        .await?;
    Ok(rows
        .into_iter()
        .filter(|item| memory_item_authorized(item, access))
        .take(64)
        .map(|item| item.id.to_string())
        .collect())
}

fn access_from(read: &Value) -> ScopedMemoryAccess {
    ScopedMemoryAccess::new(
        scope_from(&read["scope"]).expect("read scope is bound"),
        read["holder"].as_str().expect("read holder").to_owned(),
    )
    .expect("access is valid")
}

#[test]
fn scoped_soft_memory_authorization_gates() -> Result<(), Box<dyn std::error::Error>> {
    let worker = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(run_authorization_gates())
        })?;
    match worker.join() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error.to_string().into()),
        Err(_) => Err("scoped authorization test thread panicked".into()),
    }
}

async fn run_authorization_gates() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let corpus: Value = serde_json::from_str(CORPUS)?;
    let ready = seed().await?;
    assert_eq!(
        ready.ref_to_id.len(),
        corpus["items"].as_array().expect("items").len()
            + corpus["cap"]["refs"].as_array().expect("cap refs").len(),
        "every fixture record must be seeded exactly once"
    );

    // --- Fixture-driven expectations, one scoped read per access class.
    let reads = &corpus["reads"];
    let mut per_read: BTreeMap<String, usize> = BTreeMap::new();
    for expectation in corpus["expectations"].as_array().expect("expectations") {
        let read_name = expectation["read"].as_str().expect("read");
        let access = access_from(&reads[read_name]);
        let (ids, _) = scoped_ids(&ready, &access, 32).await?;
        let reference = expectation["item"].as_str().expect("item");
        let id = ready
            .ref_to_id
            .get(reference)
            .unwrap_or_else(|| panic!("fixture ref {reference} was never seeded"));
        let authorized = ids.contains(id);
        assert_eq!(
            authorized,
            expectation["authorized"].as_bool().expect("authorized"),
            "read {read_name} on {reference}: expected authorized={}",
            expectation["authorized"]
        );
        *per_read.entry(read_name.to_owned()).or_default() += 1;
    }
    assert!(
        per_read.values().all(|count| *count >= 2)
            && corpus["expectations"]
                .as_array()
                .expect("expectations")
                .len()
                >= 15,
        "every access class must carry expectations and the corpus must stay broad, saw {per_read:?}"
    );
    println!(
        "ew6-scope expectations_checked={} reads={per_read:?}",
        corpus["expectations"]
            .as_array()
            .expect("expectations")
            .len()
    );

    // --- Legacy unbound record: visible unscoped, never scoped.
    let legacy = &corpus["legacy_case"];
    let legacy_ref = legacy["item"].as_str().expect("legacy item");
    let legacy_id = ready.ref_to_id.get(legacy_ref).expect("legacy seeded");
    let unscoped = ready
        .repo
        .search_memory_items(&MemoryItemSearch {
            phrase: None,
            include_archived: false,
            limit: 0,
        })
        .await?;
    let unscoped_ids: BTreeSet<String> = unscoped.iter().map(|item| item.id.to_string()).collect();
    assert_eq!(
        unscoped_ids.contains(legacy_id),
        legacy["expect_visible_in_unscoped"]
            .as_bool()
            .expect("unscoped"),
        "legacy record must stay visible to unscoped reads"
    );
    let access = access_from(&reads["access"]);
    let (scoped, _) = scoped_ids(&ready, &access, 32).await?;
    assert_eq!(
        scoped.contains(legacy_id),
        legacy["expect_visible_in_scoped"]
            .as_bool()
            .expect("scoped"),
        "unbound legacy record must never be authorized by a scoped read"
    );

    // --- Bounded limit+1: honest capped flag, hard bound, no over-read.
    let cap = &corpus["cap"];
    let cap_access = ScopedMemoryAccess::new(
        scope_from(&cap["scope"]).expect("cap scope"),
        cap["holder"].as_str().expect("cap holder").to_owned(),
    )?;
    let limit = cap["limit"].as_u64().expect("limit") as usize;
    let (capped_ids, capped) = scoped_ids(&ready, &cap_access, limit).await?;
    assert_eq!(
        capped_ids.len(),
        cap["expect_returned"].as_u64().expect("returned") as usize,
        "bounded read must return exactly the limit"
    );
    assert_eq!(
        capped,
        cap["expect_capped"].as_bool().expect("capped"),
        "bounded read must disclose that more authorized rows exist"
    );
    let (wide_ids, wide_capped) = scoped_ids(&ready, &cap_access, 64).await?;
    assert!(
        wide_ids.len() > capped_ids.len(),
        "the same access must return more rows under a wider bound"
    );
    assert!(
        !wide_capped,
        "a bound above the authorized count must not report capped"
    );

    // --- The native SQL bound is a projection of the ONE authorization rule: a
    //     full scan filtered by `memory_item_authorized` must agree row for row,
    //     with and without a phrase filter.
    let exact_access = access_from(&reads["access"]);
    let native = ready
        .repo
        .search_memory_items_scoped(&ScopedMemoryQuery {
            phrase: None,
            limit: 64,
            access: exact_access.clone(),
        })
        .await?;
    let native_ids: BTreeSet<String> = native
        .items
        .iter()
        .map(|item| item.id.to_string())
        .collect();
    let materialized_ids = default_scoped_ids(&ready, &exact_access, None).await?;
    assert_eq!(
        native_ids, materialized_ids,
        "the native scope_key/holder bound must agree with memory_item_authorized"
    );
    let native_phrase = ready
        .repo
        .search_memory_items_scoped(&ScopedMemoryQuery {
            phrase: Some("cap filler".to_owned()),
            limit: 64,
            access: exact_access.clone(),
        })
        .await?;
    let native_phrase_ids: BTreeSet<String> = native_phrase
        .items
        .iter()
        .map(|item| item.id.to_string())
        .collect();
    let materialized_phrase_ids =
        default_scoped_ids(&ready, &exact_access, Some("cap filler")).await?;
    assert_eq!(
        native_phrase_ids, materialized_phrase_ids,
        "the native phrase bound must agree with the materialized filter"
    );
    assert!(
        native_phrase_ids.len() < native_ids.len(),
        "the phrase filter must actually narrow the native result"
    );
    println!(
        "ew6-scope native_vs_materialized ids={} phrase_ids={}",
        native_ids.len(),
        native_phrase_ids.len()
    );

    // --- Service wiring: authorization precedes relevance, and no holder means
    //     no soft memory at all.
    let scope = scope_from(&reads["access"]["scope"]).expect("access scope");
    let compile = |actor: Option<String>, budget: usize| {
        let service = ready.service.clone();
        let scope = scope.clone();
        async move {
            service
                .compile_context_scoped(ContextCompileRequest {
                    query: "bounded retrieval lesson".to_owned(),
                    task_context: None,
                    actor,
                    project_hints: Vec::new(),
                    scope,
                    intent: None,
                    item_budget: budget,
                    token_budget: 2_000,
                })
                .await
        }
    };
    let pack = compile(Some("matthew".to_owned()), 32)
        .await
        .map_err(|error| format!("scoped compile failed: {error}"))?;
    let offered: BTreeSet<String> = pack
        .soft_memories
        .iter()
        .map(|item| item.id.to_string())
        .collect();
    let expected_offered: BTreeSet<String> = ["item-exact-owner", "item-delegated"]
        .iter()
        .map(|reference| ready.ref_to_id[*reference].clone())
        .chain(
            cap["refs"]
                .as_array()
                .expect("cap refs")
                .iter()
                .map(|reference| ready.ref_to_id[reference.as_str().expect("ref")].clone()),
        )
        .collect();
    assert_eq!(
        offered, expected_offered,
        "scoped compile must offer exactly the authorized records"
    );
    assert!(
        !pack.soft_memory_capped,
        "a wide bound must not report a capped soft-memory lane"
    );

    let narrow = compile(Some("matthew".to_owned()), 2)
        .await
        .map_err(|error| format!("narrow compile failed: {error}"))?;
    assert!(
        narrow.soft_memories.len() <= 2,
        "the item bound must still hold for soft memory"
    );
    assert!(
        narrow.soft_memory_capped,
        "a narrow bound over more authorized rows must disclose capped"
    );

    let anonymous = compile(None, 32)
        .await
        .map_err(|error| format!("anonymous compile failed: {error}"))?;
    assert!(
        anonymous.soft_memories.is_empty(),
        "a caller with no holder must authorize nothing: {:?}",
        anonymous
            .soft_memories
            .iter()
            .map(|item| &item.content)
            .collect::<Vec<_>>()
    );

    // --- Foreign holder: matching scope is not enough.
    let foreign = access_from(&reads["unauthorized_holder"]);
    let (foreign_ids, _) = scoped_ids(&ready, &foreign, 32).await?;
    assert!(
        !foreign_ids.contains(&ready.ref_to_id["item-exact-owner"]),
        "an unauthorized holder must not read another holder's record"
    );
    assert!(
        foreign_ids.contains(&ready.ref_to_id["item-foreign-holder"]),
        "the owning holder must still read its own record"
    );

    println!(
        "ew6-scope authorized_in_access_scope={} capped_limit={limit} wide={} anonymous_offered=0",
        expected_offered.len(),
        wide_ids.len()
    );
    Ok(())
}
