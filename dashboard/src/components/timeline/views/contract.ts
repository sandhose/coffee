import type { ComponentType } from "react";
import type { TimelineData, ViewKey } from "@/lib/types/timeline";
import type { Hours } from "../axis";
import type { ChartLink } from "../link";
import type { Entry } from "../model";

/** What every drawing of the timeline gets; it fetches nothing itself. */
export interface ViewProps {
  /** The period, with the machine's statuses and stops. */
  data: TimelineData;
  /** The events that the filter lets through, oldest first. */
  entries: Entry[];
  /** Hours of the time axis, which the filter does not change. */
  hours: Hours;
  /** Second of the day it is now, null when the period is over. */
  now: number | null;
  link: ChartLink;
}

export interface TimelineView {
  key: ViewKey;
  /** Its name in the view switch. */
  label: string;
  View: ComponentType<ViewProps>;
  /** What its marks mean beyond the product colours, as items of a wrapping row. */
  Legend: ComponentType<{ data: TimelineData }>;
}
