import { TimelineDrawing } from "./promoted";

export const meta = {
  title: "Hour by hour",
  blurb:
    "A line per clock hour, minutes running left to right, one tick per brew. Ticks are as wide as the brew lasted where that is known (since 7 December). Drawn by day.",
  promoted: "timeline" as const,
};

export function Variant() {
  return <TimelineDrawing view="hours" zoom="day" />;
}
