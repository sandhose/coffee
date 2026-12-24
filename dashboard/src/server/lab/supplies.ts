import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { LOG_BITS, buildLog } from "@/lib/machine/incidents";
import type { Signal } from "@/lib/machine/signals";
import { MACHINE_STATUSES, isCare } from "@/lib/products";
import { dayUse, summarise, type DayUse, type SuppliesSummary } from "@/lab/supplies/summary";
import { live } from "@/queries/live";
import { allEvents, allSignals, cachedUntilChange, nowS } from "../db";

export interface SuppliesData {
  now: number;
  /** Null while no signal shows the machine switched on. */
  summary: SuppliesSummary | null;
  days: DayUse[];
}

const inLog = (s: Signal) =>
  s.bit === null ? (MACHINE_STATUSES as readonly (string | null)[]).includes(s.status) : LOG_BITS.includes(s.bit);

const fetchSupplies = createServerFn({ method: "GET" }).handler(async (): Promise<SuppliesData> => {
  const { log, summary } = await cachedUntilChange(env.DB, "lab:supplies", async () => {
    const [signals, { dated }] = await Promise.all([allSignals(env.DB), allEvents(env.DB)]);
    const since = signals[0]?.ts ?? Infinity;
    const brews = dated.filter((e) => !isCare(e.code) && e.ts >= since);
    const log = buildLog(signals.filter(inLog), brews);
    return { log, summary: summarise(log, brews) };
  });
  const now = nowS();
  return { now, summary, days: dayUse(log, summary?.incidents ?? [], now) };
});

/** Shared by every supplies variant, so that they poll once between them. */
export function suppliesQuery() {
  return queryOptions({
    queryKey: ["lab", "supplies"],
    queryFn: ({ signal }) => fetchSupplies({ signal }),
    ...live<SuppliesData>(() => true),
  });
}
