import { seriesColor } from "@/lib/products";
import { formatShortDate, formatWeekdayDay, localParts } from "@/lib/time";
import { hourSlice, type DayEvents } from "./layout";
import { BrewTip, DensityPanel, Legend, ScrubRow, eventText, type Mark, type Plot } from "./shared";

export const meta = {
  title: "Hour by hour",
  blurb:
    "Like a week calendar: a line per clock hour, minutes running left to right, one tick per brew. Ticks are as wide as the brew lasted where that is known (since 7 December). Lower ticks have an approximate time.",
};

const HOUR_W = 24;
const TOTAL_W = 28;
const MIN_TICK = 1.5;

/** One day as a stack of hour lines. */
function HourLines({ plot, day, width, line }: { plot: Plot; day: DayEvents; width: number; line: number }) {
  const { lo, hi, data } = plot;
  const height = (hi - lo) * line;
  const inner = width - 4;
  const ticks = [...day.brews, ...day.care]
    .sort((a, b) => a.ts - b.ts)
    .map((e) => {
      const slice = hourSlice(localParts(e.ts).secondOfDay, e.care ? null : e.durationS);
      const w = Math.max(MIN_TICK, ((slice.to - slice.from) / 3600) * inner);
      return { e, w, x: Math.max(0, (slice.to / 3600) * inner - w), y: (slice.hour - lo) * line };
    });
  const marks: Mark[] = ticks.map(({ e, w, x, y }) => ({
    x: x + w / 2,
    y: y + line / 2,
    w,
    h: line - 4,
    text: eventText(e),
    content: () => <BrewTip e={e} />,
  }));
  const isToday = data.now >= day.start && data.now < day.end;
  const now = localParts(data.now);
  const nowX = ((now.minute * 60 + now.second) / 3600) * inner;
  const minutes = data.zoom === "day" ? [15, 30, 45] : [30];
  return (
    <ScrubRow id={day.date} label={`Brews on ${formatShortDate(day.date)}`} marks={marks} width={width} height={height} scrub={plot.scrub}>
      {Array.from({ length: hi - lo }, (_, i) => (
        <rect key={i} x={0} y={i * line + 1} width={inner} height={line - 2} fill="var(--secondary)" />
      ))}
      {minutes.map((m) => (
        <line key={m} x1={(m / 60) * inner} x2={(m / 60) * inner} y1={0} y2={height} stroke="var(--card)" />
      ))}
      {ticks.map(({ e, w, x, y }, i) => (
        <rect
          key={i}
          x={x}
          y={y + (e.approx ? line / 2 : 1)}
          width={w}
          height={e.approx ? line / 2 - 1 : line - 2}
          fill={e.care ? "var(--foreground)" : seriesColor(e.code)}
        />
      ))}
      {isToday && <line x1={nowX} x2={nowX} y1={(now.hour - lo) * line - 1} y2={(now.hour - lo + 1) * line + 1} stroke="var(--foreground)" />}
    </ScrubRow>
  );
}

export function Variant() {
  return (
    <DensityPanel
      legend={
        <Legend series>
          <span className="flex items-center gap-1.5">
            <span className="h-2.5 w-0.5 bg-foreground" /> Care
          </span>
        </Legend>
      }
    >
      {(plot) => {
        const { days, lo, hi, width, data, openDay } = plot;
        const week = data.zoom === "week";
        const line = week ? 16 : 22;
        const dayWidth = Math.max(20, (width - HOUR_W - TOTAL_W) / days.length);
        const today = localParts(data.now).date;
        const hourTotals = Array.from({ length: hi - lo }, (_, i) =>
          days.reduce((sum, d) => sum + d.brews.reduce((s, e) => s + (localParts(e.ts).hour === lo + i ? e.n : 0), 0), 0),
        );
        return (
          <div className="text-[11px] tabular-nums text-muted-foreground">
            <div className="flex h-5" style={{ paddingLeft: HOUR_W }}>
              {week
                ? days.map((d) => (
                    <button
                      key={d.date}
                      type="button"
                      disabled={d.date > today}
                      onClick={() => openDay(d.date)}
                      title={`Show ${formatShortDate(d.date)}`}
                      className={`whitespace-nowrap text-left enabled:hover:underline ${d.date === today ? "font-medium text-foreground" : ""}`}
                      style={{ width: dayWidth }}
                    >
                      {dayWidth < 44 ? formatWeekdayDay(d.date).slice(0, 3) : formatWeekdayDay(d.date)}
                    </button>
                  ))
                : ["00", "15", "30", "45"].map((m) => (
                    <span key={m} style={{ width: (dayWidth - 4) / 4 }}>
                      :{m}
                    </span>
                  ))}
            </div>
            <div className="flex">
              <div style={{ width: HOUR_W }}>
                {hourTotals.map((_, i) => (
                  <div key={i} style={{ height: line, lineHeight: `${line}px` }}>
                    {String(lo + i).padStart(2, "0")}
                  </div>
                ))}
              </div>
              {days.map((d) => (
                <HourLines key={d.date} plot={plot} day={d} width={dayWidth} line={line} />
              ))}
              <div className="text-right" style={{ width: TOTAL_W }}>
                {hourTotals.map((n, i) => (
                  <div key={i} style={{ height: line, lineHeight: `${line}px` }}>
                    {n || ""}
                  </div>
                ))}
              </div>
            </div>
            {week && (
              <div className="flex pt-1" style={{ paddingLeft: HOUR_W }}>
                {days.map((d) => (
                  <span key={d.date} style={{ width: dayWidth }}>
                    {d.date > today ? "" : d.total}
                  </span>
                ))}
              </div>
            )}
          </div>
        );
      }}
    </DensityPanel>
  );
}
