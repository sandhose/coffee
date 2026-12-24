// Period-to-date counts and what to compare them with, in Paris time.

import { addDays, addMonths, daysBetween, localParts, midnightUtc, offsetSeconds, startOfMonth, startOfWeek } from "./time";
import { FIRST_FULL_DATE, MIN_USUAL_DAYS, usualDates } from "./incomplete";
import { median } from "./stats";
import type { PeriodStat, SparkPoint } from "./types/overview";

/** What the overview's brews per workday look back over. */
export const PER_WORKDAY_WEEKS = 12;
const SPARK_DAYS = 14;
const SPARK_WEEKS = 12;
const SPARK_MONTHS = 6;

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

export function brewsByDate(brews: TimedCount[]): Map<string, number> {
  const days = new Map<string, number>();
  for (const b of brews) {
    const { date } = localParts(b.ts);
    days.set(date, (days.get(date) ?? 0) + b.n);
  }
  return days;
}

function countBetween(brews: TimedCount[], from: number, to: number): number {
  let sum = 0;
  for (const b of brews) if (b.ts >= from && b.ts < to) sum += b.n;
  return sum;
}

/** First date whose brews `periodStats` and the overview's workday mean can need on `today`. */
export function windowStart(today: string): string {
  const start = addMonths(today, 1 - SPARK_MONTHS);
  return start < FIRST_FULL_DATE ? FIRST_FULL_DATE : start;
}

/** `brews` must cover every date from `windowStart` on; `incomplete` are the days with missing brews. */
export function periodStats(
  brews: TimedCount[],
  now: number,
  incomplete: ReadonlySet<string>,
): { today: PeriodStat; week: PeriodStat; month: PeriodStat } {
  const { date: today, secondOfDay } = localParts(now);
  const until = now + 1;
  const upTo = (date: string) => wallClock(date, secondOfDay) + 1;
  const count = (first: string, to: number) => countBetween(brews, midnightUtc(first), to);

  const daily = brewsByDate(brews.filter((b) => b.ts < until));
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

  const sameWeekday = usualDates(today, incomplete);
  const usual = sameWeekday.length >= MIN_USUAL_DAYS ? median(sameWeekday.map((d) => count(d, upTo(d)))) : null;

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
