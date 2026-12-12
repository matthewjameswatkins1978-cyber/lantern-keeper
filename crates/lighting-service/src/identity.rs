//! Native caller identity for the read/write surface.
//!
//! The decision itself lives in [`lighting_core::identity`]; this module is the
//! transport adapter: it turns an `Authorization` header into a caller, and a
//! caller plus a requested scope into an allow or a typed refusal.
//!
//! Two modes, because flipping the default would break every existing native
//! client in one release and the native MCP surface has no credential check at all
//! yet:
//!
//! * [`IdentityMode::Off`] — the historical behaviour. A credential, if presented,
//!   is still resolved and used, so a caller that *has* identity gets the stricter
//!   path; a caller without one keeps working under the documented legacy operator
//!   principal. Scope authorization is not enforced in this mode.
//! * [`IdentityMode::Require`] — a request without a valid credential is refused,
//!   and every authorized scope must be granted to that caller.
//!
//! The mode is never inferred from the presence of data: a store with no
//! credentials must not silently become open, so `Require` is explicit
//! (`LIGHTING_AUTH_MODE=require`) and a missing credential in that mode is a
//! refusal even when the access plane is empty.

use axum::http::{StatusCode, header};
use lighting_core::Scope;
use lighting_core::identity::{
    Access, Caller, IdentityError, authorize, credential_fingerprint, resolve_caller,
};
use lighting_store_surreal::{SurrealIdentityError, SurrealIdentityRepository};

/// Default principal bound to requests that carry no credential while the boundary
/// is off. It exists so the legacy path keeps its observable behaviour; it is named
/// here rather than hidden at a call site.
pub const LEGACY_OPERATOR_PRINCIPAL: &str = "matthew";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityMode {
    Off,
    Require,
}

impl IdentityMode {
    pub fn from_env() -> Self {
        match std::env::var("LIGHTING_AUTH_MODE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "require" | "required" | "enforce" | "on" => Self::Require,
            _ => Self::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Require => "require",
        }
    }
}

/// An authenticated (or, in `Off` mode, legacy) caller for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerContext {
    pub principal: String,
    /// Fingerprint of the presented credential, when there was one.
    pub credential: Option<String>,
    pub authenticated: bool,
}

impl CallerContext {
    pub(crate) fn legacy() -> Self {
        Self {
            principal: LEGACY_OPERATOR_PRINCIPAL.to_owned(),
            credential: None,
            authenticated: false,
        }
    }
}

/// A refusal, with the status and stable code the HTTP surface returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthFailure {
    MissingCredential,
    MalformedAuthorization,
    UnknownCredential,
    RevokedCredential,
    InactivePrincipal,
    Forbidden,
    InvalidScope,
    Unavailable,
}

impl AuthFailure {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::MissingCredential | Self::MalformedAuthorization => StatusCode::UNAUTHORIZED,
            Self::UnknownCredential | Self::RevokedCredential | Self::InactivePrincipal => {
                StatusCode::UNAUTHORIZED
            }
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::InvalidScope => StatusCode::BAD_REQUEST,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::MissingCredential => "credential_required",
            Self::MalformedAuthorization => "malformed_authorization",
            Self::UnknownCredential => "credential_unknown",
            Self::RevokedCredential => "credential_revoked",
            Self::InactivePrincipal => "principal_inactive",
            Self::Forbidden => "scope_forbidden",
            Self::InvalidScope => "scope_invalid",
            Self::Unavailable => "identity_unavailable",
        }
    }

    pub fn message(&self) -> &'static str {
        match self {
            Self::MissingCredential => "a bearer credential is required",
            Self::MalformedAuthorization => "Authorization must be 'Bearer <credential>'",
            Self::UnknownCredential => "the credential is not recognised",
            Self::RevokedCredential => "the credential has been revoked",
            Self::InactivePrincipal => "the principal is not active",
            Self::Forbidden => "the caller may not use this scope",
            Self::InvalidScope => "the scope is not valid",
            Self::Unavailable => "the identity store is unavailable",
        }
    }

    pub fn body(&self) -> serde_json::Value {
        serde_json::json!({ "error": { "code": self.code(), "message": self.message() } })
    }

    pub fn response(&self) -> (StatusCode, axum::Json<serde_json::Value>) {
        (self.status(), axum::Json(self.body()))
    }

    fn from_store(error: SurrealIdentityError) -> Self {
        match error {
            SurrealIdentityError::Identity(IdentityError::UnknownCredential) => {
                Self::UnknownCredential
            }
            SurrealIdentityError::Identity(IdentityError::RevokedCredential) => {
                Self::RevokedCredential
            }
            SurrealIdentityError::Identity(IdentityError::InactivePrincipal(_)) => {
                Self::InactivePrincipal
            }
            SurrealIdentityError::Identity(IdentityError::BlankSecret) => {
                Self::MalformedAuthorization
            }
            SurrealIdentityError::Identity(IdentityError::InvalidScope(_)) => Self::InvalidScope,
            _ => Self::Unavailable,
        }
    }
}

