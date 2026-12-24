import { TipRow, fmt1 } from "@/components/common";
import { formatShortDate, localParts } from "@/lib/time";
import { rateAt, type DayEvents } from "./layout";
import { BrewTip, DayRow, DensityPanel, HourAxis, HourGrid, NowLine, ScrubRow, eventText, secondClock, type Mark, type Plot } from "./shared";

export const meta = {
  title: "Ridgeline",
  blurb:
    "Brew rate over the day: each brew is spread over about 25 minutes, so the curve is an estimate. The ticks under it are the brews themselves. Every day shares one scale.",
};

const BANDWIDTH_S = 600;
const STEP_S = 300;

interface Ridge {
  day: DayEvents;
  points: { second: number; n: number }[];
  curve: { second: number; rate: number }[];
  peak: { second: number; rate: number };
}

function ridgeOf(day: DayEvents, plot: Plot): Ridge {
  const points = day.brews.map((e) => ({ second: localParts(e.ts).secondOfDay, n: e.n }));
  const curve = [];
  for (let second = plot.lo * 3600; second <= plot.hi * 3600; second += STEP_S) curve.push({ second, rate: rateAt(points, second, BANDWIDTH_S) });
  return { day, points, curve, peak: curve.reduce((a, b) => (b.rate > a.rate ? b : a)) };
}

const RUG = 6;

function RidgeRow({ plot, ridge, max }: { plot: Plot; ridge: Ridge; max: number }) {
  const { day, points, curve } = ridge;
  const week = plot.data.zoom === "week";
  const height = week ? 46 : 190;
  const peakHeight = week ? 60 : 160;
  const base = height - RUG - 2;
  const { x } = plot;
  const y = (rate: number) => base - (rate / max) * peakHeight;
  const line = curve.map((c) => `${x(c.second).toFixed(1)},${y(c.rate).toFixed(1)}`).join(" L");
  const marks: Mark[] = day.brews.map((e, i) => {
    const second = points[i]!.second;
    const rate = rateAt(points, second, BANDWIDTH_S);
    return {
      x: x(second),
      y: y(rate),
      w: 6,
      h: 6,
      text: eventText(e),
      content: () => (
        <BrewTip e={e}>
          <TipRow label="Rate around then" value={`${fmt1.format(rate)} brews/h`} />
        </BrewTip>
      ),
    };
  });
  return (
    <DayRow plot={plot} day={day}>
      <ScrubRow id={day.date} label={`Brew rate on ${formatShortDate(day.date)}`} marks={marks} width={plot.plotWidth} height={height} scrub={plot.scrub} axis="x">
        {!week && <HourGrid plot={plot} height={base} />}
        <path d={`M${x(curve[0]!.second)},${base} L${line} L${x(curve[curve.length - 1]!.second)},${base} Z`} fill="var(--card)" />
        <path d={`M${x(curve[0]!.second)},${base} L${line} L${x(curve[curve.length - 1]!.second)},${base} Z`} fill="var(--seq-4)" fillOpacity={0.3} />
        <path d={`M${line}`} fill="none" stroke="var(--seq-4)" strokeWidth={1.5} strokeLinejoin="round" />
        <line x1={x(plot.lo * 3600)} x2={x(plot.hi * 3600)} y1={base} y2={base} stroke="var(--baseline)" />
        {points.map((p, i) => (
          <line key={i} x1={x(p.second)} x2={x(p.second)} y1={base + 2} y2={base + 2 + RUG} stroke="var(--foreground)" opacity={0.55} />
        ))}
        <NowLine plot={plot} day={day} height={height} />
      </ScrubRow>
    </DayRow>
  );
}

export function Variant() {
  return (
    <DensityPanel>
      {(plot) => {
        const ridges = plot.days.map((day) => ridgeOf(day, plot));
        const top = ridges.reduce((a, b) => (b.peak.rate > a.peak.rate ? b : a));
        const max = top.peak.rate;
        return (
          <div>
            <p className={`text-xs text-muted-foreground ${plot.data.zoom === "week" ? "pb-7" : "pb-2"}`}>
              {max > 0
                ? `Highest peak: ${Math.round(max)} brews/h, ${formatShortDate(top.day.date)} around ${secondClock(top.peak.second)}.`
                : "No brews in this period."}
            </p>
            {ridges.map((ridge) => (
              <RidgeRow key={ridge.day.date} plot={plot} ridge={ridge} max={max || 1} />
            ))}
            <HourAxis plot={plot} />
          </div>
        );
      }}
    </DensityPanel>
  );
}
