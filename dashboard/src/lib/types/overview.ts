import type { RecordingGap, WorkdayMean } from "../incomplete";
import type { MachineStatus } from "../products";
import type { EventItem } from "./event";

export interface SparkPoint {
  /** First and last Paris dates counted; `last` is today for the running period. */
  first: string;
  last: string;
  count: number;
}

export interface Reference {
  count: number;
  /** Paris date the reference stops in, or null when it is a median over several days. */
  until: string | null;
  /** How many earlier periods the count is taken from. */
  periods: number;
}

export interface PeriodStat {
  count: number;
  /** The same stretch of comparable earlier periods; null when there are too few. */
  reference: Reference | null;
  /** Totals of the last periods, oldest first; the last one is still running. */
  spark: SparkPoint[];
}

export interface CareSession {
  /** Unix seconds of its last programme. */
  ts: number;
  descaling: boolean;
  cleaning: boolean;
  /** Since the session before it; null on the first. */
  days: number | null;
  brews: number | null;
}

/** A stretch during which the machine asked for descaling or cleaning. */
export interface DueEpisode {
  from: number;
  /** null while the machine is still asking. */
  to: number | null;
}

export interface Maintenance {
  /** Oldest first. */
  sessions: CareSession[];
  due: DueEpisode[];
  dueSince: number | null;
  brewsSince: number;
  medianDays: number | null;
  medianBrews: number | null;
  lastFilterChange: number | null;
}

export interface MachineSummary {
  loaner: boolean;
  brews: number;
  first: number | null;
  last: number | null;
}

export interface MachineNow {
  status: MachineStatus;
  since: number;
  /** Alert bits active when the machine was last heard from. */
  alerts: number[];
}

export interface Overview {
  now: number;
  /** The current Paris date. */
  today: string;
  /** Paris date of the first dated brew. */
  firstDate: string | null;
  periods: { today: PeriodStat; week: PeriodStat; month: PeriodStat };
  /** Totals over everything; `perWorkday` covers the last PER_WORKDAY_WEEKS weeks. */
  allTime: { brews: number; cups: number; perWorkday: WorkdayMean | null };
  undated: number;
  /** Times when brews went unrecorded. */
  gaps: RecordingGap[];
  lastBrew: EventItem | null;
  machine: MachineNow | null;
  maintenance: Maintenance;
  machines: MachineSummary[];
}
