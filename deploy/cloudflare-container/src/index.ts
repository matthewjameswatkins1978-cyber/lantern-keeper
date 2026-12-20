import { heldRequest } from "./hold.js";
import { Container, getContainer } from "@cloudflare/containers";

export interface Env {
  LANTERN_NATIVE_MODE?: string;
  LANTERN_CONTAINER: DurableObjectNamespace<LanternContainer>;
  WARDEN_PUBLIC_DEMO: string;
  LIGHTING_HOST: string;
  LIGHTING_PORT: string;
  LIGHTING_ALLOW_NON_LOOPBACK_AUTH: string;
  LIGHTING_HOSTED_MCP_MOUNT: string;
  LIGHTING_AUTH_MODE: string;
  LIGHTING_STORAGE: string;
  LIGHTING_SURREAL_AUTH_LEVEL: string;
  LIGHTING_SURREAL_ENDPOINT: string;
  LIGHTING_SURREAL_NAMESPACE: string;
  LIGHTING_SURREAL_DATABASE: string;
  LIGHTING_SURREAL_USERNAME: string;
  LIGHTING_SURREAL_PASSWORD: string;
  RUST_LOG?: string;
}

/**
 * Single economical on-demand Cloudflare Container hosting the portable
 * native Lantern Keeper binary (`../../Dockerfile`) against SurrealDB Earth.
 *
 * - Preserves the root Dockerfile's public-demo defaults untouched by
 *   explicitly selecting authenticated remote-SurrealDB configuration here.
 * - Suspends automatically after 2 minutes of inactivity (`sleepAfter`) with
 *   no keepalive traffic, halting container compute billing and SurrealDB
 *   WebSocket pings while idle.
 * - All durable state lives externally in SurrealDB Earth.
 */
export class LanternContainer extends Container<Env> {
  defaultPort = 4317;
  sleepAfter = "2m";

  constructor(ctx: DurableObjectState<Record<string, unknown>>, env: Env) {
    super(ctx, env);
    this.envVars = {
      WARDEN_PUBLIC_DEMO: env.WARDEN_PUBLIC_DEMO || "0",
      LIGHTING_HOST: env.LIGHTING_HOST || "0.0.0.0",
      LIGHTING_PORT: env.LIGHTING_PORT || "4317",
      LIGHTING_ALLOW_NON_LOOPBACK_AUTH: env.LIGHTING_ALLOW_NON_LOOPBACK_AUTH || "1",
      LIGHTING_HOSTED_MCP_MOUNT: env.LIGHTING_HOSTED_MCP_MOUNT || "1",
      LIGHTING_AUTH_MODE: env.LIGHTING_AUTH_MODE || "require",
      LIGHTING_STORAGE: env.LIGHTING_STORAGE || "remote-surreal",
      LIGHTING_SURREAL_AUTH_LEVEL: env.LIGHTING_SURREAL_AUTH_LEVEL || "database",
      LIGHTING_SURREAL_ENDPOINT: env.LIGHTING_SURREAL_ENDPOINT,
      LIGHTING_SURREAL_NAMESPACE: env.LIGHTING_SURREAL_NAMESPACE,
      LIGHTING_SURREAL_DATABASE: env.LIGHTING_SURREAL_DATABASE,
      LIGHTING_SURREAL_USERNAME: env.LIGHTING_SURREAL_USERNAME,
      LIGHTING_SURREAL_PASSWORD: env.LIGHTING_SURREAL_PASSWORD,
      RUST_LOG: env.RUST_LOG || "info",
    };
  }
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    // Only a separately approved runtime change can release this hold.
    if (env.LANTERN_NATIVE_MODE !== "committed") {
      const read = await heldRequest(request);
      if (!read) return Response.json({ error: "native_write_hold" }, { status: 503 });
      request = read;
    }
    // Route all requests to a single economical primary container instance.
    // Forward Authorization headers and HTTP / /mcp / /health/* paths intact;
    // Lantern Keeper enforces per-principal authentication against Earth.
    const container = getContainer(env.LANTERN_CONTAINER, "primary");
    return container.fetch(request);
  },
};
