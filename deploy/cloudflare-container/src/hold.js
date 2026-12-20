// Private native ingress only. Never infer commit from a missing binding.
const reads = new Set([
  "lantern_status", "lantern_search", "lantern_context", "lantern_why",
  "lantern_get_source", "lantern_get_section", "lantern_list_notes",
  "lantern_access_get", "lantern_access_list",
]);

export function permitted(message) {
  if (!message || Array.isArray(message) || message.jsonrpc !== "2.0") return false;
  switch (message.method) {
    case "initialize":
    case "notifications/initialized":
    case "ping":
    case "tools/list":
      return true;
    case "tools/call":
      return reads.has(message.params?.name);
    default:
      return false;
  }
}

// Forward the parsed representation only. Never pass original ambiguous JSON.
export async function heldRequest(request) {
  const url = new URL(request.url);
  if (request.method !== "POST" || url.pathname !== "/mcp" || url.search ||
      request.headers.has("content-encoding") ||
      !/^application\/json(?:\s*;|$)/i.test(request.headers.get("content-type") || "")) return null;
  let message;
  try { message = await request.json(); } catch { return null; }
  if (!permitted(message)) return null;
  const headers = new Headers(request.headers);
  headers.delete("content-length");
  return new Request(request.url, {
    method: "POST", headers, body: JSON.stringify(message), redirect: "manual",
  });
}
