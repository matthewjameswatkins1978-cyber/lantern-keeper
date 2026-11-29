//! LK-12A slice 1 — scoped graph projection feasibility (synthetic only).
//!
//! The edge table (`memory_relation`) is deliberately unscoped: it carries no
//! scope column, and `GraphRelation` has no scope field. Scope for a graph
//! projection therefore lives at the projection boundary and is enforced by
//! resolving both endpoints against the proven scoped belief read
//! (`list_beliefs_scoped`: `WHERE scope = $scope AND stale = false ... LIMIT`).
//! Anything that fails resolution fails CLOSED: cross-scope, dangling and
//! stale endpoints are excluded and disclosed as counts, never silently kept.
//!
//! This slice is a read-only prototype: no production wiring, no index DDL, no
//! fusion predicate in the store. The projection is a pure function over
//! listed relations and scoped reads; nothing is written or mutated, which the
//! test proves by counting tables before and after.

use lighting_core::{
    Belief, EpistemicRepository, GraphRelation, NewBelief, NewGraphRelation, Scope, TrustClass,
};
use lighting_store_surreal::{StoreConfig, SurrealEpistemicRepository, SurrealStore};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const FIXTURE: &str = include_str!("fixtures/12a-graph.json");
const HOP_CAP: usize = 2;
const FANOUT_CAP: usize = 4;
const SCOPED_READ_LIMIT: usize = 64;
const TOP_K: usize = 5;

fn test_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "lantern-keeper-12a-graph-{}",
        uuid::Uuid::new_v4().simple()
    ))
}

fn embedded_config(path: PathBuf) -> StoreConfig {
    let mut config = StoreConfig::from_env();
    config.storage = "embedded-surrealkv".to_owned();
    config.path = path;
    config.namespace = "graph_feasibility".to_owned();
    config.database = "integration".to_owned();
    config.username.clear();
    config.password.clear();
    config
}

/// What the projection is allowed to reach, plus stable labels for
/// deterministic ranking (stored ids are uuids; ranking must not depend on
/// them).
struct Seeded {
    scope_a: Scope,
    scope_b: Scope,
    /// fixture key -> stored belief id string
    ids: BTreeMap<String, String>,
    /// stored id -> fixture key (stable tie-break label)
    labels: BTreeMap<String, String>,
    relations: Vec<GraphRelation>,
}

fn scope_of(fixture: &Value, lane: &str) -> Scope {
    serde_json::from_value(fixture[lane].clone()).expect("scope object")
}

async fn seed(
    epi: &SurrealEpistemicRepository,
    fixture: &Value,
) -> Result<Seeded, Box<dyn std::error::Error>> {
    let scope_a = scope_of(fixture, "scope_a");
    let scope_b = scope_of(fixture, "scope_b");
    let at = chrono::Utc::now();
    let mut ids = BTreeMap::new();
    let mut labels = BTreeMap::new();
    for belief in fixture["beliefs"].as_array().expect("beliefs") {
        let key = belief["key"].as_str().expect("key").to_owned();
        let lane = belief["scope"].as_str().expect("lane");
        let scope = if lane == "a" {
            scope_a.clone()
        } else {
            scope_b.clone()
        };
        let content = belief["content"].as_str().expect("content").to_owned();
        let mut stored = Belief::new(NewBelief {
            holder_key: "matthew".to_owned(),
            subject_key: format!("ew12a.{key}"),
            predicate_key: format!("graph_probe_{key}"),
            current_value: content,
            scope,
            confidence: 0.8,
            trust_class: TrustClass::Direct,
            known_from: at,
            valid_from: Some(at),
            created_at: at,
        })?;
        stored.stale = belief["stale"].as_bool().unwrap_or(false);
        let stored = epi.store_belief(stored).await?;
        labels.insert(stored.id.to_string(), key.clone());
        ids.insert(key, stored.id.to_string());
    }
    let mut relations = Vec::new();
    for relation in fixture["relations"].as_array().expect("relations") {
        let from = relation["from"].as_str().expect("from");
        let to = relation["to"].as_str().expect("to");
        let in_id = ids.get(from).cloned().unwrap_or_else(|| from.to_owned());
        let out_id = ids.get(to).cloned().unwrap_or_else(|| to.to_owned());
        let stored = GraphRelation::new(NewGraphRelation {
            in_id,
            out_id,
            relation_type: relation["type"].as_str().expect("type").to_owned(),
            origin: "test:12a-fixture".to_owned(),
            confidence: 0.9,
            resolved: true,
            created_at: at,
        })?;
        relations.push(epi.store_relation(stored).await?);
    }
    Ok(Seeded {
        scope_a,
        scope_b,
        ids,
        labels,
        relations,
    })
}

