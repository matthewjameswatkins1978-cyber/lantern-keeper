//! Durable native identity: principals, credentials and per-scope grants.
//!
//! The column shape mirrors the hosted ACCESS-001 tables (`access_principal`,
//! `access_credential`, `access_grant`) so an existing enrolment can be carried
//! across by the migration crate instead of being re-invented, and so an operator
//! reading either lane sees the same three facts.
//!
//! Two rules this module keeps:
//!
//! * the plaintext secret is never stored — only its SHA-256 fingerprint, which is
//!   the credential's identity;
//! * every decision is delegated to [`lighting_core::identity`], so there is one
//!   authorization authority and the store only answers questions about rows.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use lighting_core::identity::{
    Access, AccessPrincipal, Caller, Credential, CredentialState, IdentityError, PrincipalRole,
    PrincipalState, ScopeGrant, authorize, credential_fingerprint, resolve_caller,
};
use lighting_core::{PrincipalId, Scope};
use sha2::{Digest, Sha256};
use surrealdb::types::Object;
use thiserror::Error;

use crate::connection::SurrealStore;

const SCHEMA_MIGRATION_V13: &str = r#"
DEFINE TABLE IF NOT EXISTS access_principal SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS principal ON access_principal TYPE string;
DEFINE FIELD IF NOT EXISTS state ON access_principal TYPE string;
DEFINE FIELD IF NOT EXISTS role ON access_principal TYPE string;
DEFINE FIELD IF NOT EXISTS revision ON access_principal TYPE int;
DEFINE FIELD IF NOT EXISTS updated_at ON access_principal TYPE datetime;
DEFINE INDEX IF NOT EXISTS access_principal_unique ON access_principal FIELDS principal UNIQUE;

DEFINE TABLE IF NOT EXISTS access_credential SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS token_sha256 ON access_credential TYPE string;
DEFINE FIELD IF NOT EXISTS principal ON access_credential TYPE string;
DEFINE FIELD IF NOT EXISTS state ON access_credential TYPE string;
DEFINE FIELD IF NOT EXISTS created_at ON access_credential TYPE datetime;
DEFINE FIELD IF NOT EXISTS revoked_at ON access_credential TYPE option<datetime>;
DEFINE INDEX IF NOT EXISTS access_credential_token ON access_credential FIELDS token_sha256 UNIQUE;
DEFINE INDEX IF NOT EXISTS access_credential_principal ON access_credential FIELDS principal;

DEFINE TABLE IF NOT EXISTS access_grant SCHEMAFULL;
DEFINE FIELD IF NOT EXISTS principal ON access_grant TYPE string;
DEFINE FIELD IF NOT EXISTS scope ON access_grant TYPE object;
DEFINE FIELD IF NOT EXISTS scope.* ON access_grant TYPE option<string>;
DEFINE FIELD IF NOT EXISTS can_read ON access_grant TYPE bool;
DEFINE FIELD IF NOT EXISTS can_write ON access_grant TYPE bool;
DEFINE INDEX IF NOT EXISTS access_grant_principal ON access_grant FIELDS principal;

  -- bootstrap stamp moved to crate::schema::stamp_schema_version (monotone; own version passed at the migrate call site)
"#;

#[derive(Debug, Error)]
pub enum SurrealIdentityError {
    #[error("identity query failed: {0}")]
    Query(#[source] surrealdb::Error),
    #[error("identity statement {statement} rejected in {context}: {detail}")]
    StatementRejected {
        context: &'static str,
        statement: usize,
        detail: String,
    },
    #[error("identity record could not be decoded")]
    Decode,
    #[error(transparent)]
    Identity(#[from] IdentityError),
}

/// Same statement guard the other stores keep locally: a statement rejected inside
/// a successful transport must surface as an error, not as a false `Ok`.
fn refuse_statements(
    response: &mut surrealdb::IndexedResults,
    context: &'static str,
) -> Result<(), SurrealIdentityError> {
    let errors = response.take_errors();
    if let Some((statement, error)) = errors.into_iter().min_by_key(|(index, _)| *index) {
        return Err(SurrealIdentityError::StatementRejected {
            context,
            statement,
            detail: error.to_string(),
        });
    }
    Ok(())
}

pub fn identity_record_key(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0x1f]);
    }
    let digest = format!("{:x}", hasher.finalize());
    format!("id{}", &digest[..40])
}

fn text_field(object: &Object, key: &str) -> Option<String> {
    object
        .get(key)
        .cloned()
        .and_then(|value| value.into_t::<String>().ok())
}

