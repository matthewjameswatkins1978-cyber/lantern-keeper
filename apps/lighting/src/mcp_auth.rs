use std::{collections::HashSet, sync::Arc, time::Duration};
use tokio::sync::RwLock;

use axum::{
    body::{Body, to_bytes},
    extract::State,
    http::{Request, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use jsonwebtoken::{Algorithm, DecodingKey, TokenData, Validation, decode, jwk::JwkSet};
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, Debug)]
pub struct AuthorizedPrincipal {
    pub subject: String,
}

#[derive(Clone)]
pub struct McpAuth {
    issuer: Arc<str>,
    audience: Arc<str>,
    resource: Arc<str>,
    allowed_subject: Arc<str>,
    jwks: Arc<RwLock<JwkSet>>,
    jwks_uri: Option<Arc<str>>,
    http: reqwest::Client,
}

#[derive(Deserialize)]
struct AccessClaims {
    iss: String,
    sub: String,
    scope: String,
}

impl McpAuth {
    pub async fn from_env() -> anyhow::Result<Self> {
        let issuer = required_env("AUTH0_ISSUER")?;
        let audience = required_env("LIGHTING_MCP_OAUTH_AUDIENCE")?;
        let jwks_uri = required_env("LIGHTING_MCP_OAUTH_JWKS_URL")?;
        let allowed_subject = required_env("LIGHTING_MCP_OAUTH_SUBJECT")?;
        let resource = required_env("LIGHTING_MCP_OAUTH_RESOURCE")?;
        for (name, value) in [
            ("AUTH0_ISSUER", &issuer),
            ("LIGHTING_MCP_OAUTH_JWKS_URL", &jwks_uri),
            ("LIGHTING_MCP_OAUTH_AUDIENCE", &audience),
            ("LIGHTING_MCP_OAUTH_RESOURCE", &resource),
        ] {
            let parsed = reqwest::Url::parse(value)
                .map_err(|_| anyhow::anyhow!("{name} must be an absolute HTTPS URL"))?;
            if parsed.scheme() != "https"
                || parsed.host_str().is_none()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
            {
                anyhow::bail!("{name} must be an HTTPS URL");
            }
        }
        if audience != resource {
            anyhow::bail!("LIGHTING_MCP_OAUTH_AUDIENCE must equal LIGHTING_MCP_OAUTH_RESOURCE");
        }
        let resource_url = reqwest::Url::parse(&resource)?;
        if !matches!(resource_url.path(), "" | "/")
            || resource_url.query().is_some()
            || resource_url.fragment().is_some()
        {
            anyhow::bail!(
                "LIGHTING_MCP_OAUTH_RESOURCE must be the HTTPS origin without a path, query, or fragment"
            );
        }
        if allowed_subject.trim().is_empty() {
            anyhow::bail!("LIGHTING_MCP_OAUTH_SUBJECT cannot be blank");
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()?;
        let discovery_url = format!(
            "{}{}",
            issuer.trim_end_matches('/'),
            "/.well-known/openid-configuration"
        );
        let discovery: serde_json::Value = client
            .get(discovery_url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if discovery.get("issuer").and_then(|v| v.as_str()) != Some(issuer.as_str()) {
            anyhow::bail!("Auth0 discovery issuer does not exactly match AUTH0_ISSUER");
        }
        if discovery.get("jwks_uri").and_then(|v| v.as_str()) != Some(jwks_uri.as_str()) {
            anyhow::bail!(
                "Auth0 discovery JWKS URI does not exactly match LIGHTING_MCP_OAUTH_JWKS_URL"
            );
        }
        let jwks: JwkSet = client
            .get(&jwks_uri)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if jwks.keys.is_empty() {
            anyhow::bail!("Auth0 JWKS contains no signing keys");
        }
        Ok(Self {
            issuer: issuer.into(),
            audience: audience.into(),
            resource: resource.into(),
            allowed_subject: allowed_subject.into(),
            jwks: Arc::new(RwLock::new(jwks)),
            jwks_uri: Some(jwks_uri.into()),
            http: client,
        })
    }

    #[cfg(test)]
    pub(crate) fn synthetic(
        issuer: &str,
        audience: &str,
        resource: &str,
        subject: &str,
        jwks: JwkSet,
    ) -> Self {
        Self {
            issuer: issuer.into(),
            audience: audience.into(),
            resource: resource.into(),
            allowed_subject: subject.into(),
            jwks: Arc::new(RwLock::new(jwks)),
            jwks_uri: None,
            http: reqwest::Client::new(),
        }
    }

    pub fn protected_resource_metadata(&self) -> serde_json::Value {
        json!({
            "resource": self.resource.as_ref(),
            "authorization_servers": [self.issuer.as_ref()],
            "scopes_supported": ["lantern:read"],
            "bearer_methods_supported": ["header"]
        })
    }

    pub fn challenge(&self) -> String {
        let origin = resource_origin(&self.resource);
        format!(
            "Bearer resource_metadata=\"{origin}/.well-known/oauth-protected-resource\", error=\"insufficient_scope\", error_description=\"Authenticate with the Lantern read permission\""
        )
    }

    pub async fn verify(&self, token: &str) -> anyhow::Result<AuthorizedPrincipal> {
        let header = jsonwebtoken::decode_header(token)?;
        if header.alg != Algorithm::RS256 {
            anyhow::bail!("unsupported token algorithm");
        }
        let kid = header
            .kid
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("token key id is missing"))?;
        let mut jwks = self.jwks.read().await.clone();
        if jwks.find(kid).is_none() {
            let uri = self
                .jwks_uri
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("token signing key is unknown"))?;
            let refreshed: JwkSet = self
                .http
                .get(uri)
                .timeout(Duration::from_secs(5))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            if refreshed.keys.is_empty() {
                anyhow::bail!("refreshed JWKS contains no signing keys");
            }
            *self.jwks.write().await = refreshed.clone();
            jwks = refreshed;
        }
        let jwk = jwks
            .find(kid)
            .ok_or_else(|| anyhow::anyhow!("token signing key is unknown"))?;
        let key = DecodingKey::from_jwk(jwk)?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[self.issuer.as_ref()]);
        validation.set_audience(&[self.audience.as_ref()]);
        validation.validate_nbf = true;
        validation.required_spec_claims = HashSet::from([
            "iss".to_owned(),
            "sub".to_owned(),
            "aud".to_owned(),
            "exp".to_owned(),
        ]);
        let TokenData { claims, .. }: TokenData<AccessClaims> = decode(token, &key, &validation)?;
        if claims.iss != self.issuer.as_ref() || claims.sub != self.allowed_subject.as_ref() {
            anyhow::bail!("token principal is not authorized");
        }
        if !claims
            .scope
            .split_ascii_whitespace()
            .any(|scope| scope == "lantern:read")
        {
            anyhow::bail!("token lacks lantern:read scope");
        }
        Ok(AuthorizedPrincipal {
            subject: claims.sub,
        })
    }
}

