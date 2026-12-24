import { Swatch, useTip } from "@/components/common";
import { IncidentTip, KIND, KIND_ORDER, MARK, formatDuration, secondsOf, tipMark } from "@/components/machine/shared";
import { WithSupplies } from "./with-supplies";
import type { SupplyIncident } from "@/lib/machine/incidents";
import { quantile } from "@/lib/stats";

export const meta = {
  title: "Time to fix",
  blurb: "One dot per incident, by how long it lasted. The scale is logarithmic; the line marks the median.",
};

const MIN_S = 1;
const MAX_S = 7200;
const LONG_S = 300;
const TICKS = [1, 10, 60, 300, 3600];
const DOT = 8;

const x = (s: number) => (Math.log(Math.min(MAX_S, Math.max(MIN_S, s))) / Math.log(MAX_S)) * 100;

export function Variant() {
  return <WithSupplies>{(summary, data) => <Strips incidents={summary.incidents} now={data.now} />}</WithSupplies>;
}

function Strips({ incidents, now }: { incidents: SupplyIncident[]; now: number }) {
  const tip = useTip();
  return (
    <div className="space-y-3">
      <div ref={tip.ref} className="relative space-y-3">
        {KIND_ORDER.map((kind) => {
          const rows = incidents.filter((i) => i.kind === kind).sort((a, b) => secondsOf(a, now) - secondsOf(b, now));
          const median = quantile(
            rows.map((i) => secondsOf(i, now)),
            0.5,
          );
          const long = rows.filter((i) => secondsOf(i, now) > LONG_S).length;
          const lastAt: number[] = [];
          const dots = rows.map((incident) => {
            const at = x(secondsOf(incident, now));
            let level = lastAt.findIndex((v) => at - v >= 3);
            if (level < 0) level = lastAt.length;
            lastAt[level] = at;
            return { incident, at, level };
          });
          const height = Math.max(2, lastAt.length) * (DOT + 1) + 6;
          return (
            <div key={kind}>
              <div className="flex flex-wrap items-baseline justify-between gap-x-3 text-xs">
                <span className="flex items-center gap-1.5 font-medium">
                  <Swatch color={KIND[kind].color} />
                  {KIND[kind].label}
                </span>
                <span className="tabular-nums text-muted-foreground">
                  {median === null
                    ? "no incident yet"
                    : `median ${formatDuration(median)}, ${long} of ${rows.length} over 5 min${rows.length < 15 ? " (few incidents)" : ""}`}
                </span>
              </div>
              <div className="relative mx-1 mt-1 border-b" style={{ height, borderColor: "var(--baseline)" }}>
                <span aria-hidden className="absolute inset-y-0 right-0 bg-muted/60" style={{ left: `${x(LONG_S)}%` }} />
                {median !== null && <span aria-hidden className="absolute inset-y-0 w-0.5 -translate-x-1/2 bg-foreground/70" style={{ left: `${x(median)}%` }} />}
                {dots.map(({ incident, at, level }) => {
                  const color = KIND[kind].color;
                  const open = incident.endedBy !== "fixed";
                  return (
                    <span
                      key={incident.start}
                      className={`absolute rounded-full ${MARK}`}
                      style={{
                        left: `calc(${at}% - ${DOT / 2}px)`,
                        bottom: 2 + level * (DOT + 1),
                        width: DOT,
                        height: DOT,
                        background: open ? "var(--card)" : color,
                        boxShadow: open ? `inset 0 0 0 2px ${color}` : undefined,
                      }}
                      {...tipMark(tip, <IncidentTip incident={incident} now={now} />)}
                    />
                  );
                })}
              </div>
            </div>
          );
        })}
        <div aria-hidden className="relative mx-1 h-4 text-[11px] text-muted-foreground">
          {TICKS.map((t) => (
            <span key={t} className={`absolute whitespace-nowrap ${t === 1 ? "" : "-translate-x-1/2"}`} style={{ left: `${x(t)}%` }}>
              {t === 3600 ? "1 h" : formatDuration(t)}
            </span>
          ))}
        </div>
        {tip.node}
      </div>
      <p className="text-xs text-muted-foreground">
        Shaded: over 5 minutes. A ring was not fixed: the machine went off by itself after that long, so fixing it took longer.
        For the drawer, the time runs until it is back in place.
      </p>
    </div>
  );
}
