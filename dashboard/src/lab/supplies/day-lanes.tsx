import { IncidentLanes } from "@/components/machine/day-lanes";
import { WithSupplies } from "./with-supplies";

export const meta = {
  title: "Incident log by day",
  blurb: "One row per day, 08:00 to 19:00, with the time it was stopped on the right. Earlier and later incidents sit at the edges.",
  promoted: "machine" as const,
};

export function Variant() {
  return <WithSupplies>{(summary, data) => <IncidentLanes summary={summary} data={data} />}</WithSupplies>;
}
