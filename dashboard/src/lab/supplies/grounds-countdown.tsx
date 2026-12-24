import { TipRow, fmt1, useTip } from "@/components/common";
import { KIND, MARK, WithSupplies, formatMoment, plural, tipMark } from "./shared";
import { groundsForecast, type SuppliesSummary } from "./summary";

export const meta = {
  title: "Grounds drawer countdown",
  blurb: "Brews made since the drawer was last emptied or pulled out, against how many it took to fill before.",
};

export function Variant() {
  return <WithSupplies>{(summary) => <Countdown summary={summary} />}</WithSupplies>;
}

function Countdown({ summary }: { summary: SuppliesSummary }) {
  const tip = useTip();
  const forecast = groundsForecast(summary);
  if (!forecast) {
    return <p className="text-sm text-muted-foreground">The drawer has not filled up often enough yet to predict it.</p>;
  }
  const { usual, low, high, made, left, full } = forecast;
  const cells = Math.max(high, made);
  const past = summary.intervals.grounds.slice(-30);
  const top = Math.max(high, ...past.map((p) => p.brews));
  const regular = summary.intervals.grounds.filter((p) => p.brews >= low && p.brews <= high).length;
  const color = KIND.grounds.color;
  return (
    <div ref={tip.ref} className="relative space-y-5">
      <div>
        <div className="flex flex-wrap items-baseline justify-between gap-x-3">
          <span className="text-2xl font-semibold tabular-nums">
            {full ? "Full" : left > 0 ? `About ${plural(left, "brew")} left` : "Due any time"}
          </span>
          <span className="text-sm text-muted-foreground tabular-nums">
            {plural(made, "brew")} since {summary.since.grounds && formatMoment(summary.since.grounds.at)}
          </span>
        </div>
        <div
          role="img"
          aria-label={`${made} of about ${fmt1.format(usual)} brews`}
          className={`mt-2 flex gap-[2px] rounded-[4px] ${MARK}`}
          {...tipMark(
            tip,
            <div>
              <TipRow label="Brews since emptied" value={made} />
              <TipRow label="Usually full after" value={`${low} to ${high}`} />
              <TipRow label="Median" value={fmt1.format(usual)} />
            </div>,
          )}
        >
          {Array.from({ length: cells }, (_, i) => (
            <span
              key={i}
              className="h-6 min-w-0 flex-1 rounded-[3px]"
              style={
                i < made
                  ? { background: color }
                  : { background: "var(--muted)", boxShadow: i >= low - 1 ? `inset 0 0 0 1px ${color}` : undefined }
              }
            />
          ))}
        </div>
        <p className="mt-1 text-right text-xs text-muted-foreground">Outlined: where it usually fills up, {low} to {high} brews</p>
      </div>
      <div>
        <h4 className="text-xs font-medium">
          Last {past.length} times it filled up, oldest first
        </h4>
        <p className="text-xs text-muted-foreground">
          {regular} of {summary.intervals.grounds.length} took {low} to {high} brews. Doubles count as one brew.
        </p>
        <div className="mt-2 flex h-24 items-end gap-[2px] border-b" style={{ borderColor: "var(--baseline)" }}>
          {past.map((p) => (
            <div
              key={p.at}
              className={`flex h-full min-w-0 max-w-6 flex-1 flex-col justify-end ${MARK}`}
              {...tipMark(
                tip,
                <div>
                  <div className="mb-1 font-medium">Full on {formatMoment(p.at)}</div>
                  <TipRow label="Brews to fill" value={p.brews} />
                </div>,
              )}
            >
              <span className="mb-0.5 text-center text-[11px] leading-none tabular-nums text-muted-foreground max-sm:hidden">{p.brews}</span>
              <span className="block rounded-t-[3px]" style={{ height: `${(p.brews / top) * 80}%`, background: color }} />
            </div>
          ))}
        </div>
      </div>
      {tip.node}
    </div>
  );
}
