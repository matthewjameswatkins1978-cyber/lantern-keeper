// LK-AUTH-001 regression coverage: durable (never-expiring) OAuth refresh
// grants, deployment/config-change continuity, network-interruption replay,
// remember-capability isolation for legacy consents, typed authorize
// diagnostics, and the scheduled authorization-health inventory.
//
// Deployment continuity is simulated by reseeding a fresh Miniflare
// instance's KV with the exact records another instance minted: a
// redeployment changes the worker process, not the KV data, so copying the
// records reproduces the production continuity property faithfully.
import { execFileSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { mkdtempSync, rmSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { convertV4MiniflareOptions, Miniflare } from 'miniflare';
import { afterAll, beforeAll, expect, it } from 'vitest';

const origin = 'https://lantern-chatgpt.example';
const resource = origin + '/mcp/chatgpt';
const redirect = 'https://chatgpt.com/connector_platform_oauth_redirect';
const authorizePath = '/oauth/chatgpt/authorize';
const tokenPath = '/oauth/chatgpt/token';
const registerPath = '/oauth/chatgpt/register';
const owner = randomBytes(32).toString('hex');
const stubBearer = 'stub-backend-bearer-' + randomBytes(8).toString('hex');
const stubBearerReadWrite = stubBearer + '-read-write';
const digest = (s: string) => createHash('sha256').update(s);
const temporary = mkdtempSync(join(tmpdir(), 'lantern-grant-persistence-'));
let stub: Server;
let stubPort = 0;
const stubCalls: Array<{ name: string; arguments: unknown }> = [];

const form = (fields: Record<string, string>, headers?: Record<string, string>) => ({
  method: 'POST',
  redirect: 'manual' as const,
  headers: { 'Content-Type': 'application/x-www-form-urlencoded', ...headers },
  body: new URLSearchParams(fields),
});

const STUB_CREDENTIALS: Record<string, { canWrite: boolean }> = {
  [stubBearer]: { canWrite: false },
  [stubBearerReadWrite]: { canWrite: true },
};

function stubHandler(reqBody: string, res: import('node:http').ServerResponse, credential: string) {
  let message: { jsonrpc?: string; id?: unknown; method?: string; params?: { name?: string; arguments?: Record<string, unknown> } };
  try {
    message = JSON.parse(reqBody);
  } catch {
    res.writeHead(400, { 'content-type': 'application/json' }).end('{}');
    return;
  }
  const id = message.id ?? null;
  const ok = (result: unknown) => res.writeHead(200, { 'content-type': 'application/json' })
    .end(JSON.stringify({ jsonrpc: '2.0', id, result }));
  const notFound = () => res.writeHead(200, { 'content-type': 'application/json' })
    .end(JSON.stringify({ jsonrpc: '2.0', id, error: { code: -32601, message: 'method not found' } }));
  if (message.method === 'initialize' || message.method === 'ping') {
    ok(message.method === 'ping' ? {} : {
      protocolVersion: '2025-03-26', capabilities: { tools: {} },
      serverInfo: { name: 'lantern-keeper-stub', version: 'test' },
    });
    return;
  }
  if (message.method === 'tools/list') {
    ok({ tools: ['lantern_status', 'lantern_search', 'lantern_context', 'lantern_why',
      'lantern_remember', 'lantern_correct', 'lantern_get_source', 'lantern_list_notes']
      .map((name) => ({ name, description: 'stub ' + name, inputSchema: { type: 'object', properties: {} } })) });
    return;
  }
  if (message.method === 'tools/call') {
    const name = message.params?.name ?? '';
    const args = message.params?.arguments ?? {};
    stubCalls.push({ name, arguments: args });
    if (name === 'lantern_status') {
      ok({ content: [{ type: 'text', text: 'synthetic-lantern_status' }] });
      return;
    }
    if (name === 'lantern_search') {
      ok({ content: [{ type: 'text', text: 'synthetic-marker-memory' }] });
      return;
    }
    if (name === 'lantern_remember') {
      if (!STUB_CREDENTIALS[credential].canWrite) return notFound();
      ok({ content: [{ type: 'text', text: 'synthetic-remembered' }] });
      return;
    }
    return notFound();
  }
  notFound();
}

interface InstanceOverrides {
  scopeJson?: string;
  remember?: string;
  steward?: string;
  redirects?: string;
  credential?: string;
  logs?: string[];
  triggers?: boolean;
}

const instanceOptions = (overrides: InstanceOverrides = {}) =>
  convertV4MiniflareOptions({
    modules: true,
    handleStructuredLogs: (event) => (overrides.logs ?? []).push(JSON.stringify(event)),
    scriptPath: join(temporary, 'index.js'),
    compatibilityDate: '2026-11-01',
    compatibilityFlags: ['nodejs_compat'],
    kvNamespaces: ['OAUTH_KV'],
    ratelimits: { CHATGPT_OAUTH_LIMIT: { namespace_id: '107', simple: { limit: 60, period: 60 } } },
    // Dev-only switch enabling the /cdn-cgi/local/scheduled trigger endpoint.
    ...(overrides.triggers ? { unsafeTriggerHandlers: true } : {}),
    bindings: {
      CHATGPT_OAUTH_DISABLED: '0',
      CHATGPT_OAUTH_ORIGIN: origin,
      CHATGPT_OAUTH_SCOPE_JSON: overrides.scopeJson ?? '{"project":"workshop"}',
      CHATGPT_OAUTH_REDIRECTS: overrides.redirects ?? redirect,
      CHATGPT_OAUTH_OWNER_HASH: digest(owner).digest('hex'),
      LANTERN_MCP_UPSTREAM: `http://127.0.0.1:${stubPort}/mcp`,
      LANTERN_MCP_CREDENTIAL: overrides.credential ?? stubBearer,
      ...(overrides.remember ? { CHATGPT_ENABLE_REMEMBER: overrides.remember } : {}),
      ...(overrides.steward ? { CHATGPT_WORKSHOP_STEWARD: overrides.steward } : {}),
    },
  });

const instance = (overrides: InstanceOverrides = {}) => new Miniflare(instanceOptions(overrides));
const fetchOn = (mf: Miniflare, path: string, init?: RequestInit) => mf.dispatchFetch(origin + path, init);

type Minted = {
  instance: Miniflare;
  clientId: string;
  accessToken: string;
  refreshToken: string;
  scope: string;
  grantId: string;
};

// Full authorization-code dance on one instance. The caller owns the
// instance and must dispose it.
const mint = async (overrides: InstanceOverrides = {}, requestedScope?: string): Promise<Minted> => {
  const mf = instance(overrides);
  const registration = await fetchOn(mf, registerPath, {
    method: 'POST', headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ redirect_uris: [redirect], token_endpoint_auth_method: 'none' }),
  });
  expect(registration.status).toBe(201);
  const { client_id: clientId } = await registration.json() as { client_id: string };
  const issuer = await (await fetchOn(mf, '/.well-known/oauth-authorization-server')).json() as { scopes_supported: string[] };
  const scope = requestedScope ?? issuer.scopes_supported[0];
  const verifier = randomBytes(48).toString('base64url');
  const consent = await fetchOn(mf, authorizePath + '?' + new URLSearchParams({
    client_id: clientId, redirect_uri: redirect, resource, response_type: 'code', scope,
    code_challenge_method: 'S256', code_challenge: digest(verifier).digest('base64url'), state: 'fixture',
  }));
  expect(consent.status).toBe(200);
  const cookie = consent.headers.get('set-cookie')!.split(';')[0];
  const handle = decodeURIComponent((await consent.text()).match(/name="handle" value="([^"]+)"/)![1]);
  const approval = await fetchOn(mf, authorizePath, form({ handle, owner }, { Cookie: cookie, Origin: origin }));
  expect(approval.status).toBe(303);
  const code = new URL(approval.headers.get('location')!).searchParams.get('code')!;
  const exchange = await fetchOn(mf, tokenPath, form({
    grant_type: 'authorization_code', client_id: clientId, redirect_uri: redirect, code,
    code_verifier: verifier, resource,
  }));
  expect(exchange.status).toBe(200);
  const tokens = await exchange.json() as { access_token: string; refresh_token: string; scope: string };
  return {
    instance: mf, clientId, scope: tokens.scope,
    accessToken: tokens.access_token, refreshToken: tokens.refresh_token,
    grantId: tokens.access_token.split(':')[1],
  };
};

