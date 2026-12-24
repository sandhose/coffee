import { codeName, cupsOf } from "@/lib/products";
import { quantile } from "@/lib/stats";
import { localParts, startOfMonth } from "@/lib/time";
import { mlOf, pouredBy, type MedianVolumes, type Poured, type VolumeRow } from "@/lib/volume";

export interface ProductVolume extends Poured {
  code: number;
  name: string;
  brews: number;
  cups: number;
  /** Cups with a recorded volume, which the quartiles are of. */
  knownCups: number;
  /** First quartile, median and third quartile of the ml in a cup; null without a recorded volume. */
  perCup: [number, number, number] | null;
}

/** ml of one cup, once per cup poured. */
function cupSizes(rows: VolumeRow[]): number[] {
  return rows.flatMap(({ code, n, volume_ml }) => (volume_ml === null ? [] : new Array<number>(n * cupsOf(code)).fill(volume_ml / cupsOf(code))));
}

function quartiles(sizes: number[]): [number, number, number] | null {
  return sizes.length ? [quantile(sizes, 0.25)!, quantile(sizes, 0.5)!, quantile(sizes, 0.75)!] : null;
}

function groupBy<K, T>(rows: T[], keyOf: (row: T) => K): Map<K, T[]> {
  const out = new Map<K, T[]>();
  for (const row of rows) {
    const key = keyOf(row);
    const group = out.get(key);
    if (group) group.push(row);
    else out.set(key, [row]);
  }
  return out;
}

/** Every product brewed, the largest total first. */
export function productVolumes(rows: VolumeRow[], medians: MedianVolumes): ProductVolume[] {
  return [...groupBy(rows, (r) => r.code)]
    .map(([code, brews]) => {
      const sizes = cupSizes(brews);
      const n = brews.reduce((sum, b) => sum + b.n, 0);
      return { code, name: codeName(code), brews: n, cups: n * cupsOf(code), ...pouredBy(brews, medians), knownCups: sizes.length, perCup: quartiles(sizes) };
    })
    .sort((a, b) => mlOf(b) - mlOf(a) || a.code - b.code);
}

export interface MonthSizes {
  /** First day of the month. */
  month: string;
  cups: number;
  mean: number;
  perCup: [number, number, number];
  /** Share of cups of the product's most common size. */
  common: number;
}

export interface CupSizes {
  code: number;
  name: string;
  /** Cups by exact ml, smallest first. */
  sizes: [ml: number, cups: number][];
  cups: number;
  median: number;
  /** The most common ml, which is what the button pours when nobody adjusts it. */
  common: number;
  months: MonthSizes[];
}

/** A month with fewer cups says little about how a product is poured. */
export const MIN_MONTH_CUPS = 20;

/** Cup sizes of the products `codes`, in that order; those without a recorded volume are left out. */
export function cupSizesOf(rows: (VolumeRow & { ts: number })[], codes: number[]): CupSizes[] {
  const products = groupBy(rows.filter((r) => r.volume_ml !== null), (r) => r.code);
  return codes.flatMap((code) => {
    const brews = products.get(code);
    if (!brews) return [];
    const all = cupSizes(brews);
    const counts = new Map<number, number>();
    for (const ml of all) counts.set(ml, (counts.get(ml) ?? 0) + 1);
    const common = [...counts].reduce((best, x) => (x[1] > best[1] ? x : best))[0];
    const months = groupBy(brews, (b) => startOfMonth(localParts(b.ts).date));
    return {
      code,
      name: codeName(code),
      sizes: [...counts].sort((a, b) => a[0] - b[0]),
      cups: all.length,
      median: quantile(all, 0.5)!,
      common,
      months: [...months].flatMap(([month, inMonth]) => {
        const sizes = cupSizes(inMonth);
        if (sizes.length < MIN_MONTH_CUPS) return [];
        return {
          month,
          cups: sizes.length,
          mean: sizes.reduce((a, b) => a + b, 0) / sizes.length,
          perCup: quartiles(sizes)!,
          common: sizes.filter((ml) => ml === common).length / sizes.length,
        };
      }),
    };
  });
}
