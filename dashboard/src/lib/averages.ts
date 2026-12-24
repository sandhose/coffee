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

export interface QuarterProfile {
  /** Brews in each quarter hour of the day. */
  slots: number[];
}

/**
 * With `workdays`, the average per workday over the Monday to Friday brews of
 * that many complete workdays; with null, the sums over all of `brews`.
 */
export function quarterProfile(brews: OverlaidBrew[], workdays: number | null): QuarterProfile {
  const slots = new Array<number>(96).fill(0);
  for (const [minute, n] of brews) {
    if (workdays !== null && minute >= 5 * MINUTES_PER_DAY) continue;
    slots[Math.floor((minute % MINUTES_PER_DAY) / 15)]! += n;
  }
  const days = Math.max(1, workdays ?? 1);
  return { slots: slots.map((x) => Math.round((x / days) * 100) / 100) };
}
