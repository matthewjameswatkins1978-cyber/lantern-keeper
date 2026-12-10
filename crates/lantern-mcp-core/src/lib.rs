//! Pure protocol/auth logic for the hosted Lantern MCP worker (LK-CUTOVER-001 C2).
//!
//! No I/O, no worker types: everything here is unit-testable natively and
//! compiled into the wasm worker as the single dispatch authority. The
//! worker executes statements; this crate decides *what* may run.
//!
//! Trust rules:
//! * authentication is a SHA-256 credential match over a configured JSON
//!   file; missing/malformed configuration fails closed (deny);
//! * the storage namespace is the normalised scope alone — the principal
//!   never enters the partition key, so two principals granted the same
//!   scope share one namespace (shared workshop visibility);
//! * principal enters only receipt attribution and idempotency identity;
//! * read/write policy comes from the credential's permission list, either
//!   flat (one set for every granted scope) or per-scope `grants` pairs
//!   (agent pairing provider seam; see `pairing`);

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use lighting_store_d1::BatchRefusal;

/// Agent pairing provider seam over the credential registry (agent pairing
/// provider integration; contract frozen with the Secret Hatch owner,
/// 2026-12-04).
pub mod pairing;

pub use pairing::{
    RetireOutcome, ScopeGrant, UpsertOutcome, VerifiedPairing, registry_revision,
    retire_pairing_credential, retire_pairing_credential_fenced, upsert_pairing_credential,
    upsert_pairing_credential_fenced, verify_pairing_credential,
};

/// Server-side MCP protocol version the worker speaks.
pub const PROTOCOL_VERSION: &str = "2026-07-28";
pub const SERVER_NAME: &str = "lantern-keeper-mcp";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Normalised scope type shared with the native engine.
pub type Scope = std::collections::BTreeMap<String, String>;

// ---------------------------------------------------------------------------
// Credentials
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct CredentialsFile {
    pub credentials: Vec<CredentialEntry>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CredentialEntry {
    /// Lower- or upper-case hex SHA-256 of the bearer token. The raw token
    /// is never stored, echoed, or logged.
    pub token_sha256: String,
    pub principal: String,
    /// Scope objects (e.g. `{"project":"smoke"}`), normalised at load.
    /// Flat-form entries list their scopes here; per-scope `grants` entries
    /// must not list `scopes` separately — the grants carry the scope set.
    #[serde(default)]
    pub scopes: Vec<Scope>,
    #[serde(default)]
    pub workshop_steward: bool,
    /// Entry-level permission set applying to every scope of the entry.
    /// Mutually exclusive with `grants`.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Per-scope permission sets. Each grant names its exact LK-normalised
    /// scope and a non-empty read/write set; the effective scope set of the
    /// credential is exactly the granted scopes. Mutually exclusive with
    /// `permissions`. Grant changes take effect for the next request under
    /// the same bearer: no credential change, no reconnect.
    #[serde(default)]
    pub grants: Vec<ScopeGrant>,
}

/// An authenticated caller. Scope authorisation uses `scopes` alone;
/// `principal` is attribution only.
#[derive(Debug, Clone)]
pub struct Principal {
    pub principal: String,
    pub scopes: Vec<Scope>,
    pub workshop_steward: bool,
    pub can_read: bool,
    pub can_write: bool,
    /// Normalised per-scope permission sets, non-empty only for credentials
    /// using the per-scope grants form.
    pub grants: Vec<ScopeGrant>,
}

/// One per-scope grant in an access_set mutation. The scope is normalised
/// and canonicalised server-side before storage.
#[derive(Debug, Deserialize)]
pub struct AccessGrantInput {
    pub scope: Scope,
    pub can_read: bool,
    pub can_write: bool,
}

/// ACCESS-001 §6 `lantern_access_set` (binding split, Lucy HOLD
/// 2026-12-06): steward-only CONVERSATIONAL grant mutation only — state
/// and per-scope grants, revision-CAS guarded, idempotent on (caller
/// principal, "access_set", idempotency key). No credential material, no
/// digest outputs, and no role mutation live here; credential lifecycle
/// is the dedicated `lantern_access_bind_credential` surface, and
/// vault-held raw bearers never travel at all (bindings are digest-only).
/// The receipt is byte-stable for replay and verified against a live
/// readback before the result is claimed.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessSetArgs {
    pub principal: String,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub grants: Vec<AccessGrantInput>,
    pub revision: i64,
    pub idempotency_key: String,
}

/// Dedicated, authenticated, steward-only credential binding surface.
/// Arguments carry DIGESTS only (64-hex SHA-256 of the bearer): the raw
/// vault-held material never enters model arguments, the wire, or storage.
/// One binding per digest (primary key); a revoked digest can never be
/// rebound. Carries no role mutation and no grant changes.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialBindArgs {
    pub principal: String,
    /// Digests to bind as active credentials for this principal.
    #[serde(default)]
    pub bind_digests: Vec<String>,
    /// Digests to revoke permanently (never rebindable).
    #[serde(default)]
    pub revoke_digests: Vec<String>,
    pub revision: i64,
    pub idempotency_key: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialInspectArgs {
    pub principal: String,
    pub inspect_digests: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct AccessGetArgs {
    pub principal: String,
}

#[derive(Debug, Deserialize)]
pub struct AccessListArgs {
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Parse the credential secret. Strict: an entry with an unknown permission
/// or blank identity invalidates the whole configuration (fail closed), so
/// a typo cannot silently widen or narrow access.
pub fn load_credentials(json_text: &str) -> Result<Vec<CredentialEntry>, CoreError> {
    let file: CredentialsFile = serde_json::from_str(json_text)
        .map_err(|error| CoreError::Unconfigured(format!("credentials JSON: {error}")))?;
    if file.credentials.is_empty() {
        return Err(CoreError::Unconfigured("no credentials configured".into()));
    }
    for entry in &file.credentials {
        validate_entry(entry)?;
    }
    Ok(file.credentials)
}

/// Strict per-entry validation. A malformed credential invalidates the whole
/// configuration (fail closed), so a typo can never silently widen or
/// narrow access.
pub(crate) fn validate_entry(entry: &CredentialEntry) -> Result<(), CoreError> {
    if entry.token_sha256.len() != 64 || !entry.token_sha256.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(CoreError::Unconfigured(
            "token_sha256 must be 64 hex chars".into(),
        ));
    }
    if entry.principal.trim().is_empty() {
        return Err(CoreError::Unconfigured(
            "credential needs a principal".into(),
        ));
    }
    let per_scope = !entry.grants.is_empty();
    if per_scope {
        if !entry.permissions.is_empty() {
            return Err(CoreError::Unconfigured(
                "credential must use either flat permissions or per-scope grants, not both".into(),
            ));
        }
        if entry.workshop_steward {
            return Err(CoreError::Unconfigured(
                "workshop steward credentials use flat permissions only".into(),
            ));
        }
    } else if entry.scopes.is_empty() && !entry.workshop_steward {
        return Err(CoreError::Unconfigured(
            "credential needs principal and at least one scope".into(),
        ));
    }
    for permission in &entry.permissions {
        if permission != "read" && permission != "write" {
            return Err(CoreError::Unconfigured(format!(
                "unknown permission '{permission}'"
            )));
        }
    }
    if !per_scope {
        return Ok(());
    }
    if !entry.scopes.is_empty() {
        return Err(CoreError::Unconfigured(
            "grant-form credentials must not also list scopes; the grants carry them".into(),
        ));
    }
    let mut seen: Vec<Scope> = Vec::new();
    for (index, grant) in entry.grants.iter().enumerate() {
        if grant.permissions.is_empty() {
            return Err(CoreError::Unconfigured(format!(
                "credential grant {index} needs at least one permission"
            )));
        }
        for permission in &grant.permissions {
            if permission != "read" && permission != "write" {
                return Err(CoreError::Unconfigured(format!(
                    "unknown permission '{permission}'"
                )));
            }
        }
        let mut unique = grant.permissions.clone();
        unique.sort_unstable();
        unique.dedup();
        if unique.len() != grant.permissions.len() {
            return Err(CoreError::Unconfigured(format!(
                "credential grant {index} repeats a permission"
            )));
        }
        let normalised = lighting_core::normalize_scope(&grant.scope).map_err(|error| {
            CoreError::Unconfigured(format!("credential grant {index} scope: {error}"))
        })?;
        if seen.contains(&normalised) {
            return Err(CoreError::Unconfigured(format!(
                "credential grant {index} duplicates an earlier grant scope"
            )));
        }
        seen.push(normalised);
    }
    Ok(())
}

/// Normalised per-scope grants of an entry: scope canonicalised, permission
/// order preserved, duplicates removed.
pub(crate) fn normalised_grants(entry: &CredentialEntry) -> Vec<ScopeGrant> {
    entry
        .grants
        .iter()
        .map(|grant| {
            let mut permissions = grant.permissions.clone();
            permissions.dedup();
            ScopeGrant {
                scope: lighting_core::normalize_scope(&grant.scope)
                    .unwrap_or_else(|_| grant.scope.clone()),
                permissions,
            }
        })
        .collect()
}

/// Authenticate a presented bearer token against loaded credentials.
/// Constant-flow-ish comparison: compare digests of equal length only.
pub fn authenticate(entries: &[CredentialEntry], presented: &str) -> Result<Principal, CoreError> {
    if presented.is_empty() {
        return Err(CoreError::Auth);
    }
    let digest = hex_digest(presented.as_bytes());
    let mut matched: Option<&CredentialEntry> = None;
    for entry in entries {
        let stored = entry.token_sha256.to_ascii_lowercase();
        // Compare always, ignore result until the end: avoids early exit.
        let equal = stored.len() == digest.len()
            && stored
                .as_bytes()
                .iter()
                .zip(digest.as_bytes())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0;
        if equal {
            matched = Some(entry);
        }
    }
    let entry = matched.ok_or(CoreError::Auth)?;
    if !entry.grants.is_empty() {
        let grants = normalised_grants(entry);
        let scopes = grants.iter().map(|grant| grant.scope.clone()).collect();
        return Ok(Principal {
            principal: entry.principal.clone(),
            scopes,
            workshop_steward: false,
            // Entry-level bits stay false for per-scope credentials: an
            // unscoped authorisation must never borrow a scope's permission.
            can_read: false,
            can_write: false,
            grants,
        });
    }
    Ok(Principal {
        principal: entry.principal.clone(),
        scopes: entry
            .scopes
            .iter()
            .map(|scope| lighting_core::normalize_scope(scope).unwrap_or_else(|_| scope.clone()))
            .collect(),
        workshop_steward: entry.workshop_steward,
        can_read: entry.permissions.iter().any(|p| p == "read"),
        can_write: entry.permissions.iter().any(|p| p == "write"),
        grants: Vec::new(),
    })
}

/// Authenticate the optional deployment proof bearer for its fixed synthetic scope.
pub fn authenticate_deploy_proof(
    token_sha256: &str,
    presented: &str,
) -> Result<Principal, CoreError> {
    if token_sha256.len() != 64 || !token_sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(CoreError::Auth);
    }
    authenticate(
        &[CredentialEntry {
            token_sha256: token_sha256.to_owned(),
            principal: "lantern-deploy-proof".to_owned(),
            scopes: vec![Scope::from([(
                "project".to_owned(),
                "deploy-proof".to_owned(),
            )])],
            workshop_steward: false,
            permissions: vec!["read".to_owned(), "write".to_owned()],
            grants: Vec::new(),
        }],
        presented,
    )
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Status,
    Search,
    Context,
    Why,
    Correct,
    Remember,
    GetSource,
    GetSection,
    ListNotes,
    AccessSet,
    AccessGet,
    AccessList,
    CredentialBind,
}

impl Tool {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "lantern_status" => Some(Self::Status),
            "lantern_search" => Some(Self::Search),
            "lantern_context" => Some(Self::Context),
            "lantern_why" => Some(Self::Why),
            "lantern_correct" => Some(Self::Correct),
            "lantern_remember" => Some(Self::Remember),
            "lantern_get_source" => Some(Self::GetSource),
            "lantern_get_section" => Some(Self::GetSection),
            "lantern_list_notes" => Some(Self::ListNotes),
            "lantern_access_set" => Some(Self::AccessSet),
            "lantern_access_get" => Some(Self::AccessGet),
            "lantern_access_list" => Some(Self::AccessList),
            "lantern_access_bind_credential" => Some(Self::CredentialBind),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::AccessSet => "lantern_access_set",
            Self::AccessGet => "lantern_access_get",
            Self::AccessList => "lantern_access_list",
            Self::CredentialBind => "lantern_access_bind_credential",
            Self::Status => "lantern_status",
            Self::Search => "lantern_search",
            Self::Context => "lantern_context",
            Self::Why => "lantern_why",
            Self::Correct => "lantern_correct",
            Self::Remember => "lantern_remember",
            Self::GetSource => "lantern_get_source",
            Self::GetSection => "lantern_get_section",
            Self::ListNotes => "lantern_list_notes",
        }
    }

    /// Writes are keyed mutations (correction, remember); reads persist nothing.
    pub fn is_write(self) -> bool {
        matches!(
            self,
            Self::Correct | Self::Remember | Self::AccessSet | Self::CredentialBind
        )
    }

    /// ACCESS-001 §6: access management is steward-only by construction.
    /// No grant set, scope, or OAuth ceiling confers it.
    pub fn is_access_admin(self) -> bool {
        matches!(
            self,
            Self::AccessSet | Self::AccessGet | Self::AccessList | Self::CredentialBind
        )
    }
}

