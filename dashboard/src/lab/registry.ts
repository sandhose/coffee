import * as careIntervals from "./care/intervals";
import * as careLog from "./care/log";
import * as careNext from "./care/next-care";
import * as careTimeline from "./care/timeline";
import * as calendarHeatmap from "./calendar/heatmap";
import * as calendarMonths from "./calendar/months";
import * as calendarTotals from "./calendar/totals";
import * as calendarWeeks from "./calendar/weeks";
import * as topProducts from "./example/top-products";
import type { LabVariant } from "./variant";

/** Variants by topic, in display order. */
export const registry: Record<string, LabVariant[]> = {
  Example: [topProducts],
  Maintenance: [careNext, careTimeline, careIntervals, careLog],
  Calendar: [calendarHeatmap, calendarMonths, calendarWeeks, calendarTotals],
};
