// Pure bucketing behind the calendar variants: one record per Paris day.

import { emptySeries, type SeriesCounts } from "@/lib/aggregate";
import { FIRST_FULL_DATE, gapDates, recordingGaps } from "@/lib/incomplete";
import { SERIES, cupsOf, isCare, seriesOf, shotsOf } from "@/lib/products";
import { addDays, isWorkday, localParts, startOfWeek } from "@/lib/time";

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

/** Every day from the first brew to `today`, including days with none. */
export function buildDays(events: DayEvent[], today: string, primary: number | null): Day[] {
  const sorted = [...events].sort((a, b) => a.ts - b.ts);
  const brews = sorted.filter((e) => !isCare(e.code));
  if (!brews.length) return [];
  const first = localParts(brews[0]!.ts).date;
  const holes = gapDates(recordingGaps(brews.filter((b) => b.machine === primary)));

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
      weekend: !isWorkday(date),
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

/** Brews per workday over the whole days among `days`, from the first full week of records. */
export function workdayAverage(days: Day[]): { average: number | null; workdays: number } {
  const used = days.filter((d) => d.date >= FIRST_FULL_DATE && !d.weekend && !d.today && !d.incomplete);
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
