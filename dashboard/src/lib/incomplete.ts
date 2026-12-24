// Which days have complete records, and the averages that depend on it.

import { codeName } from "./products";
import { addDays, formatClock, formatDayMonth, isWorkday, localParts } from "./time";

/** Monday of the first full week of data; only one brew was recorded before it. */
export const FIRST_FULL_DATE = "2026-08-10";

/** A stretch in which brews were made that never reached the database. */
export interface RecordingGap {
  /** Unix seconds of the last brew before and the first one after. */
  from: number;
  to: number;
  missing: number;
  /**
   * What they were. Set when the machine's own counters were compared, and empty
   * when those disagree with the stored products; without it, `missing` is a guess.
   */
  products?: ProductCount[];
}

export interface ProductCount {
  code: number;
  n: number;
}

/** Smaller jumps of the machine's counter also come from double-cup brews and late replays. */
const GAP_MIN = 10;

/** Jumps in the lifetime counter `total` of one machine, oldest first: the guess where no snapshot tells (`snapshots.ts`). */
export function recordingGaps(brews: { ts: number; total: number }[]): RecordingGap[] {
  // The machine's first few records carry total = 1.
  const sorted = brews.filter((b) => b.total > 1).sort((a, b) => a.total - b.total || a.ts - b.ts);
  return sorted.slice(1).flatMap((b, i) => {
    const a = sorted[i]!;
    const missing = b.total - a.total - 1;
    return missing < GAP_MIN ? [] : [{ from: a.ts, to: b.ts, missing }];
  });
}

/** Every Paris date a gap touches. */
export function gapDates(gaps: RecordingGap[]): Set<string> {
  const dates = new Set<string>();
  for (const gap of gaps) {
    const last = localParts(gap.to).date;
    for (let d = localParts(gap.from).date; d <= last; d = addDays(d, 1)) dates.add(d);
  }
  return dates;
}

/** The gaps touching the dates [first, next). */
export function gapsIn(gaps: RecordingGap[], first: string, next: string): RecordingGap[] {
  return gaps.filter((g) => localParts(g.from).date < next && localParts(g.to).date >= first);
}

/** "about 16 brews between 09:23 and 14:18 on 13 Nov", or "2 brews (Coffee, Espresso) between ...". */
export function gapText({ from, to, missing, products }: RecordingGap): string {
  const [a, b] = [localParts(from).date, localParts(to).date];
  const [start, end] = [formatClock(from), formatClock(to)];
  const when =
    a === b ? `${start} and ${end} on ${formatDayMonth(a)}` : `${formatDayMonth(a)} ${start} and ${formatDayMonth(b)} ${end}`;
  if (!products) return `about ${missing} brews between ${when}`;
  const names = products.map((p) => (p.n > 1 ? `${p.n} × ${codeName(p.code)}` : codeName(p.code))).join(", ");
  return `${missing} ${missing === 1 ? "brew" : "brews"}${names && ` (${names})`} between ${when}`;
}

/** Whether a day's count can go into an average: recorded in full, and over. */
export function isCompleteDay(date: string, today: string, incomplete: ReadonlySet<string>): boolean {
  return date >= FIRST_FULL_DATE && date < today && !incomplete.has(date);
}

/** Monday to Friday of [first, end) without the incomplete days; `end` is at most today. */
export function completeWorkdays(first: string, end: string, incomplete: ReadonlySet<string>): string[] {
  const out: string[] = [];
  for (let d = first; d < end; d = addDays(d, 1)) if (isWorkday(d) && isCompleteDay(d, end, incomplete)) out.push(d);
  return out;
}

export interface WorkdayMean {
  /** Brews per workday. */
  mean: number;
  /** Complete workdays the mean is over. */
  days: number;
}

/** Brews per workday, everywhere on the page: the mean of `completeWorkdays`, or null without one. */
export function workdayMean(first: string, end: string, incomplete: ReadonlySet<string>, brewsOn: (date: string) => number): WorkdayMean | null {
  const dates = completeWorkdays(first, end, incomplete);
  return dates.length ? { mean: dates.reduce((sum, d) => sum + brewsOn(d), 0) / dates.length, days: dates.length } : null;
}

/** What is usual on a weekday comes from this many weeks before. */
export const USUAL_WEEKS = 12;
/** Fewer earlier days than this say little about what is usual. */
export const MIN_USUAL_DAYS = 4;

/** The complete days that "usual" is taken from: the same weekday in the weeks before `date`, latest first. */
export function usualDates(date: string, incomplete: ReadonlySet<string>): string[] {
  return Array.from({ length: USUAL_WEEKS }, (_, i) => addDays(date, -7 * (i + 1))).filter((d) => isCompleteDay(d, date, incomplete));
}
