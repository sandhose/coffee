import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { emptySeries, type SeriesCounts } from "@/lib/aggregate";
import { FIRST_FULL_DATE, completeWorkdays, gapDates, isCompleteDay } from "@/lib/incomplete";
import { seriesOf } from "@/lib/products";
import {
  BUSY_SLOT_S, QUEUE_IDLE_S, RUSH_GAP_S, binGaps, busyShare, countBrews, detectRuns, gapsBetween, idleBetween, monthlyMeans, slotProfile, startOf,
  stripRuns, type Bin, type Brew, type MonthMean,
} from "@/lib/rush";
import { median } from "@/lib/stats";
import { addDays, isWorkday, localParts, startOfWeek } from "@/lib/time";
import { live } from "@/queries/live";
import { cachedUntilChange, missingBrews, nowS } from "../db";
import { loadBrews, sharedHours } from "../rush";

const incompleteDates = async (db: D1Database) => gapDates(await missingBrews(db));

export interface RushRun {
  date: string;
  start: number;
  end: number;
  /** When the first brew started, as far as its duration is known. */
  from: number;
  brews: number;
  mix: SeriesCounts;
}

export interface Rushes {
  runs: RushRun[];
  /** The runs that are drawn brew by brew. */
  strips: (RushRun & { rows: Brew[] })[];
}

const fetchRuns = createServerFn({ method: "GET" }).handler(() =>
  cachedUntilChange(env.DB, "lab:rush:runs", async (): Promise<Rushes> => {
    const brews = await loadBrews(env.DB);
    const runs = detectRuns(brews).map(({ rows, ...run }) => {
      const mix = emptySeries();
      for (const b of rows) mix[seriesOf(b.code)] += b.n;
      return { ...run, date: localParts(run.start).date, from: startOf(rows[0]!), mix, rows };
    });
    const strips = new Set([...stripRuns(runs, "longest"), ...stripRuns(runs, "latest")]);
    return { runs: runs.map(({ rows, ...run }) => run), strips: [...strips] };
  }),
);

export function runsQuery() {
  return queryOptions({
    queryKey: ["lab", "rush", "runs"],
    queryFn: ({ signal }) => fetchRuns({ signal }),
    ...live<Rushes>(() => true),
  });
}

export interface GapDistribution {
  bins: Bin[];
  total: number;
  medianS: number | null;
  /** How many are at most `withinS`. */
  within: number;
  withinS: number;
}

export interface Gaps {
  between: GapDistribution;
  /** Null until brews with known durations exist. */
  idle: GapDistribution | null;
}

function distribution(gaps: number[], edges: number[], withinS: number): GapDistribution {
  return { bins: binGaps(gaps, edges), total: gaps.length, medianS: median(gaps), within: gaps.filter((g) => g <= withinS).length, withinS };
}

const BETWEEN_EDGES_S = [1, 2, 3, 5, 10, 20, 30, 60].map((m) => m * 60);
const IDLE_EDGES_S = [15, 30, 60, 120, 300, 600, 1200, 3600];

const fetchGaps = createServerFn({ method: "GET" }).handler(() =>
  cachedUntilChange(env.DB, "lab:rush:gaps", async (): Promise<Gaps> => {
    const brews = await loadBrews(env.DB);
    const incomplete = await incompleteDates(env.DB);
    const include = (date: string) => date >= FIRST_FULL_DATE && isWorkday(date) && !incomplete.has(date);
    const idle = idleBetween(brews, include);
    return {
      between: distribution(gapsBetween(brews, include), BETWEEN_EDGES_S, RUSH_GAP_S),
      idle: idle.length > 0 ? distribution(idle, IDLE_EDGES_S, QUEUE_IDLE_S) : null,
    };
  }),
);

export function gapsQuery() {
  return queryOptions({
    queryKey: ["lab", "rush", "gaps"],
    queryFn: ({ signal }) => fetchGaps({ signal }),
    ...live<Gaps>(() => true),
  });
}

export interface BusyDay {
  now: number;
  /** Share of each `BUSY_SLOT_S` slot spent brewing, 0 to 1; 0 outside the shared hours. */
  share: number[];
  brews: number[];
  first: string;
  days: number;
}

const fetchBusy = createServerFn({ method: "GET" }).handler(async (): Promise<BusyDay> => {
  const data = await cachedUntilChange(env.DB, "lab:rush:busy", async (today): Promise<Omit<BusyDay, "now">> => {
    const brews = await loadBrews(env.DB);
    const first = addDays(startOfWeek(today), -12 * 7);
    const dates = completeWorkdays(first, today, await incompleteDates(env.DB));
    return {
      share: sharedHours(busyShare(brews, dates, BUSY_SLOT_S)),
      brews: sharedHours(slotProfile(brews, dates, BUSY_SLOT_S)),
      first,
      days: dates.length,
    };
  });
  return { now: nowS(), ...data };
});

export function busyQuery() {
  return queryOptions({
    queryKey: ["lab", "rush", "busy"],
    queryFn: ({ signal }) => fetchBusy({ signal }),
    ...live<BusyDay>(() => true),
  });
}

export interface WorkdayTrend {
  today: string;
  first: string;
  days: { date: string; brews: number; complete: boolean }[];
  months: MonthMean[];
}

const fetchTrend = createServerFn({ method: "GET" }).handler(() =>
  cachedUntilChange(env.DB, "lab:rush:trend", async (today): Promise<WorkdayTrend> => {
    const { days } = countBrews(await loadBrews(env.DB));
    const incomplete = await incompleteDates(env.DB);
    const out: WorkdayTrend["days"] = [];
    for (let d = FIRST_FULL_DATE; d <= today; d = addDays(d, 1)) {
      if (isWorkday(d)) out.push({ date: d, brews: days.get(d) ?? 0, complete: isCompleteDay(d, today, incomplete) });
    }
    return { today, first: FIRST_FULL_DATE, days: out, months: monthlyMeans(days, today, incomplete) };
  }),
);

export function trendQuery() {
  return queryOptions({
    queryKey: ["lab", "rush", "trend"],
    queryFn: ({ signal }) => fetchTrend({ signal }),
    ...live<WorkdayTrend>(() => true),
  });
}
