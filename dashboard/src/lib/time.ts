// Europe/Paris calendar arithmetic on unix seconds. Calendar dates are carried
// as "YYYY-MM-DD" strings and manipulated through UTC Date fields, so the host
// time zone never leaks in; only Intl (tzdata) knows about Paris offsets.

export const TZ = "Europe/Paris";

const DAY_S = 86_400;

const offsetFormat = new Intl.DateTimeFormat("en-US", {
  timeZone: TZ,
  hourCycle: "h23",
  year: "numeric",
  month: "numeric",
  day: "numeric",
  hour: "numeric",
  minute: "numeric",
  second: "numeric",
});

// Paris offsets change only on whole UTC hours, so one lookup per hour is exact.
const offsetCache = new Map<number, number>();

/** Seconds to add to a UTC instant to get Paris wall-clock time. */
export function offsetSeconds(ts: number): number {
  const hourKey = Math.floor(ts / 3600);
  const cached = offsetCache.get(hourKey);
  if (cached !== undefined) return cached;
  const p: Record<string, number> = {};
  for (const part of offsetFormat.formatToParts(new Date(hourKey * 3600_000))) {
    if (part.type !== "literal") p[part.type] = Number(part.value);
  }
  const wall = Date.UTC(p.year!, p.month! - 1, p.day!, p.hour!, p.minute!, p.second!) / 1000;
  const offset = wall - hourKey * 3600;
  if (offsetCache.size > 50_000) offsetCache.clear();
  offsetCache.set(hourKey, offset);
  return offset;
}

export interface LocalParts {
  /** Paris calendar date, YYYY-MM-DD. */
  date: string;
  hour: number;
  minute: number;
  second: number;
  /** 0 = Monday ... 6 = Sunday. */
  weekday: number;
  /** Seconds since Paris midnight on a 24-hour wall clock (repeats in the October fall-back hour). */
  secondOfDay: number;
}

export function localParts(ts: number): LocalParts {
  const d = new Date((ts + offsetSeconds(ts)) * 1000);
  const hour = d.getUTCHours();
  const minute = d.getUTCMinutes();
  const second = d.getUTCSeconds();
  return {
    date: d.toISOString().slice(0, 10),
    hour,
    minute,
    second,
    weekday: (d.getUTCDay() + 6) % 7,
    secondOfDay: hour * 3600 + minute * 60 + second,
  };
}

const DATE_RE = /^(\d{4})-(\d{2})-(\d{2})$/;

export function isDate(s: string): boolean {
  const m = DATE_RE.exec(s);
  if (!m) return false;
  const d = new Date(Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])));
  return d.toISOString().slice(0, 10) === s;
}

function dateToUtcMs(date: string): number {
  return Date.parse(`${date}T00:00:00Z`);
}

function msToDate(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}

export function addDays(date: string, days: number): string {
  return msToDate(dateToUtcMs(date) + days * DAY_S * 1000);
}

export function addMonths(date: string, months: number): string {
  const d = new Date(dateToUtcMs(date));
  return msToDate(Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + months, 1));
}

/** 0 = Monday ... 6 = Sunday. */
export function weekdayOf(date: string): number {
  return (new Date(dateToUtcMs(date)).getUTCDay() + 6) % 7;
}

/** Monday to Friday; public holidays count as workdays. */
export function isWorkday(date: string): boolean {
  return weekdayOf(date) < 5;
}

export function startOfWeek(date: string): string {
  return addDays(date, -weekdayOf(date));
}

export function startOfMonth(date: string): string {
  return `${date.slice(0, 7)}-01`;
}

export function daysBetween(from: string, to: string): number {
  return Math.round((dateToUtcMs(to) - dateToUtcMs(from)) / (DAY_S * 1000));
}

/** Unix seconds of Paris midnight starting `date`. Paris never skips midnight. */
export function midnightUtc(date: string): number {
  const guess = dateToUtcMs(date) / 1000;
  let ts = guess - offsetSeconds(guess);
  const second = guess - offsetSeconds(ts);
  if (second !== ts) ts = second;
  return ts;
}

/** The current Paris date. */
export function todayParis(): string {
  return localParts(Math.floor(Date.now() / 1000)).date;
}

