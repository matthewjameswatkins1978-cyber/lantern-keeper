import { timingSafeEqual } from 'node:crypto';
import type { KVNamespace } from '@cloudflare/workers-types';
import type { OAuthProvider, OAuthProviderOptions } from '@cloudflare/workers-oauth-provider';
import { configuredScope, scopeEquals, type ScopeObject } from './scope.js';
import { sha256Hex } from './hash.js';

// The OAuth identity this entry point mints. It is a Lantern-internal
// principal, not a Lantern memory scope: the memory scope is carried
// separately in CHATGPT_OAUTH_SCOPE_JSON (a JSON scope object matching the
// backend wire schema) and enforced per tool call.
const endpointId = 'lantern-chat';

// Approved read operations for the ChatGPT entry point. Write authority
// (lantern_correct, lantern_remember, …) is a separate acceptance decision
// and is denied here even when the backend credential could allow it.
export const READ_TOOLS = [
  'lantern_status',
  'lantern_search',
  'lantern_context',
  'lantern_why',
  'lantern_list_notes',
  'lantern_get_source',
] as const;

const routes = {
  mcp: '/mcp/chatgpt',
  authorize: '/oauth/chatgpt/authorize',
  token: '/oauth/chatgpt/token',
  register: '/oauth/chatgpt/register',
  issuerMetadata: '/.well-known/oauth-authorization-server',
  resourceMetadata: '/.well-known/oauth-protected-resource/mcp/chatgpt',
  rootMetadata: '/.well-known/oauth-protected-resource',
};
const oauthPaths = new Set<string>(Object.values(routes));
const limitedPaths = new Set<string>([routes.authorize, routes.register, routes.token, routes.mcp]);

export interface LanternChatGptOAuthEnv {
  CHATGPT_OAUTH_ORIGIN?: string;
  CHATGPT_OAUTH_SCOPE_JSON?: string;
  CHATGPT_OAUTH_ADDITIONAL_SCOPE_JSON?: string;
  CHATGPT_WORKSHOP_STEWARD?: string;
  CHATGPT_OAUTH_REDIRECTS?: string;
  CHATGPT_OAUTH_OWNER_HASH?: string;
  OAUTH_KV?: KVNamespace;
  CHATGPT_OAUTH_LIMIT?: { limit(input: { key: string }): Promise<{ success: boolean }> };
  CHATGPT_OAUTH_DISABLED?: string;
  CHATGPT_ENABLE_REMEMBER?: string;
}

export interface LanternPrincipal {
  userId: string;
  scope: string[];
  memoryScopes: ScopeObject[];
  workshopSteward: boolean;
  // The grant's own consented remember capability. Scope isolation: a
  // read-only consent never widens to lantern_remember.
  grantRemember: boolean;
}

type OAuthContext = Parameters<OAuthProvider<LanternChatGptOAuthEnv>['fetch']>[2];

