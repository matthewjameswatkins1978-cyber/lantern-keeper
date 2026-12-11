#!/usr/bin/env python3
"""Qualify the cloud-deploy workflow's derived expectations without deploying.

The deploy workflow deliberately derives two things from checked-in sources
instead of hard-coding them:

  * the expected D1 ``schema_version`` comes from the last migration file;
  * the expected ``tools/list`` catalogue comes from ``lantern-mcp-core``
    minus the steward-only ``lantern_access_*`` tools.

Hard-coded values drifted into both places before (``hosted-2`` while the
applied schema was ``hosted-3``; a tool count of 8 while the non-steward
catalogue is 9). This script re-derives both with the same GNU tooling the
``ubuntu-latest`` runner uses and asserts the workflow really contains those
derivations rather than literals.

Run from the repository root:

    python scripts/qualify-cloud-deploy-workflow.py

On Windows the shell snippets run through ``wsl -e bash -lc``; on Linux they run
through ``bash -lc``. Requires PyYAML (``pip install pyyaml``) to read the
workflow, and gnu grep/sed for the derivations.

Exit status 0 means: the workflow derives the schema version and the non-steward
catalogue from the sources in this commit, and both derivations produce the
values the deployed Worker and D1 schema must report.
"""

import json
import os
import re
import subprocess
import sys

WORKFLOW = ".github/workflows/lantern-cloud-deploy.yml"
CORE = "crates/lantern-mcp-core/src/lib.rs"
MIGRATIONS = "crates/lighting-store-d1/migrations"


def _shell_argv(command: str) -> list[str]:
    if os.name == "nt":
        repo = os.path.abspath(os.getcwd()).replace("\\", "/")
        drive = repo[0].lower()
        wsl_path = f"/mnt/{drive}{repo[2:]}"
        return ["wsl", "-e", "bash", "-lc", f"cd {wsl_path} && {command}"]
    return ["bash", "-lc", command]


def sh(command: str) -> str:
    result = subprocess.run(_shell_argv(command), capture_output=True, text=True)
    if result.returncode != 0:
        raise SystemExit(f"shell step failed: {command}\n{result.stderr.strip()}")
    return result.stdout


def workflow_step_run(name_prefix: str) -> str:
    import yaml

    document = yaml.safe_load(open(WORKFLOW, encoding="utf-8"))
    steps = document["jobs"]["deploy-and-prove"]["steps"]
    matches = [step for step in steps if str(step.get("name", "")).startswith(name_prefix)]
    if not matches:
        raise SystemExit(f"workflow has no step named like {name_prefix!r}")
    return matches[0]["run"]


