import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { packEvents, unpackResult, type Packed } from "@/lib/event-columns";
import type { Signal } from "@/lib/machine/signals";
import { SPAN_BITS, SPAN_STATUSES, blockSpans, machineSpans, type BlockSpan, type MachineSpan } from "@/lib/machine/spans";
import { resolveAnchor } from "@/lib/search";
import { addDays, isDate, midnightUtc, periodOf, todayParis } from "@/lib/time";
import type { EventItem } from "@/lib/types/event";
import { live } from "@/queries/live";
import { allEvents, allSignals, cachedUntilChange, nowS, primaryMachine, toItem } from "../db";

export type DensityZoom = "day" | "week";

export interface DensityPeriod {
  zoom: DensityZoom;
  /** Absent: the current day or week. */
  date?: string;
}

export interface MachineDay {
  spans: MachineSpan[];
  blocks: BlockSpan[];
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

const LOOKBACK_S = 2 * 86_400;

/** The signals of [start, end), and enough earlier ones to know the machine's state at `start`. */
function signalsAround(signals: Signal[], start: number, end: number): Signal[] {
  const from = start - LOOKBACK_S;
  const known = signals.filter((s) => (s.bit === null ? SPAN_STATUSES.includes(s.status!) : SPAN_BITS.has(s.bit)));
  const before = known.findLast((s) => s.ts < from && s.status !== null);
  return [...(before ? [before] : []), ...known.filter((s) => s.ts >= from && s.ts < end)];
}

async function getDensity(db: D1Database, zoom: DensityZoom, anchor: string): Promise<Packed<DensityData>> {
  const p = periodOf(zoom, anchor);
  const { signals, ...rest } = await cachedUntilChange(db, `lab:density:${zoom}:${p.first}`, async () => {
    const [{ dated }, signals, primary] = await Promise.all([allEvents(db), allSignals(db), primaryMachine(db)]);
    return {
      ...p,
      zoom,
      events: packEvents(dated.filter((e) => e.ts >= p.start && e.ts < p.end).map((e) => toItem(e, primary))),
      signals: signalsAround(signals, p.start, p.end),
    };
  });
  const now = nowS();
  const machine: MachineDay[] = [];
  for (let date = p.first; date < p.next; date = addDays(date, 1)) {
    const spans = machineSpans(signals, midnightUtc(date), midnightUtc(addDays(date, 1)), now);
    machine.push({ spans, blocks: blockSpans(signals, spans, now) });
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
