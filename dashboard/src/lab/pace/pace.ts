// How a day compares with earlier days on the same weekday. Times are minutes
// since Paris midnight, clamped to [DAY_START, DAY_END].

import { addDays, startOfWeek, weekdayOf } from "@/lib/time";

/**
 * Earlier and later brews are few enough to be one person's habit, so they are
 * only ever counted at the edge of the window, never at their own time.
 */
export const DAY_START = 8 * 60;
export const DAY_END = 20 * 60;

/** Monday of the first full week of data. */
export const FIRST_DAY = "2026-08-10";

/** Days on which some brews never reached the database. */
export const INCOMPLETE_DAYS: ReadonlySet<string> = new Set(["2026-09-10", "2026-09-11", "2026-11-13"]);

export const REFERENCE_WEEKS = 12;

/** Fewer earlier days than this say little about what is normal. */
export const MIN_REFERENCE = 4;

export interface PaceDay {
  date: string;
  /** Minute of each brew, ascending. */
  minutes: number[];
}

export interface PaceData {
  now: number;
  today: string;
  /** Every day from REFERENCE_WEEKS before the week to its Sunday or today, empty days included. */
  days: PaceDay[];
}

export interface Band {
  low: number;
  mid: number;
  high: number;
}

export interface Pace {
  date: string;
  /** Position in the day, between DAY_START and DAY_END. */
  minute: number;
  /** No more brews are expected. */
  done: boolean;
  /** Brews up to `minute`. */
  minutes: number[];
  count: number;
  /** Earlier days on this weekday, latest first. */
  reference: PaceDay[];
  /** Quartiles of the reference days' counts up to `minute`. */
  usual: Band;
  /** Quartiles of the reference days' totals. */
  usualTotal: Band;
  /** 10th, 50th and 90th percentiles of the projected total. */
  expected: Band;
}

export function clampMinute(minute: number): number {
  return Math.min(Math.max(minute, DAY_START), DAY_END);
}

/** Groups brews into one entry per Paris day of [first, next). */
export function toDays(rows: { date: string; minute: number; n: number }[], first: string, next: string): PaceDay[] {
  const days: PaceDay[] = [];
  const index = new Map<string, PaceDay>();
  for (let date = first; date < next; date = addDays(date, 1)) {
    const day = { date, minutes: [] };
    days.push(day);
    index.set(date, day);
  }
  for (const r of rows) {
    const day = index.get(r.date);
    for (let i = 0; day && i < r.n; i++) day.minutes.push(clampMinute(r.minute));
  }
  for (const day of days) day.minutes.sort((a, b) => a - b);
  return days;
}

/** Linear-interpolation quantile; 0 for an empty list. */
export function quantile(values: number[], p: number): number {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const at = (sorted.length - 1) * p;
  const lo = Math.floor(at);
  const a = sorted[lo]!;
  return a + ((sorted[lo + 1] ?? a) - a) * (at - lo);
}

function band(values: number[], tail: number): Band {
  return { low: quantile(values, tail), mid: quantile(values, 0.5), high: quantile(values, 1 - tail) };
}

export function countBy(minutes: number[], minute: number): number {
  return minutes.filter((m) => m <= minute).length;
}

/** Complete days on the weekday of `date` in the weeks before it, latest first. */
export function referenceDays(days: PaceDay[], date: string): PaceDay[] {
  const oldest = addDays(date, -7 * REFERENCE_WEEKS);
  const weekday = weekdayOf(date);
  return days
    .filter(
      (d) =>
        d.date < date &&
        d.date >= oldest &&
        d.date >= FIRST_DAY &&
        weekdayOf(d.date) === weekday &&
        !INCOMPLETE_DAYS.has(d.date),
    )
    .sort((a, b) => (a.date < b.date ? 1 : -1));
}

/** Quartiles of the reference days' running totals at `minute`. */
export function usualAt(reference: PaceDay[], minute: number): Band {
  return band(
    reference.map((d) => countBy(d.minutes, minute)),
    0.25,
  );
}

/** Weight, in brews, of the reference against the day's own pace. */
const PRIOR_BREWS = 20;

/**
 * Projected running total at `at`, given `count` brews by `minute`: what the
 * reference days added in between, scaled by the day's own pace so far. Early
 * in the day the counts are small and the scale stays close to 1.
 */
export function projectAt(reference: PaceDay[], count: number, minute: number, at: number): Band {
  if (reference.length === 0) return { low: count, mid: count, high: count };
  const soFar = reference.map((d) => countBy(d.minutes, minute));
  const mean = soFar.reduce((a, b) => a + b, 0) / soFar.length;
  const scale = (count + PRIOR_BREWS) / (mean + PRIOR_BREWS);
  const added = band(
    reference.map((d, i) => countBy(d.minutes, at) - soFar[i]!),
    0.1,
  );
  return { low: count + scale * added.low, mid: count + scale * added.mid, high: count + scale * added.high };
}

