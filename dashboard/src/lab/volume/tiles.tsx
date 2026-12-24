import { useSuspenseQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { LegendItem } from "@/components/columns";
import { Swatch, TipRow, fmt, useTip } from "@/components/common";
import { percentChange } from "@/components/overview/format";
import { Scrub } from "@/components/overview/scrub";
import { ESTIMATED, Legend, percent, tipProps } from "@/components/volume";
import { PER_WORKDAY_WEEKS } from "@/lib/periods";
import { formatClock, formatDayMonth, formatShortDate, weekdayOf } from "@/lib/time";
import type { SparkPoint } from "@/lib/types/overview";
import { cn } from "@/lib/utils";
import { formatLitres, mlOf } from "@/lib/volume";
import { volumeNowQuery, type PeriodVolume, type VolumeNow } from "@/server/lab/volume";

export const meta = {
  title: "Litres poured",
  blurb: "Everything that came out of the machine, hot water included. Each period is compared with the same point of an earlier one.",
};

const WEEKDAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

const range = (p: SparkPoint) => `${formatDayMonth(p.first)} – ${formatDayMonth(p.last)}`;

export function Variant() {
  const { data } = useSuspenseQuery(volumeNowQuery());
  const tip = useTip();
  const clock = formatClock(data.now);
  const weekday = WEEKDAYS[weekdayOf(data.today)]!;
  const { today, week, month } = data.periods;
  const until = month.reference?.until;
  return (
    <div ref={tip.ref} className="relative grid grid-cols-2 gap-2">
      <PeriodTile label="Today" stat={today} tip={tip} against={`on a usual ${weekday} by ${clock}`} describe={(p) => formatShortDate(p.first)} trend="per day over the last 14 days" />
      <PeriodTile label="This week" stat={week} tip={tip} against={`last week by ${weekday.slice(0, 3)} ${clock}`} describe={range} trend="per week over the last 12 weeks" />
      <PeriodTile label="This month" stat={month} tip={tip} against={`last month by ${until ? formatDayMonth(until) : ""} ${clock}`} describe={range} trend="per month" />
      <Tile label="Per workday">
        {data.perWorkday ? (
          <>
            <Figure>{formatLitres(data.perWorkday.mean)}</Figure>
            <Note>
              average of the {data.perWorkday.days} complete days, Monday to Friday, in the last {PER_WORKDAY_WEEKS} weeks
            </Note>
          </>
        ) : (
          <Note>No complete workday yet</Note>
        )}
      </Tile>
      <AllTime data={data} tip={tip} />
      {tip.node}
    </div>
  );
}

function Tile({ label, className, children }: { label: string; className?: string; children: ReactNode }) {
  return (
    <div className={cn("flex min-w-0 flex-col gap-1 rounded-lg border p-3", className)}>
      <div className="text-xs text-muted-foreground">{label}</div>
      {children}
    </div>
  );
}

const Figure = ({ children }: { children: ReactNode }) => <div className="text-2xl font-semibold tabular-nums">{children}</div>;
const Note = ({ children }: { children: ReactNode }) => <div className="text-xs tabular-nums text-muted-foreground">{children}</div>;

function signedLitres(ml: number): string {
  const rounded = Math.round(ml / 100) * 100;
  return `${rounded > 0 ? "+" : rounded < 0 ? "−" : "±"}${formatLitres(Math.abs(rounded))}`;
}

function PeriodTile({
  label,
  stat,
  tip,
  against,
  describe,
  trend,
}: {
  label: string;
  stat: PeriodVolume;
  tip: ReturnType<typeof useTip>;
  /** Completes "4.2 L …" with what the reference is. */
  against: string;
  describe: (p: SparkPoint) => string;
  trend: string;
}) {
  const { count, estimated, reference, spark } = stat;
  const max = Math.max(1, ...spark.map((p) => p.count));
  const change = reference && percentChange(count, reference.count);
  return (
    <Tile label={label}>
      <div className="flex flex-wrap items-end justify-between gap-x-3 gap-y-1">
        <Figure>{formatLitres(count)}</Figure>
        <Scrub
          positions={spark.map((_, i) => (i + 0.5) / spark.length)}
          label={`Litres ${trend}: ${spark.map((p) => formatLitres(p.count)).join(", ")}`}
          tip={tip}
          className="h-8 w-full sm:w-24"
          describe={(i) => <TipRow label={describe(spark[i]!)} value={`${formatLitres(spark[i]!.count, 2)}${i === spark.length - 1 ? " so far" : ""}`} />}
        >
          {(active) => (
            <div className="flex h-full items-end gap-[2px] border-b border-[var(--baseline)]">
              {spark.map((p, i) => (
                <div
                  key={p.first}
                  className={cn("min-w-0 flex-1 rounded-t-[2px]", active !== null && active !== i && "opacity-50")}
                  style={{
                    height: p.count === 0 ? 0 : `max(1px, ${(p.count / max) * 100}%)`,
                    background: i === spark.length - 1 ? "var(--chart-1)" : "var(--chart-other)",
                  }}
                />
              ))}
            </div>
          )}
        </Scrub>
      </div>
      <Note>
        {reference ? (
          <span
            tabIndex={0}
            {...tipProps(
              tip,
              <>
                <TipRow label="So far" value={formatLitres(count, 2)} />
                {estimated > 0 && <TipRow label="of which estimated" value={formatLitres(estimated, 2)} />}
                <TipRow label={reference.until ? "Compared with" : `Usual, median of ${reference.periods}`} value={formatLitres(reference.count, 2)} />
                {change && <TipRow label="Change" value={change} />}
              </>,
              `${formatLitres(count, 2)} so far, ${formatLitres(reference.count, 2)} ${against}`,
            )}
          >
            <span className="font-medium text-foreground">{signedLitres(count - reference.count)}</span> vs {formatLitres(reference.count)} {against}
          </span>
        ) : (
          "nothing to compare with yet"
        )}
      </Note>
    </Tile>
  );
}

function AllTime({ data: { allTime, refillMedian }, tip }: { data: VolumeNow; tip: ReturnType<typeof useTip> }) {
  const total = mlOf(allTime);
  return (
    <Tile label={`All time${allTime.firstDate ? `, since ${formatDayMonth(allTime.firstDate)} ${allTime.firstDate.slice(0, 4)}` : ""}`} className="col-span-2">
      <Figure>≈ {formatLitres(total, 0)}</Figure>
      <div
        role="img"
        tabIndex={0}
        className="flex h-3 gap-[2px]"
        {...tipProps(
          tip,
          <>
            <TipRow label="Recorded" value={formatLitres(allTime.recorded)} />
            <TipRow label="Estimated" value={formatLitres(allTime.estimated)} />
            <TipRow label="Share estimated" value={percent(allTime.estimated / total)} />
          </>,
          `${formatLitres(allTime.recorded)} recorded, ${formatLitres(allTime.estimated)} estimated`,
        )}
      >
        <span className="rounded-l-[3px]" style={{ flex: allTime.recorded, background: "var(--chart-1)" }} />
        <span className="rounded-r-[3px]" style={{ flex: allTime.estimated, background: ESTIMATED }} />
      </div>
      <Legend>
        <LegendItem mark={<Swatch color="var(--chart-1)" shape="bar" />}>{formatLitres(allTime.recorded, 0)} recorded</LegendItem>
        <LegendItem mark={<Swatch color={ESTIMATED} shape="bar" />}>
          {formatLitres(allTime.estimated, 0)} estimated, for {fmt.format(allTime.unknown)} of {fmt.format(allTime.brews)} brews
        </LegendItem>
      </Legend>
      <Note>
        {formatLitres(allTime.hotWater, 0)} of it was hot water.
        {refillMedian !== null &&
          ` At the median of ${formatLitres(refillMedian, 2)} brewed between two refills of the water tank, the total is about ${fmt.format(Math.round(total / refillMedian))} refills.`}
      </Note>
    </Tile>
  );
}
