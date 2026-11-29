#!/usr/bin/env python3
"""Deterministic tests for audit_import.py on fully synthetic fixtures.

No private production data is used: every fixture (archives, pre/post SQL,
receipt) is generated in a temporary directory. Each test proves the auditor
detects one class of import defect (or passes a clean import).

Run: python -m unittest test_audit_import -v
"""
from __future__ import annotations

import hashlib
import json
import pathlib
import shutil
import sys
import tempfile
import unittest
import zipfile

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import audit_import  # noqa: E402

PROJECTS = list(audit_import.SCOPE_OF_PROJECT.items())  # [(project, scope)]
EMPTY_SCOPE_HASH = hashlib.sha256(b"").hexdigest()


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def q(value) -> str:
    if value is None:
        return "NULL"
    if isinstance(value, (int, float)):
        return str(value)
    return "'" + str(value).replace("'", "''") + "'"


TABLES = {
    "schema_meta": ["key", "value"],
    "source": ["id", "kind", "title", "content", "fingerprint", "created_at"],
    "episode": ["id", "project_id", "title", "source_id", "start_byte", "end_byte", "created_at"],
    "epistemic_claim": ["id", "scope_hash", "subject_key", "predicate_key", "predicate_candidate",
                        "predicate_status", "value", "polarity", "speaker_actor_id", "holder_actor_id",
                        "dedupe_key", "episode_id", "source_id", "payload", "known_at", "created_at"],
    "belief": ["id", "scope_hash", "scope", "holder_key", "subject_key", "predicate_key",
               "current_value", "state", "stale", "stale_since", "stale_reason",
               "dependency_generation", "updated_at", "payload"],
    "belief_revision": ["id", "belief_id", "from_updated_at", "payload", "created_at"],
    "trace": ["id", "payload", "created_at"],
    "memory_item": ["id", "scope_hash", "content", "kind", "salience", "archived", "payload",
                    "created_at", "source_id", "actor"],
    "correction_idempotency": ["key", "principal", "scope_hash", "idempotency_key", "payload_hash",
                               "result_json", "created_at"],
    "mutation_receipt": ["receipt_id", "envelope_version", "principal", "scope_hash", "payload_hash",
                         "staged", "accepted_at"],
    "remember_idempotency": ["key", "principal", "scope_hash", "idempotency_key", "payload_hash",
                             "result_json", "created_at"],
}


def write_sql(path: pathlib.Path, rows: dict) -> None:
    """Write a SQLite script byte-faithfully (raw bytes, no newline translation)."""
    lines = []
    for table, cols in TABLES.items():
        coldefs = ", ".join(f'"{c}" TEXT' for c in cols)
        lines.append(f'CREATE TABLE "{table}" ({coldefs});')
        for row in rows.get(table, []):
            assert len(row) == len(cols), (table, len(row), len(cols))
            vals = ", ".join(q(v) for v in row)
            lines.append(f'INSERT INTO "{table}" VALUES ({vals});')
    path.write_bytes(("\n".join(lines) + "\n").encode("utf-8"))


def base_rows() -> dict:
    """Pre-import rows: one native smoke row + two lantern rows (one reused)."""
    lantern = audit_import.scope_hash("lantern")
    return {
        "schema_meta": [("schema", "v1")],
        "source": [
            ("native-1", "note", "native/smoke.md", "# native smoke", "f00", "2026-11-20T00:00:00Z"),
            ("lantern-old", "markdown", "basic-memory/old-note.md", "# Old note\r\nbody", "f01",
             "2026-11-26T21:54:00Z"),
            ("c3-claim-src", "markdown", "c3/seed.md", "# c3 seed", "f02", "2026-10-01T09:00:00Z"),
        ],
        "memory_item": [
            ("mi-native-1", audit_import.scope_hash("smoke"), "# native smoke", "note", 0.0, 0,
             "# native smoke", "2026-11-20T00:00:00Z", "native-1", "codex-smoke"),
            ("mi-lantern-old", lantern, "# Old note\r\nbody", "note", 0.0, 0, "# Old note\r\nbody",
             "2026-11-26T21:54:00Z", "lantern-old", "import:hosted-seed-sql-v1"),
            ("mi-c3", lantern, "# c3 seed", "note", 0.0, 0, "# c3 seed", "2026-10-01T09:00:00Z",
             "c3-claim-src", "import:hosted-seed-sql-v1"),
        ],
        "epistemic_claim": [
            ("claim-1", EMPTY_SCOPE_HASH, "ep:c3", "related_to", None, "resolved", "x", 1,
             "basic-memory-cloud", None, "dedupe-1", None, None,
             '{"relation_type":"related_to"}', "2026-10-01T09:30:00Z", "2026-10-01T09:30:00Z"),
        ],
    }


