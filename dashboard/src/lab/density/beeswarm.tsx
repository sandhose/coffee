import { TimelineDrawing } from "./promoted";

export const meta = {
  title: "Beeswarm",
  blurb: "One dot per brew at its exact time; dots that would overlap stack up, so a rush is as tall as it is busy. Drawn by week.",
  promoted: "timeline" as const,
};

export function Variant() {
  return <TimelineDrawing view="swarm" zoom="week" />;
}
