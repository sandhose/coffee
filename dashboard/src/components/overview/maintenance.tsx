import type { ReactNode } from "react";
import { addMonths, daysBetween, formatClock, formatDate, formatDayMonth, formatShortDate, localParts, midnightUtc, startOfMonth } from "@/lib/time";
import type { CareSession, DueEpisode, Overview } from "@/lib/types/overview";
import { useNow } from "@/lib/use-now";
import { cn } from "@/lib/utils";
import { Panel, Swatch, TipRow, fmt, useTip } from "../common";
import { formatDaysAgo, formatWhen, plural } from "./format";
import { Scrub } from "./scrub";

const DAY_S = 86_400;
const SHOWN_S = 183 * DAY_S;
/** A gap this many times the usual one is labelled on the strip. */
const LONG_GAP = 1.5;

export function MaintenancePanel({ overview }: { overview: Overview }) {
  const now = useNow(overview.now);
  const { sessions, due, dueSince, brewsSince, medianDays, medianBrews } = overview.maintenance;
  const last = sessions[sessions.length - 1];
  if (!last) return <Panel>No descaling or cleaning recorded yet.</Panel>;
  const lastDue = due[due.length - 1];
  const intervals = sessions.length - 1;
  return (
    <Panel>
      <dl className="grid gap-x-6 gap-y-4 sm:grid-cols-3">
        <Stat label="Last done" value={formatDaysAgo(last.ts, now)}>
          {formatDate(localParts(last.ts).date)}, {formatClock(last.ts)} · {fmt.format(brewsSince)} brews since
          {!(last.descaling && last.cleaning) && ` · ${kindsOf(last).toLowerCase()} only`}
        </Stat>
        {medianDays !== null && medianBrews !== null && (
          <Stat label="Usual rhythm" value={`Every ${plural(Math.round(medianDays), "day")}`}>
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
              ? `last asked from ${dayOf(lastDue.from)} to ${dayOf(lastDue.to)}`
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

function kindsOf(s: CareSession): string {
  return [s.descaling && "Descaling", s.cleaning && "Cleaning"].filter(Boolean).join(" and ").replace("and C", "and c");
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

function CareStrip({ sessions, due, now, longDays }: { sessions: CareSession[]; due: DueEpisode[]; now: number; longDays: number }) {
  const tip = useTip();
  const shown = sessions.filter((s) => s.ts >= now - SHOWN_S);
  if (shown.length === 0) return null;
  // The day scale keeps the marks still while the clock ticks.
  const { date: today } = localParts(now);
  const firstDate = localParts(shown[0]!.ts).date;
  const start = midnightUtc(firstDate) - 2 * DAY_S;
  const end = midnightUtc(today) + 2 * DAY_S;
  const at = (ts: number) => (ts - start) / (end - start);
  const pct = (ts: number) => `${at(ts) * 100}%`;

  const months: string[] = [];
  for (let m = addMonths(startOfMonth(localParts(start).date), 1); m <= today; m = addMonths(m, 1)) months.push(m);
  const gaps = shown.slice(1).map((s, i) => ({ from: shown[i]!.ts, to: s.ts, days: s.days! }));
  const episodes = due.filter((e) => (e.to ?? now) > start);
  const longest = Math.max(...gaps.map((g) => g.days), 0);

  return (
    <div ref={tip.ref} className="relative mt-5 border-t pt-4">
      <Scrub
        positions={shown.map((s) => at(s.ts))}
        label={`${plural(shown.length, "session")} of descaling and cleaning since ${formatDate(firstDate)}, at most ${longest} days apart`}
        tip={tip}
        className="h-12"
        describe={(i) => <SessionTip session={shown[i]!} due={episodeEndingAt(due, shown[i]!)} />}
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
          Descaling and cleaning, {fmt.format(shown.length)} times since {formatDate(firstDate)}
        </span>
        <span className="inline-flex items-center gap-2">
          <span aria-hidden className="h-[5px] w-4 rounded-full bg-[var(--status-warning)]" />
          Machine asking for it, recorded since 6 Dec 2026
        </span>
      </div>
      {tip.node}
    </div>
  );
}

/** The reminder a session answered: the one that cleared on its day. */
function episodeEndingAt(due: DueEpisode[], session: CareSession): DueEpisode | undefined {
  const { date } = localParts(session.ts);
  return due.find((e) => e.to !== null && localParts(e.to).date === date);
}

function SessionTip({ session, due }: { session: CareSession; due: DueEpisode | undefined }) {
  const { date } = localParts(session.ts);
  const waited = due && daysBetween(localParts(due.from).date, date);
  return (
    <>
      <div className="mb-1 font-medium">{formatDate(date)}</div>
      <p className="text-muted-foreground">{kindsOf(session)}</p>
      {session.days !== null && <TipRow label="Since the one before" value={plural(session.days, "day")} />}
      {session.brews !== null && <TipRow label="Brews in between" value={fmt.format(session.brews)} />}
      {due && <TipRow label="Machine asked" value={waited ? `${plural(waited, "day")} earlier` : "the same day"} />}
    </>
  );
}
