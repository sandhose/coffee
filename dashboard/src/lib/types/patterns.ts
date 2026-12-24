import type { QuarterProfile, AverageWeek } from "../averages";
import type { ProductVolume } from "../product-volumes";
import type { Recipes } from "../recipes";
import type { Measure } from "../volume";

export type PatternMode = "week" | "4w" | "12w" | "all";
export type CompareMode = "none" | "12w" | "all";

export interface PatternsData extends Recipes {
  mode: PatternMode;
  compare: CompareMode;
  /** What `total`, the grid, the averages and the reference add up; the recipes always count brews. */
  measure: Measure;
  /** Monday of the selected week (week mode) or of the first averaged week. */
  first: string;
  next: string;
  weeks: number;
  total: number;
  brews: number;
  /** Largest volume first. */
  products: ProductVolume[];
  grid: number[][];
  /** The week's sums in week mode, otherwise the average over the complete days of the period. */
  hour: number[];
  weekday: number[];
  /** Minutes elapsed since Monday 00:00, when the selected week is not over. */
  elapsed: number | null;
  /** The average of other weeks, up to `elapsed` when the week is not over. */
  reference: (AverageWeek & { label: string; weeks: number }) | null;
  /** The week's sums in week mode, otherwise the average per workday. */
  quarters: QuarterProfile;
}
