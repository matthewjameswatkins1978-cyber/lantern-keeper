"""Lantern Plug — minimal Python client for the Lantern Keeper hosted MCP surface.

LP-001 vertical slice. Standard library only (urllib + json). One semantic
contract shared with the Rust client (crates/lantern-plug) and the fixtures
in fixtures/lp001/:

* connect/status, keyed remember, bounded recall/search, exact source readback;
* transport failure is always an error — never an empty successful search;
* remember retries reuse the same idempotency key with a byte-identical
  payload; a changed payload under the same key is a typed
  ``idempotency_conflict``;
* credentials are supplied per process and never logged.

Hosted surface: POST {endpoint} (Streamable HTTP, protocol 2026-07-28).
Domain refusals arrive as HTTP 200 + result.isError=true with a typed JSON
payload; authentication/argument/conflict errors arrive as JSON-RPC errors
with a typed marker in error.data.
"""

from __future__ import annotations

import json
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from typing import Any

WRITE_ENVELOPE_VERSION = "lantern-keeper-write-envelope-v1"
IDEMPOTENCY_KEY_MAX_CHARS = 128
CONTENT_MAX_BYTES = 1_048_576
MAX_RESPONSE_BYTES = 16_777_216

DEFAULT_TIMEOUT_SECONDS = 30.0


def _require_str(payload: dict[str, Any], key: str) -> str:
    value = payload.get(key)
    if not isinstance(value, str):
        raise ProtocolError(f"field '{key}' must be a string, got {type(value).__name__}")
    return value


def _require_int(payload: dict[str, Any], key: str) -> int:
    value = payload.get(key)
    # bool is a subclass of int in Python; exclude it explicitly.
    if type(value) is not int:
        raise ProtocolError(f"field '{key}' must be an integer, got {type(value).__name__}")
    return value


def _require_bool(value: Any, key: str) -> bool:
    if type(value) is not bool:
        raise ProtocolError(f"field '{key}' must be a boolean, got {type(value).__name__}")
    return value


def check_envelope(envelope: Any, expected_id: int) -> None:
    """Wire boundary: reject wrong envelope shape or a mismatched RPC id."""
    if not isinstance(envelope, dict):
        raise ProtocolError("response envelope is not a JSON object")
    if envelope.get("jsonrpc") != "2.0":
        raise ProtocolError('response jsonrpc must be exactly "2.0"')
    if envelope.get("id") != expected_id:
        raise ProtocolError(f"response id does not match request id {expected_id}")


def tool_is_error(result: dict[str, Any]) -> bool:
    """Wire boundary: isError must be a real boolean; never coerce truthiness."""
    value = result.get("isError", False)
    if type(value) is not bool:
        raise ProtocolError("tool result isError must be a boolean")
    return value


class PlugError(Exception):
    """Typed failure surface. Subclasses mirror the Rust client."""

    def __init__(self, message: str, typed: str | None = None) -> None:
        super().__init__(message)
        self.typed = typed
        self.message = message


class TransportError(PlugError):
    """Network/timeout/HTTP transport failure. Never downgraded to empty success."""


class ProtocolError(PlugError):
    """Response shape violated the documented contract."""


class Unauthenticated(PlugError):
    pass


class Forbidden(PlugError):
    pass


class Invalid(PlugError):
    pass


class NotFound(PlugError):
    pass


class IdempotencyConflict(PlugError):
    """Same idempotency key replayed with a different payload."""


@dataclass
class RememberReceipt:
    receipt_id: str
    source_id: str
    memory_id: str
    envelope_version: str
    accepted_at: str
    scope_hash: str
    replayed: bool

    @classmethod
    def from_payload(cls, payload: dict[str, Any]) -> "RememberReceipt":
        return cls(
            receipt_id=_require_str(payload, "receipt_id"),
            source_id=_require_str(payload, "source_id"),
            memory_id=_require_str(payload, "memory_id"),
            envelope_version=_require_str(payload, "envelope_version"),
            accepted_at=_require_str(payload, "accepted_at"),
            scope_hash=_require_str(payload, "scope_hash"),
            replayed=_require_bool(payload.get("replayed", False), "replayed"),
        )