/// Pure scoped projection. Edges are traversed in both directions (recall is
/// associative), but only ever into endpoints that resolve in the requested
/// scope and are non-stale. Deterministic: edges are examined in canonical
/// order, neighbours expand in sorted order under a per-parent fanout cap.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProjectedGraph {
    nodes: Vec<String>,
    distance: BTreeMap<String, usize>,
    edges: Vec<(String, String, String)>,
    examined: usize,
    admitted_edges: usize,
    traversed_edges: usize,
    excluded_out_of_scope: usize,
    excluded_unresolved: usize,
    excluded_stale: usize,
    fanout_truncated: usize,
}

#[allow(clippy::too_many_arguments)]
fn project(
    relations: &[GraphRelation],
    in_scope: &BTreeSet<String>,
    stale: &BTreeSet<String>,
    other_scope: &BTreeSet<String>,
    anchors: &[String],
    hop_cap: usize,
    fanout_cap: usize,
    labels: &BTreeMap<String, String>,
) -> ProjectedGraph {
    let mut examined = 0usize;
    let mut admitted_edges = 0usize;
    let mut excluded_out_of_scope = 0usize;
    let mut excluded_unresolved = 0usize;
    let mut excluded_stale = 0usize;
    let mut adjacency: BTreeMap<String, BTreeSet<(String, String)>> = BTreeMap::new();

    let mut canon: Vec<(String, String, String)> = relations
        .iter()
        .map(|relation| {
            (
                relation.in_id.clone(),
                relation.out_id.clone(),
                relation.relation_type.clone(),
            )
        })
        .collect();
    canon.sort();

    for (left, right, kind) in &canon {
        examined += 1;
        let classify = |endpoint: &String| {
            if in_scope.contains(endpoint) {
                None
            } else if stale.contains(endpoint) {
                Some("stale")
            } else if other_scope.contains(endpoint) {
                Some("out_of_scope")
            } else {
                Some("unresolved")
            }
        };
        let verdict = classify(left).or_else(|| classify(right));
        match verdict {
            None => {
                admitted_edges += 1;
                adjacency
                    .entry(left.clone())
                    .or_default()
                    .insert((right.clone(), kind.clone()));
                adjacency
                    .entry(right.clone())
                    .or_default()
                    .insert((left.clone(), kind.clone()));
            }
            Some("stale") => excluded_stale += 1,
            Some("out_of_scope") => excluded_out_of_scope += 1,
            Some(_) => excluded_unresolved += 1,
        }
    }

    let mut distance: BTreeMap<String, usize> = BTreeMap::new();
    let mut frontier: Vec<String> = Vec::new();
    for anchor in anchors {
        if in_scope.contains(anchor) && !stale.contains(anchor) {
            distance.insert(anchor.clone(), 0);
            frontier.push(anchor.clone());
        }
    }
    frontier.sort();
    let mut fanout_truncated = 0usize;
    for hop in 1..=hop_cap {
        let mut next: Vec<String> = Vec::new();
        for parent in &frontier {
            let neighbours: Vec<&String> = adjacency
                .get(parent)
                .map(|edges| edges.iter().map(|(node, _)| node).collect())
                .unwrap_or_default();
            let mut fresh: Vec<&String> = neighbours
                .into_iter()
                .filter(|node| !distance.contains_key(*node))
                .collect();
            // Fanout selection must be label-stable: stored ids are uuids, so a
            // uuid-ordered cap would cut a DIFFERENT neighbour on every run.
            fresh.sort_by_key(|node| {
                labels
                    .get(*node)
                    .cloned()
                    .unwrap_or_else(|| (*node).clone())
            });
            if fresh.len() > fanout_cap {
                fanout_truncated += 1;
            }
            for node in fresh.into_iter().take(fanout_cap) {
                distance.insert(node.clone(), hop);
                next.push(node.clone());
            }
        }
        next.sort();
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }

    let nodes: Vec<String> = distance.keys().cloned().collect();
    let edges = canon
        .into_iter()
        .filter(|(left, right, _)| distance.contains_key(left) && distance.contains_key(right))
        .collect::<Vec<_>>();
    let traversed_edges = edges.len();

    ProjectedGraph {
        nodes,
        distance,
        edges,
        examined,
        admitted_edges,
        traversed_edges,
        excluded_out_of_scope,
        excluded_unresolved,
        excluded_stale,
        fanout_truncated,
    }
}

fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

fn lexical_hits(cues: &str, candidates: &[(String, String)]) -> Vec<String> {
    let cue_tokens: BTreeSet<String> = tokens(cues).into_iter().collect();
    let mut hits: Vec<String> = candidates
        .iter()
        .filter(|(_, content)| {
            tokens(content)
                .iter()
                .any(|token| cue_tokens.contains(token))
        })
        .map(|(id, _)| id.clone())
        .collect();
    hits.sort();
    hits
}

