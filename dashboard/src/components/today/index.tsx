import { useQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { useNow } from "@/lib/use-now";
import type { PaceData } from "@/lib/pace";
import { paceQuery } from "@/queries/pace";
import { Panel, QueryFallback, Section } from "../common";
import { RunningTotal } from "./curve";
import { Glance, TooFewDays, hasUsual, viewOf } from "./parts";
import { WeekByDay } from "./week";

function useView(data: PaceData) {
  const now = useNow(data.now);
  // The view only changes with the minute.
  const minute = Math.floor(now / 60) * 60;
  return useMemo(() => viewOf(data, minute), [data, minute]);
}

function Summary({ data }: { data: PaceData }) {
  return <Glance view={useView(data)} />;
}

function TodayPanels({ data }: { data: PaceData }) {
  const view = useView(data);
  return (
    <div className="grid gap-3 lg:grid-cols-[3fr_2fr]">
      <Panel title="Running total" note={`Brews so far through the day, over the running total of a usual ${view.weekday}.`}>
        {hasUsual(view) ? <RunningTotal view={view} /> : <TooFewDays view={view} />}
        {view.pace.incomplete && <p className="mt-2 text-xs text-muted-foreground">Brews are missing from today, so its count is too low.</p>}
      </Panel>
      <Panel title="This week, day by day" note="Each day's running total over its own usual range, all on one scale.">
        <WeekByDay view={view} />
      </Panel>
    </div>
  );
}

export function Today() {
  const query = useQuery(paceQuery());
  const { data } = query;
  return (
    <Section id="today" title="Today" description={data ? <Summary data={data} /> : null}>
      {data ? <TodayPanels data={data} /> : <QueryFallback query={query} section="today" />}
    </Section>
  );
}
