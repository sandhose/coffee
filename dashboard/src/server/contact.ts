import { REVISION_TTL_MS } from "@/lib/freshness";
import type { MonitorContact } from "@/lib/types/contact";
import { cached, nowS } from "./db";

/**
 * Heartbeats change `contacts` and nothing else, so they are not part of the
 * database revision: each one would make every section read its tables again.
 */
export async function getContact(db: D1Database): Promise<MonitorContact> {
  const contact = await cached("contact", REVISION_TTL_MS, async () => {
    // There is one monitor, whichever machine it named last.
    const row = await db.prepare("SELECT last_ms, run FROM contacts ORDER BY last_ms DESC LIMIT 1").first<{ last_ms: number; run: number | null }>();
    return { lastHeard: row && Math.floor(row.last_ms / 1000), heartbeats: row !== null && row.run !== null };
  });
  return { now: nowS(), ...contact };
}