fn int_field(object: &Object, key: &str) -> Option<i64> {
    object
        .get(key)
        .cloned()
        .and_then(|value| value.into_t::<i64>().ok())
}

fn bool_field(object: &Object, key: &str) -> Option<bool> {
    object
        .get(key)
        .cloned()
        .and_then(|value| value.into_t::<bool>().ok())
}

fn datetime_field(object: &Object, key: &str) -> Option<DateTime<Utc>> {
    object
        .get(key)
        .cloned()
        .and_then(|value| value.into_t::<DateTime<Utc>>().ok())
}

fn scope_field(object: &Object, key: &str) -> Option<Scope> {
    let value = object.get(key).cloned()?;
    let raw: BTreeMap<String, String> = value.into_t().ok()?;
    Some(raw)
}

#[derive(Clone)]
pub struct SurrealIdentityRepository {
    store: SurrealStore,
}

impl SurrealIdentityRepository {
    pub fn new(store: SurrealStore) -> Self {
        Self { store }
    }

    pub async fn migrate(&self) -> Result<(), SurrealIdentityError> {
        crate::schema::guard_future_store(&self.store)
            .await
            .map_err(SurrealIdentityError::Query)?;
        let mut response = self
            .store
            .query(SCHEMA_MIGRATION_V13)
            .await
            .map_err(SurrealIdentityError::Query)?;
        refuse_statements(&mut response, "identity migrate")?;
        crate::schema::stamp_schema_version(&self.store, 14)
            .await
            .map_err(SurrealIdentityError::Query)
    }

