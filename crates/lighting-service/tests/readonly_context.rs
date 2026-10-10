use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use lighting_core::EpistemicRepository;
use lighting_core::{MemoryItem, MemoryItemKind, NewMemoryItem};
use lighting_service::{
    EpistemicService,
    epistemic_dto::{ContextCompileRequest, MemoryItemSearchRequest},
};
use lighting_store_surreal::{
    StoreConfig, SurrealEpistemicRepository, SurrealSourceRepository, SurrealStore,
};
use uuid::Uuid;

fn config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "readonly_context_test".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

async fn counts(store: &SurrealStore) -> Result<(i64, i64), Box<dyn std::error::Error>> {
    let repo = SurrealSourceRepository::new(store.clone());
    let packs: Vec<surrealdb::types::Object> = repo
        .raw_query("SELECT count() FROM context_pack GROUP ALL")
        .await?
        .take(0)?;
    let traces: Vec<surrealdb::types::Object> = repo
        .raw_query("SELECT count() FROM trace GROUP ALL")
        .await?
        .take(0)?;
    let count = |rows: &[surrealdb::types::Object]| -> Result<i64, Box<dyn std::error::Error>> {
        Ok(rows
            .first()
            .and_then(|row| row.get("count"))
            .cloned()
            .ok_or("count missing")?
            .into_int()?)
    };
    Ok((count(&packs)?, count(&traces)?))
}

#[tokio::test]
async fn remote_context_compilation_does_not_persist_packs_or_traces_after_reopen()
-> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::temp_dir().join(format!(
        "lantern-readonly-context-{}",
        Uuid::new_v4().simple()
    ));
    let (before, pack_id) = {
        let store = SurrealStore::connect(&config(path.clone())).await?;
        store.initialise_schema().await?;
        let repo = SurrealEpistemicRepository::new(store.clone());
        repo.migrate().await?;
        for (holder, content) in [
            ("matthew", "synthetic shared marker for Matthew"),
            ("lucy", "synthetic shared marker for Lucy"),
        ] {
            repo.store_memory_item(MemoryItem::new(NewMemoryItem {
                episode_id: None,
                source_id: None,
                kind: MemoryItemKind::Idea,
                content: content.to_owned(),
                originator_actor_id: Some(holder.to_owned()),
                transmitter_actor_id: None,
                holder_actor_id: Some(holder.to_owned()),
                salience: 0.8,
                created_at: chrono::Utc::now(),
            })?)
            .await?;
        }
        let before = counts(&store).await?;
        let service = EpistemicService::new(Arc::new(repo.clone()));
        let search = service
            .search_soft_readonly(MemoryItemSearchRequest {
                phrase: Some("synthetic shared marker".to_owned()),
                include_archived: true,
                limit: 50,
            })
            .await?;
        assert_eq!(search.len(), 1);
        assert_eq!(search[0].holder_actor_id.as_deref(), Some("matthew"));
        let selected = service
            .get_memory_item_readonly(search[0].id.as_str())
            .await?;
        assert_eq!(selected.id, search[0].id);
        let fixture_memories = repo
            .search_memory_items(&lighting_core::MemoryItemSearch {
                phrase: None,
                include_archived: true,
                limit: 0,
            })
            .await?;
        let lucy_id = fixture_memories
            .iter()
            .find(|memory| memory.holder_actor_id.as_deref() == Some("lucy"))
            .expect("Lucy fixture exists")
            .id
            .to_string();
        assert!(service.get_memory_item_readonly(&lucy_id).await.is_err());
        let pack = service
            .compile_context_readonly(ContextCompileRequest {
                query: "synthetic shared marker".to_owned(),
                actor: Some("untrusted-client-actor".to_owned()),
                project_hints: Vec::new(),
                scope: BTreeMap::new(),
                intent: None,
                item_budget: 4,
                token_budget: 512,
            })
            .await?;
        assert_eq!(repo.get_context_pack(&pack.id).await?, None);
        assert!(
            pack.soft_memories
                .iter()
                .all(|memory| memory.holder_actor_id.as_deref() == Some("matthew"))
        );
        assert!(
            pack.soft_memories
                .iter()
                .any(|memory| memory.content.contains("Matthew"))
        );
        assert!(
            !pack
                .generated_context
                .contains("synthetic shared marker for Lucy")
        );
        assert_eq!(counts(&store).await?, before);
        (before, pack.id)
    };
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let reopened = SurrealStore::connect(&config(path)).await?;
    reopened.initialise_schema().await?;
    let reopened_repo = SurrealEpistemicRepository::new(reopened.clone());
    reopened_repo.migrate().await?;
    assert_eq!(counts(&reopened).await?, before);
    assert_eq!(reopened_repo.get_context_pack(&pack_id).await?, None);
    Ok(())
}
