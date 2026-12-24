// Pure bucketing behind the calendar variants: one record per Paris day.

import { emptySeries, type SeriesCounts } from "@/lib/aggregate";
import { SERIES, isCare, seriesOf } from "@/lib/products";
import { addDays, localParts, startOfWeek, weekdayOf } from "@/lib/time";

export interface DayEvent {
  ts: number;
  code: number;
  n: number;
  volume_ml: number | null;
  machine: number;
  total: number;
}

export interface Day {
  date: string;
  brews: number;
  cups: number;
  shots: number;
  /** Sum of the reported volumes, over `volumeKnown` brews. */
  ml: number;
  volumeKnown: number;
  series: SeriesCounts;
  weekend: boolean;
  loaner: boolean;
  /** Brews are known to be missing, or records started during the day. */
  incomplete: boolean;
  today: boolean;
  /** Care codes run that day. */
  care: number[];
}

const DOUBLE_CUPS = new Set([0x11, 0x12, 0x13, 0x3f]);
const DOPPIO = 0x30;
const HOT_WATER = new Set([0x0d, 0x2d]);
/** Smaller jumps of the machine's counter also come from double-cup brews and late replays. */
const HOLE_MIN = 10;

export const cupsOf = (code: number) => (DOUBLE_CUPS.has(code) ? 2 : 1);

/** One shot per cup of coffee, two for a doppio, none for hot water. */
export const shotsOf = (code: number) => (HOT_WATER.has(code) ? 0 : code === DOPPIO ? 2 : cupsOf(code));

/** Dates on which the machine's counter shows brews that never arrived. */
export function holeDates(brews: DayEvent[]): Set<string> {
  // The machine's first few records carry total = 1.
  const sorted = brews.filter((b) => b.total > 1).sort((a, b) => a.total - b.total || a.ts - b.ts);
  const dates = new Set<string>();
  for (let i = 1; i < sorted.length; i++) {
    const a = sorted[i - 1]!;
    const b = sorted[i]!;
    if (b.total - a.total - 1 < HOLE_MIN) continue;
    const last = localParts(b.ts).date;
    for (let d = localParts(a.ts).date; d <= last; d = addDays(d, 1)) dates.add(d);
  }
  return dates;
}

/** Every day from the first brew to `today`, including days with none. */
export function buildDays(events: DayEvent[], today: string, primary: number | null): Day[] {
  const sorted = [...events].sort((a, b) => a.ts - b.ts);
  const brews = sorted.filter((e) => !isCare(e.code));
  if (!brews.length) return [];
  const first = localParts(brews[0]!.ts).date;
  const holes = holeDates(brews.filter((b) => b.machine === primary));

  const days: Day[] = [];
  const index = new Map<string, Day>();
  for (let date = first; date <= today; date = addDays(date, 1)) {
    const day: Day = {
      date,
      brews: 0,
      cups: 0,
      shots: 0,
      ml: 0,
      volumeKnown: 0,
      series: emptySeries(),
      weekend: weekdayOf(date) >= 5,
      loaner: false,
      incomplete: date === first || holes.has(date),
      today: date === today,
      care: [],
    };
    days.push(day);
    index.set(date, day);
  }

  for (const e of sorted) {
    const day = index.get(localParts(e.ts).date);
    if (!day) continue;
    if (isCare(e.code)) {
      if (!day.care.includes(e.code)) day.care.push(e.code);
      continue;
    }
    day.brews += e.n;
    day.cups += e.n * cupsOf(e.code);
    day.shots += e.n * shotsOf(e.code);
    day.series[seriesOf(e.code)] += e.n;
    if (e.volume_ml !== null) {
      day.ml += e.volume_ml * e.n;
      day.volumeKnown += e.n;
    }
    if (primary !== null && e.machine !== primary) day.loaner = true;
  }
  return days;
}

export interface Totals {
  brews: number;
  cups: number;
  shots: number;
  ml: number;
  volumeKnown: number;
}

export function sumDays(days: Day[]): Totals {
  const t: Totals = { brews: 0, cups: 0, shots: 0, ml: 0, volumeKnown: 0 };
  for (const d of days) {
    t.brews += d.brews;
    t.cups += d.cups;
    t.shots += d.shots;
    t.ml += d.ml;
    t.volumeKnown += d.volumeKnown;
  }
  return t;
}

/**
 * Brews per Monday-to-Friday day, over whole days from the first full week of
 * records. Null when there is no such day yet.
 */
export function workdayAverage(days: Day[], firstDate: string): { average: number | null; workdays: number } {
  const monday = startOfWeek(firstDate);
  const from = monday === firstDate ? monday : addDays(monday, 7);
  const used = days.filter((d) => d.date >= from && !d.weekend && !d.today && !d.incomplete);
  const brews = used.reduce((a, d) => a + d.brews, 0);
  return { average: used.length ? brews / used.length : null, workdays: used.length };
}

export interface Group extends Totals {
  /** Monday of the week, or first of the month, that the days fall in. */
  key: string;
  days: Day[];
  series: SeriesCounts;
  /** The records cover only part of the period, today included. */
  partial: boolean;
  incomplete: boolean;
}

function groupDays(days: Day[], keyOf: (date: string) => string, lengthOf: (key: string) => number): Group[] {
  const groups = new Map<string, Day[]>();
  for (const d of days) {
    const key = keyOf(d.date);
    const list = groups.get(key);
    if (list) list.push(d);
    else groups.set(key, [d]);
  }
  return [...groups].map(([key, list]) => {
    const series = emptySeries();
    for (const d of list) for (const s of SERIES) series[s.key] += d.series[s.key];
    return {
      key,
      days: list,
      series,
      partial: list.length < lengthOf(key) || list.some((d) => d.today),
      incomplete: list.some((d) => d.incomplete),
      ...sumDays(list),
    };
  });
}

export function byWeek(days: Day[]): Group[] {
  return groupDays(days, startOfWeek, () => 7);
}

export function byMonth(days: Day[]): Group[] {
  return groupDays(
    days,
    (date) => `${date.slice(0, 7)}-01`,
    (key) => new Date(Date.UTC(Number(key.slice(0, 4)), Number(key.slice(5, 7)), 0)).getUTCDate(),
  );
}

/** Best and quietest among weeks with every day recorded and over. */
export function extremeWeeks(weeks: Group[]): { best: Group | null; worst: Group | null } {
  const full = weeks.filter((w) => !w.partial && !w.incomplete);
  const best = full.reduce<Group | null>((m, w) => (!m || w.brews > m.brews ? w : m), null);
  const worst = full.reduce<Group | null>((m, w) => (!m || w.brews < m.brews ? w : m), null);
  return { best, worst };
}
