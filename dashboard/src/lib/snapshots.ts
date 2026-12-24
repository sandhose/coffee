// What the machine counted against what the database stored. A snapshot is the
// machine's lifetime counters at one moment; the board takes one at every
// midnight, and others after it starts.

import type { ProductCount, RecordingGap } from "./incomplete";
import { addDays, daysBetween, localParts, midnightUtc } from "./time";

/** Index of the coffee rinses in `care`. */
const RINSES = 4;

export interface Snapshot {
  ts: number;
  /** The machine's lifetime brew counter. */
  total: number;
  /** Lifetime count by product code. */
  counters: Record<string, number>;
  /** Maintenance counters in care code order. */
  care: number[] | null;
}

export interface CountedBrew {
  /** Null for a brew without a usable time. */
  ts: number | null;
  code: number;
  n: number;
  total: number;
}

/** The days between two snapshots that no other snapshot separates. */
export interface CountedSpan {
  /** Unix seconds; a snapshot of the hour after midnight stands for midnight. */
  from: number;
  to: number;
  /** First and last Paris dates it touches. */
  first: string;
  last: string;
  /** It starts and ends at midnight. */
  whole: boolean;
  /** Brews the machine counted. */
  counted: number;
  /** Counted minus stored, for the products where they differ. */
  difference: ProductCount[];
  rinses: number | null;
  /** When the missing brews were made, as far as the stored ones tell. */
  gap: RecordingGap | null;
}

interface Edge extends Snapshot {
  midnight: boolean;
}

function edgeOf(s: Snapshot): Edge {
  const { date, hour } = localParts(s.ts);
  return hour === 0 ? { ...s, ts: midnightUtc(date), midnight: true } : { ...s, midnight: false };
}

/** Whether every counter of `b` can follow from `a` on the same machine. */
function continues(a: Snapshot, b: Snapshot): boolean {
  return b.total >= a.total && Object.entries(a.counters).every(([code, count]) => (b.counters[code] ?? 0) >= count);
}

/**
 * Compares the snapshots of one machine with its stored brews. Spans that share
 * a date are joined, so a span is a single day unless a midnight is missing.
 */
export function countedSpans(snapshots: Snapshot[], brews: CountedBrew[]): CountedSpan[] {
  const edges = snapshots
    .map(edgeOf)
    .sort((a, b) => a.ts - b.ts || a.total - b.total)
    .filter((e, i, all) => e.ts !== all[i + 1]?.ts);
  const pairs: [Edge, Edge][] = [];
  for (const [i, b] of edges.slice(1).entries()) {
    const a = edges[i]!;
    if (!continues(a, b)) continue;
    const open = pairs.at(-1);
    if (open && open[1] === a && !a.midnight) open[1] = b;
    else pairs.push([a, b]);
  }
  const sorted = brews.toSorted((a, b) => a.total - b.total || (a.ts ?? 0) - (b.ts ?? 0));
  return pairs.map(([a, b]) => spanOf(a, b, sorted));
}

function spanOf(a: Edge, b: Edge, sorted: CountedBrew[]): CountedSpan {
  // A brew belongs where the machine's counter puts it, which does not depend
  // on when the board noticed it. The machine's first few records carry total = 1.
  const stored = sorted.filter((e) => (e.total > 1 ? e.total > a.total && e.total <= b.total : e.ts !== null && e.ts >= a.ts && e.ts < b.ts));
  const left = new Map<number, number>();
  let counted = 0;
  for (const [code, count] of Object.entries(b.counters)) {
    const n = count - (a.counters[code] ?? 0);
    counted += n;
    left.set(Number(code), n);
  }
  for (const e of stored) left.set(e.code, (left.get(e.code) ?? 0) - e.n);
  const difference = [...left].map(([code, n]) => ({ code, n })).filter((p) => p.n !== 0);
  const missing = difference.reduce((sum, p) => sum + p.n, 0);
  // With a product stored more often than counted, the others do not add up to `missing`.
  const products = difference.some((p) => p.n < 0) ? [] : difference;
  const rinses = a.care && b.care ? b.care[RINSES]! - a.care[RINSES]! : null;
  const span = { from: a.ts, to: b.ts, first: localParts(a.ts).date, last: localParts(b.ts - 1).date };
  return {
    ...span,
    whole: a.midnight && b.midnight,
    counted,
    difference,
    rinses: rinses !== null && rinses >= 0 ? rinses : null,
    gap: missing > 0 ? { ...holeOf(a, b, stored, missing), missing, products } : null,
  };
}

