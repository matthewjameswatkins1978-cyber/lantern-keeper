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

DEFAULT_TIMEOUT_SECONDS = 30.0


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
        try:
            return cls(
                receipt_id=payload["receipt_id"],
                source_id=payload["source_id"],
                memory_id=payload["memory_id"],
                envelope_version=payload["envelope_version"],
                accepted_at=payload["accepted_at"],
                scope_hash=payload["scope_hash"],
                replayed=bool(payload.get("replayed", False)),
            )
        except (KeyError, TypeError) as error:
            raise ProtocolError(f"receipt shape invalid: {error}") from error


@dataclass
class SearchResults:
    candidate_count: int
    count: int
    results: list[dict[str, Any]] = field(default_factory=list)
    truncated: bool = False
    scope_hash: str = ""

    @classmethod
    def from_payload(cls, payload: dict[str, Any]) -> "SearchResults":
        try:
            return cls(
                candidate_count=int(payload["candidate_count"]),
                count=int(payload["count"]),
                results=list(payload.get("results", [])),
                truncated=bool(payload.get("truncated", False)),
                scope_hash=payload.get("scope_hash", ""),
            )
        except (KeyError, TypeError, ValueError) as error:
            raise ProtocolError(f"search shape invalid: {error}") from error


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
        try:
            return cls(
                source_id=payload["source_id"],
                content=payload["content"],
                content_bytes=int(payload["content_bytes"]),
                created_at=payload["created_at"],
                fingerprint=payload["fingerprint"],
                kind=payload["kind"],
                truncated=bool(payload["truncated"]),
            )
        except (KeyError, TypeError, ValueError) as error:
            raise ProtocolError(f"source shape invalid: {error}") from error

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
                legacy_native_write_path=bool(payload["legacy_native_write_path"]),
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


class PlugClient:
    """Minimal stateless MCP Streamable HTTP client (POST-only)."""

    def __init__(self, endpoint: str, bearer_token: str, scope: dict[str, Any],
                 timeout: float = DEFAULT_TIMEOUT_SECONDS) -> None:
        if not endpoint or not bearer_token:
            raise Invalid("endpoint and bearer_token are required")
        self.endpoint = endpoint
        self._bearer_token = bearer_token
        self.scope = scope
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
            with urllib.request.urlopen(request, timeout=self._timeout) as response:
                status_code = response.status
                raw = response.read()
        except urllib.error.HTTPError as error:
            raw = error.read()
            status_code = error.code
        except (urllib.error.URLError, TimeoutError, OSError) as error:
            # Transport failure is never an empty successful result.
            raise TransportError(f"transport failure: {error}") from error
        try:
            envelope = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            raise ProtocolError(f"non-JSON response: {error}") from error
        if "error" in envelope and envelope["error"] is not None:
            raise _classify_rpc_error(status_code, envelope["error"])
        if "result" not in envelope:
            raise ProtocolError(f"missing result for {method}")
        return envelope["result"]

    def _call_tool(self, name: str, arguments: dict[str, Any]) -> dict[str, Any]:
        result = self._rpc("tools/call", {"name": name, "arguments": arguments})
        is_error = bool(result.get("isError", False))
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
