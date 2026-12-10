#!/usr/bin/env python3
"""Exercise deploy/rollback step bodies against a fake wrangler (deployments model).

No live Cloudflare calls. A bash shim named ``wrangler`` backed by state files
emulates the verbs the steps use, with the real wrangler semantics that matter
here (verified against installed wrangler 4.168 source: ``deployments list
--json`` prints deployments with ``versions: [{version_id, percentage}]``;
``versions list`` prints UPLOADED versions, most recent first — an uploaded
version is NOT traffic):

  * ``deployments list --config ... --json`` -> active deployment(s) from state
  * ``deploy`` -> always uploads v2-new; moves traffic to it only when
    FAKE_DEPLOY_CHANGES=1 (a new deployment at 100%)
  * ``versions list`` -> most recent UPLOAD (v2-new after any deploy) — the trap
  * ``rollback <version-id>`` -> appends a deployment serving that version

Cases (extracted workflow ``run:`` bodies, unmodified):
  1. post-change: deploy moves traffic v1 -> v2-new; rollback restores the
     pinned prior v1 and post-rollback verification sees v1 active.
  2. upload-only: deploy uploads v2-new but traffic stays on v1 (versions
     list now shows v2-new first); rollback must be a NO-OP — unchanged
     active traffic is detected from deployments, not uploads.
  3. no-marker: rollback with no pin exits 0, calls nothing.
  4. split traffic at deploy time: deploy step refuses (exit != 0) and never
     calls deploy.

Run on Linux or under WSL bash (needs python3 + PyYAML + jq):

    python3 scripts/test-deploy-rollback-fakes.py
"""

import os
import shutil
import subprocess
import sys
import tempfile

WORKFLOW = ".github/workflows/lantern-cloud-deploy.yml"

FAKE_WRANGLER = r"""#!/usr/bin/env bash
set -u
state_dir="$FAKE_STATE_DIR"
cmd="${1:-} ${2:-}"
case "$cmd" in
  "deployments list")
    if [ "${FAKE_SPLIT:-0}" = "1" ]; then
      printf '[{"created_on":"2026-01-01T00:00:00Z","versions":[{"version_id":"%s","percentage":50},{"version_id":"v-other","percentage":50}]}]\n' "$(cat "$state_dir/current")"
    elif [ -f "$state_dir/deployed" ]; then
      printf '[{"created_on":"2026-01-01T00:00:00Z","versions":[{"version_id":"%s","percentage":100}]}]\n' "$(cat "$state_dir/current")"
    else
      printf '[{"created_on":"2026-01-01T00:00:00Z","versions":[{"version_id":"%s","percentage":100}]}]\n' "$(cat "$state_dir/current")"
    fi
    ;;
  "versions list")
    if [ -f "$state_dir/uploaded" ]; then
      printf '[{"id":"%s"}]\n' "$(cat "$state_dir/uploaded")"
    else
      printf '[{"id":"%s"}]\n' "$(cat "$state_dir/current")"
    fi
    ;;
  deploy*)
    echo "deploy" >> "$state_dir/calls.log"
    printf 'v2-new\n' > "$state_dir/uploaded"
    if [ "${FAKE_DEPLOY_CHANGES:-0}" = "1" ]; then
      printf 'v2-new\n' > "$state_dir/current"
    fi
    ;;
  rollback*)
    echo "rollback $2" >> "$state_dir/calls.log"
    printf '%s\n' "$2" > "$state_dir/current"
    ;;
  *)
    echo "fake wrangler: unexpected args: $*" >&2
    exit 9
    ;;
esac
"""


def step_body(name_prefix: str) -> str:
    import yaml

    doc = yaml.safe_load(open(WORKFLOW, encoding="utf-8"))
    steps = doc["jobs"]["deploy-and-prove"]["steps"]
    for step in steps:
        if str(step.get("name", "")).startswith(name_prefix):
            return step["run"]
    raise SystemExit(f"no step named like {name_prefix!r}")


def run_body(body: str, work: str, env_extra: dict) -> subprocess.CompletedProcess:
    script = os.path.join(work, "step.sh")
    with open(script, "w", encoding="utf-8") as fh:
        fh.write(body)
    env = dict(os.environ)
    env.update(env_extra)
    return subprocess.run(["bash", script], capture_output=True, text=True, env=env)