// Copy ALL KV records (keys AND values) as the durable store a deployment
// inherits. This reads test fixtures only, never production data.
const snapshotKV = async (mf: Miniflare) => {
  const kv = await mf.getKVNamespace('OAUTH_KV');
  const entries: Array<{ name: string; value: string; expiration?: number | null }> = [];
  let cursor: string | undefined;
  for (;;) {
    const page = await kv.list({ cursor });
    for (const key of page.keys) {
      entries.push({ name: key.name, value: (await kv.get(key.name, 'text')) as string, expiration: key.expiration ?? null });
    }
    if (page.list_complete) break;
    cursor = page.cursor;
  }
  return entries;
};

// A redeployment must inherit the SAME durability properties as the source:
// an expiring record stays expiring, an already-lapsed record stays gone
// (KV auto-delete), a permanent record stays permanent. Re-putting without
// expiration would silently clear TTLs and hide exactly the client-registration
// expiry class the LK-AUTH-003 review exposed, so expiration history is replayed.
const reseedKV = async (mf: Miniflare, entries: Array<{ name: string; value: string; expiration?: number | null }>) => {
  const kv = await mf.getKVNamespace('OAUTH_KV');
  const nowSeconds = Math.floor(Date.now() / 1000);
  for (const entry of entries) {
    const expiration = entry.expiration ?? null;
    if (expiration !== null && expiration <= nowSeconds) continue; // auto-deleted
    if (expiration === null) await kv.put(entry.name, entry.value);
    else if (expiration - nowSeconds > 60) await kv.put(entry.name, entry.value, { expiration });
    else await kv.put(entry.name, entry.value); // too close to the minimum window to model
  }
};

