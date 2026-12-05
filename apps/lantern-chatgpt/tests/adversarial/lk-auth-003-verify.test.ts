// LK-AUTH-003 — independent staging verification of the LK-AUTH-001 repair.
//
// This suite is deliberately written from scratch (own stub upstream, own
// fixtures, own clock control) so it does not inherit the implementer's
// assumptions. Every case is meant to discriminate: run it against the
// repaired candidate and against unpatched 7ea7e28 with
//
//   npx vitest run tests/adversarial/lk-auth-003-verify.test.ts           (candidate)
//   $env:LK_AUTH003_SOURCE='base'; npx vitest run <same file>              (control)
//
// Staging model (no hosted deploy): a Cloudflare Worker "deployment" replaces
// the script but keeps the KV namespace. That is reproduced here by building
// each version offline with `wrangler deploy --dry-run` and moving an exact
// KV copy between worker instances. No production worker, KV namespace or
// live ChatGPT grant is touched by this suite.
//
// "90+ idle days" is real time travel, not an assertion: the shifted bundles
// evaluate a Date proxy before the worker module is imported, so every
// Date.now() inside the OAuth provider observes t0+92d.
import { execFileSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { mkdirSync, writeFileSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { convertV4MiniflareOptions, Miniflare } from 'miniflare';
import { afterAll, beforeAll, expect, it } from 'vitest';

const appRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const baseSha = '7ea7e28f129a692fa439e6ec94f0b2fa6036d2e4';
const sourceSet: 'candidate' | 'base' = process.env.LK_AUTH003_SOURCE === 'base' ? 'base' : 'candidate';
const harnessRoot = join(appRoot, '.wrangler', 'auth003-harness');

const origin = 'https://lantern-auth003.example';
const resource = origin + '/mcp/chatgpt';
const redirect = 'https://chatgpt.com/connector_platform_oauth_redirect';
const authorizePath = '/oauth/chatgpt/authorize';
const tokenPath = '/oauth/chatgpt/token';
const registerPath = '/oauth/chatgpt/register';

const owner = randomBytes(32).toString('hex');
const ownerHash = createHash('sha256').update(owner).digest('hex');
const readCredential = 'lk-auth003-read-' + randomBytes(6).toString('hex');
const writeCredential = 'lk-auth003-write-' + randomBytes(6).toString('hex');
const sha256 = (value: string) => createHash('sha256').update(value);
const DAY = 86_400;

// ---------------------------------------------------------------- upstream

const upstreamCalls: Array<{ credential: string; tool: string }> = [];
let upstream: Server;
let upstreamPort = 0;

const startUpstream = async () => {
  upstream = createServer((req, res) => {
    if (req.method !== 'POST' || req.url !== '/mcp') return void res.writeHead(404).end();
    const credential = (req.headers.authorization ?? '').replace(/^Bearer /, '');
    if (credential !== readCredential && credential !== writeCredential) {
      return void res.writeHead(401, { 'content-type': 'application/json' })
        .end(JSON.stringify({ jsonrpc: '2.0', id: null, error: { code: -32000, message: 'authentication failed' } }));
    }
    let body = '';
    req.on('data', (chunk) => { body += chunk; });
    req.on('end', () => {
      const message = JSON.parse(body) as { id?: unknown; method?: string; params?: { name?: string } };
      const id = message.id ?? null;
      const reply = (result: unknown) => res.writeHead(200, { 'content-type': 'application/json' })
        .end(JSON.stringify({ jsonrpc: '2.0', id, result }));
      const missing = () => res.writeHead(200, { 'content-type': 'application/json' })
        .end(JSON.stringify({ jsonrpc: '2.0', id, error: { code: -32601, message: 'method not found' } }));
      if (message.method === 'initialize') {
        return reply({ protocolVersion: '2025-03-26', capabilities: { tools: {} },
          serverInfo: { name: 'lk-auth003-upstream', version: 'test' } });
      }
      if (message.method === 'ping') return reply({});
      if (message.method === 'tools/list') {
        return reply({ tools: ['lantern_status', 'lantern_search', 'lantern_remember']
          .map((name) => ({ name, description: 'stub ' + name, inputSchema: { type: 'object', properties: {} } })) });
      }
      if (message.method === 'tools/call') {
        const tool = message.params?.name ?? '';
        upstreamCalls.push({ credential, tool });
        if (tool === 'lantern_remember' && credential !== writeCredential) return missing();
        if (['lantern_status', 'lantern_search', 'lantern_remember'].includes(tool)) {
          return reply({ content: [{ type: 'text', text: 'synthetic:' + tool }] });
        }
        return missing();
      }
      return missing();
    });
  });
  await new Promise<void>((done) => upstream.listen(0, '127.0.0.1', done));
  upstreamPort = (upstream.address() as import('node:net').AddressInfo).port;
};

// ------------------------------------------------------------ bundle builds

const wranglerBin = join(appRoot, 'node_modules', 'wrangler', 'bin', 'wrangler.js');

// A Date proxy installed by an earlier module, so it is in place before the
// worker module (and the OAuth library) is evaluated.
const clockPatch = (offsetMs: number) => `
const RealDate = Date;
const OFFSET = ${offsetMs};
globalThis.Date = new Proxy(RealDate, {
  construct(target, args) {
    return args.length === 0 ? new RealDate(RealDate.now() + OFFSET) : Reflect.construct(target, args);
  },
  get(target, property, receiver) {
    if (property === 'now') return () => RealDate.now() + OFFSET;
    return Reflect.get(target, property, receiver);
  },
});
export {};
`;

const baseSourceDir = () =>
  join(harnessRoot, 'base-src');

const writeBaseSource = () => {
  const target = baseSourceDir();
  mkdirSync(target, { recursive: true });
  for (const file of ['index.ts', 'lantern-chatgpt-oauth.ts', 'oauth-records.ts', 'oauth-refresh.ts', 'scope.ts', 'hash.ts']) {
    const text = execFileSync('git', ['-C', appRoot, 'show', `${baseSha}:apps/lantern-chatgpt/src/${file}`], { encoding: 'utf8' });
    writeFileSync(join(target, file), text);
  }
};

/** Build one worker bundle offline and return its script path. */
const buildBundle = (name: string, offsetMs: number, source: 'candidate' | 'base') => {
  const dir = join(harnessRoot, name);
  mkdirSync(dir, { recursive: true });
  // A 'base' bundle always compiles the pre-repair source, so the rollback and
  // upgrade paths are exercised inside the candidate run as well.
  const workerImport = source === 'base' ? "'../base-src/index.js'" : "'../../../src/index.js'";
  if (source === 'base') writeBaseSource();
  writeFileSync(join(dir, 'clock.ts'), clockPatch(offsetMs));
  writeFileSync(join(dir, 'entry.ts'), `import './clock';\nexport { default } from ${workerImport};\n`);
  writeFileSync(join(dir, 'wrangler.jsonc'), JSON.stringify({
    name: 'lantern-auth003-harness',
    main: './entry.ts',
    compatibility_date: '2026-11-01',
    compatibility_flags: ['nodejs_compat'],
  }));
  const out = join(dir, 'out');
  execFileSync(process.execPath, [wranglerBin, 'deploy', '--dry-run', '--outdir', out,
    '--config', join(dir, 'wrangler.jsonc')], { cwd: appRoot, stdio: 'pipe' });
  // Wrangler names the bundle after the entry module, not index.js.
  return join(out, 'entry.js');
};

const bundles: Record<string, string> = {};

/** Simulated idle time for a clock bundle. */
const idleSeconds = (clock: 'now' | 'idle80' | 'idle92') =>
  clock === 'idle80' ? 80 * DAY : clock === 'idle92' ? 92 * DAY : 0;

// --------------------------------------------------------------- instances

interface InstanceOverrides {
  scopeJson?: string;
  remember?: boolean;
  redirects?: string;
  credential?: string;
  logs?: string[];
}

/** Start a worker at a chosen clock, seeded with a KV copy. */
const startAt = async (clock: 'now' | 'idle80' | 'idle92', overrides: InstanceOverrides = {},
  seed?: KVEntry[], bundleKey?: string) => {
  const bundle = bundles[bundleKey ?? clock];
  const options = convertV4MiniflareOptions({
    modules: true,
    handleStructuredLogs: (event) => (overrides.logs ?? []).push(JSON.stringify(event)),
    scriptPath: bundle,
    compatibilityDate: '2026-11-01',
    compatibilityFlags: ['nodejs_compat'],
    ratelimits: { CHATGPT_OAUTH_LIMIT: { namespace_id: '107', simple: { limit: 600, period: 60 } } },
    kvNamespaces: ['OAUTH_KV'],
    bindings: {
      CHATGPT_OAUTH_DISABLED: '0',
      CHATGPT_OAUTH_ORIGIN: origin,
      CHATGPT_OAUTH_SCOPE_JSON: overrides.scopeJson ?? '{"project":"workshop"}',
      CHATGPT_OAUTH_REDIRECTS: overrides.redirects ?? redirect,
      CHATGPT_OAUTH_OWNER_HASH: ownerHash,
      LANTERN_MCP_UPSTREAM: `http://127.0.0.1:${upstreamPort}/mcp`,
      LANTERN_MCP_CREDENTIAL: overrides.credential ?? readCredential,
      ...(overrides.remember ? { CHATGPT_ENABLE_REMEMBER: '1' } : {}),
    },
  });
  const mf = new Miniflare(options);
  if (seed) await reseed(mf, seed, idleSeconds(clock));
  return mf;
};

const on = (mf: Miniflare, path: string, init?: RequestInit) => mf.dispatchFetch(origin + path, init);

const form = (fields: Record<string, string>, headers?: Record<string, string>): RequestInit => ({
  method: 'POST',
  redirect: 'manual',
  headers: { 'Content-Type': 'application/x-www-form-urlencoded', ...headers },
  body: new URLSearchParams(fields),
});

// ------------------------------------------------------------- KV plumbing

interface KVEntry { name: string; value: string; expiration: number | null }

/** Copy every KV record, preserving its expiry, as a redeploy inherits it. */
const snapshot = async (mf: Miniflare): Promise<KVEntry[]> => {
  const kv = await mf.getKVNamespace('OAUTH_KV');
  const entries: KVEntry[] = [];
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

/**
 * Restore a KV copy. `afterSeconds` simulates the wall clock the target
 * deployment sees: a key whose KV expiration has already passed is gone, the
 * way the real namespace would have dropped it.
 */
const reseed = async (mf: Miniflare, entries: KVEntry[], afterSeconds = 0) => {
  const kv = await mf.getKVNamespace('OAUTH_KV');
  const horizon = Math.floor(Date.now() / 1000) + afterSeconds;
  for (const entry of entries) {
    if (entry.expiration !== null && entry.expiration <= horizon) continue;
    // Preserve a surviving TTL. Re-putting a key without its expiry would
    // silently make every record permanent and hide exactly the class of bug
    // this suite exists to catch.
    if (entry.expiration === null) await kv.put(entry.name, entry.value);
    else await kv.put(entry.name, entry.value, { expiration: entry.expiration });
  }
};

// ------------------------------------------------------------- OAuth client

interface Tokens {
  clientId: string;
  accessToken: string;
  refreshToken: string;
  scope: string;
  grantId: string;
}

const register = async (mf: Miniflare, redirectUri = redirect) => {
  const response = await on(mf, registerPath, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ redirect_uris: [redirectUri], token_endpoint_auth_method: 'none' }),
  });
  expect(response.status, 'dynamic client registration').toBe(201);
  return (await response.json() as { client_id: string }).client_id;
};