def main() -> int:
    if shutil.which("bash") is None or shutil.which("jq") is None:
        print("requires bash and jq on PATH")
        return 2
    deploy_body = step_body("Deploy worker")
    rollback_body = step_body("Roll back worker traffic")
    failures: list[str] = []

    with tempfile.TemporaryDirectory(prefix="deploy-fakes-") as td:
        state = os.path.join(td, "state")
        runner_temp = os.path.join(td, "runner")
        bin_dir = os.path.join(td, "bin")
        for d in (state, runner_temp, bin_dir):
            os.makedirs(d)
        shim = os.path.join(bin_dir, "wrangler")
        with open(shim, "w", encoding="utf-8") as fh:
            fh.write(FAKE_WRANGLER)
        os.chmod(shim, 0o755)
        base_env = {
            "PATH": bin_dir + os.pathsep + os.environ.get("PATH", ""),
            "FAKE_STATE_DIR": state,
            "RUNNER_TEMP": runner_temp,
            "GITHUB_SHA": "fake-sha",
            "GITHUB_STEP_SUMMARY": os.path.join(td, "summary.txt"),
        }

        def reset(current: str, changes: str, split: str = "0") -> dict:
            with open(os.path.join(state, "current"), "w") as fh:
                fh.write(current)
            with open(os.path.join(state, "calls.log"), "w") as fh:
                fh.write("")
            for f in ("uploaded", "deployed"):
                p = os.path.join(state, f)
                if os.path.exists(p):
                    os.remove(p)
            for f in os.listdir(runner_temp):
                os.remove(os.path.join(runner_temp, f))
            env = dict(base_env)
            env["FAKE_DEPLOY_CHANGES"] = changes
            env["FAKE_SPLIT"] = split
            return env

        def current() -> str:
            return open(os.path.join(state, "current")).read().strip()

        def calls() -> str:
            return open(os.path.join(state, "calls.log")).read()

        # Case 1: post-change -> pinned restore + verification.
        env = reset("v1-prior", "1")
        r = run_body(deploy_body, td, env)
        if r.returncode != 0 or current() != "v2-new":
            failures.append(f"case1 deploy failed/did not move traffic: rc={r.returncode} {r.stdout} {r.stderr}")
        r = run_body(rollback_body, td, env)
        if r.returncode != 0 or current() != "v1-prior" or "rollback v1-prior" not in calls():
            failures.append(
                f"case1 rollback did not restore+verify pinned prior: rc={r.returncode} current={current()} calls={calls()!r} out={r.stdout!r} err={r.stderr!r}"
            )

        # Case 2: upload-only (versions list trap) -> deployments unchanged -> no-op.
        env = reset("v1-prior", "0")
        r = run_body(deploy_body, td, env)
        if r.returncode != 0 or current() != "v1-prior":
            failures.append(f"case2 deploy failed: rc={r.returncode} {r.stdout} {r.stderr}")
        if not os.path.exists(os.path.join(state, "uploaded")):
            failures.append("case2 fake deploy did not upload (trap not armed)")
        r = run_body(rollback_body, td, env)
        if r.returncode != 0 or "Traffic unchanged" not in r.stdout:
            failures.append(f"case2 rollback not a clean no-op: rc={r.returncode} out={r.stdout!r} err={r.stderr!r}")
        if "rollback v" in calls() or current() != "v1-prior":
            failures.append(f"case2 unexpectedly rolled back unchanged traffic: calls={calls()!r} current={current()}")

        # Case 3: no marker -> no-op exit 0.
        env = reset("v1-prior", "1")
        r = run_body(rollback_body, td, env)
        if r.returncode != 0 or "rollback v" in calls():
            failures.append(f"case3 no-marker rollback misbehaved: rc={r.returncode} calls={calls()!r} err={r.stderr!r}")

        # Case 4: split traffic at capture -> deploy refuses, never deploys.
        env = reset("v1-prior", "1", split="1")
        r = run_body(deploy_body, td, env)
        if r.returncode == 0 or "deploy\n" in calls():
            failures.append(f"case4 split traffic was not refused: rc={r.returncode} calls={calls()!r} out={r.stdout!r}")

    if failures:
        print("FAKE ROLLBACK TESTS: FAIL")
        for f in failures:
            print(" -", f)
        return 1
    print("FAKE ROLLBACK TESTS: PASS (post-change restores pinned prior+verified; upload-only no-op; no-marker no-op; split refused pre-deploy)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
