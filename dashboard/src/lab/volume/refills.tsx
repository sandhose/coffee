import { useSuspenseQuery } from "@tanstack/react-query";
import { LegendItem } from "@/components/columns";
import { TipRow, fmt, fmt1, useTip } from "@/components/common";
import { TimelineLink } from "@/components/timeline-link";
import { Legend, tipProps } from "@/components/volume";
import { quantile } from "@/lib/stats";
import { formatClock, formatDate, formatShortDate, localParts } from "@/lib/time";
import { cn } from "@/lib/utils";
import { formatLitres, mlOf } from "@/lib/volume";
import { volumeTankQuery } from "@/server/lab/volume";
import type { Refill } from "./tank";

export const meta = {
  title: "Litres between water refills",
  blurb: "What was brewed from one water alert to the next, one dot per refill. It is less than what left the tank: rinses, care programmes and steam are not measured.",
};

const BIN_ML = 250;
const DOT_PX = 16;

const moment = (ts: number) => `${formatShortDate(localParts(ts).date)}, ${formatClock(ts)}`;

export function Variant() {
  const { data } = useSuspenseQuery(volumeTankQuery());
  const tip = useTip();
  const over = data.refills.filter((r) => r.to !== null);
  const plain = over.filter((r) => !r.care);
  const running = data.refills.at(-1);
  if (!plain.length || data.median === null) return <p className="text-sm text-muted-foreground">No two water alerts recorded yet.</p>;

  const volumes = plain.map(mlOf);
  const [q1, q3] = [quantile(volumes, 0.25)!, quantile(volumes, 0.75)!];
  const max = Math.ceil(Math.max(...over.map(mlOf), running ? mlOf(running) : 0) / 1000) * 1000;
  const x = (ml: number) => `${(ml / max) * 100}%`;
  const bins: Refill[][] = Array.from({ length: max / BIN_ML }, () => []);
  for (const r of over) bins[Math.min(bins.length - 1, Math.floor(mlOf(r) / BIN_ML))]!.push(r);
  const tallest = Math.max(...bins.map((b) => b.length));
  const ticks = Array.from({ length: max / 1000 + 1 }, (_, i) => i * 1000);

  return (
    <div ref={tip.ref} className="relative space-y-3">
      <div className="flex flex-wrap items-baseline gap-x-2">
        <span className="text-2xl font-semibold tabular-nums">{formatLitres(data.median, 2)}</span>
        <span className="text-sm tabular-nums text-muted-foreground">
          median of {fmt.format(plain.length)} refills since {formatDate(localParts(over[0]!.from).date)}, from {formatLitres(Math.min(...volumes))} to {formatLitres(Math.max(...volumes))}
        </span>
      </div>
      <div className="mx-2">
        <div className="relative border-b" style={{ height: tallest * DOT_PX + 12, borderColor: "var(--baseline)" }}>
          <span aria-hidden className="absolute inset-y-0 rounded-[3px] bg-muted" style={{ left: x(q1), width: x(q3 - q1) }} />
          <span aria-hidden className="absolute inset-y-0 w-0 -translate-x-1/2 border-l-2 border-foreground" style={{ left: x(data.median) }} />
          {bins.map((bin, i) => (
            <div key={i} className="absolute bottom-0.5 flex flex-col-reverse items-center" style={{ left: x(i * BIN_ML), width: x(BIN_ML) }}>
              {bin.map((r) => (
                <span
                  key={r.from}
                  tabIndex={0}
                  className="group flex items-center justify-center"
                  style={{ height: DOT_PX, width: DOT_PX }}
                  {...tipProps(tip, <RefillTip refill={r} />, `${formatLitres(mlOf(r), 2)} up to ${moment(r.to!)}`)}
                >
                  <span
                    className={cn("size-3 rounded-full border-2 ring-1 ring-card group-hover:outline group-hover:outline-2 group-hover:outline-foreground", r.care && "bg-card")}
                    style={{ borderColor: "var(--chart-1)", background: r.care ? undefined : "var(--chart-1)" }}
                  />
                </span>
              ))}
            </div>
          ))}
        </div>
        <div aria-hidden className="relative h-5 text-[11px] tabular-nums text-muted-foreground">
          {ticks.map((t) => (
            <span key={t} className="absolute top-1 -translate-x-1/2 whitespace-nowrap" style={{ left: x(t) }}>
              {t / 1000} L
            </span>
          ))}
        </div>
      </div>
      <Legend>
        <LegendItem mark={<span aria-hidden className="inline-block h-3 w-0 border-l-2 border-foreground" />}>Median</LegendItem>
        <LegendItem mark={<span aria-hidden className="inline-block h-2.5 w-3 rounded-[2px] border bg-muted" />}>Middle half</LegendItem>
        <LegendItem mark={<span aria-hidden className="inline-block size-3 rounded-full border-2" style={{ borderColor: "var(--chart-1)" }} />}>
          Care programme in between, left out of the median
        </LegendItem>
      </Legend>
      {running && (
        <p className="text-xs tabular-nums text-muted-foreground">
          Since the last water alert, on <TimelineLink className="underline-offset-2 hover:underline" date={localParts(running.from).date}>{moment(running.from)}</TimelineLink>:{" "}
          <span className="font-medium text-foreground">{formatLitres(mlOf(running), 2)}</span> in {fmt1.format(running.brews)} brews. The spread is too wide to say when the next one comes.
        </p>
      )}
      {tip.node}
    </div>
  );
}

function RefillTip({ refill }: { refill: Refill }) {
  return (
    <>
      <div className="mb-1 font-medium tabular-nums">{formatLitres(mlOf(refill), 2)}</div>
      <TipRow label="From" value={moment(refill.from)} />
      <TipRow label="To" value={moment(refill.to!)} />
      <TipRow label="Brews" value={fmt.format(refill.brews)} />
      {refill.estimated > 0 && <TipRow label="of which estimated" value={formatLitres(refill.estimated, 2)} />}
      {refill.care && <p className="mt-1 text-muted-foreground">A care programme used water too.</p>}
    </>
  );
}
