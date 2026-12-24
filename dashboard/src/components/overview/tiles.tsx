import { useQuery } from "@tanstack/react-query";
import { contactQuery } from "@/queries/contact";
import { PER_WORKDAY_WEEKS } from "@/lib/periods";
import { seriesColor } from "@/lib/products";
import { formatClock, formatDayMonth, formatRelative, formatShortDate, weekdayOf } from "@/lib/time";
import type { Overview, PeriodPour, PeriodStat, SparkPoint } from "@/lib/types/overview";
import { useNow } from "@/lib/use-now";
import { cn } from "@/lib/utils";
import { formatAmount, formatLitres, mlOf } from "@/lib/volume";
import { Swatch, TipRow, fmt, fmt1, useTip } from "../common";
import { formatWhen, percentChange, signed, signedLitres } from "./format";
import { readMachine } from "./machine-state";
import { QueueTile } from "./queue";
import { Scrub } from "./scrub";
import { SectionLink } from "../section-nav";
import { Tile } from "./tile";

type TipApi = ReturnType<typeof useTip>;

const WEEKDAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

export function TileGrid({ overview }: { overview: Overview }) {
  const tip = useTip();
  const clock = formatClock(overview.now);
  const weekday = WEEKDAYS[weekdayOf(overview.today)]!;
  return (
    <div ref={tip.ref} className="relative space-y-3">
      <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
        <PeriodTile
          label="Today"
          stat={overview.periods.today}
          pour={overview.pours.today}
          tip={tip}
          against={`on a usual ${weekday} by ${clock}`}
          method={(periods) => `Median of the last ${periods} ${weekday}s without missing brews, each up to ${clock}.`}
          sparkLabel="Brews per day over the last 14 days"
          describe={(p) => formatShortDate(p.first)}
        />
        <PeriodTile
          label="This week"
          stat={overview.periods.week}
          pour={overview.pours.week}
          tip={tip}
          against={`last week by ${weekday.slice(0, 3)} ${clock}`}
          method={() => `Last week from Monday up to ${weekday} ${clock}.`}
          sparkLabel="Brews per week over the last 12 weeks"
          describe={(p) => `${formatDayMonth(p.first)} – ${formatDayMonth(p.last)}`}
        />
        <PeriodTile
          label="This month"
          stat={overview.periods.month}
          pour={overview.pours.month}
          tip={tip}
          against={`last month by ${overview.periods.month.reference?.until ? formatDayMonth(overview.periods.month.reference.until) : ""} ${clock}`}
          method={() => `Last month from the 1st up to the same day and time.`}
          sparkLabel="Brews per month over the last months"
          describe={(p) => `${formatDayMonth(p.first)} – ${formatDayMonth(p.last)}`}
        />
        <AllTimeTile overview={overview} />
      </div>
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-3">
        <QueueTile />
        <LastBrewTile overview={overview} />
        <MachineTile overview={overview} />
      </div>
      {tip.node}
    </div>
  );
}

function PeriodTile({
  label,
  stat,
  pour,
  tip,
  against,
  method,
  sparkLabel,
  describe,
}: {
  label: string;
  stat: PeriodStat;
  pour: PeriodPour;
  tip: TipApi;
  /** Completes "20 …" with what the reference count is. */
  against: string;
  method: (periods: number) => string;
  sparkLabel: string;
  describe: (p: SparkPoint) => string;
}) {
  const { count, reference } = stat;
  const change = reference && percentChange(count, reference.count);
  return (
    <Tile label={label}>
      <div className="mt-1 flex flex-wrap items-end justify-between gap-x-4 gap-y-2">
        <div className="text-3xl font-semibold leading-tight">{fmt.format(count)}</div>
        <Sparkline points={stat.spark} label={sparkLabel} describe={describe} tip={tip} />
      </div>
      <div className="mt-2 text-xs text-muted-foreground">
        {reference ? (
          <span
            data-tip-mark
            tabIndex={0}
            className="cursor-default"
            onPointerEnter={(e) => tip.show(e.currentTarget, <ReferenceTip stat={stat} text={method(reference.periods)} change={change} />)}
            onPointerLeave={(e) => e.pointerType === "mouse" && tip.hide()}
            onFocus={(e) => tip.show(e.currentTarget, <ReferenceTip stat={stat} text={method(reference.periods)} change={change} />)}
            onBlur={tip.hide}
          >
            <span className="font-medium tabular-nums text-foreground">{signed(count - reference.count)}</span> vs{" "}
            <span className="tabular-nums">{fmt.format(reference.count)}</span> {against}
          </span>
        ) : (
          "brews; nothing to compare with yet"
        )}
      </div>
      <PourLine pour={pour} tip={tip} method={method} />
    </Tile>
  );
}

/** The litres of a period; what they are compared with is in the tooltip. */
function PourLine({ pour, tip, method }: { pour: PeriodPour; tip: TipApi; method: (periods: number) => string }) {
  const { count, estimated, reference } = pour;
  const change = reference && percentChange(count, reference.count);
  const show = (e: { currentTarget: Element }) =>
    tip.show(
      e.currentTarget,
      <>
        <TipRow label="Poured so far" value={formatAmount(count, "ml")} />
        {estimated > 0 && <TipRow label="of which estimated" value={formatAmount(estimated, "ml")} />}
        {reference && <TipRow label="Compared with" value={formatAmount(reference.count, "ml")} />}
        {change && <TipRow label="Change" value={change} />}
        {reference && <p className="mt-1 text-muted-foreground">{method(reference.periods)}</p>}
      </>,
    );
  return (
    <div className="mt-0.5 text-xs text-muted-foreground">
      <span
        data-tip-mark
        tabIndex={0}
        className="cursor-default tabular-nums"
        onPointerEnter={show}
        onPointerLeave={(e) => e.pointerType === "mouse" && tip.hide()}
        onFocus={show}
        onBlur={tip.hide}
      >
        <span className="font-medium text-foreground">{formatLitres(count)}</span>
        {reference && ` (${signedLitres(count - reference.count)})`}
      </span>
    </div>
  );
}