@dataclass
class SearchResults:
    candidate_count: int
    count: int
    results: list[dict[str, Any]] = field(default_factory=list)
    truncated: bool = False
    scope_hash: str = ""

    @classmethod
    def from_payload(cls, payload: dict[str, Any]) -> "SearchResults":
        return cls(
            candidate_count=_require_int(payload, "candidate_count"),
            count=_require_int(payload, "count"),
            results=list(payload.get("results", [])),
            truncated=_require_bool(payload.get("truncated", False), "truncated"),
            scope_hash=_require_str(payload, "scope_hash"),
        )


@dataclass
class SourceRecord:
    source_id: str
    content: str
    content_bytes: int
    created_at: str
    fingerprint: str
    kind: str
    truncated: bool

    @classmethod
    def from_payload(cls, payload: dict[str, Any]) -> "SourceRecord":
        return cls(
            source_id=_require_str(payload, "source_id"),
            content=_require_str(payload, "content"),
            content_bytes=_require_int(payload, "content_bytes"),
            created_at=_require_str(payload, "created_at"),
            fingerprint=_require_str(payload, "fingerprint"),
            kind=_require_str(payload, "kind"),
            truncated=_require_bool(payload["truncated"], "truncated"),
        )

    def exact_matches(self, content: str) -> bool:
        """Exact readback check: full-content equality, never a preview."""
        return (not self.truncated) and self.content == content


@dataclass
class Status:
    server: str
    version: str
    protocol: str
    schema_version: str
    writer: str
    legacy_native_write_path: bool

    @classmethod
    def from_payload(cls, payload: dict[str, Any]) -> "Status":
        try:
            return cls(
                server=payload["server"],
                version=payload["version"],
                protocol=payload["protocol"],
                schema_version=payload["schema_version"],
                writer=payload["writer"],
                legacy_native_write_path=_require_bool(
                    payload["legacy_native_write_path"], "legacy_native_write_path"
                ),
            )
        except (KeyError, TypeError) as error:
            raise ProtocolError(f"status shape invalid: {error}") from error


