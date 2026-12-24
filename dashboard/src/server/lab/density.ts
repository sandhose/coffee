import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { SUPPLY_OF_BIT, type Signal } from "@/lib/machine/signals";
import { SPAN_STATUSES } from "@/lib/machine/spans";
import { ALERT_BIT } from "@/lib/products";
import { resolveAnchor } from "@/lib/search";
import { isDate, periodOf, todayParis } from "@/lib/time";
import type { EventItem } from "@/lib/types/event";
import { live } from "@/queries/live";
import { EVENT_COLS, SIGNAL_TS, cachedUntilChange, nowS, primaryMachine, toItem, type EventRow } from "../db";

export type DensityZoom = "day" | "week";

export interface DensityPeriod {
  zoom: DensityZoom;
  /** Absent: the current day or week. */
  date?: string;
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
  /** Those of the period, and enough earlier ones to know the machine's state at its start. */
  signals: Signal[];
}

const LOOKBACK_S = 2 * 86_400;
const STATUSES = SPAN_STATUSES.map((s) => `'${s}'`).join(", ");
const BITS = [...SUPPLY_OF_BIT.keys(), ALERT_BIT.pleaseWait].join(", ");

async function getDensity(db: D1Database, zoom: DensityZoom, anchor: string): Promise<Omit<DensityData, "now">> {
  const p = periodOf(zoom, anchor);
  return cachedUntilChange(db, `lab:density:${zoom}:${p.first}`, async () => {
    const primary = await primaryMachine(db);
    const signals = `SELECT ${SIGNAL_TS} AS ts, run, seq, status, bit, active FROM signals`;
    const [events, inPeriod, before] = await db.batch([
      db.prepare(`SELECT * FROM (SELECT ${EVENT_COLS} FROM events) WHERE ts >= ?1 AND ts < ?2 ORDER BY ts, code`).bind(p.start, p.end),
      db
        .prepare(`${signals} WHERE ${SIGNAL_TS} >= ?1 AND ${SIGNAL_TS} < ?2 AND (status IN (${STATUSES}) OR bit IN (${BITS})) ORDER BY ts, seq`)
        .bind(p.start - LOOKBACK_S, p.end),
      db
        .prepare(`${signals} WHERE status IN (${STATUSES}) AND ${SIGNAL_TS} < ?1 ORDER BY ts DESC, seq DESC LIMIT 1`)
        .bind(p.start - LOOKBACK_S),
    ]);
    return {
      zoom,
      anchor,
      first: p.first,
      next: p.next,
      start: p.start,
      end: p.end,
      events: (events!.results as unknown as EventRow[]).map((r) => toItem(r, primary)),
      signals: [...before!.results, ...inPeriod!.results] as unknown as Signal[],
    };
  });
}

const fetchDensity = createServerFn({ method: "GET" })
  .validator((raw: DensityPeriod): DensityPeriod => ({
    zoom: raw.zoom === "day" ? "day" : "week",
    date: typeof raw.date === "string" && isDate(raw.date) ? raw.date : undefined,
  }))
  .handler(async ({ data }): Promise<DensityData> => {
    const anchor = resolveAnchor(data.date, todayParis());
    return { ...(await getDensity(env.DB, data.zoom, anchor)), anchor, now: nowS() };
  });

export function densityQuery({ zoom, date }: DensityPeriod) {
  return queryOptions({
    queryKey: ["lab", "density", { zoom, date: date ?? null }],
    queryFn: ({ signal }) => fetchDensity({ data: { zoom, date }, signal }),
    ...live<DensityData>((data) => date === undefined || (data !== undefined && data.now < data.end)),
  });
}