def build_fixture(root: pathlib.Path, mode: str = "clean") -> pathlib.Path:
    """Build a synthetic private migration directory.

    modes: clean | byte_mismatch | mis_scope | resurrection | dropped_native | new_claim
    """
    priv = root / "private"
    priv.mkdir(parents=True)
    rows_pre = base_rows()
    rows_post = {t: [list(r) for r in v] for t, v in rows_pre.items()}

    # Lantern archive: one reused note, two added notes, one deletion, one move.
    current = {
        "old-note.md": b"# Old note\r\nbody",
        "new-note.md": "# New caf\xe9 note\n".encode("utf-8"),
        "moved-note.md": b"# moved current note",
    }
    versions = [
        {"path": "old-note.md", "version_id": "v1", "is_latest": True, "is_delete_marker": False,
         "archive_path": "current/old-note.md", "last_modified": "2026-11-26T21:54:00Z"},
        {"path": "new-note.md", "version_id": "v2", "is_latest": True, "is_delete_marker": False,
         "archive_path": "current/new-note.md", "last_modified": "2026-11-29T08:56:00Z"},
        {"path": "moved-note.md", "version_id": "v3", "is_latest": True, "is_delete_marker": False,
         "archive_path": "current/moved-note.md", "last_modified": "2026-11-29T08:56:00Z"},
        # currently-deleted path that must be absent from production:
        {"path": "gone.md", "version_id": "v4", "is_latest": True, "is_delete_marker": True,
         "archive_path": None, "last_modified": "2026-11-20T10:00:00Z"},
        # historical delete marker later resurrected (non-latest): NOT a failure.
        {"path": "moved-note.md", "version_id": "v0", "is_latest": False, "is_delete_marker": True,
         "archive_path": None, "last_modified": "2026-11-19T10:00:00Z"},
    ]
    # The 24 owner-accepted unavailable revisions: unreadable records in the
    # archive, mirrored by the receipt's history_exception entries (C7).
    hist_records = [{"path": f"hist/p{i}.md", "version_id": f"p{i}",
                     "is_latest": False, "is_delete_marker": False,
                     "archive_path": None, "unreadable": True,
                     "last_modified": "2026-10-01T00:00:00Z"} for i in range(24)]
    versions.extend(hist_records)
    if mode == "duplicate_shortfall":
        # Two archive notes with identical bytes; production holds ONE row.
        current["new-note-copy.md"] = current["new-note.md"]
        versions.append({"path": "new-note-copy.md", "version_id": "v2c",
                         "is_latest": True, "is_delete_marker": False,
                         "archive_path": "current/new-note-copy.md",
                         "last_modified": "2026-11-29T08:56:00Z"})
    if mode == "resurrection":
        # production still holds the currently-deleted path as an active note
        # (kept identical in pre and post so only resurrection is at fault).
        rows_pre["source"].append(
            ["gone-src", "markdown", "basic-memory/gone.md", "# gone", "f09", "2026-11-26T21:54:00Z"])
        rows_pre["memory_item"].append(
            ["mi-gone", audit_import.scope_hash("lantern"), "# gone", "note", 0.0, 0, "# gone",
             "2026-11-26T21:54:00Z", "gone-src", "import:hosted-seed-sql-v1"])
        rows_post = {t: [list(r) for r in v] for t, v in rows_pre.items()}

    archive_specs = {"Lantern": {"current": current, "versions": versions}}
    archives = {}
    for project, scope in PROJECTS:
        spec = archive_specs.get(project, {"current": {}, "versions": []})
        zp = priv / "verified-bm-9p4qh74g"
        zp.mkdir(exist_ok=True)
        zip_path = zp / f"{project}-with-history.zip"
        with zipfile.ZipFile(zip_path, "w") as z:
            manifest = {
                "current_file_count": len(spec["current"]),
                "history_version_count": 4,
                "delete_marker_count": 2 if project == "Lantern" else 0,
            }
            z.writestr("manifest.json", json.dumps(manifest))
            z.writestr("versions.json", json.dumps(spec["versions"]))
            for name, data in spec["current"].items():
                z.writestr(f"current/{name}", data)
        archives[project] = {
            "current": len(spec["current"]), "recovered_history": 4,
            "delete_markers": 2 if project == "Lantern" else 0,
            "sha256": sha256(zip_path.read_bytes()),
        }

    added_lantern = 2
    if mode == "byte_mismatch":
        # production bytes differ from the archive for the new note
        rows_post["source"].append(
            ["lantern-new", "markdown", "basic-memory/new-note.md", "# New CORRUPTED\n", "f02",
             "2026-11-29T08:56:00Z"])
    else:
        rows_post["source"].append(
            ["lantern-new", "markdown", "basic-memory/new-note.md",
             "# New caf\xe9 note\n", "f02", "2026-11-29T08:56:00Z"])
    rows_post["source"].append(
        ["lantern-moved", "markdown", "basic-memory/moved-note.md", "# moved current note", "f03",
         "2026-11-29T08:56:00Z"])

    lantern_scope = audit_import.scope_hash("lantern")
    bogus_scope = audit_import.scope_hash("bogus")
    item_scope = bogus_scope if mode == "mis_scope" else lantern_scope
    rows_post["memory_item"].append(
        ["mi-lantern-new", item_scope, rows_post["source"][-2][3], "note", 0.0, 0,
         rows_post["source"][-2][3], "2026-11-29T08:56:00Z", "lantern-new", "import:scoped-v1"])
    rows_post["memory_item"].append(
        ["mi-lantern-moved", item_scope, "# moved current note", "note", 0.0, 0, "# moved current note",
         "2026-11-29T08:56:00Z", "lantern-moved", "import:scoped-v1"])

    if mode == "dropped_native":
        # post loses a pre-import native row (source + memory_item)
        rows_post["source"] = [r for r in rows_post["source"] if r[0] != "native-1"]
        rows_post["memory_item"] = [r for r in rows_post["memory_item"] if r[8] != "native-1"]
    if mode == "new_claim":
        rows_post["epistemic_claim"].append(
            ["claim-new", lantern_scope, "s", "p", None, "resolved", "v", 1, "a", None, "d2",
             None, None, "{}", "2026-11-29T08:56:00Z", "2026-11-29T08:56:00Z"])
    if mode == "rescoped_row":
        # A pre-existing row keeps its id but silently changes scope.
        for item in rows_post["memory_item"]:
            if item[0] == "mi-native-1":
                item[1] = audit_import.scope_hash("bogus")

    write_sql(priv / "pre-scoped-import.sql", rows_pre)
    write_sql(priv / "post-scoped-import.sql", rows_post)

    entries = [{"archive": "Lantern-with-history.zip",
                "entry": {"path": f"hist/p{i}.md", "version_id": f"p{i}",
                          "unreadable": True},
                "matched_archive_or_source": None} for i in range(24)]
    preserved = {t: len(rows_pre.get(t, [])) for t in TABLES}
    receipt = {
        "status": "synthetic",
        "production_bookmark": "00000000",
        "production_export_sha256": sha256((priv / "post-scoped-import.sql").read_bytes()),
        "production_export_restore": "integrity pass",
        "reconciliation": {"preserved_rows": preserved, "verified_notes": 3},
        "archives": {scope: archives[project] for project, scope in PROJECTS},
        "added": {"agent-x": 0, "getting-started": 0, "lantern": added_lantern, "main": 0, "reusery": 0},
        "accounting": {"Lantern": {"relations": 2, "observations": 3}},
        "history_exception": {"approval": "synthetic", "entries": entries},
        "history_boundaries": "synthetic",
        "basic_memory": "Kept open and intact",
    }
    (priv / "final-acceptance-receipt.json").write_text(json.dumps(receipt), encoding="utf-8")
    return priv


