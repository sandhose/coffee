import { seriesColor } from "@/lib/products";
import { formatShortDate } from "@/lib/time";
import { cn } from "@/lib/utils";
import { useTip } from "../../common";
import { HourAxis, LABEL_COL, StatusStrip } from "../axis";
import { FreshPulse } from "../details";
import type { ChartLink } from "../link";
import { binByTime, pct, type Entry } from "../model";
import { Track, type Mark } from "../track";
import type { ViewProps } from "./contract";
import { DayLabel, weekDays } from "./week-days";

export const WEEK_BIN_MIN = 15;
const BIN_S = WEEK_BIN_MIN * 60;
const BLOCK_PX = 7;
const MIN_LEVELS = 4;

function Block({ e, link }: { e: Entry; link: ChartLink }) {
  const color = seriesColor(e.code);
  const active = link.active.has(e.id);
  return (
    <span data-entry={e.id} className="relative grid w-full shrink-0 place-items-center" style={{ height: BLOCK_PX }}>
      {link.fresh.has(e.id) && <FreshPulse className="rounded-[2px]" />}
      <span
        className={cn(
          "relative",
          e.care ? "size-[5px] rotate-45 bg-foreground" : "h-1.5 w-full rounded-[2px]",
          e.approx && !e.care && "border-[1.5px] bg-card",
          active && "outline-2 outline-foreground",
        )}
        style={e.care ? undefined : e.approx ? { borderColor: color } : { background: color }}
      />
    </span>
  );
}

export function StackedView({ data, entries, hours: { lo, hi }, now, link }: ViewProps) {
  const tip = useTip();
  const binPct = (BIN_S / ((hi - lo) * 3600)) * 100;
  return (
    <div ref={tip.ref} className="relative">
      {weekDays(data, entries).map((day) => {
        const { date } = day;
        const bins = binByTime(day.entries, BIN_S);
        const marks = bins.map((b): Mark => {
          const left = pct(b.from, lo, hi);
          const active = b.entries.some((e) => link.active.has(e.id));
          return {
            key: String(b.from),
            entries: b.entries,
            className: cn("bottom-0 flex -translate-x-1/2 flex-col-reverse items-center rounded-[2px]", active && "z-10"),
            style: { left: `${left + binPct / 2}%`, width: `min(12px, calc(${binPct}% - 1px))` },
            node: b.entries.map((e) => <Block key={e.id} e={e} link={link} />),
          };
        });
        return (
          <div key={date} className="flex items-stretch">
            <div className={cn(LABEL_COL, "flex flex-col justify-end pb-2")}>
              <DayLabel day={day} />
            </div>
            <div className="flex flex-1 flex-col">
              <div style={{ height: Math.max(MIN_LEVELS, ...bins.map((b) => b.entries.length)) * BLOCK_PX + 6 }}>
                <Track
                  marks={marks}
                  lo={lo}
                  hi={hi}
                  now={day.isToday ? now : null}
                  tip={tip}
                  link={link}
                  pick="column"
                  withDate
                  label={formatShortDate(date)}
                  className="h-full border-b border-[var(--baseline)]"
                />
              </div>
              <StatusStrip segments={data.status} date={date} now={data.now} lo={lo} hi={hi} tip={tip} className="mb-1 mt-px h-1.5" />
            </div>
          </div>
        );
      })}
      <HourAxis lo={lo} hi={hi} />
      {tip.node}
    </div>
  );
}
