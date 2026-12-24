import { useSuspenseQuery } from "@tanstack/react-query";
import { CareIntervals } from "@/components/maintenance/intervals";
import { careQuery } from "@/queries/care";

export const meta = {
  title: "Between sessions",
  blurb: "One bar per interval from one descale and clean to the next, against the median. The last bar is still running.",
  promoted: "maintenance" as const,
};

export function Variant() {
  return <CareIntervals data={useSuspenseQuery(careQuery()).data} />;
}