class AuditTests(unittest.TestCase):
    def run_audit(self, mode: str):
        root = pathlib.Path(tempfile.mkdtemp(prefix="lk-audit-test-"))
        self.addCleanup(shutil.rmtree, root, ignore_errors=True)
        priv = build_fixture(root, mode)
        report = audit_import.run(priv, root / "scratch")
        failed = {c["id"] for c in report["checks"] if c["status"] == "fail"}
        return report, failed

    def test_clean_import_has_no_failures(self):
        report, failed = self.run_audit("clean")
        self.assertEqual(failed, set(), msg=json.dumps(report["checks"], indent=1)[:4000])
        statuses = {c["id"]: c["status"] for c in report["checks"]}
        self.assertEqual(statuses["delete-marker-resurrection"], "pass")
        self.assertEqual(statuses["byte-reconciliation"], "pass")
        self.assertEqual(statuses["import-set-exactness"], "pass")
        # pre-existing empty-scope claim row is reported as a warning, not a failure
        self.assertEqual(statuses["scope-integrity"], "warn")

    def test_detects_byte_mismatch(self):
        _, failed = self.run_audit("byte_mismatch")
        self.assertIn("byte-reconciliation", failed)

    def test_detects_mis_scoped_new_row(self):
        report, failed = self.run_audit("mis_scope")
        self.assertIn("scope-integrity", failed)
        scoped = next(c for c in report["checks"] if c["id"] == "scope-integrity")
        self.assertTrue(scoped["data"]["unclassified"][0]["rows_new_since_pre"] >= 1)

    def test_detects_resurrected_delete_marker(self):
        report, failed = self.run_audit("resurrection")
        self.assertEqual(failed, {"delete-marker-resurrection"},
                         msg=json.dumps(report["checks"], indent=1)[:2000])

    def test_detects_dropped_native_row(self):
        _, failed = self.run_audit("dropped_native")
        self.assertIn("pre-import-preservation", failed)

    def test_detects_new_structured_claim(self):
        _, failed = self.run_audit("new_claim")
        self.assertIn("no-new-structured-claims", failed)
        self.assertIn("import-delta", failed)


    def test_detects_duplicate_payload_shortfall(self):
        report, failed = self.run_audit("duplicate_shortfall")
        self.assertEqual(failed, {"byte-reconciliation"},
                         msg=json.dumps(report["checks"], indent=1)[:2000])

    def test_detects_rescoped_pre_existing_row(self):
        report, failed = self.run_audit("rescoped_row")
        self.assertEqual(failed, {"scope-stability"},
                         msg=json.dumps(report["checks"], indent=1)[:2000])


if __name__ == "__main__":
    unittest.main()
