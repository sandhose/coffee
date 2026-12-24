import type { ReactNode } from "react";
import { PER_WORKDAY_WEEKS } from "@/lib/periods";
import { seriesColor } from "@/lib/products";
import { formatClock, formatDayMonth, formatRelative, formatShortDate, weekdayOf } from "@/lib/time";
import type { Overview, PeriodStat, SparkPoint } from "@/lib/types/overview";
import { useNow } from "@/lib/use-now";
import { cn } from "@/lib/utils";
import { Swatch, TipRow, fmt, fmt1, useTip } from "../common";
import { formatWhen, percentChange, signed } from "./format";
import { alertActions, machineState } from "./machine-state";
import { Scrub } from "./scrub";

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
          tip={tip}
          against={`on a usual ${weekday} by ${clock}`}
          method={(periods) => `Median of the last ${periods} ${weekday}s without missing brews, each up to ${clock}.`}
          sparkLabel="Brews per day over the last 14 days"
          describe={(p) => formatShortDate(p.first)}
        />
        <PeriodTile
          label="This week"
          stat={overview.periods.week}
          tip={tip}
          against={`last week by ${weekday.slice(0, 3)} ${clock}`}
          method={() => `Last week from Monday up to ${weekday} ${clock}.`}
          sparkLabel="Brews per week over the last 12 weeks"
          describe={(p) => `${formatDayMonth(p.first)} – ${formatDayMonth(p.last)}`}
        />
        <PeriodTile
          label="This month"
          stat={overview.periods.month}
          tip={tip}
          against={`last month by ${overview.periods.month.reference?.until ? formatDayMonth(overview.periods.month.reference.until) : ""} ${clock}`}
          method={() => `Last month from the 1st up to the same day and time.`}
          sparkLabel="Brews per month over the last months"
          describe={(p) => `${formatDayMonth(p.first)} – ${formatDayMonth(p.last)}`}
        />
        <AllTimeTile overview={overview} />
      </div>
      <div className="grid gap-3 sm:grid-cols-2">
        <LastBrewTile overview={overview} />
        <MachineTile overview={overview} />
      </div>
      {tip.node}
    </div>
  );
}

function Tile({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col rounded-xl border bg-card p-4">
      <div className="text-sm text-muted-foreground">{label}</div>
      {children}
    </div>
  );
}

function PeriodTile({
  label,
  stat,
  tip,
  against,
  method,
  sparkLabel,
  describe,
}: {
  label: string;
  stat: PeriodStat;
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
    </Tile>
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
  const { brews, cups, perWorkday } = overview.allTime;
  const { firstDate } = overview;
  return (
    <Tile label="All time">
      <div className="mt-1 text-3xl font-semibold leading-tight">{fmt.format(brews)}</div>
      <div className="mt-2 space-y-0.5 text-xs text-muted-foreground lg:mt-auto lg:pt-2">
        <div>
          brews, <span className="tabular-nums">{fmt.format(cups)}</span> cups
          {firstDate && ` since ${formatDayMonth(firstDate)} ${firstDate.slice(0, 4)}`}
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
  const { machine } = overview;
  if (!machine) {
    return (
      <Tile label="Machine">
        <div className="mt-1 text-lg font-semibold text-muted-foreground">Unknown</div>
        <div className="mt-1 text-xs text-muted-foreground">No status reported yet</div>
      </Tile>
    );
  }
  const state = machineState(machine.status);
  const actions = alertActions(machine.alerts);
  const off = machine.status === "off";
  return (
    <Tile label="Machine">
      <div className="mt-1 flex items-center gap-2 text-lg font-semibold">
        <Swatch color={state.color} shape={state.shape} />
        {state.label}
      </div>
      <div className="mt-1 text-xs tabular-nums text-muted-foreground">since {formatWhen(machine.since, now)}</div>
      <div className="text-xs text-muted-foreground">
        {actions.length > 0 ? (
          state.inContact ? (
            <span className="font-medium text-foreground">{actions.join(" · ")}</span>
          ) : (
            `${off ? "When it switched off" : "At last contact"}: ${actions.join(" · ")}`
          )
        ) : machine.status === "machine_alert" ? (
          "See the message on its display"
        ) : state.inContact ? (
          "Nothing to refill or empty"
        ) : (
          `Nothing to refill or empty ${off ? "when it switched off" : "at last contact"}`
        )}
      </div>
    </Tile>
  );
}
