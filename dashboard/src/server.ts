import handler from "@tanstack/react-start/server-entry";
import { CACHE_CONTROL } from "./lib/freshness";

const READ_METHODS = new Set(["GET", "HEAD"]);

export default {
  async fetch(request: Request, ...rest: unknown[]): Promise<Response> {
    // The dashboard is read-only: no route accepts a body.
    if (!READ_METHODS.has(request.method)) {
      return new Response("Method not allowed\n", { status: 405, headers: { Allow: "GET, HEAD" } });
    }
    const response = await (handler.fetch as (r: Request, ...a: unknown[]) => Promise<Response>)(request, ...rest);
    const headers = new Headers(response.headers);
    if (response.ok && !headers.has("Cache-Control")) headers.set("Cache-Control", CACHE_CONTROL);
    headers.set("X-Content-Type-Options", "nosniff");
    headers.set("Referrer-Policy", "no-referrer");
    headers.set("X-Frame-Options", "DENY");
    return new Response(response.body, { status: response.status, statusText: response.statusText, headers });
  },
};
