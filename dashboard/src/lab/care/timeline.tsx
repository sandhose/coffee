import { useSuspenseQuery } from "@tanstack/react-query";
import { useTip } from "@/components/common";
import { addDays, addMonths, daysBetween, formatClock, formatDate, formatDayMonth, localParts, startOfMonth, startOfWeek } from "@/lib/time";
import { careQuery } from "@/queries/care";
import { Key, SessionTip, days } from "@/components/maintenance/shared";

export const meta = {
  title: "Care timeline",
  blurb: "One mark per descale and clean session, placed by date. The spacing is the rhythm.",
};

/** Gaps at least this long get a label; shorter ones would collide on a phone. */
const LABELLED_GAP_DAYS = 10;

export function Variant() {
  const { data } = useSuspenseQuery(careQuery());
  const tip = useTip();
  const { sessions, current, today } = data;
  if (sessions.length === 0) return <p className="text-sm text-muted-foreground">No care session recorded yet.</p>;

  const start = startOfWeek(sessions[0]!.date);
  const end = addDays(startOfWeek(today), 7);
  const span = daysBetween(start, end);
  /** Horizontal position of noon on `date`. */
  const x = (date: string) => ((daysBetween(start, date) + 0.5) / span) * 100;
  const pct = (v: number) => `${v}%`;

  const sessionDates = new Set(sessions.map((s) => startOfWeek(s.date)));
  const weeks = Array.from({ length: span / 7 }, (_, i) => addDays(start, i * 7));
  const emptyWeeks = weeks.filter((w) => !sessionDates.has(w) && w < startOfWeek(today));
  // The first month is labelled at the left edge.
  const months = [start];
  for (let m = addMonths(startOfMonth(start), 1); m < end; m = addMonths(m, 1)) months.push(m);

  const last = sessions.at(-1)!;
  const sinceLast = daysBetween(last.date, today);
  const due = sessions.flatMap((s) => (s.dueSince === undefined ? [] : [{ from: localParts(s.dueSince).date, to: s.date, session: s }]));
  if (current?.due) due.push({ from: localParts(current.due.since).date, to: today, session: last });

  return (
    <div ref={tip.ref} className="relative space-y-2 text-xs">
      <div className="relative h-24">
        {emptyWeeks.map((w) => (
          <button
            type="button"
            key={w}
            data-tip-mark
            aria-label={`Week of ${formatDate(w)}: no care session`}
            className="absolute top-5 h-12 rounded-sm bg-secondary"
            style={{ left: `calc(${pct((daysBetween(start, w) / span) * 100)} + 1px)`, width: `calc(${pct((7 / span) * 100)} - 2px)` }}
            onPointerEnter={(e) => tip.show(e.currentTarget, <>Week of {formatDate(w)}: no session</>)}
            onFocus={(e) => tip.show(e.currentTarget, <>Week of {formatDate(w)}: no session</>)}
            onPointerLeave={tip.hide}
            onBlur={tip.hide}
          />
        ))}
        <div aria-hidden className="absolute inset-x-0 top-11 h-px" style={{ background: "var(--baseline)" }} />
        {due.map((d) => (
          <div
            key={d.from}
            aria-hidden
            className="pointer-events-none absolute top-[2.4rem] h-[0.7rem] rounded-sm"
            style={{ left: pct(x(d.from)), width: pct(x(d.to) - x(d.from)), background: "var(--status-warning)" }}
          />
        ))}
        {sessions.map((s) =>
          s.daysSincePrevious !== null && s.daysSincePrevious >= LABELLED_GAP_DAYS ? (
            <span
              key={s.ts}
              className="absolute top-0 -translate-x-1/2 whitespace-nowrap font-medium tabular-nums"
              style={{ left: pct(x(s.date) - ((s.daysSincePrevious / 2) / span) * 100) }}
            >
              {days(s.daysSincePrevious)}
            </span>
          ) : null,
        )}
        {sessions.map((s) => (
          <button
            type="button"
            key={s.ts}
            data-tip-mark
            aria-label={`${formatDate(s.date)} ${formatClock(s.ts)}${s.daysSincePrevious === null ? "" : `, ${s.daysSincePrevious} days and ${s.brewsSincePrevious} brews after the previous session`}`}
            className="absolute top-5 flex h-12 w-4 -translate-x-1/2 items-center justify-center"
            style={{ left: pct(x(s.date)) }}
            onPointerEnter={(e) => tip.show(e.currentTarget, <SessionTip session={s} />)}
            onFocus={(e) => tip.show(e.currentTarget, <SessionTip session={s} />)}
            onPointerLeave={tip.hide}
            onBlur={tip.hide}
          >
            <span className="size-2.5 rounded-full ring-2 ring-card" style={{ background: "var(--chart-1)" }} />
          </button>
        ))}
        <div
          aria-hidden
          className="absolute top-7 h-8 border-l border-dashed border-foreground/50"
          style={{ left: pct(x(today)) }}
        />
        {months.map((m) => (
          <span
            key={m}
            className="absolute bottom-0 border-l pl-1 text-muted-foreground"
            style={{ left: pct((daysBetween(start, m) / span) * 100) }}
          >
            {formatDayMonth(m).split(" ")[1]}
          </span>
        ))}
      </div>
      <div className="flex flex-wrap gap-x-4 gap-y-1 text-muted-foreground">
        <Key swatch={<span className="size-2.5 rounded-full" style={{ background: "var(--chart-1)" }} />}>Session</Key>
        <Key swatch={<span className="h-2.5 w-3 rounded-sm" style={{ background: "var(--status-warning)" }} />}>Care due</Key>
        <Key swatch={<span className="h-2.5 w-3 rounded-sm border bg-secondary" />}>Week without a session</Key>
        <Key swatch={<span className="h-3 border-l border-dashed border-foreground/50" />}>Today</Key>
      </div>
      <p className="text-muted-foreground">
        {sessions.length} sessions from {formatDate(sessions[0]!.date)}; the last one was {sinceLast === 0 ? "today" : `${days(sinceLast)} ago`}.
        {data.remindersSince !== null && ` Reminders are recorded since ${formatDayMonth(localParts(data.remindersSince).date)}.`}
      </p>
      {tip.node}
    </div>
  );
}