impl std::fmt::Display for AuthFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for AuthFailure {}

#[derive(Clone)]
pub struct IdentityService {
    repository: SurrealIdentityRepository,
    mode: IdentityMode,
}

impl IdentityService {
    pub fn new(repository: SurrealIdentityRepository, mode: IdentityMode) -> Self {
        Self { repository, mode }
    }

    pub fn mode(&self) -> IdentityMode {
        self.mode
    }

    pub fn repository(&self) -> &SurrealIdentityRepository {
        &self.repository
    }

    /// Resolve an `Authorization` header value to a caller.
    pub async fn resolve(&self, authorization: Option<&str>) -> Result<CallerContext, AuthFailure> {
        let secret = match authorization {
            None => {
                if self.mode == IdentityMode::Require {
                    return Err(AuthFailure::MissingCredential);
                }
                return Ok(CallerContext::legacy());
            }
            Some(raw) => bearer(raw)?,
        };

        if secret.trim().is_empty() {
            return Err(if self.mode == IdentityMode::Require {
                AuthFailure::MissingCredential
            } else {
                AuthFailure::MalformedAuthorization
            });
        }

        let fingerprint =
            credential_fingerprint(&secret).map_err(|_| AuthFailure::MalformedAuthorization)?;
        let credential = self
            .repository
            .credential(&fingerprint)
            .await
            .map_err(AuthFailure::from_store)?;
        let Some(credential) = credential else {
            return Err(AuthFailure::UnknownCredential);
        };
        let principals = match self.repository.principal(&credential.principal).await {
            Ok(Some(principal)) => vec![principal],
            Ok(None) => Vec::new(),
            Err(error) => return Err(AuthFailure::from_store(error)),
        };
        // One authority for the decision: the core resolver, not a second copy.
        let caller: Caller = resolve_caller(&secret, &[credential], &principals)
            .map_err(|error| AuthFailure::from_store(SurrealIdentityError::Identity(error)))?;
        Ok(CallerContext {
            principal: caller.principal.to_string(),
            credential: Some(caller.credential),
            authenticated: true,
        })
    }

    /// Authorize one scope for this caller.
    ///
    /// In `Off` mode an unauthenticated caller keeps the legacy behaviour and is
    /// allowed through; an authenticated caller is always checked, so presenting a
    /// credential can never buy *less* safety than presenting none.
    pub async fn authorize_scope(
        &self,
        caller: &CallerContext,
        scope: &Scope,
        access: Access,
    ) -> Result<(), AuthFailure> {
        if !caller.authenticated {
            return Ok(());
        }
        let principal = caller
            .principal
            .parse::<lighting_core::PrincipalId>()
            .map_err(|_| AuthFailure::Unavailable)?;
        let grants = self
            .repository
            .grants_for(&principal)
            .await
            .map_err(AuthFailure::from_store)?;
        let core_caller = Caller {
            principal,
            credential: caller.credential.clone().unwrap_or_default(),
        };
        authorize(&core_caller, &grants, scope, access).map_err(|error| match error {
            IdentityError::Forbidden { .. } => AuthFailure::Forbidden,
            IdentityError::InvalidScope(_) => AuthFailure::InvalidScope,
            _ => AuthFailure::Unavailable,
        })
    }
}

/// Extract the secret from `Bearer <secret>` or `bearer <secret>`.
fn bearer(raw: &str) -> Result<String, AuthFailure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AuthFailure::MissingCredential);
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let scheme = parts.next().unwrap_or_default();
    let secret = parts.next().unwrap_or_default().trim();
    if !scheme.eq_ignore_ascii_case("bearer") || secret.is_empty() {
        return Err(AuthFailure::MalformedAuthorization);
    }
    Ok(secret.to_owned())
}

/// Resolve a caller for a request, using the wired identity service when there is
/// one and the documented legacy principal when there is not.
pub async fn caller_from_headers(
    identity: Option<&IdentityService>,
    headers: &axum::http::HeaderMap,
) -> Result<CallerContext, AuthFailure> {
    match identity {
        Some(service) => {
            service
                .resolve(authorization_header(headers).as_deref())
                .await
        }
        None => Ok(CallerContext::legacy()),
    }
}

/// Authorize one scope, when identity is wired. Without it this is a no-op that
/// keeps the legacy surface behaving exactly as before.
pub async fn authorize_scope(
    identity: Option<&IdentityService>,
    caller: &CallerContext,
    scope: &Scope,
    access: Access,
) -> Result<(), AuthFailure> {
    match identity {
        Some(service) => service.authorize_scope(caller, scope, access).await,
        None => Ok(()),
    }
}

