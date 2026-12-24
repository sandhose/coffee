import { formatShortDate } from "@/lib/time";
import { cn } from "@/lib/utils";
import { useTip } from "../../common";
import { HourAxis, LABEL_COL, StatusStrip } from "../axis";
import type { ViewProps } from "./contract";
import { SwarmTrack } from "./swarm-track";
import { DayLabel, weekDays } from "./week-days";

/** Diameters of the dots of a week, by `STEP_WIDTHS`. */
export const WEEK_DOTS = [6, 7, 7, 8, 8, 9];

export function SwarmView({ data, entries, hours, now, link }: ViewProps) {
  const tip = useTip();
  return (
    <div ref={tip.ref} className="relative">
      {weekDays(data, entries).map((day) => (
        <div key={day.date} className="flex items-stretch">
          <div className={cn(LABEL_COL, "flex flex-col justify-end pb-2")}>
            <DayLabel day={day} />
          </div>
          <div className="min-w-0 flex-1">
            <SwarmTrack
              {...hours}
              entries={day.entries}
              dots={WEEK_DOTS}
              minHeight={34}
              now={day.isToday ? now : null}
              tip={tip}
              link={link}
              withDate
              label={formatShortDate(day.date)}
              className="border-b border-[var(--baseline)]"
            />
            <StatusStrip segments={data.status} date={day.date} now={data.now} {...hours} tip={tip} className="mb-1 mt-px h-1.5" />
          </div>
        </div>
      ))}
      <HourAxis {...hours} />
      {tip.node}
    </div>
  );
}
