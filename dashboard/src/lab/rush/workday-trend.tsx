import { useSuspenseQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useState, type PointerEvent } from "react";
import { TipRow, fmt1, useTip } from "@/components/common";
import { addDays, addMonths, daysBetween, formatDate } from "@/lib/time";
import { trendQuery, type WorkdayTrend } from "@/server/lab/rush";
import { datePosition } from "@/lib/rush";

export const meta = {
  title: "Brews per workday, month by month",
  blurb: "Each dot is one Monday to Friday; the line across a month is its average since the 1st, over complete days only. Public holidays are included.",
};

const HEIGHT = 200;
const TICK = 20;

const monthName = new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", month: "short" });
const monthLong = new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", month: "long", year: "numeric" });

export function Variant() {
  const { data } = useSuspenseQuery(trendQuery());
  const navigate = useNavigate();
  const tip = useTip();
  const [near, setNear] = useState<string | null>(null);
  const next = addDays(data.today, 1);
  const top = Math.ceil(Math.max(TICK, ...data.days.map((d) => d.brews)) / TICK) * TICK;
  const ticks = Array.from({ length: top / TICK + 1 }, (_, i) => i * TICK);
  const x = (date: string) => datePosition(date, data.first, next) * 100;
  const y = (brews: number) => (1 - brews / top) * 100;

  const nearest = (e: PointerEvent<HTMLElement>) => {
    const box = e.currentTarget.getBoundingClientRect();
    let best: { day: WorkdayTrend["days"][number]; distance: number } | null = null;
    for (const day of data.days) {
      const dx = box.left + (x(day.date) / 100) * box.width - e.clientX;
      const dy = box.top + (y(day.brews) / 100) * box.height - e.clientY;
      const distance = Math.hypot(dx, dy);
      if (!best || distance < best.distance) best = { day, distance };
    }
    return best?.day ?? null;
  };
  const point = (e: PointerEvent<HTMLElement>) => {
    const day = nearest(e);
    if (!day) return;
    setNear(day.date);
    const mark = e.currentTarget.querySelector(`[data-day="${day.date}"]`);
    if (mark) tip.show(mark, <DayTip day={day} today={data.today} />);
  };

  return (
    <div ref={tip.ref} className="relative text-xs tabular-nums">
      <div className="flex gap-2">
        <div className="relative w-5 shrink-0 text-muted-foreground" style={{ height: HEIGHT }} aria-hidden>
          {ticks.map((t) => (
            <span key={t} className="absolute right-0 -translate-y-1/2" style={{ top: `${y(t)}%` }}>
              {t}
            </span>
          ))}
        </div>
        <div className="min-w-0 flex-1">
          <div
            data-tip-mark
            className="relative cursor-pointer"
            style={{ height: HEIGHT }}
            onPointerMove={point}
            onPointerDown={point}
            onPointerLeave={(e) => {
              if (e.pointerType !== "mouse") return;
              setNear(null);
              tip.hide();
            }}
            onClick={(e) => {
              if (near && (e.nativeEvent as globalThis.PointerEvent).pointerType === "mouse") {
                void navigate({ to: "/", hash: "timeline", search: { zoom: "day", date: near } });
              }
            }}
          >
            {ticks.map((t) => (
              <span
                key={t}
                aria-hidden
                className="absolute inset-x-0 h-px"
                style={{ top: `${y(t)}%`, background: t === 0 ? "var(--baseline)" : "var(--grid)" }}
              />
            ))}
            {data.days.map((d) => (
              <span
                key={d.date}
                data-day={d.date}
                className="absolute size-1.5 -translate-x-1/2 -translate-y-1/2 rounded-full border border-[var(--chart-1)]"
                style={{
                  left: `${x(d.date)}%`,
                  top: `${y(d.brews)}%`,
                  background: d.complete ? "var(--chart-1)" : "var(--card)",
                  opacity: near === null || near === d.date ? (near ? 1 : 0.55) : 0.3,
                  scale: near === d.date ? "1.8" : undefined,
                }}
              />
            ))}
            {data.months.map((m) => {
              const { left, width } = monthSpan(m.month, data.first, next);
              return (
                <span
                  key={m.month}
                  aria-hidden
                  className="absolute h-[3px] -translate-y-1/2 rounded-full bg-foreground ring-2 ring-card"
                  style={{ left: `calc(${left}% + 3px)`, width: `calc(${width}% - 6px)`, top: `${y(m.mean)}%` }}
                />
              );
            })}
          </div>
          <div className="relative mt-2 h-9">
            {data.months.map((m) => {
              const { left, width } = monthSpan(m.month, data.first, next);
              const date = new Date(`${m.month}T00:00:00Z`);
              return (
                <div
                  key={m.month}
                  className="absolute text-center"
                  style={{ left: `${left}%`, width: `${width}%` }}
                  title={`${monthLong.format(date)}: ${fmt1.format(m.mean)} brews per workday, over ${m.days} workdays`}
                >
                  <div className="text-muted-foreground">{monthName.format(date)}</div>
                  <div className="text-sm font-semibold">{fmt1.format(m.mean)}</div>
                </div>
              );
            })}
          </div>
        </div>
      </div>
      <p className="mt-2 text-muted-foreground">
        Hollow dots are left out of the averages: today, and {data.days.filter((d) => !d.complete && d.date !== data.today).length} incomplete days, with brews missing.
      </p>
      {tip.node}
    </div>
  );
}

/** The part of a month that lies in [first, next), in percent of that range. */
function monthSpan(month: string, first: string, next: string): { left: number; width: number } {
  const end = addMonths(month, 1);
  const from = month > first ? month : first;
  const to = end < next ? end : next;
  const days = daysBetween(first, next);
  return { left: (daysBetween(first, from) / days) * 100, width: (daysBetween(from, to) / days) * 100 };
}

function DayTip({ day, today }: { day: WorkdayTrend["days"][number]; today: string }) {
  return (
    <>
      <div className="mb-1 font-medium">{formatDate(day.date)}</div>
      <TipRow label="Brews" value={day.brews} />
      {!day.complete && (
        <div className="mt-1 text-muted-foreground">{day.date === today ? "Not over yet" : "Incomplete, brews are missing"}</div>
      )}
    </>
  );
}
