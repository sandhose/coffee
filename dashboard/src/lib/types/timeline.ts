import type { StatusSegment } from "../aggregate";
import type { RecordingGap } from "../incomplete";
import type { Period } from "../time";
import type { EventItem } from "./event";

export interface TimelineData extends Period {
  now: number;
  /** Every event of the period, oldest first. */
  events: EventItem[];
  /** What the machine was doing; empty for the month zoom, which does not show it. */
  status: StatusSegment[];
  /** Times in the period when brews went unrecorded. */
  gaps: RecordingGap[];
}