const refresh = (mf: Miniflare, fields: Record<string, string>) =>
  fetchOn(mf, tokenPath, form({ grant_type: 'refresh_token', resource, ...fields }));

const callTool = (mf: Miniflare, token: string, name: string, args: Record<string, unknown>) =>
  fetchOn(mf, '/mcp/chatgpt', {
    method: 'POST', headers: { 'content-type': 'application/json', Authorization: 'Bearer ' + token },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } }),
  });
const listTools = (mf: Miniflare, token: string) =>
  fetchOn(mf, '/mcp/chatgpt', {
    method: 'POST', headers: { 'content-type': 'application/json', Authorization: 'Bearer ' + token },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list' }),
  });

beforeAll(async () => {
  stub = createServer((req, res) => {
    if (req.url !== '/mcp' || req.method !== 'POST') {
      res.writeHead(404).end();
      return;
    }
    const presented = (req.headers.authorization ?? '').replace(/^Bearer /, '');
    if (!(presented in STUB_CREDENTIALS)) {
      res.writeHead(401, { 'content-type': 'application/json' })
        .end(JSON.stringify({ jsonrpc: '2.0', id: null, error: { code: -32000, message: 'authentication failed' } }));
      return;
    }
    let body = '';
    req.on('data', (chunk) => { body += chunk; });
    req.on('end', () => stubHandler(body, res, presented));
  });
  await new Promise<void>((resolve) => stub.listen(0, '127.0.0.1', resolve));
  stubPort = (stub.address() as import('node:net').AddressInfo).port;
  execFileSync(process.execPath, ['node_modules/wrangler/bin/wrangler.js', 'deploy', '--dry-run',
    '--outdir', temporary], { stdio: 'pipe' });
}, 120000);

