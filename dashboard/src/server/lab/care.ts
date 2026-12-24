import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { CLEANING_ALERT, DECALC_ALERT, careHistory, type CareHistory, type CareInput } from "@/lab/care/sessions";
import { CARE_CLEANING, CARE_DESCALING } from "@/lib/products";
import { todayParis } from "@/lib/time";
import { live } from "@/queries/live";
import { SIGNAL_TS, TS, cachedUntilChange, nowS } from "../db";

export type CareData = CareHistory & { now: number; today: string };

async function load(db: D1Database): Promise<CareHistory> {
  const [care, brews, due, first, newest] = await db.batch([
    db
      .prepare(`SELECT ${TS} AS ts, code FROM events WHERE code IN (?1, ?2) AND ${TS} IS NOT NULL`)
      .bind(CARE_DESCALING, CARE_CLEANING),
    db.prepare(`SELECT ${TS} AS ts, n FROM events WHERE code < 128 AND ${TS} IS NOT NULL`),
    db
      .prepare(
        `SELECT ${SIGNAL_TS} AS ts, run, bit, active FROM signals
         WHERE kind = 'alert' AND bit IN (?1, ?2) ORDER BY ts, seq`,
      )
      .bind(DECALC_ALERT, CLEANING_ALERT),
    db.prepare(`SELECT MIN(${SIGNAL_TS}) AS since FROM signals`),
    db.prepare(`SELECT run FROM signals ORDER BY ${SIGNAL_TS} DESC, seq DESC LIMIT 1`),
  ]);
  const since = (first!.results as { since: number | null }[])[0]?.since ?? null;
  const newestRun = (newest!.results as { run: number }[])[0]?.run ?? null;
  return careHistory({
    care: care!.results as CareInput["care"],
    brews: brews!.results as CareInput["brews"],
    due: due!.results as CareInput["due"],
    signals: since === null || newestRun === null ? null : { since, newestRun },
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
