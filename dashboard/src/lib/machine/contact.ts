// Whether the monitor can be heard, and what its silence hides of the machine.

import type { StatusPoint } from "../aggregate";
import type { MonitorContact, Outage } from "../types/contact";

/** Two missed heartbeats and a margin, like the backend's outages. */
export const OFFLINE_AFTER_S = 25 * 60;

/** Longest delay between a monitor's first signal and the contact that ends the outage. */
export const START_S = 120;

/** Since when the monitor has been offline, or null while it is not known to be. */
export function offlineSince({ lastHeard, heartbeats }: MonitorContact, now: number): number | null {
  return heartbeats && lastHeard !== null && now - lastHeard > OFFLINE_AFTER_S ? lastHeard : null;
}

/**
 * Marks the outages that end with the monitor starting: it was down, and the
 * last status it reported says nothing about them. A monitor that kept running
 * without a network delivers its signals afterwards, so its statuses hold.
 */
export function markOutages(points: StatusPoint[], outages: Outage[]): StatusPoint[] {
  return outages
    .reduce((marked, { from, to }) => {
      const start = points.findIndex((p) => p.status === "booting" && p.ts > from && p.ts <= to + START_S);
      return start < 0 ? marked : [...marked, offlineAfter(points.slice(0, start), from)];
    }, points)
    .sort((a, b) => a.ts - b.ts);
}

/** The point at which the monitor went silent, `points` being what it reported before. */
export function offlineAfter(points: StatusPoint[], since: number): StatusPoint {
  // The monitor stamps its signals itself, and its clock may run a little ahead.
  return { ts: Math.max(since, points.at(-1)?.ts ?? since), status: "offline" };
}
