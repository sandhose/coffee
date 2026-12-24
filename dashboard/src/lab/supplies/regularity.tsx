import { Swatch, TipRow, fmt1, useTip } from "@/components/common";
import type { SupplyKind } from "@/lib/machine/signals";
import { KIND, MARK, formatMoment, plural, tipMark } from "@/components/machine/shared";
import { WithSupplies } from "./with-supplies";
import { quantile } from "@/lib/stats";
import type { Interval, SuppliesSummary } from "@/lib/supplies";

export const meta = {
  title: "How predictable each supply is",
  blurb: "How many brews were made between one alert and the next. A narrow peak can be predicted, a flat spread cannot.",
};

const SHOWN: SupplyKind[] = ["grounds", "water", "beans"];
const BIN = 2;
const ROW_PX = 56;

export function Variant() {
  return <WithSupplies>{(summary) => <Regularity summary={summary} />}</WithSupplies>;
}

/** Counts per bin of `BIN` brews. */
function binned(intervals: Interval[], max: number): Interval[][] {
  const bins: Interval[][] = Array.from({ length: max / BIN }, () => []);
  for (const i of intervals) bins[Math.min(bins.length - 1, Math.floor(i.brews / BIN))]!.push(i);
  return bins;
}

function Regularity({ summary }: { summary: SuppliesSummary }) {
  const tip = useTip();
  const all = SHOWN.flatMap((k) => summary.intervals[k].map((i) => i.brews).concat(summary.since[k]?.brews ?? 0));
  const max = Math.max(40, Math.ceil(Math.max(...all) / 20) * 20);
  const x = (brews: number) => `${(brews / max) * 100}%`;
  const ticks = Array.from({ length: max / 20 + 1 }, (_, i) => i * 20);
  return (
    <div ref={tip.ref} className="relative space-y-4">
      {SHOWN.map((kind) => {
        const intervals = summary.intervals[kind];
        const values = intervals.map((i) => i.brews);
        const [q1, median, q3] = [0.25, 0.5, 0.75].map((q) => quantile(values, q));
        const since = summary.since[kind];
        const bins = binned(intervals, max);
        const tallest = Math.max(1, ...bins.map((b) => b.length));
        return (
          <div key={kind}>
            <div className="flex flex-wrap items-baseline justify-between gap-x-3 text-xs">
              <span className="flex items-center gap-1.5 font-medium">
                <Swatch color={KIND[kind].color} />
                {KIND[kind].label}
              </span>
              <span className="text-muted-foreground tabular-nums">
                {median == null
                  ? "no interval yet"
                  : `median ${fmt1.format(median)}, from ${Math.min(...values)} to ${Math.max(...values)} brews (${plural(values.length, "interval")})`}
              </span>
            </div>
            <div className="relative mx-1 mt-1 border-b" style={{ height: ROW_PX, borderColor: "var(--baseline)" }}>
              {q1 != null && q3 != null && (
                <span aria-hidden className="absolute inset-y-0 rounded-[3px] bg-muted" style={{ left: x(q1), width: `max(4px, ${((q3 - q1) / max) * 100}%)` }} />
              )}
              {bins.map(
                (bin, i) =>
                  bin.length > 0 && (
                    <span
                      key={i}
                      className={`absolute bottom-0 rounded-t-[2px] ${MARK}`}
                      style={{
                        left: `calc(${x(i * BIN)} + 0.5px)`,
                        width: `calc(${x(BIN)} - 1px)`,
                        height: `${(bin.length / tallest) * 100}%`,
                        background: KIND[kind].color,
                      }}
                      {...tipMark(
                        tip,
                        <div>
                          <div className="mb-1 font-medium">
                            {i * BIN} or {i * BIN + 1} brews
                          </div>
                          <TipRow label="Times" value={`${bin.length} of ${intervals.length}`} />
                          <TipRow label="Last" value={formatMoment(Math.max(...bin.map((b) => b.at)))} />
                        </div>,
                      )}
                    />
                  ),
              )}
              {since && (
                <span
                  aria-label={`Now: ${since.brews} brews`}
                  className={`absolute -bottom-1.5 h-3 w-[3px] rounded-full bg-foreground ${MARK}`}
                  style={{ left: `calc(${x(since.brews)} - 1.5px)` }}
                  {...tipMark(tip, <TipRow label="Brews since the last alert, now" value={since.brews} />)}
                />
              )}
            </div>
          </div>
        );
      })}
      <div>
        <div aria-hidden className="relative mx-1 h-4 text-[11px] tabular-nums text-muted-foreground">
          {ticks.map((t) => (
            <span key={t} className="absolute -translate-x-1/2" style={{ left: x(t) }}>
              {t}
            </span>
          ))}
        </div>
        <p className="flex items-start gap-1.5 text-xs text-muted-foreground">
          <span aria-hidden className="mt-0.5 inline-block h-3 w-[3px] shrink-0 rounded-full bg-foreground" />
          Where each stands now. Shaded: the middle half. Bars are scaled to each supply's own peak; the drawer counts from when it was last out.
        </p>
      </div>
      {tip.node}
    </div>
  );
}