    /// Create or replace a principal record. Control-plane only; nothing on the
    /// read path calls this.
    pub async fn upsert_principal(
        &self,
        principal: &AccessPrincipal,
    ) -> Result<(), SurrealIdentityError> {
        let id = identity_record_key(&["principal", &principal.id.to_string()]);
        let mut response = self
            .store
            .query(
                "UPSERT type::record('access_principal', $id) CONTENT {
                    principal: $principal,
                    state: $state,
                    role: $role,
                    revision: $revision,
                    updated_at: $updated_at
                 };",
            )
            .bind(("id", id))
            .bind(("principal", principal.id.to_string()))
            .bind(("state", principal.state.as_str().to_owned()))
            .bind(("role", principal.role.as_str().to_owned()))
            .bind(("revision", principal.revision as i64))
            .bind(("updated_at", principal.updated_at))
            .await
            .map_err(SurrealIdentityError::Query)?;
        refuse_statements(&mut response, "upsert principal")
    }

    /// Change a principal's role under a revision predicate, in ONE statement.
    ///
    /// `None` means the predicate failed and NOTHING was written. That distinction is the whole
    /// point: the previous route shape read the principal, compared revisions in the handler, then
    /// upserted, so two concurrent owner requests could both read revision 7, both pass, and both
    /// report success on a lost update. A lost update reported as success is worse than a conflict,
    /// because neither caller knows to retry.
    ///
    /// The guard is trustworthy here because Surreal returns the UPDATED ROWS: an empty result is
    /// evidence that the predicate matched nothing, not a statement that silently "succeeded" —
    /// which is exactly the trap that made an earlier CAS guard of mine meaningless.
    pub async fn set_role_with_revision(
        &self,
        principal: &PrincipalId,
        role: PrincipalRole,
        expected_revision: u64,
    ) -> Result<Option<u64>, SurrealIdentityError> {
        let id = identity_record_key(&["principal", &principal.to_string()]);
        let mut response = self
            .store
            .query(
                "UPDATE type::record('access_principal', $id)
                 SET role = $role, revision = revision + 1, updated_at = $now
                 WHERE revision = $expected;",
            )
            .bind(("id", id))
            .bind(("role", role.as_str().to_owned()))
            .bind(("expected", expected_revision as i64))
            .bind(("now", Utc::now()))
            .await
            .map_err(SurrealIdentityError::Query)?;
        refuse_statements(&mut response, "set role")?;
        let updated: Vec<Object> = response.take(0).map_err(SurrealIdentityError::Query)?;
        match updated.first() {
            None => Ok(None),
            Some(row) => Ok(Some(int_field(row, "revision").unwrap_or(0).max(0) as u64)),
        }
    }
    pub async fn principal(
        &self,
        id: &PrincipalId,
    ) -> Result<Option<AccessPrincipal>, SurrealIdentityError> {
        let rows: Vec<Object> = self
            .store
            .query("SELECT * FROM access_principal WHERE principal = $principal LIMIT 1")
            .bind(("principal", id.to_string()))
            .await
            .map_err(SurrealIdentityError::Query)?
            .take(0)
            .map_err(SurrealIdentityError::Query)?;
        rows.into_iter()
            .next()
            .map(|row| decode_principal(&row))
            .transpose()
    }

    pub async fn principals(&self) -> Result<Vec<AccessPrincipal>, SurrealIdentityError> {
        let rows: Vec<Object> = self
            .store
            .query("SELECT * FROM access_principal ORDER BY principal ASC")
            .await
            .map_err(SurrealIdentityError::Query)?
            .take(0)
            .map_err(SurrealIdentityError::Query)?;
        rows.iter().map(decode_principal).collect()
    }

    /// Bind a credential to a principal. The fingerprint is the identity, so
    /// re-binding the same fingerprint is idempotent and cannot duplicate.
    pub async fn bind_credential(
        &self,
        credential: &Credential,
    ) -> Result<(), SurrealIdentityError> {
        let id = identity_record_key(&["credential", &credential.token_sha256]);
        let mut response = self
            .store
            .query(
                "UPSERT type::record('access_credential', $id) CONTENT {
                    token_sha256: $fingerprint,
                    principal: $principal,
                    state: $state,
                    created_at: $created_at,
                    revoked_at: $revoked_at
                 };",
            )
            .bind(("id", id))
            .bind(("fingerprint", credential.token_sha256.clone()))
            .bind(("principal", credential.principal.to_string()))
            .bind(("state", credential.state.as_str().to_owned()))
            .bind(("created_at", credential.created_at))
            .bind(("revoked_at", credential.revoked_at))
            .await
            .map_err(SurrealIdentityError::Query)?;
        refuse_statements(&mut response, "bind credential")
    }

    pub async fn credential(
        &self,
        token_sha256: &str,
    ) -> Result<Option<Credential>, SurrealIdentityError> {
        let rows: Vec<Object> = self
            .store
            .query("SELECT * FROM access_credential WHERE token_sha256 = $fingerprint LIMIT 1")
            .bind(("fingerprint", token_sha256.to_owned()))
            .await
            .map_err(SurrealIdentityError::Query)?
            .take(0)
            .map_err(SurrealIdentityError::Query)?;
        rows.into_iter()
            .next()
            .map(|row| decode_credential(&row))
            .transpose()
    }

    pub async fn credentials_for(
        &self,
        principal: &PrincipalId,
    ) -> Result<Vec<Credential>, SurrealIdentityError> {
        let rows: Vec<Object> = self
            .store
            .query("SELECT * FROM access_credential WHERE principal = $principal ORDER BY created_at ASC")
            .bind(("principal", principal.to_string()))
            .await
            .map_err(SurrealIdentityError::Query)?
            .take(0)
            .map_err(SurrealIdentityError::Query)?;
        rows.iter().map(decode_credential).collect()
    }

    /// Revoke a credential. Returns true only for the transition that actually
    /// changed state, so a caller can tell "revoked now" from "already revoked"
    /// without treating the second as success.
    pub async fn revoke_credential(
        &self,
        token_sha256: &str,
    ) -> Result<bool, SurrealIdentityError> {
        let Some(credential) = self.credential(token_sha256).await? else {
            return Ok(false);
        };
        if !credential.active() {
            return Ok(false);
        }
        let mut response = self
            .store
            .query(
                "UPDATE access_credential SET state = 'revoked', revoked_at = $revoked_at
                 WHERE token_sha256 = $fingerprint AND state = 'active';",
            )
            .bind(("fingerprint", token_sha256.to_owned()))
            .bind(("revoked_at", Utc::now()))
            .await
            .map_err(SurrealIdentityError::Query)?;
        refuse_statements(&mut response, "revoke credential")?;
        let updated: Vec<Object> = response.take(0).map_err(SurrealIdentityError::Query)?;
        Ok(!updated.is_empty())
    }

    /// Grant (or replace) one exact scope for a principal.
    pub async fn set_grant(
        &self,
        principal: &PrincipalId,
        grant: &ScopeGrant,
    ) -> Result<(), SurrealIdentityError> {
        let fingerprint = lighting_core::identity::scope_fingerprint(&grant.scope);
        let id = identity_record_key(&["grant", &principal.to_string(), &fingerprint]);
        let mut response = self
            .store
            .query(
                "BEGIN TRANSACTION;
                 DELETE access_grant WHERE principal = $principal AND scope = $scope;
                 UPSERT type::record('access_grant', $id) CONTENT {
                    principal: $principal,
                    scope: $scope,
                    can_read: $can_read,
                    can_write: $can_write
                 };
                 COMMIT TRANSACTION;",
            )
            .bind(("id", id))
            .bind(("principal", principal.to_string()))
            .bind(("scope", grant.scope.clone()))
            .bind(("can_read", grant.can_read))
            .bind(("can_write", grant.can_write))
            .await
            .map_err(SurrealIdentityError::Query)?;
        refuse_statements(&mut response, "set grant")
    }

    pub async fn grants_for(
        &self,
        principal: &PrincipalId,
    ) -> Result<Vec<ScopeGrant>, SurrealIdentityError> {
        let rows: Vec<Object> = self
            .store
            .query("SELECT * FROM access_grant WHERE principal = $principal")
            .bind(("principal", principal.to_string()))
            .await
            .map_err(SurrealIdentityError::Query)?
            .take(0)
            .map_err(SurrealIdentityError::Query)?;
        rows.iter().map(decode_grant).collect()
    }

    /// Resolve a presented secret to a caller, or refuse. The decision itself is
    /// [`resolve_caller`]'s, so a service and a test cannot disagree about it.
    pub async fn authenticate(&self, secret: &str) -> Result<Caller, SurrealIdentityError> {
        let fingerprint = credential_fingerprint(secret)?;
        let Some(credential) = self.credential(&fingerprint).await? else {
            return Err(IdentityError::UnknownCredential.into());
        };
        let principals: Vec<AccessPrincipal> = match self.principal(&credential.principal).await? {
            Some(principal) => vec![principal],
            None => Vec::new(),
        };
        Ok(resolve_caller(secret, &[credential], &principals)?)
    }

    /// Authenticate and authorize in one step. Callers should prefer this over
    /// authenticating and then forgetting to authorize.
    pub async fn authorize(
        &self,
        secret: &str,
        scope: &Scope,
        access: Access,
    ) -> Result<Caller, SurrealIdentityError> {
        let caller = self.authenticate(secret).await?;
        let grants = self.grants_for(&caller.principal).await?;
        authorize(&caller, &grants, scope, access)?;
        Ok(caller)
    }
}

