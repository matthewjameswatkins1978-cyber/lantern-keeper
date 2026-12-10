#!/usr/bin/env python3
"""ACCESS-001 local preview driver — full managed-grant lifecycle against
`wrangler dev --local` (miniflare). Reversible preview per contract 9.4:
zero production contact, synthetic bearers read from local files (raw
values are never printed or written to the transcript).

Usage:
  python access001_preview.py --endpoint http://127.0.0.1:8799/mcp \
      --secrets-dir <worktree>/apps/lighting-worker/.preview-secrets \
      --out <transcript.json>

Exit code 0 only when every assertion passes.
"""

import argparse
import hashlib
import json
import os
import sys
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier

checks = []
transcript = []


def check(label, condition, detail=""):
    record = {"check": label, "pass": bool(condition), "detail": detail}
    checks.append(record)
    transcript.append(record)
    suffix = f" — {detail}" if detail else ""
    print(f"{'PASS' if condition else 'FAIL'}  {label}{suffix}")


def rpc(endpoint, bearer, method, params, req_id):
    payload = json.dumps(
        {"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}
    ).encode("utf-8")
    request = urllib.request.Request(
        endpoint,
        data=payload,
        headers={"Content-Type": "application/json", "Authorization": f"Bearer {bearer}"},
    )
    try:
        with urllib.request.urlopen(request, timeout=20) as response:
            status, body = response.status, response.read()
    except urllib.error.HTTPError as error:
        status, body = error.code, error.read()
    try:
        envelope = json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        envelope = {"raw": body.decode("utf-8", errors="replace")[:400]}
    transcript.append(
        {"http": status, "method": method, "response": envelope}
    )
    return status, envelope


def call_tool(endpoint, bearer, name, arguments, req_id):
    return rpc(endpoint, bearer, "tools/call", {"name": name, "arguments": arguments}, req_id)


def tool_text(envelope):
    result = envelope.get("result") or {}
    content = result.get("content") or [{}]
    try:
        return json.loads(content[0].get("text", "{}"))
    except (KeyError, json.JSONDecodeError):
        return {}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--endpoint", required=True)
    parser.add_argument("--secrets-dir", required=True)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()

    def bearer(name):
        with open(os.path.join(args.secrets_dir, f"{name}.txt"), encoding="utf-8") as handle:
            return handle.read().strip()

    steward = bearer("steward")
    reader = bearer("reader")
    agent = bearer("agent")
    agent_digest = hashlib.sha256(agent.encode("utf-8")).hexdigest()
    rid = 100

    # S1: legacy steward authenticates pre-cutover (deployment secret path).
    status, envelope = call_tool(args.endpoint, steward, "lantern_status", {}, rid)
    rid += 1
    text = tool_text(envelope)
    check(
        "S1 legacy steward status via pre-cutover path (schema hosted-3)",
        status == 200 and text.get("server") == "lantern-keeper-mcp"
        and text.get("schema_version") == "hosted-3",
        f"http={status} schema={text.get('schema_version')}",
    )

    # S2: steward tool visibility (all three access tools, 11 total).
    status, envelope = rpc(args.endpoint, steward, "tools/list", {}, rid)
    rid += 1
    names = [t.get("name") for t in (envelope.get("result") or {}).get("tools", [])]
    access_names = [n for n in names if n and n.startswith("lantern_access_")]
    check(
        "S2 steward sees all four access tools (12 total)",
        status == 200 and len(access_names) == 4 and len(names) == 12,
        f"http={status} total={len(names)} access={sorted(access_names)}",
    )

    # S3: create the managed principal — conversational surface only:
    # grants and state, NO credential material, NO digest outputs, NO role
    # (binding split, Lucy HOLD 2026-12-06).
    set_args = {
        "principal": "preview-agent",
        "grants": [{"scope": {"project": "lantern"}, "can_read": True, "can_write": True}],
        "revision": 0,
        "idempotency_key": "preview-key-1",
    }
    status, envelope = call_tool(args.endpoint, steward, "lantern_access_set", set_args, rid)
    rid += 1
    receipt = tool_text(envelope)
    first_receipt_id = receipt.get("receipt_id")
    leak_keys = [
        key for key in ("bind_tokens", "bound_credential_digests",
                        "revoked_credential_digests", "workshop_steward")
        if key in receipt
    ]
    check(
        "S3 access_set creates principal rev 1 with grant-only receipt (no credential/role keys)",
        status == 200 and not (envelope.get("result") or {}).get("isError")
        and receipt.get("revision") == 1 and receipt.get("replayed") is False
        and leak_keys == [],
        f"http={status} revision={receipt.get('revision')} leaked_keys={leak_keys}",
    )

    # S3b: dedicated binding surface — DIGEST only, raw bearer never sent.
    bind_args = {
        "principal": "preview-agent",
        "bind_digests": [agent_digest],
        "revision": 1,
        "idempotency_key": "preview-bind-1",
    }
    status, envelope = call_tool(
        args.endpoint, steward, "lantern_access_bind_credential", bind_args, rid
    )
    rid += 1
    bind_receipt = tool_text(envelope)
    check(
        "S3b bind_credential binds digest at revision 2 (digest-only args)",
        status == 200 and not (envelope.get("result") or {}).get("isError")
        and bind_receipt.get("revision") == 2
        and bind_receipt.get("bound_digests") == [agent_digest],
        f"http={status} revision={bind_receipt.get('revision')}",
    )

    # S4: byte-identical replay of the same key + payload.
    status, envelope = call_tool(args.endpoint, steward, "lantern_access_set", set_args, rid)
    rid += 1
    replay = tool_text(envelope)
    check(
        "S4 replayed mutation returns original receipt (replayed=true, same id)",
        status == 200 and replay.get("replayed") is True
        and replay.get("receipt_id") == first_receipt_id,
        f"http={status} replayed={replay.get('replayed')} same_id={replay.get('receipt_id') == first_receipt_id}",
    )

    # S5: conversational readback includes binding metadata.
    status, envelope = call_tool(
        args.endpoint, steward, "lantern_access_get", {"principal": "preview-agent"}, rid
    )
    rid += 1
    readback = tool_text(envelope)
    credentials = readback.get("credentials") or []
    grants = readback.get("grants") or []
    check(
        "S5 access_get readback: active, rev 2, grant r/w, binding metadata",
        status == 200 and readback.get("state") == "active"
        and readback.get("revision") == 2
        and len(credentials) == 1
        and set(credentials[0]) == {"state", "created_at"}
        and credentials[0].get("state") == "active"
        and grants == [{"scope_json": '{"project":"lantern"}', "can_read": 1, "can_write": 1}],
        f"http={status} state={readback.get('state')} grants={grants}",
    )

    # S6: the managed bearer authenticates via the managed-first path.
    status, envelope = call_tool(args.endpoint, agent, "lantern_status", {}, rid)
    rid += 1
    check(
        "S6 managed bearer authenticates (managed digest path, not secrets)",
        status == 200 and tool_text(envelope).get("server") == "lantern-keeper-mcp",
        f"http={status}",
    )
    status, envelope = call_tool(
        args.endpoint, agent, "lantern_search",
        {"scope": {"project": "lantern"}, "query": "preview", "limit": 3}, rid,
    )
    rid += 1
    search = tool_text(envelope)
    check(
        "S6b managed bearer granted read on project scope",
        status == 200 and "count" in search,
        f"http={status} count={search.get('count')}",
    )

    # S7: revoke — identity and credential binding stay, access goes.
    revoke_args = {
        "principal": "preview-agent",
        "state": "revoked",
        "grants": [],
        "revision": 2,
        "idempotency_key": "preview-key-2",
    }
    status, envelope = call_tool(args.endpoint, steward, "lantern_access_set", revoke_args, rid)
    rid += 1
    revoked = tool_text(envelope)
    check(
        "S7 revoke applies at revision 3 (identity preserved)",
        status == 200 and revoked.get("state") == "revoked"
        and revoked.get("revision") == 3,
        f"http={status} state={revoked.get('state')} revision={revoked.get('revision')}",
    )

    # S8: the previously working managed bearer is now denied (typed 401).
    status, envelope = call_tool(args.endpoint, agent, "lantern_status", {}, rid)
    rid += 1
    typed = ((envelope.get("error") or {}).get("data") or {}).get("typed")
    check(
        "S8 revoked bearer denied with typed 401 (revocation is immediate)",
        status == 401 and typed == "unauthenticated",
        f"http={status} typed={typed}",
    )

    # S9: regrant restores access under the SAME credential (no fresh token).
    regrant_args = {
        "principal": "preview-agent",
        "state": "active",
        "grants": [{"scope": {"project": "lantern"}, "can_read": True, "can_write": True}],
        "revision": 3,
        "idempotency_key": "preview-key-3",
    }
    status, envelope = call_tool(args.endpoint, steward, "lantern_access_set", regrant_args, rid)
    rid += 1
    regranted = tool_text(envelope)
    digest_keys = [
        key for key in ("bound_credential_digests", "revoked_credential_digests")
        if key in regranted
    ]
    check(
        "S9 regrant applies at revision 4 with no credential keys on the receipt",
        status == 200 and regranted.get("state") == "active"
        and regranted.get("revision") == 4
        and digest_keys == [],
        f"http={status} state={regranted.get('state')} revision={regranted.get('revision')} leaked={digest_keys}",
    )
    status, envelope = call_tool(args.endpoint, agent, "lantern_status", {}, rid)
    rid += 1
    status2, envelope2 = call_tool(
        args.endpoint, agent, "lantern_search",
        {"scope": {"project": "lantern"}, "query": "preview", "limit": 3}, rid,
    )
    rid += 1
    check(
        "S9b same credential works again after regrant (no fresh token)",
        status == 200 and status2 == 200,
        f"status_http={status} search_http={status2}",
    )

    # S10: non-steward legacy principal: no access tools, typed denial.
    status, envelope = rpc(args.endpoint, reader, "tools/list", {}, rid)
    rid += 1
    names = [t.get("name") for t in (envelope.get("result") or {}).get("tools", [])]
    leaked = [n for n in names if n and n.startswith("lantern_access_")]
    check(
        "S10 non-steward sees no access tools in tools/list",
        status == 200 and leaked == [],
        f"http={status} leaked={leaked}",
    )
    status, envelope = call_tool(
        args.endpoint, reader, "lantern_access_get", {"principal": "preview-agent"}, rid
    )
    rid += 1
    refusal = (envelope.get("result") or {})
    typed_payload = json.loads(refusal.get("content", [{}])[0].get("text", "{}")).get("typed") \
        if refusal.get("isError") else None
    check(
        "S10b non-steward access_get denied typed forbidden",
        status == 200 and refusal.get("isError") is True and typed_payload == "forbidden",
        f"http={status} isError={refusal.get('isError')} typed={typed_payload}",
    )

    # S11: stale revision is a typed 409, never a silent apply.
    stale_args = {
        "principal": "preview-agent",
        "grants": [{"scope": {"project": "lantern"}, "can_read": True, "can_write": True}],
        "revision": 0,
        "idempotency_key": "preview-key-4",
    }
    status, envelope = call_tool(args.endpoint, steward, "lantern_access_set", stale_args, rid)
    rid += 1
    typed = ((envelope.get("error") or {}).get("data") or {}).get("typed")
    check(
        "S11 stale revision rejected with typed 409 revision_conflict",
        status == 409 and typed == "revision_conflict",
        f"http={status} typed={typed}",
    )

    # S12: same idempotency key with a different payload is a typed conflict.
    conflict_args = dict(set_args)
    conflict_args["grants"] = [
        {"scope": {"project": "lantern"}, "can_read": True, "can_write": False}
    ]
    status, envelope = call_tool(args.endpoint, steward, "lantern_access_set", conflict_args, rid)
    rid += 1
    typed = ((envelope.get("error") or {}).get("data") or {}).get("typed")
    check(
        "S12 same key + different payload rejected typed idempotency_conflict",
        status == 409 and typed == "idempotency_conflict",
        f"http={status} typed={typed}",
    )

    # S13: credential-level revocation via the dedicated surface — the
    # principal stays active, its binding dies (digest-only args).
    cred_revoke_args = {
        "principal": "preview-agent",
        "revoke_digests": [agent_digest],
        "revision": 4,
        "idempotency_key": "preview-revoke-1",
    }
    status, envelope = call_tool(
        args.endpoint, steward, "lantern_access_bind_credential", cred_revoke_args, rid
    )
    rid += 1
    cred_revoked = tool_text(envelope)
    check(
        "S13 credential digest revoked at revision 5 (principal untouched)",
        status == 200 and cred_revoked.get("revision") == 5
        and cred_revoked.get("revoked_digests") == [agent_digest],
        f"http={status} revision={cred_revoked.get('revision')}",
    )

    # S14: the SAME bearer is now denied although the principal is active.
    status, envelope = call_tool(args.endpoint, agent, "lantern_status", {}, rid)
    rid += 1
    typed = ((envelope.get("error") or {}).get("data") or {}).get("typed")
    check(
        "S14 revoked credential denies the bearer with typed 401 (principal still active)",
        status == 401 and typed == "unauthenticated",
        f"http={status} typed={typed}",
    )

    # S15: readback shows the truth: active principal, revoked credential,
    # grants preserved across bind and revoke.
    status, envelope = call_tool(
        args.endpoint, steward, "lantern_access_get", {"principal": "preview-agent"}, rid
    )
    rid += 1
    final_state = tool_text(envelope)
    final_creds = final_state.get("credentials") or []
    check(
        "S15 access_get: principal active, credential revoked, grants preserved",
        status == 200 and final_state.get("state") == "active"
        and len(final_creds) == 1
        and final_creds[0].get("state") == "revoked"
        and (final_state.get("grants") or []) != [],
        f"http={status} principal={final_state.get('state')} credential={final_creds and final_creds[0].get('state')}",
    )

    # Targeted repair checks against the actual Worker and local D1.
    def invoke(name, payload, token=steward, rpc_id=200):
        status, envelope = call_tool(args.endpoint, token, "lantern_" + name, payload, rpc_id)
        result = tool_text(envelope)
        error = envelope.get("error") or {}
        typed = (error.get("data") or {}).get("typed") or result.get("typed")
        return status, result, typed

    get_a = {"principal": "preview-agent"}
    get_b = {"principal": "preview-agent-b"}
    reader_digest = hashlib.sha256(reader.encode("utf-8")).hexdigest()
    managed_steward = bearer("managed-steward")
    managed_steward_digest = hashlib.sha256(managed_steward.encode("utf-8")).hexdigest()
    mixed = [
        {"scope": {"project": "preview-read-only"}, "can_read": True, "can_write": False},
        {"scope": {"project": "lantern"}, "can_read": True, "can_write": True},
    ]
    create_b = {**get_b, "grants": mixed, "revision": 0, "idempotency_key": "preview-b-create"}
    _, created_b, _ = invoke("access_set", create_b)
    bind_b = {**get_b, "bind_digests": [reader_digest], "revision": 1, "idempotency_key": "preview-b-bind"}
    _, bound_b, _ = invoke("access_bind_credential", bind_b)
    check("R1 second principal created and independently bound",
          created_b.get("revision") == 1 and bound_b.get("revision") == 2)
    before_a = invoke("access_get", get_a)[1]
    before_b = invoke("access_get", get_b)[1]
    failed_revokes = []
    for key, digest in [("wrong-owner", reader_digest), ("unbound", "c" * 64)]:
        revoke_a = {**get_a, "revoke_digests": [digest], "revision": 5, "idempotency_key": key}
        failed_revokes.append(invoke("access_bind_credential", revoke_a)[2] == "forbidden")
    check("R2 foreign and absent bindings refused with no change to either principal",
          all(failed_revokes) and invoke("access_get", get_a)[1] == before_a
          and invoke("access_get", get_b)[1] == before_b and invoke("status", {}, reader)[0] == 200)

    query = {"query": "preview", "limit": 1}
    search_ro = invoke("search", {**query, "scope": {"project": "preview-read-only"}}, reader)
    search_denied = invoke("search", {**query, "scope": {"project": "preview-denied"}}, reader)
    note = {"content": "LK34 preview exact readback — café", "idempotency_key": "lk34-note"}
    write_ro = invoke("remember", {**note, "scope": {"project": "preview-read-only"}}, reader)
    write_rw = invoke("remember", {**note, "scope": {"project": "lantern"}}, reader)
    source_id = write_rw[1].get("source_id")
    read_rw = invoke("get_source", {"scope": {"project": "lantern"}, "source_id": source_id}, reader)
    check("R3 effective mixed-scope read, write denial, successful write and exact readback",
          "count" in search_ro[1] and search_denied[2] == "forbidden" and write_ro[2] == "forbidden"
          and bool(source_id) and read_rw[1].get("source", {}).get("content") == note["content"],
          f"read={search_ro[2]} out-of-scope={search_denied[2]} write-denial={write_ro[2]} "
          f"write={write_rw[2]} readback={read_rw[2]}")
    check("R4 readback keeps both canonical grant cards and metadata-only credentials",
          before_b.get("grants") == [
              {"scope_json": '{"project":"lantern"}', "can_read": 1, "can_write": 1},
              {"scope_json": '{"project":"preview-read-only"}', "can_read": 1, "can_write": 0},
          ] and len(before_b.get("credentials", [])) == 1
          and all(set(row) == {"state", "created_at"} for row in before_b["credentials"]))

    owner = {"principal": "preview-managed-steward"}
    before_owner = invoke("access_get", owner)[1]
    owner_revoke = {**owner, "state": "revoked", "revision": 0, "idempotency_key": "owner-revoke"}
    owner_bind = {**owner, "bind_digests": ["d" * 64], "revision": 0, "idempotency_key": "owner-bind"}
    owner_unbind = {**owner, "revoke_digests": [managed_steward_digest], "revision": 0,
                    "idempotency_key": "owner-unbind"}
    check("R5 managed steward lifecycle, bind and credential revoke refused, steward still operates",
          before_owner.get("workshop_steward") is True
          and invoke("access_set", owner_revoke)[2] == "forbidden"
          and invoke("access_bind_credential", owner_bind)[2] == "forbidden"
          and invoke("access_bind_credential", owner_unbind)[2] == "forbidden"
          and invoke("access_get", owner, managed_steward)[1] == before_owner
          and invoke("status", {}, steward)[0] == 200)

    legacy_owner = {"principal": "preview-steward", "state": "revoked",
                    "revision": 0, "idempotency_key": "legacy-owner-revoke"}
    protected_digests = [
        hashlib.sha256(steward.encode("utf-8")).hexdigest(),
        hashlib.sha256(bearer("proof").encode("utf-8")).hexdigest(),
    ]
    shadow = {**get_b, "revision": 2, "idempotency_key": "legacy-owner-shadow"}
    check("R5b generic binding cannot shadow legacy steward or deploy-proof credentials",
          invoke("access_set", legacy_owner)[2] == "forbidden"
          and all(invoke("access_bind_credential", {**shadow, "bind_digests": [digest]})[2] == "forbidden"
                  for digest in protected_digests)
          and invoke("access_get", get_b)[1] == before_b
          and invoke("access_get", owner, steward)[1] == before_owner
          and invoke("status", {}, bearer("proof"))[0] == 200)

    inspections = {"inspect_digests": [reader_digest, agent_digest]}
    states_a = invoke("access_bind_credential", {**get_a, **inspections})[1]
    states_b = invoke("access_bind_credential", {**get_b, **inspections})[1]
    check("R6 dedicated digest inspection returns only target-bound states",
          states_a.get("revision") == 5 and states_b.get("revision") == 2
          and {row["digest"]: row["state"] for row in states_a.get("bindings", [])}
              == {reader_digest: "unbound", agent_digest: "revoked"}
          and {row["digest"]: row["state"] for row in states_b.get("bindings", [])}
              == {reader_digest: "active", agent_digest: "unbound"}
          and invoke("access_bind_credential", {**get_b, **inspections}, reader)[2] == "forbidden"
          and invoke("access_bind_credential", {**get_b, **inspections, "revision": 2})[2] == "invalid")

    def race(a, b):
        barrier = Barrier(2)

        def send(payload, rpc_id):
            barrier.wait(timeout=10)
            return invoke("access_set", payload, rpc_id=rpc_id)

        with ThreadPoolExecutor(max_workers=2) as pool:
            first = pool.submit(send, a, 201)
            second = pool.submit(send, b, 202)
            return first.result(), second.result()

    same = {**get_b, "grants": mixed, "revision": 2, "idempotency_key": "race-same"}
    identical = race(same, same)
    identical_receipts = [response[1] for response in identical]
    check("R7 concurrent identical requests yield one fresh response and one replay",
          all(response[0] == 200 and response[2] is None for response in identical)
          and {result.get("replayed") for result in identical_receipts} == {False, True}
          and len({result.get("receipt_id") for result in identical_receipts}) == 1)

    first = {**get_b, "grants": mixed[:1], "revision": 3, "idempotency_key": "race-conflict"}
    second = {**first, "grants": mixed[1:]}
    contenders = race(first, second)
    winners = [response[1] for response in contenders if response[0] == 200 and not response[2]]
    after_race = invoke("access_get", get_b)[1]
    current_cards = [
        {"scope": json.loads(row["scope_json"]), "can_read": bool(row["can_read"]),
         "can_write": bool(row["can_write"])}
        for row in after_race.get("grants", [])
    ]
    check("R8 concurrent conflicting same-key requests preserve the winner's actual grants",
          len(winners) == 1 and after_race.get("revision") == 4
          and winners[0].get("grants") == current_cards
          and [response[2] for response in contenders if response[0] == 409] == ["idempotency_conflict"])
    replay = invoke("access_set", same)[1]
    binding_replay = invoke("access_bind_credential", bind_args)[1]
    check("R9 historical grant and bind replay leave newer permissions and revoked digest intact",
          replay.get("replayed") is True and replay.get("revision") == 3
          and binding_replay.get("replayed") is True and binding_replay.get("revision") == 2
          and invoke("access_get", get_b)[1] == after_race
          and invoke("access_get", get_a)[1] == before_a and invoke("status", {}, agent)[0] == 401)

    with open(args.out, "w", encoding="utf-8") as handle:
        json.dump(transcript, handle, indent=2)

    passed = sum(1 for record in checks if record["pass"])
    print(f"\n{passed}/{len(checks)} checks passed; transcript: {args.out}")
    return 0 if passed == len(checks) else 1


if __name__ == "__main__":
    sys.exit(main())
