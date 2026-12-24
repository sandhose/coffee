import { isCare } from "@/lib/products";
import { dayUse, summarise } from "@/lib/supplies";
import type { SuppliesData } from "@/lib/types/supplies";
import { allEvents, cachedUntilChange, machineLog, nowS } from "./db";

export async function getSupplies(db: D1Database): Promise<SuppliesData> {
  const { log, summary } = await cachedUntilChange(db, "supplies", async () => {
    const [log, { dated }] = await Promise.all([machineLog(db), allEvents(db)]);
    const brews = dated.filter((e) => !isCare(e.code));
    return { log, summary: summarise(log, brews) };
  });
  const now = nowS();
  return { now, summary, days: dayUse(log, summary?.incidents ?? [], now) };
}