/// tools/list catalogue. Every belief-bearing read returns `belief_id` and
/// `current_revision` so a follow-up correction has its target and token.
pub fn tool_catalog() -> Value {
    let scope_schema = json!({
        "type": "object",
        "description": "Exact normalised scope; must be listed in your credential.",
        "additionalProperties": { "type": "string" }
    });
    json!({
        "tools": [
            {
                "name": "lantern_access_set",
                "description": "Workshop steward only. Create or update a managed principal: per-scope read/write grants and active/revoked state, guarded by the stored revision for concurrent-safety. Conversational surface: carries no credential material, no digest outputs and no role mutation — credential binding lives on lantern_access_bind_credential. Regrant never revives a revoked credential binding.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "principal": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "state": { "type": "string", "enum": ["active", "revoked"] },
                        "grants": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "scope": scope_schema,
                                    "can_read": { "type": "boolean" },
                                    "can_write": { "type": "boolean" }
                                },
                                "required": ["scope", "can_read", "can_write"]
                            }
                        },
                        "revision": { "type": "integer", "minimum": 0 },
                        "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128 }
                    },
                    "required": ["principal", "revision", "idempotency_key"]
                }
            },
            {
                "name": "lantern_access_bind_credential",
                "description": "Workshop steward only, dedicated credential-binding surface. Arguments carry SHA-256 DIGESTS only (64-hex) — raw bearer material never travels on this or any MCP call; one binding per digest, revoked digests are never rebindable. Mutations are idempotent and revision-CAS guarded. Native vault clients can inspect caller-supplied digests for this principal. No grant changes and no role mutation.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "principal": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "bind_digests": {
                            "type": "array",
                            "items": { "type": "string", "pattern": "^[0-9a-f]{64}$" }
                        },
                        "inspect_digests": {
                            "type": "array", "minItems": 1,
                            "items": { "type": "string", "pattern": "^[0-9a-f]{64}$" }
                        },
                        "revoke_digests": {
                            "type": "array",
                            "items": { "type": "string", "pattern": "^[0-9a-f]{64}$" }
                        },
                        "revision": { "type": "integer", "minimum": 0 },
                        "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128 }
                    },
                    "required": ["principal"],
                    "additionalProperties": false,
                    "oneOf": [
                        {
                            "required": ["inspect_digests"],
                            "not": {"anyOf": [
                                {"required": ["bind_digests"]}, {"required": ["revoke_digests"]},
                                {"required": ["revision"]}, {"required": ["idempotency_key"]}
                            ]}
                        },
                        {
                            "required": ["revision", "idempotency_key"],
                            "not": {"required": ["inspect_digests"]}
                        }
                    ]
                }
            },
            {
                "name": "lantern_access_get",
                "description": "Workshop steward only. Readback of one managed principal: state, revision, grants and credential state metadata. Lists actual provider permission state, not an intended ledger.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "principal": { "type": "string", "minLength": 1, "maxLength": 128 }
                    },
                    "required": ["principal"]
                }
            },
            {
                "name": "lantern_access_list",
                "description": "Workshop steward only. Bounded list of managed principals with state and revision.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "limit": { "type": "integer", "minimum": 1, "maximum": 128 }
                    }
                }
            },
            {
                "name": "lantern_status",
                "description": "Server and schema status. Read-only, zero writes.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "lantern_search",
                "description": "Scoped bounded search over beliefs and ordinary notes, typed by kind. Read-only.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scope": scope_schema,
                        "query": { "type": "string" },
                        "limit": { "type": "integer", "minimum": 1, "maximum": 128 }
                    },
                    "required": ["scope", "query"]
                }
            },
            {
                "name": "lantern_context",
                "description": "Bounded scoped context pack over beliefs and ordinary notes, typed by kind. Read-only, zero writes.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scope": scope_schema,
                        "query": { "type": "string" },
                        "item_budget": { "type": "integer", "minimum": 1, "maximum": 32 },
                        "token_budget": { "type": "integer", "minimum": 128, "maximum": 8000 }
                    },
                    "required": ["scope", "query"]
                }
            },
            {
                "name": "lantern_why",
                "description": "Belief detail with lineage and current_revision for the next correction.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scope": scope_schema,
                        "belief_id": { "type": "string" }
                    },
                    "required": ["scope", "belief_id"]
                }
            },
            {
                "name": "lantern_correct",
                "description": "Keyed correction with expected_revision (CAS) and idempotency_key. Write.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scope": scope_schema,
                        "belief_id": { "type": "string" },
                        "expected_revision": { "type": "string" },
                        "new_value": { "type": "string" },
                        "idempotency_key": { "type": "string" }
                    },
                    "required": ["scope", "belief_id", "expected_revision", "new_value", "idempotency_key"]
                }
            },
            {
                "name": "lantern_remember",
                "description": "Save an ordinary note (byte-exact) with idempotency_key. A note is NEVER a verified claim. Write.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scope": scope_schema,
                        "content": { "type": "string" },
                        "idempotency_key": { "type": "string" }
                    },
                    "required": ["scope", "content", "idempotency_key"]
                }
            },
            {
                "name": "lantern_get_source",
                "description": "Exact source bytes by id, scope-confined. Read-only.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scope": scope_schema,
                        "source_id": { "type": "string" }
                    },
                    "required": ["scope", "source_id"]
                }
            },
            {
                "name": "lantern_get_section",
                "description": "Sections of one exact source whose Markdown heading matches the requested heading (trimmed, case/whitespace-folded exact equality via the native outline parser). Scope-confined exactly like lantern_get_source; every matching section is returned (ambiguous=true when more than one), each byte-bounded by max_bytes AND by a 256 KiB aggregate response cap (budget_truncated/omitted_sections disclose any cut). A section's next_offset is ABSOLUTE in the source: resume with lantern_get_source {offset, max_bytes} on the same source_id. Read-only.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scope": scope_schema,
                        "source_id": { "type": "string" },
                        "heading": { "type": "string", "maxLength": 512 },
                        "max_bytes": { "type": "integer", "minimum": 1, "maximum": 1048576 }
                    },
                    "required": ["scope", "source_id", "heading"]
                }
            },
            {
                "name": "lantern_list_notes",
                "description": "Bounded scoped note list, newest first; each note carries source_id for lantern_get_source. Optional query filters note content across the same bound, so older notes stay findable beyond the newest page. Read-only, zero writes.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scope": scope_schema,
                        "limit": { "type": "integer", "minimum": 1, "maximum": 128 },
                        "query": { "type": "string", "description": "Optional content filter, capped at 512 chars." }
                    },
                    "required": ["scope"]
                }
            }
        ]
    })
}

// ---------------------------------------------------------------------------
// Authorisation
// ---------------------------------------------------------------------------

/// Authorise a tool call: scope membership first (exact normalised scope),
/// then the permission that scope actually carries. A scope the credential
/// does not list fails closed (403).
///
/// Per-scope credentials decide the permission from the grant matching the
/// requested scope, and from it alone; flat credentials decide from the
/// entry-level permission bits, exactly as before the pairing seam existed.
/// Assemble the validated `Principal` form from managed grant rows
/// (ACCESS-001 §6). `rows` are (canonical scope JSON, can_read, can_write)
/// exactly as stored in `access_grant`. Permissions derive from
/// can_read/can_write, so the existing per-scope `authorize` path applies
/// unchanged — scope rules are not reimplemented here. A managed principal
/// with zero rows has zero access (fail closed); the steward flag alone
/// keeps the management surface reachable.
pub fn principal_from_managed_grants(
    principal: &str,
    workshop_steward: bool,
    rows: &[(String, bool, bool)],
) -> Result<Principal, CoreError> {
    let mut grants = Vec::new();
    let mut scopes = Vec::new();
    let mut can_read_any = false;
    let mut can_write_any = false;
    for (scope_json, can_read, can_write) in rows {
        let scope: Scope = serde_json::from_str(scope_json)
            .map_err(|error| CoreError::Unconfigured(format!("managed grant scope: {error}")))?;
        let scope = lighting_core::normalize_scope(&scope)
            .map_err(|error| CoreError::Unconfigured(format!("managed grant scope: {error}")))?;
        let mut permissions = Vec::new();
        if *can_read {
            permissions.push("read".to_string());
            can_read_any = true;
        }
        if *can_write {
            permissions.push("write".to_string());
            can_write_any = true;
        }
        scopes.push(scope.clone());
        grants.push(ScopeGrant { scope, permissions });
    }
    Ok(Principal {
        principal: principal.to_string(),
        scopes,
        workshop_steward,
        can_read: can_read_any || workshop_steward,
        can_write: can_write_any || workshop_steward,
        grants,
    })
}