const authorizeUrl = (params: Record<string, string>) =>
  authorizePath + '?' + new URLSearchParams(params);

const pkce = () => {
  const verifier = randomBytes(48).toString('base64url');
  return { verifier, challenge: sha256(verifier).digest('base64url') };
};

/** Full authorization-code flow exactly as ChatGPT performs it. */
const mint = async (mf: Miniflare, scope?: string): Promise<Tokens> => {
  const clientId = await register(mf);
  const { verifier, challenge } = pkce();
  const chosenScope = scope ?? 'lantern:read';
  const consent = await on(mf, authorizeUrl({
    client_id: clientId, redirect_uri: redirect, response_type: 'code', scope: chosenScope,
    resource, state: 'lk-auth003-state', code_challenge_method: 'S256', code_challenge: challenge,
  }));
  expect(consent.status, 'authorize consent page').toBe(200);
  const cookie = consent.headers.get('set-cookie')!.split(';')[0];
  const handle = decodeURIComponent((await consent.text()).match(/name="handle" value="([^"]+)"/)![1]);
  const approval = await on(mf, authorizePath, form({ handle, owner }, { Cookie: cookie, Origin: origin }));
  expect(approval.status, 'owner approval redirect').toBe(303);
  const code = new URL(approval.headers.get('location')!).searchParams.get('code')!;
  const exchange = await on(mf, tokenPath, form({
    grant_type: 'authorization_code', client_id: clientId, redirect_uri: redirect,
    code, code_verifier: verifier, resource,
  }));
  expect(exchange.status, 'authorization code exchange').toBe(200);
  const tokens = await exchange.json() as { access_token: string; refresh_token: string; scope: string };
  return {
    clientId, accessToken: tokens.access_token, refreshToken: tokens.refresh_token,
    scope: tokens.scope, grantId: tokens.access_token.split(':')[1],
  };
};

