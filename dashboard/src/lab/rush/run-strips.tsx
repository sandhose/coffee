import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Swatch, useTip } from "@/components/common";
import { SERIES, codeName, seriesColor } from "@/lib/products";
import { formatClock, formatShortDate } from "@/lib/time";
import { runsQuery, type RushRun } from "@/server/lab/rush";
import { packLanes, type Brew } from "./core";
import { BrewTip, Choice, TimelineLink, tipProps } from "./parts";

export const meta = {
  title: "Anatomy of a rush",
  blurb: "Six rushes brew by brew, on the same scale of minutes since the first brew.",
};

const ROWS = 6;
const LANE_PX = 12;

function startOf(b: Brew): number {
  return b.ts - (b.durationS ?? 0);
}

export function Variant() {
  const { data } = useSuspenseQuery(runsQuery());
  const [order, setOrder] = useState<"longest" | "latest">("longest");
  const tip = useTip();
  const runs = [...data].sort((a, b) => (order === "longest" ? b.brews - a.brews : 0) || b.start - a.start).slice(0, ROWS);
  if (runs.length === 0) return <p className="text-sm text-muted-foreground">No rush recorded yet.</p>;
  const minutes = Math.max(5, ...data.map((r) => Math.ceil((r.end - startOf(r.rows[0]!)) / 60)));
  const step = minutes > 10 ? 5 : 1;
  const ticks = Array.from({ length: Math.floor(minutes / step) + 1 }, (_, i) => i * step);
  return (
    <div ref={tip.ref} className="relative">
      <Choice
        label="Which rushes"
        value={order}
        options={[
          { key: "longest", label: "Longest" },
          { key: "latest", label: "Latest" },
        ]}
        onChange={setOrder}
      />
      <div className="mt-3 grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 text-sm tabular-nums">
        {runs.map((run) => (
          <Strip key={run.start} run={run} minutes={minutes} ticks={ticks} tip={tip} />
        ))}
        <span />
        <div className="relative mx-2 h-5 text-xs text-muted-foreground" aria-hidden>
          {ticks.map((t) => (
            <span key={t} className="absolute top-1 -translate-x-1/2" style={{ left: `${(t / minutes) * 100}%` }}>
              {t}
            </span>
          ))}
        </div>
        <span className="pt-1 text-right text-xs text-muted-foreground">min</span>
      </div>
      <div className="mt-3 flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
        {SERIES.map((s) => (
          <span key={s.key} className="flex items-center gap-1.5">
            <Swatch color={s.color} /> {s.label}
          </span>
        ))}
      </div>
      <p className="mt-2 text-xs text-muted-foreground">
        A bar covers the time spent brewing, known since 7 December 2026. A dot is a brew known only to the minute it finished.
      </p>
      {tip.node}
    </div>
  );
}

function Strip({ run, minutes, ticks, tip }: { run: RushRun; minutes: number; ticks: number[]; tip: ReturnType<typeof useTip> }) {
  const t0 = startOf(run.rows[0]!);
  const x = (ts: number) => ((ts - t0) / 60 / minutes) * 100;
  const lanes = packLanes(run.rows.map((b) => (b.durationS === null ? { from: b.ts, to: b.ts + 1 } : { from: b.ts, to: b.ts })));
  const stacked = (b: Brew) => run.rows.filter((o) => o.durationS === null && o.ts === b.ts).length;
  const height = Math.max(40, (Math.max(...lanes) + 1) * LANE_PX + 6);
  return (
    <>
      <TimelineLink date={run.date} className="leading-tight underline-offset-2 hover:underline">
        {formatShortDate(run.date)}
        <span className="block text-xs text-muted-foreground">{formatClock(run.start)}</span>
      </TimelineLink>
      <div className="relative mx-2 border-b" style={{ height }}>
        {ticks.map((t) => (
          <span key={t} aria-hidden className="absolute inset-y-0 w-px bg-[var(--grid)]" style={{ left: `${(t / minutes) * 100}%` }} />
        ))}
        {run.rows.map((b, i) => {
          const props = tipProps(tip, <BrewTip brew={b} />, `${codeName(b.code)}, ${formatClock(b.ts, b.exact)}`);
          const color = seriesColor(b.code);
          if (b.durationS === null) {
            return (
              <span
                key={i}
                role="img"
                tabIndex={0}
                className="absolute size-2.5 -translate-x-1/2 rounded-full ring-2 ring-card"
                style={{ left: `${x(b.ts)}%`, top: height / 2 - 5 + (lanes[i]! - (stacked(b) - 1) / 2) * LANE_PX, background: color }}
                {...props}
              />
            );
          }
          return (
            <span
              key={i}
              role="img"
              tabIndex={0}
              className="absolute top-1/2 h-4 min-w-[3px] -translate-y-1/2 rounded-[3px] border-r-2 border-card bg-clip-padding"
              style={{ left: `${x(startOf(b))}%`, width: `${x(b.ts) - x(startOf(b))}%`, backgroundColor: color }}
              {...props}
            />
          );
        })}
      </div>
      <span className="text-right font-medium">{run.brews}</span>
    </>
  );
}