pub fn authorize(
    principal: &Principal,
    tool: Tool,
    scope: Option<&Scope>,
) -> Result<(), CoreError> {
    // ACCESS-001 §6: access management requires the workshop-steward flag on
    // the authenticated principal itself. It is never implied by scopes,
    // grants, or a read/write OAuth ceiling; fail closed otherwise.
    if tool.is_access_admin() && !principal.workshop_steward {
        return Err(CoreError::Forbidden(
            "access management requires workshop steward authority".into(),
        ));
    }
    if let Some(scope) = scope {
        let normalised = lighting_core::normalize_scope(scope)
            .map_err(|error| CoreError::Invalid(format!("scope: {error}")))?;
        // The Worker has one operator-bound D1 tenant. A steward may choose
        // any project there, but cannot supply a tenant or other selector.
        let allowed = if principal.workshop_steward {
            normalised.len() == 1 && normalised.contains_key("project")
        } else {
            principal.scopes.contains(&normalised)
        };
        if !allowed {
            return Err(CoreError::Forbidden(
                "scope not granted to this credential".into(),
            ));
        }
        // Per-scope grants constrain ORDINARY principals only. The
        // workshop-steward flag is the operator authority the scope rule
        // above already honours ("a steward may choose any project") and
        // never narrows: an explicit grant set must not silently demote a
        // designated steward (steward authorization resolution, Lucy
        // finding 1).
        if !principal.grants.is_empty() && !principal.workshop_steward {
            let needed = if tool.is_write() { "write" } else { "read" };
            let granted = principal.grants.iter().any(|grant| {
                grant.scope == normalised && grant.permissions.iter().any(|p| p == needed)
            });
            if !granted {
                return Err(CoreError::Forbidden(if tool.is_write() {
                    "credential lacks write permission for this scope".into()
                } else {
                    "credential lacks read permission for this scope".into()
                }));
            }
            return Ok(());
        }
    }
    if tool.is_write() && !principal.can_write {
        return Err(CoreError::Forbidden(
            "credential lacks write permission".into(),
        ));
    }
    if !tool.is_write() && !principal.can_read {
        return Err(CoreError::Forbidden(
            "credential lacks read permission".into(),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// JSON-RPC envelope
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub enum ClientMsg {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
    },
}

pub fn parse_client_msg(body: &str) -> Result<ClientMsg, CoreError> {
    let value: Value = serde_json::from_str(body).map_err(|_| CoreError::Rpc {
        code: -32700,
        message: "parse error",
    })?;
    let method = value
        .get("method")
        .and_then(Value::as_str)
        .ok_or(CoreError::Rpc {
            code: -32600,
            message: "invalid request",
        })?
        .to_owned();
    let params = value.get("params").cloned().unwrap_or(json!({}));
    match value.get("id") {
        None | Some(Value::Null) => Ok(ClientMsg::Notification { method }),
        Some(id) => Ok(ClientMsg::Request {
            id: id.clone(),
            method,
            params,
        }),
    }
}

pub fn rpc_result(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn rpc_error(id: &Value, code: i32, message: &str, typed: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message, "data": { "typed": typed } }
    })
}

/// LK-021-B — domain-refusal compatibility (five-shape matrix, evidence
/// 922bad1): an authenticated tool-domain refusal must reach the model
/// as a visible tool result. Under client-SDK error handling, today's 4xx
/// JSON-RPC error bodies degrade to transport exceptions (TS SDK 1.32.2:
/// `StreamableHTTPError(403/404)`, typed payload lost as message text;
/// Python SDK v2 even re-maps a 404 to a misleading "Session terminated"),
/// so a typed denial the model never sees defeats its purpose.
///
/// `forbidden` and `not_found` — the refusals an authenticated principal
/// meets inside an entitled tool call — become an HTTP 200 tool result
/// with `isError: true` and the typed payload verbatim (shape C of the
/// matrix: the MCP spec asks tool execution errors to travel inside a
/// result and reserves JSON-RPC errors for protocol failures). The local
/// console surface (`apps/lighting` `tool_failure`) already used this
/// representation; this reconciles the hosted worker with it.
///
/// Every other error returns `None`: keep the typed JSON-RPC transport
/// envelope with its HTTP status. Authentication (401) stays genuine
/// transport status; protocol, invalid-argument (400) and write-conflict
/// (409) errors stay real JSON-RPC errors — permission never changes,
/// only the refusal's representation. The non-oracle property holds: a
/// wrong-owner id and a never-seen id both arrive as `CoreError::NotFound`
/// and produce byte-identical results.
pub fn domain_refusal_result(error: &CoreError) -> Option<Value> {
    match error {
        CoreError::Forbidden(_) | CoreError::NotFound => Some(json!({
            "content": [{
                "type": "text",
                "text": json!({
                    "typed": error.typed(),
                    "message": error.to_string(),
                }).to_string()
            }],
            "isError": true
        })),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Tool arguments
// ---------------------------------------------------------------------------

fn require_scope(params: &Value) -> Result<Scope, CoreError> {
    let raw = params
        .get("scope")
        .ok_or_else(|| CoreError::Invalid("scope is required".into()))?;
    let object = raw
        .as_object()
        .ok_or_else(|| CoreError::Invalid("scope must be an object".into()))?;
    if object.is_empty() {
        return Err(CoreError::Invalid("scope must not be empty".into()));
    }
    let mut scope = Scope::new();
    for (key, value) in object {
        let value = value
            .as_str()
            .ok_or_else(|| CoreError::Invalid("scope values must be strings".into()))?;
        scope.insert(key.clone(), value.to_owned());
    }
    lighting_core::normalize_scope(&scope)
        .map_err(|error| CoreError::Invalid(format!("scope: {error}")))
}

fn require_text(params: &Value, field: &str) -> Result<String, CoreError> {
    let value = params
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| CoreError::Invalid(format!("{field} must be a non-empty string")))?;
    Ok(value.to_owned())
}

#[derive(Debug)]
pub struct SearchArgs {
    pub scope: Scope,
    pub query: String,
    pub limit: usize,
}

pub fn parse_search(params: &Value) -> Result<SearchArgs, CoreError> {
    let query = require_text(params, "query")?;
    if query.len() > 512 {
        return Err(CoreError::Invalid("query capped at 512 chars".into()));
    }
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or(64)
        .clamp(1, 128);
    Ok(SearchArgs {
        scope: require_scope(params)?,
        query,
        limit,
    })
}

#[derive(Debug)]
pub struct ContextArgs {
    pub scope: Scope,
    pub query: String,
    pub item_budget: usize,
    pub token_budget: usize,
    /// Optional half-open window over each candidate's recorded timestamp.
    pub window: Option<RecordedWindowArgs>,
}

/// GetSource options: absent means "whole exact bytes", unchanged from before.
pub struct GetSourceArgs {
    pub scope: Scope,
    pub source_id: String,
    pub offset: Option<usize>,
    pub max_bytes: Option<usize>,
}

pub fn parse_context(params: &Value) -> Result<ContextArgs, CoreError> {
    let query = require_text(params, "query")?;
    if query.len() > 512 {
        return Err(CoreError::Invalid("query capped at 512 chars".into()));
    }
    Ok(ContextArgs {
        scope: require_scope(params)?,
        query,
        item_budget: params
            .get("item_budget")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(16)
            .clamp(1, 32),
        token_budget: params
            .get("token_budget")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(2_000)
            .clamp(128, 8_000),
        window: parse_recorded_window(params)?,
    })
}

#[derive(Debug)]
pub struct WhyArgs {
    pub scope: Scope,
    pub belief_id: String,
}

pub fn parse_why(params: &Value) -> Result<WhyArgs, CoreError> {
    Ok(WhyArgs {
        scope: require_scope(params)?,
        belief_id: require_text(params, "belief_id")?,
    })
}

#[derive(Debug)]
pub struct CorrectArgs {
    pub scope: Scope,
    pub belief_id: String,
    pub expected_revision: String,
    pub new_value: String,
    pub idempotency_key: String,
}

pub fn parse_correct(params: &Value) -> Result<CorrectArgs, CoreError> {
    let key = require_text(params, "idempotency_key")?;
    if key.len() > 128 || key.contains('|') {
        return Err(CoreError::Invalid(
            "idempotency_key max 128 chars, no '|'".into(),
        ));
    }
    Ok(CorrectArgs {
        scope: require_scope(params)?,
        belief_id: require_text(params, "belief_id")?,
        expected_revision: require_text(params, "expected_revision")?,
        new_value: require_text(params, "new_value")?,
        idempotency_key: key,
    })
}

#[derive(Debug)]
pub struct RememberArgs {
    pub scope: Scope,
    pub content: String,
    pub idempotency_key: String,
}

pub fn parse_remember(params: &Value) -> Result<RememberArgs, CoreError> {
    let key = require_text(params, "idempotency_key")?;
    if key.len() > 128 || key.contains('|') {
        return Err(CoreError::Invalid(
            "idempotency_key max 128 chars, no '|'".into(),
        ));
    }
    let content = require_text(params, "content")?;
    if content.trim().is_empty() {
        return Err(CoreError::Invalid("content must not be blank".into()));
    }
    if content.len() > 1_048_576 {
        return Err(CoreError::Invalid("content max 1 MiB".into()));
    }
    Ok(RememberArgs {
        scope: require_scope(params)?,
        content,
        idempotency_key: key,
    })
}

pub fn parse_get_source(params: &Value) -> Result<GetSourceArgs, CoreError> {
    let offset = match params.get("offset") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => Some(n.as_u64().unwrap_or_default() as usize),
        Some(_) => return Err(CoreError::Invalid("offset must be a number".into())),
    };
    let max_bytes = match params.get("max_bytes") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => {
            let value = n.as_u64().unwrap_or_default() as usize;
            if value == 0 || value > 1_048_576 {
                return Err(CoreError::Invalid("max_bytes must be 1..=1048576".into()));
            }
            Some(value)
        }
        Some(_) => return Err(CoreError::Invalid("max_bytes must be a number".into())),
    };
    if max_bytes.is_none() && offset.is_some() {
        return Err(CoreError::Invalid(
            "offset requires max_bytes: an unbounded offset read would return the whole tail"
                .into(),
        ));
    }
    Ok(GetSourceArgs {
        scope: require_scope(params)?,
        source_id: require_text(params, "source_id")?,
        offset,
        max_bytes,
    })
}

/// EW5 hosted section retrieval: one exact source, sections by heading.
/// Reuses the native outline parser — the hosted surface gains no second
/// Markdown authority.
#[derive(Debug)]
pub struct GetSectionArgs {
    pub scope: Scope,
    pub source_id: String,
    pub heading: String,
    pub max_bytes: usize,
}

/// Hard bound on sections returned for one heading cue. More matches than
/// this are ambiguity the caller must narrow, not rows to enumerate.
pub const MAX_SECTION_MATCHES: usize = 8;

/// Default per-section byte bound when the caller supplies none.
pub const DEFAULT_SECTION_MAX_BYTES: usize = 16_384;

/// Hard aggregate bound on section text returned by one
/// `lantern_get_section` call, across every matched section. The
/// per-section `max_bytes` alone would allow `MAX_SECTION_MATCHES` ×
/// 1 MiB in one response; this cap makes the worst case explicit and
/// bounded regardless of duplicate-heading count.
pub const MAX_SECTION_TOTAL_BYTES: usize = 262_144;

pub fn parse_get_section(params: &Value) -> Result<GetSectionArgs, CoreError> {
    let heading = require_text(params, "heading")?;
    if heading.trim().is_empty() {
        return Err(CoreError::Invalid("heading must not be blank".into()));
    }
    if heading.chars().count() > 512 {
        return Err(CoreError::Invalid("heading capped at 512 chars".into()));
    }
    let max_bytes = match params.get("max_bytes") {
        None | Some(Value::Null) => DEFAULT_SECTION_MAX_BYTES,
        Some(Value::Number(n)) => {
            // Validate in u64 BEFORE narrowing: on wasm32 `usize` is 32-bit
            // and a wrapping cast would turn a huge value into a small cap
            // (or zero) instead of refusing it.
            let Some(value) = n.as_u64() else {
                return Err(CoreError::Invalid("max_bytes must be a number".into()));
            };
            if value == 0 || value > 1_048_576 {
                return Err(CoreError::Invalid("max_bytes must be 1..=1048576".into()));
            }
            value as usize
        }
        Some(_) => return Err(CoreError::Invalid("max_bytes must be a number".into())),
    };
    Ok(GetSectionArgs {
        scope: require_scope(params)?,
        source_id: require_text(params, "source_id")?,
        heading,
        max_bytes,
    })
}

/// Canonical key for heading equality: trim, Unicode lowercase, collapse
/// whitespace runs. Exact after folding — a different word is a different
/// heading, never a fuzzy near-miss.
pub fn section_heading_key(heading: &str) -> String {
    heading
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// One matched section's exact byte range in the source content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionHit {
    pub heading: String,
    pub level: u8,
    pub start_byte: usize,
    pub end_byte: usize,
}

/// Find every section whose heading equals the cue under
/// [`section_heading_key`], in document order, capped at
/// [`MAX_SECTION_MATCHES`]. Fenced-code heading lookalikes never match
/// (the shared native parser owns that rule). Duplicate headings all
/// match: ambiguity is reported by the caller, never resolved to the
/// first or newest silently.
pub fn find_sections(content: &str, heading: &str) -> Vec<SectionHit> {
    let cue = section_heading_key(heading);
    if cue.is_empty() {
        return Vec::new();
    }
    lighting_core::parse_outline(content)
        .headings
        .into_iter()
        .filter(|candidate| section_heading_key(&candidate.title) == cue)
        .take(MAX_SECTION_MATCHES)
        .map(|candidate| SectionHit {
            heading: candidate.title,
            level: candidate.level,
            start_byte: candidate.start_byte,
            end_byte: candidate.end_byte,
        })
        .collect()
}

/// One section prepared for the response: bounded text plus an ABSOLUTE
/// continuation offset into the source content (`start_byte` + relative
/// span end), so a caller resumes with
/// `lantern_get_source {offset: next_offset, max_bytes}` on the same
/// source — the section tool itself takes no offset and never slices
/// relative to an unstable origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionOut {
    pub hit: SectionHit,
    pub text: String,
    pub truncated: bool,
    pub next_offset: Option<usize>,
}

/// Aggregate-budget outcome for one `lantern_get_section` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionPlan {
    pub sections: Vec<SectionOut>,
    /// Sum of returned section text bytes; never exceeds
    /// [`MAX_SECTION_TOTAL_BYTES`].
    pub total_bytes: usize,
    /// True when any section text was cut or any section was omitted by
    /// the aggregate budget. The match-count cap is reported separately
    /// by the caller (`matches` vs [`MAX_SECTION_MATCHES`]).
    pub budget_truncated: bool,
    /// Matched sections omitted entirely because the aggregate budget
    /// was exhausted before them.
    pub omitted_sections: usize,
}

/// Apply the per-section bound and the aggregate budget to matched
/// sections, in document order. Allocation is greedy and disclosed:
/// sections past the aggregate cap are counted in `omitted_sections`,
/// never silently dropped, and a partially-funded section reports its
/// absolute `next_offset` for `lantern_get_source` continuation.
pub fn plan_sections(content: &str, hits: &[SectionHit], max_bytes: usize) -> SectionPlan {
    let mut remaining = MAX_SECTION_TOTAL_BYTES;
    let mut sections = Vec::with_capacity(hits.len());
    let mut omitted_sections = 0usize;
    for hit in hits {
        if remaining == 0 {
            omitted_sections += 1;
            continue;
        }
        let section = &content[hit.start_byte..hit.end_byte];
        let span = source_span(section, 0, max_bytes.min(remaining));
        remaining -= span.text.len();
        sections.push(SectionOut {
            hit: hit.clone(),
            text: span.text,
            truncated: span.truncated,
            next_offset: span.next_offset.map(|relative| hit.start_byte + relative),
        });
    }
    let budget_truncated = omitted_sections > 0 || sections.iter().any(|section| section.truncated);
    SectionPlan {
        total_bytes: MAX_SECTION_TOTAL_BYTES - remaining,
        sections,
        budget_truncated,
        omitted_sections,
    }
}

#[derive(Debug)]
pub struct ListNotesArgs {
    pub scope: Scope,
    pub limit: usize,
    /// Optional bounded content filter (absent = plain newest-first page).
    pub query: Option<String>,
    /// Optional half-open window over the note's recorded `created_at`.
    pub window: Option<RecordedWindowArgs>,
}

pub fn parse_list_notes(params: &Value) -> Result<ListNotesArgs, CoreError> {
    let limit = match params.get("limit") {
        None | Some(Value::Null) => 32,
        Some(Value::Number(n)) => n.as_u64().unwrap_or(32) as usize,
        Some(_) => return Err(CoreError::Invalid("limit must be a number".into())),
    };
    if limit == 0 || limit > 128 {
        return Err(CoreError::Invalid("limit must be 1..=128".into()));
    }
    let query = match params.get("query") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err(CoreError::Invalid("query must not be blank".into()));
            }
            if trimmed.len() > 512 {
                return Err(CoreError::Invalid("query capped at 512 chars".into()));
            }
            Some(trimmed.to_owned())
        }
        Some(_) => return Err(CoreError::Invalid("query must be a string".into())),
    };
    Ok(ListNotesArgs {
        scope: require_scope(params)?,
        limit,
        query,
        window: parse_recorded_window(params)?,
    })
}

// ---------------------------------------------------------------------------
// Recorded-time windows and exact spans (EW5)
// ---------------------------------------------------------------------------

/// Optional half-open window over a row's *recorded* timestamp.
///
/// Deliberately not named `valid_*`: the hosted schema stores `created_at`,
/// `known_at` and `updated_at`, and nothing that says a fact was true over an
/// interval. A caller asking "what was true then" cannot be answered here, so
/// the surface refuses to imply it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedWindowArgs {
    pub after: Option<String>,
    pub before: Option<String>,
}

/// Canonical hosted timestamp: `YYYY-MM-DDTHH:MM:SS.nnnnnnnnnZ` (30 chars).
///
/// Lexicographic order equals chronological order for this shape, which is why
/// the reads can compare the stored strings directly.
pub fn is_canonical_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 30 {
        return false;
    }
    let digits = |index: usize| bytes[index].is_ascii_digit();
    let shape = matches!(bytes[4], b'-')
        && matches!(bytes[7], b'-')
        && matches!(bytes[10], b'T')
        && matches!(bytes[13], b':')
        && matches!(bytes[16], b':')
        && matches!(bytes[19], b'.')
        && matches!(bytes[29], b'Z');
    if !shape {
        return false;
    }
    for index in 0..29 {
        if index == 4 || index == 7 || index == 10 || index == 13 || index == 16 || index == 19 {
            continue;
        }
        if !digits(index) {
            return false;
        }
    }
    let number = |start: usize, end: usize| value[start..end].parse::<u32>().ok();
    matches!(number(5, 7), Some(1..=12))
        && matches!(number(8, 10), Some(1..=31))
        && matches!(number(11, 13), Some(0..=23))
        && matches!(number(14, 16), Some(0..=59))
        && matches!(number(17, 19), Some(0..=59))
}

