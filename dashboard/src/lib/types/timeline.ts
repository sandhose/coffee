import type { StatusSegment } from "../aggregate";
import type { RecordingGap } from "../incomplete";
import type { Stop } from "../machine/spans";
import type { Period } from "../time";
import type { EventItem } from "./event";

/** The drawings of the timeline; `components/timeline/views/index.ts` says which zoom has which. */
export const VIEW_KEYS = ["products", "machine", "hours", "stacked", "swarm"] as const;
export type ViewKey = (typeof VIEW_KEYS)[number];

export interface TimelineData extends Period {
  now: number;
  /** Every event of the period, oldest first. */
  events: EventItem[];
  /** What the machine was doing; empty for the month zoom, which does not show it. */
  status: StatusSegment[];
  /** When the machine could not brew, clipped to the period; empty for the month zoom. */
  stops: Stop[];
  /** Times in the period when brews went unrecorded. */
  gaps: RecordingGap[];
}
