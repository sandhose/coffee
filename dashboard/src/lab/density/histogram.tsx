import { Swatch, TipRow } from "@/components/common";
import { SERIES, seriesColor } from "@/lib/products";
import { formatShortDate } from "@/lib/time";
import { binDay, type Bin, type DayEvents } from "./layout";
import { DayRow, DensityPanel, HourAxis, HourGrid, Legend, NowLine, ScrubRow, eventClock, secondClock, type Mark, type Plot } from "./shared";

export const meta = {
  title: "Stacked quarter hours",
  blurb: "Brews per 15 minutes, stacked by product. Every day of the week shares the scale printed on the left of the plot.",
};

const MINUTES = 15;
const MAX_LISTED = 8;

function BinTip({ bin, date }: { bin: Bin; date: string }) {
  return (
    <div className="space-y-0.5">
      <div className="font-medium">
        {formatShortDate(date)}, {secondClock(bin.from)}–{secondClock(bin.to)}
      </div>
      <TipRow label="Brews" value={bin.total} />
      {bin.brews.slice(0, MAX_LISTED).map((e, i) => (
        <div key={i} className="flex items-center gap-2">
          <Swatch color={seriesColor(e.code)} />
          <span className="tabular-nums">{eventClock(e)}</span>
          <span className="truncate">
            {e.name}
            {e.n > 1 && ` ×${e.n}`}
          </span>
        </div>
      ))}
      {bin.brews.length > MAX_LISTED && <div className="text-muted-foreground">and {bin.brews.length - MAX_LISTED} more</div>}
    </div>
  );
}

function BarsRow({ plot, day, bins, max }: { plot: Plot; day: DayEvents; bins: Bin[]; max: number }) {
  const { x, pxPerSecond } = plot;
  const height = plot.data.zoom === "day" ? 180 : 52;
  const unit = (height - 4) / max;
  const slot = MINUTES * 60 * pxPerSecond;
  const barWidth = slot - Math.min(2, slot * 0.25);
  const seam = unit >= 3 ? 1 : 0;
  const marks: Mark[] = bins
    .filter((b) => b.total > 0)
    .map((b) => ({
      x: x((b.from + b.to) / 2),
      y: height - (b.total * unit) / 2,
      w: barWidth,
      h: b.total * unit,
      text: `${b.total} between ${secondClock(b.from)} and ${secondClock(b.to)}`,
      content: () => <BinTip bin={b} date={day.date} />,
    }));
  const ticks = plot.data.zoom === "day" ? [max / 2, max] : [max];
  return (
    <DayRow plot={plot} day={day}>
      <ScrubRow id={day.date} label={`Brews per quarter hour on ${formatShortDate(day.date)}`} marks={marks} width={plot.plotWidth} height={height} scrub={plot.scrub} axis="x">
        <HourGrid plot={plot} height={height} />
        {ticks.map((t) => (
          <g key={t}>
            <line x1={x(plot.lo * 3600)} x2={x(plot.hi * 3600)} y1={height - t * unit} y2={height - t * unit} stroke="var(--grid)" />
            <text x={x(plot.lo * 3600) + 3} y={height - t * unit + 11} fontSize={11} fill="var(--muted-foreground)" className="tabular-nums">
              {t}
            </text>
          </g>
        ))}
        <NowLine plot={plot} day={day} height={height} />
        {bins.map((b) => {
          let below = 0;
          return SERIES.map((s) => {
            const n = b.counts[s.key];
            if (n === 0) return null;
            const y = height - (below + n) * unit;
            below += n;
            return <rect key={`${b.from}-${s.key}`} x={x(b.from) + (slot - barWidth) / 2} y={y} width={barWidth} height={n * unit - seam} fill={s.color} />;
          });
        })}
      </ScrubRow>
    </DayRow>
  );
}

export function Variant() {
  return (
    <DensityPanel legend={<Legend series />}>
      {(plot) => {
        const rows = plot.days.map((day) => ({ day, bins: binDay(day.brews, plot.lo, plot.hi, MINUTES) }));
        const busiest = Math.max(...rows.flatMap((r) => r.bins.map((b) => b.total)));
        const max = Math.max(4, busiest + (busiest % 2));
        return (
          <>
            <div className="space-y-1">
              {rows.map(({ day, bins }) => (
                <BarsRow key={day.date} plot={plot} day={day} bins={bins} max={max} />
              ))}
            </div>
            <HourAxis plot={plot} />
          </>
        );
      }}
    </DensityPanel>
  );
}
