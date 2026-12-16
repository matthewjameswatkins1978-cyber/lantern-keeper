//! Native persistence for the hosted ordinary-note, alias, replay, and
//! belief-compatibility contract.

use chrono::{DateTime, SecondsFormat, Utc};
use lighting_core::Scope;
use serde_json::json;
use surrealdb::types::{Datetime, Object, Value as SurrealValue};

use crate::{SurrealStore, schema};

const DDL: &str = r#"
DEFINE TABLE IF NOT EXISTS hosted_note SCHEMALESS;
DEFINE INDEX IF NOT EXISTS hosted_note_scope ON hosted_note FIELDS scope_hash, archived, created_at;
DEFINE INDEX IF NOT EXISTS hosted_note_source ON hosted_note FIELDS scope_hash, source_id;
DEFINE TABLE IF NOT EXISTS hosted_remember_replay SCHEMALESS;
DEFINE TABLE IF NOT EXISTS hosted_history SCHEMALESS;
DEFINE INDEX IF NOT EXISTS hosted_history_family ON hosted_history FIELDS family;
DEFINE TABLE IF NOT EXISTS hosted_source_alias SCHEMALESS;
DEFINE INDEX IF NOT EXISTS hosted_source_alias_lookup ON hosted_source_alias FIELDS scope_hash, alias_norm;
"#;

#[derive(Clone)]
pub struct HostedNoteStore {
    store: SurrealStore,
}

pub struct HostedNoteWrite<'a> {
    pub note_id: &'a str,
    pub source_id: &'a str,
    pub scope_hash: &'a str,
    pub actor: &'a str,
    pub content: &'a str,
    pub fingerprint: &'a str,
    pub receipt_id: &'a str,
    pub created_at: DateTime<Utc>,
    pub replay_id: &'a str,
    pub key: &'a str,
    pub caller_key: &'a str,
    pub payload_hash: &'a str,
    pub result_json: &'a str,
}

pub struct HostedCorrectionWrite<'a> {
    pub belief_id: &'a str,
    pub scope: &'a Scope,
    pub expected_revision: DateTime<Utc>,
    pub new_revision: DateTime<Utc>,
    pub belief_payload: &'a str,
    pub revision_id: &'a str,
    pub from_updated_at: &'a str,
    pub revision_payload: &'a str,
    pub accepted_at_iso: &'a str,
    pub accepted_at: DateTime<Utc>,
    pub replay_id: &'a str,
    pub composite_key: &'a str,
    pub replay_payload_json: &'a str,
}

impl HostedNoteStore {
    pub fn new(store: SurrealStore) -> Self {
        Self { store }
    }

    pub async fn migrate(&self) -> Result<(), surrealdb::Error> {
        schema::guard_future_store(&self.store).await?;
        let mut response = self.store.query(DDL).await?;
        schema::require_no_statement_errors(&mut response)
    }

    pub async fn replay(&self, id: &str) -> Result<Option<serde_json::Value>, surrealdb::Error> {
        self.first(
            "SELECT * FROM type::record('hosted_remember_replay', $id)",
            id,
            "",
        )
        .await
    }

    /// True if an archived (unprovable/refused) `remember_idempotency` record in
    /// `hosted_history` already claims this composite key or `(principal,
    /// scope_hash, idempotency_key)` tuple. Prevents accidental re-execution of
    /// historical replay keys whose original proof could not be verified.
    pub async fn has_archived_replay(
        &self,
        key: &str,
        principal: &str,
        scope: &str,
        caller_key: &str,
    ) -> Result<bool, surrealdb::Error> {
        let mut response = self
            .store
            .query(
                "SELECT id FROM hosted_history WHERE family = 'remember_idempotency' \
                 AND (source_row.key = $key OR (\
                 source_row.principal = $principal \
                 AND source_row.scope_hash = $scope \
                 AND source_row.idempotency_key = $caller_key)) LIMIT 1",
            )
            .bind(("key", key.to_owned()))
            .bind(("principal", principal.to_owned()))
            .bind(("scope", scope.to_owned()))
            .bind(("caller_key", caller_key.to_owned()))
            .await?;
        let rows: Vec<Object> = response.take(0)?;
        Ok(!rows.is_empty())
    }