const refresh = (mf: Miniflare, fields: Record<string, string>) =>
  on(mf, tokenPath, form({ grant_type: 'refresh_token', resource, ...fields }));

const rpc = (mf: Miniflare, token: string, method: string, params?: unknown) =>
  on(mf, '/mcp/chatgpt', {
    method: 'POST',
    headers: { 'content-type': 'application/json', Authorization: 'Bearer ' + token },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }),
  });

const toolNames = async (mf: Miniflare, token: string) => {
  const response = await rpc(mf, token, 'tools/list');
  expect(response.status, 'tools/list through the gateway').toBe(200);
  const body = await response.json() as { result?: { tools?: Array<{ name: string }> } };
  return (body.result?.tools ?? []).map((tool) => tool.name);
};

const callTool = (mf: Miniflare, token: string, name: string, args: Record<string, unknown> = { scope: { project: 'workshop' } }) =>
  rpc(mf, token, 'tools/call', { name, arguments: args });

// ------------------------------------------------------------------ set up

beforeAll(async () => {
  await startUpstream();
  mkdirSync(harnessRoot, { recursive: true });
  bundles.now = buildBundle('clock-now', 0, sourceSet);
  bundles.idle80 = buildBundle('clock-idle-80d', 80 * DAY, sourceSet);
  bundles.idle92 = buildBundle('clock-idle-92d', 92 * DAY, sourceSet);
  // Always compiled from 7ea7e28: rollback and upgrade-path evidence.
  bundles['base-0'] = buildBundle('clock-base', 0, 'base');
}, 180_000);

afterAll(async () => {
  upstream?.close();
});

// ------------------------------------------------- 1. intended reauthorization

it('accepts the intended ChatGPT reauthorization request end to end (LK-AUTH-001)', async () => {
  const mf = await startAt('now');
  try {
    const clientId = await register(mf);
    const { verifier, challenge } = pkce();
    // Exactly the parameter set ChatGPT's connector sends when reconnecting.
    const request = authorizeUrl({
      response_type: 'code',
      client_id: clientId,
      redirect_uri: redirect,
      scope: 'lantern:read',
      state: 'chatgpt-connector-state',
      code_challenge: challenge,
      code_challenge_method: 'S256',
      resource,
    });
    const consent = await on(mf, request);
    expect(consent.status).toBe(200);
    expect(consent.headers.get('x-lantern-oauth-diagnostic')).toBeNull();
    const html = await consent.text();
    expect(html).toContain('Approve Lantern Keeper access');
    const cookie = consent.headers.get('set-cookie')!.split(';')[0];
    const handle = decodeURIComponent(html.match(/name="handle" value="([^"]+)"/)![1]);
    const approval = await on(mf, authorizePath, form({ handle, owner }, { Cookie: cookie, Origin: origin }));
    expect(approval.status).toBe(303);
    const location = new URL(approval.headers.get('location')!);
    expect(location.origin + location.pathname).toBe(redirect);
    expect(location.searchParams.get('state')).toBe('chatgpt-connector-state');
    const code = location.searchParams.get('code')!;
    const exchange = await on(mf, tokenPath, form({
      grant_type: 'authorization_code', client_id: clientId, redirect_uri: redirect,
      code, code_verifier: verifier, resource,
    }));
    expect(exchange.status).toBe(200);
    const tokens = await exchange.json() as { access_token: string; refresh_token: string; scope: string; expires_in: number; token_type: string };
    expect(tokens.scope).toBe('lantern:read');
    expect(tokens.token_type.toLowerCase()).toBe('bearer');
    expect(tokens.expires_in).toBeGreaterThan(0);
    expect(tokens.refresh_token).toBeTruthy();
    // The fresh grant immediately serves reads.
    expect(await toolNames(mf, tokens.access_token)).toEqual(expect.arrayContaining(['lantern_status', 'lantern_search']));
    const status = await callTool(mf, tokens.access_token, 'lantern_status');
    expect(status.status).toBe(200);
    expect(JSON.stringify(await status.json())).toContain('synthetic:lantern_status');
  } finally {
    await mf.dispose();
  }
});

// ------------------------------------- 2. invalid authorization requests

