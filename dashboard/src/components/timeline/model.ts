import { SERIES, isCare, seriesOf, type SeriesKey } from "@/lib/products";
import { localParts } from "@/lib/time";
import type { EventItem } from "@/lib/types/event";

/** What the filter chips and the day lanes tell apart: a product series, or care. */
export type Kind = SeriesKey | "care";

export const KINDS: { key: Kind; label: string }[] = [
  ...SERIES.map(({ key, label }) => ({ key, label })),
  { key: "care", label: "Care" },
];

export function kindOf(code: number): Kind {
  return isCare(code) ? "care" : seriesOf(code);
}

const DOUBLES = new Set([0x11, 0x12, 0x13, 0x3f]);
const HOT_WATER = new Set([0x0d, 0x2d]);

/** Under this many seconds the monitor joined a coffee already running. */
const MIN_COFFEE_S = 15;

/** An event with what the charts and the table derive from it. */
export interface Entry extends EventItem {
  /** Stable across refetches of the same period. */
  id: string;
  kind: Kind;
  /** Paris date, hour and second of the day. */
  date: string;
  hour: number;
  second: number;
  /** Cups served; 0 for care. */
  cups: number;
  /** The duration, unless it only covers the end of the brew. */
  fullDurationS: number | null;
}

/** `events` must be oldest first. */
export function toEntries(events: EventItem[]): Entry[] {
  const seen = new Map<string, number>();
  return events.map((e) => {
    const key = `${e.ts}-${e.code}`;
    const nth = seen.get(key) ?? 0;
    seen.set(key, nth + 1);
    const l = localParts(e.ts);
    const truncated = !e.care && !HOT_WATER.has(e.code) && e.durationS !== null && e.durationS < MIN_COFFEE_S;
    return {
      ...e,
      id: `${key}-${nth}`,
      kind: kindOf(e.code),
      date: l.date,
      hour: l.hour,
      second: l.secondOfDay,
      cups: e.care ? 0 : e.n * (DOUBLES.has(e.code) ? 2 : 1),
      fullDurationS: truncated ? null : e.durationS,
    };
  });
}

export interface Filter {
  /** Empty means every kind. */
  kinds: ReadonlySet<Kind>;
  approxOnly: boolean;
}

export const NO_FILTER: Filter = { kinds: new Set(), approxOnly: false };

export function isFiltering(f: Filter): boolean {
  return f.kinds.size > 0 || f.approxOnly;
}

export function applyFilter(entries: Entry[], f: Filter): Entry[] {
  if (!isFiltering(f)) return entries;
  return entries.filter((e) => (f.kinds.size === 0 || f.kinds.has(e.kind)) && (!f.approxOnly || e.approx));
}

export function median(values: number[]): number | null {
  if (values.length === 0) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const mid = sorted.length >> 1;
  return sorted.length % 2 ? sorted[mid]! : (sorted[mid - 1]! + sorted[mid]!) / 2;
}

export interface Summary {
  brews: number;
  care: number;
  cups: number;
  volumeMl: number;
  /** Brew events with a known volume, and with a complete duration. */
  volumes: number;
  durations: number;
  medianS: number | null;
}

export function summarize(entries: Entry[]): Summary {
  const s: Summary = { brews: 0, care: 0, cups: 0, volumeMl: 0, volumes: 0, durations: 0, medianS: null };
  const durations: number[] = [];
  for (const e of entries) {
    if (e.care) {
      s.care++;
      continue;
    }
    s.brews += e.n;
    s.cups += e.cups;
    if (e.volumeMl !== null) {
      s.volumeMl += e.volumeMl;
      s.volumes++;
    }
    if (e.fullDurationS !== null) durations.push(e.fullDurationS);
  }
  s.durations = durations.length;
  s.medianS = median(durations);
  return s;
}

/** Hours of the time axis: at least 07h-20h, widened to fit the seconds of the day given. */
export function hourRange(seconds: number[]): [number, number] {
  let lo = 7;
  let hi = 20;
  for (const s of seconds) {
    const h = Math.floor(s / 3600);
    lo = Math.min(lo, h);
    hi = Math.max(hi, h + 1);
  }
  return [lo, hi];
}

/** Position of a second of the day on the axis, in percent. */
export function pct(second: number, lo: number, hi: number): number {
  return ((second - lo * 3600) / ((hi - lo) * 3600)) * 100;
}

/**
 * Spreads the marks of a lane over levels so that marks closer than `gap` do
 * not share one. Levels go 0, 1, -1, 2, -2... from the middle of the lane;
 * past `max` levels, marks overlap the oldest neighbour. `seconds` is ascending.
 */
export function swarm(seconds: number[], gap: number, max: number): { levels: number[]; count: number } {
  const last: number[] = [];
  const levels = seconds.map((s) => {
    let slot = last.findIndex((l) => s - l >= gap);
    if (slot < 0) slot = last.length < max ? last.length : last.indexOf(Math.min(...last));
    last[slot] = s;
    return slot % 2 ? (slot + 1) / 2 : 0 - slot / 2;
  });
  return { levels, count: last.length };
}

export interface Bin {
  /** Second of the day the bin starts at. */
  from: number;
  entries: Entry[];
}

/** One day's entries grouped by time of day, in time order; care goes on top of the brews. */
export function binByTime(entries: Entry[], binS: number): Bin[] {
  const bins = new Map<number, Entry[]>();
  for (const e of entries) {
    const from = Math.floor(e.second / binS) * binS;
    const bin = bins.get(from);
    if (bin) bin.push(e);
    else bins.set(from, [e]);
  }
  return [...bins]
    .sort(([a], [b]) => a - b)
    .map(([from, list]) => ({ from, entries: [...list.filter((e) => !e.care), ...list.filter((e) => e.care)] }));
}

/** Days where the machine's own counter shows brews that never reached the database. */
export const INCOMPLETE_DAYS: Record<string, string> = {
  "2026-09-10": "About 17 brews between 10 Sep 16:59 and 11 Sep 10:47 were not recorded",
  "2026-09-11": "About 17 brews between 10 Sep 16:59 and 11 Sep 10:47 were not recorded",
  "2026-11-13": "About 16 brews between 09:23 and 14:18 on 13 Nov were not recorded",
};

/** The gaps touching [first, next), each once. */
export function gapsIn(first: string, next: string): string[] {
  const notes = Object.entries(INCOMPLETE_DAYS)
    .filter(([d]) => d >= first && d < next)
    .map(([, note]) => note);
  return [...new Set(notes)];
}
