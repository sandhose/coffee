import { formatShortDate, localParts } from "@/lib/time";
import { swarm, type DayEvents } from "./layout";
import { BrewDot, BrewTip, DayRow, DensityPanel, HourAxis, HourGrid, Legend, NowLine, ScrubRow, eventText, type Mark, type Plot } from "./shared";

export const meta = {
  title: "Beeswarm",
  blurb: "One dot per brew at its exact time; dots that would overlap stack up, so a rush is as tall as it is busy.",
};

function dotSize({ data, plotWidth }: Plot): number {
  if (data.zoom === "day") return plotWidth > 700 ? 13 : plotWidth > 420 ? 10 : 8;
  return plotWidth > 700 ? 9 : plotWidth > 380 ? 7 : 6;
}

function SwarmRow({ plot, day }: { plot: Plot; day: DayEvents }) {
  const size = dotSize(plot);
  const events = [...day.brews, ...day.care].sort((a, b) => a.ts - b.ts);
  const xs = events.map((e) => plot.x(localParts(e.ts).secondOfDay));
  const ys = swarm(xs, size).map((level) => level * size);
  const minHeight = plot.data.zoom === "day" ? 96 : 26;
  const height = Math.max(minHeight, Math.ceil(Math.max(0, ...ys) + size + 6));
  const cy = (i: number) => height - 2 - size / 2 - ys[i]!;
  const marks: Mark[] = events.map((e, i) => ({
    x: xs[i]!,
    y: cy(i),
    w: size,
    h: size,
    text: eventText(e),
    content: () => <BrewTip e={e} />,
  }));
  return (
    <DayRow plot={plot} day={day}>
      <ScrubRow id={day.date} label={`Brews on ${formatShortDate(day.date)}`} marks={marks} width={plot.plotWidth} height={height} scrub={plot.scrub}>
        <HourGrid plot={plot} height={height} />
        <NowLine plot={plot} day={day} height={height} />
        {events.map((e, i) => (
          <BrewDot key={i} e={e} cx={xs[i]!} cy={cy(i)} size={size} />
        ))}
      </ScrubRow>
    </DayRow>
  );
}

export function Variant() {
  return (
    <DensityPanel legend={<Legend series approx care />}>
      {(plot) => (
        <>
          {plot.days.map((day) => (
            <SwarmRow key={day.date} plot={plot} day={day} />
          ))}
          <HourAxis plot={plot} />
        </>
      )}
    </DensityPanel>
  );
}
