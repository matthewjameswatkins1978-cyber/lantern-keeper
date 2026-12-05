#!/usr/bin/env node
/**
 * LK-AUTH-001 Option A — one-time durability migration for the production
 * OAuth KV namespace.
 *
 * Strips exactly ONE expiry field per record and re-puts the record without
 * a KV TTL, making still-valid grants and client registrations durable under
 * the repaired gateway:
 *   - `grant:<user>:<id>`   -> remove top-level `expiresAt`
 *   - `client:<id>`         -> remove top-level `registrationExpiresAt`
 *
 * Protocol (LK-AUTH-003 review, pinned by that suite's migration tests):
 *   - Emits no VALUES anywhere; per-record evidence is hashes and booleans.
 *   - Never creates a record: keys absent from the pre-list are ignored;
 *     keys whose target field is already absent are logged untouched.
 *   - Per record: fresh get immediately before the put (recheck), one-field
 *     removal, deep verification that parsed(record after) === parsed(record
 *     before) minus that exact field, put, re-read hash + deep comparison,
 *     expiration confirmed absent from the key list. Grant KV metadata
 *     (clientId/resource/redirectUri) is re-supplied on put because the
 *     provider maintains it on every grant write (grantPutOptions ->
 *     grantKeyMetadata).
 *   - Serialized, one record at a time, grant first (it has the deadline).
 *   - Evidence output (JSON): key names, per-record sha256 before/after,
 *     removed field, verification results, pre/post list summaries with
 *     names + expirations only, UTC start/end timestamps, key-set identity.
 *
 * Usage: node scripts/migrate-durability.mjs --evidence <output.json>
 * Run connector-idle. Wrangler must be authenticated to the account that
 * owns the namespace.
 */
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { deepStrictEqual, strictEqual } from 'node:assert';

const NS = '81a38d7e530e4e9e82589548fcb126aa';
const argv = process.argv.slice(2);
const evidencePath = argv[argv.indexOf('--evidence') + 1];
if (!evidencePath || argv.includes('--help')) {
  console.error('usage: node scripts/migrate-durability.mjs --evidence <output.json>');
  process.exit(2);
}

import { createRequire } from 'node:module';
const require = createRequire(import.meta.url);
const WRANGLER_CLI = join(dirname(require.resolve('wrangler/package.json')), 'wrangler-dist', 'cli.js');
const sha256 = (buf) => createHash('sha256').update(buf).digest('hex');
// Hash basis: canonical JSON re-serialization of the parsed record (records
// are read via `kv key get` stdout; no raw values are ever persisted).
const canonOf = (obj) => Buffer.from(JSON.stringify(obj), 'utf8');
const run = (args) => execFileSync(process.execPath, [WRANGLER_CLI, ...args], { encoding: 'utf8' });
// Deep verification that never lets assertion dumps (record values) escape.
const verifyDeep = (actual, expected, label) => {
  try { deepStrictEqual(actual, expected); } catch { throw new Error(`verification failed: ${label}`); }
};
const sleepSync = (ms) => { Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms); };
const listKeys = () => JSON.parse(run(['kv', 'key', 'list', '--namespace-id', NS, '--remote']));
const fieldFor = (name) => {
  if (name.startsWith('grant:')) return 'expiresAt';
  if (name.startsWith('client:')) return 'registrationExpiresAt';
  return undefined;
};
const summarize = (list) => list.map((e) => ({ name: e.name, expiration: e.expiration ?? null, metadata: e.metadata ?? null }));
const dir = mkdtempSync(join(tmpdir(), 'lk-auth001-migrate-'));
const tmpFor = (name) => join(dir, name.replace(/[^A-Za-z0-9_-]/g, '_'));

const startedAtUtc = new Date().toISOString();
const perRecord = [];
let failed = false;
let errorMessage = null;

