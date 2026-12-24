import type { Day } from "../days";
import type { Totals } from "../totals";

export interface CalendarData {
  days: Day[];
  /** All brews, those without a date included, which no day can show. */
  allTime: Totals;
}