function ReferenceTip({ stat, text, change }: { stat: PeriodStat; text: string; change: string | null }) {
  return (
    <>
      <TipRow label="Brews so far" value={fmt.format(stat.count)} />
      <TipRow label="Compared with" value={fmt.format(stat.reference!.count)} />
      {change && <TipRow label="Change" value={change} />}
      <p className="mt-1 text-muted-foreground">{text}</p>
    </>
  );
}

function Sparkline({
  points,
  label,
  describe,
  tip,
}: {
  points: SparkPoint[];
  label: string;
  describe: (p: SparkPoint) => string;
  tip: TipApi;
}) {
  const max = Math.max(1, ...points.map((p) => p.count));
  const running = points.length - 1;
  return (
    <Scrub
      positions={points.map((_, i) => (i + 0.5) / points.length)}
      label={`${label}: ${points.map((p) => p.count).join(", ")}`}
      tip={tip}
      className="h-8 w-full sm:w-28"
      describe={(i) => <TipRow label={describe(points[i]!)} value={`${fmt.format(points[i]!.count)}${i === running ? " so far" : ""}`} />}
    >
      {(active) => (
        <div className="flex h-full items-end gap-[2px] border-b border-[var(--baseline)]">
          {points.map((p, i) => (
            <div
              key={p.first}
              className={cn("min-w-0 flex-1 rounded-t-[2px]", active !== null && active !== i && "opacity-50")}
              style={{
                height: p.count === 0 ? 0 : `max(1px, ${(p.count / max) * 100}%)`,
                background: i === running ? "var(--chart-1)" : "var(--chart-other)",
              }}
            />
          ))}
        </div>
      )}
    </Scrub>
  );
}

function AllTimeTile({ overview }: { overview: Overview }) {
  const { brews, cups, poured, perWorkday } = overview.allTime;
  const { firstDate } = overview;
  return (
    <Tile label="All time">
      <div className="mt-1 text-3xl font-semibold leading-tight">{fmt.format(brews)}</div>
      <div className="mt-2 space-y-0.5 text-xs text-muted-foreground lg:mt-auto lg:pt-2">
        <div>
          brews, <span className="tabular-nums">{fmt.format(cups)}</span> cups
          {firstDate && ` since ${formatDayMonth(firstDate)} ${firstDate.slice(0, 4)}`}
        </div>
        <div className="tabular-nums">
          <span className="font-medium text-foreground">≈ {formatLitres(mlOf(poured), 0)}</span>, {formatLitres(poured.recorded, 0).replace(" L", "")} recorded
        </div>
        {perWorkday !== null && (
          <div title={`Average brews per day over ${perWorkday.days} complete days, Monday to Friday`}>
            <span className="font-medium tabular-nums text-foreground">{fmt1.format(perWorkday.mean)}</span> per workday, last {PER_WORKDAY_WEEKS} weeks
          </div>
        )}
      </div>
    </Tile>
  );
}

function LastBrewTile({ overview }: { overview: Overview }) {
  const now = useNow(overview.now);
  const brew = overview.lastBrew;
  if (!brew) {
    return (
      <Tile label="Last brew">
        <div className="mt-1 text-lg font-semibold">None yet</div>
      </Tile>
    );
  }
  const details = [
    brew.volumeMl !== null && `${brew.volumeMl} ml`,
    brew.strengthBeans !== null && `strength ${brew.strengthBeans} beans`,
  ].filter(Boolean);
  return (
    <Tile label="Last brew">
      <div className="mt-1 flex items-center gap-2 text-lg font-semibold">
        <Swatch color={seriesColor(brew.code)} />
        {brew.name}
      </div>
      <div className="mt-1 text-xs tabular-nums text-muted-foreground">
        {brew.approx && "about "}
        {formatRelative(brew.ts, now)} · {formatWhen(brew.ts, now)}
      </div>
      <div className="text-xs tabular-nums text-muted-foreground">{details.length > 0 ? details.join(" · ") : "Volume not recorded"}</div>
    </Tile>
  );
}

function MachineTile({ overview }: { overview: Overview }) {
  const now = useNow(overview.now);
  const { data: contact } = useQuery(contactQuery());
  const { machine } = overview;
  const more = (
    <SectionLink id="machine" className="text-xs underline-offset-2 hover:text-foreground hover:underline">
      Supplies and stops
    </SectionLink>
  );
  if (!machine) {
    return (
      <Tile label="Machine" corner={more} className="max-sm:col-span-2">
        <div className="mt-1 text-lg font-semibold text-muted-foreground">Unknown</div>
        <div className="mt-1 text-xs text-muted-foreground">No status reported yet</div>
      </Tile>
    );
  }
  const { label, color, shape, since, detail, urgent, heard } = readMachine(machine, now, contact);
  return (
    <Tile label="Machine" corner={more} className="max-sm:col-span-2">
      <div className="mt-1 flex items-center gap-2 text-lg font-semibold">
        <Swatch color={color} shape={shape} />
        {label}
      </div>
      <div className="mt-1 text-xs tabular-nums text-muted-foreground">since {since}</div>
      <div className={cn("text-xs text-muted-foreground", urgent && "font-medium text-foreground")}>{detail}</div>
      {heard && <div className="text-xs tabular-nums text-muted-foreground">{heard}</div>}
    </Tile>
  );
}