it('rejects invalid callback, resource, PKCE and scope requests with typed diagnostics', async () => {
  const mf = await startAt('now');
  try {
    const clientId = await register(mf);
    const { challenge } = pkce();
    const base = {
      response_type: 'code', client_id: clientId, redirect_uri: redirect, scope: 'lantern:read',
      state: 's', code_challenge: challenge, code_challenge_method: 'S256', resource,
    };
    // Typed diagnostics are defence in depth: in a single-resource config the
    // library may refuse before the gateway's own checks run. The contract
    // under test is "400, no authorization code, one named cause"; which
    // cause was actually named is recorded as evidence, not assumed.
    const seen: string[] = [];
    const expectRefused = async (override: Record<string, string>, expected: string | string[] | null) => {
      const response = await on(mf, authorizeUrl({ ...base, ...override }));
      expect(response.status, 'must refuse ' + JSON.stringify(override)).toBe(400);
      const text = await response.text();
      expect(text, 'no authorization code may leak').not.toContain('code=');
      const diagnostic = response.headers.get('x-lantern-oauth-diagnostic');
      seen.push(JSON.stringify(override) + ' -> ' + (diagnostic ?? 'none'));
      if (expected !== null) {
        expect(response.headers.get('content-type')).toContain('text/plain');
        const accepted = Array.isArray(expected) ? expected : [expected];
        expect(accepted, 'named cause for ' + JSON.stringify(override)).toContain(diagnostic);
      }
    };
    // Callback the gateway never approves (unregistered here, so the
    // library's own client-record check refuses it first).
    await expectRefused({ redirect_uri: 'https://attacker.example/callback' },
      ['connector_redirect_not_approved', 'authorization_request_invalid_or_expired']);
    // Resource that is not the served MCP endpoint.
    await expectRefused({ resource: origin + '/mcp' },
      ['connector_resource_mismatch', 'authorization_request_invalid_or_expired']);
    await expectRefused({ resource: 'https://other.example/mcp/chatgpt' },
      ['connector_resource_mismatch', 'authorization_request_invalid_or_expired']);
    // PKCE downgrade to plain, and no PKCE at all.
    await expectRefused({ code_challenge_method: 'plain' },
      ['pkce_s256_required', 'authorization_request_invalid_or_expired']);
    await expectRefused({ code_challenge_method: '', code_challenge: '' },
      ['pkce_s256_required', 'authorization_request_invalid_or_expired']);
    // Scope not currently served by this gateway.
    await expectRefused({ scope: 'lantern:read-and-remember' }, 'connector_scope_mismatch');
    await expectRefused({ scope: 'lantern:read lantern:read-and-remember' }, 'connector_scope_mismatch');
    await expectRefused({ scope: 'admin' }, 'connector_scope_mismatch');
    await expectRefused({ response_type: 'token' }, null);
    // Unknown client registration.
    await expectRefused({ client_id: 'not-a-registered-client' }, 'authorization_request_invalid_or_expired');
    // A callback removed from configuration while its client record remains
    // (the stale-connector case): the gateway's own check must name it.
    const seed = await snapshot(mf);
    const unapproved = await startAt('now', { redirects: 'https://example.org/other' }, seed);
    try {
      const stale = await on(unapproved, authorizeUrl(base));
      expect(stale.status).toBe(400);
      expect(stale.headers.get('x-lantern-oauth-diagnostic')).toBe('connector_redirect_not_approved');
      expect(await stale.text()).toContain('connector_redirect_not_approved');
    } finally {
      await unapproved.dispose();
    }
    // Evidence: the exact cause named for every refused request.
    console.info('LK-AUTH-003 refused-request diagnostics: ' + seen.join(' | '));
  } finally {
    await mf.dispose();
  }
});

// ---------------------------------------- 3. idle durability (real time travel)

