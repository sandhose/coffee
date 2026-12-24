import { TipRow, useTip } from "@/components/common";
import { formatDate, formatShortDate } from "@/lib/time";
import { cn } from "@/lib/utils";
import { minuteLabel, raceLanes, type Pace, type PaceDay } from "./pace";
import { Basis, COLOR, PaceFrame, whole, type PaceProps } from "./view";

export const meta = {
  title: "Against recent days",
  blurb: "How many brews each day had by the same time (solid) and by its end (pale).",
};

export function Variant({ date }: PaceProps) {
  return (
    <PaceFrame date={date}>
      {({ data, pace, isToday, weekday }) => (
        <>
          <Race days={data.days} pace={pace} isToday={isToday} weekday={weekday} />
          <Basis pace={pace} weekday={weekday}>
            {!pace.done && "This day's pale bar is its likely total."}
          </Basis>
        </>
      )}
    </PaceFrame>
  );
}

interface Row {
  key: string;
  label: string;
  detail: string;
  tipTitle: string;
  count: number;
  total: number;
  estimate?: boolean;
  color: string;
}

function Race({ days, pace, isToday, weekday }: { days: PaceDay[]; pace: Pace; isToday: boolean; weekday: string }) {
  const tip = useTip();
  const at = minuteLabel(pace.minute);
  const rows: Row[] = [
    {
      key: "day",
      label: isToday ? "Today" : "This day",
      detail: formatShortDate(pace.date),
      tipTitle: formatDate(pace.date),
      count: pace.count,
      total: Math.round(pace.expected.mid),
      estimate: !pace.done,
      color: COLOR.day,
    },
    {
      key: "median",
      label: "Normal",
      detail: `median ${weekday}`,
      tipTitle: `Median ${weekday}`,
      count: Math.round(pace.usual.mid),
      total: Math.round(pace.usualTotal.mid),
      color: COLOR.usual,
    },
    ...raceLanes(days, pace).map((l) => ({
      key: l.key,
      label: isToday && l.key === "before" ? "Yesterday" : l.label,
      detail: formatShortDate(l.date),
      tipTitle: formatDate(l.date),
      count: l.count,
      total: l.total,
      color: "var(--chart-other)",
    })),
  ];
  const top = Math.max(1, ...rows.map((r) => r.total));
  return (
    <div ref={tip.ref} className="relative text-xs">
      <div className="mb-2 flex justify-between text-muted-foreground" aria-hidden>
        <span>{pace.done ? "Day total" : `By ${at}`}</span>
        {!pace.done && <span>Day total</span>}
      </div>
      <div className="space-y-1">
        {rows.map((r) => {
          const content = (
            <>
              <div className="mb-1 font-medium">{r.tipTitle}</div>
              {!pace.done && <TipRow label={`By ${at}`} value={`${r.count} brews`} />}
              <TipRow label={r.estimate ? "Likely total" : "Day total"} value={`${whole(r.total)} brews`} />
            </>
          );
          return (
            <button
              key={r.key}
              type="button"
              data-tip-mark
              aria-label={`${r.tipTitle}: ${r.count} brews by ${at}, ${r.estimate ? "likely " : ""}${r.total} in the day`}
              className="grid w-full cursor-default grid-cols-[6.25rem_1.5rem_minmax(0,1fr)_2rem] items-center gap-2 rounded-sm py-1 text-left tabular-nums outline-offset-1 hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring"
              onPointerEnter={(e) => tip.show(e.currentTarget, content)}
              onPointerLeave={(e) => e.pointerType === "mouse" && tip.hide()}
              onFocus={(e) => tip.show(e.currentTarget, content)}
              onBlur={tip.hide}
              onClick={(e) => tip.show(e.currentTarget, content)}
            >
              <span className="min-w-0 leading-tight">
                <span className={cn("block", r.key === "day" && "font-semibold")}>{r.label}</span>
                <span className="block truncate text-muted-foreground">{r.detail}</span>
              </span>
              <span className={cn("text-right text-sm", r.key === "day" && "font-semibold")}>{r.count}</span>
              <span className="relative h-4">
                <span
                  className="absolute inset-y-0 left-0 rounded-r-[4px]"
                  style={{ width: `${(r.total / top) * 100}%`, background: `color-mix(in oklab, ${r.color} 28%, var(--card))` }}
                />
                <span className="absolute inset-y-0 left-0 rounded-r-[4px]" style={{ width: `${(r.count / top) * 100}%`, background: r.color }} />
              </span>
              <span className="text-right text-muted-foreground">{pace.done ? "" : `${r.estimate ? "~" : ""}${r.total}`}</span>
            </button>
          );
        })}
      </div>
      {tip.node}
    </div>
  );
}
