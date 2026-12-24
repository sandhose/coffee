import { statusSegments } from "@/lib/aggregate";
import { CARE_REPEAT_S, collapseCare } from "@/lib/care";
import { packEvents, type Packed } from "@/lib/event-columns";
import { gapsIn } from "@/lib/incomplete";
import { offlineAfter, offlineSince } from "@/lib/machine/contact";
import { foldDrawer } from "@/lib/machine/incidents";
import { clip, stopsOf } from "@/lib/machine/spans";
import { isCare } from "@/lib/products";
import { periodOf, type Zoom } from "@/lib/time";
import type { TimelineData } from "@/lib/types/timeline";
import { getContact } from "./contact";
import { allEvents, cachedUntilChange, machineStatus, machineLog, missingBrews, nowS, primaryMachine, toItem } from "./db";

export async function getTimeline(db: D1Database, zoom: Zoom, anchor: string): Promise<Packed<TimelineData>> {
  const p = periodOf(zoom, anchor);
  const { points, incidents, ...rest } = await cachedUntilChange(db, `timeline:${zoom}:${p.first}`, async () => {
    const [{ dated }, primary, gaps] = await Promise.all([allEvents(db), primaryMachine(db), missingBrews(db)]);
    // Care events of the day before tell whether the period opens on a repeat.
    const rows = collapseCare(dated.filter((e) => e.ts >= p.start - CARE_REPEAT_S && e.ts < p.end)).filter((e) => e.ts >= p.start);
    return {
      ...p,
      gaps: gapsIn(gaps, p.first, p.next),
      events: packEvents(rows.map((r) => toItem(r, primary))),
      points: zoom === "month" ? [] : await machineStatus(db),
      incidents: zoom === "month" ? [] : foldDrawer((await machineLog(db)).incidents, dated.filter((e) => !isCare(e.code))),
    };
  });
  const now = nowS();
  const offline = zoom === "month" ? null : offlineSince(await getContact(db), now);
  return {
    ...rest,
    now,
    status: statusSegments(offline === null ? points : [...points, offlineAfter(points, offline)], p.start, p.end, now),
    stops: clip(stopsOf(incidents, offline ?? now), p.start, p.end),
  };
}