#[cfg(test)]
pub(crate) fn synthetic_auth_and_token() -> (McpAuth, String) {
    use jsonwebtoken::{EncodingKey, Header, encode, jwk::Jwk};
    use serde::Serialize;
    #[derive(Serialize)]
    struct Claims<'a> {
        iss: &'a str,
        sub: &'a str,
        aud: &'a str,
        scope: &'a str,
        exp: u64,
    }
    const ISSUER: &str = "https://lantern-test.invalid/";
    const AUDIENCE: &str = "https://lantern-test.invalid/mcp";
    const SUBJECT: &str = "auth0|synthetic-matthew";
    const KID: &str = "synthetic-test-key";
    let signing =
        EncodingKey::from_rsa_pem(include_bytes!("../tests/fixtures/mcp-test-private.pem"))
            .unwrap();
    let mut jwk = Jwk::from_encoding_key(&signing, Algorithm::RS256).unwrap();
    jwk.common.key_id = Some(KID.to_owned());
    let auth = McpAuth::synthetic(
        ISSUER,
        AUDIENCE,
        AUDIENCE,
        SUBJECT,
        JwkSet { keys: vec![jwk] },
    );
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some(KID.to_owned());
    let token = encode(
        &header,
        &Claims {
            iss: ISSUER,
            sub: SUBJECT,
            aud: AUDIENCE,
            scope: "lantern:read",
            exp: 4_102_444_800,
        },
        &signing,
    )
    .unwrap();
    (auth, token)
}

