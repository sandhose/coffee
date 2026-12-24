import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { LOG_BITS, buildLog } from "@/lib/machine/incidents";
import type { Signal } from "@/lib/machine/signals";
import { dayUse, summarise, type Brew, type DayUse, type SuppliesSummary } from "@/lab/supplies/summary";
import { live } from "@/queries/live";
import { SIGNAL_TS, STATUS_LIST, TS, cachedUntilChange, nowS } from "../db";

export interface SuppliesData {
  now: number;
  /** Null while no signal shows the machine switched on. */
  summary: SuppliesSummary | null;
  days: DayUse[];
}

const fetchSupplies = createServerFn({ method: "GET" }).handler(async (): Promise<SuppliesData> => {
  const { log, summary } = await cachedUntilChange(env.DB, "lab:supplies", async () => {
    const [signals, brews] = await env.DB.batch([
      env.DB.prepare(
        `SELECT run, seq, ${SIGNAL_TS} AS ts, bit, active, status FROM signals
         WHERE (kind = 'alert' AND bit IN (${LOG_BITS.join(", ")})) OR (kind = 'status' AND status IN (${STATUS_LIST}))`,
      ),
      env.DB.prepare(
        `SELECT ${TS} AS ts, n FROM events
         WHERE code < 128 AND ${TS} >= (SELECT MIN(${SIGNAL_TS}) FROM signals) ORDER BY 1`,
      ),
    ]);
    const brewRows = brews!.results as unknown as Brew[];
    const log = buildLog(signals!.results as unknown as Signal[], brewRows);
    return { log, summary: summarise(log, brewRows) };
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
