import { useQuery } from "@tanstack/react-query";
import { contactQuery } from "@/queries/contact";
import { TipRow, Swatch, useTip } from "../common";
import type { MachineNow } from "@/lib/types/overview";
import { cn } from "@/lib/utils";
import { ALERT_BIT } from "@/lib/products";
import { readMachine, type MachineReading } from "../overview/machine-state";
import { useNow } from "@/lib/use-now";
import { quantile } from "@/lib/stats";
import type { SupplyKind } from "@/lib/machine/signals";
import { KIND, KIND_ORDER, MARK, drawerForecast, formatDuration, formatMoment, plural, secondsOf, tipMark } from "./shared";
import type { SuppliesSummary } from "@/lib/supplies";

/** The bits of the alerts behind the supplies that the card counts. */
const NEEDED: Partial<Record<SupplyKind, number>> = { water: ALERT_BIT.fillWater, grounds: ALERT_BIT.emptyGrounds, beans: ALERT_BIT.noBeans };

function Headline({ summary, reading, now }: { summary: SuppliesSummary; reading: MachineReading; now: number }) {
  const ongoing = summary.incidents.filter((i) => i.endedBy === "ongoing");
  return (
    <div role="status">
      <div className="flex items-center gap-2 text-xl font-semibold">
        <Swatch color={reading.color} shape={reading.shape} />
        {reading.label}
      </div>
      <p className="mt-0.5 text-sm text-muted-foreground">
        <span className={cn(reading.urgent && "font-medium text-foreground")}>{reading.detail}</span>
        {" · "}
        {reading.urgent && ongoing.length > 0
          ? `stopped for ${formatDuration(Math.max(...ongoing.map((i) => secondsOf(i, now))))}`
          : `since ${reading.since}`}
      </p>
      {reading.heard && <p className="text-xs tabular-nums text-muted-foreground">{reading.heard}</p>}
    </div>
  );
}

function usual(summary: SuppliesSummary, kind: SupplyKind): string {
  const brews = summary.intervals[kind].map((i) => i.brews);
  if (brews.length < 5) return "too few to say";
  return `${Math.round(quantile(brews, 0.1)!)} to ${Math.round(quantile(brews, 0.9)!)}`;
}

/** The state comes from the overview, so that this card and its Machine tile always say the same. */
export function NowCard({ summary, machine, serverNow }: { summary: SuppliesSummary; machine: MachineNow; serverNow: number }) {
  const now = useNow(serverNow);
  const tip = useTip();
  const { data: contact } = useQuery(contactQuery());
  const reading = readMachine(machine, now, contact);
  const forecast = drawerForecast(summary, machine.alerts);
  return (
    <div className="@container">
      <div className="grid gap-4 @3xl:grid-cols-[minmax(0,1fr)_minmax(0,2fr)] @3xl:items-center">
      <Headline summary={summary} reading={reading} now={now} />
      <div ref={tip.ref} className="relative">
        <ul className="grid gap-2 @md:grid-cols-3">
          {KIND_ORDER.filter((k) => k !== "tray").map((kind) => {
            const last = summary.incidents.filter((i) => i.kind === kind).at(-1);
            const since = summary.since[kind];
            const needed = machine.alerts.includes(NEEDED[kind]!);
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
                    : needed
                      ? reading.inContact
                        ? "Needed now"
                        : "Needed at last contact"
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
    </div>
  );
}
