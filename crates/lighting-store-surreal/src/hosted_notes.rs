//! Native persistence for the hosted ordinary-note contract.

use chrono::{DateTime, Utc};
use surrealdb::types::Object;

use crate::{SurrealStore, schema};

const DDL: &str = r#"
DEFINE TABLE IF NOT EXISTS hosted_note SCHEMALESS;
DEFINE INDEX IF NOT EXISTS hosted_note_scope ON hosted_note FIELDS scope_hash, archived, created_at;
DEFINE INDEX IF NOT EXISTS hosted_note_source ON hosted_note FIELDS scope_hash, source_id;
DEFINE TABLE IF NOT EXISTS hosted_remember_replay SCHEMALESS;
DEFINE TABLE IF NOT EXISTS hosted_history SCHEMALESS;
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

    pub async fn write(&self, write: HostedNoteWrite<'_>) -> Result<(), surrealdb::Error> {
        let created_at = surrealdb::types::Datetime::from(write.created_at);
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
        let Some(note) = self.first(
            "SELECT source_record_id, source_id FROM hosted_note WHERE scope_hash = $scope AND source_id = $id LIMIT 1",
            id,
            scope,
        ).await? else {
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
            request = request.bind(("after", surrealdb::types::Datetime::from(after)));
        }
        if let Some(before) = before {
            request = request.bind(("before", surrealdb::types::Datetime::from(before)));
        }
        let mut response = request.await?;
        let rows: Vec<Object> = response.take(0)?;
        Ok(rows.into_iter().map(object_json).collect())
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