fn required_env(name: &str) -> anyhow::Result<String> {
    let value = std::env::var(name)
        .map_err(|_| anyhow::anyhow!("required MCP OAuth setting {name} is missing"))?;
    if value.trim().is_empty() {
        anyhow::bail!("required MCP OAuth setting {name} is blank");
    }
    Ok(value)
}

pub async fn attach_optional_principal(
    State(auth): State<McpAuth>,
    request: Request<Body>,
    next: Next,
) -> Response {
    let started = std::time::Instant::now();
    let (mut parts, body) = request.into_parts();
    let body = match to_bytes(body, 2 * 1024 * 1024).await {
        Ok(body) => body,
        Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
    };
    let tool_call = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .is_some_and(|value| contains_tool_call(&value));
    let tool = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| tool_name(&value));
    let auth_header = parts.headers.get(header::AUTHORIZATION);
    if let Some(value) = auth_header {
        let token = value
            .to_str()
            .ok()
            .and_then(|value| value.strip_prefix("Bearer "));
        let Some(token) = token else {
            return unauthorized(&auth);
        };
        match auth.verify(token).await {
            Ok(principal) => {
                parts.extensions.insert(principal);
            }
            Err(_) => {
                if tool_call {
                    tracing::warn!(receipt_id = %uuid::Uuid::new_v4(), timestamp = %chrono::Utc::now().to_rfc3339(), principal = "unauthorized", tool = %tool.as_deref().unwrap_or("unknown").chars().take(64).collect::<String>(), outcome = "denied_invalid_token", duration_ms = started.elapsed().as_millis(), "lantern MCP call receipt");
                }
                return unauthorized(&auth);
            }
        }
    }
    let request = Request::from_parts(parts, Body::from(body));
    next.run(request).await
}

pub async fn add_tool_security_schemes(
    State(_auth): State<McpAuth>,
    request: Request<Body>,
    next: Next,
) -> Response {
    let response = next.run(request).await;
    let (mut parts, body) = response.into_parts();
    let Ok(body) = to_bytes(body, 2 * 1024 * 1024).await else {
        return Response::from_parts(parts, Body::empty());
    };
    let Ok(mut payload) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return Response::from_parts(parts, Body::from(body));
    };
    if let Some(tools) = payload
        .pointer_mut("/result/tools")
        .and_then(|value| value.as_array_mut())
    {
        for tool in tools {
            if let Some(tool) = tool.as_object_mut() {
                tool.insert(
                    "securitySchemes".to_owned(),
                    serde_json::json!([
                        {"type": "oauth2", "scopes": ["lantern:read"]}
                    ]),
                );
            }
        }
        if let Ok(bytes) = serde_json::to_vec(&payload) {
            parts.headers.remove(header::CONTENT_LENGTH);
            parts.headers.insert(
                header::CONTENT_LENGTH,
                bytes
                    .len()
                    .to_string()
                    .parse()
                    .expect("valid content length"),
            );
            parts.headers.insert(
                header::CONTENT_TYPE,
                "application/json".parse().expect("valid content type"),
            );
            return Response::from_parts(parts, Body::from(bytes));
        }
    }
    Response::from_parts(parts, Body::from(body))
}

fn contains_tool_call(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Array(values) => values.iter().any(contains_tool_call),
        serde_json::Value::Object(value) => {
            value.get("method").and_then(|method| method.as_str()) == Some("tools/call")
        }
        _ => false,
    }
}

fn tool_name(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Array(values) => values.iter().find_map(tool_name),
        serde_json::Value::Object(value)
            if value.get("method").and_then(|method| method.as_str()) == Some("tools/call") =>
        {
            value
                .get("params")
                .and_then(|params| params.get("name"))
                .and_then(|name| name.as_str())
                .map(str::to_owned)
        }
        _ => None,
    }
}

