import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { REFERENCE_WEEKS, toDays, type PaceData } from "@/lab/pace/pace";
import { gapDates } from "@/lib/incomplete";
import { addDays, isDate, localParts, midnightUtc, startOfWeek } from "@/lib/time";
import { live } from "@/queries/live";
import { TS, cachedUntilChange, missingBrews, nowS } from "../db";

/** Monday of the week to compare, or undefined for the current week. */
interface PaceInput {
  week?: string;
}

async function getPace(db: D1Database, week: string | undefined): Promise<PaceData> {
  const settled = await cachedUntilChange(db, `lab:pace:${week ?? "current"}`, async (today): Promise<Omit<PaceData, "now">> => {
    const thisWeek = startOfWeek(today);
    const monday = week && week < thisWeek ? week : thisWeek;
    const first = addDays(monday, -7 * REFERENCE_WEEKS);
    const next = monday === thisWeek ? addDays(today, 1) : addDays(monday, 7);
    const { results } = await db
      .prepare(`SELECT ts, n FROM (SELECT ${TS} AS ts, n FROM events WHERE code < 128) WHERE ts >= ?1 AND ts < ?2`)
      .bind(midnightUtc(first), midnightUtc(next))
      .all<{ ts: number; n: number }>();
    const rows = results.map((r) => {
      const l = localParts(r.ts);
      return { date: l.date, minute: l.hour * 60 + l.minute, n: r.n };
    });
    return { today, days: toDays(rows, first, next, gapDates(await missingBrews(db))) };
  });
  return { now: nowS(), ...settled };
}

const fetchPace = createServerFn({ method: "GET" })
  .validator((raw: PaceInput): PaceInput => {
    const week = raw?.week;
    return typeof week === "string" && isDate(week) ? { week: startOfWeek(week) } : {};
  })
  .handler(({ data }) => getPace(env.DB, data.week));

/** The week of `week` and the weeks it is compared with. */
export function paceQuery(week?: string) {
  return queryOptions({
    queryKey: ["lab", "pace", { week: week ?? "current" }],
    queryFn: ({ signal }) => fetchPace({ data: { week }, signal }),
    ...live<PaceData>(() => week === undefined),
  });
}
