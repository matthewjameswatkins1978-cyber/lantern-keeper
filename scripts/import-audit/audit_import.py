#!/usr/bin/env python3
"""Independent import reconciliation audit for LK-IMPORT-AUDIT-001 (Lane A).

Read-only against private migration evidence; every write goes to a caller-owned
scratch/report path. Deterministic: identical inputs produce identical report
bytes (sorted keys, no wall-clock values inside check results).

Reconciles, for each imported Basic Memory scope:
  - archive manifests vs the final acceptance receipt
  - exact byte hashes of every current note against the fresh production export
  - identities (reused vs added source ids), timestamps, projections
  - current vs history/delete markers
  - relationship accounting vs structured rows (unsupported projections)
  - orphan / duplicate / mis-scoped inventory
  - preservation of pre-import (native) production rows

Usage:
  python audit_import.py --private-dir <LK-FINAL-MIGRATION-001> --out report.json
"""
from __future__ import annotations

import argparse
import collections
import hashlib
import json
import pathlib
import sqlite3
import sys
import zipfile

SCOPE_OF_PROJECT = {
    "Agent X": "agent-x",
    "getting-started": "getting-started",
    "Lantern": "lantern",
    "main": "main",
    "Reusery": "reusery",
}


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def scope_hash(scope: str) -> str:
    return sha256(f"project={scope}\n".encode())


class Check:
    def __init__(self, cid: str):
        self.id = cid
        self.status = "pass"
        self.detail = ""
        self.data = {}

    def fail(self, detail: str, **data):
        self.status = "fail"
        self.detail = detail
        self.data.update(data)
        return self

    def warn(self, detail: str, **data):
        if self.status == "pass":
            self.status = "warn"
        self.detail = detail
        self.data.update(data)
        return self

    def ok(self, detail: str, **data):
        self.detail = detail
        self.data.update(data)
        return self

    def to_json(self):
        return {"id": self.id, "status": self.status, "detail": self.detail, "data": self.data}


def restore_sql(sql_path: pathlib.Path, db_path: pathlib.Path) -> None:
    """Restore a SQL export byte-faithfully.

    Reads raw bytes (no universal-newline translation) so string literals that
    contain raw CRLF/LF survive exactly; SQLite stores the decoded text as-is.
    """
    if db_path.exists():
        db_path.unlink()
    raw = sql_path.read_bytes()
    if b"\x00" in raw:
        raise SystemExit(f"NUL byte in {sql_path.name}; refusing to restore (fail closed)")
    script = raw.decode("utf-8-sig")
    db = sqlite3.connect(db_path)
    try:
        db.executescript(script)
        db.execute("PRAGMA journal_mode=DELETE")
        db.close()
    except Exception:
        db.close()
        raise


def table_counts(db: sqlite3.Connection) -> dict:
    names = [
        r[0]
        for r in db.execute(
            "select name from sqlite_schema where type='table' and name not like 'sqlite_%' order by name"
        )
    ]
    return {n: db.execute(f'select count(*) from "{n}"').fetchone()[0] for n in names}


def load_archive(zip_path: pathlib.Path) -> dict:
    with zipfile.ZipFile(zip_path) as z:
        bad = z.testzip()
        if bad is not None:
            raise SystemExit(f"corrupt zip member in {zip_path.name}: {bad}")
        manifest = json.loads(z.read("manifest.json"))
        versions = json.loads(z.read("versions.json"))
        current = {}
        for name in z.namelist():
            if name.startswith("current/"):
                current[name[len("current/"):]] = z.read(name)
    return {"manifest": manifest, "versions": versions, "current": current, "zip_sha256": sha256(zip_path.read_bytes())}


