import { addDays, daysBetween, localParts, startOfWeek, weekdayOf } from "@/lib/time";

/** A dated brew. `ts` is when it finished, in unix seconds. */
export interface Brew {
  ts: number;
  code: number;
  n: number;
  durationS: number | null;
  /** `ts` is to the second; otherwise it is to the minute. */
  exact: boolean;
  /** The board caught up on this brew later and only knows an interval. */
  approx: boolean;
}

/** Longest time between two finished brews of the same rush. */
export const RUSH_GAP_S = 120;
export const RUSH_MIN_BREWS = 5;

/** A brew started within this long of the previous one finishing counts as queued. */
export const QUEUE_IDLE_S = 60;

/** The first full Monday-started week; the days before it hold a single brew. */
export const FIRST_FULL_DAY = "2026-08-10";

/** Days on which some brews never reached the database. */
export const INCOMPLETE_DAYS: ReadonlySet<string> = new Set(["2026-09-10", "2026-09-11", "2026-11-13"]);

export function isWorkday(date: string): boolean {
  return weekdayOf(date) < 5;
}

/** Whether a day's count can go into an average: recorded in full, and over. */
export function isCompleteDay(date: string, today: string): boolean {
  return date >= FIRST_FULL_DAY && date < today && !INCOMPLETE_DAYS.has(date);
}

export function completeWorkdays(first: string, today: string): string[] {
  const out: string[] = [];
  for (let d = first; d < today; d = addDays(d, 1)) if (isWorkday(d) && isCompleteDay(d, today)) out.push(d);
  return out;
}

const HOT_WATER = new Set([0x0d, 0x2d]);
const DOUBLES = new Set([0x11, 0x12, 0x13, 0x3f]);
const DOPPIO = 0x30;

export function cupsOf(code: number, n: number): number {
  return DOUBLES.has(code) ? 2 * n : n;
}

/** Grinds of coffee: one per cup, two for a doppio, none for hot water. */
export function shotsOf(code: number, n: number): number {
  if (HOT_WATER.has(code)) return 0;
  return code === DOPPIO ? 2 * n : cupsOf(code, n);
}

export interface Run {
  /** When the first and the last brew of the run finished. */
  start: number;
  end: number;
  brews: number;
  rows: Brew[];
}

function toRun(rows: Brew[]): Run {
  return { start: rows[0]!.ts, end: rows[rows.length - 1]!.ts, brews: rows.reduce((sum, r) => sum + r.n, 0), rows };
}

/** Maximal runs of brews (sorted by time) that finished at most `maxGapS` apart. */
export function detectRuns(brews: Brew[], maxGapS = RUSH_GAP_S, minBrews = RUSH_MIN_BREWS): Run[] {
  const runs: Run[] = [];
  let current: Brew[] = [];
  const close = () => {
    if (current.length === 0) return;
    const run = toRun(current);
    if (run.brews >= minBrews) runs.push(run);
    current = [];
  };
  for (const b of brews) {
    if (current.length > 0 && b.ts - current[current.length - 1]!.ts > maxGapS) close();
    current.push(b);
  }
  close();
  return runs;
}

export function longestRun(runs: Run[]): Run | null {
  return runs.reduce<Run | null>((best, r) => (best === null || r.brews > best.brews ? r : best), null);
}

/** Pairs of consecutive brews on the same Paris day, for the days `include` accepts. */
function sameDayPairs(brews: Brew[], include: (date: string) => boolean): [Brew, Brew][] {
  const pairs: [Brew, Brew][] = [];
  let prev: { brew: Brew; date: string } | null = null;
  for (const brew of brews) {
    const date = localParts(brew.ts).date;
    if (prev && prev.date === date && include(date)) pairs.push([prev.brew, brew]);
    prev = { brew, date };
  }
  return pairs;
}

/** Seconds between consecutive brews finishing on the same day, leaving out approximate times. */
export function gapsBetween(brews: Brew[], include: (date: string) => boolean): number[] {
  return sameDayPairs(brews, include)
    .filter(([a, b]) => !a.approx && !b.approx)
    .map(([a, b]) => b.ts - a.ts);
}

/** A coffee shorter than this was joined midway by the board, so its start is unknown. */
const MIN_COFFEE_S = 15;

