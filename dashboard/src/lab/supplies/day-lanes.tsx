import { IncidentLanes } from "@/components/machine/day-lanes";
import { WithSupplies } from "./with-supplies";

export const meta = {
  title: "Incident log by day",
  blurb: "One row per day, 08:00 to 19:00 or wider when an incident falls outside, with the time it was stopped on the right.",
  promoted: "machine" as const,
};

export function Variant() {
  return <WithSupplies>{(summary, data) => <IncidentLanes summary={summary} data={data} />}</WithSupplies>;
}
