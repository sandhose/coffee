export type PatternMode = "week" | "4w" | "12w" | "all";
export type CompareMode = "none" | "12w" | "all";

export interface PatternsData {
  mode: PatternMode;
  compare: CompareMode;
  /** Monday of the selected week (week mode) or of the first averaged week. */
  first: string;
  next: string;
  weeks: number;
  total: number;
  grid: number[][];
  hour: number[];
  weekday: number[];
  reference: { label: string; weeks: number; hour: number[]; weekday: number[] } | null;
  mix: { code: number; name: string; n: number }[];
  volume: { bin: number; n: number }[];
  strength: { beans: number; n: number }[];
  /** Brews in the period that carry a volume / strength. */
  volumeKnown: number;
  strengthKnown: number;
}