/// Fuse anchors with the projection: anchors outrank hop 1, hop 1 outranks
/// hop 2; ties break by the stable fixture label so the order never depends on
/// uuid generation. The graph can only ADD items that already passed the
/// scoped projection — it never introduces an endpoint the boundary rejected.
fn fuse(
    anchors: &[String],
    projected: &ProjectedGraph,
    labels: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut scored: Vec<(f32, String, String)> = Vec::new();
    for node in &projected.nodes {
        let score = match projected.distance.get(node) {
            Some(0) => 2.0,
            Some(1) => 1.0,
            _ => 0.5,
        };
        let label = labels.get(node).cloned().unwrap_or_else(|| node.clone());
        scored.push((score, label, node.clone()));
    }
    scored.sort_by(|left, right| {
        right
            .0
            .partial_cmp(&left.0)
            .expect("score")
            .then_with(|| left.1.cmp(&right.1))
    });
    let mut anchor_labels: Vec<(&String, &String)> = anchors
        .iter()
        .map(|anchor| (labels.get(anchor).unwrap_or(anchor), anchor))
        .collect();
    anchor_labels.sort_by(|left, right| left.0.cmp(right.0));
    let mut fused: Vec<String> = anchor_labels
        .into_iter()
        .map(|(_, anchor)| anchor.clone())
        .collect();
    for (_, _, node) in scored {
        if !fused.contains(&node) {
            fused.push(node);
        }
        if fused.len() >= TOP_K {
            break;
        }
    }
    fused.truncate(TOP_K);
    fused
}

