import { useQuery } from "@tanstack/react-query";
import { DAY_FROM_H, DAY_TO_H, NOW_SLOT_S, expectedInWindow, rightNow, type Pace } from "@/lib/rush";
import { formatClock, localParts } from "@/lib/time";
import type { RushNow } from "@/lib/types/rush";
import { useNow } from "@/lib/use-now";
import { rushNowQuery } from "@/queries/rush";
import { Swatch, fmt1 } from "../common";
import { Tile } from "./tile";

export const PACE: Record<Pace, { label: string; color: string }> = {
  quiet: { label: "Quiet", color: "var(--chart-other)" },
  light: { label: "A few people", color: "var(--seq-3)" },
  busy: { label: "Busy", color: "var(--seq-5)" },
  rush: { label: "Rush", color: "var(--seq-7)" },
};

/** How busy the machine is, from the brews of the last ten minutes. */
export function QueueTile() {
  const { data, isError } = useQuery(rushNowQuery());
  return (
    <Tile label="At the machine">
      {data ? (
        <Queue data={data} />
      ) : (
        <>
          <div className="mt-1 text-lg font-semibold text-muted-foreground">{isError ? "Unknown" : "Loading…"}</div>
          <div aria-hidden className="mt-1 h-8" />
        </>
      )}
    </Tile>
  );
}

function Queue({ data }: { data: RushNow }) {
  const now = useNow(data.now);
  const { pace, run, recent } = rightNow(data.latest, now);
  const { hour, secondOfDay } = localParts(now);
  const usual = hour >= DAY_FROM_H && hour < DAY_TO_H && data.days > 0 ? expectedInWindow(data.profile, NOW_SLOT_S, secondOfDay) : null;
  return (
    <>
      <div className="mt-1 flex items-center gap-2 text-lg font-semibold">
        <Swatch color={PACE[pace].color} />
        {PACE[pace].label}
      </div>
      <div className="mt-1 text-xs tabular-nums text-muted-foreground">
        {run
          ? `${run.brews} brews in a row since ${formatClock(run.start)}`
          : `${recent === 0 ? "No brews" : recent === 1 ? "1 brew" : `${recent} brews`} in the last 10 minutes`}
      </div>
      <div className="text-xs tabular-nums text-muted-foreground">
        {usual === null
          ? "Mostly unused at this time of day"
          : `${fmt1.format(usual)} on average at this time of a ${data.workday ? "workday" : "weekend day"}`}
      </div>
    </>
  );
}
