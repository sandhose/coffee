import type { DailyBucket } from "../aggregate";

export type DailyRange = "30" | "90" | "all";

export interface DailyData {
  range: DailyRange;
  unit: "day" | "week";
  buckets: DailyBucket[];
}
