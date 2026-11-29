# LK-IMPORT-AUDIT-001 — Lane A import reconciliation auditor

Independent, read-only reconciliation of the five imported Basic Memory scopes
against the archive manifests and the fresh production export captured at the
final import (SHA-256 pinned in the acceptance receipt).

- `audit_import.py` — deterministic auditor. Restores the pre/post SQL exports
  into an isolated scratch directory and runs 22 checks: snapshot integrity,
  restore health, preserved-row counts, import delta, no-new-structured-claims,
  archive manifests, history exception, byte reconciliation, import-set
  exactness, projection exactness, scope integrity, scope stability, pre-import preservation,
  delete-marker resurrection, identity/duplicates, orphans, relationship
  accounting, rehearsal mapping, evidence hashes, archive-copy parity, timestamps, off-device backup evidence. Emits a JSON report and
  non-zero exit on any failing check. Never writes to production or to the
  evidence directory.
- `test_audit_import.py` — unit tests on fully synthetic fixtures (no private
  data): proves a clean import passes and that seven defect classes are detected
  (byte mismatch, duplicate-payload multiset shortfall, mis-scoped new row,
  rescoped pre-existing row, resurrected delete marker, dropped native row,
  new structured claim).

Usage:

```text
python audit_import.py --private-dir <LK-FINAL-MIGRATION-001 evidence dir> \
    --out report.json [--scratch <dir>]
python -m unittest test_audit_import -v
```

Generated artifacts are excluded from Git on purpose:

- `report-*.json` — may contain private note paths; keep local, quote only
  counts/hashes in shared channels.
- `scratch/` — restored SQLite copies of private exports.

Scope: audit and report only. Correction candidates produced by the tool are
proposals for owner approval, never applied by this lane.
