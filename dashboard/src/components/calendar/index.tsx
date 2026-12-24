import { useQuery } from "@tanstack/react-query";
import { calendarQuery } from "@/queries/calendar";
import { Panel, QueryFallback, useDashboardSearch } from "../common";
import { MeasureSwitch } from "../volume";
import { CalendarHeatmap } from "./heatmap";
import { useNear } from "../use-near";

/** Every recorded day, as the long view under the daily chart. */
export function CalendarPanel() {
  const { measure } = useDashboardSearch();
  const query = useQuery({ ...calendarQuery(), enabled: useNear() });
  return (
    <Panel title="Every day so far" note="Weeks as columns. Select a day to open it in the timeline." corner={<div className="sm:-mb-3"><MeasureSwitch /></div>}>
      {query.data ? <CalendarHeatmap days={query.data.days} measure={measure} /> : <QueryFallback query={query} className="h-72" bare />}
    </Panel>
  );
}
