import type { QuarterProfile, AverageWeek } from "../averages";
import type { Recipes } from "../recipes";

export type PatternMode = "week" | "4w" | "12w" | "all";
export type CompareMode = "none" | "12w" | "all";

export interface PatternsData extends Recipes {
  mode: PatternMode;
  compare: CompareMode;
  /** Monday of the selected week (week mode) or of the first averaged week. */
  first: string;
  next: string;
  weeks: number;
  total: number;
  grid: number[][];
  /** The week's brews in week mode, otherwise the average over the complete days of the period. */
  hour: number[];
  weekday: number[];
  /** Minutes elapsed since Monday 00:00, when the selected week is not over. */
  elapsed: number | null;
  /** The average of other weeks, up to `elapsed` when the week is not over. */
  reference: (AverageWeek & { label: string; weeks: number }) | null;
  /** Null when the period has too few weeks. */
  quarters: QuarterProfile | null;
}