/// Parse `recorded_after` / `recorded_before`. Malformed values are a typed
/// invalid error, never a silent no-op: a client that typed "23rd" must be told
/// its date was not understood, not handed an unfiltered result that looks
/// filtered.
pub fn parse_recorded_window(params: &Value) -> Result<Option<RecordedWindowArgs>, CoreError> {
    let after = match params.get("recorded_after") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.trim().to_owned()),
        Some(_) => {
            return Err(CoreError::Invalid(
                "recorded_after must be a canonical timestamp string".into(),
            ));
        }
    };
    let before = match params.get("recorded_before") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.trim().to_owned()),
        Some(_) => {
            return Err(CoreError::Invalid(
                "recorded_before must be a canonical timestamp string".into(),
            ));
        }
    };
    for (field, value) in [("recorded_after", &after), ("recorded_before", &before)] {
        if let Some(value) = value
            && !is_canonical_timestamp(value)
        {
            return Err(CoreError::Invalid(format!(
                "{field} must be a canonical UTC timestamp like 2026-11-29T00:00:00.000000000Z"
            )));
        }
    }
    if let (Some(after), Some(before)) = (&after, &before)
        && after > before
    {
        return Err(CoreError::Invalid(
            "recorded_after must not be later than recorded_before".into(),
        ));
    }
    if after.is_none() && before.is_none() {
        return Ok(None);
    }
    Ok(Some(RecordedWindowArgs { after, before }))
}

/// One byte-capped slice of stored source bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSpan {
    pub text: String,
    pub span_start: usize,
    pub span_end: usize,
    /// Present only when more bytes remain, so a caller can hydrate in steps.
    pub next_offset: Option<usize>,
    pub truncated: bool,
}

/// Cut `content` to at most `max_bytes` starting at `offset`.
///
/// Both ends are snapped to character boundaries, so the result is always valid
/// UTF-8 and `span_end` is the exact byte offset the caller should resume from.
/// An offset past the end yields an empty span rather than an error: the caller
/// asked for bytes that do not exist, which is a fact, not a fault.
pub fn source_span(content: &str, offset: usize, max_bytes: usize) -> SourceSpan {
    let len = content.len();
    let start = floor_boundary(content, offset.min(len));
    let requested_end = start.saturating_add(max_bytes).min(len);
    let end = floor_boundary(content, requested_end);
    let truncated = end < len;
    SourceSpan {
        text: content[start..end].to_owned(),
        span_start: start,
        span_end: end,
        next_offset: truncated.then_some(end),
        truncated,
    }
}

/// Largest character boundary at or below `index`.
fn floor_boundary(content: &str, index: usize) -> usize {
    if index >= content.len() {
        return content.len();
    }
    let mut boundary = index;
    while boundary > 0 && !content.is_char_boundary(boundary) {
        boundary -= 1;
    }
    boundary
}

// ---------------------------------------------------------------------------
// Errors and HTTP mapping
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    /// Authentication failed or credentials not configured: fail closed.
    Auth,
    Unconfigured(String),
    Forbidden(String),
    NotFound,
    Invalid(String),
    RevisionConflict,
    IdempotencyConflict,
    Storage(String),
    Rpc {
        code: i32,
        message: &'static str,
    },
}

impl CoreError {
    /// Stable machine tag surfaced in error payloads.
    pub fn typed(&self) -> &'static str {
        match self {
            Self::Auth | Self::Unconfigured(_) => "unauthenticated",
            Self::Forbidden(_) => "forbidden",
            Self::NotFound => "not_found",
            Self::Invalid(_) => "invalid",
            Self::RevisionConflict => "revision_conflict",
            Self::IdempotencyConflict => "idempotency_conflict",
            Self::Storage(_) => "storage",
            Self::Rpc { .. } => "protocol",
        }
    }

    pub fn http_status(&self) -> u16 {
        match self {
            Self::Auth | Self::Unconfigured(_) => 401,
            Self::Forbidden(_) => 403,
            Self::NotFound => 404,
            Self::Invalid(_) => 400,
            Self::RevisionConflict | Self::IdempotencyConflict => 409,
            Self::Storage(_) => 500,
            Self::Rpc { code, .. } => match code {
                -32700 | -32600 => 400,
                -32601 => 404,
                _ => 500,
            },
        }
    }

    pub fn rpc_code(&self) -> i32 {
        match self {
            Self::RevisionConflict => -32009,
            Self::IdempotencyConflict => -32010,
            Self::Forbidden(_) => -32002,
            Self::Invalid(_) => -32602,
            Self::Rpc { code, .. } => *code,
            _ => -32000,
        }
    }
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auth | Self::Unconfigured(_) => write!(f, "authentication failed"),
            Self::Forbidden(reason) => write!(f, "forbidden: {reason}"),
            Self::NotFound => write!(f, "not found"),
            Self::Invalid(reason) => write!(f, "invalid: {reason}"),
            Self::RevisionConflict => write!(f, "expected_revision conflict"),
            Self::IdempotencyConflict => write!(f, "idempotency key conflict"),
            Self::Storage(reason) => write!(f, "storage error: {reason}"),
            Self::Rpc { message, .. } => write!(f, "{message}"),
        }
    }
}

/// Map a builder refusal onto the typed error contract.
pub fn from_batch_refusal(refusal: BatchRefusal) -> CoreError {
    CoreError::Invalid(refusal.to_string())
}

/// Classify a D1 batch failure. The CAS trigger aborts with
/// `revision_conflict`; UNIQUE guards name their table. Anything else is a
/// storage fault and never a success.
pub fn classify_d1_error(message: &str) -> CoreError {
    let lower = message.to_ascii_lowercase();
    if lower.contains("revision_conflict") {
        return CoreError::RevisionConflict;
    }
    if lower.contains("belief_cas_expected") {
        return CoreError::RevisionConflict;
    }
    if lower.contains("unique constraint failed") && lower.contains("belief_revision") {
        return CoreError::RevisionConflict;
    }
    if lower.contains("unique constraint failed")
        && (lower.contains("correction_idempotency") || lower.contains("idempotency_binding"))
    {
        return CoreError::IdempotencyConflict;
    }
    if lower.contains("unique constraint failed")
        && (lower.contains("remember_idempotency") || lower.contains("remember_binding"))
    {
        return CoreError::IdempotencyConflict;
    }
    if lower.contains("unique constraint failed") && lower.contains("mutation_receipt") {
        return CoreError::IdempotencyConflict;
    }
    // ACCESS-001 §6 managed grant tables name their conflicts.
    if lower.contains("unique constraint failed")
        && (lower.contains("access_idempotency") || lower.contains("access_idempotency_binding"))
    {
        return CoreError::IdempotencyConflict;
    }
    if lower.contains("unique constraint failed") && lower.contains("access_credential") {
        return CoreError::Invalid("credential digest already bound".into());
    }
    if lower.contains("unique constraint failed") && lower.contains("access_grant") {
        return CoreError::Invalid("duplicate access grant scope".into());
    }
    CoreError::Storage("statement failed".into())
}

// ---------------------------------------------------------------------------
// Hashing, timestamps, deterministic ids
// ---------------------------------------------------------------------------

pub fn hex_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn sha256_hex(text: &str) -> String {
    hex_digest(text.as_bytes())
}

/// Canonical hosted timestamp from epoch milliseconds (RFC3339 UTC,
/// nanosecond precision, trailing Z — exactly 30 chars).
pub fn canonical_from_millis(epoch_ms: i64) -> String {
    let days = epoch_ms.div_euclid(86_400_000);
    let millis = epoch_ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let hours = millis / 3_600_000;
    let minutes = (millis % 3_600_000) / 60_000;
    let seconds = (millis % 60_000) / 1_000;
    let frac = millis % 1_000;
    format!("{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}.{frac:03}000000Z")
}

/// Howard Hinnant's civil_from_days (proleptic Gregorian).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// New belief token strictly after `expected` (canonical string order is
/// chronological). Guarantees the no-op-advance refusal never fires from a
/// same-millisecond second write.
pub fn advance_token(expected: &str, epoch_ms: i64) -> String {
    let mut ms = epoch_ms;
    loop {
        let candidate = canonical_from_millis(ms);
        if candidate.as_str() > expected {
            return candidate;
        }
        ms += 1;
    }
}

/// Payload hash covers the envelope version and every CAS-relevant field.
pub fn payload_hash(
    envelope_version: &str,
    composite_key: &str,
    belief_id: &str,
    expected_revision: &str,
    new_value: &str,
) -> String {
    sha256_hex(&format!(
        "{envelope_version}|{composite_key}|{belief_id}|{expected_revision}|{new_value}"
    ))
}

/// Deterministic receipt/revision ids: same accepted write -> same id, so a
/// replay collides on the primary key instead of minting a duplicate.
/// Payload hash for a keyed remember: envelope binds the contract version,
/// composite key binds principal+scope+caller key, content hash binds the
/// exact bytes. The worker persists exactly this value and compares exactly
/// this value on replay -- any divergence is a guaranteed replay break, so
/// the formula lives here, not at the call site.
pub fn remember_payload_hash(envelope: &str, composite_key: &str, content_hash: &str) -> String {
    sha256_hex(&format!("{envelope}|{composite_key}|{content_hash}"))
}

pub fn deterministic_id(prefix: &str, composite_key: &str, payload_hash: &str) -> String {
    sha256_hex(&format!("{prefix}|{composite_key}|{payload_hash}"))
        .chars()
        .take(32)
        .collect()
}

/// Merge a new value into an existing belief payload JSON. Objects keep
/// their fields; `current_value` and `value` are set. Non-object payloads
/// are replaced by a minimal envelope (documented behaviour).
pub fn merge_belief_payload(existing: &str, new_value: &str) -> String {
    let mut value: Value = serde_json::from_str(existing).unwrap_or(json!({}));
    match value.as_object_mut() {
        Some(object) => {
            object.insert("current_value".into(), json!(new_value));
            object.insert("value".into(), json!(new_value));
        }
        None => {
            value = json!({ "current_value": new_value, "value": new_value });
        }
    }
    value.to_string()
}

