import { TipRow, useTip } from "@/components/common";
import { minuteLabel, ticksUpTo, usualTimeOf, verdictOf, type Band, type Pace } from "./pace";
import { Basis, COLOR, PaceFrame, VERDICT, range, whole, type PaceProps } from "./view";

export const meta = {
  title: "At a glance",
  blurb: "One number, what is normal by this time, and where the day is likely to end.",
};

export function Variant({ date }: PaceProps) {
  return (
    <PaceFrame date={date}>
      {({ pace, weekday, isToday }) => (
        <>
          <Glance pace={pace} weekday={weekday} isToday={isToday} />
          <Basis pace={pace} weekday={weekday}>
            The grey zone holds the middle half of them and the line marks the median.
            {!pace.done && " The likely total is an estimate from the pace so far; the pale bar is its range."}
          </Basis>
        </>
      )}
    </PaceFrame>
  );
}

function Glance({ pace, weekday, isToday }: { pace: Pace; weekday: string; isToday: boolean }) {
  const { count, usual, usualTotal, expected, done, minute } = pace;
  const at = minuteLabel(minute);
  const reached = done ? null : usualTimeOf(pace.reference, count);
  const top = ticksUpTo(Math.max(4, usualTotal.high, expected.high)).at(-1)!;
  const verdict = done ? verdictOf(count, usualTotal) : verdictOf(count, usual);
  return (
    <div>
      <div className="flex flex-wrap items-end gap-x-3">
        <span className="text-5xl font-semibold leading-none">{count}</span>
        <span className="text-sm text-muted-foreground">
          {count === 1 ? "brew" : "brews"} {done ? "in the day" : isToday ? "so far" : `by ${at}`}
        </span>
      </div>
      <p className="mt-3 text-sm">
        {done ? `A normal ${weekday} has ${whole(usualTotal.mid)}.` : `Normally ${whole(usual.mid)} by ${at} on a ${weekday}.`} {VERDICT[verdict]}.
        {reached !== null && verdict === "below" && ` A normal ${weekday} gets to ${count} at ${minuteLabel(reached)}.`}
      </p>
      <div className="mt-5 space-y-4">
        {!done && <Bullet label={`By ${at}`} value={count} text={String(count)} usual={usual} top={top} />}
        <Bullet
          label={done ? "Day total" : "Likely day total"}
          value={done ? count : null}
          spread={done ? undefined : expected}
          floor={count}
          text={done ? String(count) : `about ${whole(expected.mid)} (${range(expected.low, expected.high)})`}
          usual={usualTotal}
          top={top}
        />
      </div>
    </div>
  );
}

function Bullet({
  label,
  value,
  spread,
  floor = 0,
  text,
  usual,
  top,
}: {
  label: string;
  value: number | null;
  spread?: Band;
  /** Brews already made, drawn solid under a projection. */
  floor?: number;
  text: string;
  usual: Band;
  top: number;
}) {
  const tip = useTip();
  const pct = (v: number) => `${(v / top) * 100}%`;
  const describe = (
    <>
      <div className="mb-1 font-medium">{label}</div>
      <TipRow label="This day" value={text} />
      <TipRow label="Median" value={whole(usual.mid)} />
      <TipRow label="Middle half" value={range(usual.low, usual.high)} />
    </>
  );
  const solid = value ?? floor;
  return (
    <div>
      <div className="mb-1 flex justify-between gap-3 text-xs tabular-nums text-muted-foreground">
        <span>
          {label}: <span className="font-medium text-foreground">{text}</span>
        </span>
        <span>normally {range(usual.low, usual.high)}</span>
      </div>
      <div ref={tip.ref} className="relative">
        <button
          type="button"
          data-tip-mark
          aria-label={`${label}: ${text}, normally ${range(usual.low, usual.high)}`}
          className="relative block h-7 w-full cursor-default rounded-[4px] bg-secondary outline-offset-2 focus-visible:outline-2 focus-visible:outline-ring"
          onPointerEnter={(e) => tip.show(e.currentTarget, describe)}
          onPointerLeave={(e) => e.pointerType === "mouse" && tip.hide()}
          onFocus={(e) => tip.show(e.currentTarget, describe)}
          onBlur={tip.hide}
          onClick={(e) => tip.show(e.currentTarget, describe)}
        >
          <span
            className="absolute inset-y-0"
            style={{ left: pct(usual.low), width: pct(usual.high - usual.low), background: "color-mix(in oklab, var(--chart-other) 45%, var(--card))" }}
          />
          {spread && (
            <span
              className="absolute inset-y-2 rounded-r-[4px]"
              style={{ left: pct(spread.low), width: pct(spread.high - spread.low), background: "color-mix(in oklab, var(--chart-1) 45%, var(--card))" }}
            />
          )}
          <span className="absolute inset-y-2 left-0 rounded-r-[4px]" style={{ width: pct(solid), background: COLOR.day }} />
          {spread && <span className="absolute inset-y-2 -ml-px w-0.5" style={{ left: pct(spread.mid), background: COLOR.day }} />}
          <span className="absolute -inset-y-0.5 -ml-px w-0.5 bg-foreground" style={{ left: pct(usual.mid) }} />
        </button>
        {tip.node}
      </div>
    </div>
  );
}
