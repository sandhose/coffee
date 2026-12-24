import type { DailyBucket } from "../aggregate";
import type { RecordingGap, WorkdayMean } from "../incomplete";
import type { Measure } from "../volume";

export type DailyRange = "30" | "90" | "all";

/** `total` and the products add up the chosen measure. */
export interface DailyBar extends DailyBucket {
  /** The part of `total` that is estimated, for litres; the products leave it out. */
  estimated: number;
  brews: number;
  cups: number;
  /** Mean of the last five complete workdays, on complete workdays of a daily chart. */
  trend: number | null;
  /** Coffee rinses of the regular machine; null where its snapshots do not tell. */
  rinses: number | null;
}

export interface DailyData {
  range: DailyRange;
  measure: Measure;
  unit: "day" | "week";
  /** First Paris date of the range; a weekly first bucket can start before it. */
  first: string;
  today: string;
  buckets: DailyBar[];
  /** The measure per workday in the range. */
  workdays: WorkdayMean | null;
  /** Times in the range when brews went unrecorded. */
  gaps: RecordingGap[];
  /** First and last Paris dates with brews of another machine than the usual one. */
  loaner: { first: string; last: string } | null;
}