/// Escape SQLite LIKE wildcards in caller text so user input matches
/// literally; the worker wraps the result in `%...%`.
pub fn escape_like(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// The bounded LIKE pattern set for the hosted ordinary-note/belief
/// recall lanes: shared canonical tokeniser, at most eight escaped
/// `%token%` patterns. Stopwords never widen the fetch, patterns stay
/// bound parameters downstream, and an empty token set yields no
/// patterns (callers then fetch nothing rather than scanning unscoped).
/// Shared by the worker and the LK-12B held-out bench so both measure
/// the identical fetch contract.
pub fn recall_query_patterns(query: &str) -> Vec<String> {
    lighting_core::lexical::context_tokens(query)
        .into_iter()
        .take(8)
        .map(|token| format!("%{}%", escape_like(&token)))
        .collect()
}

/// Per-pattern share of a bounded fetch budget: `cap / pattern_count`
/// (at least 1), so a union of per-pattern fetches never exceeds `cap`
/// rows before de-duplication. Measured on the LK-12B held-out bench:
/// this quota fetch rescues targets whose unique token lane would
/// otherwise be crowded out by the newest-first combined cap, while a
/// target sharing every pattern with newer distractors remains behind
/// the cap (reported, not hidden). One pattern degenerates to the plain
/// single-fetch behaviour at the full cap.
pub fn recall_pattern_quota(pattern_count: usize, cap: usize) -> usize {
    cap.checked_div(pattern_count)
        .map(|share| share.max(1))
        .unwrap_or(0)
}

/// Token-overlap relevance score for the hosted recall lanes.
///
/// Tokenisation is the shared canonical one (`lighting_core::lexical`), so a
/// hosted lexical match means the same thing as a native one: lowercase whole
/// tokens, stopwords dropped, and inflections matched by the shared bounded
/// prefix rule (`tokens_match`). The hosted subset still lacks native
/// scope/state weighting and lineage hydration, so callers are told the
/// ranking is a bounded subset rather than native parity.
pub fn context_score(payload: &str, query: &str) -> u32 {
    let haystack = lighting_core::lexical::context_tokens(payload);
    lighting_core::lexical::context_tokens(query)
        .iter()
        .filter(|token| {
            haystack
                .iter()
                .any(|candidate| lighting_core::lexical::tokens_match(token, candidate))
        })
        .count() as u32
}

/// True when the whole query appears in the payload as a contiguous phrase,
/// case-insensitively, with runs of whitespace collapsed on both sides.
///
/// The match must also sit on token boundaries: a partial-word hit is not a
/// phrase. Without that rule `red otter` matches inside "A bo|red otter|.",
/// which is how a weaker candidate beat a stronger one during review. The
/// boundary is required only where the query itself starts or ends with an
/// alphanumeric character, so a query that is already punctuated still matches
/// its own punctuation.
fn phrase_present(payload: &str, query: &str) -> bool {
    let needle = collapse_whitespace(&query.to_lowercase());
    if needle.is_empty() {
        return false;
    }
    let haystack = collapse_whitespace(&payload.to_lowercase());
    let left_bounded = !needle.starts_with(|ch: char| ch.is_alphanumeric());
    let right_bounded = !needle.ends_with(|ch: char| ch.is_alphanumeric());
    let mut from = 0usize;
    while let Some(offset) = haystack[from..].find(&needle) {
        let start = from + offset;
        let end = start + needle.len();
        let left_ok = left_bounded
            || haystack[..start]
                .chars()
                .next_back()
                .is_none_or(|ch| !ch.is_alphanumeric());
        let right_ok = right_bounded
            || haystack[end..]
                .chars()
                .next()
                .is_none_or(|ch| !ch.is_alphanumeric());
        if left_ok && right_ok {
            return true;
        }
        // A rejected occurrence may overlap a valid one. Advance one scalar.
        from = start + haystack[start..].chars().next().unwrap().len_utf8();
    }
    false
}

#[cfg(test)]
#[test]
fn phrase_matching_checks_overlaps_at_utf8_boundaries() {
    assert!(phrase_present("xred red red", "red red"));
    assert!(phrase_present("xété été été", "été été"));
    assert!(!phrase_present("xété été étéx", "été été"));
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Ordering evidence, computed once per candidate so the comparator never
/// re-normalises a payload, and so a key cannot disagree with itself mid-sort.
#[derive(Debug, Clone, Copy)]
struct RankKey {
    phrase: bool,
    len: usize,
}

fn rank_key(content: &str, query: &str) -> RankKey {
    RankKey {
        phrase: phrase_present(content, query),
        len: content.len(),
    }
}

/// Shared ordering for both lanes.
///
/// Keys, in order:
/// 1. overlap score, descending. Relevance comes first: a phrase hit is NOT
///    proof of better coverage, because a literal substring can straddle a word
///    boundary and match fewer canonical tokens than a non-phrase candidate.
///    Review disproved the earlier ordering with `red otter` against "A bored
///    otter." (score 1) versus "The otter is red." (score 2).
/// 2. contiguous phrase, boundary-checked — but only among candidates that
///    already tie on score, and only ever as a tie-break;
/// 3. shorter payload, reached only when score ties AND both candidates carry a
///    genuine phrase: between two documents that state the cue equally well, the
///    short one is the statement and the long one is commentary. Length never
///    decides between candidates that do not both state the cue, and it cannot
///    judge whether a statement is true;
/// 4. newest canonical timestamp, kind, id — the existing total order, which
///    keeps repeated calls over the same candidates from reordering.
fn compare_ranked(
    left_key: &RankKey,
    left: &ScoredRecall,
    right_key: &RankKey,
    right: &ScoredRecall,
) -> std::cmp::Ordering {
    right
        .score
        .cmp(&left.score)
        .then_with(|| right_key.phrase.cmp(&left_key.phrase))
        .then_with(|| {
            if left_key.phrase && right_key.phrase {
                left_key.len.cmp(&right_key.len)
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .then_with(|| right.candidate.revision.cmp(&left.candidate.revision))
        .then_with(|| {
            left.candidate
                .kind
                .as_str()
                .cmp(right.candidate.kind.as_str())
        })
        .then_with(|| left.candidate.id.cmp(&right.candidate.id))
}

/// Sort a scored set with the shared key order, computing each candidate's
/// evidence once rather than per comparison.
fn rank_scored(mut scored: Vec<ScoredRecall>, query: &str) -> Vec<ScoredRecall> {
    let mut keyed: Vec<(RankKey, ScoredRecall)> = scored
        .drain(..)
        .map(|scored| (rank_key(&scored.candidate.content, query), scored))
        .collect();
    keyed.sort_by(|(left_key, left), (right_key, right)| {
        compare_ranked(left_key, left, right_key, right)
    });
    keyed.into_iter().map(|(_, scored)| scored).collect()
}

// ---------------------------------------------------------------------------
// Recall lanes
// ---------------------------------------------------------------------------

/// Which store a recall candidate came from. The hosted surface never
/// conflates an ordinary note with an evidence-backed belief: an imported
/// Markdown note is not a claim, and a belief is not a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecallKind {
    Belief,
    Note,
}

impl RecallKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Belief => "belief",
            Self::Note => "note",
        }
    }
}

/// One retrieval candidate before ranking.
///
/// `revision` is the candidate's canonical timestamp token (`updated_at` for
/// a belief, `created_at` for an ordinary note). It is used only for
/// deterministic tie-breaking, never as a freshness claim. `source_id` is the
/// exact-evidence handle an ordinary note carries and a belief does not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallCandidate {
    pub kind: RecallKind,
    pub id: String,
    pub content: String,
    pub revision: String,
    pub source_id: Option<String>,
}

impl RecallCandidate {
    pub fn belief(id: String, content: String, updated_at: String) -> Self {
        Self {
            kind: RecallKind::Belief,
            id,
            content,
            revision: updated_at,
            source_id: None,
        }
    }

    pub fn note(id: String, content: String, created_at: String, source_id: String) -> Self {
        Self {
            kind: RecallKind::Note,
            id,
            content,
            revision: created_at,
            source_id: Some(source_id),
        }
    }
}

/// Explicit source evidence used by hosted recall, separate from body scores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedRecallMatch {
    Title,
    SourceId,
    /// An explicit per-scope alias registered for the source (LK-12A).
    /// Exact normalized equality only — never inferred from titles or body.
    Alias,
}

/// Recognise a complete hosted source handle, optionally prefixed by
/// `source:`. An incidental ID within a longer query remains body search.
pub fn recall_source_id(query: &str) -> Option<String> {
    let query = query.trim();
    let id = query.strip_prefix("source:").unwrap_or(query).trim();
    let valid = match id.len() {
        32 => id.bytes().all(|byte| byte.is_ascii_hexdigit()),
        36 => id
            .bytes()
            .enumerate()
            .all(|(position, byte)| match position {
                8 | 13 | 18 | 23 => byte == b'-',
                _ => byte.is_ascii_hexdigit(),
            }),
        _ => false,
    };
    valid.then(|| id.to_ascii_lowercase())
}

#[cfg(test)]
#[test]
fn source_lookup_accepts_complete_handles_not_fragments_or_body_text() {
    let short = "1234567890abcdef1234567890abcdef";
    let uuid = "12345678-90ab-cdef-1234-567890abcdef";
    assert_eq!(recall_source_id(short).as_deref(), Some(short));
    assert_eq!(
        recall_source_id(&format!("source: {}", uuid.to_ascii_uppercase())).as_deref(),
        Some(uuid)
    );
    assert!(recall_source_id("1234").is_none());
    assert!(recall_source_id("12345678-90ab-cdef-1234-567890abcdxx").is_none());
    assert!(recall_source_id(&format!("How was {short} recorded?")).is_none());
}

/// A candidate plus the score that justified its selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoredRecall {
    pub score: u32,
    pub candidate: RecallCandidate,
    /// True when this item was selected by the bounded typo pass rather than
    /// by exact token overlap. Additive disclosure for the caller.
    pub fuzzy: bool,
    /// Stored title or source-handle evidence, not body overlap.
    pub named_match: Option<NamedRecallMatch>,
    // Set by the context packer; search retains the default preview.
    preview_byte_limit: Option<usize>,
}

impl ScoredRecall {
    /// The exact preview used for budget accounting and the hosted response.
    pub fn preview(&self) -> RecallPreview {
        recall_preview_with_limit(
            &self.candidate.content,
            self.preview_byte_limit.unwrap_or(usize::MAX),
        )
    }
}

/// Deterministic ranking shared by both recall lanes: score descending, then
/// newest canonical timestamp, then kind, then id. The kind/id tail makes the
/// order total, so repeated calls over the same candidates cannot reorder.
/// Zero-score candidates are dropped: a recalled item must have matched at
/// least one query token, and honest abstention beats filler context.
pub fn rank_recall(
    candidates: impl IntoIterator<Item = RecallCandidate>,
    query: &str,
) -> Vec<ScoredRecall> {
    let scored: Vec<ScoredRecall> = candidates
        .into_iter()
        .map(|candidate| ScoredRecall {
            score: context_score(&candidate.content, query),
            candidate,
            fuzzy: false,
            named_match: None,
            preview_byte_limit: None,
        })
        .filter(|scored| scored.score > 0)
        .collect();
    rank_scored(scored, query)
}

/// Put the store's ordered exact name candidates before ordinary body recall.
/// Reuse a source handle only once; a same-ID belief is a different kind.
pub fn rank_recall_with_named(
    candidates: impl IntoIterator<Item = RecallCandidate>,
    named: Vec<RecallCandidate>,
    matched_by: NamedRecallMatch,
    query: &str,
) -> Vec<ScoredRecall> {
    let mut sources = std::collections::HashSet::new();
    let mut ids = std::collections::HashSet::new();
    let mut ranked = Vec::with_capacity(named.len());
    for source in named {
        if source.kind != RecallKind::Note
            || !ids.insert(source.id.clone())
            || source
                .source_id
                .as_ref()
                .is_some_and(|source| !sources.insert(source.clone()))
        {
            continue;
        }
        ranked.push(ScoredRecall {
            score: context_score(&source.content, query),
            candidate: source,
            fuzzy: false,
            named_match: Some(matched_by),
            preview_byte_limit: None,
        });
    }
    ranked.extend(rank_recall(
        candidates.into_iter().filter(|candidate| {
            candidate.kind != RecallKind::Note
                || (!ids.contains(&candidate.id)
                    && candidate
                        .source_id
                        .as_ref()
                        .is_none_or(|source| !sources.contains(source)))
        }),
        query,
    ));
    ranked
}

// ---------------------------------------------------------------------------
// Bounded typo tolerance (EW4)
// ---------------------------------------------------------------------------

/// Shortest token allowed into the fuzzy pass. Below this the edit budget
/// matches too much: `her` vs `heron` is a different word, not a typo.
pub const FUZZY_MIN_TOKEN_LEN: usize = 5;

/// Length at which the budget widens from one edit to two. Two edits on a short
/// token is guesswork; on a long token it is a plausible transposition.
pub const FUZZY_WIDENED_TOKEN_LEN: usize = 8;

/// Prefix length used to widen the fetch probe. A misspelt token is never
/// matched by `LIKE %misspelt%`, so the fallback probes a short prefix inside
/// the same scope, statement and row clamp. No new index, no wider authority.
pub const FUZZY_PROBE_PREFIX: usize = 4;

/// True when the bounded edit distance between two tokens is within budget.
///
/// Optimal string alignment (insert/delete/substitute/adjacent transpose), so a
/// transposition like `pochaed` -> `pochade` costs one edit rather than two.
/// This is a typo tolerance, not a spell corrector: it never suggests a word,
/// it only decides whether the stored token is close enough to the typed one.
pub fn fuzzy_token_match(left: &str, right: &str) -> bool {
    if left == right {
        return false;
    }
    let (shorter, longer) = if left.len() <= right.len() {
        (left, right)
    } else {
        (right, left)
    };
    if shorter.chars().count() < FUZZY_MIN_TOKEN_LEN {
        return false;
    }
    // Two edits are only plausible when BOTH sides are long. Gating on the
    // longer side alone let a six-character token consume a two-edit budget
    // against a long partner, which is wider than the recorded ladder.
    let budget = if shorter.chars().count() >= FUZZY_WIDENED_TOKEN_LEN {
        2
    } else {
        1
    };
    within_edit_budget(shorter, longer, budget)
}

/// True when the optimal string alignment distance is at most `max`.
pub fn within_edit_budget(left: &str, right: &str, max: usize) -> bool {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    if left.len().abs_diff(right.len()) > max {
        return false;
    }
    let mut previous_previous: Vec<usize> = vec![0; right.len() + 1];
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current: Vec<usize> = vec![0; right.len() + 1];
    for (row, left_char) in left.iter().enumerate() {
        current[0] = row + 1;
        let mut row_minimum = current[0];
        for (column, right_char) in right.iter().enumerate() {
            let substitution = previous[column] + usize::from(left_char != right_char);
            let deletion = previous[column + 1] + 1;
            let insertion = current[column] + 1;
            let mut best = substitution.min(deletion).min(insertion);
            if row > 0
                && column > 0
                && left_char == &right[column - 1]
                && left[row - 1] == *right_char
            {
                best = best.min(previous_previous[column - 1] + 1);
            }
            current[column + 1] = best;
            row_minimum = row_minimum.min(best);
        }
        if row_minimum > max {
            return false;
        }
        std::mem::swap(&mut previous_previous, &mut previous);
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()] <= max
}

/// Prefix probe patterns for a fallback fetch: one per long-enough query token,
/// deduplicated and bounded, so the widened probe stays small.
pub fn fuzzy_probe_patterns(query: &str) -> Vec<String> {
    let mut patterns: Vec<String> = Vec::new();
    for token in lighting_core::lexical::context_tokens(query) {
        if token.chars().count() < FUZZY_MIN_TOKEN_LEN {
            continue;
        }
        let prefix: String = token.chars().take(FUZZY_PROBE_PREFIX).collect();
        let pattern = format!("%{}%", escape_like(&prefix));
        if !patterns.contains(&pattern) {
            patterns.push(pattern);
        }
        if patterns.len() >= 4 {
            break;
        }
    }
    patterns
}

