import { useSuspenseQuery } from "@tanstack/react-query";
import { CartesianGrid, Line, LineChart, ReferenceLine, XAxis, YAxis } from "recharts";
import { TipRow, fmt } from "@/components/common";
import { formatMoment } from "@/components/machine/shared";
import { Legend } from "@/components/volume";
import { LegendItem } from "@/components/columns";
import { ChartContainer, ChartTooltip } from "@/components/ui/chart";
import { breakGaps, type MonitorSample } from "@/lib/machine/monitor";
import { addDays, daysBetween, formatClock, formatDayMonth, localParts, midnightUtc } from "@/lib/time";
import { monitorQuery, monitorSamplesQuery } from "@/server/lab/monitor";
import { formatHeap, formatRssi } from "./format";

export const meta = {
  title: "Free heap and Wi-Fi signal",
  blurb: "One sample an hour over the last 90 days, from the first heartbeat of the hour.",
};

const DAY_S = 86_400;

/** Midnights within the range, at most six; the ends of a range too short for two. */
function ticksOf(from: number, to: number): number[] {
  const first = addDays(localParts(from).date, 1);
  const days = daysBetween(first, localParts(to).date) + 1;
  if (days < 2) return [from, to];
  const step = Math.ceil(days / 6);
  return Array.from({ length: Math.ceil(days / step) }, (_, i) => midnightUtc(addDays(first, i * step)));
}

function Readings({
  label,
  axis,
  field,
  scale = 1,
  samples,
  starts,
  format,
  domain,
}: {
  label: string;
  /** Unit and direction of the axis, whose ticks are bare numbers. */
  axis: string;
  field: "heap" | "rssi";
  /** Units of the sample in one of the axis. */
  scale?: number;
  samples: MonitorSample[];
  starts: number[];
  format: (v: number) => string;
  domain: [number | "auto", number | "auto"];
}) {
  const from = samples[0]!.ts;
  const to = samples.at(-1)!.ts;
  const short = to - from < 2 * DAY_S;
  return (
    <figure>
      <figcaption className="mb-1 text-xs text-muted-foreground">
        {label}, {axis}
      </figcaption>
      <ChartContainer config={{}} className="aspect-auto h-[150px] w-full">
        <LineChart data={samples} margin={{ top: 8, right: 16, left: 0, bottom: 0 }}>
          <CartesianGrid vertical={false} stroke="var(--grid)" />
          {starts
            .filter((ts) => ts >= from && ts <= to)
            .map((ts) => (
              <ReferenceLine key={ts} x={ts} stroke="var(--muted-foreground)" strokeDasharray="3 3" />
            ))}
          <XAxis
            dataKey="ts"
            type="number"
            domain={[from, to]}
            ticks={ticksOf(from, to)}
            tickLine={false}
            axisLine={{ stroke: "var(--baseline)" }}
            tickMargin={6}
            tickFormatter={(ts: number) => (short ? formatClock(ts) : formatDayMonth(localParts(ts).date))}
          />
          <YAxis domain={domain} tickCount={4} tickLine={false} axisLine={false} width={32} tickFormatter={(v: number) => fmt.format(v).replace("-", "−")} />
          <ChartTooltip
            cursor={{ stroke: "var(--muted-foreground)" }}
            isAnimationActive={false}
            content={({ active, label: ts }) => {
              const s = active ? samples.find((q) => q.ts === ts) : undefined;
              return s && s[field] !== null ? (
                <div className="w-44 rounded-lg border bg-popover px-3 py-2 text-xs text-popover-foreground shadow-lg">
                  <div className="font-medium">{formatMoment(s.ts)}</div>
                  <TipRow label={label} value={format(s[field])} />
                </div>
              ) : null;
            }}
          />
          <Line
            dataKey={(s: MonitorSample) => (s[field] === null ? null : s[field] / scale)}
            type="linear"
            stroke="var(--chart-1)"
            strokeWidth={2}
            // A sample between two gaps has no line to be seen on.
            dot={({ key, cx, cy, index }) => {
              const alone = cy != null && !samples[index - 1]?.[field] && !samples[index + 1]?.[field];
              return alone ? <circle key={key} cx={cx} cy={cy} r={2} fill="var(--chart-1)" /> : <g key={key} />;
            }}
            activeDot={{ r: 4, strokeWidth: 2, stroke: "var(--card)" }}
            isAnimationActive={false}
          />
        </LineChart>
      </ChartContainer>
    </figure>
  );
}

export function Variant() {
  const { data } = useSuspenseQuery(monitorSamplesQuery());
  const { runs } = useSuspenseQuery(monitorQuery()).data;
  if (data.length < 2) return <p className="text-sm text-muted-foreground">There is nothing to draw before the second hourly sample.</p>;
  const samples = breakGaps(data);
  const starts = runs.flatMap((r) => r.started ?? []);
  return (
    <div className="space-y-3">
      <Readings label="Free heap" axis="KiB" field="heap" scale={1024} samples={samples} starts={starts} format={formatHeap} domain={[0, "auto"]} />
      <Readings label="Wi-Fi signal" axis="dBm; closer to 0 is stronger" field="rssi" samples={samples} starts={starts} format={formatRssi} domain={["auto", "auto"]} />
      <Legend>
        <LegendItem mark={<span aria-hidden className="inline-block h-3 border-l border-dashed border-muted-foreground" />}>The board started</LegendItem>
      </Legend>
      <p className="text-xs text-muted-foreground">
        The line breaks where hours have no sample: the board was offline, or so busy sending brews and alerts that it needed no
        heartbeat.
      </p>
    </div>
  );
}
