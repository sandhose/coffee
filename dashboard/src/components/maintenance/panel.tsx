import type { ReactNode } from "react";
import { kindsLabel, type CareSession, type DueEpisode } from "@/lib/care";
import { addMonths, formatClock, formatDate, formatDayMonth, formatShortDate, localParts, midnightUtc, startOfMonth } from "@/lib/time";
import type { Overview } from "@/lib/types/overview";
import { useNow } from "@/lib/use-now";
import { PACE_DAYS, rangeText, type ServiceWear } from "@/lib/wear";
import { cn } from "@/lib/utils";
import { Panel, Swatch, TipRow, fmt, useTip } from "../common";
import { formatDaysAgo, formatWhen, plural } from "../overview/format";
import { Scrub } from "../overview/scrub";

const DAY_S = 86_400;
const SHOWN_S = 183 * DAY_S;
/** A gap this many times the usual one is labelled on the strip. */
const LONG_GAP = 1.5;

export function MaintenancePanel({ overview }: { overview: Overview }) {
  const now = useNow(overview.now);
  const { sessions, due, dueSince, brewsSince, wear, medianDays, medianBrews } = overview.maintenance;
  const last = sessions[sessions.length - 1];
  if (!last) return <Panel>No descaling or cleaning recorded yet.</Panel>;
  const lastDue = due[due.length - 1];
  const intervals = sessions.length - 1;
  return (
    <Panel>
      <dl className={cn("grid gap-x-6 gap-y-4", wear.length === 0 ? "sm:grid-cols-3" : "sm:grid-cols-2 lg:grid-cols-4")}>
        <Stat label="Last done" value={formatDaysAgo(last.ts, now)}>
          {formatDate(last.date)}, {formatClock(last.ts)} · {fmt.format(brewsSince)} brews since
          {last.kinds.length < 2 && ` · ${kindsLabel(last.kinds).toLowerCase()} only`}
        </Stat>
        {wear.map((w) => (
          <WearStat key={w.kind} wear={w} />
        ))}
        {wear.length === 0 && medianDays !== null && medianBrews !== null && (
          <Stat label="Usual interval" value={`Every ${plural(Math.round(medianDays), "day")}`}>
            or {fmt.format(Math.round(medianBrews))} brews, medians of {plural(intervals, "interval")}
          </Stat>
        )}
        <Stat
          label="Machine reminder"
          value={
            dueSince === null ? (
              "Not due"
            ) : (
              <span className="flex items-center gap-2">
                <Swatch color="var(--status-warning)" />
                Due
              </span>
            )
          }
        >
          {dueSince !== null
            ? `since ${formatWhen(dueSince, now)}`
            : lastDue?.to
              ? `last due from ${dayOf(lastDue.from)} to ${dayOf(lastDue.to)}`
              : "no reminder recorded"}
        </Stat>
      </dl>
      <CareStrip sessions={sessions} due={due} now={now} longDays={medianDays === null ? Infinity : medianDays * LONG_GAP} />
    </Panel>
  );
}

function dayOf(ts: number): string {
  return formatShortDate(localParts(ts).date);
}

function Stat({ label, value, children }: { label: string; value: ReactNode; children: ReactNode }) {
  return (
    <div>
      <dt className="text-sm text-muted-foreground">{label}</dt>
      <dd>
        <div className="mt-1 text-lg font-semibold">{value}</div>
        <div className="text-xs tabular-nums text-muted-foreground">{children}</div>
      </dd>
    </div>
  );
}

function WearStat({ wear: { kind, percent, brewsSince, left } }: { wear: ServiceWear }) {
  const due = percent >= 100;
  return (
    <Stat
      label={`${kindsLabel([kind])} interval used`}
      value={
        <span className="flex items-center gap-2">
          <span className="tabular-nums">{percent} %</span>
          <span aria-hidden className="h-1.5 w-20 overflow-hidden rounded-full bg-secondary">
            <span
              className="block h-full rounded-full"
              style={{ width: `${Math.min(percent, 100)}%`, background: due ? "var(--status-warning)" : "var(--chart-1)" }}
            />
          </span>
        </span>
      }
    >
      {brewsSince === null ? "None recorded yet" : `${plural(brewsSince, "brew")} since the last`}
      {due ? (
        " · due"
      ) : (
        left && (
          <span title={`If it keeps growing evenly. Days at the pace of the last ${PACE_DAYS}.`}>
            {" "}
            · due in {rangeText(left.brews, "brew")}
            {left.days && `, or ${rangeText(left.days, "day")}`}
          </span>
        )
      )}
    </Stat>
  );
}

