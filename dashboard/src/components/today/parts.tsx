import type { ReactNode } from "react";
import { MIN_USUAL_DAYS } from "@/lib/incomplete";
import { DAY_END, DAY_START, minuteLabel, paceOf, type Pace, type PaceData, type Verdict } from "@/lib/pace";
import { formatDate, localParts, weekdayOf } from "@/lib/time";
import { cn } from "@/lib/utils";

const WEEKDAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

export const VERDICT: Record<Verdict, string> = {
  below: "Below the usual range",
  usual: "In the usual range",
  above: "Above the usual range",
};

/** Counts from the reference days are medians, which can fall on a half. */
export function whole(n: number): string {
  return String(Math.round(n));
}

export function range(low: number, high: number): string {
  const [a, b] = [whole(low), whole(high)];
  return a === b ? a : `${a}–${b}`;
}

/** A day against its reference, as of a minute. */
export interface PaceView {
  data: PaceData;
  pace: Pace;
  isToday: boolean;
  /** Today, before the first hour that days are compared from. */
  early: boolean;
  /** "Today" or the date, for legends. */
  dayLabel: string;
  weekday: string;
}

/** Minute of the Paris day at `now` on the current day, and the end of the day on earlier ones. */
export function latestMinute(date: string, now: number): number {
  const clock = localParts(now);
  return clock.date === date ? clock.hour * 60 + clock.minute : DAY_END;
}

export function viewOf(data: PaceData, now: number, date = data.today, minute = latestMinute(date, now)): PaceView {
  const isToday = date === data.today;
  return {
    data,
    pace: paceOf(data.days, date, minute),
    isToday,
    early: isToday && minute < DAY_START,
    dayLabel: isToday ? "Today" : formatDate(date),
    weekday: WEEKDAYS[weekdayOf(date)]!,
  };
}

export function hasUsual({ pace }: PaceView): boolean {
  return pace.reference.length >= MIN_USUAL_DAYS;
}

export function TooFewDays({ view: { pace, weekday } }: { view: PaceView }) {
  const n = pace.reference.length;
  return (
    <p className="text-sm text-muted-foreground">
      {pace.count} brews. There {n === 1 ? "is" : "are"} only {n} earlier {weekday}
      {n === 1 ? "" : "s"} on record, too few to say what is usual.
    </p>
  );
}

/** What the comparison is made with, for the line under a chart. */
export function Basis({ pace, weekday, children }: { pace: Pace; weekday: string; children?: ReactNode }) {
  return (
    <p className="mt-3 text-xs text-muted-foreground">
      What is usual comes from the last {pace.reference.length} {weekday}s without missing brews. {children}
    </p>
  );
}

/** The day in two sentences. */
export function Glance({ view }: { view: PaceView }) {
  const { pace, weekday, early } = view;
  const { count, usual, usualTotal, expected, done, minute } = pace;
  const brews = `${count} ${count === 1 ? "brew" : "brews"}`;
  if (!hasUsual(view)) return <>{brews} so far.</>;
  if (early) return <>{`${brews} so far. A usual ${weekday} has ${whole(usualTotal.mid)}.`}</>;
  const against = done ? usualTotal : usual;
  const where = count < against.low ? "below" : count > against.high ? "above" : "within";
  return (
    <>
      <span className="font-medium text-foreground">
        {brews}
        {done ? "" : ` by ${minuteLabel(minute)}`}
      </span>
      , {where} the usual {range(against.low, against.high)} for a {weekday}.
      {!done && ` The day is likely to end at about ${whole(expected.mid)}; a usual one has ${whole(usualTotal.mid)}.`}
    </>
  );
}

export const COLOR = {
  day: "var(--chart-1)",
  usual: "var(--muted-foreground)",
  band: "color-mix(in oklab, var(--chart-other) 38%, var(--card))",
  expected: "color-mix(in oklab, var(--chart-1) 35%, var(--card))",
};

export function Legend({ items }: { items: { label: string; color: string; shape?: "line" | "dashed" | "bar" }[] }) {
  return (
    <div className="mb-2 flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
      {items.map(({ label, color, shape = "bar" }) => (
        <span key={label} className="flex items-center gap-1.5">
          {shape === "bar" ? (
            <span aria-hidden className="h-2.5 w-3 shrink-0 rounded-[2px]" style={{ background: color }} />
          ) : (
            <span aria-hidden className={cn("w-4 shrink-0 border-t-2", shape === "dashed" && "border-dashed")} style={{ borderColor: color }} />
          )}
          {label}
        </span>
      ))}
    </div>
  );
}