function knownDuration(b: Brew): number | null {
  if (b.durationS === null) return null;
  return b.durationS < MIN_COFFEE_S && !HOT_WATER.has(b.code) ? null : b.durationS;
}

/**
 * Seconds the machine stood idle between consecutive brews of the same day,
 * where both times are to the second and the later brew's duration is known.
 */
export function idleBetween(brews: Brew[], include: (date: string) => boolean): number[] {
  const out: number[] = [];
  for (const [a, b] of sameDayPairs(brews, include)) {
    const duration = knownDuration(b);
    if (!a.exact || !b.exact || duration === null) continue;
    out.push(Math.max(0, b.ts - duration - a.ts));
  }
  return out;
}

export interface Bin {
  /** Bounds in seconds; `from` is exclusive except for the first bin, `to` is inclusive. */
  from: number;
  to: number | null;
  n: number;
}

/** Counts by (from, to] bins. Inclusive upper edges keep minute stamps and second stamps in the same bin. */
export function binGaps(gaps: number[], edges: number[]): Bin[] {
  const bins: Bin[] = [...edges, null].map((to, i) => ({ from: i === 0 ? 0 : edges[i - 1]!, to, n: 0 }));
  for (const g of gaps) bins.find((b) => b.to === null || g <= b.to)!.n++;
  return bins;
}

export function median(xs: number[]): number | null {
  if (xs.length === 0) return null;
  const s = [...xs].sort((a, b) => a - b);
  const mid = s.length >> 1;
  return s.length % 2 ? s[mid]! : (s[mid - 1]! + s[mid]!) / 2;
}

/** The highest count, the earliest one on a tie, and the best of the others. */
export interface Best {
  key: string;
  n: number;
  runnerUp: { key: string; n: number } | null;
}

export function bestOf(counts: Map<string, number>): Best | null {
  const sorted = [...counts].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1));
  const [first, second] = sorted;
  if (!first) return null;
  return { key: first[0], n: first[1], runnerUp: second ? { key: second[0], n: second[1] } : null };
}

export interface Counts {
  /** By Paris date. */
  days: Map<string, number>;
  /** By "YYYY-MM-DD HH" clock hour. */
  hours: Map<string, number>;
  /** By the Monday that starts the week. */
  weeks: Map<string, number>;
}

export function countBrews(brews: Brew[]): Counts {
  const days = new Map<string, number>();
  const hours = new Map<string, number>();
  const weeks = new Map<string, number>();
  const add = (m: Map<string, number>, key: string, n: number) => m.set(key, (m.get(key) ?? 0) + n);
  for (const b of brews) {
    const l = localParts(b.ts);
    add(days, l.date, b.n);
    add(hours, `${l.date} ${String(l.hour).padStart(2, "0")}`, b.n);
    add(weeks, startOfWeek(l.date), b.n);
  }
  return { days, hours, weeks };
}

export interface Streak {
  first: string;
  days: number;
}

/**
 * Runs of consecutive days with a brew. `current` ends today, or yesterday
 * while today has none yet, and is null once a whole day went by without one.
 */
export function streaks(days: Map<string, number>, today: string): { current: Streak | null; longest: Streak | null; zeroDays: number } {
  let longest: Streak | null = null;
  let current: Streak | null = null;
  let zeroDays = 0;
  for (let d = FIRST_FULL_DAY; d <= today; d = addDays(d, 1)) {
    if ((days.get(d) ?? 0) > 0) {
      current = current ? { first: current.first, days: current.days + 1 } : { first: d, days: 1 };
      if (!longest || current.days > longest.days) longest = current;
    } else if (d < today) {
      current = null;
      zeroDays++;
    }
  }
  return { current, longest, zeroDays };
}

export interface MonthMean {
  /** First day of the month. */
  month: string;
  mean: number;
  /** Complete workdays the mean is over. */
  days: number;
}

export function monthlyMeans(days: Map<string, number>, today: string): MonthMean[] {
  const sums = new Map<string, { sum: number; days: number }>();
  for (const d of completeWorkdays(FIRST_FULL_DAY, today)) {
    const month = `${d.slice(0, 7)}-01`;
    const m = sums.get(month) ?? { sum: 0, days: 0 };
    sums.set(month, { sum: m.sum + (days.get(d) ?? 0), days: m.days + 1 });
  }
  return [...sums].map(([month, m]) => ({ month, mean: m.sum / m.days, days: m.days }));
}

