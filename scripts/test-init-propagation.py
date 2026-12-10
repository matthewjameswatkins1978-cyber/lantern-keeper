#!/usr/bin/env python3
"""Regression harness for the deploy proof's initialize step (LK-REL-030-INIT-001).

Root cause guarded here: a deploy reaches edges asynchronously, so the first
initialize after `wrangler deploy` can be answered by the PRIOR deployment
(well-formed result, stale version) — the 2026-12-10 22:18 failure died on
the version assert ~0.4s after deploy with no diagnosis printed.

This harness extracts the actual step-1 shell from the workflow (mcp_call +
mcp_status + the == 1. health/version block) and runs it against a fake
curl/cargo:
  1. stale-version then fresh-version     -> retries, then passes exactly
  2. auth error JSON (error.code present) -> fails IMMEDIATELY (1 call), with
                                             redacted diagnostics printed
  3. stale-version forever                -> fails after the bounded attempts,
                                             labelled with attempts + shape
  4. transport failure then fresh         -> retries within the bound, passes
No assertion is weakened: protocol/name/version equality is still required
at the end of every case that should pass. Passing proves one edge reached
the new version at one moment — not global propagation.

Run on Linux or under WSL bash:  python3 scripts/test-init-propagation.py
"""

import os
import shutil
import subprocess
import sys
import tempfile

WORKFLOW = ".github/workflows/lantern-cloud-deploy.yml"

FAKE_CURL = r"""#!/usr/bin/env bash
# Emulates the subset of curl the step uses: -o <file> body sink,
# -w '%{http_code}' code print, exit 7 on TRANSPORT_FAIL responses.
n=$(cat "$FAKE_STATE_DIR/calls" 2>/dev/null || echo 0)
n=$((n + 1))
printf '%s' "$n" > "$FAKE_STATE_DIR/calls"
line=$(sed -n "${n}p" "$FAKE_STATE_DIR/responses")
if [ "$line" = "TRANSPORT_FAIL" ]; then
  exit 7
fi
code=$(printf '%s' "$line" | cut -f1)
body=$(printf '%s' "$line" | cut -f2-)
out_file=""
want_code=0
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out_file="$2"; shift 2 ;;
    -w) want_code=1; shift 2 ;;
    *) shift ;;
  esac
done
if [ -n "$out_file" ]; then
  printf '%s' "$body" > "$out_file"
fi
if [ "$want_code" = "1" ]; then
  printf '%s' "$code"
else
  printf '%s\n' "$body"
fi
"""
FAKE_CARGO = r"""#!/usr/bin/env bash
printf '{"packages":[{"name":"lantern-mcp-core","version":"0.3.0"}]}\n'
"""
FAKE_SLEEP = "#!/usr/bin/env bash\nexit 0\n"

OLD = '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2026-07-28","serverInfo":{"name":"lantern-keeper-mcp","version":"0.2.1"}}}'
NEW = '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2026-07-28","serverInfo":{"name":"lantern-keeper-mcp","version":"0.3.0"}}}'
AUTH_ERR = '{"jsonrpc":"2.0","id":null,"error":{"code":-32001,"message":"unauthorized","data":{"typed":"auth"}}}'


def step1_block() -> str:
    import yaml

    doc = yaml.safe_load(open(WORKFLOW, encoding="utf-8"))
    steps = doc["jobs"]["deploy-and-prove"]["steps"]
    body = next(s["run"] for s in steps if str(s.get("name", "")).startswith("MCP health"))
    lines = body.splitlines()
    start = next(i for i, l in enumerate(lines) if l.startswith("mcp_call()"))
    end = next(i for i, l in enumerate(lines) if 'echo "server version:' in l)
    return "\n".join(lines[start : end + 1])


def main() -> int:
    if shutil.which("bash") is None or shutil.which("jq") is None:
        print("requires bash and jq")
        return 2
    block = step1_block()
    failures: list[str] = []

    with tempfile.TemporaryDirectory(prefix="init-prop-") as td:
        bin_dir = os.path.join(td, "bin")
        state = os.path.join(td, "state")
        os.makedirs(bin_dir)
        os.makedirs(state)
        for name, content in (("curl", FAKE_CURL), ("cargo", FAKE_CARGO), ("sleep", FAKE_SLEEP)):
            p = os.path.join(bin_dir, name)
            open(p, "w").write(content)
            os.chmod(p, 0o755)
        script = os.path.join(td, "step1.sh")
        open(script, "w").write("set -euo pipefail\n" + block + "\n")

        def run(responses: list[str]):
            # Each line: "<http_code>\t<body>" or "TRANSPORT_FAIL".
            open(os.path.join(state, "responses"), "w").write("\n".join(responses) + "\n")
            open(os.path.join(state, "calls"), "w").write("0")
            env = dict(os.environ)
            env["PATH"] = bin_dir + os.pathsep + env.get("PATH", "")
            env["FAKE_STATE_DIR"] = state
            env["LANTERN_WORKER_URL"] = "https://example.invalid"
            env["LANTERN_MCP_DEPLOY_TOKEN"] = "fake"
            r = subprocess.run(["bash", script], capture_output=True, text=True, env=env)
            calls = int(open(os.path.join(state, "calls")).read() or 0)
            return r, calls

        # Case 1: stale then fresh.
        r, calls = run([f"200\t{OLD}", f"200\t{NEW}"])
        if r.returncode != 0 or "server version: 0.3.0" not in r.stdout or calls != 2:
            failures.append(f"case1 stale->fresh: rc={r.returncode} calls={calls} out={r.stdout!r} err={r.stderr!r}")
        if "version=0.2.1" not in r.stdout or "error_code=none" not in r.stdout or "http=200" not in r.stdout:
            failures.append(f"case1 diagnostics missing: out={r.stdout!r}")

        # Case 2: auth error -> immediate fail, 1 call, diagnostics printed.
        r, calls = run([f"401\t{AUTH_ERR}", f"200\t{NEW}"])
        if r.returncode == 0 or calls != 1 or "error_code=-32001" not in r.stdout or "http=401" not in r.stdout:
            failures.append(f"case2 auth-error: rc={r.returncode} calls={calls} out={r.stdout!r} err={r.stderr!r}")

        # Case 3: stale forever -> bounded fail after 12 attempts, labelled.
        r, calls = run([f"200\t{OLD}"] * 12)
        if r.returncode == 0 or calls != 12 or "version mismatch after attempts=12 last_shape=stale-version" not in (r.stdout + r.stderr):
            failures.append(f"case3 exhausted: rc={r.returncode} calls={calls} out={r.stdout!r} err={r.stderr!r}")

        # Case 4: transport failure then fresh.
        r, calls = run(["TRANSPORT_FAIL", f"200\t{NEW}"])
        if r.returncode != 0 or "server version: 0.3.0" not in r.stdout or calls != 2 or "transport=failure" not in r.stdout:
            failures.append(f"case4 transport->fresh: rc={r.returncode} calls={calls} out={r.stdout!r} err={r.stderr!r}")

    if failures:
        print("INIT PROPAGATION TESTS: FAIL")
        for f in failures:
            print(" -", f)
        return 1
    print("INIT PROPAGATION TESTS: PASS (stale->fresh retries; auth immediate-fails with diagnostics; stale-forever bounded-fails labelled; transport retries within bound)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
