import { foldDrawer, type Incident } from "@/lib/machine/incidents";
import { median } from "@/lib/stats";
import { mlOf, pouredBy, type MedianVolumes, type Poured, type VolumeRow } from "@/lib/volume";

/** What was brewed from one water alert to the next. */
export interface Refill extends Poured {
  from: number;
  /** The next water alert; null while there is none yet. */
  to: number | null;
  brews: number;
  /** A care programme ran in between, and used water that is not counted. */
  care: boolean;
}

export interface TankUse {
  /** Oldest first; the last one is still running. */
  refills: Refill[];
  /** Median ml of the refills that are over and had no care programme; null without one. */
  median: number | null;
}

/** A programme is dated at its end, and takes about this long. */
const CARE_S = 900;

export function tankUse(incidents: Incident[], careTimes: number[], brews: (VolumeRow & { ts: number })[], medians: MedianVolumes): TankUse {
  const alerts = foldDrawer(incidents, brews).filter((i) => i.kind === "water" && !i.continues);
  const refills = alerts.map(({ start: from }, i): Refill => {
    const to = alerts[i + 1]?.start ?? null;
    const between = brews.filter((b) => b.ts > from && (to === null || b.ts <= to));
    return {
      from,
      to,
      ...pouredBy(between, medians),
      brews: between.reduce((sum, b) => sum + b.n, 0),
      care: careTimes.some((end) => end > from && (to === null || end - CARE_S < to)),
    };
  });
  return { refills, median: median(refills.filter((r) => r.to !== null && !r.care).map(mlOf)) };
}