afterAll(async () => {
  stub?.close();
  rmSync(temporary, { recursive: true, force: true });
});

it('mints immortal grants: no KV expiry, rotation and idle survival', async () => {
  const minted = await mint();
  try {
    const kv = await minted.instance.getKVNamespace('OAUTH_KV');
    const grantKey = 'grant:lantern-chat:' + minted.grantId;
    const grant = await kv.get(grantKey, 'json') as Record<string, unknown>;
    // No absolute expiry on the grant record: this is the exact field the
    // library used to stamp with now+7d before the repair.
    expect(grant['expiresAt']).toBeUndefined();
    // The KV grant key carries no auto-delete expiration either.
    const list = await kv.list({ prefix: 'grant:' });
    expect(list.keys).toHaveLength(1);
    expect(list.keys[0].expiration ?? null).toBeNull();
    // LK-AUTH-003 GAP (independent review): the client registration must
    // outlive 90-day connector inactivity too. The provider used to stamp
    // the client: record with the 90-day default clientRegistrationTTL;
    // the repair pins clientRegistrationTTL: undefined so the KV client
    // record carries no auto-delete expiration either.
    const clients = await kv.list({ prefix: 'client:' });
    expect(clients.keys).toHaveLength(1);
    expect(clients.keys[0].expiration ?? null).toBeNull();
    expect(((await kv.get(clients.keys[0].name, 'json')) as Record<string, unknown>)['registrationExpiresAt']).toBeUndefined();
    // Access tokens stay short-lived with rotation available twice in a row.
    const first = await refresh(minted.instance, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(first.status).toBe(200);
    const successor = await first.json() as { access_token: string; refresh_token: string; expires_in: number };
    expect(successor.expires_in).toBeGreaterThan(0);
    expect(((await kv.get(grantKey, 'json')) as Record<string, unknown>)['expiresAt']).toBeUndefined();
    const second = await refresh(minted.instance, { client_id: minted.clientId, refresh_token: successor.refresh_token });
    expect(second.status).toBe(200);
    const successor2 = await second.json() as { access_token: string };
    expect(((await kv.get(grantKey, 'json')) as Record<string, unknown>)['expiresAt']).toBeUndefined();
    // The rotated access token still authorizes ordinary reads.
    expect((await callTool(minted.instance, successor2.access_token, 'lantern_status', {})).status).toBe(200);
  } finally {
    await minted.instance.dispose();
  }
});

it('grants survive redeployment and cosmetic configuration drift', async () => {
  const minted = await mint();
  const store = await snapshotKV(minted.instance);
  await minted.instance.dispose();
  // A "redeployment" = fresh instance, same durable records, cosmetic
  // scope-JSON reformatting (whitespace). The standing grant must keep
  // refreshing without any re-approval.
  const drifted = instance({ scopeJson: '{ "project" : "workshop" }' });
  await reseedKV(drifted, store);
  const rotated = await refresh(drifted, { client_id: minted.clientId, refresh_token: minted.refreshToken });
  expect(rotated.status).toBe(200);
  const successor = await rotated.json() as { access_token: string; scope: string };
  expect(successor.scope).toBe(minted.scope);
  expect((await callTool(drifted, successor.access_token, 'lantern_status', {})).status).toBe(200);
  await drifted.dispose();
  // Adding a non-security var (workshop steward mode) is not a revocation.
  const steward = instance({ steward: '1' });
  await reseedKV(steward, store);
  const stewardRefresh = await refresh(steward, { client_id: minted.clientId, refresh_token: minted.refreshToken });
  expect(stewardRefresh.status).toBe(200);
  await steward.dispose();
});

it('real semantic scope changes and redirect removals fail closed', async () => {
  const minted = await mint();
  const store = await snapshotKV(minted.instance);
  await minted.instance.dispose();
  // A genuine semantic change of the consented memory scope requires fresh
  // consent: the standing grant is invalid, never widened.
  const moved = instance({ scopeJson: '{"project":"other-project"}' });
  await reseedKV(moved, store);
  const refused = await refresh(moved, { client_id: minted.clientId, refresh_token: minted.refreshToken });
  expect(refused.status).toBe(400);
  expect(await refused.json()).toMatchObject({ error: 'invalid_grant' });
  await moved.dispose();
  // Removing the approved callback revokes grants minted for it.
  const unallowed = instance({ redirects: 'https://example.org/callback' });
  await reseedKV(unallowed, store);
  expect((await refresh(unallowed, { client_id: minted.clientId, refresh_token: minted.refreshToken })).status).toBe(400);
  await unallowed.dispose();
});

it('remember flip: legacy read-only grants never widen; new consents do', async () => {
  // Grant minted while the gateway was read-only (no CHATGPT_ENABLE_REMEMBER).
  const minted = await mint({ credential: stubBearerReadWrite });
  const store = await snapshotKV(minted.instance);
  await minted.instance.dispose();
  // Same gateway later gains remember capability, upstream now read-write.
  const flipped = instance({ credential: stubBearerReadWrite, remember: '1' });
  await reseedKV(flipped, store);
  const rotated = await refresh(flipped, { client_id: minted.clientId, refresh_token: minted.refreshToken });
  expect(rotated.status).toBe(200);
  const successor = await rotated.json() as { access_token: string; scope: string };
  expect(successor.scope).toBe('lantern:read');
  // Reads still work for the legacy grant.
  const searched = await callTool(flipped, successor.access_token, 'lantern_search', { scope: { project: 'workshop' }, query: 'x' });
  expect(searched.status).toBe(200);
  // The remember tool is NOT in the legacy read-only grant's catalogue...
  const catalogue = await (await listTools(flipped, successor.access_token)).json() as
    { result?: { tools?: Array<{ name: string }> } };
  expect(catalogue.result?.tools?.map((t) => t.name)).not.toContain('lantern_remember');
  // ...and a direct remember call is denied at the gateway; upstream is
  // never contacted even though the upstream credential could write.
  const before = stubCalls.length;
  const denied = await callTool(flipped, successor.access_token, 'lantern_remember', { scope: { project: 'workshop' }, note: 'x' });
  expect((await denied.json()).error?.code).toBe(-32601);
  expect(stubCalls.length).toBe(before);
  // Gate-4 regression (live connector): with remember enabled, a connector
  // manifest still carrying the historic read-only name completes a
  // brand-new authorization. The resulting grant stays read-only: no
  // remember tool, no widening, and refresh keeps honouring the same name.
  const legacyReconnect = await mint({ credential: stubBearerReadWrite, remember: '1' }, 'lantern:read');
  expect(legacyReconnect.scope).toBe('lantern:read');
  const legacyCatalogue = await (await listTools(legacyReconnect.instance, legacyReconnect.accessToken)).json() as
    { result?: { tools?: Array<{ name: string }> } };
  expect(legacyCatalogue.result?.tools?.map((t) => t.name)).not.toContain('lantern_remember');
  const legacyRemember = await callTool(legacyReconnect.instance, legacyReconnect.accessToken, 'lantern_remember', { scope: { project: 'workshop' }, note: 'x' });
  expect((await legacyRemember.json()).error?.code).toBe(-32601);
  const legacySearch = await callTool(legacyReconnect.instance, legacyReconnect.accessToken, 'lantern_search', { scope: { project: 'workshop' }, query: 'x' });
  expect(legacySearch.status).toBe(200);
  const legacyRefresh = await refresh(legacyReconnect.instance, { client_id: legacyReconnect.clientId, refresh_token: legacyReconnect.refreshToken });
  expect(legacyRefresh.status).toBe(200);
  expect(((await legacyRefresh.json()) as { scope: string }).scope).toBe('lantern:read');
  await legacyReconnect.instance.dispose();
  // Garbage scopes are still refused with the typed code under the remember
  // configuration; the remember capability itself still requires the
  // current name (only a consent under 'lantern:read-and-remember' widens).
  const garbageScope = await fetchOn(flipped, authorizePath + '?' + new URLSearchParams({
    client_id: minted.clientId, redirect_uri: redirect, resource, response_type: 'code', scope: 'lantern:elephant',
    code_challenge_method: 'S256', code_challenge: digest('v').digest('base64url'), state: 's',
  }));
  expect(garbageScope.status).toBe(400);
  expect(garbageScope.headers.get('x-lantern-oauth-diagnostic')).toBe('connector_scope_mismatch');
  // A request carrying BOTH names must not mint a union grant: exactly one
  // acceptable name may be requested per authorization (review tightening).
  const mixedScope = await fetchOn(flipped, authorizePath + '?' + new URLSearchParams({
    client_id: minted.clientId, redirect_uri: redirect, resource, response_type: 'code',
    scope: 'lantern:read lantern:read-and-remember',
    code_challenge_method: 'S256', code_challenge: digest('v').digest('base64url'), state: 's',
  }));
  expect(mixedScope.status).toBe(400);
  expect(mixedScope.headers.get('x-lantern-oauth-diagnostic')).toBe('connector_scope_mismatch');
  await flipped.dispose();
  // Fresh consent under the new name DOES get the remember capability.
  const remembered = await mint({ credential: stubBearerReadWrite, remember: '1' }, 'lantern:read-and-remember');
  expect(remembered.scope).toBe('lantern:read-and-remember');
  const catalogueRw = await (await listTools(remembered.instance, remembered.accessToken)).json() as
    { result?: { tools?: Array<{ name: string }> } };
  expect(catalogueRw.result?.tools?.map((t) => t.name)).toContain('lantern_remember');
  const saved = await callTool(remembered.instance, remembered.accessToken, 'lantern_remember', { scope: { project: 'workshop' }, note: 'x' });
  expect(JSON.stringify(await saved.json())).toContain('synthetic-remembered');
  await remembered.instance.dispose();
});

it('network-interruption replay deduplicates on immortal grants', async () => {
  const minted = await mint();
  try {
    const first = await refresh(minted.instance, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(first.status).toBe(200);
    const successor = await first.json() as { refresh_token: string };
    // Exact duplicate delivery (lost HTTP response, client retried) inside
    // the retry window must return the same successor without rejecting.
    // Before the immortal-grant fix this path regressed to invalid_grant,
    // turning every transient network interruption into a forced re-login.
    const replay = await refresh(minted.instance, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(replay.status).toBe(200);
    expect(await replay.json()).toMatchObject({ refresh_token: successor.refresh_token });
  } finally {
    await minted.instance.dispose();
  }
});

it('authorize failures carry typed diagnostic codes', async () => {
  const minted = await mint();
  try {
    const authorize = (override: Record<string, string>) => fetchOn(minted.instance, authorizePath + '?' +
      new URLSearchParams({
        client_id: minted.clientId, redirect_uri: redirect, resource, response_type: 'code',
        scope: 'lantern:read', code_challenge_method: 'S256',
        code_challenge: digest('v').digest('base64url'), state: 'fixture', ...override,
      }));
    const expectDiagnostic = async (override: Record<string, string>, code: string) => {
      const response = await authorize(override);
      expect(response.status).toBe(400);
      expect(response.headers.get('x-lantern-oauth-diagnostic')).toBe(code);
      expect(response.headers.get('content-type')).toContain('text/plain');
      expect(await response.text()).toContain(code);
    };
    // A redirect the client never registered is refused by the library's
    // own client-record validation before the gateway checks run: the
    // catch-all still names a concrete cause.
    await expectDiagnostic({ redirect_uri: 'https://evil.example/callback' }, 'authorization_request_invalid_or_expired');
    // Non-matching resources throw in parseAuthRequest (invalid_target)
    // before the gateway checks run: the catch-all still names a cause; the
    // gateway-level code guards multi-resource configurations.
    await expectDiagnostic({ resource: origin + '/mcp' }, 'authorization_request_invalid_or_expired');
    // Non-S256 PKCE also throws in parseAuthRequest before the gateway
    // checks run; the gateway-level code guards capability changes.
    await expectDiagnostic({ code_challenge_method: 'plain' }, 'authorization_request_invalid_or_expired');
    await expectDiagnostic({ scope: 'lantern:read-and-remember' }, 'connector_scope_mismatch');
    // Unknown client: the catch-all handler still names a concrete cause.
    const unknown = await authorize({ client_id: 'does-not-exist' });
    expect(unknown.status).toBe(400);
    expect(unknown.headers.get('x-lantern-oauth-diagnostic')).toBe('authorization_request_invalid_or_expired');
    expect(await unknown.text()).toContain('Recreate the connector');
    // The gateway-level redirect check proper: a redeployment that REMOVES
    // the approved callback while the client record still carries it (the
    // production stale-client case) must produce the typed code.
    const store = await snapshotKV(minted.instance);
    await minted.instance.dispose();
    const unapproved = instance({ redirects: 'https://example.org/callback' });
    await reseedKV(unapproved, store);
    const removal = await fetchOn(unapproved, authorizePath + '?' + new URLSearchParams({
      client_id: minted.clientId, redirect_uri: redirect, resource, response_type: 'code', scope: 'lantern:read',
      code_challenge_method: 'S256', code_challenge: digest('v').digest('base64url'), state: 'fixture',
    }));
    expect(removal.status).toBe(400);
    expect(removal.headers.get('x-lantern-oauth-diagnostic')).toBe('connector_redirect_not_approved');
    expect(await removal.text()).toContain('connector_redirect_not_approved');
    await unapproved.dispose();
  } finally {
    await minted.instance.dispose();
  }
});

it('scheduled health inventory reports sanitized grant and client counts', async () => {
  const logs: string[] = [];
  const minted = await mint({ logs, triggers: true });
  try {
    // Miniflare v4 triggers scheduled handlers through the reserved core
    // path (/cdn-cgi/local/scheduled), not a instance method.
    const trigger = await fetchOn(minted.instance, '/cdn-cgi/local/scheduled?time=' + Date.now() +
      '&cron=' + encodeURIComponent('0 * * * *'), { method: 'POST' });
    expect(trigger.status).toBe(200);
    const health = logs.find((log) => log.includes('lantern.oauth.health'));
    expect(health).toBeDefined();
    // The inventory object is the console.info message inside the structured
    // log event; parse through the (at most) two JSON layers.
    let layer: unknown = JSON.parse(health!) as { message?: string };
    for (let depth = 0; depth < 2 && typeof layer !== 'object'; depth += 1) layer = JSON.parse(layer as string);
    let candidate: unknown = layer;
    if (typeof candidate === 'object' && candidate !== null && 'message' in candidate) {
      const message = (candidate as { message: unknown }).message;
      if (typeof message === 'string') candidate = JSON.parse(message);
    }
    const parsed = candidate as { event: string; grants: number; clients: number };
    expect(parsed.event).toBe('lantern.oauth.health');
    expect(parsed.grants).toBeGreaterThanOrEqual(1);
    expect(parsed.clients).toBeGreaterThanOrEqual(1);
    // Sanitized: no key names, tokens or client ids in the inventory.
    expect(health).not.toContain(minted.refreshToken);
    expect(health).not.toContain(minted.accessToken);
    expect(health).not.toContain(minted.clientId);
    expect(health).not.toContain('grant:lantern-chat:');
  } finally {
    await minted.instance.dispose();
  }
});
