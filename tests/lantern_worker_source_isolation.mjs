import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile, readdir } from "node:fs/promises";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const { Miniflare } = require("miniflare");
const { unstable_splitSqlQuery: splitSqlQuery } = require("wrangler");
const build = new URL("../apps/lighting-worker/build/", import.meta.url);
const migrations = new URL("../crates/lighting-store-d1/migrations/", import.meta.url);
const hash = (value) => createHash("sha256").update(value).digest("hex");

const alpha = "lk022-alpha";
const beta = "lk022-beta";
const token = (project) => "local-fixture-only-" + project;
const worker = new Miniflare({
    modules: true,
    modulesRules: [
        { type: "ESModule", include: ["**/*.js", "**/*.mjs"] },
        { type: "CompiledWasm", include: ["**/*.wasm"] },
    ],
    modulesRoot: fileURLToPath(build),
    scriptPath: fileURLToPath(new URL("worker/shim.mjs", build)),
    compatibilityDate: "2026-11-01",
    d1Databases: { LANTERN_DB: "lk022-local-fixture" },
    bindings: {
        LANTERN_MCP_CREDENTIALS: JSON.stringify({
            credentials: [alpha, beta].map((project) => ({
                token_sha256: hash(token(project)),
                principal: project,
                scopes: [{ project }],
                permissions: ["read"],
            })),
        }),
    },
});

async function getSource(project, sourceId) {
    const response = await worker.dispatchFetch("http://localhost/mcp", {
        method: "POST",
        headers: {
            Authorization: "Bearer " + token(project),
            "Content-Type": "application/json",
        },
        body: JSON.stringify({
            jsonrpc: "2.0",
            id: 1,
            method: "tools/call",
            params: {
                name: "lantern_get_source",
                arguments: { scope: { project }, source_id: sourceId },
            },
        }),
    });
    assert.equal(response.status, 200);
    return response.text();
}

function result(body, isError) {
    const parsed = JSON.parse(body);
    assert.equal(parsed.id, 1);
    assert.equal(parsed.result.isError, isError);
    return JSON.parse(parsed.result.content[0].text);
}

try {
    const db = await worker.getD1Database("LANTERN_DB");
    for (const name of (await readdir(migrations)).filter((name) => name.endsWith(".sql")).sort()) {
        const sql = await readFile(new URL(name, migrations), "utf8");
        await db.batch(splitSqlQuery(sql).map((statement) => db.prepare(statement)));
    }

    for (const project of [alpha, beta]) {
        const stamp = "2026-12-01T00:00:00Z";
        await db.batch([
            db.prepare("INSERT INTO source (id, kind, title, content, fingerprint, created_at) VALUES (?, 'markdown', ?, ?, ?, ?)")
                .bind(project, project, project + " fixture content", hash(project), stamp),
            db.prepare("INSERT INTO memory_item (id, scope_hash, content, kind, salience, archived, payload, created_at, source_id, actor) VALUES (?, ?, ?, 'note', 0, 0, '{}', ?, ?, ?)")
                .bind(project + "-note", hash("project=" + project + "\n"), project, stamp, project, project),
        ]);
    }

    const owned = result(await getSource(beta, beta), false);
    assert.equal(owned.source.source_id, beta);
    assert.equal(owned.source.content, beta + " fixture content");

    const wrongOwner = await getSource(alpha, beta);
    const neverSeen = await getSource(alpha, "lk022-never-seen");
    assert.equal(wrongOwner, neverSeen);
    assert.deepEqual(result(wrongOwner, true), { message: "not found", typed: "not_found" });

    const followUp = result(await getSource(alpha, alpha), false);
    assert.equal(followUp.source.source_id, alpha);
    assert.equal(followUp.source.content, alpha + " fixture content");
    console.log("PASS: owner control, byte-identical HTTP 200 refusals, and scoped follow-up");
} finally {
    await worker.dispose();
}
