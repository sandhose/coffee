import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { packEvents, unpackResult, type Packed } from "@/lib/event-columns";
import { foldDrawer } from "@/lib/machine/incidents";
import { clip, machineSpans, stopsOf, type MachineSpan, type Stop } from "@/lib/machine/spans";
import { isCare } from "@/lib/products";
import { resolveAnchor } from "@/lib/search";
import { addDays, isDate, midnightUtc, periodOf, todayParis } from "@/lib/time";
import type { EventItem } from "@/lib/types/event";
import { live } from "@/queries/live";
import { allEvents, cachedUntilChange, machineLog, machineStatus, nowS, primaryMachine, toItem } from "../db";

export type DensityZoom = "day" | "week";

export interface DensityPeriod {
  zoom: DensityZoom;
  /** Absent: the current day or week. */
  date?: string;
}

export interface MachineDay {
  spans: MachineSpan[];
  stops: Stop[];
}

export interface DensityData {
  zoom: DensityZoom;
  anchor: string;
  first: string;
  next: string;
  start: number;
  end: number;
  now: number;
  /** Oldest first. */
  events: EventItem[];
  /** One entry per day of the period. */
  machine: MachineDay[];
}

async function getDensity(db: D1Database, zoom: DensityZoom, anchor: string): Promise<Packed<DensityData>> {
  const p = periodOf(zoom, anchor);
  const { points, incidents, ...rest } = await cachedUntilChange(db, `lab:density:${zoom}:${p.first}`, async () => {
    const [{ dated }, points, log, primary] = await Promise.all([allEvents(db), machineStatus(db), machineLog(db), primaryMachine(db)]);
    return {
      ...p,
      zoom,
      events: packEvents(dated.filter((e) => e.ts >= p.start && e.ts < p.end).map((e) => toItem(e, primary))),
      points,
      incidents: foldDrawer(log.incidents, dated.filter((e) => !isCare(e.code))),
    };
  });
  const now = nowS();
  const stops = stopsOf(incidents, now);
  const machine: MachineDay[] = [];
  for (let date = p.first; date < p.next; date = addDays(date, 1)) {
    const [start, end] = [midnightUtc(date), midnightUtc(addDays(date, 1))];
    machine.push({ spans: machineSpans(points, start, end, now), stops: clip(stops, start, end) });
  }
  return { ...rest, anchor, now, machine };
}

const fetchDensity = createServerFn({ method: "GET" })
  .validator((raw: DensityPeriod): DensityPeriod => ({
    zoom: raw.zoom === "day" ? "day" : "week",
    date: typeof raw.date === "string" && isDate(raw.date) ? raw.date : undefined,
  }))
  .handler(({ data }) => getDensity(env.DB, data.zoom, resolveAnchor(data.date, todayParis())));

export function densityQuery({ zoom, date }: DensityPeriod) {
  return queryOptions({
    queryKey: ["lab", "density", { zoom, date: date ?? null }],
    queryFn: ({ signal }) => fetchDensity({ data: { zoom, date }, signal }),
    select: unpackResult<DensityData>,
    ...live<Packed<DensityData>>((data) => date === undefined || (data !== undefined && data.now < data.end)),
  });
}