/// The whole write guard for a scope-bearing route: resolve the caller, then
/// authorize the requested scope for writing.
///
/// One helper so the routes cannot drift apart — the correction route was guarded and
/// its neighbour was not, which is worse than neither because it looks protected.
///
/// An absent or empty scope means the write is deliberately unscoped; there is then no
/// tenancy to authorize, but a credential is still required in `Require` mode because
/// the caller is resolved unconditionally first.
pub async fn guard_access(
    identity: Option<&IdentityService>,
    headers: &axum::http::HeaderMap,
    scope: Option<&Scope>,
    access: Access,
) -> Result<CallerContext, AuthFailure> {
    let caller = caller_from_headers(identity, headers).await?;
    match scope {
        Some(scope) if !scope.is_empty() => {
            authorize_scope(identity, &caller, scope, access).await?;
        }
        _ => {}
    }
    Ok(caller)
}

/// Guard a write route: resolve the caller, then authorize the scope for writing.
pub async fn guard_write(
    identity: Option<&IdentityService>,
    headers: &axum::http::HeaderMap,
    scope: Option<&Scope>,
) -> Result<CallerContext, AuthFailure> {
    guard_access(identity, headers, scope, Access::Write).await
}

/// Guard a read route: resolve the caller, then authorize the scope for reading.
///
/// Reads matter as much as writes: retrieval is where tenancy leaks, and a scoped
/// context compile that is not authorized is a cross-tenant read.
pub async fn guard_read(
    identity: Option<&IdentityService>,
    headers: &axum::http::HeaderMap,
    scope: Option<&Scope>,
) -> Result<CallerContext, AuthFailure> {
    guard_access(identity, headers, scope, Access::Read).await
}

/// Router-wide credential gate for mutating requests.
///
/// The per-route guards authorize a *scope*; this covers the route that nobody
/// remembered to add a guard to. In `Require` mode every mutating `/api/v1` request
/// must carry a valid credential, whoever handles it — sources, ledger ingest, bridge
/// intents, foreman review, definitions, and any route added later.
///
/// It is deliberately coarse. It does not decide tenancy; scope authorization stays on
/// the routes that carry a scope, where the requested scope is actually known. What it
/// removes is the class of defect where a mutating route is simply forgotten — the
/// class that produced an unguarded claim route next to a guarded correction route.
pub async fn require_credential(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    headers: axum::http::HeaderMap,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;

    let mutating = matches!(
        *request.method(),
        axum::http::Method::POST
            | axum::http::Method::PUT
            | axum::http::Method::PATCH
            | axum::http::Method::DELETE
    );
    let api_path = request.uri().path().starts_with("/api/v1");
    if !mutating || !api_path {
        return next.run(request).await;
    }

    let identity = state
        .epistemic_service
        .as_ref()
        .and_then(|service| service.identity());
    if identity.is_none_or(|service| service.mode() == IdentityMode::Off) {
        return next.run(request).await;
    }

    match guard_write(identity, &headers, None).await {
        Ok(_) => next.run(request).await,
        Err(failure) => failure.response().into_response(),
    }
}

pub fn authorization_header(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_scheme_is_parsed_strictly() {
        assert_eq!(bearer("Bearer abc").unwrap(), "abc");
        assert_eq!(bearer("bearer  abc  ").unwrap(), "abc");
        assert_eq!(
            bearer("Basic abc").unwrap_err(),
            AuthFailure::MalformedAuthorization
        );
        assert_eq!(
            bearer("Bearer   ").unwrap_err(),
            AuthFailure::MalformedAuthorization
        );
        assert_eq!(bearer("   ").unwrap_err(), AuthFailure::MissingCredential);
    }

    #[test]
    fn refusals_carry_distinct_codes_and_statuses() {
        assert_eq!(
            AuthFailure::MissingCredential.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            AuthFailure::UnknownCredential.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            AuthFailure::RevokedCredential.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(AuthFailure::Forbidden.status(), StatusCode::FORBIDDEN);
        assert_eq!(AuthFailure::InvalidScope.status(), StatusCode::BAD_REQUEST);
        assert_eq!(AuthFailure::MissingCredential.code(), "credential_required");
        assert_eq!(AuthFailure::Forbidden.code(), "scope_forbidden");
        assert_eq!(
            AuthFailure::Unavailable.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[test]
    fn mode_defaults_to_off_and_reads_require_explicitly() {
        assert_eq!(IdentityMode::from_env(), IdentityMode::Off);
        // SAFETY: test-scoped env mutation; the value is removed again below so a
        // later test in this binary cannot observe it.
        unsafe { std::env::set_var("LIGHTING_AUTH_MODE", "require") };
        assert_eq!(IdentityMode::from_env(), IdentityMode::Require);
        unsafe { std::env::remove_var("LIGHTING_AUTH_MODE") };
        assert_eq!(IdentityMode::as_str(IdentityMode::Off), "off");
    }
}