#[tokio::test]
async fn scoped_graph_projection_is_faithful_bounded_and_measurable()
-> Result<(), Box<dyn std::error::Error>> {
    let path = test_path();
    let config = embedded_config(path);
    let store = SurrealStore::connect(&config).await?;
    store.initialise_schema().await?;
    let epi = SurrealEpistemicRepository::new(store.clone());
    epi.migrate().await?;

    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture json");
    let seeded = seed(&epi, &fixture).await?;

    // The two proven scoped reads: membership = what the carrier returns.
    let scoped = epi
        .list_beliefs_scoped(&seeded.scope_a, false, SCOPED_READ_LIMIT)
        .await?;
    let scoped_with_stale = epi
        .list_beliefs_scoped(&seeded.scope_a, true, SCOPED_READ_LIMIT)
        .await?;
    let scoped_b = epi
        .list_beliefs_scoped(&seeded.scope_b, true, SCOPED_READ_LIMIT)
        .await?;
    let in_scope: BTreeSet<String> = scoped.iter().map(|belief| belief.id.to_string()).collect();
    let stale: BTreeSet<String> = scoped_with_stale
        .iter()
        .map(|belief| belief.id.to_string())
        .filter(|id| !in_scope.contains(id))
        .collect();
    let other_scope: BTreeSet<String> = scoped_b
        .iter()
        .map(|belief| belief.id.to_string())
        .collect();
    let content: BTreeMap<String, String> = scoped
        .iter()
        .map(|belief| (belief.id.to_string(), belief.current_value.clone()))
        .collect();

    let relations_before = epi.list_relations().await?.len();
    assert_eq!(relations_before, seeded.relations.len(), "seeded edges");

    // ---- Query 1: lexical anchors, graph extension, measured fusion. ----
    let fixture_queries = fixture["queries"].as_array().expect("queries");
    let query = &fixture_queries[0];
    let cues = query["cues"].as_str().expect("cues").to_owned();
    let gold: BTreeSet<String> = query["gold"]
        .as_array()
        .expect("gold")
        .iter()
        .map(|key| seeded.ids[key.as_str().expect("gold key")].clone())
        .collect();
    let lexical_gold: BTreeSet<String> = query["gold_lexical"]
        .as_array()
        .expect("gold_lexical")
        .iter()
        .map(|key| seeded.ids[key.as_str().expect("gold key")].clone())
        .collect();

    let candidates: Vec<(String, String)> = content
        .iter()
        .map(|(id, value)| (id.clone(), value.clone()))
        .collect();
    let anchors = lexical_hits(&cues, &candidates);
    let anchor_set: BTreeSet<String> = anchors.iter().cloned().collect();
    assert_eq!(
        anchor_set, lexical_gold,
        "lexical anchors must match the labelled lexical gold exactly"
    );

    let projected = project(
        &seeded.relations,
        &in_scope,
        &stale,
        &other_scope,
        &anchors,
        HOP_CAP,
        FANOUT_CAP,
        &seeded.labels,
    );

    // G1: every admitted edge has both endpoints inside the scope, non-stale.
    for (left, right, _) in &projected.edges {
        assert!(
            in_scope.contains(left) && in_scope.contains(right),
            "admitted edge must stay in scope: {left} -{right}"
        );
        assert!(
            !stale.contains(left) && !stale.contains(right),
            "admitted edge must not touch a stale endpoint: {left} -{right}"
        );
    }

    // G2: the seeded adversarial edges are excluded, each with its own reason,
    // and no excluded endpoint ever appears in the projection.
    assert_eq!(projected.excluded_out_of_scope, 1, "cross-scope edge");
    assert_eq!(projected.excluded_unresolved, 1, "dangling endpoint");
    assert_eq!(projected.excluded_stale, 1, "stale endpoint");
    for leaked in [seeded.ids["b1"].as_str(), seeded.ids["s1"].as_str()] {
        assert!(
            !projected.nodes.iter().any(|node| node == leaked),
            "excluded endpoint leaked into the projection: {leaked}"
        );
    }
    assert!(
        !projected
            .nodes
            .iter()
            .any(|node| node == "belief:ghost-9001"),
        "dangling endpoint leaked into the projection"
    );

    // G3: hop bound, fanout disclosure, and the two-hop chain reached.
    assert!(
        projected
            .distance
            .values()
            .all(|distance| *distance <= HOP_CAP)
    );
    assert_eq!(projected.fanout_truncated, 1, "a1's fifth neighbour is cut");
    let a9 = seeded.ids["a9"].clone();
    assert_eq!(projected.distance.get(&a9), Some(&2), "two-hop reach");
    let a8 = seeded.ids["a8"].clone();
    assert!(
        !projected.nodes.contains(&a8),
        "fanout truncation must actually drop a8"
    );

    // G4: read-only projection — nothing written, nothing mutated.
    assert_eq!(
        epi.list_relations().await?.len(),
        relations_before,
        "projection must not touch the edge table"
    );
    assert_eq!(
        epi.list_beliefs_scoped(&seeded.scope_a, true, SCOPED_READ_LIMIT)
            .await?
            .len(),
        scoped_with_stale.len(),
        "projection must not touch beliefs"
    );

    // G5: deterministic — the same inputs produce the same projection.
    let repeat = project(
        &seeded.relations,
        &in_scope,
        &stale,
        &other_scope,
        &anchors,
        HOP_CAP,
        FANOUT_CAP,
        &seeded.labels,
    );
    assert_eq!(projected, repeat, "projection must be deterministic");

    // G6: measurement — fused recall must beat lexical-only on the labels,
    // with the negative cue still abstaining (no anchor, no graph, no hit).
    let recall =
        |top: &[String]| -> usize { top.iter().filter(|node| gold.contains(*node)).count() };
    let fused = fuse(&anchors, &projected, &seeded.labels);
    let lexical_recall = recall(&anchors);
    let fused_recall = recall(&fused);
    assert_eq!(lexical_recall, 2, "lexical-only sees exactly the anchors");
    assert_eq!(
        fused_recall,
        gold.len(),
        "fusion must recover all labelled gold via the scoped graph"
    );
    assert!(
        fused.iter().all(|node| projected.nodes.contains(node)),
        "fused results must be a subset of the scoped projection"
    );

    let negative = &fixture_queries[1];
    let negative_cues = negative["cues"].as_str().expect("negative cues");
    let negative_anchors = lexical_hits(negative_cues, &candidates);
    assert!(
        negative_anchors.is_empty(),
        "negative cue must find no lexical anchor"
    );
    let negative_projected = project(
        &seeded.relations,
        &in_scope,
        &stale,
        &other_scope,
        &negative_anchors,
        HOP_CAP,
        FANOUT_CAP,
        &seeded.labels,
    );
    let negative_fused = fuse(&negative_anchors, &negative_projected, &seeded.labels);
    assert!(
        negative_fused.is_empty(),
        "without an anchor the graph must abstain, not invent: {negative_fused:?}"
    );

    println!(
        "measure: lexical_recall@{TOP_K}={lexical_recall}/{} fused_recall@{TOP_K}={fused_recall}/{} \
         examined={} admitted={} traversed={} fanout_truncated={} out_of_scope={} unresolved={} stale={} \
         nodes={} fused_top_labels={:?}",
        gold.len(),
        gold.len(),
        projected.examined,
        projected.admitted_edges,
        projected.traversed_edges,
        projected.fanout_truncated,
        projected.excluded_out_of_scope,
        projected.excluded_unresolved,
        projected.excluded_stale,
        projected.nodes.len(),
        fused
            .iter()
            .map(|node| seeded.labels.get(node).cloned().unwrap_or_default())
            .collect::<Vec<_>>(),
    );
    Ok(())
}
