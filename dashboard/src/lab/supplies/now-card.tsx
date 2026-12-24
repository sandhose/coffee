import { NowCard } from "@/components/machine/now-card";
import { WithSupplies } from "./with-supplies";

export const meta = {
  title: "Right now",
  blurb: "Whether the machine can make coffee, and when each supply was last seen to.",
  promoted: "machine" as const,
};

export function Variant() {
  return <WithSupplies>{(summary, data, machine) => <NowCard summary={summary} machine={machine} serverNow={data.now} />}</WithSupplies>;
}