def run(private_dir: pathlib.Path, scratch: pathlib.Path) -> dict:
    checks: list[Check] = []

    receipt = json.loads((private_dir / "final-acceptance-receipt.json").read_text(encoding="utf-8"))
    post_sql = private_dir / "post-scoped-import.sql"
    pre_sql = private_dir / "pre-scoped-import.sql"

    # C1 snapshot integrity --------------------------------------------------
    c = Check("snapshot-integrity")
    post_hash = sha256(post_sql.read_bytes())
    if post_hash != receipt["production_export_sha256"]:
        c.fail("fresh production export hash does not match receipt",
               expected=receipt["production_export_sha256"], observed=post_hash)
    else:
        c.ok("fresh production export matches receipt hash",
             sha256=post_hash, pre_scoped_import_sha256=sha256(pre_sql.read_bytes()),
             bookmark=receipt["production_bookmark"],
             note="post pin from the receipt; pre pin cross-checked against the "
                  "receipt-pinned rehearsal baseline in rehearsal-mapping")
    checks.append(c)

    # restore pre/post snapshots into isolated scratch --------------------------------------
    scratch.mkdir(parents=True, exist_ok=True)
    post_db_path = scratch / "post.sqlite"
    pre_db_path = scratch / "pre.sqlite"
    restore_sql(post_sql, post_db_path)
    restore_sql(pre_sql, pre_db_path)
    post = sqlite3.connect(post_db_path)
    pre = sqlite3.connect(pre_db_path)

    # C2 restore health ------------------------------------------------------
    c = Check("restore-health")
    integ = post.execute("pragma integrity_check").fetchall()
    fks = post.execute("pragma foreign_key_check").fetchall()
    if integ != [("ok",)] or fks:
        c.fail("fresh export does not restore cleanly", integrity=integ, foreign_keys=len(fks))
    else:
        c.ok("fresh export restores with integrity ok and zero foreign-key violations")
    checks.append(c)

    # C3 pre counts vs receipt.preserved_rows --------------------------------
    c = Check("preserved-row-counts")
    pre_counts = table_counts(pre)
    preserved = receipt["reconciliation"]["preserved_rows"]
    mismatch = {k: {"receipt": v, "pre": pre_counts.get(k)} for k, v in preserved.items() if pre_counts.get(k) != v}
    missing_in_receipt = sorted(set(pre_counts) - set(preserved))
    if mismatch or missing_in_receipt:
        c.fail("pre-import snapshot differs from receipt preserved_rows "
               "or the receipt omits pre-import tables",
               mismatch=mismatch, tables_missing_from_receipt=missing_in_receipt)
    else:
        c.ok("pre-import snapshot matches receipt preserved_rows for every table",
             counts=preserved)
    checks.append(c)

    # C4 delta pre -> post ---------------------------------------------------
    c = Check("import-delta")
    post_counts = table_counts(post)
    delta = {k: post_counts[k] - pre_counts.get(k, 0) for k in sorted(post_counts)}
    unexpected = {k: v for k, v in delta.items() if v < 0 or (v != 0 and k not in ("source", "memory_item"))}
    if unexpected:
        c.fail("unexpected table deltas across the import", delta=unexpected)
    else:
        c.ok("only source/memory_item grew across the import", delta=delta)
    c.data.setdefault("delta", delta)
    checks.append(c)

    # C5 claims not promoted -------------------------------------------------
    c = Check("no-new-structured-claims")
    if delta.get("epistemic_claim", 0) != 0 or delta.get("belief", 0) != 0 or delta.get("episode", 0) != 0:
        c.fail("import created epistemic/belief/episode rows contrary to contract",
               epistemic_claim=delta.get("epistemic_claim"), belief=delta.get("belief"), episode=delta.get("episode"))
    else:
        c.ok("import promoted no new structured claims, beliefs or episodes (text-only import)")
    checks.append(c)

    # C6 archives vs receipt -------------------------------------------------
    c = Check("archive-manifests")
    archives = {}
    for project, scope in SCOPE_OF_PROJECT.items():
        zp = private_dir / "verified-bm-9p4qh74g" / f"{project}-with-history.zip"
        arch = load_archive(zp)
        archives[project] = arch
        recv = receipt["archives"][scope]
        man = arch["manifest"]
        got = {
            "current": man.get("current_file_count", len(arch["current"])),
            "recovered_history": man.get("history_version_count"),
            "delete_markers": man.get("delete_marker_count"),
            "sha256": arch["zip_sha256"],
        }
        arch["expected"] = recv
        arch["observed"] = got
    bad = {
        s: {"expected": archives[p]["expected"], "observed": archives[p]["observed"]}
        for p, s in SCOPE_OF_PROJECT.items()
        if archives[p]["expected"] != archives[p]["observed"]
    }
    if bad:
        c.fail("archive manifest/hash differs from receipt", scopes=bad)
    else:
        c.ok("all five archive manifests and hashes match the receipt",
             scopes={s: archives[p]["observed"] for p, s in SCOPE_OF_PROJECT.items()})
    checks.append(c)

    # C7 history unavailable exception --------------------------------------
    c = Check("history-exception")
    exc = receipt["history_exception"]["entries"]
    unread = sum(1 for e in exc if e["entry"].get("unreadable"))
    hist_total = sum(archives[p]["observed"]["recovered_history"] for p in SCOPE_OF_PROJECT)
    unreadable_pairs = set()
    for project in SCOPE_OF_PROJECT:
        for v in archives[project]["versions"]:
            if v.get("unreadable"):
                unreadable_pairs.add((f"{project}-with-history.zip",
                                      str(v.get("version_id"))))
    unverifiable = [
        {"archive": e.get("archive"),
         "version_id": e.get("entry", {}).get("version_id")}
        for e in exc
        if (e.get("archive"), str(e.get("entry", {}).get("version_id")))
        not in unreadable_pairs
    ]
    if len(exc) != 24:
        c.fail("history exception is not the owner-accepted 24 entries", count=len(exc))
    elif unverifiable:
        c.fail("exception version_ids are not the archives' unreadable records",
               unverifiable=unverifiable[:50],
               archive_unreadable_records=len(unreadable_pairs))
    else:
        c.ok("24 unavailable revisions verified against the archives' unreadable "
             "records and owner-accepted",
             unavailable=len(exc), unreadable=unread,
             recovered_in_archives=hist_total,
             archive_unreadable_records=len(unreadable_pairs),
             approval=receipt["history_exception"].get("approval"))
    checks.append(c)

    # load production rows -----------------------------------------------------
    prod_rows = post.execute(
        "select s.id, s.kind, s.title, s.content, s.created_at, m.scope_hash, m.archived, m.created_at, m.actor "
        "from source s join memory_item m on m.source_id = s.id"
    ).fetchall()
    pre_source = {r[0]: r for r in pre.execute("select id, content, created_at from source").fetchall()}
    pre_content_hashes: dict[str, list] = {}
    for sid, content, _ct in pre_source.values():
        pre_content_hashes.setdefault(sha256(content.encode("utf-8")), []).append(sid)

    prod_by_scope: dict[str, list] = {}
    for row in prod_rows:
        prod_by_scope.setdefault(row[5], []).append(row)

    # C8 byte reconciliation per scope ---------------------------------------
    c = Check("byte-reconciliation")
    per_scope = {}
    problems = []
    identity = {}  # scope -> {added:[], reused:[]}
    for project, scope in SCOPE_OF_PROJECT.items():
        sh = scope_hash(scope)
        arch = archives[project]
        rows = prod_by_scope.get(sh, [])
        by_hash: dict[str, list] = {}
        for r in rows:
            by_hash.setdefault(sha256(r[3].encode("utf-8")), []).append(r)
        # Multiset coverage: identical payloads may exist as distinct sources
        # (C13), so path->row pairing alone can hide a missing production row.
        archive_counter = collections.Counter(
            sha256(content) for content in arch["current"].values())
        prod_counter = collections.Counter(
            sha256(r[3].encode("utf-8")) for r in rows)
        shortfall = {h: archive_counter[h] - prod_counter.get(h, 0)
                     for h in archive_counter
                     if archive_counter[h] > prod_counter.get(h, 0)}
        added_by_id: dict[str, dict] = {}
        reused_by_id: dict[str, dict] = {}
        unmatched, ambiguous = [], []
        for path, content in sorted(arch["current"].items()):
            h = sha256(content)
            hits = by_hash.get(h, [])
            if not hits:
                unmatched.append(path)
                continue
            if len(hits) > 1:
                ambiguous.append(path)
            r = hits[0]
            if h in pre_content_hashes and any(sid == r[0] for sid in pre_content_hashes[h]):
                reused_by_id.setdefault(r[0], {"path": path, "source_id": r[0]})
            else:
                added_by_id.setdefault(
                    r[0], {"path": path, "source_id": r[0], "created_at": r[4]})
        added = list(added_by_id.values())
        reused = list(reused_by_id.values())
        expect_added = receipt["added"].get(scope)
        per_scope[scope] = {
            "current_notes": len(arch["current"]),
            "production_rows_in_scope": len(rows),
            "matched": len(arch["current"]) - len(unmatched),
            "added": len(added),
            "reused": len(reused),
            "expected_added": expect_added,
            "multiset_shortfall": shortfall,
        }
        if unmatched or ambiguous or shortfall or len(added) != expect_added:
            problems.append({"scope": scope, "unmatched": unmatched, "ambiguous": ambiguous,
                             "multiset_shortfall": shortfall,
                             "added": len(added), "expected_added": expect_added})
        identity[scope] = {"added": added, "reused": reused}
    if problems:
        c.fail("byte reconciliation failed for one or more scopes", problems=problems)
    else:
        c.ok("every current note matches exactly one production source byte-for-byte; "
             "added/reused counts match the receipt", per_scope=per_scope)
    c.data.setdefault("per_scope", per_scope)
    checks.append(c)

    # C8b imported set exactness --------------------------------------------
    c = Check("import-set-exactness")
    new_ids = ({r[0] for r in post.execute("select id from source")}
               - {r[0] for r in pre.execute("select id from source")})
    added_ids = {e["source_id"] for sc_ in identity.values() for e in sc_["added"]}
    if new_ids != added_ids:
        c.fail("rows created by the import differ from the set of reconciled additions",
               created_not_matched=sorted(new_ids - added_ids),
               matched_not_created=sorted(added_ids - new_ids))
    else:
        c.ok("the import created exactly the reconciled additions and nothing else",
             created=len(new_ids), added_ids=sorted(added_ids))
    checks.append(c)

    # C9 projection exactness -------------------------------------------------
    c = Check("projection-exactness")
    proj_bad = post.execute(
        "select count(*) from source s join memory_item m on m.source_id = s.id where s.content != m.content"
    ).fetchone()[0]
    if proj_bad:
        c.fail("memory_item projection differs from source bytes", rows=proj_bad)
    else:
        c.ok("all note projections are byte-exact against source content", rows=post_counts["source"])
    checks.append(c)

    # C10 scope integrity -----------------------------------------------------
    c = Check("scope-integrity")
    expected_scope_hashes = {scope_hash(s): s for s in SCOPE_OF_PROJECT.values()}
    known_extra = {
        scope_hash("c3-import"): "c3-import (pre-existing fixture)",
        scope_hash("smoke"): "smoke (native test scope)",
        scope_hash("pi-bits"): "pi-bits (native scope)",
        scope_hash("workshop"): "workshop (native scope)",
        scope_hash("nisaba"): "nisaba (native scope)",
        scope_hash("lantern-chat"): "lantern-chat (native chat scope)",
        sha256(b""): "<empty scope>",
    }
    tracked = ("memory_item", "epistemic_claim", "belief")
    pre_ids = {t: {r[0] for r in pre.execute(f'select id from "{t}"')} for t in tracked}
    unclassified_new, unclassified_pre = [], []
    scope_inventory = {}
    for table in tracked:
        for h, n in post.execute(f'select scope_hash, count(*) from "{table}" group by 1'):
            label = expected_scope_hashes.get(h) or known_extra.get(h) or "unclassified"
            scope_inventory.setdefault(table, []).append(
                {"scope_hash": h, "label": label, "rows": n})
            if label == "unclassified":
                ids = [r[0] for r in post.execute(
                    f'select id from "{table}" where scope_hash=?', (h,))]
                new_n = sum(1 for rid in ids if rid not in pre_ids[table])
                entry = {"table": table, "scope_hash": h, "rows": n,
                         "rows_new_since_pre": new_n}
                (unclassified_new if new_n else unclassified_pre).append(entry)
    empty_rows = sum(x["rows"] for x in scope_inventory.get("epistemic_claim", [])
                     if x["label"] == "<empty scope>")
    if unclassified_new:
        c.fail("unclassified scope hashes on rows introduced by this import",
               unclassified=unclassified_new)
    elif unclassified_pre or empty_rows:
        c.warn("pre-existing scope hashes carried over unchanged; no imported row uses an unclassified scope",
               pre_existing_unclassified=unclassified_pre, empty_scope_claims=empty_rows)
    else:
        c.ok("all rows sit in one of the five imported scopes or known native scopes")
    c.data.setdefault("scope_inventory", scope_inventory)
    checks.append(c)

    # C10b scope stability for pre-existing rows --------------------------------
    c = Check("scope-stability")
    def tables_with_scope(db):
        names = [r[0] for r in db.execute(
            "select name from sqlite_schema where type='table' "
            "and name not like 'sqlite_%'")]
        return [n for n in names
                if any(col[1] == "scope_hash"
                       for col in db.execute(f'pragma table_info("{n}")'))]
    scope_tables = tables_with_scope(post)
    rescoped = []
    for table in scope_tables:
        info = list(pre.execute(f'pragma table_info("{table}")'))
        pk = next((col[1] for col in info if col[5] == 1), None)
        if pk is None and any(col[1] == "id" for col in info):
            pk = "id"  # exports/fixtures without a declared PRIMARY KEY
        if pk is None:
            continue
        pre_map = {r[0]: r[1] for r in pre.execute(
            f'select "{pk}", scope_hash from "{table}"')}
        post_map = {r[0]: r[1] for r in post.execute(
            f'select "{pk}", scope_hash from "{table}"')}
        for rid, h in pre_map.items():
            if rid in post_map and post_map[rid] != h:
                rescoped.append({"table": table, "key": rid,
                                 "pre": h, "post": post_map[rid]})
    if rescoped:
        c.fail("scope_hash changed for pre-existing rows across the import",
               rescoped=rescoped[:50], total=len(rescoped))
    else:
        c.ok("no pre-existing row changed scope_hash across the import "
             "(every scope-bearing table, per primary key)",
             tables_with_scope=scope_tables)
    checks.append(c)
    # C11 preservation of pre-import rows (native/newer notes protected) -----
    c = Check("pre-import-preservation")
    lost, changed, changed_ts = [], [], []
    post_sources = {r[0]: r for r in post.execute("select id, content, created_at from source").fetchall()}
    for sid, (oid, content, ct) in pre_source.items():
        row = post_sources.get(sid)
        if row is None:
            lost.append(sid)
        elif row[1] != content:
            changed.append(sid)
        elif row[2] != ct:
            changed_ts.append(sid)
    if lost or changed or changed_ts:
        c.fail("pre-import production rows were lost or altered",
               lost=lost, changed=changed, changed_created_at=changed_ts)
    else:
        c.ok("all pre-import production sources preserved with identical bytes and timestamps",
             count=len(pre_source))
    checks.append(c)

    # C12 delete markers not resurrected --------------------------------------
    c = Check("delete-marker-resurrection")
    active_titles_by_scope: dict[str, list] = {}
    archived_titles_by_scope: dict[str, list] = {}
    for r in prod_rows:
        target = (archived_titles_by_scope if r[6] not in (0, "0", None)
                  else active_titles_by_scope)
        target.setdefault(r[5], []).append(r[2])
    resurrected, archived_present, absent_old_paths = [], [], []
    for project, scope in SCOPE_OF_PROJECT.items():
        sh_scope = scope_hash(scope)
        active = active_titles_by_scope.get(sh_scope, [])
        archived = archived_titles_by_scope.get(sh_scope, [])
        for v in archives[project]["versions"]:
            if v.get("is_delete_marker") and v.get("is_latest"):
                path = v["path"]
                exact = {path, f"basic-memory/{path}"}
                hits = [t for t in active if t in exact]
                tomb = [t for t in archived if t in exact]
                if hits:
                    resurrected.append({"scope": scope, "path": path, "titles": hits})
                elif tomb:
                    archived_present.append({"scope": scope, "path": path, "titles": tomb})
                else:
                    absent_old_paths.append({"scope": scope, "path": path,
                                             "last_modified": v.get("last_modified")})
    total_markers = sum(archives[p]["observed"]["delete_markers"] for p in SCOPE_OF_PROJECT)
    if resurrected:
        c.fail("currently-deleted paths exist as active production notes",
               resurrected=resurrected)
    elif archived_present:
        c.warn("currently-deleted paths exist as ARCHIVED rows (tombstoned for search, "
               "but hosted lantern_get_source does not filter archived, so exact-id "
               "retrieval still returns them)",
               archived_present=archived_present,
               current_deletions=len(absent_old_paths))
    else:
        c.ok("no currently-deleted path exists in production (active or archived); older "
             "delete-marker versions of later-moved notes are history, not deletions",
             delete_marker_versions=total_markers,
             current_deletions=len(absent_old_paths),
             deleted_paths_absent_from_production=absent_old_paths)
    checks.append(c)

    # C13 identity uniqueness / duplicates -------------------------------------
    c = Check("identity-duplicates")
    dup_ids = post.execute(
        "select id, count(*) from source group by id having count(*) > 1"
    ).fetchall()
    dup_content: dict[str, list] = {}
    for sid, _kind, _title, content, *_rest in prod_rows:
        dup_content.setdefault(sha256(content.encode("utf-8")), []).append(sid)
    dup_groups = sorted(
        ({"sha256": h, "source_ids": sorted(set(ids)), "rows": len(ids)}
         for h, ids in dup_content.items() if len(set(ids)) > 1),
        key=lambda g: g["sha256"])
    if dup_ids:
        c.fail("duplicate source ids", ids=[i for i, _ in dup_ids])
    elif dup_groups:
        c.warn("identical payloads stored as distinct sources (allowed; occurrences remain distinguishable)",
               duplicate_groups=len(dup_groups), groups=dup_groups[:50])
    else:
        c.ok("source identities unique and no duplicate payloads in production scope")
    checks.append(c)

    # C14 orphans ---------------------------------------------------------------
    c = Check("orphans")
    orphan_items = post.execute(
        "select count(*) from memory_item m left join source s on s.id = m.source_id where s.id is null"
    ).fetchone()[0]
    orphan_eps = post.execute(
        "select count(*) from episode e left join source s on s.id = e.source_id where s.id is null"
    ).fetchone()[0]
    orphan_claims = post.execute(
        "select count(*) from epistemic_claim c left join source s on s.id = c.source_id "
        "where c.source_id is not null and s.id is null"
    ).fetchone()[0]
    sources_without_item = post.execute(
        "select count(*) from source s left join memory_item m on m.source_id = s.id where m.id is null"
    ).fetchone()[0]
    if orphan_items or orphan_eps or orphan_claims or sources_without_item:
        c.fail("orphaned rows found",
               memory_items=orphan_items, episodes=orphan_eps, claims=orphan_claims,
               sources_without_memory_item=sources_without_item)
    else:
        c.ok("no orphaned memory items, episodes, claims or bare sources")
    checks.append(c)

    # C15 relationship accounting (unsupported semantic projections) ------------
    c = Check("relationship-accounting")
    acct = receipt.get("accounting", {})
    problems = []
    file_rel = file_obs = 0
    reports_checked = 0
    for name, v in sorted(acct.items()):
        rel_path = v.get("report")
        if not rel_path:
            continue  # minimal fixtures omit per-report files
        reports_checked += 1
        try:
            rep = json.loads((private_dir / rel_path).read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            problems.append({"report": name, "issue": f"unreadable: {exc}"})
            continue
        got_rel = rep.get("accounted_relations")
        got_obs = rep.get("accounted_observations")
        if got_rel != v.get("relations") or got_obs != v.get("observations"):
            problems.append({"report": name,
                             "receipt": {"relations": v.get("relations"),
                                         "observations": v.get("observations")},
                             "report": {"accounted_relations": got_rel,
                                        "accounted_observations": got_obs}})
        file_rel += got_rel or 0
        file_obs += got_obs or 0
    rel_filter = "payload like '%relation_type%'"
    structured_pre = pre.execute(
        f"select count(*) from epistemic_claim where {rel_filter}").fetchone()[0]
    structured_post = post.execute(
        f"select count(*) from epistemic_claim where {rel_filter}").fetchone()[0]
    if structured_post != structured_pre:
        problems.append({"structured_relation_rows": {"pre": structured_pre,
                                                      "post": structured_post}})
    if problems:
        c.fail("relationship accounting does not reconcile", problems=problems)
    else:
        c.ok("classified totals equal the hash-pinned accounting reports and structured "
             "relation rows are unchanged by the import",
             reports_checked=reports_checked,
             classified_relations=file_rel, classified_observations=file_obs,
             structured_relation_rows=structured_post,
             note="classified relation text outside the structured Lantern import has no "
                  "structured projection (contract: no new structured claims promoted)")
    checks.append(c)

    # C18 rehearsal mapping identities ----------------------------------------
    c = Check("rehearsal-mapping")
    try:
        rehe_path = private_dir / "scoped-import-rehearsal.json"
        rehe = json.loads(rehe_path.read_text(encoding="utf-8"))
        problems = []
        rhash = sha256(rehe_path.read_bytes())
        if rhash != receipt.get("rehearsal_sha256"):
            problems.append({"rehearsal_sha256": {"receipt": receipt.get("rehearsal_sha256"),
                                                  "observed": rhash}})
        if rehe.get("baseline_sha256") != sha256(pre_sql.read_bytes()):
            problems.append({"baseline_sha256": {"rehearsal": rehe.get("baseline_sha256"),
                                                 "observed": sha256(pre_sql.read_bytes())}})
        if rehe.get("preserved_rows") != receipt["reconciliation"]["preserved_rows"]:
            problems.append({"preserved_rows": "rehearsal and final receipt disagree"})
        if rehe.get("added") != receipt["added"]:
            problems.append({"added": {"rehearsal": rehe.get("added"), "receipt": receipt["added"]}})
        notes = rehe.get("notes", [])
        if len(notes) != receipt["reconciliation"].get("verified_notes"):
            problems.append({"note_count": {"rehearsal": len(notes),
                                            "receipt": receipt["reconciliation"].get("verified_notes")}})
        bad_rows = []
        derived_fp_ok = 0
        legacy_fp_preserved = 0
        for row in notes:
            scope, path, sid = row["scope"], row["path"], row["source"]
            dsha, note_id, added = row["sha256"], row["note"], row.get("added")
            sh = scope_hash(scope)
            expect_src = sha256(f"basic-memory|{scope}|{path}|{dsha}".encode())[:32]
            expect_note = sha256(f"importnote|{sh}|{expect_src}".encode())[:32]
            if added and (sid != expect_src or note_id != expect_note):
                bad_rows.append({"path": path, "issue": "derived id mismatch"})
                continue
            if not added:
                pre_src = pre.execute("select content from source where id=?", (sid,)).fetchone()
                pre_note = pre.execute("select 1 from memory_item where id=?", (note_id,)).fetchone()
                if (pre_src is None or sha256(pre_src[0].encode("utf-8")) != dsha
                        or pre_note is None):
                    bad_rows.append({"path": path,
                                     "issue": "reused identity not pre-existing with same bytes"})
                    continue
            got = post.execute(
                "select s.title, s.content, s.fingerprint, m.scope_hash, m.archived from source s "
                "join memory_item m on m.source_id=s.id where m.id=?", (note_id,)).fetchone()
            if got is None:
                bad_rows.append({"path": path, "issue": "note id not in production"})
                continue
            title, content, fp, msh, archived = got
            if sha256(content.encode("utf-8")) != dsha:
                bad_rows.append({"path": path, "issue": "content hash mismatch"})
            elif title != f"basic-memory/{path}":
                bad_rows.append({"path": path, "issue": "title/path mismatch"})
            elif msh != sh:
                bad_rows.append({"path": path, "issue": "scope mismatch"})
            elif str(archived) not in ("0", "None"):
                bad_rows.append({"path": path, "issue": "row archived"})
            elif added and fp != sha256(f"basic-memory-source|{scope}|{path}|{dsha}".encode()):
                bad_rows.append({"path": path, "issue": "added-row fingerprint derivation mismatch"})
            elif added:
                derived_fp_ok += 1
            elif fp:
                legacy_fp_preserved += 1
        if bad_rows:
            problems.append({"rows": bad_rows[:50], "bad_total": len(bad_rows)})
        if problems:
            c.fail("rehearsal mapping does not reconcile against the production export",
                   problems=problems)
        else:
            c.ok("all rehearsal mappings resolve in production with derived ids, exact "
                 "hashes, titles, scopes and (for additions) fingerprints",
                 mappings=len(notes),
                 added_fingerprints_derived=derived_fp_ok,
                 reused_fingerprints_preserved_legacy=legacy_fp_preserved)
    except FileNotFoundError as exc:
        c.warn("rehearsal mapping evidence missing", error=str(exc))
    checks.append(c)
    # C16 timestamps -------------------------------------------------------------
    c = Check("source-timestamps")
    bm_dates = {}
    for project, scope in SCOPE_OF_PROJECT.items():
        with zipfile.ZipFile(private_dir / "verified-bm-9p4qh74g"
                             / f"{project}-with-history.zip") as z:
            for v in json.loads(z.read("versions.json")):
                ap = v.get("archive_path")
                if ap:
                    bm_dates[(scope, ap)] = v["last_modified"]
    ts_mismatch = []
    ts_checked = 0
    for sc_name, pack in identity.items():
        for e in pack["added"]:
            lm = bm_dates.get((sc_name, f"current/{e['path']}"))
            ts_checked += 1
            if lm is None or e["created_at"] != lm:
                ts_mismatch.append({"scope": sc_name, "path": e["path"],
                                    "production_created_at": e["created_at"],
                                    "archive_last_modified": lm})
    added_times = sorted({e["created_at"] for sc_ in identity.values() for e in sc_["added"]})
    reused_times = sorted(
        pre_source[e["source_id"]][2] for sc_ in identity.values() for e in sc_["reused"]
        if e["source_id"] in pre_source)
    if ts_mismatch:
        c.fail("added notes do not carry the archive last_modified timestamp verbatim",
               mismatches=ts_mismatch[:50], checked=ts_checked)
    else:
        c.ok("every added note carries its original Basic Memory last_modified timestamp "
             "verbatim; reused notes keep their preserved pre-import stamps",
             checked=ts_checked,
             added_created_at_min=added_times[0] if added_times else None,
             added_created_at_max=added_times[-1] if added_times else None,
             reused_created_at_min=reused_times[0] if reused_times else None,
             reused_created_at_max=reused_times[-1] if reused_times else None)
    checks.append(c)

    # C19 receipt-pinned evidence files ---------------------------------------
    c = Check("evidence-hashes")
    problems = []
    acct_checked = 0
    for name, v in sorted(receipt.get("accounting", {}).items()):
        rel = v.get("report")
        if not rel:
            continue  # minimal fixtures omit per-report pins
        acct_checked += 1
        fp = private_dir / rel
        if not fp.exists() or sha256(fp.read_bytes()) != v.get("sha256"):
            problems.append({"accounting_report": name})
    recovery = receipt.get("history_exception", {}).get("existing_recovery_evidence_sha256", {})
    for fname, expect in sorted(recovery.items()):
        fp = private_dir / fname
        if not fp.exists() or sha256(fp.read_bytes()) != expect:
            problems.append({"recovery_evidence": fname})
    if problems:
        c.fail("receipt-pinned evidence file missing or hash mismatch", problems=problems)
    else:
        c.ok("all receipt-pinned evidence files match their pinned sha256",
             accounting_reports=acct_checked, recovery_evidence=len(recovery))
    checks.append(c)

    # C20 duplicate archive copies (verified-bm vs recovery '(1)' copies) ------
    c = Check("archive-copy-parity")
    divergences = []
    copies_checked = 0
    for project in ("Lantern", "main"):
        a = private_dir / "verified-bm-9p4qh74g" / f"{project}-with-history.zip"
        b = private_dir / f"{project}-with-history (1).zip"
        if not (a.exists() and b.exists()):
            continue
        copies_checked += 1
        with zipfile.ZipFile(a) as za, zipfile.ZipFile(b) as zb:
            if za.namelist() != zb.namelist():
                divergences.append({"copy": project, "issue": "member lists differ"})
                continue
            content_diffs = [n for n in za.namelist()
                             if n != "manifest.json" and za.read(n) != zb.read(n)]
            ma = json.loads(za.read("manifest.json"))
            mb = json.loads(zb.read("manifest.json"))
            manifest_diff_keys = sorted(k for k in set(ma) | set(mb)
                                        if ma.get(k) != mb.get(k))
        if content_diffs:
            divergences.append({"copy": project, "issue": "member content differs",
                                "members": content_diffs[:20]})
        elif manifest_diff_keys != ["exported_at"]:
            divergences.append({"copy": project, "issue": "manifest differs beyond exported_at",
                                "keys": manifest_diff_keys})
    if divergences:
        c.fail("duplicate archive copies diverge beyond re-export timestamp",
               divergences=divergences)
    elif copies_checked:
        c.ok("recovery '(1)' copies are byte-identical to the verified archives except "
             "manifest.exported_at (re-export timestamps); both pinned by the receipt",
             copies_checked=copies_checked)
    else:
        c.ok("no duplicate archive copies present to compare", copies_checked=0)
    checks.append(c)
    # C17 off-device backup evidence ----------------------------------------------
    c = Check("off-device-backup")
    evidence_files = sorted(p.name for p in private_dir.iterdir() if p.is_file())
    attests_offsite = [n for n in evidence_files
                       if "offdevice" in n.lower().replace("-", "").replace("_", "")
                       or "off-site" in n.lower()]
    if attests_offsite:
        c.ok("off-device backup attestation present", files=attests_offsite)
    else:
        c.warn("no off-device backup attestation found in the private migration directory "
               "(checkpoint records the off-device destination as unverified) — OPEN GAP",
               files_scanned=len(evidence_files))
    checks.append(c)

    # correction candidates (scoped, NOT applied) ------------------------------------
    candidates = []
    for ch in checks:
        if ch.status == "fail":
            candidates.append({
                "candidate_id": f"fix:{ch.id}",
                "target": "production (requires owner approval; not applied by this audit)",
                "reason": ch.detail,
            })
    candidates.append({
        "candidate_id": "fix:episode-provenance-for-imported-notes",
        "target": "production importer (design review)",
        "reason": "import created no episode rows for the added notes; whole-note provenance "
                  "for imported notes currently rests on source+memory_item only",
        "status": "proposal only",
    })
    candidates.append({
        "candidate_id": "fix:off-device-backup-attestation",
        "target": "operations (Sol/owner)",
        "reason": "verify and record an off-device copy of the final import and archives",
        "status": "proposal only",
    })

    report = {
        "audit": "LK-IMPORT-AUDIT-001 (Lane A) independent import reconciliation",
        "inputs": {
            "private_dir": str(private_dir),
            "production_export_sha256": receipt["production_export_sha256"],
            "pre_scoped_import_sha256": sha256(pre_sql.read_bytes()),
            "receipt_status": receipt.get("status"),
            "root_of_trust": (
                "final-acceptance-receipt.json (pinned by the Switchboard production "
                "import receipt lk-final-migration-acceptance-20261129). Receipt-relative "
                "by design: snapshot-integrity, preserved-row-counts, archive-manifests, "
                "history-exception, relationship-accounting(report half), "
                "rehearsal-mapping and evidence-hashes are wrong together if the receipt "
                "is wrong. Independent oracles: archive multiset coverage "
                "(byte-reconciliation), pre/post row and scope equality "
                "(scope-stability, pre-import-preservation), recomputed derived ids "
                "(rehearsal-mapping), archive-internal hash chains (C6/C7)."
            ),
        },
        "checks": [ch.to_json() for ch in checks],
        "correction_candidates": candidates,
        "summary": {
            "pass": sum(1 for ch in checks if ch.status == "pass"),
            "warn": sum(1 for ch in checks if ch.status == "warn"),
            "fail": sum(1 for ch in checks if ch.status == "fail"),
        },
    }
    post.close()
    pre.close()
    return report


def main(argv=None) -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--private-dir", type=pathlib.Path, required=True)
    ap.add_argument("--scratch", type=pathlib.Path, default=None)
    ap.add_argument("--out", type=pathlib.Path, required=True)
    ns = ap.parse_args(argv)
    scratch = ns.scratch or (ns.out.parent / "scratch")
    report = run(ns.private_dir, scratch)
    ns.out.parent.mkdir(parents=True, exist_ok=True)
    ns.out.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    s = report["summary"]
    print(f"checks: {s['pass']} pass, {s['warn']} warn, {s['fail']} fail -> {ns.out}")
    for ch in report["checks"]:
        if ch["status"] != "pass":
            print(f"  [{ch['status'].upper()}] {ch['id']}: {ch['detail']}")
    return 1 if s["fail"] else 0


if __name__ == "__main__":
    sys.exit(main())