/** ISO 8601 week label (e.g. 2026-W49) of the week starting on Monday `monday`. */
export function isoWeekLabel(date: string): string {
  const thursday = addDays(startOfWeek(date), 3);
  const year = Number(thursday.slice(0, 4));
  const week = Math.floor(daysBetween(`${year}-01-01`, thursday) / 7) + 1;
  return `${year}-W${String(week).padStart(2, "0")}`;
}

/** Monday of an ISO week label, or null when the label is malformed. */
export function mondayOfIsoWeek(label: string): string | null {
  const m = /^(\d{4})-W(\d{2})$/.exec(label);
  if (!m) return null;
  const year = Number(m[1]);
  const week = Number(m[2]);
  if (week < 1 || week > 53) return null;
  const week1Monday = startOfWeek(`${year}-01-04`);
  const monday = addDays(week1Monday, (week - 1) * 7);
  return isoWeekLabel(monday) === label ? monday : null;
}

export type Zoom = "day" | "week" | "month";

export interface Period {
  zoom: Zoom;
  /** First Paris date of the period. */
  first: string;
  /** Paris date just after the period. */
  next: string;
  start: number;
  end: number;
}

export function periodOf(zoom: Zoom, anchor: string): Period {
  const first = zoom === "day" ? anchor : zoom === "week" ? startOfWeek(anchor) : startOfMonth(anchor);
  const next = zoom === "day" ? addDays(first, 1) : zoom === "week" ? addDays(first, 7) : addMonths(first, 1);
  return { zoom, first, next, start: midnightUtc(first), end: midnightUtc(next) };
}

/** The anchor date one period before or after `anchor`. */
export function shiftAnchor(zoom: Zoom, anchor: string, step: number): string {
  if (zoom === "day") return addDays(anchor, step);
  if (zoom === "week") return addDays(startOfWeek(anchor), 7 * step);
  return addMonths(anchor, step);
}

const dateFmt = new Intl.DateTimeFormat("en-GB", {
  timeZone: "UTC",
  weekday: "short",
  day: "numeric",
  month: "short",
  year: "numeric",
});
const shortDateFmt = new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", weekday: "short", day: "numeric", month: "short" });
const weekdayDayFmt = new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", weekday: "short", day: "numeric" });
const dayMonthFmt = new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", day: "numeric", month: "short" });
const monthFmt = new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", month: "long", year: "numeric" });

/** "Sun 6 Dec 2026" for a calendar date string. */
export function formatDate(date: string): string {
  return dateFmt.format(new Date(dateToUtcMs(date)));
}

/** "Sun 6 Dec". */
export function formatShortDate(date: string): string {
  return shortDateFmt.format(new Date(dateToUtcMs(date)));
}

/** "Sun 6". */
export function formatWeekdayDay(date: string): string {
  return weekdayDayFmt.format(new Date(dateToUtcMs(date)));
}

export function formatDayMonth(date: string): string {
  return dayMonthFmt.format(new Date(dateToUtcMs(date)));
}

export function formatPeriod(p: Period): string {
  if (p.zoom === "day") return formatDate(p.first);
  if (p.zoom === "month") return monthFmt.format(new Date(dateToUtcMs(p.first)));
  const last = addDays(p.next, -1);
  return `${formatDayMonth(p.first)} – ${formatDayMonth(last)} ${last.slice(0, 4)}`;
}

/** "14:05" or "14:05:09" in Paris time. */
export function formatClock(ts: number, withSeconds = false): string {
  const l = localParts(ts);
  const hm = `${String(l.hour).padStart(2, "0")}:${String(l.minute).padStart(2, "0")}`;
  return withSeconds ? `${hm}:${String(l.second).padStart(2, "0")}` : hm;
}

export function formatRelative(ts: number, nowS: number): string {
  const s = Math.max(0, nowS - ts);
  if (s < 60) return "just now";
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} min ago`;
  const h = Math.floor(m / 60);
  if (h < 48) return `${h} h ${m % 60 ? `${m % 60} min ` : ""}ago`;
  return `${Math.floor(h / 24)} days ago`;
}
