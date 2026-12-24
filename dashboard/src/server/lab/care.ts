import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { careHistory, type CareHistory } from "@/lab/care/sessions";
import type { ReminderEdge } from "@/lib/care";
import { newestRun, type StoredSignal } from "@/lib/machine/signals";
import { ALERT_BIT, isCare } from "@/lib/products";
import { todayParis } from "@/lib/time";
import { live } from "@/queries/live";
import { allEvents, allSignals, cachedUntilChange, nowS } from "../db";

export type CareData = CareHistory & { now: number; today: string };

async function load(db: D1Database): Promise<CareHistory> {
  const [{ dated }, signals] = await Promise.all([allEvents(db), allSignals(db)]);
  const run = newestRun(signals);
  return careHistory({
    care: dated.filter((e) => isCare(e.code)),
    brews: dated.filter((e) => !isCare(e.code)),
    due: signals.filter((s): s is StoredSignal & ReminderEdge => s.bit === ALERT_BIT.decalc || s.bit === ALERT_BIT.cleaning),
    signals: signals[0] && run !== null ? { since: signals[0].ts, newestRun: run } : null,
  });
}

const fetchCare = createServerFn({ method: "GET" }).handler(async (): Promise<CareData> => {
  const history = await cachedUntilChange(env.DB, "lab:care", () => load(env.DB));
  return { ...history, now: nowS(), today: todayParis() };
});

export function careQuery() {
  return queryOptions({
    queryKey: ["lab", "care"],
    queryFn: ({ signal }) => fetchCare({ signal }),
    ...live<CareData>(() => true),
  });
}