_TYPED_ERROR_CLASSES = {
    "unauthenticated": Unauthenticated,
    "forbidden": Forbidden,
    "invalid": Invalid,
    "not_found": NotFound,
    "idempotency_conflict": IdempotencyConflict,
    "revision_conflict": IdempotencyConflict,
}


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """Refuse every redirect; never re-send the bearer credential cross-origin."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


_OPENER = urllib.request.build_opener(_NoRedirect)


class PlugClient:
    """Minimal stateless MCP Streamable HTTP client (POST-only)."""

    def __init__(self, endpoint: str, bearer_token: str, scope: dict[str, Any],
                 timeout: float = DEFAULT_TIMEOUT_SECONDS) -> None:
        if not endpoint or not bearer_token:
            raise Invalid("endpoint and bearer_token are required")
        self.endpoint = endpoint
        self._bearer_token = bearer_token
        # Wire boundary: copy the scope so later caller mutation can never
        # change what this client authorises after construction.
        self.scope = json.loads(json.dumps(scope))
        self._timeout = timeout
        self._next_id = 0

    # -- wire ---------------------------------------------------------------

    def _rpc(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        self._next_id += 1
        body = json.dumps({
            "jsonrpc": "2.0",
            "id": self._next_id,
            "method": method,
            "params": params,
        }).encode("utf-8")
        request = urllib.request.Request(
            self.endpoint,
            data=body,
            method="POST",
            headers={
                "Content-Type": "application/json",
                "Accept": "application/json",
                "Authorization": f"Bearer {self._bearer_token}",
            },
        )
        try:
            with _OPENER.open(request, timeout=self._timeout) as response:
                status_code = response.status
                raw = response.read(MAX_RESPONSE_BYTES + 1)
        except urllib.error.HTTPError as error:
            if 300 <= error.code < 400:
                # Wire boundary: a redirect could relay the bearer credential
                # to a cross-origin target. Refuse instead of following.
                raise ProtocolError(
                    "refused redirect (HTTP "
                    f"{error.code}); the bearer credential is never re-sent cross-origin"
                ) from error
            raw = error.read(MAX_RESPONSE_BYTES + 1)
            status_code = error.code
        except (urllib.error.URLError, TimeoutError, OSError) as error:
            # Transport failure is never an empty successful result.
            raise TransportError(f"transport failure: {error}") from error
        if len(raw) > MAX_RESPONSE_BYTES:
            raise ProtocolError(f"response body exceeds the {MAX_RESPONSE_BYTES} byte bound")
        try:
            envelope = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            raise ProtocolError(f"non-JSON response: {error}") from error
        # An error object is never data: reject explicitly before reading any result.
        if isinstance(envelope, dict) and envelope.get("error") is not None:
            raise _classify_rpc_error(status_code, envelope["error"])
        if not 200 <= status_code < 300:
            raise ProtocolError(f"HTTP {status_code} without JSON-RPC error")
        check_envelope(envelope, self._next_id)
        if "result" not in envelope:
            raise ProtocolError(f"missing result for {method}")
        return envelope["result"]

    def _call_tool(self, name: str, arguments: dict[str, Any]) -> dict[str, Any]:
        result = self._rpc("tools/call", {"name": name, "arguments": arguments})
        is_error = tool_is_error(result)
        content = result.get("content") or []
        if not content or "text" not in content[0]:
            raise ProtocolError(f"tool result for {name} has no text content")
        try:
            payload = json.loads(content[0]["text"])
        except json.JSONDecodeError as error:
            raise ProtocolError(f"tool result for {name} is not JSON: {error}") from error
        if is_error:
            raise _classify_refusal(payload)
        return payload

    # -- contract -----------------------------------------------------------

    def ping(self) -> None:
        self._rpc("ping", {})

    def status(self) -> Status:
        return Status.from_payload(self._call_tool("lantern_status", {"scope": self.scope}))

    def remember(self, content: str, idempotency_key: str) -> RememberReceipt:
        if not idempotency_key or len(idempotency_key) > IDEMPOTENCY_KEY_MAX_CHARS or "|" in idempotency_key:
            raise Invalid("idempotency_key must be 1..=128 chars and must not contain '|'")
        if not content.strip():
            raise Invalid("content must not be blank")
        if len(content.encode("utf-8")) > CONTENT_MAX_BYTES:
            raise Invalid("content max 1 MiB")
        return RememberReceipt.from_payload(self._call_tool("lantern_remember", {
            "scope": self.scope,
            "content": content,
            "idempotency_key": idempotency_key,
        }))

    def search(self, query: str, limit: int = 10) -> SearchResults:
        return SearchResults.from_payload(self._call_tool("lantern_search", {
            "query": query,
            "scope": self.scope,
            "limit": max(1, min(int(limit), 128)),
        }))

    def get_source(self, source_id: str) -> SourceRecord:
        payload = self._call_tool("lantern_get_source", {
            "source_id": source_id,
            "scope": self.scope,
        })
        if "source" not in payload:
            raise ProtocolError("get_source result missing 'source'")
        record = SourceRecord.from_payload(payload["source"])
        if not record.source_id:
            raise ProtocolError("get_source returned empty source_id")
        return record


def _typed_of(error: dict[str, Any]) -> str | None:
    data = error.get("data")
    if isinstance(data, dict):
        typed = data.get("typed")
        if isinstance(typed, str):
            return typed
    return None


def _classify_rpc_error(status_code: int, error: dict[str, Any]) -> PlugError:
    message = str(error.get("message", "unspecified server error"))
    typed = _typed_of(error)
    if typed in _TYPED_ERROR_CLASSES:
        return _TYPED_ERROR_CLASSES[typed](message, typed)
    if status_code == 401:
        return Unauthenticated(message, typed)
    if status_code == 409:
        return IdempotencyConflict(message, typed)
    return PlugError(message, typed)


def _classify_refusal(payload: dict[str, Any]) -> PlugError:
    typed = payload.get("typed") if isinstance(payload, dict) else None
    message = str(payload.get("message", "tool refused without a message")) if isinstance(payload, dict) else str(payload)
    if typed in _TYPED_ERROR_CLASSES:
        return _TYPED_ERROR_CLASSES[typed](message, typed)
    return PlugError(message, typed if isinstance(typed, str) else None)
