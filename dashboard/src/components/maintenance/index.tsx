import { useQuery } from "@tanstack/react-query";
import { careQuery } from "@/queries/care";
import { overviewQuery } from "@/queries/overview";
import { Panel, QueryFallback, Section } from "../common";
import { CareIntervals } from "./intervals";
import { MaintenancePanel } from "./panel";
import { useNear } from "../use-near";

export function Maintenance() {
  const overview = useQuery(overviewQuery());
  const care = useQuery({ ...careQuery(), enabled: useNear() });
  const failed = [overview, care].find((q) => !q.data);
  return (
    <Section id="maintenance" title="Maintenance" description="Descaling and cleaning, which are run together here.">
      {overview.data && care.data ? (
        <>
          <MaintenancePanel overview={overview.data} />
          <Panel title="Between sessions" note="One bar per interval from one session to the next. The last one is still running.">
            <CareIntervals data={care.data} />
          </Panel>
        </>
      ) : (
        <QueryFallback query={failed!} section="maintenance" />
      )}
    </Section>
  );
}
