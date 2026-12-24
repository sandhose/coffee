import { useState } from "react";
import { useTip } from "@/components/common";
import { hourLabel } from "@/components/heatmap";
import { addDays, daysBetween, formatWeekdayDay, localParts } from "@/lib/time";
import { IncidentTip, KIND, KIND_ORDER, MARK, Toggle, formatDuration, hatch, incidentWindow, plural, secondsOf, tipMark } from "@/components/machine/shared";
import { WithSupplies } from "./with-supplies";
import type { SupplyIncident } from "@/lib/machine/incidents";

export const meta = {
  title: "Incident log by supply",
  blurb: "One row per supply, one bar per incident, as long as it lasted. Each day spans 08:00 to 19:00, wider when an incident falls outside.",
};

type Range = "3" | "7" | "14";

export function Variant() {
  return <WithSupplies>{(summary, data) => <Log incidents={summary.incidents} now={data.now} />}</WithSupplies>;
}

function Log({ incidents, now }: { incidents: SupplyIncident[]; now: number }) {
  const [range, setRange] = useState<Range>("7");
  const tip = useTip();
  const count = Number(range);
  const today = localParts(now).date;
  const first = addDays(today, 1 - count);
  const shown = incidents.filter((i) => localParts(i.start).date >= first);
  const [lo, hi] = incidentWindow(shown, now);
  /** Position in [0, 1] within the day's window. */
  const inDay = (ts: number) => Math.min(1, Math.max(0, (localParts(ts).secondOfDay / 3600 - lo) / (hi - lo)));
  const x = (ts: number) => ((daysBetween(first, localParts(ts).date) + inDay(ts)) / count) * 100;
  return (
    <div className="space-y-3">
      <Toggle
        label="Period"
        value={range}
        onChange={setRange}
        options={[
          { value: "3", label: "3 days" },
          { value: "7", label: "7 days" },
          { value: "14", label: "14 days" },
        ]}
      />
      <div ref={tip.ref} className="relative">
        <div className="space-y-2">
          {KIND_ORDER.map((kind) => {
            const row = shown.filter((i) => i.kind === kind);
            const lasted = row.reduce((sum, i) => sum + secondsOf(i, now), 0);
            return (
              <div key={kind}>
                <div className="flex justify-between text-xs">
                  <span className="font-medium">{KIND[kind].label}</span>
                  <span className="tabular-nums text-muted-foreground">{row.length ? `${plural(row.length, "incident")}, ${formatDuration(lasted)}` : "none"}</span>
                </div>
                <div className="relative mt-1 h-7 overflow-hidden rounded-[3px] bg-muted/60">
                  <DayLines count={count} />
                  {row.map((i) => {
                    const left = x(i.start);
                    const unfixed = i.endedBy === "machine_off";
                    return (
                      <span
                        key={i.start}
                        className={`absolute inset-y-1 rounded-[2px] ${MARK}`}
                        style={{
                          left: `min(${left}%, 100% - 3px)`,
                          width: `max(3px, ${x(i.end ?? now) - left}%)`,
                          background: unfixed ? hatch(KIND[kind].color) : KIND[kind].color,
                          boxShadow: unfixed ? `inset 0 0 0 1px ${KIND[kind].color}` : undefined,
                        }}
                        {...tipMark(tip, <IncidentTip incident={i} now={now} />)}
                      />
                    );
                  })}
                </div>
              </div>
            );
          })}
        </div>
        <div aria-hidden className="relative mt-1 grid text-[11px] text-muted-foreground" style={{ gridTemplateColumns: `repeat(${count}, minmax(0, 1fr))` }}>
          {Array.from({ length: count }, (_, i) => (
            <span key={i} className={`truncate text-center ${count > 7 && i % 2 ? "invisible" : ""}`}>
              {count > 7 ? Number(addDays(first, i).slice(8)) : formatWeekdayDay(addDays(first, i))}
            </span>
          ))}
        </div>
        {tip.node}
      </div>
      <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
        <span aria-hidden className="inline-block h-3 w-4 rounded-[2px]" style={{ background: hatch("var(--muted-foreground)"), boxShadow: "inset 0 0 0 1px var(--muted-foreground)" }} />
        Not fixed before the machine went off. Each day spans {hourLabel(lo)} to {hourLabel(hi)}.
      </p>
    </div>
  );
}

function DayLines({ count }: { count: number }) {
  return Array.from({ length: count - 1 }, (_, i) => (
    <span key={i} aria-hidden className="absolute inset-y-0 w-px bg-border" style={{ left: `${((i + 1) / count) * 100}%` }} />
  ));
}
