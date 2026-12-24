import { GroundsCountdown } from "@/components/machine/grounds-countdown";
import { WithSupplies } from "./with-supplies";

export const meta = {
  title: "Grounds drawer countdown",
  blurb: "Brews made since the drawer was last emptied or pulled out, against how many it took to fill before.",
  promoted: "machine" as const,
};

export function Variant() {
  return <WithSupplies>{(summary, _, machine) => <GroundsCountdown summary={summary} alerts={machine.alerts} />}</WithSupplies>;
}
