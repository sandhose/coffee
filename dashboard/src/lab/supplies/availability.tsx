import { Availability } from "@/components/machine/availability";
import { WithSupplies } from "./with-supplies";

export const meta = {
  title: "Availability",
  blurb: "Of the time the machine was on, how much of it could make coffee.",
  promoted: "machine" as const,
};

export function Variant() {
  return <WithSupplies>{(summary, data) => <Availability summary={summary} data={data} />}</WithSupplies>;
}
