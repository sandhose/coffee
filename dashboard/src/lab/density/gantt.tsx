import { TimelineDrawing } from "./promoted";

export const meta = {
  title: "The machine's day",
  blurb:
    "When the machine was on, off (it goes off by itself after an hour without a brew) or stopped until someone filled or emptied something, with the brews above. Alerts that overlap make one stop. Machine state is known since 6 December.",
  promoted: "timeline" as const,
};

export function Variant() {
  return <TimelineDrawing view="machine" />;
}
