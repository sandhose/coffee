import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { REVISION_TTL_MS } from "@/lib/freshness";
import { describeOutages, runSpans, type MonitorOutage, type MonitorSample, type RunSpan } from "@/lib/machine/monitor";
import type { MonitorContact } from "@/lib/types/contact";
import { live } from "@/queries/live";
import { getContact } from "../contact";
import { cached, monitorOutages, monitorRuns } from "../db";

/** What the backend keeps in `board_samples`. */
export const SAMPLE_DAYS = 90;
const SAMPLES_TTL_MS = 600_000;

export interface Monitor extends MonitorContact {
  /** From the last heartbeat; a batch of events counts as contact but has no readings. */
  heap: number | null;
  rssi: number | null;
  /** The runs that sent a heartbeat, in time order. */
  runs: RunSpan[];
  outages: MonitorOutage[];
}

const fetchMonitor = createServerFn({ method: "GET" }).handler(async (): Promise<Monitor> => {
  const db = env.DB;
  const [contact, readings, runs, outages] = await Promise.all([
    getContact(db),
    cached("lab:monitor:readings", REVISION_TTL_MS, () =>
      db.prepare("SELECT heap, rssi FROM contacts WHERE run IS NOT NULL ORDER BY last_ms DESC LIMIT 1").first<Pick<Monitor, "heap" | "rssi">>(),
    ),
    monitorRuns(db),
    monitorOutages(db),
  ]);
  return {
    ...contact,
    heap: readings?.heap ?? null,
    rssi: readings?.rssi ?? null,
    runs: runSpans(runs, outages, contact.lastHeard),
    outages: describeOutages(outages, runs),
  };
});

export function monitorQuery() {
  return queryOptions({
    queryKey: ["lab", "monitor", "state"],
    queryFn: ({ signal }) => fetchMonitor({ signal }),
    ...live<Monitor>(() => true),
  });
}

const fetchSamples = createServerFn({ method: "GET" }).handler(() =>
  cached("lab:monitor:samples", SAMPLES_TTL_MS, async () => {
    const { results } = await env.DB.prepare("SELECT at_ms / 1000 AS ts, heap, rssi FROM board_samples WHERE at_ms > ?1")
      .bind(Date.now() - SAMPLE_DAYS * 86_400_000)
      .all<MonitorSample>();
    return results.sort((a, b) => a.ts - b.ts);
  }),
);

export function monitorSamplesQuery() {
  return queryOptions({
    queryKey: ["lab", "monitor", "samples"],
    queryFn: ({ signal }) => fetchSamples({ signal }),
    staleTime: SAMPLES_TTL_MS,
  });
}
