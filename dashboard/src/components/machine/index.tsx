import { useQuery } from "@tanstack/react-query";
import { formatDayMonth, localParts } from "@/lib/time";
import { overviewQuery } from "@/queries/overview";
import { suppliesQuery } from "@/queries/supplies";
import { Panel, QueryFallback, Section } from "../common";
import { Availability } from "./availability";
import { IncidentLanes } from "./day-lanes";
import { GroundsCountdown } from "./grounds-countdown";
import { NowCard } from "./now-card";
import { Refills } from "./refills";
import { useNear } from "../use-near";

export function Machine() {
  const overview = useQuery(overviewQuery());
  const supplies = useQuery({ ...suppliesQuery(), enabled: useNear() });
  const summary = supplies.data?.summary;
  const machine = overview.data?.machine;
  const failed = [overview, supplies].find((q) => !q.data);
  return (
    <Section
      id="machine"
      title="Machine"
      description={
        summary
          ? `Water, beans and the grounds drawer, and the time lost to them. Recorded since ${formatDayMonth(localParts(summary.observedSince).date)}.`
          : null
      }
    >
      {failed ? (
        <QueryFallback query={failed} section="machine" />
      ) : summary && machine ? (
        <div className="grid gap-3 lg:grid-cols-2">
          <Panel title="Right now" note="Whether it can make coffee, and when each supply was last seen to." className="lg:col-span-2">
            <NowCard summary={summary} machine={machine} serverNow={supplies.data!.now} />
          </Panel>
          <Panel title="Grounds drawer" note="Brews since it was last emptied or pulled out, against how many it took to fill before.">
            <GroundsCountdown summary={summary} alerts={machine.alerts} />
          </Panel>
          <Panel title="Litres between water refills" note="What was brewed from one water alert to the next, one dot per refill.">
            <Refills tank={supplies.data!.tank} />
          </Panel>
          <Panel title="Availability" note="Of the time the machine was on, how much of it could make coffee.">
            <Availability summary={summary} data={supplies.data!} />
          </Panel>
          <Panel
            title="Incidents by day"
            note="With the time the machine was stopped on the right. Days span 08:00 to 19:00, wider when an incident falls outside."
          >
            <IncidentLanes summary={summary} data={supplies.data!} />
          </Panel>
        </div>
      ) : (
        <Panel>No alert has been recorded yet.</Panel>
      )}
    </Section>
  );
}
