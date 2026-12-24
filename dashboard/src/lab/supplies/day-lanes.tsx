import { useTip } from "@/components/common";
import { addDays, daysBetween, formatWeekdayDay, localParts } from "@/lib/time";
import type { SuppliesData } from "@/server/lab/supplies";
import { IncidentTip, KIND, Legend, MARK, WithSupplies, formatDuration, hatch, secondsOf, tipMark } from "./shared";
import { KINDS, type SuppliesSummary } from "./summary";

export const meta = {
  title: "Incident log by day",
  blurb: "One row per day, 08:00 to 19:00, with the time it was stopped on the right. Earlier and later incidents sit at the edges.",
};

const LO = 8;
const HI = 19;
const DAYS = 14;
const TICKS = [8, 10, 12, 14, 16, 18];

export function Variant() {
  return <WithSupplies>{(summary, data) => <Lanes summary={summary} data={data} />}</WithSupplies>;
}

const x = (ts: number) => Math.min(100, Math.max(0, ((localParts(ts).secondOfDay / 3600 - LO) / (HI - LO)) * 100));

function Lanes({ summary, data: { now, days } }: { summary: SuppliesSummary; data: SuppliesData }) {
  const tip = useTip();
  const today = localParts(now).date;
  const count = Math.min(DAYS, daysBetween(days[0]!.date, today) + 1);
  const dates = Array.from({ length: count }, (_, i) => addDays(today, i - count + 1));
  return (
    <div className="space-y-3">
      <Legend>
        <li className="flex items-center gap-1.5">
          <span aria-hidden className="inline-block h-3 w-4 rounded-[2px]" style={{ background: hatch("var(--muted-foreground)"), boxShadow: "inset 0 0 0 1px var(--muted-foreground)" }} />
          not fixed before the machine went off
        </li>
      </Legend>
      <div ref={tip.ref} className="relative grid grid-cols-[3.25rem_minmax(0,1fr)_4.5rem] gap-y-[3px] text-xs">
        {dates.map((date) => {
          // Longest first, so that short incidents are drawn on top.
          const rows = summary.incidents
            .filter((i) => localParts(i.start).date === date)
            .sort((a, b) => secondsOf(b, now) - secondsOf(a, now));
          const use = days.find((d) => d.date === date);
          const stopped = use ? KINDS.reduce((sum, k) => sum + use.blocked[k], 0) : 0;
          return (
            <div key={date} className="contents">
              <span className="flex items-center text-muted-foreground">{formatWeekdayDay(date)}</span>
              <div className="relative h-5 rounded-[3px] bg-muted/60">
                {TICKS.slice(1).map((h) => (
                  <span key={h} aria-hidden className="absolute inset-y-0 w-px bg-border" style={{ left: `${((h - LO) / (HI - LO)) * 100}%` }} />
                ))}
                {rows.map((i) => {
                  const color = KIND[i.kind].color;
                  const unfixed = i.endedBy === "machine_off";
                  return (
                    <span
                      key={`${i.kind}:${i.start}`}
                      className={`absolute inset-y-[3px] rounded-[2px] ${MARK}`}
                      style={{
                        left: `min(${x(i.start)}%, 100% - 3px)`,
                        width: `max(3px, ${x(i.end ?? now) - x(i.start)}%)`,
                        background: unfixed ? `${hatch(color)}, var(--card)` : color,
                        boxShadow: unfixed ? `inset 0 0 0 1px ${color}` : "0 0 0 1px var(--card)",
                      }}
                      {...tipMark(tip, <IncidentTip incident={i} now={now} />)}
                    />
                  );
                })}
              </div>
              <span className="flex items-center justify-end tabular-nums text-muted-foreground">
                {stopped ? formatDuration(Math.round(stopped / 60) * 60 || stopped) : use?.on ? "none" : "off"}
              </span>
            </div>
          );
        })}
        <span />
        <div aria-hidden className="relative h-4 text-[11px] tabular-nums text-muted-foreground">
          {TICKS.map((h) => (
            <span key={h} className="absolute -translate-x-1/2 first:translate-x-0" style={{ left: `${((h - LO) / (HI - LO)) * 100}%` }}>
              {String(h).padStart(2, "0")}
            </span>
          ))}
        </div>
        <span className="text-right text-[11px] text-muted-foreground">stopped</span>
        {tip.node}
      </div>
    </div>
  );
}
