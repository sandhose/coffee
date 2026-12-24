import { useQuery } from "@tanstack/react-query";
import { calendarQuery } from "@/queries/calendar";
import { Panel, QueryFallback } from "../common";
import { CalendarHeatmap } from "./heatmap";
import { useNear } from "../use-near";

/** Every recorded day, as the long view under the daily chart. */
export function CalendarPanel() {
  const query = useQuery({ ...calendarQuery(), enabled: useNear() });
  return (
    <Panel title="Every day so far" note="Weeks as columns. Select a day to open it in the timeline.">
      {query.data ? <CalendarHeatmap days={query.data.days} /> : <QueryFallback query={query} className="h-72" bare />}
    </Panel>
  );
}