    pub async fn write(&self, write: HostedNoteWrite<'_>) -> Result<(), surrealdb::Error> {
        let created_at = Datetime::from(write.created_at);
        let mut result = self
            .store
            .query(REMEMBER)
            .bind(("note_id", write.note_id.to_owned()))
            .bind(("source_id", write.source_id.to_owned()))
            .bind(("scope", write.scope_hash.to_owned()))
            .bind(("actor", write.actor.to_owned()))
            .bind(("content", write.content.to_owned()))
            .bind(("fingerprint", write.fingerprint.to_owned()))
            .bind(("receipt_id", write.receipt_id.to_owned()))
            .bind(("created_at", created_at))
            .bind(("replay_id", write.replay_id.to_owned()))
            .bind(("key", write.key.to_owned()))
            .bind(("caller_key", write.caller_key.to_owned()))
            .bind(("payload_hash", write.payload_hash.to_owned()))
            .bind(("result_json", write.result_json.to_owned()))
            .await?;
        schema::require_no_statement_errors(&mut result)
    }

    pub async fn source(
        &self,
        id: &str,
        scope: &str,
    ) -> Result<Option<serde_json::Value>, surrealdb::Error> {
        let Some(note) = self
            .first(
                "SELECT source_record_id, source_id FROM hosted_note WHERE scope_hash = $scope AND source_id = $id LIMIT 1",
                id,
                scope,
            )
            .await?
        else {
            return Ok(None);
        };
        let native_id = note["source_record_id"].as_str().unwrap_or(id);
        self.first(
            "SELECT kind, fingerprint, created_at, content FROM type::record('source', $id)",
            native_id,
            "",
        )
        .await
    }