/// Rank candidates with the fuzzy budget, used only when exact matching found
/// nothing. Exact token matches dominate (two points) over tolerated typos (one
/// point), so a fuzzy pass can never outrank an exact hit that exists.
pub fn rank_recall_fuzzy(
    candidates: impl IntoIterator<Item = RecallCandidate>,
    query: &str,
) -> Vec<ScoredRecall> {
    let query_tokens = lighting_core::lexical::context_tokens(query);
    let scored: Vec<ScoredRecall> = candidates
        .into_iter()
        .filter_map(|candidate| {
            let candidate_tokens = lighting_core::lexical::context_tokens(&candidate.content);
            let mut score = 0u32;
            let mut fuzzy_hit = false;
            for token in &query_tokens {
                if candidate_tokens.iter().any(|existing| existing == token)
                    || candidate_tokens
                        .iter()
                        .any(|existing| lighting_core::lexical::tokens_match(token, existing))
                {
                    score += 2;
                } else if candidate_tokens
                    .iter()
                    .any(|existing| fuzzy_token_match(token, existing))
                {
                    score += 1;
                    fuzzy_hit = true;
                }
            }
            (score > 0).then_some(ScoredRecall {
                score,
                candidate,
                fuzzy: fuzzy_hit,
                named_match: None,
                preview_byte_limit: None,
            })
        })
        .collect();
    rank_scored(scored, query)
}

/// Result of assembling a bounded context pack from ranked candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallPack {
    pub items: Vec<ScoredRecall>,
    pub estimated_tokens: usize,
    /// True only when a selected-budget (items or tokens) cut the pack. A
    /// query with no matching candidates is `no_match`, never `truncated`.
    pub truncated: bool,
    /// How many candidates matched the query before budgeting.
    pub candidate_count: usize,
}

impl RecallPack {
    /// Explicit no-match: nothing matched inside the authorised scope. This is
    /// distinct from truncation and from a retrieval error.
    pub fn no_match(&self) -> bool {
        self.items.is_empty() && self.candidate_count == 0
    }
}

/// Assemble a bounded context pack.
///
/// The item budget stops selection (nothing further can fit by count), but a
/// candidate that exceeds the *token* budget is skipped rather than treated as
/// the end of the list: an oversized top hit used to hide every smaller hit
/// behind it, returning zero items at a one-item budget. The budgets stay hard
/// and `truncated` still reports the cut, so the caller is told rather than
/// quietly short-changed.
pub fn assemble_context(
    candidates: impl IntoIterator<Item = RecallCandidate>,
    query: &str,
    item_budget: usize,
    token_budget: usize,
) -> RecallPack {
    // One budgeting authority: the exact and typo passes share `pack_ranked`,
    // so they cannot disagree about what fits.
    pack_ranked(rank_recall(candidates, query), item_budget, token_budget)
}

/// Apply the same item/token budget to the optional hosted title lane.
pub fn assemble_context_with_named(
    candidates: Vec<RecallCandidate>,
    named: Vec<RecallCandidate>,
    matched_by: NamedRecallMatch,
    query: &str,
    item_budget: usize,
    token_budget: usize,
) -> RecallPack {
    pack_ranked(
        rank_recall_with_named(candidates, named, matched_by, query),
        item_budget,
        token_budget,
    )
}

/// Assemble a context pack, falling back to bounded typo tolerance only when
/// the exact pass produced no items.
///
/// "No items" is judged on the caller's own ranked result, so it already
/// carries that caller's scope, `archived`/`stale` filters and row clamp — the
/// fallback inherits the same authorisation, it never widens it. The returned
/// flag tells the caller which pass answered, so a typo hit can never be
/// mistaken for an exact one.
pub fn assemble_context_fallback(
    candidates: Vec<RecallCandidate>,
    query: &str,
    item_budget: usize,
    token_budget: usize,
) -> (RecallPack, bool) {
    let exact = assemble_context(candidates.clone(), query, item_budget, token_budget);
    if !exact.no_match() {
        return (exact, false);
    }
    let fuzzy = pack_ranked(
        rank_recall_fuzzy(candidates, query),
        item_budget,
        token_budget,
    );
    (fuzzy, true)
}

/// Apply the shared item/token budget to an already ranked list.
fn pack_ranked(ranked: Vec<ScoredRecall>, item_budget: usize, token_budget: usize) -> RecallPack {
    let candidate_count = ranked.len();
    let mut items = Vec::new();
    let mut estimated_tokens = 0usize;
    let mut truncated = false;
    const ITEM_OVERHEAD: usize = 24;
    for mut scored in ranked {
        if items.len() >= item_budget {
            truncated = true;
            break;
        }
        let bytes = if scored.named_match.is_some() {
            // Reserve the item/handle estimate first. With no bytes left,
            // the exact handle is still useful even with an empty preview.
            let Some(preview_tokens) = (token_budget - estimated_tokens).checked_sub(ITEM_OVERHEAD)
            else {
                truncated = true;
                continue;
            };
            scored.preview_byte_limit = Some(preview_tokens.saturating_mul(4));
            scored.preview().text.len()
        } else {
            scored.candidate.content.len()
        };
        let item_tokens = bytes / 4 + ITEM_OVERHEAD;
        if estimated_tokens + item_tokens > token_budget {
            // Skip, never stop. Stopping here is what let one oversized top hit
            // hide every smaller hit behind it: an item_budget of 1 with a 512
            // token budget returned ZERO items, and `truncated` claimed the
            // budget had cut the pack while nothing had been offered at all.
            // The budget stays hard — this candidate is refused — and the flag
            // still reports that selection was cut.
            truncated = true;
            continue;
        }
        estimated_tokens += item_tokens;
        items.push(scored);
    }
    RecallPack {
        items,
        estimated_tokens,
        truncated,
        candidate_count,
    }
}

// ---------------------------------------------------------------------------
// Recall previews
// ---------------------------------------------------------------------------

/// How much note/claim body travels in a discovery result by default.
///
/// Discovery is not hydration: a client that needs the full bytes follows the
/// item's exact handle (`source_id` -> `lantern_get_source`). Keeping the
/// default small is what stops one imported 40 KB note from consuming an
/// entire context budget.
pub const RECALL_PREVIEW_CHARS: usize = 480;

/// A bounded preview plus the facts needed to decide whether to hydrate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallPreview {
    /// Preview text, cut on a character boundary and with trailing whitespace
    /// removed so it never ends mid-padding.
    pub text: String,
    /// True only when `text` is shorter than the stored content.
    pub truncated: bool,
    /// Character count of the full stored content, not of `text`.
    pub total_chars: usize,
}

/// Build a bounded preview of recalled content.
///
/// Character-based, not byte-based: a multi-byte character is never split, so
/// the preview is always valid UTF-8. `truncated` is explicit in both
/// directions, so a caller can tell "this is the whole thing" from "this is a
/// prefix" without guessing.
pub fn recall_preview(content: &str) -> RecallPreview {
    recall_preview_with_limit(content, usize::MAX)
}

