import type { CareSession, DueEpisode } from "../care";
import type { RecordingGap, WorkdayMean } from "../incomplete";
import type { MachineStatus } from "../products";
import type { MachineCount } from "../snapshots";
import type { EventItem } from "./event";
import type { Poured } from "../volume";
import type { ServiceWear } from "../wear";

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

/** ml of a period so far, against the same stretch as its brews. */
export interface PeriodPour extends Pick<PeriodStat, "count" | "reference"> {
  /** The part of `count` from brews that came without a volume. */
  estimated: number;
}

export interface Maintenance {
  sessions: CareSession[];
  due: DueEpisode[];
  /** When the machine started asking for care; null when it is not. */
  dueSince: number | null;
  brewsSince: number;
  /** The machine's own percentages, of the services it told since their last programme. */
  wear: ServiceWear[];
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
  pours: { today: PeriodPour; week: PeriodPour; month: PeriodPour };
  /** Totals over everything; `perWorkday` covers the last PER_WORKDAY_WEEKS weeks. */
  allTime: { brews: number; cups: number; poured: Poured; perWorkday: WorkdayMean | null };
  undated: number;
  /** Times when brews went unrecorded. */
  gaps: RecordingGap[];
  /** What the regular machine counted itself; null without two snapshots of it. */
  count: MachineCount | null;
  lastBrew: EventItem | null;
  machine: MachineNow | null;
  maintenance: Maintenance;
  machines: MachineSummary[];
}
