import * as careIntervals from "./care/intervals";
import * as careLog from "./care/log";
import * as careNext from "./care/next-care";
import * as careTimeline from "./care/timeline";
import * as calendarHeatmap from "./calendar/heatmap";
import * as calendarMonths from "./calendar/months";
import * as calendarTotals from "./calendar/totals";
import * as calendarWeeks from "./calendar/weeks";
import * as topProducts from "./example/top-products";
import * as gapHistogram from "./rush/gap-histogram";
import * as queueNow from "./rush/queue-now";
import * as recordsBoard from "./rush/records-board";
import * as recordsChase from "./rush/records-chase";
import * as runStrips from "./rush/run-strips";
import * as runWeekdays from "./rush/run-weekdays";
import * as runsTable from "./rush/runs-table";
import * as whenToGo from "./rush/when-to-go";
import * as workdayTrend from "./rush/workday-trend";
import * as paceCurve from "./pace/curve";
import * as paceDifference from "./pace/difference";
import * as paceGlance from "./pace/glance";
import * as paceHours from "./pace/hours";
import * as paceRace from "./pace/race";
import * as paceWeek from "./pace/week";
import type { LabVariant } from "./variant";

/** Variants by topic, in display order. */
export const registry: Record<string, LabVariant[]> = {
  "Today against a normal day": [paceGlance, paceCurve, paceHours, paceWeek, paceRace, paceDifference],
  Example: [topProducts],
  Maintenance: [careNext, careTimeline, careIntervals, careLog],
  Calendar: [calendarHeatmap, calendarMonths, calendarWeeks, calendarTotals],
  "Rushes and queues": [queueNow, whenToGo, runWeekdays, runStrips, runsTable, gapHistogram],
  Records: [recordsBoard, recordsChase, workdayTrend],
};
