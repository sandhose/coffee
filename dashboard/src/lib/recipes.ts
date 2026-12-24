import { emptySeries, type SeriesCounts } from "./aggregate";
import { cupsPerBrew, isCupOfCoffee, isDouble, strengthPerShot } from "./cups";
import { codeName, seriesOf, type SeriesKey } from "./products";

/** Brews sharing the same product, volume and strength. */
export interface RecipeRow {
  code: number;
  volume_ml: number | null;
  strength: number | null;
  n: number;
}

export interface MixItem {
  code: number;
  name: string;
  n: number;
  cups: number;
}

export interface Recipes {
  mix: MixItem[];
  volume: {
    /** Cups of coffee per VOLUME_STEP_ML from VOLUME_FROM_ML; the last bin is open-ended. */
    bins: SeriesCounts[];
    cups: number;
    /** The most common ml per cup of each product series with enough cups of one size. */
    usual: Partial<Record<SeriesKey, number>>;
  };
  strength: {
    /** Brews per half-bean of one shot, from 0.5 to 5 beans. */
    bins: SeriesCounts[];
    brews: number;
    /** Doubles that carry no strength. */
    doublesWithout: number;
  };
}

export const VOLUME_FROM_ML = 20;
export const VOLUME_STEP_ML = 10;
export const VOLUME_BINS = 24;
export const STRENGTH_BINS = 10;

/** Below this a "most common" size is a coincidence. */
const USUAL_MIN_CUPS = 5;

const clamp = (x: number, max: number) => Math.min(Math.max(x, 0), max);

export function summarizeRecipes(rows: RecipeRow[]): Recipes {
  const mix = new Map<number, MixItem>();
  const volumeBins = Array.from({ length: VOLUME_BINS }, emptySeries);
  const strengthBins = Array.from({ length: STRENGTH_BINS }, emptySeries);
  const sizes = new Map<SeriesKey, Map<number, number>>();
  let volumeCups = 0;
  let strengthBrews = 0;
  let doublesWithout = 0;

  for (const { code, volume_ml, strength, n } of rows) {
    const series = seriesOf(code);
    const cups = n * cupsPerBrew(code);
    const item = mix.get(code) ?? { code, name: codeName(code), n: 0, cups: 0 };
    item.n += n;
    item.cups += cups;
    mix.set(code, item);

    if (volume_ml !== null && isCupOfCoffee(code)) {
      const ml = volume_ml / cupsPerBrew(code);
      volumeBins[clamp(Math.floor((ml - VOLUME_FROM_ML) / VOLUME_STEP_ML), VOLUME_BINS - 1)]![series] += cups;
      volumeCups += cups;
      const bySize = sizes.get(series) ?? new Map<number, number>();
      bySize.set(ml, (bySize.get(ml) ?? 0) + cups);
      sizes.set(series, bySize);
    }

    if (strength !== null && strength > 0) {
      strengthBins[clamp(Math.round(strengthPerShot(code, strength)) - 1, STRENGTH_BINS - 1)]![series] += n;
      strengthBrews += n;
    } else if (isDouble(code)) {
      doublesWithout += n;
    }
  }

  const usual: Recipes["volume"]["usual"] = {};
  for (const [series, bySize] of sizes) {
    if (series === "other") continue;
    const [ml, cups] = [...bySize].reduce((best, x) => (x[1] > best[1] ? x : best));
    if (cups >= USUAL_MIN_CUPS) usual[series] = ml;
  }
  return {
    mix: [...mix.values()].sort((a, b) => b.n - a.n || a.code - b.code),
    volume: { bins: volumeBins, cups: volumeCups, usual },
    strength: { bins: strengthBins, brews: strengthBrews, doublesWithout },
  };
}