fn decode_principal(row: &Object) -> Result<AccessPrincipal, SurrealIdentityError> {
    let id = text_field(row, "principal").ok_or(SurrealIdentityError::Decode)?;
    let state = text_field(row, "state")
        .and_then(|value| PrincipalState::parse(&value))
        .ok_or(SurrealIdentityError::Decode)?;
    // A missing or unrecognised role REFUSES. Coercing it to Ordinary would be a quiet demotion
    // and coercing it to Steward would be a privilege grant, and either would pass a test that
    // only checks the principal loads. This is the same rule as schema drift: refuse by name.
    let role = text_field(row, "role")
        .and_then(|value| PrincipalRole::parse(&value))
        .ok_or(SurrealIdentityError::Decode)?;
    Ok(AccessPrincipal {
        id: PrincipalId::new(id).map_err(|_| SurrealIdentityError::Decode)?,
        state,
        role,
        revision: int_field(row, "revision").unwrap_or(0).max(0) as u64,
        updated_at: datetime_field(row, "updated_at").unwrap_or_else(Utc::now),
    })
}

fn decode_credential(row: &Object) -> Result<Credential, SurrealIdentityError> {
    let token = text_field(row, "token_sha256").ok_or(SurrealIdentityError::Decode)?;
    let principal = text_field(row, "principal").ok_or(SurrealIdentityError::Decode)?;
    let state = text_field(row, "state")
        .and_then(|value| CredentialState::parse(&value))
        .ok_or(SurrealIdentityError::Decode)?;
    Ok(Credential {
        token_sha256: token,
        principal: PrincipalId::new(principal).map_err(|_| SurrealIdentityError::Decode)?,
        state,
        created_at: datetime_field(row, "created_at").unwrap_or_else(Utc::now),
        revoked_at: datetime_field(row, "revoked_at"),
    })
}

fn decode_grant(row: &Object) -> Result<ScopeGrant, SurrealIdentityError> {
    let scope = scope_field(row, "scope")
        .ok_or(SurrealIdentityError::Decode)?
        .into_iter()
        .collect::<Scope>();
    ScopeGrant::new(
        scope,
        bool_field(row, "can_read").unwrap_or(false),
        bool_field(row, "can_write").unwrap_or(false),
    )
    .map_err(SurrealIdentityError::Identity)
}