fn resource_origin(resource: &str) -> String {
    let Some((scheme, rest)) = resource.split_once("://") else {
        return resource.to_owned();
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    format!("{scheme}://{authority}")
}

fn unauthorized(auth: &McpAuth) -> Response {
    let mut response = (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    if let Ok(value) = auth.challenge().parse() {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{EncodingKey, Header, encode, jwk::Jwk};
    use serde::Serialize;

    const PRIVATE_KEY: &[u8] = include_bytes!("../tests/fixtures/mcp-test-private.pem");
    const KID: &str = "synthetic-test-key";
    const ISSUER: &str = "https://lantern-test.invalid/";
    const AUDIENCE: &str = "https://lantern-test.invalid/mcp";
    const SUBJECT: &str = "auth0|synthetic-matthew";

    #[derive(Serialize)]
    struct Claims<'a> {
        iss: &'a str,
        sub: &'a str,
        aud: &'a str,
        scope: &'a str,
        exp: u64,
        nbf: u64,
    }

    fn fixture() -> (McpAuth, EncodingKey) {
        let signing = EncodingKey::from_rsa_pem(PRIVATE_KEY).unwrap();
        let mut jwk = Jwk::from_encoding_key(&signing, Algorithm::RS256).unwrap();
        jwk.common.key_id = Some(KID.to_owned());
        let auth = McpAuth::synthetic(
            ISSUER,
            AUDIENCE,
            AUDIENCE,
            SUBJECT,
            JwkSet { keys: vec![jwk] },
        );
        (auth, signing)
    }

    fn token(
        signing: &EncodingKey,
        iss: &str,
        aud: &str,
        sub: &str,
        scope: &str,
        exp: u64,
        alg: Algorithm,
    ) -> String {
        let mut header = Header::new(alg);
        header.kid = Some(KID.to_owned());
        let wrong_algorithm_key;
        let key = if alg == Algorithm::RS256 {
            signing
        } else {
            wrong_algorithm_key = EncodingKey::from_secret(b"synthetic-wrong-algorithm");
            &wrong_algorithm_key
        };
        encode(
            &header,
            &Claims {
                iss,
                sub,
                aud,
                scope,
                exp,
                nbf: if scope.contains("future_nbf") {
                    4_102_444_800
                } else {
                    1
                },
            },
            key,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn accepts_only_expected_auth0_subject_audience_issuer_scope_and_live_rs256_token() {
        let (auth, signing) = fixture();
        let valid = token(
            &signing,
            ISSUER,
            AUDIENCE,
            SUBJECT,
            "lantern:read",
            4_102_444_800,
            Algorithm::RS256,
        );
        assert_eq!(auth.verify(&valid).await.unwrap().subject, SUBJECT);
        for invalid in [
            token(
                &signing,
                "https://wrong.invalid/",
                AUDIENCE,
                SUBJECT,
                "lantern:read",
                4_102_444_800,
                Algorithm::RS256,
            ),
            token(
                &signing,
                ISSUER,
                "https://wrong.invalid/",
                SUBJECT,
                "lantern:read",
                4_102_444_800,
                Algorithm::RS256,
            ),
            token(
                &signing,
                ISSUER,
                AUDIENCE,
                "auth0|other",
                "lantern:read",
                4_102_444_800,
                Algorithm::RS256,
            ),
            token(
                &signing,
                ISSUER,
                AUDIENCE,
                SUBJECT,
                "openid profile",
                4_102_444_800,
                Algorithm::RS256,
            ),
            token(
                &signing,
                ISSUER,
                AUDIENCE,
                SUBJECT,
                "lantern:read future_nbf",
                4_102_444_800,
                Algorithm::RS256,
            ),
            token(
                &signing,
                ISSUER,
                AUDIENCE,
                SUBJECT,
                "lantern:read",
                1,
                Algorithm::RS256,
            ),
            token(
                &signing,
                ISSUER,
                AUDIENCE,
                SUBJECT,
                "lantern:read",
                4_102_444_800,
                Algorithm::HS256,
            ),
        ] {
            assert!(auth.verify(&invalid).await.is_err());
        }
    }

    #[test]
    fn challenge_points_to_resource_metadata_and_never_contains_a_token() {
        let (auth, _) = fixture();
        assert!(
            auth.challenge()
                .contains("https://lantern-test.invalid/.well-known/oauth-protected-resource")
        );
        assert!(auth.challenge().contains("error=\"insufficient_scope\""));
    }
}
