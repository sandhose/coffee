import { seriesColor } from "@/lib/products";
import type { TimelineData } from "@/lib/types/timeline";
import { cn } from "@/lib/utils";
import { useTip } from "../common";
import { HourAxis, LABEL_COL, NowLine, StatusStrip, type Hours } from "./axis";
import { FreshPulse } from "./details";
import type { ChartLink } from "./link";
import { KINDS, pct, swarm, type Entry } from "./model";
import { Track, type Mark } from "./track";

/** Dots closer than this overlap at the usual page width. */
const CROWDED_S = 9 * 60;
const LEVEL_PX = 11;
const MAX_LEVELS = 5;
const LANE_PX = 32;

function Dot({ e, link }: { e: Entry; link: ChartLink }) {
  const color = seriesColor(e.code);
  return (
    <span className="relative size-2.5">
      {link.fresh.has(e.id) && <FreshPulse />}
      <span
        className={cn(
          "absolute inset-0 ring-2 transition-transform",
          e.care ? "rotate-45 bg-foreground" : "rounded-full",
          e.approx && !e.care && "border-2 bg-card",
          link.active.has(e.id) ? "z-10 scale-125 ring-foreground" : "ring-card",
        )}
        style={e.care ? undefined : e.approx ? { borderColor: color } : { background: color }}
      />
    </span>
  );
}

export function DayView({
  data,
  entries,
  hours: { lo, hi },
  now,
  link,
}: {
  data: TimelineData;
  entries: Entry[];
  hours: Hours;
  now: number | null;
  link: ChartLink;
}) {
  const tip = useTip();
  return (
    <div ref={tip.ref} className="relative">
      {KINDS.map(({ key, label }) => {
        const items = entries.filter((e) => e.kind === key);
        const { levels, count: depth } = swarm(items.map((e) => e.second), CROWDED_S, MAX_LEVELS);
        const marks = items.map((e, i): Mark => {
          const at = pct(e.second, lo, hi);
          return {
            key: e.id,
            at,
            entries: [e],
            className: cn(
              "grid size-4 -translate-x-1/2 -translate-y-1/2 place-items-center rounded-full",
              link.active.has(e.id) && "z-10",
            ),
            style: { left: `${at}%`, top: `calc(50% + ${(levels[i]! - (depth % 2 ? 0 : 0.5)) * LEVEL_PX}px)` },
            node: <Dot e={e} link={link} />,
          };
        });
        const count = items.reduce((a, e) => a + e.n, 0);
        return (
          <div key={key} className="flex items-center">
            <div className={cn(LABEL_COL, "flex justify-between gap-1 text-muted-foreground")}>
              <span className="truncate">{label}</span>
              <span className="tabular-nums">{count || ""}</span>
            </div>
            <div className="flex-1" style={{ height: Math.max(LANE_PX, depth * LEVEL_PX + 8) }}>
              <Track
                marks={marks}
                lo={lo}
                hi={hi}
                now={now}
                tip={tip}
                link={link}
                gather
                withDate={false}
                label={label}
                className="h-full border-b border-[var(--grid)]"
              />
            </div>
          </div>
        );
      })}
      <div className="flex items-center">
        <div className={cn(LABEL_COL, "pt-2 text-muted-foreground")}>Machine</div>
        <div className="relative flex-1 pt-2">
          {data.status.length ? (
            <StatusStrip segments={data.status} date={data.first} now={data.now} lo={lo} hi={hi} tip={tip} className="h-2.5" />
          ) : (
            <div className="text-xs text-muted-foreground">No status recorded for this day</div>
          )}
          {now !== null && <NowLine lo={lo} hi={hi} second={now} />}
        </div>
      </div>
      <HourAxis lo={lo} hi={hi} now={now} />
      {tip.node}
    </div>
  );
}
