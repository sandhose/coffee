import { RunningTotal } from "@/components/today/curve";
import { PaceFrame } from "./view";

export const meta = {
  title: "Running total",
  blurb: "Brews so far through the day, over the running total of a usual day on the same weekday.",
  promoted: "today" as const,
};

export function Variant() {
  return <PaceFrame>{(view) => <RunningTotal view={view} />}</PaceFrame>;
}