it('refreshes a grant after 80 simulated idle days and refuses the stale access token', async () => {
  const mf = await startAt('now');
  const minted = await mint(mf);
  const store = await snapshot(mf);
  await mf.dispose();
  // Nothing about the durable grant may encode an absolute lifetime.
  const grantRecord = store.find((entry) => entry.name === 'grant:lantern-chat:' + minted.grantId)!;
  expect(grantRecord, 'grant record exists').toBeDefined();
  expect((JSON.parse(grantRecord.value) as { expiresAt?: number }).expiresAt).toBeUndefined();
  expect(grantRecord.expiration).toBeNull();

  const later = await startAt('idle80', {}, store);
  try {
    const renewed = await refresh(later, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(renewed.status, 'refresh after 80 idle days').toBe(200);
    const tokens = await renewed.json() as { access_token: string; refresh_token: string; scope: string };
    expect(tokens.scope).toBe('lantern:read');
    // The old access token really is expired: the clock shift is effective,
    // so the refresh success is not an artefact of an untravelled clock.
    const stale = await callTool(later, minted.accessToken, 'lantern_status');
    expect(stale.status).toBe(401);
    expect(stale.headers.get('www-authenticate')).toContain('resource_metadata=');
    // The successor works.
    const live = await callTool(later, tokens.access_token, 'lantern_status');
    expect(live.status).toBe(200);
    // A second 80-day idle interval after rotation is still fine.
    const storeLater = await snapshot(later);
    await later.dispose();
    const muchLater = await startAt('idle80', {}, storeLater);
    try {
      const again = await refresh(muchLater, { client_id: minted.clientId, refresh_token: tokens.refresh_token });
      expect(again.status, 'refresh after a further 80 idle days').toBe(200);
    } finally {
      await muchLater.dispose();
    }
  } finally {
    await later.dispose();
  }
});

it('keeps client registrations durable alongside the grant', async () => {
  const mf = await startAt('now');
  const minted = await mint(mf);
  const store = await snapshot(mf);
  await mf.dispose();
  // Before the LK-AUTH-003 review fix the provider stamped dynamically
  // registered clients with its 90-day default (2160 h) and the namespace
  // deleted them, so a connector idle past 90 days failed with invalid_client
  // even though the grant was permanent. Now neither the record field nor the
  // KV TTL may be present.
  const clientKey = 'client:' + minted.clientId;
  const client = store.find((entry) => entry.name === clientKey)!;
  expect(client, 'client registration record exists').toBeDefined();
  expect(client.expiration, 'client registration KV key has no TTL').toBeNull();
  expect((JSON.parse(client.value) as { registrationExpiresAt?: number }).registrationExpiresAt)
    .toBeUndefined();
  // And a token exchange renews nothing because there is nothing to renew.
  const later = await startAt('idle92', {}, store);
  try {
    const renewed = await refresh(later, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(renewed.status).toBe(200);
    const kv = await later.getKVNamespace('OAUTH_KV');
    expect((await kv.get(clientKey, 'json') as Record<string, unknown>)['registrationExpiresAt'])
      .toBeUndefined();
  } finally {
    await later.dispose();
  }
});

it('LK-AUTH-003 GAP: a connector idle for 92 days can still refresh without re-registration', async () => {
  // Requirement: valid grants AND client registrations survive inactivity.
  // Observed on 9c6f6dc: the grant survives, the client registration does
  // not, and refresh fails with invalid_client (see the characterisation
  // test above). This test is the red acceptance case; it goes green only
  // when the client lifetime is brought in line with the grant.
  const mf = await startAt('now');
  const minted = await mint(mf);
  const store = await snapshot(mf);
  await mf.dispose();
  const later = await startAt('idle92', {}, store);
  try {
    const renewed = await refresh(later, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(renewed.status, 'refresh after 92 idle days').toBe(200);
  } finally {
    await later.dispose();
  }
});
// ------------------------------------------- 4. deploy / rollback continuity

it('keeps existing grants working across a deploy and a rollback', async () => {
  const mf = await startAt('now');
  const minted = await mint(mf);
  const store = await snapshot(mf);
  await mf.dispose();

  // Deploy: same KV, same repaired script.
  const deployed = await startAt('now', {}, store);
  let deployedTokens: { access_token: string; refresh_token: string } = { access_token: '', refresh_token: minted.refreshToken };
  let deployedStore: KVEntry[] = store;
  try {
    const renewed = await refresh(deployed, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(renewed.status, 'refresh after deploy').toBe(200);
    deployedTokens = await renewed.json() as { access_token: string; refresh_token: string };
    expect((await callTool(deployed, deployedTokens.access_token, 'lantern_status')).status).toBe(200);
    // The rollback inherits the KV as the deploy left it, not the pre-deploy copy.
    deployedStore = await snapshot(deployed);
  } finally {
    await deployed.dispose();
  }

  // Rollback: the KV as the deploy left it, on the previous worker version.
  // The pre-fix code does not understand an absent expiresAt, but it must
  // still honour the standing grant rather than force a re-login.
  const rolledBack = await startAt('now', {}, deployedStore, 'base-0');
  try {
    const renewed = await refresh(rolledBack, { client_id: minted.clientId, refresh_token: deployedTokens.refresh_token });
    expect(renewed.status, 'refresh after rollback').toBe(200);
    const tokens = await renewed.json() as { access_token: string };
    expect((await callTool(rolledBack, tokens.access_token, 'lantern_status')).status).toBe(200);
  } finally {
    await rolledBack.dispose();
  }

  // Upgrade direction: a grant already stamped by the OLD code keeps its
  // absolute expiry. This is a known residual, not a pass: the repair
  // protects new grants, it does not resurrect an expiring one, and it is
  // exactly the state the live production grant is in.
  const legacy = await startAt('now', {}, undefined, 'base-0');
  try {
    const old = await mint(legacy);
    const oldStore = await snapshot(legacy);
    const stamped = oldStore.find((entry) => entry.name.startsWith('grant:'))!;
    const parsed = JSON.parse(stamped.value) as { expiresAt?: number };
    expect(parsed.expiresAt, 'pre-fix grants are stamped with an absolute expiry').toBeDefined();
    const remainingDays = (stamped.expiration! - Math.floor(Date.now() / 1000)) / DAY;
    expect(remainingDays).toBeGreaterThan(6.9);
    expect(remainingDays).toBeLessThan(7.1);
    // Past the stamped expiry the namespace has dropped the record; the
    // deletion is modelled explicitly so the refusal is not masked by the
    // client registration also being gone.
    const inherited = await startAt('now', {}, oldStore);
    try {
      const kv = await inherited.getKVNamespace('OAUTH_KV');
      await kv.delete(stamped.name);
      const refused = await refresh(inherited, { client_id: old.clientId, refresh_token: old.refreshToken });
      expect(refused.status, 'an already-expired legacy grant cannot be revived').toBe(400);
      expect(await refused.json()).toMatchObject({ error: 'invalid_grant' });
    } finally {
      await inherited.dispose();
    }
  } finally {
    await legacy.dispose();
  }
});
// --------------------------------------------------- 5. concurrent refresh

it('serialises concurrent refreshes onto at most one successor', async () => {
  const mf = await startAt('now');
  try {
    const minted = await mint(mf);
    const results = await Promise.all(Array.from({ length: 6 }, () =>
      refresh(mf, { client_id: minted.clientId, refresh_token: minted.refreshToken })));
    const statuses = results.map((result) => result.status);
    console.info('LK-AUTH-003 concurrency statuses: ' + JSON.stringify(statuses) + ' bodies=' +
      JSON.stringify(await Promise.all(results.map(async (result) => ({
        status: result.status,
        error: result.status === 200 ? null : (await result.clone().json() as { error?: string }).error,
      })))));
    // No 5xx and no ambiguous success: every outcome is either the one
    // rotated successor or a clean invalid_grant refusal.
    expect(statuses.every((status) => status === 200 || status === 400)).toBe(true);
    const successes = (await Promise.all(results.filter((result) => result.status === 200)
      .map((result) => result.json() as Promise<{ refresh_token: string }>))).map((body) => body.refresh_token);
    expect(successes.length).toBeGreaterThanOrEqual(1);
    expect(new Set(successes).size, 'exactly one successor token family').toBe(1);
    const recipients = await Promise.all(results.filter((result) => result.status === 400)
      .map((result) => result.json() as Promise<{ error: string }>));
    expect(recipients.every((body) => body.error === 'invalid_grant')).toBe(true);
    // The surviving successor is a usable chain.
    const survivor = await refresh(mf, { client_id: minted.clientId, refresh_token: successes[0] });
    expect(survivor.status).toBe(200);
    const next = await survivor.json() as { access_token: string };
    expect((await callTool(mf, next.access_token, 'lantern_status')).status).toBe(200);
  } finally {
    await mf.dispose();
  }
});

// ------------------------------------------------- 6. lost response replay

it('replays a lost refresh response and refuses reuse after the replay window', async () => {
  const mf = await startAt('now');
  const minted = await mint(mf);
  let store: KVEntry[] = [];
  try {
    const first = await refresh(mf, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(first.status).toBe(200);
    const successor = await first.json() as { access_token: string; refresh_token: string };
    // The client never saw that response and retries the identical request.
    const replay = await refresh(mf, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(replay.status, 'identical retry inside the window').toBe(200);
    const replayed = await replay.json() as { refresh_token: string };
    expect(replayed.refresh_token).toBe(successor.refresh_token);
    store = await snapshot(mf);
  } finally {
    await mf.dispose();
  }
  // Beyond the two-minute window the rotated-out token is a reuse, and the
  // grant must not be resurrected by the retry record still being present.
  const later = await startAt('idle92', {}, store);
  try {
    const reuse = await refresh(later, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(reuse.status).toBe(400);
    expect(await reuse.json()).toMatchObject({ error: 'invalid_grant' });
  } finally {
    await later.dispose();
  }
});

// ------------------------------------------------------ 7. explicit revocation

it('revokes immediately on grant deletion and on callback removal', async () => {
  const mf = await startAt('now');
  const minted = await mint(mf);
  const store = await snapshot(mf);
  try {
    const kv = await mf.getKVNamespace('OAUTH_KV');
    await kv.delete('grant:lantern-chat:' + minted.grantId);
    // Access token is dead at once, with a discovery pointer.
    const denied = await callTool(mf, minted.accessToken, 'lantern_status');
    expect(denied.status).toBe(401);
    expect(denied.headers.get('www-authenticate')).toContain('resource_metadata=');
    // Refresh cannot resurrect the grant.
    const refreshAfterDelete = await refresh(mf, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(refreshAfterDelete.status).toBe(400);
    expect(await refreshAfterDelete.json()).toMatchObject({ error: 'invalid_grant' });
  } finally {
    await mf.dispose();
  }
  // Configuration-level revocation: removing the approved callback from a
  // deployment kills the standing grant even though KV still holds it.
  const noRedirect = await startAt('now', { redirects: 'https://example.org/other' }, store);
  try {
    const refused = await refresh(noRedirect, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(refused.status).toBe(400);
    expect(await refused.json()).toMatchObject({ error: 'invalid_grant' });
  } finally {
    await noRedirect.dispose();
  }
});

// --------------------------------------------------------- 8. scope isolation

it('never widens a read-only grant when the gateway gains remember capability', async () => {
  // Grant consented while the gateway was read-only.
  const mf = await startAt('now', { credential: writeCredential });
  const minted = await mint(mf);
  expect(minted.scope).toBe('lantern:read');
  const store = await snapshot(mf);
  await mf.dispose();

  const flipped = await startAt('now', { credential: writeCredential, remember: true }, store);
  try {
    const renewed = await refresh(flipped, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(renewed.status).toBe(200);
    const tokens = await renewed.json() as { access_token: string; scope: string };
    expect(tokens.scope, 'refresh keeps the granted scope').toBe('lantern:read');
    expect(await toolNames(flipped, tokens.access_token)).not.toContain('lantern_remember');
    const before = upstreamCalls.length;
    const denied = await callTool(flipped, tokens.access_token, 'lantern_remember', { scope: { project: 'workshop' }, note: 'isolation' });
    expect((await denied.json() as { error?: { code: number } }).error?.code).toBe(-32601);
    expect(upstreamCalls.length, 'upstream never contacted').toBe(before);
    // Privilege escalation by refresh is refused.
    const widened = await refresh(flipped, {
      client_id: minted.clientId, refresh_token: minted.refreshToken, scope: 'lantern:read-and-remember',
    });
    expect(widened.status).toBe(400);
    expect(['invalid_grant', 'invalid_scope']).toContain((await widened.json() as { error: string }).error);
    // Brand-new consent under the current name is the only way in.
    const fresh = await mint(flipped, 'lantern:read-and-remember');
    expect(await toolNames(flipped, fresh.accessToken)).toContain('lantern_remember');
    const saved = await callTool(flipped, fresh.accessToken, 'lantern_remember', { scope: { project: 'workshop' }, note: 'ok' });
    expect(JSON.stringify(await saved.json())).toContain('synthetic:lantern_remember');
  } finally {
    await flipped.dispose();
  }
});

it('denies remember on a read-and-remember grant when the gateway disables capture', async () => {
  const mf = await startAt('now', { credential: writeCredential, remember: true });
  const minted = await mint(mf, 'lantern:read-and-remember');
  const store = await snapshot(mf);
  await mf.dispose();
  // Rollback of the feature flag: the grant keeps its scope, but the
  // capability gate is the deployment's, so remember must be denied.
  const disabled = await startAt('now', { credential: writeCredential }, store);
  try {
    const renewed = await refresh(disabled, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    if (renewed.status !== 200) {
      console.info('LK-AUTH-003 disable-capture refresh: status=' + renewed.status +
        ' body=' + (await renewed.clone().text()).slice(0, 200));
    }
    expect(renewed.status).toBe(200);
    const tokens = await renewed.json() as { access_token: string };
    expect(await toolNames(disabled, tokens.access_token)).not.toContain('lantern_remember');
    const before = upstreamCalls.length;
    const denied = await callTool(disabled, tokens.access_token, 'lantern_remember', { scope: { project: 'workshop' }, note: 'x' });
    expect((await denied.json() as { error?: { code: number } }).error?.code).toBe(-32601);
    expect(upstreamCalls.length).toBe(before);
    // Reads still work.
    expect(await toolNames(disabled, tokens.access_token)).toContain('lantern_status');
  } finally {
    await disabled.dispose();
  }
});

// ------------------------------- 9. migration of still-valid records (draft)

// A migration is an operator action on the namespace, not worker code:
// rewrite a stamped record without its expiry field and re-put it without a
// KV TTL. These tests pin the protocol's safety properties. KV has no
// compare-and-set, so the read-then-write window is NOT atomic; that is
// reported as a residual risk rather than asserted away.
interface MigrationResult { rewritten: string[]; untouched: string[] }

const migrateDurability = async (mf: Miniflare): Promise<MigrationResult> => {
  const kv = await mf.getKVNamespace('OAUTH_KV');
  const rewritten: string[] = [];
  const untouched: string[] = [];
  let cursor: string | undefined;
  for (;;) {
    const page = await kv.list({ cursor });
    for (const key of page.keys) {
      const record = await kv.get(key.name, 'json') as Record<string, unknown> | null;
      if (key.name.startsWith('grant:')) {
        // An absent record means revoked or already expired: never recreate it.
        if (!record || typeof record['expiresAt'] !== 'number') { untouched.push(key.name); continue; }
        delete record['expiresAt'];
        await kv.put(key.name, JSON.stringify(record));
        rewritten.push(key.name);
      } else if (key.name.startsWith('client:')) {
        if (!record || typeof record['registrationExpiresAt'] !== 'number') { untouched.push(key.name); continue; }
        delete record['registrationExpiresAt'];
        await kv.put(key.name, JSON.stringify(record));
        rewritten.push(key.name);
      } else {
        untouched.push(key.name);
      }
    }
    if (page.list_complete) break;
    cursor = page.cursor;
  }
  return { rewritten, untouched };
};

it('migrates a still-valid stamped grant and client without changing anything else', async () => {
  const legacy = await startAt('now', {}, undefined, 'base-0');
  const old = await mint(legacy);
  const store = await snapshot(legacy);
  await legacy.dispose();
  const grantKey = 'grant:lantern-chat:' + old.grantId;
  const clientKey = 'client:' + old.clientId;
  const grantBefore = JSON.parse(store.find((entry) => entry.name === grantKey)!.value) as Record<string, unknown>;
  const clientBefore = JSON.parse(store.find((entry) => entry.name === clientKey)!.value) as Record<string, unknown>;
  expect(typeof grantBefore['expiresAt']).toBe('number');
  expect(typeof clientBefore['registrationExpiresAt']).toBe('number');

  const target = await startAt('now', {}, store);
  let migratedStore: KVEntry[] = [];
  try {
    const migrated = await migrateDurability(target);
    expect(migrated.rewritten).toEqual(expect.arrayContaining([grantKey, clientKey]));
    migratedStore = await snapshot(target);
  } finally {
    await target.dispose();
  }

  const grantAfterEntry = migratedStore.find((entry) => entry.name === grantKey)!;
  const clientAfterEntry = migratedStore.find((entry) => entry.name === clientKey)!;
  const grantAfter = JSON.parse(grantAfterEntry.value) as Record<string, unknown>;
  const clientAfter = JSON.parse(clientAfterEntry.value) as Record<string, unknown>;
  const grantRest = { ...grantBefore };
  delete grantRest['expiresAt'];
  const clientRest = { ...clientBefore };
  delete clientRest['registrationExpiresAt'];
  // Only the expiry fields are gone: identity, scope and consent are unchanged.
  expect(grantAfterEntry.expiration).toBeNull();
  expect(clientAfterEntry.expiration).toBeNull();
  expect(grantAfter['expiresAt']).toBeUndefined();
  expect(clientAfter['registrationExpiresAt']).toBeUndefined();
  expect(grantAfter).toEqual(grantRest);
  expect(clientAfter).toEqual(clientRest);
  expect(grantAfter['scope']).toEqual(grantBefore['scope']);

  // The migrated records then survive 80 idle days with the original scope
  // and the original (read-only) capability.
  const later = await startAt('idle80', {}, migratedStore);
  try {
    const renewed = await refresh(later, { client_id: old.clientId, refresh_token: old.refreshToken });
    expect(renewed.status).toBe(200);
    const tokens = await renewed.json() as { access_token: string; scope: string };
    expect(tokens.scope).toBe('lantern:read');
    expect(await toolNames(later, tokens.access_token)).not.toContain('lantern_remember');
  } finally {
    await later.dispose();
  }
});

it('leaves already-stamped client records on their original 90-day schedule', async () => {
  // Consequence of clientRegistrationTTL: undefined. renewClientRegistration-
  // IfDue returns early when the TTL is unset (oauth-provider.js), and
  // putRegisteredClient only runs at registration, so a client record created
  // BEFORE the repair keeps its registrationExpiresAt and its KV TTL and will
  // still be deleted on its original schedule. The repair makes new
  // registrations permanent; it does not heal existing ones.
  const legacy = await startAt('now', {}, undefined, 'base-0');
  const old = await mint(legacy);
  const store = await snapshot(legacy);
  await legacy.dispose();
  const candidate = await startAt('now', {}, store);
  try {
    const renewed = await refresh(candidate, { client_id: old.clientId, refresh_token: old.refreshToken });
    expect(renewed.status).toBe(200);
    const clientKey = 'client:' + old.clientId;
    const kv = await candidate.getKVNamespace('OAUTH_KV');
    const record = await kv.get(clientKey, 'json') as Record<string, unknown>;
    const listed = (await kv.list({ prefix: clientKey })).keys;
    expect(record['registrationExpiresAt'], 'old stamp survives the repair').toBeDefined();
    expect(listed[0].expiration ?? null, 'old KV TTL survives the repair').not.toBeNull();
  } finally {
    await candidate.dispose();
  }
});

it('keeps a migrated grant durable under the pre-repair code', async () => {
  // Ordering evidence: the old worker's refresh path only ever *reads*
  // expiresAt (and only updates it from refreshTokenIdleTTL, which is unset),
  // so a migration performed BEFORE the repaired code is served is not
  // undone by a refresh. Trade-off to state honestly: the old code's
  // lost-response dedup requires expiresAt, so a migrated grant loses retry
  // replay until the repaired code is deployed — migrate after the deploy if
  // that window matters.
  const legacy = await startAt('now', {}, undefined, 'base-0');
  const old = await mint(legacy);
  const store = await snapshot(legacy);
  await legacy.dispose();
  const grantKey = 'grant:lantern-chat:' + old.grantId;
  const target = await startAt('now', {}, store, 'base-0');
  try {
    await migrateDurability(target);
    const kv = await target.getKVNamespace('OAUTH_KV');
    expect((await kv.get(grantKey, 'json') as Record<string, unknown>)['expiresAt']).toBeUndefined();
    const renewed = await refresh(target, { client_id: old.clientId, refresh_token: old.refreshToken });
    expect(renewed.status).toBe(200);
    // Not re-stamped by the old worker: the migrated record stays permanent.
    expect((await kv.get(grantKey, 'json') as Record<string, unknown>)['expiresAt']).toBeUndefined();
    const listed = (await kv.list({ prefix: grantKey })).keys;
    expect(listed[0].expiration ?? null).toBeNull();
  } finally {
    await target.dispose();
  }
});

it('never resurrects an expired or revoked grant during migration', async () => {
  const legacy = await startAt('now', {}, undefined, 'base-0');
  const old = await mint(legacy);
  const store = await snapshot(legacy);
  await legacy.dispose();
  const grantKey = 'grant:lantern-chat:' + old.grantId;

  // Expired: the namespace already dropped the record (modelled by deleting
  // it); migration must not recreate it.
  const expired = await startAt('now', {}, store);
  let expiredStore: KVEntry[] = [];
  try {
    const kv = await expired.getKVNamespace('OAUTH_KV');
    await kv.delete(grantKey);
    const result = await migrateDurability(expired);
    expect(result.rewritten).not.toContain(grantKey);
    expiredStore = await snapshot(expired);
    expect(expiredStore.some((entry) => entry.name === grantKey)).toBe(false);
  } finally {
    await expired.dispose();
  }
  const afterExpiry = await startAt('now', {}, expiredStore);
  try {
    const refused = await refresh(afterExpiry, { client_id: old.clientId, refresh_token: old.refreshToken });
    expect(refused.status).toBe(400);
    expect(await refused.json()).toMatchObject({ error: 'invalid_grant' });
  } finally {
    await afterExpiry.dispose();
  }

  // Revoked: same for an explicitly deleted grant.
  const revoked = await startAt('now', {}, store);
  try {
    const kv = await revoked.getKVNamespace('OAUTH_KV');
    await kv.delete(grantKey);
    await migrateDurability(revoked);
    const tokens = await callTool(revoked, old.accessToken, 'lantern_status');
    expect(tokens.status).toBe(401);
    expect((await refresh(revoked, { client_id: old.clientId, refresh_token: old.refreshToken })).status).toBe(400);
  } finally {
    await revoked.dispose();
  }
});

// ------------------------- 10. gate-4 reconnection scope (LK-AUTH-001)

// A connector manifest minted before remember mode keeps asking for the
// historic read-only name, and refusing it broke legitimate reconnection.
// Accepting it must not become a widening path: the grant keeps exactly the
// name that was requested, shown and approved.
it('accepts the historic read-only scope for reconnection without widening the grant', async () => {
  const mf = await startAt('now', { remember: true, credential: writeCredential });
  try {
    // Full flow with the historic name against a remember-enabled gateway.
    const minted = await mint(mf, 'lantern:read');
    expect(minted.scope, 'grant keeps the requested read-only scope').toBe('lantern:read');
    expect(await toolNames(mf, minted.accessToken)).not.toContain('lantern_remember');
    const before = upstreamCalls.length;
    const denied = await callTool(mf, minted.accessToken, 'lantern_remember', { scope: { project: 'workshop' }, note: 'x' });
    expect((await denied.json() as { error?: { code: number } }).error?.code).toBe(-32601);
    expect(upstreamCalls.length, 'upstream never contacted for a remember call').toBe(before);
    // Reads still serve, and refresh keeps the read-only scope.
    expect((await callTool(mf, minted.accessToken, 'lantern_search', { scope: { project: 'workshop' }, query: 'q' })).status).toBe(200);
    const renewed = await refresh(mf, { client_id: minted.clientId, refresh_token: minted.refreshToken });
    expect(renewed.status).toBe(200);
    expect((await renewed.json() as { scope: string }).scope).toBe('lantern:read');

    // The consent page must not promise remember to a read-only request.
    const clientId = await register(mf);
    const { challenge } = pkce();
    const readConsent = await on(mf, authorizeUrl({
      client_id: clientId, redirect_uri: redirect, response_type: 'code', scope: 'lantern:read',
      resource, state: 's', code_challenge_method: 'S256', code_challenge: challenge,
    }));
    expect(readConsent.status).toBe(200);
    const readHtml = await readConsent.text();
    expect(readHtml).toContain('read-only memory access');
    expect(readHtml).not.toContain('read and save memories');

    // A remember request is still described as such.
    const rememberConsent = await on(mf, authorizeUrl({
      client_id: clientId, redirect_uri: redirect, response_type: 'code', scope: 'lantern:read-and-remember',
      resource, state: 's', code_challenge_method: 'S256', code_challenge: challenge,
    }));
    expect(rememberConsent.status).toBe(200);
    expect(await rememberConsent.text()).toContain('read and save memories');

    // Unknown scopes stay refused even with remember enabled.
    const garbage = await on(mf, authorizeUrl({
      client_id: clientId, redirect_uri: redirect, response_type: 'code', scope: 'admin',
      resource, state: 's', code_challenge_method: 'S256', code_challenge: challenge,
    }));
    expect(garbage.status).toBe(400);
    expect(garbage.headers.get('x-lantern-oauth-diagnostic')).toBe('connector_scope_mismatch');
  } finally {
    await mf.dispose();
  }
});

it('refuses a mixed scope request instead of granting the union', async () => {
  // The advertised scopes_supported is a single name. A request carrying both
  // names must be refused rather than silently approved as a union grant,
  // otherwise one authorize request yields a grant broader than the metadata
  // says is available.
  const mf = await startAt('now', { remember: true, credential: writeCredential });
  try {
    const clientId = await register(mf);
    const { verifier, challenge } = pkce();
    const mixed = await on(mf, authorizeUrl({
      client_id: clientId, redirect_uri: redirect, response_type: 'code',
      scope: 'lantern:read lantern:read-and-remember',
      resource, state: 's', code_challenge_method: 'S256', code_challenge: challenge,
    }));
    // Observe the consequence before asserting, so the finding is
    // characterised precisely rather than merely red.
    let grantedScope: string | null = null;
    let rememberAvailable: boolean | null = null;
    if (mixed.status === 200) {
      const html = await mixed.text();
      const cookie = mixed.headers.get('set-cookie')!.split(';')[0];
      const handle = decodeURIComponent(html.match(/name="handle" value="([^"]+)"/)![1]);
      const approval = await on(mf, authorizePath, form({ handle, owner }, { Cookie: cookie, Origin: origin }));
      if (approval.status === 303) {
        const code = new URL(approval.headers.get('location')!).searchParams.get('code')!;
        const exchange = await on(mf, tokenPath, form({
          grant_type: 'authorization_code', client_id: clientId, redirect_uri: redirect,
          code, code_verifier: verifier, resource,
        }));
        if (exchange.status === 200) {
          const tokens = await exchange.json() as { access_token: string; scope: string };
          grantedScope = tokens.scope;
          rememberAvailable = (await toolNames(mf, tokens.access_token)).includes('lantern_remember');
        }
      }
    }
    console.info('LK-AUTH-003 mixed-scope observation: authorize=' + mixed.status +
      ' grantedScope=' + JSON.stringify(grantedScope) + ' rememberAvailable=' + rememberAvailable);
    expect(mixed.status, 'mixed scope request must be refused').toBe(400);
    expect(mixed.headers.get('x-lantern-oauth-diagnostic')).toBe('connector_scope_mismatch');
  } finally {
    await mf.dispose();
  }
});
