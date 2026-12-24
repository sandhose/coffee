import type { DailyBucket } from "../aggregate";
import type { RecordingGap } from "../incomplete";

export type DailyRange = "30" | "90" | "all";

export interface DailyBar extends DailyBucket {
  cups: number;
  /** Mean of the last five finished workdays, on workdays of a daily chart. */
  trend: number | null;
}

export interface DailyData {
  range: DailyRange;
  unit: "day" | "week";
  /** First Paris date of the range; a weekly first bucket can start before it. */
  first: string;
  today: string;
  buckets: DailyBar[];
  workdays: { average: number; days: number } | null;
  /** Times in the range when brews went unrecorded. */
  gaps: RecordingGap[];
  /** First and last Paris dates with brews of another machine than the usual one. */
  loaner: { first: string; last: string } | null;
}