export function paceOf(days: PaceDay[], date: string, at: number): Pace {
  const minute = clampMinute(at);
  const minutes = (days.find((d) => d.date === date)?.minutes ?? []).filter((m) => m <= minute);
  const reference = referenceDays(days, date);
  return {
    date,
    minute,
    done: minute === DAY_END,
    minutes,
    count: minutes.length,
    reference,
    usual: usualAt(reference, minute),
    usualTotal: usualAt(reference, DAY_END),
    expected: projectAt(reference, minutes.length, minute, DAY_END),
  };
}

export type Verdict = "below" | "normal" | "above";

/** Where `count` falls against the middle half of the reference days. */
export function verdictOf(count: number, usual: Band): Verdict {
  if (count < usual.low) return "below";
  if (count > usual.high) return "above";
  return "normal";
}

/**
 * The first minute at which the median reference day has `count` brews, or null
 * when it never does or has them from the start.
 */
export function usualTimeOf(reference: PaceDay[], count: number): number | null {
  if (count === 0 || usualAt(reference, DAY_START).mid >= count) return null;
  for (let m = DAY_START + 1; m <= DAY_END; m++) if (usualAt(reference, m).mid >= count) return m;
  return null;
}

export const HOURS = Array.from({ length: (DAY_END - DAY_START) / 60 }, (_, i) => DAY_START / 60 + i);

/** Brews per hour of HOURS; a brew at DAY_END counts in the last one. */
export function hourly(minutes: number[]): number[] {
  const counts = HOURS.map(() => 0);
  for (const m of minutes) counts[Math.min(Math.floor((m - DAY_START) / 60), HOURS.length - 1)]!++;
  return counts;
}

export interface HourPace {
  hour: number;
  count: number;
  /** Mean over the reference days, so that the hours add up to a day. */
  mean: number;
  low: number;
  high: number;
  state: "past" | "current" | "future";
}

export function hourPaces(pace: Pace): HourPace[] {
  const own = hourly(pace.minutes);
  const reference = pace.reference.map((d) => hourly(d.minutes));
  return HOURS.map((hour, i) => {
    const counts = reference.map((r) => r[i]!);
    const { low, high } = band(counts, 0.25);
    return {
      hour,
      count: own[i]!,
      mean: counts.reduce((a, b) => a + b, 0) / Math.max(1, counts.length),
      low,
      high,
      state: (hour + 1) * 60 <= pace.minute ? "past" : hour * 60 <= pace.minute ? "current" : "future",
    };
  });
}

/** One entry per day of the week of `date`; days after it have only a reference. */
export function weekPaces(days: PaceDay[], date: string, minute: number): { pace: Pace; state: "past" | "current" | "future" }[] {
  const monday = startOfWeek(date);
  return Array.from({ length: 7 }, (_, i) => {
    const d = addDays(monday, i);
    if (d < date) return { pace: paceOf(days, d, DAY_END), state: "past" };
    if (d === date) return { pace: paceOf(days, d, minute), state: "current" };
    return { pace: paceOf(days.filter((x) => x.date !== d), d, DAY_START), state: "future" };
  });
}

export interface Lane {
  key: string;
  label: string;
  date: string;
  count: number;
  total: number;
}

/** Earlier days to race against: the day before, the last three same weekdays and the busiest one. */
export function raceLanes(days: PaceDay[], pace: Pace): Lane[] {
  const lane = (key: string, label: string, day: PaceDay): Lane => ({
    key,
    label,
    date: day.date,
    count: countBy(day.minutes, pace.minute),
    total: day.minutes.length,
  });
  const lanes: Lane[] = [];
  const before = days.find((d) => d.date === addDays(pace.date, -1));
  if (before && before.date >= FIRST_DAY && !INCOMPLETE_DAYS.has(before.date)) lanes.push(lane("before", "Day before", before));
  const recent = pace.reference.slice(0, 3);
  for (const day of recent) {
    const weeks = Math.round((Date.parse(pace.date) - Date.parse(day.date)) / (7 * 86_400_000));
    lanes.push(lane(day.date, weeks === 1 ? "A week before" : `${weeks} weeks before`, day));
  }
  const busiest = pace.reference.reduce<PaceDay | null>((a, d) => (!a || d.minutes.length > a.minutes.length ? d : a), null);
  if (busiest && !recent.includes(busiest)) lanes.push(lane("busiest", "Busiest", busiest));
  return lanes;
}

/** Round axis ticks from 0 up to at least `max`. */
export function ticksUpTo(max: number): number[] {
  const step = [1, 2, 5, 10, 20, 25, 50, 100].find((s) => max / s <= 4) ?? Math.ceil(max / 4);
  const count = Math.max(1, Math.ceil(max / step));
  return Array.from({ length: count + 1 }, (_, i) => i * step);
}

export function minuteLabel(minute: number): string {
  return `${String(Math.floor(minute / 60)).padStart(2, "0")}:${String(Math.floor(minute % 60)).padStart(2, "0")}`;
}
