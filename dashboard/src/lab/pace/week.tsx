import { TipRow, useTip } from "@/components/common";
import { MIN_USUAL_DAYS } from "@/lib/incomplete";
import { formatDate, formatWeekdayDay } from "@/lib/time";
import { cn } from "@/lib/utils";
import { DAY_END, DAY_START, minuteLabel, ticksUpTo, usualAt, verdictOf, weekPaces, type Pace, type PaceDay } from "./pace";
import { areaPath, linePath, samples, scaleOf, stepPoints, type Point, type Scale } from "./time-plot";
import { COLOR, Legend, PaceFrame, VERDICT, range, whole, type PaceProps } from "./view";

export const meta = {
  title: "This week, day by day",
  blurb: "The running total of each day of the week over its own usual range. All seven share one scale.",
};

export function Variant({ date }: PaceProps) {
  return (
    <PaceFrame date={date}>
      {({ data, pace }) => (
        <>
          <Legend
            items={[
              { label: "Brews", color: COLOR.day, shape: "line" },
              { label: "Middle half of that weekday", color: COLOR.band },
            ]}
          />
          <Week days={data.days} pace={pace} />
        </>
      )}
    </PaceFrame>
  );
}

function Week({ days, pace }: { days: PaceDay[]; pace: Pace }) {
  const tip = useTip();
  const week = weekPaces(days, pace.date, pace.minute);
  const top = ticksUpTo(Math.max(4, ...week.flatMap((d) => [d.pace.usualTotal.high, d.pace.count]))).at(-1)!;
  const scale = scaleOf(0, top);
  const soFar = week.filter((d) => d.state !== "future");
  const count = soFar.reduce((a, d) => a + d.pace.count, 0);
  const usual = soFar.reduce((a, d) => a + d.pace.usual.mid, 0);
  return (
    <div ref={tip.ref} className="relative">
      <div className="grid grid-cols-7 gap-1 sm:gap-2">
        {week.map((d) => {
          const { state, pace: p } = d;
          const known = p.reference.length >= MIN_USUAL_DAYS;
          const content = (
            <>
              <div className="mb-1 font-medium">{formatDate(p.date)}</div>
              {state !== "future" && (
                <TipRow label={state === "current" && !p.done ? `By ${minuteLabel(p.minute)}` : "Day total"} value={`${p.count} brews`} />
              )}
              {state === "current" && !p.done && <TipRow label="Median by then" value={whole(p.usual.mid)} />}
              <TipRow label="Median day total" value={whole(p.usualTotal.mid)} />
              <TipRow label="Middle half" value={range(p.usualTotal.low, p.usualTotal.high)} />
              {state !== "future" && known && <div className="mt-1">{VERDICT[verdictOf(p.count, p.usual)]}</div>}
              {p.incomplete && <div className="mt-1">Incomplete: brews are missing</div>}
            </>
          );
          return (
            <button
              key={p.date}
              type="button"
              data-tip-mark
              aria-label={`${formatDate(p.date)}: ${state === "future" ? "" : `${p.count} brews, `}median ${whole(p.usualTotal.mid)}`}
              className={cn(
                "min-w-0 cursor-default rounded-md py-1.5 text-center text-xs tabular-nums outline-offset-1 hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring sm:px-1.5",
                state === "current" && "bg-secondary",
              )}
              onPointerEnter={(e) => tip.show(e.currentTarget, content)}
              onPointerLeave={(e) => e.pointerType === "mouse" && tip.hide()}
              onFocus={(e) => tip.show(e.currentTarget, content)}
              onBlur={tip.hide}
              onClick={(e) => tip.show(e.currentTarget, content)}
            >
              <span className={cn("block text-muted-foreground", state === "current" && "font-semibold text-foreground")}>
                {formatWeekdayDay(p.date)
                  .split(" ")
                  .map((part) => (
                    <span key={part} className="max-sm:block">
                      {part}{" "}
                    </span>
                  ))}
              </span>
              <Spark pace={p} state={state} scale={scale} known={known} />
              <span className="block text-base font-semibold">{state === "future" ? "–" : p.count}</span>
              <span className="block text-muted-foreground">of {whole(p.usualTotal.mid)}</span>
            </button>
          );
        })}
      </div>
      <p className="mt-3 text-xs text-muted-foreground">
        {count} brews from Monday to this point, against {whole(usual)} usually. Under each day: brews, then the median for that weekday over the 12
        weeks before, incomplete days left out.
      </p>
      {tip.node}
    </div>
  );
}

function Spark({ pace, state, scale, known }: { pace: Pace; state: string; scale: Scale; known: boolean }) {
  const usual = known ? samples(DAY_START, DAY_END, 30).map((m) => ({ m, ...usualAt(pace.reference, m) })) : [];
  return (
    <svg viewBox="0 0 100 100" preserveAspectRatio="none" className="my-1.5 h-20 w-full overflow-visible" aria-hidden>
      <g className="[&_*]:[vector-effect:non-scaling-stroke]">
        {known && (
          <path d={areaPath(usual.map((u): Point => [u.m, u.high]), usual.map((u): Point => [u.m, u.low]), scale)} fill="color-mix(in oklab, var(--chart-other) 45%, var(--card))" />
        )}
        <line x1={0} x2={100} y1={100} y2={100} stroke="var(--baseline)" />
        {state !== "future" && (
          <path d={linePath(stepPoints(pace.minutes, pace.minute, (n) => n), scale)} fill="none" stroke={COLOR.day} strokeWidth={2} strokeLinejoin="round" />
        )}
      </g>
    </svg>
  );
}
