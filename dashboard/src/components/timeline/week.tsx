import { seriesColor } from "@/lib/products";
import { addDays, formatShortDate, localParts } from "@/lib/time";
import type { TimelineData } from "@/lib/types/timeline";
import { cn } from "@/lib/utils";
import { PlainLink, useTip } from "../common";
import { HourAxis, LABEL_COL, StatusStrip, type Hours } from "./axis";
import { FreshPulse } from "./details";
import type { ChartLink } from "./link";
import { binByTime, pct, type Entry } from "./model";
import { Track, type Mark } from "./track";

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

export function WeekView({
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
  const today = localParts(data.now).date;
  const days = Array.from({ length: 7 }, (_, i) => {
    const date = addDays(data.first, i);
    const items = entries.filter((e) => e.date === date);
    return { date, brews: items.reduce((a, e) => a + (e.care ? 0 : e.n), 0), bins: binByTime(items, BIN_S) };
  });
  const binPct = (BIN_S / ((hi - lo) * 3600)) * 100;
  return (
    <div ref={tip.ref} className="relative">
      {days.map(({ date, brews, bins }) => {
        const marks = bins.map((b): Mark => {
          const left = pct(b.from, lo, hi);
          const active = b.entries.some((e) => link.active.has(e.id));
          return {
            key: String(b.from),
            at: left + binPct / 2,
            entries: b.entries,
            className: cn("bottom-0 flex -translate-x-1/2 flex-col-reverse items-center rounded-[2px]", active && "z-10"),
            style: { left: `${left + binPct / 2}%`, width: `min(12px, calc(${binPct}% - 1px))` },
            node: b.entries.map((e) => <Block key={e.id} e={e} link={link} />),
          };
        });
        return (
          <div key={date} className="flex items-stretch">
            <div className={cn(LABEL_COL, "flex items-end justify-between gap-1 pb-2")}>
              <PlainLink
                update={{ zoom: undefined, date: date === today ? undefined : date, page: undefined }}
                className={cn(
                  "truncate text-muted-foreground underline-offset-2 hover:text-foreground hover:underline",
                  date === today && "font-medium text-foreground",
                )}
              >
                {formatShortDate(date)}
              </PlainLink>
              <span className="tabular-nums text-muted-foreground">{date > today ? "" : brews}</span>
            </div>
            <div className="flex flex-1 flex-col">
              <div style={{ height: Math.max(MIN_LEVELS, ...bins.map((b) => b.entries.length)) * BLOCK_PX + 6 }}>
                <Track
                  marks={marks}
                  lo={lo}
                  hi={hi}
                  now={date === today ? now : null}
                  tip={tip}
                  link={link}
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
