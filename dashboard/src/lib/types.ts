import type { DailyBucket, StatusSegment } from "./aggregate";
import type { MachineStatus } from "./products";
import type { Zoom } from "./time";

/** One brew or care event as the page shows it. */
export interface EventItem {
  ts: number;
  /** The dating is to the second (live push with a wall-clock record). */
  exact: boolean;
  code: number;
  name: string;
  care: boolean;
  n: number;
  approx: boolean;
  volumeMl: number | null;
  strengthBeans: number | null;
  durationS: number | null;
  /** Brewed on a machine other than the regular one (a loaner during a repair). */
  loaner: boolean;
}

export interface MaintenanceItem {
  code: number;
  label: string;
  last: number | null;
  count: number;
  brewsSince: number | null;
}

export interface MachineSummary {
  loaner: boolean;
  brews: number;
  first: number | null;
  last: number | null;
}

export interface Overview {
  now: number;
  today: string;
  tiles: { today: number; week: number; month: number; all: number };
  undated: number;
  lastBrew: EventItem | null;
  machine: { status: MachineStatus; since: number; alerts: string[] } | null;
  maintenance: MaintenanceItem[];
  machines: MachineSummary[];
  firstDate: string | null;
}

export type DailyRange = "30" | "90" | "all";

export interface DailyData {
  range: DailyRange;
  unit: "day" | "week";
  buckets: DailyBucket[];
}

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

export type PatternMode = "week" | "4w" | "12w" | "all";
export type CompareMode = "none" | "12w" | "all";

export interface PatternsData {
  mode: PatternMode;
  compare: CompareMode;
  /** Monday of the selected week (week mode) or of the first averaged week. */
  first: string;
  next: string;
  weeks: number;
  total: number;
  grid: number[][];
  hour: number[];
  weekday: number[];
  reference: { label: string; weeks: number; hour: number[]; weekday: number[] } | null;
  mix: { code: number; name: string; n: number }[];
  volume: { bin: number; n: number }[];
  strength: { beans: number; n: number }[];
  /** Brews in the period that carry a volume / strength. */
  volumeKnown: number;
  strengthKnown: number;
}
