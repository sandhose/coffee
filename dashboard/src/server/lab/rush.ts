import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import {
  BUSY_SLOT_S, DAY_FROM_H, DAY_TO_H, NOW_SLOT_S, QUEUE_IDLE_S, RUSH_GAP_S, bestOf, binGaps, busyShare, countBrews, detectRuns, gapsBetween, idleBetween,
  latestBrews, longestRun, monthlyMeans, slotProfile, smooth, startOf, streaks, stripRuns, type Best, type Bin, type Brew, type MonthMean, type Streak,
} from "@/lab/rush/core";
import { emptySeries, type SeriesCounts } from "@/lib/aggregate";
import { FIRST_FULL_DATE, completeWorkdays, gapDates, isCompleteDay } from "@/lib/incomplete";
import { FLAG_APPROX, cupsOf, isCare, seriesOf, shotsOf } from "@/lib/products";
import { median } from "@/lib/stats";
import { addDays, isWorkday, localParts, midnightUtc, startOfWeek } from "@/lib/time";
import { live } from "@/queries/live";
import { allEvents, cachedUntilChange, missingBrews, nowS } from "../db";

interface Loaded {
  brews: Brew[];
  /** Millilitres over the brews that report a volume, dated or not. */
  volumeMl: number;
  volumeKnown: number;
  /** All brews, the undated ones included. */
  total: number;
  cups: number;
  shots: number;
}

function loadBrews(db: D1Database): Promise<Loaded> {
  return cachedUntilChange(db, "lab:rush:brews", async () => {
    const { dated, undated } = await allEvents(db);
    const out: Loaded = { brews: [], volumeMl: 0, volumeKnown: 0, total: 0, cups: 0, shots: 0 };
    for (const r of [...undated.map((e) => ({ ...e, ts: null })), ...dated]) {
      if (isCare(r.code)) continue;
      out.total += r.n;
      out.cups += r.n * cupsOf(r.code);
      out.shots += r.n * shotsOf(r.code);
      if (r.volume_ml !== null) {
        out.volumeMl += r.volume_ml;
        out.volumeKnown += r.n;
      }
      if (r.ts === null) continue;
      out.brews.push({
        ts: r.ts,
        code: r.code,
        n: r.n,
        durationS: r.duration_s,
        exact: r.exact === 1,
        approx: (r.flags & FLAG_APPROX) !== 0,
      });
    }
    return out;
  });
}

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
    const { brews } = await loadBrews(env.DB);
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
    const { brews } = await loadBrews(env.DB);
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

const PROFILE_DAYS = 56;

/** Only the hours many people share leave the server: earlier brews would single out individuals. */
function sharedHours(profile: number[]): number[] {
  const slotsPerHour = profile.length / 24;
  return profile.map((v, i) => (i >= DAY_FROM_H * slotsPerHour && i < DAY_TO_H * slotsPerHour ? v : 0));
}

export interface RushNow {
  now: number;
  /** The last hour of brews and the rush they belong to, sorted by time. */
  latest: Brew[];
  /** Mean brews per `NOW_SLOT_S` slot, smoothed over neighbouring slots; 0 outside the shared hours. */
  profile: number[];
  workday: boolean;
  /** Days the profile averages. */
  days: number;
}

const fetchNow = createServerFn({ method: "GET" }).handler(async (): Promise<RushNow> => {
  const now = nowS();
  const data = await cachedUntilChange(env.DB, "lab:rush:now", async (today): Promise<Omit<RushNow, "now" | "latest">> => {
    const { brews } = await loadBrews(env.DB);
    const incomplete = await incompleteDates(env.DB);
    const workday = isWorkday(today);
    const dates: string[] = [];
    for (let d = addDays(today, -PROFILE_DAYS); d < today; d = addDays(d, 1)) {
      if (isCompleteDay(d, today, incomplete) && isWorkday(d) === workday) dates.push(d);
    }
    return { profile: sharedHours(smooth(slotProfile(brews, dates, NOW_SLOT_S))), workday, days: dates.length };
  });
  return { now, latest: latestBrews((await loadBrews(env.DB)).brews, now), ...data };
});

export function rushNowQuery() {
  return queryOptions({
    queryKey: ["lab", "rush", "now"],
    queryFn: ({ signal }) => fetchNow({ signal }),
    ...live<RushNow>(() => true),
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
    const { brews } = await loadBrews(env.DB);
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

export interface Records {
  today: string;
  /** Each `key` is a Paris date, a "YYYY-MM-DD HH" hour or the Monday of a week. */
  day: Best | null;
  hour: Best | null;
  week: Best | null;
  run: { date: string; start: number; end: number; brews: number; approx: boolean } | null;
  streak: { current: Streak | null; longest: Streak | null; zeroDays: number };
  totals: Pick<Loaded, "total" | "cups" | "shots" | "volumeMl" | "volumeKnown">;
  /** Today's and this week's marks against the records. */
  current: { day: number; hour: number; week: number; run: number };
}

const fetchRecords = createServerFn({ method: "GET" }).handler(() =>
  cachedUntilChange(env.DB, "lab:rush:records", async (today): Promise<Records> => {
    const { brews, ...totals } = await loadBrews(env.DB);
    const { days, hours, weeks } = countBrews(brews);
    const run = longestRun(detectRuns(brews));
    const dayStart = midnightUtc(today);
    const todays = brews.filter((b) => b.ts >= dayStart);
    return {
      today,
      day: bestOf(days),
      hour: bestOf(hours),
      week: bestOf(weeks),
      run: run && {
        date: localParts(run.start).date,
        start: run.start,
        end: run.end,
        brews: run.brews,
        approx: run.rows.some((r) => r.approx),
      },
      streak: streaks(days, today),
      totals,
      current: {
        day: days.get(today) ?? 0,
        hour: bestOf(countBrews(todays).hours)?.n ?? 0,
        week: weeks.get(startOfWeek(today)) ?? 0,
        run: longestRun(detectRuns(todays, RUSH_GAP_S, 1))?.brews ?? 0,
      },
    };
  }),
);

export function recordsQuery() {
  return queryOptions({
    queryKey: ["lab", "rush", "records"],
    queryFn: ({ signal }) => fetchRecords({ signal }),
    ...live<Records>(() => true),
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
    const { days } = countBrews((await loadBrews(env.DB)).brews);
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
