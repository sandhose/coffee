import * as careIntervals from "./care/intervals";
import * as careLog from "./care/log";
import * as careNext from "./care/next-care";
import * as careTimeline from "./care/timeline";
import * as calendarHeatmap from "./calendar/heatmap";
import * as calendarMonths from "./calendar/months";
import * as calendarTotals from "./calendar/totals";
import * as calendarWeeks from "./calendar/weeks";
import * as barcode from "./density/barcode";
import * as beeswarm from "./density/beeswarm";
import * as gantt from "./density/gantt";
import * as histogram from "./density/histogram";
import * as hours from "./density/hours";
import * as ridgeline from "./density/ridgeline";
import * as topProducts from "./example/top-products";
import * as monitorHealth from "./monitor/health";
import * as monitorReadings from "./monitor/readings";
import * as monitorRuns from "./monitor/runs";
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
import * as suppliesAvailability from "./supplies/availability";
import * as suppliesDayLanes from "./supplies/day-lanes";
import * as suppliesGrounds from "./supplies/grounds-countdown";
import * as suppliesTable from "./supplies/incident-table";
import * as suppliesNow from "./supplies/now-card";
import * as suppliesRegularity from "./supplies/regularity";
import * as suppliesTimeToFix from "./supplies/time-to-fix";
import * as suppliesTimeline from "./supplies/timeline";
import * as suppliesWhen from "./supplies/when";
import * as volumeByProduct from "./volume/by-product";
import * as volumeCumulative from "./volume/cumulative";
import * as volumeCupSizes from "./volume/cup-sizes";
import * as volumeDaily from "./volume/daily";
import * as volumeMeasure from "./volume/measure";
import * as volumeRecords from "./volume/records-board";
import * as volumeRefills from "./volume/refills";
import * as volumeTiles from "./volume/tiles";
import type { LabVariant } from "./variant";

/** Variants by topic, in display order. */
export const registry: Record<string, LabVariant[]> = {
  Volume: [volumeTiles, volumeDaily, volumeMeasure, volumeByProduct, volumeCupSizes, volumeCumulative, volumeRefills, volumeRecords],
  "Today against a usual day": [paceGlance, paceCurve, paceHours, paceWeek, paceRace, paceDifference],
  "Every brew of a day or week": [beeswarm, hours, histogram, gantt, barcode, ridgeline],
  Example: [topProducts],
  Maintenance: [careNext, careTimeline, careIntervals, careLog],
  Calendar: [calendarHeatmap, calendarMonths, calendarWeeks, calendarTotals],
  "Rushes and queues": [queueNow, whenToGo, runWeekdays, runStrips, runsTable, gapHistogram],
  Records: [recordsBoard, recordsChase, workdayTrend],
  "Supplies and interruptions": [
    suppliesNow,
    suppliesGrounds,
    suppliesAvailability,
    suppliesDayLanes,
    suppliesTimeline,
    suppliesTimeToFix,
    suppliesRegularity,
    suppliesWhen,
    suppliesTable,
  ],
  Monitor: [monitorHealth, monitorRuns, monitorReadings],
};
