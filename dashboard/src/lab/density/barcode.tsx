import { seriesColor } from "@/lib/products";
import { formatShortDate } from "@/lib/time";
import { daySecond, type DayEvents } from "./layout";
import { clip, spansOf, type MachineSpan } from "@/lib/machine/spans";
import { BrewTip, DayRow, DensityPanel, HourAxis, Legend, LegendItem, NowLine, ScrubRow, eventText, type Mark, type Plot } from "./shared";

export const meta = {
  title: "Barcode",
  blurb:
    "One tick per brew, as wide as the brew lasted once that is more than a hairline. Shaded: machine off (known since 6 December). Half-height ticks have an approximate time.",
};

const MIN_TICK = 1.5;

function StripRow({ plot, day, spans }: { plot: Plot; day: DayEvents; spans: MachineSpan[] }) {
  const { data, x, pxPerSecond } = plot;
  const height = data.zoom === "day" ? 88 : 30;
  const off = spans.filter((s) => s.state === "off");
  const left = x(plot.lo * 3600);
  const right = x(plot.hi * 3600);
  const ticks = [...day.brews, ...day.care]
    .sort((a, b) => a.ts - b.ts)
    .map((e) => {
      const width = Math.max(MIN_TICK, (e.care ? 0 : (e.durationS ?? 0)) * pxPerSecond);
      return { e, width, end: x(daySecond(e.ts, day)) };
    });
  const marks: Mark[] = ticks.map(({ e, width, end }) => ({
    x: end - width / 2,
    y: height / 2,
    w: width,
    h: height - 6,
    text: eventText(e),
    content: () => <BrewTip e={e} />,
  }));
  return (
    <DayRow plot={plot} day={day}>
      <ScrubRow id={day.date} label={`Brews on ${formatShortDate(day.date)}`} marks={marks} width={plot.plotWidth} height={height} scrub={plot.scrub} axis="x">
        <rect x={left} y={2} width={right - left} height={height - 4} fill="none" stroke="var(--grid)" />
        {off.map((s) => {
          const a = Math.max(left, x(daySecond(s.from, day)));
          const b = Math.min(right, x(daySecond(s.to, day)));
          return b > a && <rect key={s.from} x={a} y={2} width={b - a} height={height - 4} fill="var(--grid)" />;
        })}
        {ticks.map(({ e, width, end }, i) => (
          <rect
            key={i}
            x={end - width}
            y={e.approx ? height / 2 : 2}
            width={width}
            height={e.approx ? height / 2 - 2 : height - 4}
            fill={e.care ? "var(--foreground)" : seriesColor(e.code)}
          />
        ))}
        <NowLine plot={plot} day={day} height={height} />
      </ScrubRow>
    </DayRow>
  );
}

export function Variant() {
  return (
    <DensityPanel
      legend={
        <Legend>
          <LegendItem label="Care">
            <span className="h-2.5 w-0.5 bg-foreground" />
          </LegendItem>
          <LegendItem label="Machine off">
            <span className="h-2.5 w-3 bg-[var(--grid)]" />
          </LegendItem>
        </Legend>
      }
    >
      {(plot) => {
        const spans = spansOf(plot.data.status);
        return (
          <>
            {plot.days.map((day) => (
              <StripRow key={day.date} plot={plot} day={day} spans={clip(spans, day.start, day.end)} />
            ))}
            <HourAxis plot={plot} />
          </>
        );
      }}
    </DensityPanel>
  );
}
