import { TipRow, Swatch, useTip } from "@/components/common";
import { formatWhen } from "@/components/overview";
import { localParts } from "@/lib/time";
import { useNow } from "@/lib/use-now";
import { quantile } from "@/lib/stats";
import { SHUTDOWN_CLEAR_S } from "@/lib/machine/incidents";
import type { SupplyKind } from "@/lib/machine/signals";
import { DAY_FROM, KIND, KIND_ORDER, MARK, WithSupplies, formatDuration, formatMoment, plural, secondsOf, tipMark } from "./shared";
import { groundsForecast, type SuppliesSummary } from "./summary";

export const meta = {
  title: "Right now",
  blurb: "Whether the machine can make coffee, and when each supply was last seen to.",
};

export function Variant() {
  return <WithSupplies>{(summary, data) => <NowCard summary={summary} serverNow={data.now} />}</WithSupplies>;
}

function Headline({ summary, now }: { summary: SuppliesSummary; now: number }) {
  const ongoing = summary.incidents.filter((i) => i.endedBy === "ongoing");
  const since = summary.stateSince === null ? null : localParts(summary.stateSince).hour < DAY_FROM ? formatMoment(summary.stateSince) : formatWhen(summary.stateSince, now);
  if (ongoing.length) {
    return (
      <Status color="var(--status-critical)" title={ongoing.map((i) => KIND[i.kind].action).join(", then ").replace(/, then \w/g, (s) => s.toLowerCase())}>
        Waiting for {formatDuration(Math.max(...ongoing.map((i) => secondsOf(i, now))))}
      </Status>
    );
  }
  if (summary.state === "off") {
    const left = summary.incidents.filter((i) => i.endedBy === "machine_off" && summary.stateSince! - i.end! <= SHUTDOWN_CLEAR_S);
    return (
      <Status color="var(--chart-other)" title="Switched off">
        Since {since}.
        {left.length > 0 && ` Still to do when it switched off: ${left.map((i) => KIND[i.kind].action.toLowerCase()).join(", ")}.`}
      </Status>
    );
  }
  if (summary.state === "care") {
    return (
      <Status color="var(--seq-6)" title="Care programme running">
        Coffee is available again when it ends.
      </Status>
    );
  }
  if (summary.state === "away") {
    return (
      <Status color="var(--chart-other)" title="Out of reach">
        The monitor has no contact with the machine.
      </Status>
    );
  }
  return (
    <Status color="var(--status-good)" title="Ready">
      Nothing to refill or empty. On since {since}.
    </Status>
  );
}

function Status({ color, title, children }: { color: string; title: string; children: React.ReactNode }) {
  return (
    <div role="status">
      <div className="flex items-center gap-2 text-xl font-semibold">
        <span aria-hidden className="size-3 shrink-0 rounded-full" style={{ background: color }} />
        {title}
      </div>
      <p className="mt-0.5 text-sm text-muted-foreground">{children}</p>
    </div>
  );
}

function usual(summary: SuppliesSummary, kind: SupplyKind): string {
  const brews = summary.intervals[kind].map((i) => i.brews);
  if (brews.length < 5) return "too few to say";
  return `${Math.round(quantile(brews, 0.1)!)} to ${Math.round(quantile(brews, 0.9)!)}`;
}

function NowCard({ summary, serverNow }: { summary: SuppliesSummary; serverNow: number }) {
  const now = useNow(serverNow);
  const tip = useTip();
  const forecast = groundsForecast(summary);
  return (
    <div className="space-y-4">
      <Headline summary={summary} now={now} />
      <div ref={tip.ref} className="relative">
        <ul className="grid gap-2 sm:grid-cols-3">
          {KIND_ORDER.filter((k) => k !== "tray").map((kind) => {
            const last = summary.incidents.filter((i) => i.kind === kind).at(-1);
            const since = summary.since[kind];
            return (
              <li
                key={kind}
                {...tipMark(
                  tip,
                  <div>
                    <div className="mb-1 font-medium">{KIND[kind].label}</div>
                    <TipRow label="Last alert" value={last ? formatMoment(last.start) : "none"} />
                    {last && <TipRow label="Lasted" value={formatDuration(secondsOf(last, now))} />}
                    <TipRow label="Usual brews between" value={usual(summary, kind)} />
                  </div>,
                )}
                className={`rounded-lg border p-3 ${MARK}`}
              >
                <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
                  <Swatch color={KIND[kind].color} />
                  {KIND[kind].label}
                </div>
                <div className="mt-1 text-base font-semibold tabular-nums">
                  {kind === "grounds" && forecast
                    ? forecast.full
                      ? "Full"
                      : `About ${plural(forecast.left, "brew")} left`
                    : last?.endedBy === "ongoing"
                      ? "Needed now"
                      : since
                      ? `${plural(since.brews, "brew")} ago`
                      : "No alert yet"}
                </div>
                <div className="text-xs text-muted-foreground">
                  {kind === "grounds" ? (since ? `${plural(since.brews, "brew")} since emptied` : "not emptied yet") : `one alert every ${usual(summary, kind)} brews`}
                </div>
              </li>
            );
          })}
        </ul>
        {tip.node}
      </div>
    </div>
  );
}