/** The stored brews around the only jump of the counter, or the whole span when there are several. */
function holeOf(a: Edge, b: Edge, stored: CountedBrew[], missing: number): { from: number; to: number } {
  // The last second of the span, so that a gap up to midnight stays off the next day.
  const whole = { from: a.ts, to: b.ts - 1 };
  const byTotal = new Map<number, { ts: number | null; n: number }>();
  for (const e of stored) if (e.total > 1) byTotal.set(e.total, { ts: e.ts, n: (byTotal.get(e.total)?.n ?? 0) + e.n });
  const jumps: { from: number | null; to: number | null; size: number }[] = [];
  let [total, ts]: [number, number | null] = [a.total, whole.from];
  for (const [next, at] of [...byTotal, [b.total, { ts: whole.to, n: 0 }] as const]) {
    const size = next - total - at.n;
    if (size > 0) jumps.push({ from: ts, to: at.ts, size });
    [total, ts] = [next, at.ts];
  }
  const [jump] = jumps;
  if (jumps.length !== 1 || !jump || jump.size !== missing || jump.from === null || jump.to === null) return whole;
  const [from, to] = [Math.max(jump.from, whole.from), Math.min(jump.to, whole.to)];
  return from < to ? { from, to } : whole;
}

/**
 * Every gap there is: what the snapshots prove, and `guessed` from jumps of the
 * counter where no snapshot covers it.
 */
export function allGaps(guessed: RecordingGap[], spans: CountedSpan[]): RecordingGap[] {
  const covered: { from: number; to: number }[] = [];
  for (const { from, to } of spans) {
    const open = covered.at(-1);
    if (open && open.to === from) open.to = to;
    else covered.push({ from, to });
  }
  const within = (a: { from: number; to: number }, b: { from: number; to: number }) => a.from >= b.from && a.to <= b.to;
  const kept = guessed.filter((g) => !covered.some((c) => within(g, c)));
  const counted = spans.flatMap((s) => s.gap ?? []).filter((g) => !kept.some((k) => within(g, k)));
  return [...kept, ...counted].sort((a, b) => a.from - b.from);
}

/** Rinses of each Paris date that has a snapshot at both of its ends. */
export function rinsesByDate(spans: CountedSpan[]): Map<string, number> {
  return new Map(spans.flatMap((s) => (s.whole && s.first === s.last && s.rinses !== null ? [[s.first, s.rinses]] : [])));
}

/** Rinses over the `days` dates from `first`, or null when one is unknown. */
export function rinsesOver(byDate: ReadonlyMap<string, number>, first: string, days: number): number | null {
  let sum = 0;
  for (let i = 0; i < days; i++) {
    const n = byDate.get(addDays(first, i));
    if (n === undefined) return null;
    sum += n;
  }
  return sum;
}

export interface MachineCount {
  /** First and last Paris dates that the snapshots cover, at least in part. */
  first: string;
  last: string;
  counted: number;
  missing: number;
  /** Mean over the days between midnights that have a snapshot. */
  rinsesPerDay: number | null;
}

export function machineCount(spans: CountedSpan[]): MachineCount | null {
  if (!spans.length) return null;
  const rinsed = spans.filter((s) => s.whole && s.rinses !== null);
  const days = rinsed.reduce((sum, s) => sum + daysBetween(s.first, s.last) + 1, 0);
  return {
    first: spans[0]!.first,
    last: spans.at(-1)!.last,
    counted: spans.reduce((sum, s) => sum + s.counted, 0),
    missing: spans.reduce((sum, s) => sum + (s.gap?.missing ?? 0), 0),
    rinsesPerDay: days ? rinsed.reduce((sum, s) => sum + s.rinses!, 0) / days : null,
  };
}
