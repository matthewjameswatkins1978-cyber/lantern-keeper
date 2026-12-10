#!/usr/bin/env python3
"""Test the workflow's known-schema-state gate using its extracted shell text.

Extracts the actual ``KNOWN_STATES`` derivation + ``marker_is_known`` check
from the migration step of ``lantern-cloud-deploy.yml`` and executes it under
bash for every marker the checked-in migrations define, plus unknown/future
markers. This guards the exact-line membership semantics (KNOWN_STATES is
newline-separated; a space-padded case pattern misses interior states).

Run on Linux or under WSL bash:  python3 scripts/test-known-schema-states.py
"""

import os
import shutil
import subprocess
import sys

WORKFLOW = ".github/workflows/lantern-cloud-deploy.yml"
MIGRATIONS = "crates/lighting-store-d1/migrations"


def extract_region() -> str:
    import yaml

    doc = yaml.safe_load(open(WORKFLOW, encoding="utf-8"))
    steps = doc["jobs"]["deploy-and-prove"]["steps"]
    body = next(s["run"] for s in steps if str(s.get("name", "")).startswith("Apply D1 migrations"))
    lines = body.splitlines()
    start = next(i for i, l in enumerate(lines) if l.strip().startswith("KNOWN_STATES="))
    end = next(i for i, l in enumerate(lines) if "pre-migration schema marker" in l)
    return "\n".join(lines[start:end])


def main() -> int:
    if shutil.which("bash") is None or shutil.which("grep") is None:
        print("requires bash and grep on PATH")
        return 2
    region = extract_region()
    if "grep -Fxq" not in region:
        print("FAIL: extracted region does not use exact-line membership (grep -Fxq)")
        return 1
    mig_abs = os.path.abspath(MIGRATIONS)
    cases = [
        ("hosted-1", True),
        ("hosted-2", True),
        ("hosted-3", True),
        ("hosted-9", False),
        ("hosted-3 ", False),  # trailing space is a different (unknown) marker
        ("HOSTED-3", False),
        ("", True),  # absent marker never enters the check (fresh DB)
    ]
    failures = []
    for marker, should_pass in cases:
        script = (
            f'MIGRATIONS_DIR="{mig_abs}"\n'
            f'CURRENT_MARKER="{marker}"\n'
            + region
            + '\necho "RESULT: allowed"\n'
        )
        r = subprocess.run(["bash", "-c", script], capture_output=True, text=True)
        allowed = r.returncode == 0 and "RESULT: allowed" in r.stdout
        status = "ok" if allowed == should_pass else "MISMATCH"
        if status != "ok":
            failures.append(f"marker={marker!r}: allowed={allowed} want={should_pass} rc={r.returncode} out={r.stdout!r} err={r.stderr!r}")
        print(f"marker={marker!r}: allowed={allowed} (want {should_pass}) {status}")
    if failures:
        print("KNOWN-STATE TESTS: FAIL")
        for f in failures:
            print(" -", f)
        return 1
    print("KNOWN-STATE TESTS: PASS (all derived states allowed; unknown/future refused from extracted workflow shell)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
