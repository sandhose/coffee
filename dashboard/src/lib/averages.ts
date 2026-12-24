import type { CompactRow } from "./aggregate";
import { isCompleteDay } from "./incomplete";
import { addDays, localParts, weekdayOf } from "./time";

export const round1 = (x: number) => Math.round(x * 10) / 10;

/**
 * For each of `workdays`, the mean of it and the `window - 1` before it; those
 * without a full window are absent.
 */
export function rollingMean(workdays: string[], brewsOn: (date: string) => number, window = 5): Map<string, number> {
  const out = new Map<string, number>();
  let sum = 0;
  workdays.forEach((date, i) => {
    sum += brewsOn(date);
    if (i >= window) sum -= brewsOn(workdays[i - window]!);
    if (i >= window - 1) out.set(date, round1(sum / window));
  });
  return out;
}

export const MINUTES_PER_DAY = 1440;
export const MINUTES_PER_WEEK = 7 * MINUTES_PER_DAY;

/** Paris wall-clock minutes since Monday 00:00. */
export function minuteOfWeek(ts: number): number {
  const l = localParts(ts);
  return l.weekday * MINUTES_PER_DAY + l.hour * 60 + l.minute;
}

/** Brews of several weeks laid over one another: [minute of the week, brews]. */
export type OverlaidBrew = [minute: number, n: number];

export function overlayWeeks(rows: CompactRow[]): OverlaidBrew[] {
  return rows.map((r) => [minuteOfWeek(r.ts), r.n]);
}

/** How many complete days of each weekday [first, next) has, Monday first. */
export function daysByWeekday(first: string, next: string, today: string, incomplete: ReadonlySet<string>): number[] {
  const days = new Array<number>(7).fill(0);
  for (let d = first; d < next; d = addDays(d, 1)) if (isCompleteDay(d, today, incomplete)) days[weekdayOf(d)]!++;
  return days;
}

export interface AverageWeek {
  /** Per hour and per weekday, counting only the part of the week before the cutoff. */
  hour: number[];
  weekday: number[];
  /** Per weekday, whole days. */
  weekdayFull: number[];
  total: number;
}

/**
 * The average week, up to `cutoff` minutes into it: each weekday is the mean of
 * the `days` of that weekday that `brews` come from.
 */
export function averageWeek(brews: OverlaidBrew[], days: number[], cutoff = MINUTES_PER_WEEK): AverageWeek {
  const hour = new Array<number>(24).fill(0);
  const weekday = new Array<number>(7).fill(0);
  const weekdayFull = new Array<number>(7).fill(0);
  let total = 0;
  for (const [minute, n] of brews) {
    const day = Math.floor(minute / MINUTES_PER_DAY);
    const share = n / days[day]!;
    weekdayFull[day]! += share;
    if (minute >= cutoff) continue;
    weekday[day]! += share;
    hour[Math.floor((minute % MINUTES_PER_DAY) / 60)]! += share;
    total += share;
  }
  return { hour: hour.map(round1), weekday: weekday.map(round1), weekdayFull: weekdayFull.map(round1), total: round1(total) };
}

/** Fewer weeks would show the habits of single people rather than of the office. */
export const PROFILE_MIN_WEEKS = 4;
export const PROFILE_FROM_HOUR = 8;
export const PROFILE_TO_HOUR = 18;

export interface QuarterProfile {
  /** Average brews per workday in each quarter hour from PROFILE_FROM_HOUR to PROFILE_TO_HOUR. */
  slots: number[];
  /** Share of the workday brews made outside of those hours. */
  outside: number;
}

/** `brews` come from `workdays` complete workdays. Null when there are too few weeks to hide individual habits. */
export function quarterProfile(brews: OverlaidBrew[], weeks: number, workdays: number): QuarterProfile | null {
  if (!workdays || weeks < PROFILE_MIN_WEEKS) return null;
  const slots = new Array<number>((PROFILE_TO_HOUR - PROFILE_FROM_HOUR) * 4).fill(0);
  let total = 0;
  let outside = 0;
  for (const [minute, n] of brews) {
    if (minute >= 5 * MINUTES_PER_DAY) continue;
    total += n;
    const slot = Math.floor((minute % MINUTES_PER_DAY) / 15) - PROFILE_FROM_HOUR * 4;
    if (slot >= 0 && slot < slots.length) slots[slot]! += n;
    else outside += n;
  }
  return { slots: slots.map((x) => Math.round((x / workdays) * 100) / 100), outside: total ? outside / total : 0 };
}