function CareStrip({ sessions, due, now, longDays }: { sessions: CareSession[]; due: DueEpisode[]; now: number; longDays: number }) {
  const tip = useTip();
  const shown = sessions.filter((s) => s.ts >= now - SHOWN_S);
  if (shown.length === 0) return null;
  // The day scale keeps the marks still while the clock ticks.
  const { date: today } = localParts(now);
  const firstDate = shown[0]!.date;
  const start = midnightUtc(firstDate) - 2 * DAY_S;
  const end = midnightUtc(today) + 2 * DAY_S;
  const at = (ts: number) => (ts - start) / (end - start);
  const pct = (ts: number) => `${at(ts) * 100}%`;

  const months: string[] = [];
  for (let m = addMonths(startOfMonth(localParts(start).date), 1); m <= today; m = addMonths(m, 1)) months.push(m);
  const gaps = shown.slice(1).map((s, i) => ({ from: shown[i]!.ts, to: s.ts, days: s.daysSincePrevious! }));
  const episodes = due.filter((e) => (e.to ?? now) > start);
  const longest = Math.max(...gaps.map((g) => g.days), 0);

  return (
    <div ref={tip.ref} className="relative mt-5 border-t pt-4">
      <Scrub
        positions={shown.map((s) => at(s.ts))}
        label={`${plural(shown.length, "session")} of descaling and cleaning since ${formatDate(firstDate)}, at most ${longest} days apart`}
        tip={tip}
        className="h-12"
        describe={(i) => <SessionTip session={shown[i]!} />}
      >
        {(active) => (
          <>
            {gaps
              .filter((g) => g.days > longDays)
              .map((g) => (
                <span
                  key={g.to}
                  className="absolute top-0 -translate-x-1/2 whitespace-nowrap text-[11px] leading-none tabular-nums text-muted-foreground"
                  style={{ left: pct((g.from + g.to) / 2) }}
                >
                  {g.days} <span className="sm:hidden">d</span>
                  <span className="hidden sm:inline">days</span>
                </span>
              ))}
            <div className="absolute inset-x-0 top-[22px] h-px bg-[var(--baseline)]" />
            {episodes.map((e) => (
              <div
                key={e.from}
                className="absolute top-[20px] h-[5px] min-w-[2px] rounded-full bg-[var(--status-warning)]"
                style={{ left: pct(Math.max(e.from, start)), width: `${(at(e.to ?? now) - at(Math.max(e.from, start))) * 100}%` }}
              />
            ))}
            {shown.map((s, i) => (
              <span
                key={s.ts}
                className={cn(
                  "absolute top-[18px] size-[9px] -translate-x-1/2 rotate-45 bg-foreground ring-2 ring-card",
                  active === i && "outline outline-2 outline-offset-2 outline-foreground/60",
                )}
                style={{ left: pct(s.ts) }}
              />
            ))}
            {months.map((m) => (
              <span
                key={m}
                className="absolute bottom-0 border-l border-[var(--baseline)] pl-1 text-[11px] leading-none text-muted-foreground"
                style={{ left: pct(midnightUtc(m)) }}
              >
                {formatDayMonth(m).split(" ")[1]}
              </span>
            ))}
          </>
        )}
      </Scrub>
      <div className="mt-3 flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
        <span className="inline-flex items-center gap-2">
          <Swatch color="" shape="diamond" />
          {fmt.format(shown.length)} sessions of descaling and cleaning since {formatDate(firstDate)}
        </span>
        <span className="inline-flex items-center gap-2">
          <span aria-hidden className="h-[5px] w-4 rounded-full bg-[var(--status-warning)]" />
          Care due, recorded since 6 Dec 2026
        </span>
      </div>
      {tip.node}
    </div>
  );
}

function SessionTip({ session }: { session: CareSession }) {
  const { daysSincePrevious, brewsSincePrevious, daysWhileDue } = session;
  return (
    <>
      <div className="mb-1 font-medium">{formatDate(session.date)}</div>
      <p className="text-muted-foreground">{kindsLabel(session.kinds)}</p>
      {daysSincePrevious !== null && <TipRow label="Since the one before" value={plural(daysSincePrevious, "day")} />}
      {brewsSincePrevious !== null && <TipRow label="Brews in between" value={fmt.format(brewsSincePrevious)} />}
      {daysWhileDue !== undefined && <TipRow label="Became due" value={daysWhileDue ? `${plural(daysWhileDue, "day")} earlier` : "the same day"} />}
    </>
  );
}