export async function routeLanternChatGptOAuth(
  request: Request,
  env: LanternChatGptOAuthEnv,
  ctx: OAuthContext | undefined,
  serve: (request: Request, auth: LanternPrincipal) => Promise<Response>,
): Promise<Response | undefined> {
  const url = new URL(request.url);
  if (!oauthPaths.has(url.pathname)) return;
  if (env.CHATGPT_OAUTH_DISABLED === '1') {
    return new Response(null, { status: 503, headers: { 'Retry-After': '30', 'Cache-Control': 'no-store' } });
  }
  const origin = env.CHATGPT_OAUTH_ORIGIN;
  const allowedScope = env.CHATGPT_OAUTH_SCOPE_JSON;
  const primaryScope = configuredScope(allowedScope);
  const additionalScopeSetting = env.CHATGPT_OAUTH_ADDITIONAL_SCOPE_JSON;
  const additionalScope = configuredScope(additionalScopeSetting);
  const ownerHash = env.CHATGPT_OAUTH_OWNER_HASH;
  const canRemember = env.CHATGPT_ENABLE_REMEMBER === '1';
  const scope = canRemember ? 'lantern:read-and-remember' : 'lantern:read';
  // Scope names a brand-new authorization may request. The currently
  // configured name is always acceptable. When remember is enabled, the
  // historic read-only name this gateway itself issued before remember
  // existed is also acceptable: connector manifests created back then keep
  // requesting it, and refusing it regressed legitimate reconnection
  // (connector_scope_mismatch, LK-AUTH-001 gate-4 witness). Consent stores
  // the name actually requested, and serving derives capability from the
  // grant's own scope, so the read-only name never gains remember and
  // nothing widens. When remember is disabled, the remember name stays
  // refused (it names a capability this deployment cannot serve). Exactly
  // ONE acceptable name may be requested: a request carrying both names
  // must not mint a union grant with write capability
  // (LK-AUTH-001 review tightening).
  const acceptableNewScopes = canRemember
    ? ['lantern:read-and-remember', 'lantern:read']
    : ['lantern:read'];
  const validScopes = (scopes: string[]) =>
    scopes.length === 1 && scopes[0] !== undefined && acceptableNewScopes.includes(scopes[0]);
  // OAuth scope names this gateway has historically issued. Standing grants
  // keep honoring the name they were consented under — refresh successors
  // are down-scoped to the grant's own scope, never widened (a
  // 'lantern:read' consent stays read-only).
  const issuedScopeNames = ['lantern:read', 'lantern:read-and-remember'];
  const validIssuedScopes = (scopes: string[]) =>
    scopes.length > 0 && scopes.every((requested) => issuedScopeNames.includes(requested));
  const redirects = (env.CHATGPT_OAUTH_REDIRECTS ?? '').split(',').map((value) => value.trim()).filter(Boolean);
  if (!ctx || !env.OAUTH_KV || !env.CHATGPT_OAUTH_LIMIT || !origin || url.origin !== origin || url.protocol !== 'https:' ||
      !allowedScope || (additionalScopeSetting !== undefined && !additionalScope) ||
      !ownerHash || !/^[a-f0-9]{64}$/.test(ownerHash) || !redirects.length) {
    return new Response(null, { status: 404 });
  }
  if (url.pathname === routes.mcp && url.search) return new Response(null, { status: 400 });

  if (limitedPaths.has(url.pathname)) {
    const { success } = await env.CHATGPT_OAUTH_LIMIT.limit({ key: url.pathname });
    if (!success) return new Response(null, { status: 429, headers: { 'Retry-After': '60' } });
  }

  const { AuthorizationError, OAuthError, OAuthProvider, getOAuthApi } =
    await import('@cloudflare/workers-oauth-provider');
  const resource = origin + routes.mcp;
  const allowsRedirect = (uri: string) => redirects.includes(uri);
  type Approval = { ownerHash: string; allowedScope: string; additionalScope?: string; redirectUri: string };
  // Consent is compared semantically (parsed scope objects), not as raw
  // configuration strings: reformatting CHATGPT_OAUTH_SCOPE_JSON must not
  // revoke standing grants, while a genuine semantic change still requires
  // fresh consent (LK-AUTH-001).
  // Exception: when the LIVE configuration is itself malformed, no access can
  // ever be served (the API layer fail-closes with 503, and no token can
  // exercise anything). There, keep the legacy byte-identity comparison so a
  // broken-config deployment does not churn grants recorded under the same
  // broken string; any later semantic repair (or any different string) still
  // requires fresh approval. This never widens a grant's capability.
  const consentMatches = (stored: string | undefined, live: ScopeObject | null, liveRaw: string | undefined) => {
    const consented = configuredScope(stored);
    if (live === null) return stored !== undefined && stored === liveRaw;
    return consented !== null && scopeEquals(consented, live);
  };
  const hasApproval = (props: Approval | undefined) =>
    props?.ownerHash === ownerHash && consentMatches(props.allowedScope, primaryScope, allowedScope) &&
    allowsRedirect(props.redirectUri ?? '');

  const options: OAuthProviderOptions<LanternChatGptOAuthEnv> = {
    apiRoute: routes.mcp,
    resourceMetadata: { resource },
    requiredScopes: [scope],
    scopesSupported: [scope],
    clientIdMetadataDocumentEnabled: false,
    onError({ code, status, internal }) {
      if (url.pathname === routes.token) {
        console.warn(JSON.stringify({
          event: 'lantern.oauth.token_error',
          status, code, category: internal.category, reason: internal.reason,
        }));
      }
    },
    authorizeEndpoint: routes.authorize,
    tokenEndpoint: routes.token,
    clientRegistrationEndpoint: routes.register,
    accessTokenTTL: 3600,
    // Refresh grants must be durable: never expiring, revocable at any time
    // by grant deletion or redirect removal. An absolute refresh TTL is
    // harmful here: the provider sets grantData.expiresAt = now + TTL and
    // writes the whole grant record to KV with that expiration, so every
    // authorization died exactly 7 days after consent regardless of use and
    // forced a manual re-approval cycle (LK-AUTH-001). Explicitly undefined
    // means no expiry and no KV auto-deletion (omission would fall back to
    // the provider's 30-day default). Access tokens stay short-lived and
    // renew automatically via refresh.
    refreshTokenTTL: undefined,
    // Same failure class as refreshTokenTTL (LK-AUTH-003 GAP, found in
    // independent review): the provider defaults clientRegistrationTTL to
    // 90 days and stamps the KV client record with an auto-delete TTL, so a
    // connector idle past 90 days lost its registration and needed both
    // re-registration and re-consent even though the grant was immortal.
    // Explicitly undefined writes registrations to last and drops any TTL
    // stamp an earlier configuration wrote.
    clientRegistrationTTL: undefined,
    clientRegistrationCallback({ clientMetadata }) {
      const uris = clientMetadata.redirect_uris;
      if (!Array.isArray(uris) || !uris.length || !uris.every(allowsRedirect)) {
        return { code: 'invalid_redirect_uri', description: 'Unapproved redirect URI' };
      }
      return undefined;
    },
    tokenExchangeCallback(options) {
      // Refresh keeps honoring the scope name the grant was consented under
      // (down-scoped to that scope, never widened); brand-new authorization
      // codes must request an acceptable new-authorization scope: the
      // currently configured name, or — with remember enabled — the
      // historic read-only name (LK-AUTH-001 gate-4).
      const scopeAccepted = options.grantType === 'refresh_token'
        ? validIssuedScopes(options.requestedScope)
        : validScopes(options.requestedScope);
      if (!hasApproval(options.props) || options.userId !== endpointId ||
          options.resource !== resource || !scopeAccepted) {
        console.warn(JSON.stringify({
          event: 'lantern.oauth.token_policy_rejected',
          grantType: options.grantType,
          ownerApproval: !!hasApproval(options.props),
          identity: options.userId === endpointId,
          audience: options.resource === resource,
          scope: scopeAccepted,
        }));
        throw new OAuthError('invalid_grant', {
          description: 'Grant is no longer authorized: gateway configuration changed since consent; re-approve the connector',
        });
      }
    },
    apiHandler: {
      async fetch(apiRequest: Request, _env: LanternChatGptOAuthEnv, context: OAuthContext & { props?: Approval; auth?: { scope: string[]; userId: string } }) {
        const grantedScopes = context.auth?.scope ?? [];
        if (!hasApproval(context.props) || context.auth?.userId !== endpointId || !validIssuedScopes(grantedScopes)) {
          return new Response(null, {
            status: 401,
            headers: { 'WWW-Authenticate': 'Bearer error="invalid_token", resource_metadata="' +
              origin + routes.resourceMetadata + '"' },
          });
        }
        // Capability derives from the grant's own consented scope, never
        // from current configuration: a read-only consent stays read-only
        // (LK-AUTH-001 scope isolation).
        const grantRemember = grantedScopes.includes('lantern:read-and-remember');
        const memoryScopes = primaryScope ? [primaryScope] : [];
        if (primaryScope && additionalScope && consentMatches(context.props?.additionalScope, additionalScope, additionalScopeSetting)) {
          memoryScopes.push(additionalScope);
        }
        return serve(apiRequest, {
          userId: endpointId, scope: grantedScopes, memoryScopes,
          workshopSteward: env.CHATGPT_WORKSHOP_STEWARD === '1',
          grantRemember,
        });
      },
    },
    defaultHandler: {
      async fetch(authRequest: Request, authEnv: LanternChatGptOAuthEnv) {
        if (url.pathname !== routes.authorize) return new Response(null, { status: 404 });
        const oauth = getOAuthApi(options, authEnv);
        const headers = {
          'Cache-Control': 'no-store',
          'Referrer-Policy': 'no-referrer',
          'Content-Security-Policy': "default-src 'none'; frame-ancestors 'none'",
        };
        try {
          if (authRequest.method === 'GET') {
            const parsed = await oauth.parseAuthRequest(authRequest);
            // One machine-readable diagnostic code per failure cause, so a
            // blocked reconnection is actionable instead of ambiguous
            // (LK-AUTH-001). Bodies are plain text and client-supplied
            // values are clipped; nothing is reflected into HTML.
            const diagnostic = (code: string, message: string) => new Response(message, {
              status: 400,
              headers: { ...headers, 'Content-Type': 'text/plain; charset=utf-8',
                'X-Lantern-OAuth-Diagnostic': code },
            });
            const clipping = (value: string | undefined) => (value ?? '').slice(0, 160);
            if (!allowsRedirect(parsed.redirectUri)) {
              return diagnostic('connector_redirect_not_approved',
                'connector_redirect_not_approved: the callback URI is not on the approved list (' +
                redirects.join(', ') + '). Recreate the connector with an approved callback.');
            }
            if (parsed.resource !== resource) {
              return diagnostic('connector_resource_mismatch',
                'connector_resource_mismatch: the connector targets resource "' + clipping(parsed.resource) +
                '" but this gateway serves ' + resource +
                '. Recreate the connector against the served resource.');
            }
            if (parsed.codeChallengeMethod !== 'S256') {
              return diagnostic('pkce_s256_required',
                'pkce_s256_required: PKCE code_challenge_method must be S256.');
            }
            if (!validScopes(parsed.scope)) {
              return diagnostic('connector_scope_mismatch',
                'connector_scope_mismatch: the connector requested scope "' + clipping(parsed.scope.join(' ')) +
                '" but this gateway authorizes "' + acceptableNewScopes.join('" or "') +
                '" for new authorizations. Recreate the connector with an authorized scope.');
            }
            const consent = await oauth.beginConsent(parsed);
            for (const [name, value] of Object.entries(headers)) consent.headers.set(name, value);
            // Chromium sends Origin: null for a POST from a no-referrer document.
            consent.headers.set('Referrer-Policy', 'strict-origin');
            consent.headers.set('Content-Type', 'text/html; charset=utf-8');
            const redirect = new URL(parsed.redirectUri);
            // Chromium applies form-action to the authorization redirect as well as the POST.
            consent.headers.set('Content-Security-Policy',
              "default-src 'none'; form-action 'self' " + redirect.origin + "; frame-ancestors 'none'");
            return new Response(
              '<!doctype html><html lang="en"><meta charset="utf-8"><title>Lantern Keeper approval</title>' +
              '<h1>Approve Lantern Keeper access</h1><p>Grant ' + redirect.hostname +
              (canRemember && parsed.scope.includes('lantern:read-and-remember')
                ? ' permission to read and save memories' : ' read-only memory access') +
              ' as lantern-chat. Approved memory scopes: ' +
              (env.CHATGPT_WORKSHOP_STEWARD === '1'
                ? 'projects in Matthew’s private workshop'
                : JSON.stringify(additionalScope ? [primaryScope, additionalScope] : [primaryScope])
                  .replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')) +
              '.</p><form method="post" action="' + routes.authorize + '">' +
              '<input type="hidden" name="handle" value="' + encodeURIComponent(consent.handle) + '">' +
              '<label>Owner passphrase <input name="owner" type="password" required autocomplete="off"></label>' +
              '<button type="submit">Verify and approve</button></form></html>',
              { headers: consent.headers },
            );
          }
          if (authRequest.method !== 'POST') return new Response(null, { status: 405, headers });
          if (authRequest.headers.get('Origin') !== origin ||
              !authRequest.headers.get('Content-Type')?.startsWith('application/x-www-form-urlencoded')) {
            return new Response(null, { status: 403, headers });
          }
          const reader = authRequest.body?.getReader();
          const decoder = new TextDecoder();
          let formBody = '';
          let bytes = 0;
          if (reader) {
            for (;;) {
              const { value, done } = await reader.read();
              if (done) break;
              bytes += value.byteLength;
              if (bytes > 4096) {
                await reader.cancel();
                return new Response(null, { status: 413, headers });
              }
              formBody += decoder.decode(value, { stream: true });
            }
            formBody += decoder.decode();
          }
          const form = new URLSearchParams(formBody);
          const supplied = await sha256Hex(form.get('owner') ?? '');
          if (!timingSafeEqual(Buffer.from(supplied), Buffer.from(ownerHash))) {
            return new Response('Owner verification failed', { status: 403, headers });
          }
          // Approve exactly the scope the authorize gate already validated
          // and the user saw on the consent page: a read-only request stays
          // read-only, a remember request keeps remember (LK-AUTH-001
          // no-widening).
          const approved = await oauth.approveConsent(authRequest, form.get('handle') ?? '', {});
          const { redirectTo } = await oauth.completeAuthorization({
            request: approved.request,
            userId: endpointId,
            revokeExistingGrants: false,
            metadata: {},
            scope: approved.request.scope,
            props: { ownerHash, allowedScope, additionalScope: additionalScopeSetting, redirectUri: approved.request.redirectUri },
          });
          for (const [name, value] of Object.entries(headers)) approved.headers.set(name, value);
          approved.headers.set('Location', redirectTo);
          return new Response(null, { status: 303, headers: approved.headers });
        } catch (err) {
          if (!(err instanceof AuthorizationError)) throw err;
          return new Response(
            'authorization_request_invalid_or_expired: the authorization request is not recognized ' +
            '(unknown or expired client registration, or expired approval state). Recreate the ' +
            'connector and approve access; if it persists, check gateway configuration.',
            { status: 400,
              headers: { ...headers, 'Content-Type': 'text/plain; charset=utf-8',
                'X-Lantern-OAuth-Diagnostic': 'authorization_request_invalid_or_expired' } });
        }
      },
    },
  };

  return new OAuthProvider(options).fetch(request, env, ctx);
}

export const TOKEN_PATH = routes.token;
export function isReadTool(name: string): boolean {
  return (READ_TOOLS as readonly string[]).includes(name);
}
