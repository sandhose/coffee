// Which days have complete records, and the averages that depend on it.

import { addDays, formatClock, formatDayMonth, isWorkday, localParts, startOfWeek } from "./time";

/** Monday of the first full week of data; only one brew was recorded before it. */
export const FIRST_FULL_DATE = "2026-08-10";

/** A stretch in which brews were made that never reached the database. */
export interface RecordingGap {
  /** Unix seconds of the last brew before and the first one after. */
  from: number;
  to: number;
  missing: number;
}

/** Smaller jumps of the machine's counter also come from double-cup brews and late replays. */
const GAP_MIN = 10;

/** Jumps in the lifetime counter `total` of one machine, oldest first. */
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

/** "about 16 brews between 09:23 and 14:18 on 13 Nov". */
export function gapText({ from, to, missing }: RecordingGap): string {
  const [a, b] = [localParts(from).date, localParts(to).date];
  const [start, end] = [formatClock(from), formatClock(to)];
  const when =
    a === b ? `${start} and ${end} on ${formatDayMonth(a)}` : `${formatDayMonth(a)} ${start} and ${formatDayMonth(b)} ${end}`;
  return `about ${missing} brews between ${when}`;
}

/** Whether a day's count can go into an average: recorded in full, and over. */
export function isCompleteDay(date: string, today: string, incomplete: ReadonlySet<string>): boolean {
  return date >= FIRST_FULL_DATE && date < today && !incomplete.has(date);
}

export function completeWorkdays(first: string, today: string, incomplete: ReadonlySet<string>): string[] {
  const out: string[] = [];
  for (let d = first; d < today; d = addDays(d, 1)) if (isWorkday(d) && isCompleteDay(d, today, incomplete)) out.push(d);
  return out;
}

/**
 * Mean brews per workday over the last `weeks` full weeks, days with missing
 * records included. Null before the first full week is over.
 */
export function recentWeeksWorkdayMean(weeks: number, today: string, brewsOn: (date: string) => number): number | null {
  const monday = startOfWeek(today);
  const earliest = addDays(monday, -7 * weeks);
  const dates: string[] = [];
  for (let d = earliest < FIRST_FULL_DATE ? FIRST_FULL_DATE : earliest; d < monday; d = addDays(d, 1)) if (isWorkday(d)) dates.push(d);
  return dates.length ? dates.reduce((sum, d) => sum + brewsOn(d), 0) / dates.length : null;
}
