import { daysBetween, formatClock, formatDate, localParts } from "@/lib/time";
import { formatLitres } from "@/lib/volume";

/** "today 14:05", "yesterday 09:12" or "Thu, 3 Dec 2026, 09:12" relative to `now`. */
export function formatWhen(ts: number, now: number): string {
  const { date } = localParts(ts);
  const days = daysBetween(date, localParts(now).date);
  const clock = formatClock(ts);
  if (days === 0) return `today ${clock}`;
  if (days === 1) return `yesterday ${clock}`;
  return `${formatDate(date)}, ${clock}`;
}

/** "Today", "Yesterday" or "3 days ago", counted in Paris calendar days. */
export function formatDaysAgo(ts: number, now: number): string {
  const days = daysBetween(localParts(ts).date, localParts(now).date);
  return days <= 0 ? "Today" : days === 1 ? "Yesterday" : `${days} days ago`;
}

export function plural(n: number, noun: string): string {
  return `${n} ${noun}${n === 1 ? "" : "s"}`;
}

const signedFmt = new Intl.NumberFormat("en-GB", { signDisplay: "exceptZero" });

/** "+12", "−5" or "±0". */
export function signed(n: number): string {
  return n === 0 ? "±0" : signedFmt.format(n).replace("-", "−");
}

/** "+5.6 L", "−0.9 L" or "±0.0 L". */
export function signedLitres(ml: number): string {
  const rounded = Math.round(ml / 100) * 100;
  return `${rounded > 0 ? "+" : rounded < 0 ? "−" : "±"}${formatLitres(Math.abs(rounded))}`;
}

const percentFmt = new Intl.NumberFormat("en-GB", { style: "percent", signDisplay: "exceptZero", maximumFractionDigits: 0 });

/** The change from `reference` to `n`, or null without a base to divide by. */
export function percentChange(n: number, reference: number): string | null {
  return reference > 0 ? percentFmt.format(n / reference - 1).replace("-", "−") : null;
}
