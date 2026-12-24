import { totalSeconds, type Stop } from "@/lib/machine/spans";
import { formatClock, formatShortDate, localParts } from "@/lib/time";
import type { TimelineData } from "@/lib/types/timeline";
import { formatSpan } from "../format-span";

const count = (n: number) => `${n} ${n === 1 ? "stop" : "stops"}`;

function stopsText(stops: Stop[]): string[] {
  const fixed = stops.filter((s) => !s.abandoned);
  const parts = [];
  if (fixed.length) parts.push(`${count(fixed.length)} fixed, ${formatSpan(totalSeconds(fixed))} in all`);
  if (stops.length > fixed.length) parts.push(`${count(stops.length - fixed.length)} not fixed before the machine went off`);
  return parts;
}

/** How long the machine was on and stopped, and since when that is known if not for the whole period. */
export function machineSummary({ status, stops, start }: Pick<TimelineData, "status" | "stops" | "start">, on: number): string {
  const since = status[0]?.from;
  if (since === undefined) return "The machine's state was not recorded in this period.";
  const text = `${[on > 0 ? `On for ${formatSpan(on)}` : "Not seen on", ...stopsText(stops)].join("; ")}.`;
  if (since <= start) return text;
  return `${text} The machine's state is only known from ${formatShortDate(localParts(since).date)}, ${formatClock(since)}.`;
}
