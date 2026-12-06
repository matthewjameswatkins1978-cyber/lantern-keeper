"""LP-001 proof consumer: a fresh tiny non-AI program writing and reading back.

Owner-direction proof (source 16ec8ae45a60ce6bfcf95d91e8bfb8d9): a fresh tiny
non-AI program can write and read back an exact record with a distinct
identity in an authorised scope using minimal code, and another tool can
retrieve it.

Usage (read-only mode needs no write permission):

    set LANTERN_PLUG_ENDPOINT=https://.../mcp
    set LANTERN_PLUG_TOKEN=<existing authorised credential>
    python bindings/python/examples/lp001_proof.py

The script never prints the token. Steps:

1. status            — connect and read bootstrap facts
2. recall            — bounded search for an existing record
3. exact readback    — get_source on a hit; compare full content
4. remember + replay — only if the credential may write; otherwise prints the
                       typed denial and exits 0 (denial is evidence too).
"""

from __future__ import annotations

import hashlib
import os
import sys
import time

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

from lantern_plug import (  # noqa: E402
    Forbidden,
    PlugClient,
    PlugError,
    RememberReceipt,
)


def main() -> int:
    endpoint = os.environ.get("LANTERN_PLUG_ENDPOINT")
    token = os.environ.get("LANTERN_PLUG_TOKEN")
    if not endpoint or not token:
        print("Set LANTERN_PLUG_ENDPOINT and LANTERN_PLUG_TOKEN.", file=sys.stderr)
        return 2
    scope = {"project": os.environ.get("LANTERN_PLUG_SCOPE_PROJECT", "lantern")}
    client = PlugClient(endpoint, token, scope)

    timings: dict[str, float] = {}

    started = time.perf_counter()
    status = client.status()
    timings["status_ms"] = (time.perf_counter() - started) * 1000
    print(f"1. status: server={status.server} version={status.version} "
          f"protocol={status.protocol} schema={status.schema_version}")
    if status.legacy_native_write_path:
        print("   WARNING: legacy native write path reported; not the keyed hosted contract.")

    started = time.perf_counter()
    results = client.search("Lantern Plug", limit=3)
    timings["search_ms"] = (time.perf_counter() - started) * 1000
    print(f"2. recall: count={results.count} truncated={results.truncated} "
          f"candidates={results.candidate_count}")
    if not results.results:
        print("   no candidates; stopping before readback")
        return 0
    target = results.results[0]

    started = time.perf_counter()
    source = client.get_source(target["source_id"])
    timings["get_source_ms"] = (time.perf_counter() - started) * 1000
    fingerprint_prefix_ok = source.fingerprint.startswith(source.source_id)
    print(f"3. exact readback: source_id={source.source_id} "
          f"bytes={source.content_bytes} truncated={source.truncated} "
          f"fingerprint-prefix-ok={fingerprint_prefix_ok}")

    key = "lp-001-py-proof-" + hashlib.sha256(
        f"{os.getpid()}-{time.time_ns()}".encode()
    ).hexdigest()[:12]
    content = ("LP-001 synthetic proof note from the tiny Python consumer "
               f"(key {key}). Synthetic test material, not workshop knowledge.")
    print(f"4. remember: key={key}")
    started = time.perf_counter()
    try:
        receipt = client.remember(content, key)
        timings["remember_ms"] = (time.perf_counter() - started) * 1000
        print(f"   receipt: receipt_id={receipt.receipt_id} source_id={receipt.source_id} "
              f"envelope={receipt.envelope_version} replayed={receipt.replayed}")

        replay = client.remember(content, key)
        if not replay.replayed:
            print("   FAIL: identical retry did not report replayed=true", file=sys.stderr)
            return 1
        if replay.receipt_id != receipt.receipt_id:
            print("   FAIL: replay returned a different receipt", file=sys.stderr)
            return 1
        print(f"   replay ok: same receipt {replay.receipt_id}, replayed=true")

        readback = client.get_source(receipt.source_id)
        if not readback.exact_matches(content):
            print("   FAIL: exact readback does not match written content", file=sys.stderr)
            return 1
        print("   exact readback ok: content matches byte-for-byte")
    except Forbidden as denial:
        timings["remember_denied_ms"] = (time.perf_counter() - started) * 1000
        print(f"   typed denial (evidence): typed={denial.typed} message={denial.message}")
        print("   write-capable credential not provisioned for this principal; "
              "see docs/LANTERN_PLUG_INVENTORY.md for the documented gap.")
        return 0

    print("timings: " + ", ".join(f"{name}={value:.0f}ms" for name, value in timings.items()))
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except PlugError as error:
        print(f"plug error: typed={error.typed} message={error.message}", file=sys.stderr)
        sys.exit(1)
