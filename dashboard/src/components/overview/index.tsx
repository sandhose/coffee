import { useQuery } from "@tanstack/react-query";
import { overviewQuery } from "@/queries/overview";
import { QueryFallback, Section } from "../common";
import { MaintenancePanel } from "./maintenance";
import { TileGrid } from "./tiles";

export { formatWhen } from "./format";
export { Footnotes } from "./footnotes";
export { Freshness } from "./freshness";
export { STATUS_COLOR } from "./machine-state";

export function Tiles() {
  const query = useQuery(overviewQuery());
  return query.data ? <TileGrid overview={query.data} /> : <QueryFallback query={query} />;
}

export function Maintenance() {
  const query = useQuery(overviewQuery());
  return (
    <Section title="Maintenance" description="Descaling and cleaning, which are run together here.">
      {query.data ? <MaintenancePanel overview={query.data} /> : <QueryFallback query={query} />}
    </Section>
  );
}
