import { isDate, mondayOfIsoWeek, startOfWeek, type Zoom } from "./time";
import type { DailyRange } from "./types/daily";
import type { CompareMode, PatternMode } from "./types/patterns";
import { VIEW_KEYS, type ViewKey } from "./types/timeline";
import type { Measure } from "./volume";

/** Page state carried in the URL. Absent keys mean the default (today, this week). */
export interface DashboardSearch {
  zoom?: Zoom;
  date?: string;
  /** The timeline's drawing; a zoom that does not have it shows its default. */
  view?: ViewKey;
  page?: number;
  range?: DailyRange;
  week?: string;
  pmode?: PatternMode;
  cmp?: CompareMode;
  /** Minutes per column of the time-of-day chart, when not an hour. */
  slot?: "15";
  /** What the counting sections add up, when not brews. */
  measure?: Exclude<Measure, "brews">;
}

function oneOf<T extends string>(value: unknown, allowed: readonly T[]): T | undefined {
  return typeof value === "string" && (allowed as readonly string[]).includes(value) ? (value as T) : undefined;
}

export function validateSearch(raw: Record<string, unknown>): DashboardSearch {
  const out: DashboardSearch = {};
  const zoom = oneOf(raw.zoom, ["day", "week", "month"] as const);
  if (zoom && zoom !== "day") out.zoom = zoom;
  if (typeof raw.date === "string" && isDate(raw.date)) out.date = raw.date;
  const view = oneOf(raw.view, VIEW_KEYS);
  if (view) out.view = view;
  const page = Number(raw.page);
  if (Number.isInteger(page) && page > 1 && page < 100_000) out.page = page;
  const range = oneOf(String(raw.range ?? ""), ["30", "90", "all"] as const);
  if (range && range !== "30") out.range = range;
  if (typeof raw.week === "string" && mondayOfIsoWeek(raw.week)) out.week = raw.week;
  const pmode = oneOf(raw.pmode, ["week", "4w", "12w", "all"] as const);
  if (pmode && pmode !== "week") out.pmode = pmode;
  const cmp = oneOf(raw.cmp, ["none", "12w", "all"] as const);
  if (cmp && cmp !== "12w") out.cmp = cmp;
  if (String(raw.slot ?? "") === "15") out.slot = "15";
  const measure = oneOf(raw.measure, ["cups", "ml"] as const);
  if (measure) out.measure = measure;
  return out;
}

/** The date the timeline is anchored on, never past `today`. */
export function resolveAnchor(date: string | null | undefined, today: string): string {
  return date && date < today ? date : today;
}

/** Monday of the week the patterns show, never past the current week. */
export function resolveWeek(week: string | null | undefined, today: string): string {
  const thisMonday = startOfWeek(today);
  const monday = week ? mondayOfIsoWeek(week) : null;
  return monday && monday < thisMonday ? monday : thisMonday;
}
