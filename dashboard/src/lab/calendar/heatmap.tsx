import { CalendarHeatmap } from "@/components/calendar/heatmap";
import { useDays } from "./use-days";

export const meta = {
  title: "Calendar heatmap",
  blurb: "Every day since records began, weeks as columns. Darker (brighter in dark mode) means more brews; a day opens its timeline.",
  promoted: "daily" as const,
};

export function Variant() {
  return <CalendarHeatmap days={useDays()} />;
}