const DAY_S = 86_400;

export const NOW_SLOT_S = 600;
export const BUSY_SLOT_S = 1800;

/** Paris hours [from, to) that time-of-day profiles cover. */
export const DAY_FROM_H = 8;
export const DAY_TO_H = 20;

/** Mean brews per day in each slot of `slotS` seconds from midnight, over `dates`. */
export function slotProfile(brews: Brew[], dates: string[], slotS: number): number[] {
  const wanted = new Set(dates);
  const slots = new Array<number>(DAY_S / slotS).fill(0);
  for (const b of brews) {
    const l = localParts(b.ts);
    if (wanted.has(l.date)) slots[Math.floor(l.secondOfDay / slotS)]! += b.n;
  }
  return slots.map((n) => n / Math.max(1, dates.length));
}

/** Mean of each value and its two neighbours. */
export function smooth(xs: number[]): number[] {
  return xs.map((_, i) => {
    const near = xs.slice(Math.max(0, i - 1), i + 2);
    return near.reduce((a, b) => a + b, 0) / near.length;
  });
}

/** What a profile expects in the slot-long window that ends at `secondOfDay`. */
export function expectedInWindow(profile: number[], slotS: number, secondOfDay: number): number {
  const slot = Math.floor(secondOfDay / slotS);
  const into = (secondOfDay % slotS) / slotS;
  return into * (profile[slot] ?? 0) + (1 - into) * (profile[slot - 1] ?? 0);
}

/**
 * Share of each slot the machine spends brewing, on an average day of `dates`.
 * A brew without a usable duration counts as its product's median one.
 */
export function busyShare(brews: Brew[], dates: string[], slotS: number): number[] {
  const known = new Map<number, number[]>();
  for (const b of brews) {
    const d = knownDuration(b);
    if (d !== null) known.set(b.code, [...(known.get(b.code) ?? []), d]);
  }
  const overall = median([...known.values()].flat()) ?? 0;
  const typical = new Map([...known].map(([code, ds]) => [code, median(ds)!]));
  const wanted = new Set(dates);
  const seconds = new Array<number>(DAY_S / slotS).fill(0);
  for (const b of brews) {
    const l = localParts(b.ts);
    if (!wanted.has(l.date)) continue;
    seconds[Math.floor(l.secondOfDay / slotS)]! += (knownDuration(b) ?? typical.get(b.code) ?? overall) * b.n;
  }
  return seconds.map((s) => s / (slotS * Math.max(1, dates.length)));
}

export type Pace = "quiet" | "light" | "busy" | "rush";

export interface RightNow {
  /** Brews that finished in the last `RECENT_S`. */
  recent: number;
  last: Brew | null;
  /** The rush under way: it has enough brews and the next one could still join it. */
  run: Run | null;
  pace: Pace;
}

export const RECENT_S = 600;

/** `brews` are the latest ones, sorted by time; later than `now` means clock skew and counts as now. */
export function rightNow(brews: Brew[], now: number): RightNow {
  const recent = brews.filter((b) => b.ts > now - RECENT_S).reduce((sum, b) => sum + b.n, 0);
  const last = brews[brews.length - 1] ?? null;
  const lastRun = detectRuns(brews).at(-1) ?? null;
  const run = lastRun && last && lastRun.end === last.ts && now - last.ts <= RUSH_GAP_S ? lastRun : null;
  const pace = run ? "rush" : recent === 0 ? "quiet" : recent <= 2 ? "light" : "busy";
  return { recent, last, run, pace };
}

/**
 * Lowest free lane for each interval so that none overlap; intervals must be
 * sorted by `from`.
 */
export function packLanes(intervals: { from: number; to: number }[]): number[] {
  const ends: number[] = [];
  return intervals.map(({ from, to }) => {
    let lane = ends.findIndex((end) => end <= from);
    if (lane < 0) lane = ends.length;
    ends[lane] = to;
    return lane;
  });
}

/** Position of `date` in [first, next), from 0 to 1, at the middle of the day. */
export function datePosition(date: string, first: string, next: string): number {
  return (daysBetween(first, date) + 0.5) / daysBetween(first, next);
}
