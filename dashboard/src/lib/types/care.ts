import type { CareKind, CareSession } from "../care";

export interface CareData {
  now: number;
  today: string;
  sessions: CareSession[];
  /** Since the last session; null before the first. */
  current: {
    brews: number;
    /** Set while the machine is asking for care; `brews` are those since it started. */
    due: { since: number; brews: number; kinds: CareKind[] } | null;
  } | null;
  /** When reminders started being recorded. */
  remindersSince: number | null;
}
