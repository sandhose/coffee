// Period-to-date counts and what to compare them with, in Paris time.

import { addDays, addMonths, daysBetween, localParts, midnightUtc, offsetSeconds, startOfMonth, startOfWeek, weekdayOf } from "../time";
import type { PeriodStat, SparkPoint } from "../types/overview";

/** The first full week of data; only one brew was recorded in the week before. */
export const FIRST_FULL_DATE = "2026-08-10";

export const MEDIAN_WEEKS = 8;
const MIN_MEDIAN_WEEKS = 3;
const SPARK_DAYS = 14;
const SPARK_WEEKS = 12;
const SPARK_MONTHS = 6;
export const WORKDAY_WEEKS = 12;

export interface TimedCount {
  ts: number;
  n: number;
}

/** Unix seconds at which a Paris clock shows `secondOfDay` on `date`. */
export function wallClock(date: string, secondOfDay: number): number {
  const midnight = midnightUtc(date);
  const ts = midnight + secondOfDay;
  return ts + offsetSeconds(midnight) - offsetSeconds(ts);
}

export function median(values: number[]): number | null {
  if (values.length === 0) return null;
  const s = [...values].sort((a, b) => a - b);
  const mid = s.length >> 1;
  return s.length % 2 ? s[mid]! : (s[mid - 1]! + s[mid]!) / 2;
}

function countBetween(brews: TimedCount[], from: number, to: number): number {
  let sum = 0;
  for (const b of brews) if (b.ts >= from && b.ts < to) sum += b.n;
  return sum;
}

/** First date whose brews `periodStats` and `perWorkday` can need on `today`. */
export function windowStart(today: string): string {
  const start = addMonths(today, 1 - SPARK_MONTHS);
  return start < FIRST_FULL_DATE ? FIRST_FULL_DATE : start;
}

/** `brews` must cover every date from `windowStart` on. */
export function periodStats(brews: TimedCount[], now: number): { today: PeriodStat; week: PeriodStat; month: PeriodStat } {
  const { date: today, secondOfDay } = localParts(now);
  const until = now + 1;
  const upTo = (date: string) => wallClock(date, secondOfDay) + 1;
  const count = (first: string, to: number) => countBetween(brews, midnightUtc(first), to);

  const daily = new Map<string, number>();
  for (const b of brews) {
    if (b.ts >= until) continue;
    const date = localParts(b.ts).date;
    daily.set(date, (daily.get(date) ?? 0) + b.n);
  }
  /** Consecutive periods from their first dates; what precedes the first full week is cut off. */
  const spark = (starts: string[], nextOf: (start: string) => string): SparkPoint[] =>
    starts.flatMap((start) => {
      const first = start < FIRST_FULL_DATE ? FIRST_FULL_DATE : start;
      const end = addDays(nextOf(start), -1);
      const last = end > today ? today : end;
      if (first > last) return [];
      let sum = 0;
      for (let d = first; d <= last; d = addDays(d, 1)) sum += daily.get(d) ?? 0;
      return [{ first, last, count: sum }];
    });
  const back = (n: number, startOf: (i: number) => string) => Array.from({ length: n }, (_, i) => startOf(n - 1 - i));

  const sameWeekday = Array.from({ length: MEDIAN_WEEKS }, (_, i) => addDays(today, -7 * (i + 1))).filter((d) => d >= FIRST_FULL_DATE);
  const usual = sameWeekday.length >= MIN_MEDIAN_WEEKS ? median(sameWeekday.map((d) => count(d, upTo(d)))) : null;

  const monday = startOfWeek(today);
  const lastMonday = addDays(monday, -7);
  const lastWeekUntil = addDays(today, -7);

  const month = startOfMonth(today);
  const lastMonth = addMonths(today, -1);
  const lastMonthEnd = addDays(month, -1);
  const sameDay = addDays(lastMonth, daysBetween(month, today));
  // A day the previous month does not have compares with all of that month.
  const wholeMonth = sameDay > lastMonthEnd;
  const lastMonthUntil = wholeMonth ? lastMonthEnd : sameDay;

  return {
    today: {
      count: count(today, until),
      reference: usual === null ? null : { count: Math.round(usual), until: null, periods: sameWeekday.length },
      spark: spark(back(SPARK_DAYS, (i) => addDays(today, -i)), (d) => addDays(d, 1)),
    },
    week: {
      count: count(monday, until),
      reference:
        lastMonday < FIRST_FULL_DATE ? null : { count: count(lastMonday, upTo(lastWeekUntil)), until: lastWeekUntil, periods: 1 },
      spark: spark(back(SPARK_WEEKS, (i) => addDays(monday, -7 * i)), (d) => addDays(d, 7)),
    },
    month: {
      count: count(month, until),
      reference:
        lastMonth < FIRST_FULL_DATE
          ? null
          : { count: count(lastMonth, wholeMonth ? midnightUtc(month) : upTo(sameDay)), until: lastMonthUntil, periods: 1 },
      spark: spark(back(SPARK_MONTHS, (i) => addMonths(today, -i)), (d) => addMonths(d, 1)),
    },
  };
}

/** Mean brews per Monday-to-Friday day over the last full weeks. */
export function perWorkday(brews: TimedCount[], today: string): number | null {
  const monday = startOfWeek(today);
  const earliest = addDays(monday, -7 * WORKDAY_WEEKS);
  const first = earliest < FIRST_FULL_DATE ? FIRST_FULL_DATE : earliest;
  const weeks = daysBetween(first, monday) / 7;
  if (weeks < 1) return null;
  let sum = 0;
  for (const b of brews) {
    const date = localParts(b.ts).date;
    if (date >= first && date < monday && weekdayOf(date) < 5) sum += b.n;
  }
  return sum / (weeks * 5);
}
