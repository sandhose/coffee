import { WeekByDay } from "@/components/today/week";
import { PaceFrame } from "./view";

export const meta = {
  title: "This week, day by day",
  blurb: "The running total of each day of the week over its own usual range. All seven share one scale.",
  promoted: "today" as const,
};

export function Variant() {
  return <PaceFrame>{(view) => <WeekByDay view={view} />}</PaceFrame>;
}
