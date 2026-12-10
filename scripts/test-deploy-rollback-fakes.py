#!/usr/bin/env python3
"""Exercise the workflow's deploy/rollback step bodies against a fake wrangler.

No live Cloudflare calls: a bash shim named ``wrangler`` backed by a state
file emulates exactly the three verbs the steps use (``versions list``,
``deploy``, ``rollback``). The extracted step bodies are the workflow's own
``run:`` text, unmodified. Cases:

  1. post-change: deploy moves traffic v1 -> v2-new; rollback must restore
     the pinned prior v1 (``wrangler rollback v1`` called, current == v1).
  2. no-change:   deploy runs but traffic stays on the pinned prior version;
     rollback must be a no-op (no ``wrangler rollback`` call at all) — a
     failed deploy that never changed traffic must not revert a healthy
     unchanged deployment.
  3. no-marker:   rollback step with no pin present (deploy never started)
     exits 0 and calls nothing.

Run on Linux or under WSL bash (needs python3 + PyYAML + jq):

    python3 scripts/test-deploy-rollback-fakes.py
"""

import os
import shutil
import subprocess
import sys
import tempfile

WORKFLOW = ".github/workflows/lantern-cloud-deploy.yml"

FAKE_WRANGLER = """#!/usr/bin/env bash
set -u
state_dir="$FAKE_STATE_DIR"
cmd="${1:-}"
case "$cmd" in
  versions)
    printf '[{"id":"%s"}]\\n' "$(cat "$state_dir/current")"
    ;;
  deploy)
    echo "deploy" >> "$state_dir/calls.log"
    if [ "${FAKE_DEPLOY_CHANGES:-0}" = "1" ]; then
      printf 'v2-new\\n' > "$state_dir/current"
    fi
    ;;
  rollback)
    echo "rollback $2" >> "$state_dir/calls.log"
    printf '%s\\n' "$2" > "$state_dir/current"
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

        def reset(current: str, changes: str) -> dict:
            with open(os.path.join(state, "current"), "w") as fh:
                fh.write(current)
            with open(os.path.join(state, "calls.log"), "w") as fh:
                fh.write("")
            for f in os.listdir(runner_temp):
                os.remove(os.path.join(runner_temp, f))
            env = dict(base_env)
            env["FAKE_DEPLOY_CHANGES"] = changes
            return env

        def current() -> str:
            return open(os.path.join(state, "current")).read().strip()

        def calls() -> str:
            return open(os.path.join(state, "calls.log")).read()

        # Case 1: post-change -> pinned restore.
        env = reset("v1-prior", "1")
        r = run_body(deploy_body, td, env)
        if r.returncode != 0 or current() != "v2-new":
            failures.append(f"case1 deploy body failed or did not move traffic: {r.stdout} {r.stderr}")
        r = run_body(rollback_body, td, env)
        if r.returncode != 0 or current() != "v1-prior" or "rollback v1-prior" not in calls():
            failures.append(
                f"case1 rollback did not restore pinned prior: rc={r.returncode} current={current()} calls={calls()!r} out={r.stdout!r} err={r.stderr!r}"
            )

        # Case 2: no-change -> rollback must be a no-op.
        env = reset("v1-prior", "0")
        r = run_body(deploy_body, td, env)
        if r.returncode != 0 or current() != "v1-prior":
            failures.append(f"case2 deploy body failed: {r.stdout} {r.stderr}")
        r = run_body(rollback_body, td, env)
        if r.returncode != 0 or "rollback" in calls() and "rollback v" in calls() or "Traffic unchanged" not in r.stdout:
            failures.append(
                f"case2 rollback was not a no-op: rc={r.returncode} current={current()} calls={calls()!r} out={r.stdout!r} err={r.stderr!r}"
            )
        if "rollback v" in calls():
            failures.append("case2 unexpectedly invoked wrangler rollback on unchanged traffic")

        # Case 3: no marker -> no-op exit 0.
        env = reset("v1-prior", "1")
        r = run_body(rollback_body, td, env)
        if r.returncode != 0 or "rollback v" in calls():
            failures.append(f"case3 no-marker rollback misbehaved: rc={r.returncode} calls={calls()!r} err={r.stderr!r}")

    if failures:
        print("FAKE ROLLBACK TESTS: FAIL")
        for f in failures:
            print(" -", f)
        return 1
    print("FAKE ROLLBACK TESTS: PASS (post-change restores pinned prior; no-change is a no-op; no-marker is a no-op)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
