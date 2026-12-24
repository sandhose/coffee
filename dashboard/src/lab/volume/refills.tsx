import { useSuspenseQuery } from "@tanstack/react-query";
import { Refills } from "@/components/machine/refills";
import { volumeTankQuery } from "@/server/lab/volume";

export const meta = {
  title: "Litres between water refills",
  blurb: "What was brewed from one water alert to the next, one dot per refill.",
  promoted: "machine" as const,
};

export function Variant() {
  return <Refills tank={useSuspenseQuery(volumeTankQuery()).data} />;
}
