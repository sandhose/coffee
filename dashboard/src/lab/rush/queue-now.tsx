import { useSuspenseQuery } from "@tanstack/react-query";
import { useTip } from "@/components/common";
import { codeName, seriesColor } from "@/lib/products";
import { formatClock, formatRelative, localParts } from "@/lib/time";
import { useNow } from "@/lib/use-now";
import { rushNowQuery } from "@/server/lab/rush";
import { DAY_FROM_H, DAY_TO_H, LAST_HOUR_S, NOW_SLOT_S, RECENT_S, expectedInWindow, rightNow, type Pace } from "./core";
import { BrewTip, tipProps } from "./parts";

export const meta = {
  title: "At the machine right now",
  blurb: "Brews in the last 10 minutes against what is usual at this time of day. Updates on its own.",
};

const PACE: Record<Pace, { label: string; color: string }> = {
  quiet: { label: "Quiet", color: "var(--chart-other)" },
  light: { label: "A few people", color: "var(--seq-3)" },
  busy: { label: "Busy", color: "var(--seq-5)" },
  rush: { label: "Rush", color: "var(--seq-7)" },
};

const LANE_PX = 14;

export function Variant() {
  const { data } = useSuspenseQuery(rushNowQuery());
  const now = useNow(data.now);
  const tip = useTip();
  const state = rightNow(data.latest, now);
  const { hour, secondOfDay } = localParts(now);
  const usual = hour >= DAY_FROM_H && hour < DAY_TO_H && data.days > 0 ? expectedInWindow(data.profile, NOW_SLOT_S, secondOfDay) : null;
  const kind = data.workday ? "workday" : "weekend day";
  const scale = Math.max(8, state.recent, Math.ceil(usual ?? 0));
  const strip = data.latest.filter((b) => b.ts > now - LAST_HOUR_S);
  const x = (ts: number) => `${(1 - Math.max(0, now - ts) / LAST_HOUR_S) * 100}%`;
  const pace = PACE[state.pace];
  return (
    <div ref={tip.ref} className="relative">
      <div className="flex flex-wrap items-baseline justify-between gap-x-4">
        <div className="flex items-center gap-2 text-2xl font-semibold sm:text-3xl" role="status">
          <span aria-hidden className="size-3 rounded-full" style={{ background: pace.color }} />
          {pace.label}
        </div>
        <div className="text-sm text-muted-foreground">
          {state.last ? `Last brew ${formatRelative(state.last.ts, now)}` : "No brew recorded yet"}
        </div>
      </div>
      <p className="mt-1 text-sm">
        {state.run
          ? `${state.run.brews} brews in a row since ${formatClock(state.run.start)}, never more than 2 minutes apart.`
          : `${state.recent === 0 ? "No brews" : state.recent === 1 ? "1 brew" : `${state.recent} brews`} in the last 10 minutes.`}
      </p>

      <div className="relative mt-5 h-3 rounded-full bg-muted" aria-hidden>
        <div className="h-full rounded-full" style={{ width: `${(state.recent / scale) * 100}%`, background: pace.color }} />
        {usual !== null && (
          <span className="absolute -inset-y-1 w-0.5 -translate-x-1/2 bg-foreground ring-2 ring-card" style={{ left: `${(usual / scale) * 100}%` }} />
        )}
      </div>
      <div className="mt-1.5 flex justify-between text-[11px] tabular-nums text-muted-foreground" aria-hidden>
        <span>0</span>
        <span>{scale} brews in 10 min</span>
      </div>
      <p className="mt-1 text-xs text-muted-foreground">
        {usual === null ? (
          `No usual figure outside ${DAY_FROM_H}:00–${DAY_TO_H}:00.`
        ) : (
          <>
            <span aria-hidden className="mr-1.5 inline-block h-3 w-0.5 bg-foreground align-middle" />
            Usual at {formatClock(now)} on a {kind}: {usual.toFixed(1)}, averaged over the last {data.days}{" "}
            {data.workday ? "workdays" : "weekend days"}.
          </>
        )}
      </p>

      <h4 className="mt-5 text-xs font-medium">Last hour</h4>
      <div className="relative mt-1 h-9 overflow-hidden rounded-sm border-b border-[var(--baseline)]">
        <span aria-hidden className="absolute inset-y-0 right-0 bg-muted" style={{ width: `${(RECENT_S / LAST_HOUR_S) * 100}%` }} />
        {strip.map((b, i) => (
          <span
            key={`${b.ts}-${i}`}
            role="img"
            tabIndex={0}
            className="absolute bottom-0 flex h-7 justify-center"
            style={{ left: `min(calc(100% - ${LANE_PX / 2}px), ${x(b.ts)})`, width: LANE_PX, marginLeft: -LANE_PX / 2 }}
            {...tipProps(tip, <BrewTip brew={b} />, `${codeName(b.code)}, ${formatClock(b.ts)}`)}
          >
            <span className="h-full w-1.5 rounded-t-[3px] ring-1 ring-card" style={{ background: seriesColor(b.code) }} />
          </span>
        ))}
        {strip.length === 0 && (
          <span className="absolute inset-0 flex items-center text-xs text-muted-foreground">No brews in the last hour</span>
        )}
      </div>
      <div className="mt-1 flex justify-between text-[11px] tabular-nums text-muted-foreground" aria-hidden>
        <span>{formatClock(now - LAST_HOUR_S)}</span>
        <span>{formatClock(now - LAST_HOUR_S / 2)}</span>
        <span>now</span>
      </div>
      {tip.node}
    </div>
  );
}
