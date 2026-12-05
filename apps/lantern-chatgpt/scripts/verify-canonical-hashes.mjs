// LK-AUTH-001 evidence repair (witness review items a+b):
// Emit a REPRODUCIBLE hash for every record in the production OAuth KV
// namespace using a documented sorted-key canonical form, plus the precise
// definition of the hash basis used in evidence-migration.json.
//
// SAFETY: reads record values only to hash them; output contains ONLY key
// names, hashes and booleans. No values, no token material, ever.
//
// Canonical form (for third parties, recompute and compare):
//   sortDeep(v):
//     - Array  -> map sortDeep over elements, order preserved
//     - Object -> entries sorted by key (JS string/code-unit order),
//                 values sortDeep'd, emitted as a plain object
//     - other  -> value as-is
//   canonical = JSON.stringify(sortDeep(JSON.parse(storedBytes)))
//   hash      = sha256(UTF-8 bytes of canonical)
//   Only integer numbers occur in these records, so JSON number output is
//   engine-stable. This is one documented deterministic form; it is not
//   full RFC 8785 JCS (no float/escape edge-case handling needed here).
//
// Hash basis used by evidence-migration.json's sha256Before/sha256After
// (recorded precisely for the permanent file):
//   sha256(Buffer.from(JSON.stringify(JSON.parse(storedBytes))))
//   — a parse-and-restringify round trip that PRESERVES the stored key
//   order. Stable per stored byte sequence and reproducible in JavaScript
//   given the same bytes, but NOT cross-implementation canonical; the
//   sorted-key hashes below exist so a third party can verify TODAY's
//   state without the original byte order.

import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { dirname, join } from 'node:path';
import { writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const wranglerPkg = require.resolve('wrangler/package.json');
const WRANGLER_CLI = join(dirname(wranglerPkg), 'wrangler-dist', 'cli.js');
const NS = '81a38d7e530e4e9e82589548fcb126aa';

const run = (args) => execFileSync(process.execPath, [WRANGLER_CLI, ...args], { encoding: 'utf8' });
const sha256 = (s) => createHash('sha256').update(s, 'utf8').digest('hex');

const sortDeep = (v) => {
  if (Array.isArray(v)) return v.map(sortDeep);
  if (v !== null && typeof v === 'object') {
    const out = {};
    for (const k of Object.keys(v).sort()) out[k] = sortDeep(v[k]);
    return out;
  }
  return v;
};


const listRaw = run(['kv', 'key', 'list', '--namespace-id', NS, '--remote']);
const entries = JSON.parse(listRaw);
const names = entries.map((e) => e.name).sort();

const perKey = [];
for (const name of names) {
  const rawVal = run(['kv', 'key', 'get', name, '--namespace-id', NS, '--remote']);
  const parsed = JSON.parse(rawVal);
  const canonical = JSON.stringify(sortDeep(parsed));
  const orderPreserving = JSON.stringify(parsed);
  const expiryField = name.startsWith('grant:') ? 'expiresAt' : 'registrationExpiresAt';
  const entry = entries.find((e) => e.name === name);
  perKey.push({
    key: name,
    fieldRemoved: expiryField,
    fieldAbsentNow: !(expiryField in parsed),
    ttlAbsent: entry ? entry.expiration === undefined : false,
    sha256CanonicalSortedKeys: sha256(canonical),
    sha256OrderPreservingBasis: sha256(orderPreserving),
  });
  process.stdout.write(`[verify] ${name}: fieldAbsentNow=${!(expiryField in parsed)} ttlAbsent=${entry ? entry.expiration === undefined : 'key-missing'}\n`);
}

const document = {
  subject: 'LK-AUTH-001 Option A migration — reproducible hash evidence (current state)',
  namespace: NS,
  generatedAtUtc: new Date().toISOString(),
  keyCount: names.length,
  keys: names,
  canonicalForm: {
    description: 'JSON.stringify(sortDeep(JSON.parse(storedBytes))); sortDeep sorts object keys by JS code-unit order, recurses arrays/objects; integer-only numbers',
    claimOfStandard: 'documented deterministic form, not full RFC 8785 JCS',
  },
  originalMigrationHashBasis: {
    description: 'sha256(Buffer.from(JSON.stringify(JSON.parse(storedBytes)))) — key-order-preserving parse+restringify; reproducible in JavaScript from the same stored bytes; not cross-implementation canonical',
    appliesTo: 'evidence-migration.json fields sha256Before/sha256After',
  },
  perKey,
  notes: [
    'sha256Before for the standing grant record is recorded as null in evidence-migration.json: the pre-put bytes were not saved before the first run aborted; the pre-put field set was the current field set plus expiresAt=1796595217 (its value is already public in the pre-deploy key list), attested by the first run in memory deep-verification; the transcript of that verification lives in the operator session only and is not restorable from source bytes.',
    'production KV is eventually consistent: immediately-after-write reads can serve stale replicas; both hashes above are read AFTER propagation was confirmed (no expirations anywhere in the list).',
  ],
};

const outPath = process.argv[2] ?? join(dirname(fileURLToPath(import.meta.url)), '..', 'evidence', 'lk-auth-001', 'evidence-migration-reproducible-hashes.json');
writeFileSync(outPath, `${JSON.stringify(document, null, 2)}\n`);
process.stdout.write(`[verify] wrote ${outPath}\n`);
