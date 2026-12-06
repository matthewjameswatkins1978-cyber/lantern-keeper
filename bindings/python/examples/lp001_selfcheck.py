"""LP-001 offline contract self-check for the Python Plug client.

Parses the same shared fixtures as the Rust tests and asserts identical
semantics, plus local argument guards. Run from the worktree root:
    python bindings/python/examples/lp001_selfcheck.py
"""

from __future__ import annotations

import json
import pathlib
import sys

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))  # bindings/python
sys.path.insert(0, str(HERE.parent.parent))  # worktree root (fixtures resolved absolutely)

import lantern_plug as lp  # noqa: E402


def load(rel: str):
    root = HERE.parents[2]  # worktree root (bindings/python/examples -> .. -> .. -> ..)
    path = root / "fixtures" / "lp001" / rel
    with open(path, encoding="utf-8") as handle:
        return json.load(handle)


def main() -> int:
    status = lp.Status.from_payload(load("observed-live/status-result.json"))
    assert status.server == "lantern-keeper-mcp"
    assert status.version == "0.2.1"
    assert status.protocol == "2026-07-28"
    assert not status.legacy_native_write_path

    receipt = lp.RememberReceipt.from_payload(load("expected/remember-receipt.json"))
    assert receipt.envelope_version == lp.WRITE_ENVELOPE_VERSION
    assert not receipt.replayed

    search = lp.SearchResults.from_payload(load("observed-live/search-result.json"))
    assert search.count == 3  # live capture reported 3; fixture trimmed to 1
    assert len(search.results) == 1
    assert search.truncated

    source = lp.SourceRecord.from_payload(load("observed-live/get-source-result.json")["source"])
    assert source.fingerprint.startswith(source.source_id)
    assert not source.truncated

    err = lp._classify_refusal(load("observed-live/forbidden-write-tool-result.json"))
    assert isinstance(err, lp.Forbidden)
    assert "lacks write permission" in err.message

    err_scope = lp._classify_refusal(load("observed-live/forbidden-scope-tool-result.json"))
    assert isinstance(err_scope, lp.Forbidden)

    err_conflict = lp._classify_rpc_error(409, load("expected/idempotency-conflict-error.json")["error"])
    assert isinstance(err_conflict, lp.IdempotencyConflict)

    empty = lp.SearchResults.from_payload(load("observed-live/empty-search-discrepancy.json"))
    assert empty.count == 3  # pinned discrepancy: nonsense query, unrelated hits

    # Negative wire-boundary fixtures (shared with the Rust tests).
    wrong_id = load("expected/negative/wrong-rpc-id.json")
    try:
        lp.check_envelope(wrong_id, 1)
        raise AssertionError("envelope with mismatched id was accepted")
    except lp.ProtocolError:
        pass

    malformed = load("expected/negative/malformed-envelope.json")
    try:
        lp.check_envelope(malformed, 1)
        raise AssertionError("malformed envelope was accepted")
    except lp.ProtocolError:
        pass

    is_err_fixture = load("expected/negative/is-error-not-boolean.json")
    try:
        lp.tool_is_error(is_err_fixture)
        raise AssertionError("string isError was coerced")
    except lp.ProtocolError:
        pass

    bad_search = load("expected/negative/search-wrong-field-types.json")
    try:
        lp.SearchResults.from_payload(bad_search)
        raise AssertionError("string counts were coerced into integers")
    except lp.ProtocolError:
        pass

    redirect_doc = load("expected/negative/refuse-redirect.json")
    assert str(redirect_doc["expected_client_behaviour"]).startswith("refuse")

    # Scope immutability: caller mutation after construction must not leak.
    mutable_scope = {"project": "lantern"}
    scoped_client = lp.PlugClient("http://127.0.0.1:1/mcp", "t", mutable_scope)
    mutable_scope["project"] = "evil"
    assert scoped_client.scope["project"] == "lantern", "scope was aliased, not copied"

    client = lp.PlugClient("http://127.0.0.1:1/mcp", "test-token", {"project": "lantern"})
    for content, key in [("x", "k" * 129), ("x", "a|b"), ("   ", "ok")]:
        try:
            client.remember(content, key)
        except lp.Invalid:
            pass
        else:
            raise AssertionError(f"guard did not fire for {(content[:8], key[:8])}")

    print("python contract self-check: OK (7 fixture groups + 3 guards)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
