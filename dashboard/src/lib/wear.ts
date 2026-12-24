// The machine's own service percentages, and what they say about when the next
// programme is due.

import { brewsBetween } from "./aggregate";
import type { CareKind } from "./care";
import { CARE_CLEANING, CARE_DESCALING } from "./products";

const DAY_S = 86_400;

/** Percentage at which the machine asks for the programme. */
const DUE = 100;

/** The coarsest step the percentage has been seen to move by, assumed until a smaller one is seen. */
const COARSEST_STEP = 10;

/** Days that the usual pace is taken from. */
export const PACE_DAYS = 28;

const CODE: Record<CareKind, number> = { descaling: CARE_DESCALING, cleaning: CARE_CLEANING };

/** One value the board sent: the first of a run, or one that differs from the previous. */
export interface WearReading {
  ts: number;
  /** `CareKind`, or `filter_change`. */
  kind: string;
  value: number;
  /** The machine's lifetime brew counter when it was read. */
  total: number;
}

export type Range = [from: number, to: number];

export interface ServiceWear {
  kind: CareKind;
  /** Share of the interval used up. */
  percent: number;
  /** Stored brews since the last programme of this kind; null when none is recorded. */
  brewsSince: number | null;
  /** What is left until it is due; null when it is due, or when the readings do not tell yet. */
  left: { brews: Range; days: Range | null } | null;
}

/** All of one machine, in time order. */
export interface WearInput {
  readings: WearReading[];
  care: { ts: number; code: number; total: number }[];
  brews: { ts: number; n: number; total: number }[];
  /** Unix seconds that the pace of the `PACE_DAYS` before is taken at. */
  paceUntil: number;
}

/** The current percentage of a service, or null when nothing was read since its last programme. */
export function serviceWear(kind: CareKind, { readings, care, brews, paceUntil }: WearInput): ServiceWear | null {
  const all = readings.filter((r) => r.kind === kind);
  const last = care.findLast((e) => e.code === CODE[kind]);
  const latest = all.at(-1);
  // The board only sends changes, so a 0 from before a programme still stands after it.
  if (!latest || (last && latest.ts < last.ts && latest.value > 0)) return null;

  const wear: ServiceWear = {
    kind,
    percent: latest.value,
    brewsSince: last ? brewsBetween(brews, last.ts, Infinity) : null,
    left: null,
  };
  if (!last || latest.value >= DUE) return wear;

  const cycle = all.filter((r) => r.ts >= last.ts);
  // A fall means that a programme ran and was not recorded.
  if (cycle.some((r, i) => i > 0 && r.value < cycle[i - 1]!.value)) return wear;
  const now = Math.max(last.total, ...cycle.map((r) => r.total), ...brews.filter((b) => b.ts > last.ts).map((b) => b.total));
  const interval = intervalBrews(cycle, last.total, now, stepOf(all));
  if (!interval) return wear;

  const left: Range = [Math.max(0, interval[0] - (now - last.total)), Math.max(0, interval[1] - (now - last.total))];
  const perDay = brewsBetween(brews, paceUntil - PACE_DAYS * DAY_S, paceUntil) / PACE_DAYS;
  wear.left = { brews: left, days: perDay > 0 ? [left[0] / perDay, left[1] / perDay] : null };
  return wear;
}

/** The smallest rise between two readings, which the step is at most. */
function stepOf(readings: WearReading[]): number {
  const rises = readings.slice(1).flatMap((r, i) => (r.value > readings[i]!.value ? r.value - readings[i]!.value : []));
  return Math.min(COARSEST_STEP, ...rises);
}

/**
 * How many brews the whole interval takes, if the percentage grows evenly with
 * them from 0 at `start`. How the machine rounds is unknown, so a value can be
 * off by up to one step either way: each reading bounds the interval, and so does
 * the last value still standing at `now`. Null until a value above one step
 * bounds it from above, or when the bounds contradict each other.
 */
function intervalBrews(cycle: WearReading[], start: number, now: number, step: number): Range | null {
  const latest = cycle.at(-1);
  if (!latest) return null;
  const standing = (DUE * (now - start)) / (latest.value + step);
  const bounds = (readings: WearReading[]): Range => [
    Math.max(standing, ...readings.map((r) => (DUE * (r.total - start)) / (r.value + step))),
    Math.min(...readings.map((r) => (r.value > step ? (DUE * (r.total - start)) / (r.value - step) : Infinity))),
  ];
  const range = [bounds(cycle), bounds([latest])].find(([from, to]) => from <= to);
  return range && range[1] < Infinity ? range : null;
}

/** "60 to 150 brews", or "about 90 brews" when the ends are close. */
export function rangeText([from, to]: Range, noun: string): string {
  const [lo, hi] = [Math.round(from), Math.round(to)];
  const of = (n: number) => `${n} ${noun}${n === 1 ? "" : "s"}`;
  if (hi === 0) return `less than ${of(1)}`;
  if (hi - lo <= Math.max(1, hi * 0.15)) return `about ${of(Math.max(1, Math.round((from + to) / 2)))}`;
  return lo === 0 ? `at most ${of(hi)}` : `${lo} to ${of(hi)}`;
}
