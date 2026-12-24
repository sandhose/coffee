import { useState } from "react";
import { TipRow, fmt1, useTip } from "@/components/common";
import { formatDayMonth } from "@/lib/time";
import type { SuppliesData } from "@/server/lab/supplies";
import { KIND, KIND_ORDER, MARK, Toggle, WithSupplies, formatDuration, plural, tipMark } from "./shared";
import type { DayUse, SuppliesSummary } from "./summary";

export const meta = {
  title: "Availability",
  blurb: "Of the time the machine was on, how much of it could make coffee.",
};

type Range = "7" | "all";

export function Variant() {
  return <WithSupplies>{(summary, data) => <Availability summary={summary} data={data} />}</WithSupplies>;
}

function percent(part: number, whole: number): string {
  if (!whole || !part) return "0%";
  const p = (part / whole) * 100;
  return p < 0.1 ? "<0.1%" : `${fmt1.format(p)}%`;
}

const total = (days: DayUse[], of: (d: DayUse) => number) => days.reduce((sum, d) => sum + of(d), 0);

function Availability({ summary, data }: { summary: SuppliesSummary; data: SuppliesData }) {
  const [range, setRange] = useState<Range>("all");
  const tip = useTip();
  const days = range === "all" ? data.days : data.days.slice(-Number(range));
  const from = days[0]!.date;
  const on = total(days, (d) => d.on);
  const care = total(days, (d) => d.care);
  const causes = KIND_ORDER.map((kind) => {
    const seconds = total(days, (d) => d.blocked[kind]);
    return { key: kind as string, label: KIND[kind].label, color: KIND[kind].color, seconds };
  });
  const blocked = causes.reduce((sum, c) => sum + c.seconds, 0);
  const ready = Math.max(0, on - care - blocked);
  const parts = [
    ...causes.sort((a, b) => b.seconds - a.seconds),
    { key: "care", label: "Care programme", color: "var(--chart-other)", seconds: care },
  ];
  const worst = Math.max(1, ...parts.map((p) => p.seconds));
  return (
    <div ref={tip.ref} className="relative space-y-4">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div>
          <div className="text-3xl font-semibold tabular-nums">{on ? percent(ready, on) : "No data"}</div>
          <p className="text-sm text-muted-foreground">
            ready for {formatDuration(ready)} of {formatDuration(on)} on, since {formatDayMonth(from)}
          </p>
        </div>
        <Toggle
          label="Period"
          value={range}
          onChange={setRange}
          options={[
            { value: "7", label: "7 days" },
            { value: "all", label: plural(data.days.length, "day") },
          ]}
        />
      </div>
      <div className="flex h-6 gap-[2px] overflow-hidden rounded-[4px]">
        <span
          className={`min-w-0 bg-muted ${MARK} outline-offset-[-2px]`}
          style={{ flexGrow: ready }}
          {...tipMark(tip, <TipRow label="Ready" value={`${formatDuration(ready)}, ${percent(ready, on)}`} />)}
        />
        {parts
          .filter((p) => p.seconds > 0)
          .map((p) => (
            <span
              key={p.key}
              className={`${MARK} outline-offset-[-2px]`}
              style={{ flexGrow: p.seconds, minWidth: 3, background: p.color }}
              {...tipMark(tip, <TipRow label={p.label} value={`${formatDuration(p.seconds)}, ${percent(p.seconds, on)}`} />)}
            />
          ))}
      </div>
      <ul className="space-y-2 text-sm">
        {parts.map((p) => (
          <li key={p.key} className="grid grid-cols-[8.5rem_1fr_auto] items-center gap-2">
            <span>{p.label}</span>
            <span className="h-2.5 rounded-r-[4px]" style={{ width: `${(p.seconds / worst) * 100}%`, minWidth: p.seconds ? 2 : 0, background: p.color }} />
            <span className="w-32 text-right text-xs tabular-nums text-muted-foreground">
              {formatDuration(p.seconds)} · {percent(p.seconds, on)}
            </span>
          </li>
        ))}
      </ul>
      <p className="text-xs text-muted-foreground">
        Every minute is counted once, under its first cause. Hot water still works without beans. A stop ends when the machine
        goes off by itself, after an hour without a brew. Recorded since {formatDayMonth(data.days[0]!.date)},{" "}
        {plural(summary.incidents.length, "incident")}; those that overlap make one stop.
      </p>
      {tip.node}
    </div>
  );
}
