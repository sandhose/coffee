import { statusSegments } from "@/lib/aggregate";
import { CARE_REPEAT_S, collapseCare } from "@/lib/care";
import { packEvents, type Packed } from "@/lib/event-columns";
import { gapsIn } from "@/lib/incomplete";
import { statusPoints } from "@/lib/machine/away";
import { periodOf, type Zoom } from "@/lib/time";
import type { TimelineData } from "@/lib/types/timeline";
import { allEvents, allSignals, cachedUntilChange, missingBrews, nowS, primaryMachine, toItem } from "./db";

export async function getTimeline(db: D1Database, zoom: Zoom, anchor: string): Promise<Packed<TimelineData>> {
  const p = periodOf(zoom, anchor);
  const { points, ...rest } = await cachedUntilChange(db, `timeline:${zoom}:${p.first}`, async () => {
    const [{ dated }, primary, gaps] = await Promise.all([allEvents(db), primaryMachine(db), missingBrews(db)]);
    // Care events of the day before tell whether the period opens on a repeat.
    const rows = collapseCare(dated.filter((e) => e.ts >= p.start - CARE_REPEAT_S && e.ts < p.end)).filter((e) => e.ts >= p.start);
    return {
      ...p,
      gaps: gapsIn(gaps, p.first, p.next),
      events: packEvents(rows.map((r) => toItem(r, primary))),
      points: zoom === "month" ? [] : statusPoints(await allSignals(db), dated, p.start, p.end),
    };
  });
  const now = nowS();
  return { ...rest, now, status: statusSegments(points, p.start, p.end, now) };
}
