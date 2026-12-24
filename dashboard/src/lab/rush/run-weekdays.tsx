import { useSuspenseQuery } from "@tanstack/react-query";
import { TipRow, useTip } from "@/components/common";
import { hourLabel } from "@/components/heatmap";
import { formatDate, localParts, weekdayOf } from "@/lib/time";
import { runsQuery, type RushRun } from "@/server/lab/rush";
import { packLanes } from "@/lib/rush";
import { clockRange, minutesLong, tipProps } from "./parts";
import { TimelineLink } from "@/components/timeline-link";

export const meta = {
  title: "When rushes happen",
  blurb: "Each dot is a rush: 5 or more brews in a row, finishing at most 2 minutes apart. It is placed at its first brew. A bigger dot has more brews.",
};

const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const LANE_PX = 19;

/** Minutes a dot spans on the narrowest screens, where dots would first overlap. */
const DOT_MINUTES = 28;

function diameter(brews: number): number {
  return Math.round(4.6 * Math.sqrt(brews));
}

function startMinute(run: RushRun): number {
  return localParts(run.start).secondOfDay / 60;
}

export function Variant() {
  const data = useSuspenseQuery(runsQuery()).data.runs;
  const tip = useTip();
  if (data.length === 0) return <p className="text-sm text-muted-foreground">No rush recorded yet.</p>;
  const lo = Math.floor(Math.min(...data.map(startMinute)) / 60);
  const hi = Math.floor(Math.max(...data.map(startMinute)) / 60) + 1;
  const hours = Array.from({ length: hi - lo }, (_, i) => lo + i);
  const perHour = hours.map((h) => data.filter((r) => Math.floor(startMinute(r) / 60) === h).length);
  const x = (minutes: number) => `${((minutes - lo * 60) / ((hi - lo) * 60)) * 100}%`;
  return (
    <div ref={tip.ref} className="relative">
      <div className="grid grid-cols-[auto_minmax(0,1fr)_auto] gap-x-3 text-xs tabular-nums">
        <span />
        <div className="relative h-5 text-muted-foreground" aria-hidden>
          {hours.map((h) => (
            <span key={h} className="absolute" style={{ left: x(h * 60) }}>
              {hourLabel(h)}
            </span>
          ))}
        </div>
        <span className="text-right text-muted-foreground">Rushes</span>
        {WEEKDAYS.map((name, weekday) => {
          const runs = data.filter((r) => weekdayOf(r.date) === weekday).sort((a, b) => startMinute(a) - startMinute(b));
          const lanes = packLanes(runs.map((r) => ({ from: startMinute(r) - DOT_MINUTES / 2, to: startMinute(r) + DOT_MINUTES / 2 })));
          const height = Math.max(1, ...lanes.map((l) => l + 1)) * LANE_PX + 6;
          return (
            <div key={name} className="contents">
              <span className="flex items-center border-t text-muted-foreground">{name}</span>
              <div className="relative border-t" style={{ height }}>
                {hours.map((h) => (
                  <span key={h} aria-hidden className="absolute inset-y-0 w-px bg-[var(--grid)]" style={{ left: x(h * 60) }} />
                ))}
                {runs.map((r, i) => (
                  <TimelineLink
                    key={r.start}
                    date={r.date}
                    className="group absolute flex -translate-x-1/2 items-center justify-center"
                    style={{ left: x(startMinute(r)), top: lanes[i]! * LANE_PX + 3, width: LANE_PX, height: LANE_PX }}
                    {...tipProps(
                      tip,
                      <>
                        <div className="mb-1 font-medium">{formatDate(r.date)}</div>
                        <TipRow label="Time" value={clockRange(r)} />
                        <TipRow label="Brews" value={r.brews} />
                        <TipRow label="Length" value={`${minutesLong(r)} min`} />
                      </>,
                      `${formatDate(r.date)}, ${clockRange(r)}: ${r.brews} brews`,
                    )}
                  >
                    <span
                      className="shrink-0 rounded-full bg-[var(--chart-1)] outline-offset-1 outline-foreground/60 group-hover:outline-2 group-focus-visible:outline-2"
                      style={{ width: diameter(r.brews), height: diameter(r.brews) }}
                    />
                  </TimelineLink>
                ))}
              </div>
              <span className="flex items-center justify-end border-t">{runs.length}</span>
            </div>
          );
        })}
        <span className="border-t pt-1.5 text-muted-foreground">Rushes</span>
        <div className="grid border-t pt-1.5" style={{ gridTemplateColumns: `repeat(${hours.length}, minmax(0, 1fr))` }}>
          {perHour.map((n, i) => (
            <span key={hours[i]} aria-label={`${hourLabel(hours[i]!)}: ${n} rushes`} className="text-center">
              {n}
            </span>
          ))}
        </div>
        <span className="border-t pt-1.5 text-right font-medium">{data.length}</span>
      </div>
      {tip.node}
    </div>
  );
}