fn recall_preview_with_limit(content: &str, max_bytes: usize) -> RecallPreview {
    let total_chars = content.chars().count();
    if total_chars <= RECALL_PREVIEW_CHARS && content.len() <= max_bytes {
        return RecallPreview {
            text: content.to_owned(),
            truncated: false,
            total_chars,
        };
    }
    let cut = content
        .char_indices()
        .nth(RECALL_PREVIEW_CHARS)
        .map(|(index, _)| index)
        .unwrap_or(content.len());
    let cut = content.floor_char_boundary(cut.min(max_bytes));
    let mut text = content[..cut].trim_end().to_owned();
    if text.is_empty() {
        text = content[..cut].to_owned();
    }
    RecallPreview {
        text,
        truncated: true,
        total_chars,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(token: &str, principal: &str, perms: &[&str], scope: &[(&str, &str)]) -> Value {
        let map: serde_json::Map<String, Value> = scope
            .iter()
            .map(|(key, value)| (key.to_string(), json!(value)))
            .collect();
        json!({
            "token_sha256": sha256_hex(token),
            "principal": principal,
            "scopes": [map],
            "permissions": perms
        })
    }

    fn two_principals() -> Vec<CredentialEntry> {
        let wrapped = json!({
            "credentials": [
                entry("token-pi", "pi", &["read", "write"], &[("project", "smoke")]),
                entry("token-codex", "codex", &["read"], &[("project", "smoke")])
            ]
        })
        .to_string();
        load_credentials(&wrapped).expect("credentials")
    }

    #[test]
    fn authenticate_matches_and_fails_closed() {
        let entries = two_principals();
        let pi = authenticate(&entries, "token-pi").expect("pi authenticates");
        assert_eq!(pi.principal, "pi");
        assert!(pi.can_write && pi.can_read);
        assert!(authenticate(&entries, "token-guess").is_err());
        assert!(authenticate(&entries, "").is_err());
    }

    #[test]
    fn deploy_proof_bearer_is_fail_closed_and_scoped() {
        let token = "synthetic-deploy-proof-test";
        let hash = hex_digest(token.as_bytes());
        for invalid_hash in ["", "bad", &"g".repeat(64)] {
            assert!(matches!(
                authenticate_deploy_proof(invalid_hash, token),
                Err(CoreError::Auth)
            ));
        }
        for wrong_token in ["", "unrelated-token", hash.as_str()] {
            assert!(matches!(
                authenticate_deploy_proof(&hash, wrong_token),
                Err(CoreError::Auth)
            ));
        }
        let principal = authenticate_deploy_proof(&hash, token).expect("proof bearer");
        let proof_scope = Scope::from([("project".to_owned(), "deploy-proof".to_owned())]);
        let other_scope = Scope::from([("project".to_owned(), "lantern".to_owned())]);
        assert_eq!(principal.principal, "lantern-deploy-proof");
        assert_eq!(
            principal.scopes.as_slice(),
            std::slice::from_ref(&proof_scope)
        );
        assert!(!principal.workshop_steward);
        authorize(&principal, Tool::Search, Some(&proof_scope)).expect("read proof scope");
        authorize(&principal, Tool::Correct, Some(&proof_scope)).expect("write proof scope");
        for tool in [Tool::Search, Tool::Correct] {
            assert!(matches!(
                authorize(&principal, tool, Some(&other_scope)),
                Err(CoreError::Forbidden(_))
            ));
        }
    }

    #[test]
    fn shared_scope_visibility_and_denied_scope() {
        let entries = two_principals();
        let pi = authenticate(&entries, "token-pi").expect("pi");
        let codex = authenticate(&entries, "token-codex").expect("codex");
        let shared: Scope = [("project".to_owned(), "smoke".to_owned())]
            .into_iter()
            .collect();
        let denied: Scope = [("project".to_owned(), "other".to_owned())]
            .into_iter()
            .collect();

        // Both principals authorised for the same scope: one namespace.
        authorize(&pi, Tool::Search, Some(&shared)).expect("pi reads shared");
        authorize(&codex, Tool::Search, Some(&shared)).expect("codex reads shared");
        authorize(&pi, Tool::Correct, Some(&shared)).expect("pi writes shared");

        // Denials fail closed.
        assert!(matches!(
            authorize(&pi, Tool::Search, Some(&denied)),
            Err(CoreError::Forbidden(_))
        ));
        // Codex lacks write permission even on its granted scope.
        assert!(matches!(
            authorize(&codex, Tool::Correct, Some(&shared)),
            Err(CoreError::Forbidden(_))
        ));
        // Write tool without scope is still permission-gated.
        assert!(matches!(
            authorize(&codex, Tool::Correct, None),
            Err(CoreError::Forbidden(_))
        ));
    }

    #[test]
    fn malformed_credentials_fail_closed() {
        assert!(load_credentials("not json").is_err());
        assert!(load_credentials(r#"{"credentials":[]}"#).is_err());
        assert!(load_credentials(
            r#"{"credentials":[{"token_sha256":"zz","principal":"x","scopes":[{"a":"b"}],"permissions":["read"]}]}"#
        )
        .is_err());
        assert!(load_credentials(
            r#"{"credentials":[{"token_sha256":"0000000000000000000000000000000000000000000000000000000000000000","principal":"x","scopes":[{"a":"b"}],"permissions":["admin"]}]}"#
        )
        .is_err());
    }

    #[test]
    fn rpc_parse_request_and_notification() {
        let request =
            parse_client_msg(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#)
                .expect("request");
        match request {
            ClientMsg::Request { id, method, .. } => {
                assert_eq!(id, json!(1));
                assert_eq!(method, "initialize");
            }
            other => panic!("expected request, got {other:?}"),
        }
        let notification =
            parse_client_msg(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .expect("notification");
        assert!(matches!(notification, ClientMsg::Notification { .. }));
        assert!(matches!(
            parse_client_msg("{broken"),
            Err(CoreError::Rpc { code: -32700, .. })
        ));
    }

    #[test]
    fn remember_rejects_blank_oversize_and_piped_key() {
        let scope = json!({"project": "smoke"});
        let bad_blank = json!({"scope": scope, "content": "  ", "idempotency_key": "k"});
        assert!(parse_remember(&bad_blank).is_err());
        let bad_big =
            json!({"scope": scope, "content": "x".repeat(2_000_000), "idempotency_key": "k"});
        assert!(parse_remember(&bad_big).is_err());
        let bad_pipe = json!({"scope": scope, "content": "ok", "idempotency_key": "a|b"});
        assert!(parse_remember(&bad_pipe).is_err());
        let good = json!({"scope": scope, "content": "hi", "idempotency_key": "k"});
        let args = parse_remember(&good).expect("valid remember");
        assert_eq!(args.content, "hi");
    }

    #[test]
    fn remember_payload_hash_binds_all_inputs() {
        // The worker persists exactly this value and compares exactly this
        // value on replay. If the formula drifts from either side, replay
        // breaks -- this test pins it.
        let base = remember_payload_hash("v1", "p|s|k", "ch");
        assert_eq!(base, remember_payload_hash("v1", "p|s|k", "ch"));
        assert_ne!(base, remember_payload_hash("v2", "p|s|k", "ch"));
        assert_ne!(base, remember_payload_hash("v1", "p|s|k2", "ch"));
        assert_ne!(base, remember_payload_hash("v1", "p|s|k", "ch2"));
    }

    #[test]
    fn remember_payload_hash_is_deterministic_and_binding() {
        // The worker persists exactly this value and compares exactly this
        // value on replay. Any drift is a guaranteed replay break.
        let a = remember_payload_hash("v1", "p|s|k", "ch");
        assert_eq!(a, remember_payload_hash("v1", "p|s|k", "ch"));
        assert_ne!(a, remember_payload_hash("v2", "p|s|k", "ch"));
        assert_ne!(a, remember_payload_hash("v1", "p|s|k2", "ch"));
        assert_ne!(a, remember_payload_hash("v1", "p|s|k", "ch2"));
    }

    #[test]
    fn get_source_and_list_notes_parse_and_bound() {
        let scope = json!({"project": "smoke"});
        let get = json!({"scope": scope, "source_id": "abc"});
        assert_eq!(parse_get_source(&get).expect("valid").source_id, "abc");
        let list = json!({"scope": scope});
        let parsed = parse_list_notes(&list).expect("valid");
        assert_eq!(parsed.limit, 32);
        assert_eq!(parsed.query, None, "no query means the plain newest page");
        let zero = json!({"scope": scope, "limit": 0});
        assert!(parse_list_notes(&zero).is_err());
        let huge = json!({"scope": scope, "limit": 999});
        assert!(parse_list_notes(&huge).is_err());
        // Additive scoped note query: optional, trimmed, bounded, string-only.
        let filtered = json!({"scope": scope, "limit": 8, "query": "  cafe  "});
        assert_eq!(
            parse_list_notes(&filtered).expect("query").query.as_deref(),
            Some("cafe")
        );
        let blank = json!({"scope": scope, "query": "   "});
        assert!(parse_list_notes(&blank).is_err());
        let long = json!({"scope": scope, "query": "x".repeat(513)});
        assert!(parse_list_notes(&long).is_err());
        let wrong = json!({"scope": scope, "query": 7});
        assert!(parse_list_notes(&wrong).is_err());
    }

    #[test]
    fn catalog_lists_every_declared_tool() {
        let catalog = tool_catalog();
        let tools = catalog["tools"].as_array().expect("tools array");
        // 9 memory tools (incl. EW5 lantern_get_section) + 4 ACCESS-001 §6
        // access-administration tools (set/get/list + the dedicated
        // credential-binding surface).
        assert_eq!(tools.len(), 13);
        for tool in tools {
            let name = tool["name"].as_str().expect("name");
            assert!(Tool::from_name(name).is_some(), "unknown tool {name}");
            assert!(tool.get("inputSchema").is_some(), "{name} needs schema");
        }
    }

    #[test]
    fn http_statuses_follow_contract() {
        assert_eq!(CoreError::Auth.http_status(), 401);
        assert_eq!(CoreError::Forbidden("x".into()).http_status(), 403);
        assert_eq!(CoreError::NotFound.http_status(), 404);
        assert_eq!(CoreError::Invalid("x".into()).http_status(), 400);
        assert_eq!(CoreError::RevisionConflict.http_status(), 409);
        assert_eq!(CoreError::IdempotencyConflict.http_status(), 409);
        assert_eq!(CoreError::Storage("x".into()).http_status(), 500);
    }

    #[test]
    fn d1_error_classification() {
        assert_eq!(
            classify_d1_error("SqliteError: RAISE(ABORT, revision_conflict)"),
            CoreError::RevisionConflict
        );
        assert_eq!(
            classify_d1_error("UNIQUE constraint failed: belief_revision.belief_id"),
            CoreError::RevisionConflict
        );
        assert_eq!(
            classify_d1_error("UNIQUE constraint failed: correction_idempotency.key"),
            CoreError::IdempotencyConflict
        );
        assert!(matches!(
            classify_d1_error("disk I/O error"),
            CoreError::Storage(_)
        ));
    }

    #[test]
    fn canonical_timestamps_are_30_chars_and_ordered() {
        let epoch = canonical_from_millis(0);
        assert_eq!(epoch, "1970-01-01T00:00:00.000000000Z");
        assert_eq!(epoch.len(), 30);
        assert!(lighting_store_d1::is_canonical_timestamp(&epoch));
        let later = canonical_from_millis(1_767_225_600_000); // 2026-01-01T00:00:00Z
        assert_eq!(later, "2026-01-01T00:00:00.000000000Z");
        assert!(lighting_store_d1::is_canonical_timestamp(&later));
        assert!(later > epoch);
    }

    #[test]
    fn advance_token_is_strictly_greater_even_same_millisecond() {
        let t0 = canonical_from_millis(1_767_225_600_000);
        let next = advance_token(&t0, 1_767_225_600_000);
        assert!(next > t0, "same-ms advance must bump: {next} vs {t0}");
        assert!(lighting_store_d1::is_canonical_timestamp(&next));
        let far = advance_token(&t0, 1_767_325_600_000);
        assert!(far > t0);
    }

    #[test]
    fn payload_hash_and_ids_are_deterministic_and_bounded() {
        let composite = lighting_store_d1::idempotency_composite_key("pi", "sc", "k1");
        let hash = payload_hash(
            "lantern-keeper-write-envelope-v1",
            &composite,
            "b1",
            "r1",
            "v1",
        );
        assert_eq!(
            hash,
            payload_hash(
                "lantern-keeper-write-envelope-v1",
                &composite,
                "b1",
                "r1",
                "v1"
            )
        );
        assert_ne!(
            hash,
            payload_hash(
                "lantern-keeper-write-envelope-v1",
                &composite,
                "b1",
                "r1",
                "v2"
            )
        );
        let receipt = deterministic_id("receipt", &composite, &hash);
        assert_eq!(receipt.len(), 32);
        assert_eq!(receipt, deterministic_id("receipt", &composite, &hash));
        assert_ne!(receipt, deterministic_id("revision", &composite, &hash));
    }

    #[test]
    fn merge_payload_sets_current_value_and_preserves_fields() {
        let merged = merge_belief_payload(r#"{"subject_key":"s","current_value":"old"}"#, "new");
        let value: Value = serde_json::from_str(&merged).expect("json");
        assert_eq!(value["current_value"], "new");
        assert_eq!(value["value"], "new");
        assert_eq!(value["subject_key"], "s");
        let replaced = merge_belief_payload("not json", "new");
        assert!(replaced.contains("new"));
    }

    #[test]
    fn context_score_ranks_matching_payload_higher() {
        assert!(
            context_score("the lantern workshop notes", "lantern workshop")
                > context_score("unrelated", "lantern workshop")
        );
        assert_eq!(context_score("anything", "x"), 0);
    }

    #[test]
    fn escape_like_neutralises_wildcards() {
        assert_eq!(escape_like("50%_done\\x"), "50\\%\\_done\\\\x");
        assert_eq!(escape_like("plain"), "plain");
    }

    #[test]
    fn correct_args_validation() {
        let params = json!({
            "scope": {"project": "smoke"},
            "belief_id": "b1",
            "expected_revision": "2026-01-01T00:00:00.000000000Z",
            "new_value": "v",
            "idempotency_key": "k1"
        });
        let args = parse_correct(&params).expect("parses");
        assert_eq!(args.belief_id, "b1");

        let mut bad = params.clone();
        bad["idempotency_key"] = json!("a|b");
        assert!(matches!(parse_correct(&bad), Err(CoreError::Invalid(_))));

        let mut missing = params.clone();
        missing.as_object_mut().unwrap().remove("expected_revision");
        assert!(matches!(
            parse_correct(&missing),
            Err(CoreError::Invalid(_))
        ));
    }

    // ------------------------------------------------------------------
    // Recall lanes (LK-IMPORT-RECALL-001). Fixture text is synthetic: no
    // production note content, ids or scope values appear in tests.
    // ------------------------------------------------------------------

    const HERON_NOTE: &str = "The copper heron is on shelf nine.";
    const HERON_SOURCE: &str = "01b2c3d4e5f60718293a4b5c6d7e8f90";

    fn heron_note() -> RecallCandidate {
        RecallCandidate::note(
            "note-heron".to_owned(),
            HERON_NOTE.to_owned(),
            "2026-11-27T11:04:19.969000000Z".to_owned(),
            HERON_SOURCE.to_owned(),
        )
    }

    fn belief_candidate(id: &str, content: &str, updated_at: &str) -> RecallCandidate {
        RecallCandidate::belief(id.to_owned(), content.to_owned(), updated_at.to_owned())
    }

    #[test]
    fn belief_only_context_misses_a_listable_note() {
        // Baseline defect: with only the belief lane, a real, listable
        // ordinary note produced zero context.
        let beliefs = vec![belief_candidate(
            "belief-unrelated",
            "matthew.workshop = lantern",
            "2026-11-29T09:00:00.000000000Z",
        )];
        let baseline = assemble_context(beliefs, "copper heron shelf", 32, 8_000);
        assert!(baseline.items.is_empty());
        assert!(baseline.no_match(), "zero context is an explicit no-match");
        assert!(!baseline.truncated);

        let with_note = assemble_context(vec![heron_note()], "copper heron shelf", 32, 8_000);
        assert_eq!(with_note.items.len(), 1);
        let hit = &with_note.items[0];
        assert_eq!(hit.candidate.kind, RecallKind::Note);
        assert_eq!(hit.candidate.id, "note-heron");
        assert_eq!(hit.candidate.source_id.as_deref(), Some(HERON_SOURCE));
        assert_eq!(hit.score, 3, "copper, heron and shelf all overlap");
        assert!(!with_note.no_match());
    }

    #[test]
    fn inflected_tokens_still_match_after_the_tokenizer_change() {
        // Baseline (substring) matched "otters" for "otter"; exact whole-token
        // equality would have been a recall regression, so the shared-prefix
        // rule keeps it while still refusing stopword noise.
        assert_eq!(
            context_score("matthew.heron_preference = herons", "heron"),
            1
        );
        assert_eq!(context_score("the migration checkpoints", "migrations"), 1);
        assert_eq!(
            context_score("where is the metal bird kept", "metal bird"),
            2
        );
    }

    #[test]
    fn recall_ranks_overlap_then_recency_then_id() {
        let same_score_newer = RecallCandidate::note(
            "note-b".to_owned(),
            "copper heron shelf".to_owned(),
            "2026-11-28T00:00:00.000000000Z".to_owned(),
            "src-b".to_owned(),
        );
        let same_score_older = RecallCandidate::note(
            "note-a".to_owned(),
            "copper heron shelf".to_owned(),
            "2026-11-27T00:00:00.000000000Z".to_owned(),
            "src-a".to_owned(),
        );
        let weak = belief_candidate("belief-c", "heron alone", "2026-11-29T00:00:00.000000000Z");
        let ranked = rank_recall(
            vec![weak, same_score_older, same_score_newer],
            "copper heron shelf",
        );
        let order: Vec<&str> = ranked.iter().map(|s| s.candidate.id.as_str()).collect();
        assert_eq!(order, vec!["note-b", "note-a", "belief-c"]);
        assert_eq!(ranked[0].score, 3, "all three tokens overlap");
        assert_eq!(ranked[2].score, 1, "one overlapping token");
    }

    #[test]
    fn recall_is_deterministic_for_identical_scores_and_timestamps() {
        let same_at = "2026-11-27T00:00:00.000000000Z";
        let left = RecallCandidate::note(
            "note-z".to_owned(),
            "heron".to_owned(),
            same_at.to_owned(),
            "src-z".to_owned(),
        );
        let right = RecallCandidate::note(
            "note-a".to_owned(),
            "heron".to_owned(),
            same_at.to_owned(),
            "src-a".to_owned(),
        );
        let first = rank_recall(vec![left.clone(), right.clone()], "heron");
        let second = rank_recall(vec![right, left], "heron");
        assert_eq!(
            first, second,
            "candidate order must not depend on input order"
        );
        assert_eq!(first[0].candidate.id, "note-a");
    }

    #[test]
    fn context_item_budget_marks_truncation_and_keeps_kinds_typed() {
        let pack = assemble_context(
            vec![
                heron_note(),
                belief_candidate(
                    "belief-heron",
                    "matthew.heron_preference = copper",
                    "2026-11-29T09:00:00.000000000Z",
                ),
            ],
            "copper heron shelf",
            1,
            8_000,
        );
        assert_eq!(pack.items.len(), 1, "item budget is a hard cap");
        assert!(pack.truncated, "a budget cut must be reported, not hidden");
        assert_eq!(pack.candidate_count, 2);
        assert!(!pack.no_match(), "candidates existed and one was selected");
    }

    #[test]
    fn context_token_budget_is_honest_about_what_it_dropped() {
        let long_note = RecallCandidate::note(
            "note-long".to_owned(),
            format!("heron {}", "x".repeat(2_000)),
            "2026-11-27T00:00:00.000000000Z".to_owned(),
            "src-long".to_owned(),
        );
        let pack = assemble_context(vec![long_note], "heron", 32, 128);
        assert!(
            pack.items.is_empty(),
            "an over-budget item must not be included"
        );
        assert!(pack.truncated);
        assert_eq!(pack.candidate_count, 1);
        assert!(
            !pack.no_match(),
            "the note matched; it did not fit the budget"
        );
    }

    #[test]
    fn context_query_without_matches_is_no_match_not_truncation() {
        let pack = assemble_context(vec![heron_note()], "zebra giraffe", 32, 8_000);
        assert!(pack.items.is_empty());
        assert!(pack.no_match());
        assert!(!pack.truncated);
        assert_eq!(pack.estimated_tokens, 0);
    }
    #[test]
    fn short_content_is_not_truncated() {
        let preview = recall_preview("The copper heron is on shelf nine.");
        assert_eq!(preview.text, "The copper heron is on shelf nine.");
        assert!(!preview.truncated);
        assert_eq!(preview.total_chars, 34);
    }

    #[test]
    fn exactly_at_the_bound_is_not_truncated() {
        let content = "x".repeat(RECALL_PREVIEW_CHARS);
        let preview = recall_preview(&content);
        assert!(!preview.truncated, "the bound itself is still complete");
        assert_eq!(preview.total_chars, RECALL_PREVIEW_CHARS);
    }

    #[test]
    fn one_char_over_the_bound_truncates_and_reports_the_total() {
        let content = "y".repeat(RECALL_PREVIEW_CHARS + 1);
        let preview = recall_preview(&content);
        assert!(preview.truncated);
        assert_eq!(preview.text.chars().count(), RECALL_PREVIEW_CHARS);
        assert_eq!(preview.total_chars, RECALL_PREVIEW_CHARS + 1);
    }

    #[test]
    fn multibyte_content_is_cut_on_a_character_boundary() {
        // Two-byte characters up to the bound must not be split.
        let content = format!("{}{}", "é".repeat(RECALL_PREVIEW_CHARS), "🏮 tail");
        let preview = recall_preview(&content);
        assert!(preview.truncated);
        assert_eq!(preview.text.chars().count(), RECALL_PREVIEW_CHARS);
        assert!(std::str::from_utf8(preview.text.as_bytes()).is_ok());
        assert_eq!(preview.total_chars, content.chars().count());
    }

    #[test]
    fn trailing_whitespace_is_trimmed_but_whitespace_only_content_is_kept() {
        let padded = format!("{}\n\n   ", "z".repeat(RECALL_PREVIEW_CHARS));
        let preview = recall_preview(&padded);
        assert!(preview.truncated);
        assert!(preview.text.ends_with('z'), "trailing padding is trimmed");
        // A prefix that is nothing but whitespace must not become empty.
        let spaces = format!("{}end", " ".repeat(RECALL_PREVIEW_CHARS));
        let spacing = recall_preview(&spaces);
        assert!(spacing.truncated);
        assert!(!spacing.text.is_empty());
    }
    #[test]
    fn canonical_timestamp_shape_is_enforced_not_assumed() {
        assert!(is_canonical_timestamp("2026-11-29T00:00:00.000000000Z"));
        assert!(is_canonical_timestamp("2026-01-01T23:59:59.999999999Z"));
        // Natural-language and short forms must be rejected, not coerced.
        for bad in [
            "23rd",
            "2026-11-23",
            "2026-11-29T00:00:00Z",
            "2026-11-29 00:00:00.000000000Z",
            "2026-13-01T00:00:00.000000000Z",
            "2026-11-32T00:00:00.000000000Z",
            "2026-11-29T24:00:00.000000000Z",
        ] {
            assert!(!is_canonical_timestamp(bad), "must reject {bad:?}");
        }
    }

    #[test]
    fn recorded_window_parses_and_refuses_impossible_ranges() {
        assert_eq!(parse_recorded_window(&json!({})).expect("absent"), None);

        let window = parse_recorded_window(&json!({
            "recorded_after": "2026-11-20T00:00:00.000000000Z",
            "recorded_before": "2026-11-28T00:00:00.000000000Z"
        }))
        .expect("valid window")
        .expect("present");
        assert_eq!(
            window.after.as_deref(),
            Some("2026-11-20T00:00:00.000000000Z")
        );

        // Malformed dates are a typed refusal, never a silent no-op.
        assert!(matches!(
            parse_recorded_window(&json!({ "recorded_after": "23rd" })),
            Err(CoreError::Invalid(_))
        ));
        // Inverted ranges are refused: an empty window is almost always a typo.
        assert!(matches!(
            parse_recorded_window(&json!({
                "recorded_after": "2026-11-28T00:00:00.000000000Z",
                "recorded_before": "2026-11-20T00:00:00.000000000Z"
            })),
            Err(CoreError::Invalid(_))
        ));
        // Equal bounds are legitimate and simply select nothing.
        let equal = parse_recorded_window(&json!({
            "recorded_after": "2026-11-20T00:00:00.000000000Z",
            "recorded_before": "2026-11-20T00:00:00.000000000Z"
        }))
        .expect("equal bounds allowed");
        assert!(equal.is_some());
    }

    #[test]
    fn get_section_parses_and_refuses_blank_or_unbounded_cues() {
        let parsed = parse_get_section(&json!({
            "scope": {"project": "smoke"},
            "source_id": "s1",
            "heading": "  Rollback  Plan "
        }))
        .expect("section read");
        // require_text trims the cue's edges; interior spacing is folded
        // later by section_heading_key at match time.
        assert_eq!(parsed.heading, "Rollback  Plan");
        assert_eq!(parsed.max_bytes, DEFAULT_SECTION_MAX_BYTES);

        let capped = parse_get_section(&json!({
            "scope": {"project": "smoke"},
            "source_id": "s1",
            "heading": "Plan",
            "max_bytes": 64
        }))
        .expect("capped section read");
        assert_eq!(capped.max_bytes, 64);

        for bad in [
            json!({"scope": {"project": "smoke"}, "source_id": "s1", "heading": "   "}),
            json!({"scope": {"project": "smoke"}, "source_id": "s1", "heading": "x".repeat(513)}),
            json!({"scope": {"project": "smoke"}, "source_id": "s1", "heading": "Plan", "max_bytes": 0}),
            json!({"scope": {"project": "smoke"}, "source_id": "s1", "heading": "Plan", "max_bytes": 1048577}),
            json!({"scope": {"project": "smoke"}, "source_id": "s1"}),
        ] {
            assert!(parse_get_section(&bad).is_err(), "must refuse {bad}");
        }
    }

    #[test]
    fn find_sections_matches_folded_headings_and_reports_every_duplicate() {
        let content = "# Guide\n\nIntro.\n\n## Rollback Plan\n\nFirst rollback body.\n\n\
                       ### Nested Detail\n\nChild.\n\n## Rollback  Plan\n\nSecond rollback body.\n\n\
                       ```\n## Rollback Plan\n```\n\n#not-a-heading\n";
        let hits = find_sections(content, "rollback plan");
        assert_eq!(hits.len(), 2, "both duplicates, fenced lookalike excluded");
        assert_eq!(hits[0].level, 2);
        assert_eq!(hits[0].heading, "Rollback Plan");
        let first_text = &content[hits[0].start_byte..hits[0].end_byte];
        assert!(first_text.starts_with("## Rollback Plan"));
        assert!(first_text.contains("Nested Detail"), "section spans nest");
        let second_text = &content[hits[1].start_byte..hits[1].end_byte];
        assert!(second_text.contains("Second rollback body."));
        assert!(
            second_text.contains("## Rollback Plan"),
            "fenced lookalike stays body text, not a hit"
        );

        assert!(find_sections(content, "No Such Heading").is_empty());
        assert!(
            find_sections(content, "Rollback").is_empty(),
            "exact, not prefix"
        );
        assert!(find_sections(content, "   ").is_empty());
    }

    #[test]
    fn find_sections_caps_ambiguous_matches() {
        let mut content = String::new();
        for index in 0..MAX_SECTION_MATCHES + 4 {
            content.push_str(&format!(
                "## Repeat {index}\n\n## Repeat\n\nBody {index}.\n"
            ));
        }
        let hits = find_sections(&content, "repeat");
        assert_eq!(hits.len(), MAX_SECTION_MATCHES);
    }

    #[test]
    fn get_section_refuses_u64_max_bytes_that_would_wrap_on_wasm32() {
        // 2^32 + 5 wraps to 5 under a naive `as usize` on wasm32; the
        // u64 range check must refuse it on every target.
        for value in [4_294_967_301u64, u64::MAX, 1_048_577] {
            let bad = json!({
                "scope": {"project": "smoke"},
                "source_id": "s1",
                "heading": "Plan",
                "max_bytes": value
            });
            assert!(parse_get_section(&bad).is_err(), "must refuse {value}");
        }
        let neg = json!({
            "scope": {"project": "smoke"},
            "source_id": "s1",
            "heading": "Plan",
            "max_bytes": -1
        });
        assert!(parse_get_section(&neg).is_err());
    }

    #[test]
    fn plan_sections_caps_aggregate_bytes_and_discloses_omissions() {
        // Eight duplicate headings, each section far larger than the
        // per-section bound the caller asked for.
        let mut content = String::new();
        for index in 0..MAX_SECTION_MATCHES {
            content.push_str(&format!(
                "## Repeat\n\n{} {}\n\n",
                "x".repeat(100_000),
                index
            ));
        }
        let hits = find_sections(&content, "repeat");
        assert_eq!(hits.len(), MAX_SECTION_MATCHES);
        let plan = plan_sections(&content, &hits, 1_048_576);
        assert!(plan.total_bytes <= MAX_SECTION_TOTAL_BYTES);
        assert_eq!(
            plan.total_bytes,
            plan.sections.iter().map(|s| s.text.len()).sum::<usize>()
        );
        assert!(plan.budget_truncated);
        assert!(plan.omitted_sections > 0);
        assert_eq!(plan.sections.len() + plan.omitted_sections, hits.len());
        // The partially-funded section reports an absolute continuation.
        let cut = plan
            .sections
            .iter()
            .find(|s| s.truncated)
            .expect("one section is cut by the aggregate cap");
        let resume = cut.next_offset.expect("absolute resume offset");
        assert_eq!(resume, cut.hit.start_byte + cut.text.len());
        assert!(content.is_char_boundary(resume));
    }

    #[test]
    fn plan_sections_multibyte_truncation_resumes_on_a_boundary() {
        // "# Titre\n\n" is 9 bytes; each "é" is two more. A 14-byte cap
        // requests mid-third-é (bytes 9..14) and must snap back to 13,
        // with the absolute next_offset landing on the third é.
        let content = "# Titre\n\néééééééé\n\n# Autre\n\nfin\n";
        let hits = find_sections(content, "titre");
        assert_eq!(hits.len(), 1);
        let plan = plan_sections(content, &hits, 14);
        assert_eq!(plan.sections.len(), 1);
        assert!(plan.budget_truncated, "per-section cut is disclosed");
        let section = &plan.sections[0];
        assert!(section.truncated);
        assert_eq!(section.text.len(), 13);
        assert!(section.text.ends_with('é'));
        let resume = section.next_offset.expect("resume");
        assert_eq!(resume, hits[0].start_byte + 13);
        assert!(content.is_char_boundary(resume));
        assert!(content[resume..].starts_with('é'));
        assert_eq!(plan.omitted_sections, 0);
        assert!(plan.total_bytes <= MAX_SECTION_TOTAL_BYTES);
    }

    #[test]
    fn source_span_caps_bytes_and_reports_where_to_resume() {
        let content = "0123456789";
        let whole = source_span(content, 0, 64);
        assert_eq!(whole.text, content);
        assert!(!whole.truncated);
        assert_eq!(whole.next_offset, None);

        let first = source_span(content, 0, 4);
        assert_eq!(first.text, "0123");
        assert!(first.truncated);
        assert_eq!(first.span_start, 0);
        assert_eq!(first.span_end, 4);
        assert_eq!(first.next_offset, Some(4));

        // Resuming from the reported offset yields the remainder and no loss.
        let second = source_span(content, first.next_offset.expect("resume"), 64);
        assert_eq!(format!("{}{}", first.text, second.text), content);
        assert!(!second.truncated);
    }

    #[test]
    fn source_span_never_splits_a_character_and_handles_past_the_end() {
        // "é" is two bytes; a 1-byte cap must snap back, not split it.
        let content = "é🏮";
        let snapped = source_span(content, 0, 1);
        assert_eq!(snapped.text, "");
        assert_eq!(snapped.span_end, 0);
        assert!(snapped.truncated);

        let one_char = source_span(content, 0, 2);
        assert_eq!(one_char.text, "é");
        assert_eq!(one_char.span_end, 2);
        assert_eq!(one_char.next_offset, Some(2));
        // The next hop starts cleanly on the four-byte character.
        let next = source_span(content, 2, 4);
        assert_eq!(next.text, "🏮");
        assert!(!next.truncated);

        let past_end = source_span(content, 999, 8);
        assert_eq!(past_end.text, "");
        assert_eq!(past_end.span_start, content.len());
        assert!(!past_end.truncated);
    }

    #[test]
    fn get_source_requires_bounds_for_a_partial_read() {
        let whole = parse_get_source(&json!({ "scope": {"project": "smoke"}, "source_id": "s1" }))
            .expect("whole read");
        assert_eq!(whole.max_bytes, None);

        let capped = parse_get_source(&json!({
            "scope": {"project": "smoke"},
            "source_id": "s1",
            "offset": 10,
            "max_bytes": 32
        }))
        .expect("capped read");
        assert_eq!(capped.offset, Some(10));
        assert_eq!(capped.max_bytes, Some(32));

        // An offset without a cap would silently return the whole tail.
        assert!(matches!(
            parse_get_source(&json!({
                "scope": {"project": "smoke"},
                "source_id": "s1",
                "offset": 10
            })),
            Err(CoreError::Invalid(_))
        ));
        assert!(matches!(
            parse_get_source(&json!({
                "scope": {"project": "smoke"},
                "source_id": "s1",
                "max_bytes": 0
            })),
            Err(CoreError::Invalid(_))
        ));
    }
}
