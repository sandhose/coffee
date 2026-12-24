import type { Best, Brew, Streak } from "../rush";
import type { Totals } from "../totals";
import type { VolumeRecords } from "../volume-records";

export interface RushNow {
  now: number;
  /** The last hour of brews and the rush they belong to, sorted by time. */
  latest: Brew[];
  /** Mean brews per `NOW_SLOT_S` slot, smoothed over neighbouring slots; 0 outside the shared hours. */
  profile: number[];
  workday: boolean;
  /** Days the profile averages. */
  days: number;
}

export interface Records {
  today: string;
  /** Each `key` is a Paris date, a "YYYY-MM-DD HH" hour or the Monday of a week. */
  day: Best | null;
  hour: Best | null;
  week: Best | null;
  /** By litres, over complete days only. */
  litres: Pick<VolumeRecords, "days" | "weeks" | "hours">;
  run: { date: string; start: number; end: number; brews: number; approx: boolean } | null;
  streak: { current: Streak | null; longest: Streak | null; zeroDays: number };
  /** All brews, those without a date included. */
  totals: Totals;
  /** Today's and this week's marks against the records. */
  current: { day: number; hour: number; week: number; run: number };
}
