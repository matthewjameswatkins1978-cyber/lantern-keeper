use std::{sync::Arc, time::Duration};

use surrealdb::{
    Surreal,
    engine::any::{self, Any},
    opt::{
        Config,
        auth::{Database, Root},
    },
};
use thiserror::Error;
use tokio::time::timeout;

use crate::{
    config::{ConfigError, StoreConfig},
    schema,
};

#[derive(Clone)]
pub struct SurrealStore {
    db: Surreal<Any>,
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("invalid SurrealDB configuration: {0}")]
    Config(#[from] ConfigError),
    #[error("failed to configure SurrealDB TLS: {0}")]
    Tls(#[source] rustls::Error),
    #[error("failed to connect to SurrealDB at {endpoint}: {source}")]
    Connect {
        endpoint: String,
        #[source]
        source: Box<surrealdb::Error>,
    },
    #[error("failed to shut down SurrealDB: {0}")]
    Shutdown(#[source] Box<surrealdb::Error>),
    #[error("failed to authenticate with SurrealDB: {0}")]
    Authenticate(#[source] Box<surrealdb::Error>),
    #[error("failed to select SurrealDB namespace/database: {0}")]
    Select(#[source] Box<surrealdb::Error>),
    #[error("SurrealDB health check failed: {0}")]
    Health(#[source] Box<surrealdb::Error>),
    #[error("SurrealDB health check timed out")]
    HealthTimeout,
    #[error("failed to read the connected SurrealDB server version: {0}")]
    ServerVersion(#[source] Box<surrealdb::Error>),
    #[error("failed to read the Lantern schema version: {0}")]
    SchemaVersion(#[source] Box<surrealdb::Error>),
    #[error("SurrealDB schema initialisation failed: {0}")]
    Schema(#[source] Box<surrealdb::Error>),
}

impl SurrealStore {
    pub async fn connect(config: &StoreConfig) -> Result<Self, StoreError> {
        config.validate()?;

        let root = Root {
            username: config.username.clone(),
            password: config.password.clone(),
        };
        let connection_config = if config.username.is_empty() || config.auth_level == "database" {
            Config::new()
        } else {
            Config::new().user(root.clone())
        };
        let endpoint = if config.uses_embedded_surrealkv() {
            format!(
                "surrealkv://{}?versioned=true&sync=every",
                config.path.display()
            )
        } else {
            config.endpoint.clone()
        };

        let connection_config = if endpoint.starts_with("wss://") {
            // The release graph enables both rustls providers. Select one for this client
            // explicitly and keep the SDK's standard WebPKI roots.
            let roots =
                rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .map_err(StoreError::Tls)?
            .with_root_certificates(roots)
            .with_no_client_auth();
            connection_config.rustls(tls)
        } else {
            connection_config
        };
        let db = any::connect((endpoint.clone(), connection_config))
            .await
            .map_err(|source| StoreError::Connect {
                endpoint,
                source: Box::new(source),
            })?;

        if !config.uses_embedded_surrealkv() && !config.username.is_empty() {
            let authenticated = if config.auth_level == "database" {
                db.signin(Database {
                    namespace: config.namespace.clone(),
                    database: config.database.clone(),
                    username: config.username.clone(),
                    password: config.password.clone(),
                })
                .await
            } else {
                db.signin(root).await
            };
            authenticated.map_err(|error| StoreError::Authenticate(Box::new(error)))?;
        }

        db.use_ns(&config.namespace)
            .use_db(&config.database)
            .await
            .map_err(|error| StoreError::Select(Box::new(error)))?;

        Ok(Self { db })
    }

    /// Stops the shared connection. Drop any remaining clones before reopening its store.
    pub async fn shutdown(self) -> Result<(), StoreError> {
        self.db
            .shutdown()
            .await
            .map_err(|error| StoreError::Shutdown(Box::new(error)))
    }

    pub async fn health_check(&self) -> Result<(), StoreError> {
        timeout(Duration::from_secs(2), self.db.query("RETURN true;"))
            .await
            .map_err(|_| StoreError::HealthTimeout)?
            .and_then(|response| response.check())
            .map(|_| ())
            .map_err(|error| StoreError::Health(Box::new(error)))
    }

    pub async fn server_version(&self) -> Result<Option<String>, StoreError> {
        let version = self
            .db
            .version()
            .await
            .map_err(|error| StoreError::ServerVersion(Box::new(error)))?;
        Ok(Some(version.to_string()))
    }

    pub async fn schema_version(&self) -> Result<Option<i64>, StoreError> {
        let mut response = self
            .db
            .query("SELECT VALUE schema_version FROM __lighting_schema:bootstrap;")
            .await
            .map_err(|error| StoreError::SchemaVersion(Box::new(error)))?;
        // A bootstrap record without a `schema_version` selects NONE rather
        // than an absent row, so read Option: a marker-less store reports
        // None instead of a deserialization failure.
        let versions: Vec<Option<i64>> = response
            .take(0)
            .map_err(|error| StoreError::SchemaVersion(Box::new(error)))?;
        Ok(versions.into_iter().next().flatten())
    }

    /// Returns any canonical tables from [`schema::CANONICAL_TABLES`] that are
    /// not yet defined in this database, inspected directly via `INFO FOR DB`.
    ///
    /// An empty vector distinguishes full canonical initialization from a
    /// partial store whose highest applied label happens to equal
    /// [`schema::NATIVE_SCHEMA_VERSION`], without maintaining a second ledger.
    pub async fn missing_canonical_tables(&self) -> Result<Vec<&'static str>, StoreError> {
        let mut response = self
            .db
            .query("INFO FOR DB;")
            .await
            .map_err(|error| StoreError::SchemaVersion(Box::new(error)))?;
        let info: Vec<serde_json::Value> = response
            .take(0)
            .map_err(|error| StoreError::SchemaVersion(Box::new(error)))?;
        let defined = info
            .first()
            .and_then(|db| db.get("tables"))
            .and_then(|tables| tables.as_object());
        Ok(schema::CANONICAL_TABLES
            .iter()
            .copied()
            .filter(|table| !defined.is_some_and(|tables| tables.contains_key(*table)))
            .collect())
    }

    /// Returns any canonical `(table, index)` pairs from
    /// [`schema::CANONICAL_INDEXES`] that are not yet defined in this
    /// database, inspected directly via `INFO FOR DB` and `INFO FOR TABLE`.
    ///
    /// Prevents a store whose tables exist but whose required constraint/index
    /// DDL failed (for example a UNIQUE index rejected over duplicate keys)
    /// from being reported as fully initialized.
    pub async fn missing_canonical_indexes(
        &self,
    ) -> Result<Vec<(&'static str, &'static str)>, StoreError> {
        let mut db_response = self
            .db
            .query("INFO FOR DB;")
            .await
            .map_err(|error| StoreError::SchemaVersion(Box::new(error)))?;
        let db_info: Vec<serde_json::Value> = db_response
            .take(0)
            .map_err(|error| StoreError::SchemaVersion(Box::new(error)))?;
        let defined_tables = db_info
            .first()
            .and_then(|db| db.get("tables"))
            .and_then(|tables| tables.as_object());

        // Collect unique defined tables that own at least one canonical index,
        // preserving declaration order so we can inspect them in one batch.
        let mut tables_to_inspect: Vec<&'static str> = Vec::new();
        for &(table, _) in schema::CANONICAL_INDEXES {
            if defined_tables.is_some_and(|tables| tables.contains_key(table))
                && !tables_to_inspect.contains(&table)
            {
                tables_to_inspect.push(table);
            }
        }

        let mut defined_indexes: std::collections::HashMap<
            &'static str,
            std::collections::HashSet<String>,
        > = std::collections::HashMap::new();
        if !tables_to_inspect.is_empty() {
            let batch_query: String = tables_to_inspect
                .iter()
                .map(|table| format!("INFO FOR TABLE {table};"))
                .collect::<Vec<_>>()
                .join("\n");
            let mut table_response = self
                .db
                .query(batch_query)
                .await
                .map_err(|error| StoreError::SchemaVersion(Box::new(error)))?;
            for (idx, table) in tables_to_inspect.iter().enumerate() {
                let info: Vec<serde_json::Value> = table_response
                    .take(idx)
                    .map_err(|error| StoreError::SchemaVersion(Box::new(error)))?;
                let names = info
                    .first()
                    .and_then(|entry| entry.get("indexes"))
                    .and_then(|indexes| indexes.as_object())
                    .map(|indexes| indexes.keys().cloned().collect())
                    .unwrap_or_default();
                defined_indexes.insert(*table, names);
            }
        }

        Ok(schema::CANONICAL_INDEXES
            .iter()
            .copied()
            .filter(|(table, index)| {
                !defined_indexes
                    .get(table)
                    .is_some_and(|indexes| indexes.contains(*index))
            })
            .collect())
    }

    /// True only when every table in [`schema::CANONICAL_TABLES`] AND every
    /// index/constraint in [`schema::CANONICAL_INDEXES`] is defined.
    pub async fn canonical_schema_complete(&self) -> Result<bool, StoreError> {
        Ok(self.missing_canonical_tables().await?.is_empty()
            && self.missing_canonical_indexes().await?.is_empty())
    }

    pub async fn initialise_schema(&self) -> Result<(), StoreError> {
        // The future-version guard runs before ANY mutation, including the
        // bootstrap write: a store ahead of this build must not even be
        // re-stamped by initialisation.
        schema::guard_future_store(self)
            .await
            .map_err(|error| StoreError::Schema(Box::new(error)))?;
        let mut response = self
            .db
            .query(schema::BOOTSTRAP_QUERY)
            .await
            .map_err(|error| StoreError::Schema(Box::new(error)))?;
        schema::require_no_statement_errors(&mut response)
            .map_err(|error| StoreError::Schema(Box::new(error)))
    }

    /// Executes a raw SurrealQL query against the underlying connection.
    pub fn query<'a>(
        &'a self,
        query: impl Into<std::borrow::Cow<'a, str>>,
    ) -> surrealdb::method::Query<'a, Any> {
        self.db.query(query)
    }
}
