import { emptySeries, type SeriesCounts } from "@/lib/aggregate";
import { seriesOf } from "@/lib/products";
import { addDays, localParts, midnightUtc } from "@/lib/time";
import type { EventItem } from "@/lib/types/event";

export const DAY_S = 86_400;

export interface DayEvents {
  date: string;
  start: number;
  end: number;
  brews: EventItem[];
  care: EventItem[];
  /** Brews, counting an entry that stands for several. */
  total: number;
}

export function splitDays(events: EventItem[], first: string, next: string): DayEvents[] {
  const days: DayEvents[] = [];
  for (let date = first; date < next; date = addDays(date, 1)) {
    days.push({ date, start: midnightUtc(date), end: midnightUtc(addDays(date, 1)), brews: [], care: [], total: 0 });
  }
  for (const e of events) {
    const day = days.find((d) => e.ts >= d.start && e.ts < d.end);
    if (!day) continue;
    if (e.care) day.care.push(e);
    else {
      day.brews.push(e);
      day.total += e.n;
    }
  }
  return days;
}

/** Keeps the first of the same care programme reported several times within a day. */
export function dropRepeatedCare(events: EventItem[]): EventItem[] {
  const last = new Map<number, number>();
  return events.filter((e) => {
    if (!e.care) return true;
    const previous = last.get(e.code);
    if (previous !== undefined && e.ts - previous < DAY_S) return false;
    last.set(e.code, e.ts);
    return true;
  });
}

/** Whole hours an axis shows: at least 07h-20h, widened to fit every timestamp. */
export function hourRange(timestamps: number[]): [number, number] {
  let lo = 7;
  let hi = 20;
  for (const ts of timestamps) {
    const { hour } = localParts(ts);
    lo = Math.min(lo, hour);
    hi = Math.max(hi, hour + 1);
  }
  return [lo, hi];
}

/** Seconds since midnight of `ts` on a day axis; the end of the day is 24 h, not 0. */
export function daySecond(ts: number, day: { start: number; end: number }): number {
  if (ts >= day.end) return DAY_S;
  if (ts <= day.start) return 0;
  return localParts(ts).secondOfDay;
}

/**
 * Stacking level (0 = on the baseline) for dots of diameter `size` centred on
 * `xs` (ascending): each takes the lowest level where it touches no other dot.
 */
export function swarm(xs: number[], size: number): number[] {
  const rightmost: number[] = [];
  return xs.map((x) => {
    let level = rightmost.findIndex((r) => x - r >= size);
    if (level === -1) level = rightmost.length;
    rightmost[level] = x;
    return level;
  });
}

export interface Bin {
  /** Seconds since midnight. */
  from: number;
  to: number;
  total: number;
  counts: SeriesCounts;
  brews: EventItem[];
}

/** Brews per `minutes`-wide bin between the hours `lo` and `hi`, empty bins included. */
export function binDay(brews: EventItem[], lo: number, hi: number, minutes: number): Bin[] {
  const width = minutes * 60;
  const bins: Bin[] = Array.from({ length: Math.ceil(((hi - lo) * 3600) / width) }, (_, i) => ({
    from: lo * 3600 + i * width,
    to: lo * 3600 + (i + 1) * width,
    total: 0,
    counts: emptySeries(),
    brews: [],
  }));
  for (const e of brews) {
    const bin = bins[Math.floor((localParts(e.ts).secondOfDay - lo * 3600) / width)];
    if (!bin) continue;
    bin.total += e.n;
    bin.counts[seriesOf(e.code)] += e.n;
    bin.brews.push(e);
  }
  return bins;
}

/** Brews per hour at second `at`, each brew spread over a Gaussian of `bandwidth` seconds. */
export function rateAt(points: { second: number; n: number }[], at: number, bandwidth: number): number {
  const scale = 3600 / (bandwidth * Math.sqrt(2 * Math.PI));
  return points.reduce((sum, p) => {
    const z = (at - p.second) / bandwidth;
    return Math.abs(z) > 5 ? sum : sum + p.n * scale * Math.exp((-z * z) / 2);
  }, 0);
}

/** The part of a brew that falls in the clock hour it ended in, in seconds of that hour. */
export function hourSlice(secondOfDay: number, durationS: number | null): { hour: number; from: number; to: number } {
  const hour = Math.floor(secondOfDay / 3600);
  const to = secondOfDay - hour * 3600;
  return { hour, from: Math.max(0, to - (durationS ?? 0)), to };
}

/** Index of the mark closest to (px, py) and no further than `reach`, or -1. Marks are centred on x, y. */
export function nearestMark(
  marks: { x: number; y: number; w?: number }[],
  px: number,
  py: number,
  reach: number,
  axis: "x" | "xy",
): number {
  let best = -1;
  let bestDistance = reach;
  marks.forEach((m, i) => {
    const dx = Math.max(0, Math.abs(px - m.x) - (m.w ?? 0) / 2);
    const distance = axis === "x" ? dx : Math.hypot(dx, py - m.y);
    if (distance < bestDistance || (best === -1 && distance === bestDistance)) {
      best = i;
      bestDistance = distance;
    }
  });
  return best;
}