    pub async fn notes(
        &self,
        scope: &str,
        query: Option<&str>,
        after: Option<DateTime<Utc>>,
        before: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>, surrealdb::Error> {
        let mut sql = String::from(
            "SELECT record::id(id) AS note_id, content, created_at, source_id, id FROM hosted_note WHERE scope_hash = $scope AND archived = false",
        );
        if query.is_some() {
            sql.push_str(" AND string::contains(string::lowercase(content), $needle)");
        }
        if after.is_some() {
            sql.push_str(" AND created_at >= $after");
        }
        if before.is_some() {
            sql.push_str(" AND created_at < $before");
        }
        sql.push_str(" ORDER BY created_at DESC, id ASC LIMIT $limit");
        let mut request = self
            .store
            .query(sql)
            .bind(("scope", scope.to_owned()))
            .bind(("limit", limit.min(128) as i64));
        if let Some(query) = query {
            request = request.bind(("needle", query.to_lowercase()));
        }
        if let Some(after) = after {
            request = request.bind(("after", Datetime::from(after)));
        }
        if let Some(before) = before {
            request = request.bind(("before", Datetime::from(before)));
        }
        let mut response = request.await?;
        let rows: Vec<Object> = response.take(0)?;
        Ok(rows.into_iter().map(object_json).collect())
    }

    pub async fn note_by_source_id(
        &self,
        scope: &str,
        source_id: &str,
        after: Option<DateTime<Utc>>,
        before: Option<DateTime<Utc>>,
    ) -> Result<Vec<serde_json::Value>, surrealdb::Error> {
        let mut sql = String::from(
            "SELECT record::id(id) AS id, content, created_at, source_id FROM hosted_note \
             WHERE scope_hash = $scope AND archived = false AND source_id = $source_id",
        );
        if after.is_some() {
            sql.push_str(" AND created_at >= $after");
        }
        if before.is_some() {
            sql.push_str(" AND created_at < $before");
        }
        sql.push_str(" ORDER BY created_at DESC, id ASC LIMIT 32");
        let mut request = self
            .store
            .query(sql)
            .bind(("scope", scope.to_owned()))
            .bind(("source_id", source_id.to_owned()));
        if let Some(after) = after {
            request = request.bind(("after", Datetime::from(after)));
        }
        if let Some(before) = before {
            request = request.bind(("before", Datetime::from(before)));
        }
        let mut response = request.await?;
        let rows: Vec<Object> = response.take(0)?;
        Ok(rows.into_iter().map(normalize_note_row).collect())
    }

    pub async fn notes_by_alias(
        &self,
        scope: &str,
        alias_norm: &str,
        after: Option<DateTime<Utc>>,
        before: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>, surrealdb::Error> {
        let mut alias_resp = self
            .store
            .query(
                "SELECT source_id FROM hosted_source_alias \
                 WHERE scope_hash = $scope AND alias_norm = $alias \
                 ORDER BY created_at DESC LIMIT $limit",
            )
            .bind(("scope", scope.to_owned()))
            .bind(("alias", alias_norm.to_owned()))
            .bind(("limit", limit.min(32) as i64))
            .await?;
        let alias_rows: Vec<Object> = alias_resp.take(0)?;
        let source_ids: Vec<String> = alias_rows
            .into_iter()
            .filter_map(|obj| object_json(obj)["source_id"].as_str().map(str::to_owned))
            .collect();
        if source_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut sql = String::from(
            "SELECT record::id(id) AS id, content, created_at, source_id FROM hosted_note \
             WHERE scope_hash = $scope AND archived = false AND source_id IN $source_ids",
        );
        if after.is_some() {
            sql.push_str(" AND created_at >= $after");
        }
        if before.is_some() {
            sql.push_str(" AND created_at < $before");
        }
        sql.push_str(" ORDER BY created_at DESC, id ASC LIMIT $limit");
        let mut request = self
            .store
            .query(sql)
            .bind(("scope", scope.to_owned()))
            .bind(("source_ids", source_ids))
            .bind(("limit", limit.min(32) as i64));
        if let Some(after) = after {
            request = request.bind(("after", Datetime::from(after)));
        }
        if let Some(before) = before {
            request = request.bind(("before", Datetime::from(before)));
        }
        let mut response = request.await?;
        let rows: Vec<Object> = response.take(0)?;
        Ok(rows.into_iter().map(normalize_note_row).collect())
    }

    pub async fn search_notes_between(
        &self,
        scope: &str,
        patterns: &[String],
        limit: usize,
        after: Option<DateTime<Utc>>,
        before: Option<DateTime<Utc>>,
    ) -> Result<Vec<serde_json::Value>, surrealdb::Error> {
        let needles = pattern_needles(patterns);
        if limit == 0 || needles.is_empty() {
            return Ok(Vec::new());
        }
        let mut sql = String::from(
            "SELECT record::id(id) AS id, content, created_at, source_id FROM hosted_note \
             WHERE scope_hash = $scope AND archived = false AND (",
        );
        for index in 0..needles.len() {
            if index > 0 {
                sql.push_str(" OR ");
            }
            sql.push_str(&format!(
                "string::contains(string::lowercase(content), $n{index})"
            ));
        }
        sql.push(')');
        if after.is_some() {
            sql.push_str(" AND created_at >= $after");
        }
        if before.is_some() {
            sql.push_str(" AND created_at < $before");
        }
        sql.push_str(" ORDER BY created_at DESC, id ASC LIMIT $limit");
        let mut request = self
            .store
            .query(sql)
            .bind(("scope", scope.to_owned()))
            .bind(("limit", limit.min(128) as i64));
        for (index, needle) in needles.into_iter().enumerate() {
            request = request.bind((format!("n{index}"), needle));
        }
        if let Some(after) = after {
            request = request.bind(("after", Datetime::from(after)));
        }
        if let Some(before) = before {
            request = request.bind(("before", Datetime::from(before)));
        }
        let mut response = request.await?;
        let rows: Vec<Object> = response.take(0)?;
        Ok(rows.into_iter().map(normalize_note_row).collect())
    }

    pub async fn search_note_titles_between(
        &self,
        scope: &str,
        cue: &str,
        limit: usize,
        after: Option<DateTime<Utc>>,
        before: Option<DateTime<Utc>>,
    ) -> Result<Vec<serde_json::Value>, surrealdb::Error> {
        let needle = cue.trim().to_lowercase();
        if limit == 0 || needle.is_empty() {
            return Ok(Vec::new());
        }
        let mut src_resp = self
            .store
            .query(
                "SELECT record::id(id) AS id FROM source \
                 WHERE string::contains(string::lowercase(title), $needle) LIMIT $limit",
            )
            .bind(("needle", needle))
            .bind(("limit", limit.min(32) as i64))
            .await?;
        let src_rows: Vec<Object> = src_resp.take(0)?;
        let source_ids: Vec<String> = src_rows
            .into_iter()
            .filter_map(|obj| object_json(obj)["id"].as_str().map(str::to_owned))
            .collect();
        if source_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut sql = String::from(
            "SELECT record::id(id) AS id, content, created_at, source_id FROM hosted_note \
             WHERE scope_hash = $scope AND archived = false AND source_id IN $source_ids",
        );
        if after.is_some() {
            sql.push_str(" AND created_at >= $after");
        }
        if before.is_some() {
            sql.push_str(" AND created_at < $before");
        }
        sql.push_str(" ORDER BY created_at DESC, id ASC LIMIT $limit");
        let mut request = self
            .store
            .query(sql)
            .bind(("scope", scope.to_owned()))
            .bind(("source_ids", source_ids))
            .bind(("limit", limit.min(32) as i64));
        if let Some(after) = after {
            request = request.bind(("after", Datetime::from(after)));
        }
        if let Some(before) = before {
            request = request.bind(("before", Datetime::from(before)));
        }
        let mut response = request.await?;
        let rows: Vec<Object> = response.take(0)?;
        Ok(rows.into_iter().map(normalize_note_row).collect())
    }

    pub async fn search_beliefs_between(
        &self,
        scope: &Scope,
        patterns: &[String],
        limit: usize,
        after: Option<DateTime<Utc>>,
        before: Option<DateTime<Utc>>,
    ) -> Result<Vec<serde_json::Value>, surrealdb::Error> {
        let needles = pattern_needles(patterns);
        if limit == 0 || needles.is_empty() {
            return Ok(Vec::new());
        }
        let mut sql = String::from(
            "SELECT record::id(id) AS id, payload, updated_at FROM belief \
             WHERE scope = $scope_obj AND stale = false AND (",
        );
        for index in 0..needles.len() {
            if index > 0 {
                sql.push_str(" OR ");
            }
            sql.push_str(&format!(
                "string::contains(string::lowercase(payload), $n{index})"
            ));
        }
        sql.push(')');
        if after.is_some() {
            sql.push_str(" AND updated_at >= $after");
        }
        if before.is_some() {
            sql.push_str(" AND updated_at < $before");
        }
        sql.push_str(" ORDER BY updated_at DESC, id ASC LIMIT $limit");
        let mut request = self
            .store
            .query(sql)
            .bind(("scope_obj", scope_object(scope)))
            .bind(("limit", limit.min(128) as i64));
        for (index, needle) in needles.into_iter().enumerate() {
            request = request.bind((format!("n{index}"), needle));
        }
        if let Some(after) = after {
            request = request.bind(("after", Datetime::from(after)));
        }
        if let Some(before) = before {
            request = request.bind(("before", Datetime::from(before)));
        }
        let mut response = request.await?;
        let rows: Vec<Object> = response.take(0)?;
        Ok(rows
            .into_iter()
            .map(|obj| {
                let mut val = object_json(obj);
                if let Some(raw) = val["updated_at"].as_str()
                    && let Ok(dt) = raw.parse::<DateTime<Utc>>()
                {
                    val["updated_at"] = json!(dt.to_rfc3339_opts(SecondsFormat::Nanos, true));
                }
                val
            })
            .collect())
    }

    pub async fn belief_detail(
        &self,
        belief_id: &str,
        scope: &Scope,
    ) -> Result<Option<serde_json::Value>, surrealdb::Error> {
        let mut response = self
            .store
            .query(
                "SELECT record::id(id) AS id, scope, state, stale, updated_at, payload \
                 FROM type::record('belief', $id) WHERE scope = $scope_obj LIMIT 1",
            )
            .bind(("id", belief_id.to_owned()))
            .bind(("scope_obj", scope_object(scope)))
            .await?;
        let rows: Vec<Object> = response.take(0)?;
        Ok(rows.into_iter().next().map(|obj| {
            let mut val = object_json(obj);
            if let Some(raw) = val["updated_at"].as_str()
                && let Ok(dt) = raw.parse::<DateTime<Utc>>()
            {
                val["updated_at"] = json!(dt.to_rfc3339_opts(SecondsFormat::Nanos, true));
            }
            val
        }))
    }

    pub async fn belief_revisions(
        &self,
        belief_id: &str,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>, surrealdb::Error> {
        let effective = limit.clamp(1, 64) as i64;
        let mut response = self
            .store
            .query(
                "SELECT created_at, payload FROM belief_revision \
                 WHERE belief_id = $belief_id ORDER BY created_at DESC LIMIT $limit;\
                 SELECT source_row.from_updated_at AS from_updated_at, \
                 source_row.created_at AS created_at, source_row.payload AS payload \
                 FROM hosted_history \
                 WHERE family = 'belief_revision' AND source_row.belief_id = $belief_id \
                 LIMIT $limit;",
            )
            .bind(("belief_id", belief_id.to_owned()))
            .bind(("limit", effective))
            .await?;
        let native_rows: Vec<Object> = response.take(0)?;
        let archived_rows: Vec<Object> = response.take(1)?;
        let mut all: Vec<(Option<DateTime<Utc>>, serde_json::Value)> = Vec::new();
        for obj in native_rows {
            let val = object_json(obj);
            let ts = val["created_at"]
                .as_str()
                .and_then(|s| s.parse::<DateTime<Utc>>().ok());
            all.push((
                ts,
                json!({
                    "from_updated_at": serde_json::Value::Null,
                    "created_at": ts.map(|dt| dt.to_rfc3339_opts(SecondsFormat::Nanos, true)),
                    "payload": val["payload"],
                }),
            ));
        }
        for obj in archived_rows {
            let val = object_json(obj);
            let ts = val["created_at"]
                .as_str()
                .and_then(|s| s.parse::<DateTime<Utc>>().ok());
            all.push((
                ts,
                json!({
                    "from_updated_at": val["from_updated_at"],
                    "created_at": val["created_at"],
                    "payload": val["payload"],
                }),
            ));
        }
        all.sort_by_key(|a| std::cmp::Reverse(a.0));
        all.truncate(effective as usize);
        Ok(all.into_iter().map(|(_, v)| v).collect())
    }

    pub async fn lookup_correction_replay(
        &self,
        id: &str,
    ) -> Result<Option<serde_json::Value>, surrealdb::Error> {
        let Some(row) = self
            .first(
                "SELECT key, payload, created_at FROM type::record('correction_idempotency', $id)",
                id,
                "",
            )
            .await?
        else {
            return Ok(None);
        };
        let payload_str = row["payload"].as_str().unwrap_or_default();
        Ok(serde_json::from_str(payload_str).ok())
    }

    pub async fn apply_correction(
        &self,
        write: HostedCorrectionWrite<'_>,
    ) -> Result<(), surrealdb::Error> {
        let mut response = self
            .store
            .query(CORRECT)
            .bind(("belief_id", write.belief_id.to_owned()))
            .bind(("scope_obj", scope_object(write.scope)))
            .bind(("expected_rev", Datetime::from(write.expected_revision)))
            .bind(("new_rev", Datetime::from(write.new_revision)))
            .bind(("belief_payload", write.belief_payload.to_owned()))
            .bind(("revision_id", write.revision_id.to_owned()))
            .bind(("from_updated_at", write.from_updated_at.to_owned()))
            .bind(("revision_payload", write.revision_payload.to_owned()))
            .bind(("accepted_at_iso", write.accepted_at_iso.to_owned()))
            .bind(("accepted_at", Datetime::from(write.accepted_at)))
            .bind(("replay_id", write.replay_id.to_owned()))
            .bind(("composite_key", write.composite_key.to_owned()))
            .bind(("replay_payload", write.replay_payload_json.to_owned()))
            .await?;
        schema::require_no_statement_errors(&mut response)
    }

    async fn first(
        &self,
        query: &str,
        id: &str,
        scope: &str,
    ) -> Result<Option<serde_json::Value>, surrealdb::Error> {
        let mut response = self
            .store
            .query(query)
            .bind(("id", id.to_owned()))
            .bind(("scope", scope.to_owned()))
            .await?;
        let records: Vec<Object> = response.take(0)?;
        Ok(records.into_iter().next().map(object_json))
    }
}

fn scope_object(scope: &Scope) -> Object {
    Object::from_iter(
        scope
            .iter()
            .map(|(key, value)| (key.clone(), SurrealValue::String(value.clone()))),
    )
}

fn pattern_needles(patterns: &[String]) -> Vec<String> {
    patterns
        .iter()
        .map(|pattern| pattern.trim_matches('%').trim().to_lowercase())
        .filter(|needle| !needle.is_empty())
        .collect()
}

fn normalize_note_row(obj: Object) -> serde_json::Value {
    let mut val = object_json(obj);
    if let Some(raw) = val["created_at"].as_str()
        && let Ok(dt) = raw.parse::<DateTime<Utc>>()
    {
        val["created_at"] = json!(dt.to_rfc3339_opts(SecondsFormat::Nanos, true));
    }
    val
}

fn object_json(object: Object) -> serde_json::Value {
    serde_json::Value::Object(
        object
            .into_inner()
            .into_iter()
            .map(|(key, value)| (key, value.into_json_value()))
            .collect(),
    )
}

const REMEMBER: &str = r#"
BEGIN TRANSACTION;
LET $existing_source = (SELECT id, content FROM source WHERE fingerprint = $fingerprint LIMIT 1)[0];
IF $existing_source != NONE AND $existing_source.content != $content {
    THROW 'source fingerprint does not identify matching content';
};
IF $existing_source = NONE {
    CREATE type::record('source', $source_id) CONTENT {
        kind: 'note', title: $receipt_id, content: $content, fingerprint: $fingerprint, created_at: $created_at
    };
};
LET $native_source = IF $existing_source = NONE { $source_id } ELSE { record::id($existing_source.id) };
CREATE type::record('hosted_note', $note_id) CONTENT {
    scope_hash: $scope, content: $content, kind: 'note', salience: 0.0, archived: false,
    payload: $content, created_at: $created_at, source_id: $source_id, source_record_id: $native_source,
    actor: $actor
};
CREATE type::record('hosted_remember_replay', $replay_id) CONTENT {
    key: $key, principal: $actor, scope_hash: $scope, idempotency_key: $caller_key,
    payload_hash: $payload_hash, result_json: $result_json, created_at: $created_at
};
COMMIT TRANSACTION;
"#;

const CORRECT: &str = r#"
BEGIN TRANSACTION;
LET $current = (SELECT id, updated_at FROM type::record('belief', $belief_id) WHERE scope = $scope_obj LIMIT 1)[0];
IF $current = NONE {
    THROW 'belief not found in scope';
};
IF $current.updated_at != $expected_rev {
    THROW 'belief revision conflict';
};
UPDATE type::record('belief', $belief_id) SET payload = $belief_payload, updated_at = $new_rev;
CREATE type::record('hosted_history', $revision_id) CONTENT {
    family: 'belief_revision',
    source_row: {
        id: $revision_id,
        belief_id: $belief_id,
        from_updated_at: $from_updated_at,
        payload: $revision_payload,
        created_at: $accepted_at_iso
    }
};
CREATE type::record('correction_idempotency', $replay_id) CONTENT {
    key: $composite_key,
    payload: $replay_payload,
    created_at: $accepted_at
};
COMMIT TRANSACTION;
"#;
