import { useSuspenseQuery } from "@tanstack/react-query";
import { useDeferredValue, useMemo, useSyncExternalStore, type ReactNode } from "react";
import { DateJump } from "@/components/common";
import { TooFewDays, hasUsual, latestMinute, viewOf, type PaceView } from "@/components/today/parts";
import { FIRST_FULL_DATE } from "@/lib/incomplete";
import { minuteLabel } from "@/lib/pace";
import { startOfWeek } from "@/lib/time";
import { useNow } from "@/lib/use-now";
import { cn } from "@/lib/utils";
import { paceQuery } from "@/queries/pace";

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

/** Loads the picked day and adds the date controls. */
export function PaceFrame({ children }: { children: (view: PaceView) => ReactNode }) {
  const picked = useSyncExternalStore(subscribe, () => replay, () => LIVE);
  // Deferred, so that the current day stays up while another week loads.
  const shown = useDeferredValue(picked);
  const { data } = useSuspenseQuery(paceQuery(shown.date && startOfWeek(shown.date)));
  const now = useNow(data.now);

  const date = shown.date ?? data.today;
  const latest = latestMinute(date, now);
  const minute = Math.min(shown.minute ?? latest, latest);
  const view = useMemo(() => viewOf(data, now, date, minute), [data, now, date, minute]);

  return (
    <div>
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
            // A time input has no 24:00.
            value={minuteLabel(Math.min(picked.minute ?? view.pace.minute, latest, 24 * 60 - 1))}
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
      <div className={cn(shown !== picked && "opacity-50 transition-opacity delay-100")}>
        {hasUsual(view) ? children(view) : <TooFewDays view={view} />}
      </div>
      {view.pace.incomplete && <p className="mt-2 text-xs text-muted-foreground">Brews are missing from this day, so its count is too low.</p>}
    </div>
  );
}
