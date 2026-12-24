// How much the machine poured: volumes per brew, estimated where the board
// did not catch them, and brews restated as cups or millilitres.

import { SERIES, cupsOf, isCare, isHotWater, seriesOf, type SeriesKey } from "./products";
import { median } from "./stats";
import { addDays, addMonths, localParts, startOfMonth, startOfWeek } from "./time";

/** What a volume is read from: a brew, or `n` equal ones. */
export interface VolumeRow {
  code: number;
  n: number;
  /** The whole pour of one brew, both cups of a double included. */
  volume_ml: number | null;
}

/**
 * The most one brew of a product can pour, in ml: 80 per cup of ristretto or
 * espresso, 240 per cup of coffee, 160 for a doppio, 250 of hot water. A pot
 * has no known limit.
 */
const MAX_ML: Readonly<Record<number, number>> = {
  0x01: 80, 0x02: 80, 0x03: 240, 0x0d: 250, 0x11: 160, 0x12: 160,
  0x13: 480, 0x2d: 250, 0x2f: 240, 0x30: 160, 0x3f: 480,
};

/** `volume_ml`, or null where it is more than the product can pour. */
export function plausibleVolume(code: number, volume_ml: number | null): number | null {
  return volume_ml !== null && volume_ml > (MAX_ML[code] ?? Infinity) ? null : volume_ml;
}

/** Median recorded ml of one brew, by product code. */
export type MedianVolumes = ReadonlyMap<number, number>;

export function medianVolumes(rows: Iterable<VolumeRow>): MedianVolumes {
  const known = new Map<number, number[]>();
  for (const { code, n, volume_ml } of rows) {
    if (volume_ml === null || isCare(code)) continue;
    const values = known.get(code) ?? [];
    for (let i = 0; i < n; i++) values.push(volume_ml);
    known.set(code, values);
  }
  return new Map([...known].map(([code, values]) => [code, median(values)!]));
}

export interface Volume {
  ml: number;
  /** The brew has no volume, and `ml` is the median of its product. */
  estimated: boolean;
}

/** The estimate is 0 ml for a product whose volume was never recorded. */
export function volumeOf({ code, n, volume_ml }: VolumeRow, medians: MedianVolumes): Volume {
  return volume_ml === null ? { ml: (medians.get(code) ?? 0) * n, estimated: true } : { ml: volume_ml * n, estimated: false };
}

/** Millilitres, by where they come from. */
export interface Poured {
  recorded: number;
  estimated: number;
}

export const nothing = (): Poured => ({ recorded: 0, estimated: 0 });

export const mlOf = (p: Poured) => p.recorded + p.estimated;

export function pour(into: Poured, { ml, estimated }: Volume) {
  into[estimated ? "estimated" : "recorded"] += ml;
}

export function pouredBy(rows: Iterable<VolumeRow>, medians: MedianVolumes): Poured {
  const sum = nothing();
  for (const row of rows) pour(sum, volumeOf(row, medians));
  return sum;
}

export type VolumeUnit = "day" | "week" | "month";

const UNITS: Record<VolumeUnit, { startOf: (date: string) => string; next: (start: string) => string }> = {
  day: { startOf: (d) => d, next: (d) => addDays(d, 1) },
  week: { startOf: startOfWeek, next: (d) => addDays(d, 7) },
  month: { startOf: startOfMonth, next: (d) => addMonths(d, 1) },
};

export interface VolumeBucket extends Poured {
  /** First Paris date of the day, week or month. */
  date: string;
  series: Record<SeriesKey, Poured>;
  /** The part of the pour, and of `series.other`, that was hot water. */
  hotWater: Poured;
  brews: number;
  cups: number;
}

/** Volumes per day, week or month that touches [first, next), empty ones kept. */
export function bucketVolume(rows: (VolumeRow & { ts: number })[], medians: MedianVolumes, first: string, next: string, unit: VolumeUnit): VolumeBucket[] {
  const { startOf, next: after } = UNITS[unit];
  const buckets = new Map<string, VolumeBucket>();
  for (let date = startOf(first); date < next; date = after(date)) {
    const series = Object.fromEntries(SERIES.map((s) => [s.key, nothing()])) as VolumeBucket["series"];
    buckets.set(date, { date, ...nothing(), series, hotWater: nothing(), brews: 0, cups: 0 });
  }
  for (const row of rows) {
    const bucket = buckets.get(startOf(localParts(row.ts).date));
    if (!bucket) continue;
    const volume = volumeOf(row, medians);
    pour(bucket, volume);
    if (isHotWater(row.code)) pour(bucket.hotWater, volume);
    pour(bucket.series[seriesOf(row.code)], volume);
    bucket.brews += row.n;
    bucket.cups += row.n * cupsOf(row.code);
  }
  return [...buckets.values()];
}

/** What a chart of brews can count instead. */
export const MEASURES = ["brews", "cups", "ml"] as const;
export type Measure = (typeof MEASURES)[number];

/**
 * `rows` with `n` restated in `measure`, so that everything summing `n`
 * (`bucketBrews`, `weekdayHourGrid`, `periodStats`, `averageWeek`) adds up that measure.
 */
export function asMeasure<T extends VolumeRow>(rows: T[], measure: Measure, medians: MedianVolumes): T[] {
  if (measure === "brews") return rows;
  return rows.map((row) => ({ ...row, n: measure === "cups" ? row.n * cupsOf(row.code) : volumeOf(row, medians).ml }));
}

const formats = [0, 1, 2].map((digits) => new Intl.NumberFormat("en-GB", { minimumFractionDigits: digits, maximumFractionDigits: digits }));

/** "5.6 L", always with `digits` decimals. */
export function formatLitres(ml: number, digits: 0 | 1 | 2 = 1): string {
  return `${formats[digits]!.format(ml / 1000)} L`;
}

const count = new Intl.NumberFormat("en-GB", { maximumFractionDigits: 1 });
const tick = new Intl.NumberFormat("en-GB", { maximumFractionDigits: 2 });

/** What each measure is called in a sentence. */
export const MEASURE_NOUN: Record<Measure, string> = { brews: "brews", cups: "cups", ml: "litres" };
/** The same at the start of a label. */
export const MEASURE_LABEL: Record<Measure, string> = { brews: "Brews", cups: "Cups", ml: "Litres" };

/** The number of `formatMeasure` where a label already names the measure: "47", or three digits of litres as "5.63 L". */
export function formatAmount(value: number, measure: Measure): string {
  if (measure !== "ml") return count.format(value);
  return formatLitres(value, value >= 99_950 ? 0 : value >= 9_995 ? 1 : 2);
}

/** "47 brews", "1 cup" or "5.63 L". */
export function formatMeasure(value: number, measure: Measure): string {
  const amount = formatAmount(value, measure);
  return measure === "ml" ? amount : `${amount} ${value === 1 ? measure.slice(0, -1) : measure}`;
}

/** A number on an axis: "50" or "2.5 L". */
export function formatTick(value: number, measure: Measure): string {
  return measure === "ml" ? `${tick.format(value / 1000)} L` : count.format(value);
}
