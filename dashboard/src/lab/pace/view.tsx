import { useSuspenseQuery } from "@tanstack/react-query";
import { useDeferredValue, useMemo, useSyncExternalStore, type ReactNode } from "react";
import { DateJump } from "@/components/common";
import { FIRST_FULL_DATE, MIN_USUAL_DAYS } from "@/lib/incomplete";
import { formatDate, localParts, startOfWeek } from "@/lib/time";
import { useNow } from "@/lib/use-now";
import { cn } from "@/lib/utils";
import { paceQuery } from "@/server/lab/pace";
import { DAY_END, minuteLabel, paceOf, type Pace, type PaceData, type Verdict } from "./pace";

export interface PaceProps {
  /** Shows this day instead of the one picked in the lab, and hides the picker. */
  date?: string;
}

interface Replay {
  /** Undefined follows the current day. */
  date?: string;
  /** Minute of the day to stop at; undefined is now, or the end of a past day. */
  minute?: number;
}

const LIVE: Replay = {};
let replay = LIVE;
const listeners = new Set<() => void>();

/** One choice for every variant on the page, so that they can be compared. */
function setReplay(next: Replay) {
  replay = next;
  for (const l of listeners) l();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

const WEEKDAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

export function weekdayName(date: string): string {
  return WEEKDAYS[localParts(Date.parse(`${date}T12:00:00Z`) / 1000).weekday]!;
}

export const VERDICT: Record<Verdict, string> = {
  below: "Below the normal range",
  normal: "In the normal range",
  above: "Above the normal range",
};

/** Counts from the reference days are medians, which can fall on a half. */
export function whole(n: number): string {
  return String(Math.round(n));
}

export function range(low: number, high: number): string {
  const [a, b] = [whole(low), whole(high)];
  return a === b ? a : `${a}–${b}`;
}

export interface PaceView {
  data: PaceData;
  pace: Pace;
  isToday: boolean;
  /** "Today" or the date, for legends. */
  dayLabel: string;
  weekday: string;
}

/** Loads the picked day and wraps the variant in the date controls and the reference's description. */
export function PaceFrame({ date: fixed, children }: PaceProps & { children: (view: PaceView) => ReactNode }) {
  const picked = useSyncExternalStore(subscribe, () => replay, () => LIVE);
  const wanted = useMemo<Replay>(() => (fixed ? { date: fixed } : picked), [fixed, picked]);
  // Deferred, so that the current day stays up while another week loads.
  const shown = useDeferredValue(wanted);
  const { data } = useSuspenseQuery(paceQuery(shown.date && startOfWeek(shown.date)));
  const now = useNow(data.now);

  const date = shown.date ?? data.today;
  const isToday = date === data.today;
  const clock = localParts(now);
  const latest = isToday && clock.date === date ? clock.hour * 60 + clock.minute : DAY_END;
  const minute = Math.min(shown.minute ?? latest, latest);
  const pace = useMemo(() => paceOf(data.days, date, minute), [data.days, date, minute]);
  const weekday = weekdayName(date);
  const dayLabel = isToday ? "Today" : formatDate(date);

  return (
    <div>
      {!fixed && (
        <div className="mb-4 flex flex-wrap items-center gap-2">
          <DateJump
            label="Day to compare"
            value={picked.date ?? data.today}
            min={FIRST_FULL_DATE}
            max={data.today}
            onPick={(d) => d >= FIRST_FULL_DATE && d <= data.today && setReplay({ ...picked, date: d === data.today ? undefined : d })}
          />
          <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
            as of
            <input
              type="time"
              aria-label="Time to stop at"
              value={minuteLabel(picked.minute === undefined ? minute : Math.min(picked.minute, latest))}
              onChange={(e) => {
                const [h, m] = e.target.value.split(":").map(Number);
                if (h !== undefined && m !== undefined) setReplay({ ...picked, minute: h * 60 + m });
              }}
              className="h-8 rounded-md border bg-card px-2 text-sm text-foreground"
            />
          </label>
          {picked !== LIVE && (
            <button type="button" onClick={() => setReplay(LIVE)} className="h-8 rounded-md border bg-card px-2.5 text-sm hover:bg-secondary">
              Back to now
            </button>
          )}
        </div>
      )}
      <div className={cn(shown !== wanted && "opacity-50 transition-opacity delay-100")}>
        {pace.reference.length < MIN_USUAL_DAYS ? (
          <p className="text-sm text-muted-foreground">
            {pace.count} brews. There {pace.reference.length === 1 ? "is" : "are"} only {pace.reference.length} earlier {weekday}
            {pace.reference.length === 1 ? "" : "s"} on record, too few to say what is normal.
          </p>
        ) : (
          children({ data, pace, isToday, dayLabel, weekday })
        )}
      </div>
      {pace.incomplete && (
        <p className="mt-2 text-xs text-muted-foreground">Some brews of this day were never recorded, so its count is too low.</p>
      )}
    </div>
  );
}

/** What the comparison is made with, for the line under a chart. */
export function Basis({ pace, weekday, children }: { pace: Pace; weekday: string; children?: ReactNode }) {
  return (
    <p className="mt-3 text-xs text-muted-foreground">
      Normal is taken from the last {pace.reference.length} {weekday}s with complete data. {children}
    </p>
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