def main() -> int:
    failures: list[str] = []

    derived_schema_output = sh(
        f"grep -ho \"VALUES ('schema_version', '[^']*')\" {MIGRATIONS}/*.sql"
    )
    lines = [line for line in derived_schema_output.splitlines() if line.strip()]
    expected_schema = ""
    if lines:
        expected_schema = lines[-1].split("'schema_version', '")[1].rstrip("')")
    print(f"derived schema_version: {expected_schema!r}")
    if expected_schema != "hosted-3":
        failures.append("the migrations in this commit do not derive schema_version hosted-3")

    reconcile = workflow_step_run("D1-direct reconcile")
    if '!= "hosted-2"' in reconcile:
        failures.append("the reconcile step still compares against the stale literal hosted-2")
    if "EXPECTED_SCHEMA" not in reconcile:
        failures.append("the reconcile step does not derive EXPECTED_SCHEMA from the migrations")

    catalogue_output = sh(
        f"grep -o '\"name\": \"lantern_[a-z_]*\"' {CORE} "
        "| sed -E 's/.*\"(lantern_[a-z_]+)\".*/\\1/' | sort -u"
    )
    all_names = [name for name in catalogue_output.split() if name]
    expected_tools = sorted(name for name in all_names if not name.startswith("lantern_access_"))
    print(f"catalogue names greppable from lantern-mcp-core: {len(all_names)}")
    print(f"expected non-steward tools: {len(expected_tools)}")
    print("expected non-steward set:", json.dumps(expected_tools))

    # The derivation must not pick up names declared outside tool_catalog().
    source = open(CORE, encoding="utf-8").read()
    body = source[source.index("pub fn tool_catalog()") :]
    following = re.search(r"\npub (fn|struct|enum|const|static) ", body[10:])
    catalog_body = body[: 10 + following.start()] if following else body
    outside = [name for name in all_names if f'"{name}"' not in catalog_body]
    if outside:
        failures.append(
            "the catalogue grep also matches names outside tool_catalog(): " + ", ".join(outside)
        )
    if "lantern_correct" not in expected_tools or "lantern_remember" not in expected_tools:
        failures.append("the expected non-steward catalogue lacks lantern_correct/lantern_remember")
    if any(name.startswith("lantern_access_") for name in expected_tools):
        failures.append("steward-only access tools leaked into the non-steward expectation")

    proof = workflow_step_run("MCP health")
    if "initialize attempt=" not in proof or "error_code=" not in proof:
        failures.append("the initialize step prints no redacted diagnostics (protocol/name/version/error_code)")
    if "mcp_status" not in proof or "transport=failure" not in proof or "last_shape" not in proof:
        failures.append("the initialize wait does not capture transport failures or label exhaustion shape")
    if "seq 1 12" not in proof:
        failures.append("the initialize step has no bounded propagation wait")
    if ".result.serverInfo.version == $version" not in proof:
        failures.append("the exact server-version assertion was weakened or removed")
    if "length == 8" in proof:
        failures.append("the proof step still asserts the stale tools/list length of 8")
    if "EXPECTED_TOOLS" not in proof:
        failures.append("the proof step does not derive EXPECTED_TOOLS from the catalogue source")

    migrations_step = workflow_step_run("Apply D1 migrations")
    backup_step = workflow_step_run("Backup D1 before migration")
    deploy_step = workflow_step_run("Deploy worker")
    rollback_step = workflow_step_run("Roll back worker traffic")
    identity_step = workflow_step_run("Assert deploy target identity")
    import yaml as _yaml
    _steps = _yaml.safe_load(open(WORKFLOW, encoding="utf-8"))["jobs"]["deploy-and-prove"]["steps"]
    _names = [str(s.get("name", "")) for s in _steps]
    if not (_names.index("Backup D1 before migration (restore gate)") < _names.index("Apply D1 migrations before deploying (ordered, idempotent)")):
        failures.append("the backup/restore gate does not run before migrations")
    if "d1 export" not in backup_step or "pre-migration-backup.sql" not in backup_step:
        failures.append("the backup gate does not export the target database to a named backup file")
    if "never downgrade" not in migrations_step or "schema_marker" not in migrations_step:
        failures.append("0001 is not guarded against replaying over an existing schema marker (downgrade risk)")
    if "EXPECTED_SCHEMA" not in migrations_step:
        failures.append("the migration step does not assert the derived schema_version afterwards")
    if "deployments list" not in deploy_step or "lantern-prior-version" not in deploy_step:
        failures.append("the deploy step does not pin the exact prior ACTIVE deployment before deploying")
    if "wrangler versions list" in deploy_step or "wrangler versions list" in rollback_step:
        failures.append("deploy/rollback still reads traffic from versions list (uploads are not traffic)")
    if deploy_step.index("wrangler deployments list") > deploy_step.index("wrangler deploy --config"):
        failures.append("the prior deployment is captured only after deploy starts")
    if "percentage" not in deploy_step or "percentage" not in rollback_step:
        failures.append("active-traffic parsing does not enforce a single 100% deployment (split/unknown must fail closed)")
    if "CURRENT_VERSION" not in rollback_step or "Traffic unchanged" not in rollback_step:
        failures.append("the rollback step does not compare live traffic against the pin before restoring")
    if 'wrangler rollback "$PRIOR_VERSION"' not in rollback_step:
        failures.append("the rollback step does not restore the exact pinned prior version")
    if "VERIFY_VERSION" not in rollback_step:
        failures.append("the rollback step does not verify active traffic after restoring")
    if "d1 export" not in backup_step or "r2 object put" not in backup_step or "restore verification failed" not in backup_step:
        failures.append("the backup gate has no durable bucket upload + restore verification")
    if "LANTERN_DEPLOY_BACKUP_R2_BUCKET" not in backup_step:
        failures.append("the backup gate does not fail closed when no durable bucket is declared")
    if "EXPECTED_WORKER_URL" not in identity_step or "!= \"$EXPECTED_WORKER_URL\"" not in identity_step:
        failures.append("the proof URL is not bound by exact equality to the declared origin")
    if "grep -Fxq" not in migrations_step:
        failures.append("known-state membership is not exact-line (grep -Fxq); newline-separated states would miss interior matches")
    if "KNOWN_STATES" not in migrations_step or "unknown/future schema_version" not in migrations_step:
        failures.append("the migration step does not reject unknown/future schema markers before mutating")
    if 'CURRENT_MARKER="$(schema_marker)" ||' not in migrations_step:
        failures.append("conditional probe failures can still be swallowed in the migration step")
    if "--remote" not in migrations_step:
        failures.append("the migration step does not target the deployed D1 instance")
    for required in ("0002_*", "0003_*"):
        if required not in migrations_step:
            failures.append(f"the migration step has no explicit guard for {required}")

    print()
    if failures:
        print("QUALIFY: FAIL")
        for failure in failures:
            print(" -", failure)
        return 1
    print("QUALIFY: PASS — the workflow derives schema_version and the non-steward catalogue from this commit")
    return 0


if __name__ == "__main__":
    sys.exit(main())
