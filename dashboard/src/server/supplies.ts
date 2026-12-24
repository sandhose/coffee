import { hideEarlySupplies } from "@/lib/early";
import { isCare } from "@/lib/products";
import { dayUse, summarise } from "@/lib/supplies";
import type { SuppliesData } from "@/lib/types/supplies";
import { allEvents, cachedUntilChange, machineLog, nowS } from "./db";
import { waterTank } from "./volume";

export async function getSupplies(db: D1Database): Promise<SuppliesData> {
  const { log, summary, tank } = await cachedUntilChange(db, "supplies", async () => {
    const [log, { dated }, tank] = await Promise.all([machineLog(db), allEvents(db), waterTank(db)]);
    const brews = dated.filter((e) => !isCare(e.code));
    return { log, tank, summary: summarise(log, brews) };
  });
  const now = nowS();
  return { now, summary: summary && hideEarlySupplies(summary), tank, days: dayUse(log, summary?.incidents ?? [], now) };
}
