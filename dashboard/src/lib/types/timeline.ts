import type { StatusSegment } from "../aggregate";
import type { Zoom } from "../time";
import type { EventItem } from "./event";

export interface TimelineData {
  zoom: Zoom;
  anchor: string;
  first: string;
  next: string;
  start: number;
  end: number;
  now: number;
  /** Day and week zooms: every event of the period, oldest first. */
  events: EventItem[];
  status: StatusSegment[];
  /** Month zoom: brews by [day][hour], and care events. */
  density: { dates: string[]; cells: number[][]; care: { date: string; name: string }[] } | null;
  brews: number;
  table: { rows: EventItem[]; total: number; page: number; pageSize: number; pages: number };
}