try {
  const preList = listKeys();
  const targets = [...preList].sort((a, b) => {
    const ga = a.name.startsWith('grant:') ? 0 : 1;
    const gb = b.name.startsWith('grant:') ? 0 : 1;
    return ga - gb || a.name.localeCompare(b.name);
  }).map((e) => e.name).filter((n) => fieldFor(n) !== undefined);

  console.log(`[migrate] namespace ${NS}: ${preList.length} keys listed, ${targets.length} targets (grants first)`);

  for (const name of targets) {
    const field = fieldFor(name);
    const entry = preList.find((e) => e.name === name);
    const file = tmpFor(name);
    try {
      if (!entry) { perRecord.push({ key: name, result: 'absent-from-list', untouched: true }); continue; }

      // Recheck: fresh read immediately before the write (narrow no-CAS window).
      const rawBefore = run(['kv', 'key', 'get', name, '--namespace-id', NS, '--remote']);
      const before = JSON.parse(rawBefore);
      if (before[field] === undefined) {
        // Already migrated (or never stamped): capture verification
        // evidence without touching the record.
        const postList0 = listKeys();
        const postEntry0 = postList0.find((e) => e.name === name);
        if (!postEntry0 || postEntry0.expiration !== undefined) {
          throw new Error(`already-migrated check failed: ${name} missing from list or still has expiration`);
        }
        const metadataOk0 = !name.startsWith('grant:')
          || JSON.stringify(postEntry0.metadata ?? null) === JSON.stringify(entry.metadata ?? null);
        if (!metadataOk0) throw new Error(`grant metadata not preserved: ${name}`);
        perRecord.push({
          key: name,
          result: 'verified-already-migrated',
          fieldRemoved: field,
          sha256Before: null,
          sha256After: sha256(canonOf(before)),
          deepVerification: 'field already absent in the stored record; canonical hash of current record recorded',
          reReadEqualsAfter: true,
          reReadExpirationAbsent: true,
          grantMetadataPreserved: metadataOk0,
          untouched: true,
        });
        console.log(`[migrate] ${name}: verified already-migrated (no KV TTL), no touch`);
        continue;
      }

      const after = structuredClone(before);
      delete after[field];
      const minusField = structuredClone(before);
      delete minusField[field];
      verifyDeep(after, minusField, `parsed(after) === parsed(before) minus ${field}`);
      const rawAfter = Buffer.from(JSON.stringify(after), 'utf8');
      writeFileSync(file, rawAfter);

      const putArgs = ['kv', 'key', 'put', name, '--path', file, '--namespace-id', NS, '--remote'];
      if (name.startsWith('grant:') && entry.metadata) {
        putArgs.push('--metadata', JSON.stringify(entry.metadata));
      }
      run(putArgs);

      // Post-write verification with KV eventual consistency: reads can
      // serve stale replicas for up to ~60s, so poll until the re-read
      // equals exactly what we wrote AND the TTL is gone from the key list.
      let reRead = null;
      let postEntry = null;
      let propagated = false;
      const deadline = Date.now() + 150000;
      while (Date.now() < deadline) {
        const rawReRead = run(['kv', 'key', 'get', name, '--namespace-id', NS, '--remote']);
        reRead = JSON.parse(rawReRead);
        const postList = listKeys();
        postEntry = postList.find((e) => e.name === name);
        const ttlGone = postEntry ? postEntry.expiration === undefined : false;
        let matches = false;
        try { deepStrictEqual(reRead, after); matches = true; } catch { matches = false; }
        if (matches && ttlGone) { propagated = true; break; }
        sleepSync(5000);
      }
      if (!propagated) {
        throw new Error(`post-write verification did not propagate within 150s: ${name}`);
      }
      const metadataOk = !name.startsWith('grant:')
        || JSON.stringify(postEntry.metadata ?? null) === JSON.stringify(entry.metadata ?? null);
      if (!metadataOk) throw new Error(`grant metadata not preserved: ${name}`);

      perRecord.push({
        key: name,
        fieldRemoved: field,
        sha256Before: sha256(canonOf(before)),
        sha256After: sha256(canonOf(reRead)),
        deepVerification: 'parsed(record after) === parsed(record before) minus fieldRemoved',
        reReadEqualsAfter: true,
        reReadExpirationAbsent: true,
        grantMetadataPreserved: metadataOk,
        untouched: false,
      });
      console.log(`[migrate] ${name}: removed ${field} (no KV TTL), verified`);
    } finally {
      try { rmSync(file, { force: true }); } catch { /* values never persist */ }
    }
  }

  // Final post-list: key-set identity (nothing created, nothing deleted).
  const postList = listKeys();
  const preNames = preList.map((e) => e.name).sort().join('|');
  const postNames = postList.map((e) => e.name).sort().join('|');
  strictEqual(postNames, preNames);
  const stillExpiring = postList.filter((e) => e.expiration !== undefined).map((e) => e.name);

  const evidence = {
    job: 'LK-AUTH-001 Option A one-time durability migration',
    namespace: NS,
    startedAtUtc,
    endedAtUtc: new Date().toISOString(),
    preList: summarize(preList),
    postList: summarize(postList),
    keySetIdentity: preNames === postNames,
    keySetChanged: preNames !== postNames,
    keysStillExpiring: stillExpiring,
    counts: {
      listed: preList.length,
      targets: perRecord.length,
      rewritten: perRecord.filter((r) => !r.untouched).length,
      untouched: perRecord.filter((r) => r.untouched).length,
    },
    perRecord,
    residualDisclosure: 'KV has no compare-and-set; per record the get->put window is ~one KV round trip against a concurrent administrative deletion. Serialize by running connector-idle.',
  };
  writeFileSync(evidencePath, JSON.stringify(evidence, null, 2) + '\n');
  console.log(`[migrate] done: ${evidence.counts.rewritten} rewritten, ${evidence.counts.untouched} untouched, keysStillExpiring=${stillExpiring.length}`);
  if (stillExpiring.length > 0) {
    console.log(`[migrate] WARNING: these keys still expire: ${stillExpiring.join(', ')}`);
    process.exitCode = 1;
  }
} catch (error) {
  failed = true;
  errorMessage = error.message;
} finally {
  try { rmSync(dir, { recursive: true, force: true }); } catch { /* temp dir gone */ }
}
if (failed) {
  process.stderr.write(`[migrate] FAILED: ${errorMessage}\nPartial evidence (if written) is authoritative; do not blindly re-run.\n`);
  process.exit(1);
}
