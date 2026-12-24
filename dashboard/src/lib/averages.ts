import type { CompactRow } from "./aggregate";
import { addDays, localParts, startOfWeek, weekdayOf } from "./time";

export const round1 = (x: number) => Math.round(x * 10) / 10;

export interface DayCount {
  date: string;
  total: number;
}

export function isWorkday(date: string): boolean {
  return weekdayOf(date) < 5;
}

/** The first Monday whose whole week is covered by data starting on `firstDate`. */
export function firstFullMonday(firstDate: string): string {
  const monday = startOfWeek(firstDate);
  return monday === firstDate ? monday : addDays(monday, 7);
}

/** Mean brews per Monday-to-Friday day before `today`, or null without such a day. */
export function workdayAverage(days: DayCount[], today: string): { average: number; days: number } | null {
  const counted = days.filter((d) => d.date < today && isWorkday(d.date));
  if (!counted.length) return null;
  return { average: round1(counted.reduce((a, d) => a + d.total, 0) / counted.length), days: counted.length };
}

/**
 * For each finished workday, the mean of it and the `window - 1` workdays
 * before; dates without a full window are absent. `days` must be consecutive.
 */
export function rollingWorkdayAverage(days: DayCount[], today: string, window = 5): Map<string, number> {
  const out = new Map<string, number>();
  const counted = days.filter((d) => d.date < today && isWorkday(d.date));
  let sum = 0;
  counted.forEach((d, i) => {
    sum += d.total;
    if (i >= window) sum -= counted[i - window]!.total;
    if (i >= window - 1) out.set(d.date, round1(sum / window));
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

export interface ReferenceAverage {
  /** Per hour and per weekday, counting only the part of the week before the cutoff. */
  hour: number[];
  weekday: number[];
  /** Per weekday, whole days. */
  weekdayFull: number[];
  total: number;
}

/** The average week of `weeks` overlaid weeks, up to `cutoff` minutes into it. */
export function referenceAverage(brews: OverlaidBrew[], weeks: number, cutoff = MINUTES_PER_WEEK): ReferenceAverage {
  const hour = new Array<number>(24).fill(0);
  const weekday = new Array<number>(7).fill(0);
  const weekdayFull = new Array<number>(7).fill(0);
  let total = 0;
  for (const [minute, n] of brews) {
    const day = Math.floor(minute / MINUTES_PER_DAY);
    weekdayFull[day]! += n;
    if (minute >= cutoff) continue;
    weekday[day]! += n;
    hour[Math.floor((minute % MINUTES_PER_DAY) / 60)]! += n;
    total += n;
  }
  const mean = (x: number) => round1(x / weeks);
  return { hour: hour.map(mean), weekday: weekday.map(mean), weekdayFull: weekdayFull.map(mean), total: mean(total) };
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

/** Null when there are too few weeks to hide individual habits. */
export function quarterProfile(brews: OverlaidBrew[], weeks: number): QuarterProfile | null {
  if (weeks < PROFILE_MIN_WEEKS) return null;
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
  const days = weeks * 5;
  return { slots: slots.map((x) => Math.round((x / days) * 100) / 100), outside: total ? outside / total : 0 };
}
