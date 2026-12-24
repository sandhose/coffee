import { TipRow } from "@/components/common";
import { countBy, minuteLabel, usualAt, type Pace } from "@/lib/pace";
import { TimePlot, areaPath, linePath, samples, scaleOf, type Point } from "@/components/today/time-plot";
import { Basis, COLOR, Legend, range, whole } from "@/components/today/parts";
import { PaceFrame } from "./view";

export const meta = {
  title: "Ahead or behind",
  blurb: "Brews more or fewer than a usual day had by the same time. Zero is the median day on the same weekday.",
};

const signed = (n: number) => (Math.round(n) > 0 ? `+${Math.round(n)}` : String(Math.round(n)).replace("-", "−"));

function gapText(gap: number): string {
  const n = Math.round(gap);
  return n === 0 ? "level" : `${Math.abs(n)} ${n > 0 ? "ahead" : "behind"}`;
}

export function Variant() {
  return (
    <PaceFrame>
      {({ pace, dayLabel, isToday, weekday }) => (
        <>
          <Legend
            items={[
              { label: dayLabel, color: COLOR.day, shape: "line" },
              { label: `Middle half of ${weekday}s`, color: COLOR.band },
            ]}
          />
          <Difference pace={pace} dayLabel={dayLabel} weekday={weekday} markerLabel={isToday ? "Now" : "As of"} />
          <Basis pace={pace} weekday={weekday}>
            Inside the grey area the day is within the usual range.
          </Basis>
        </>
      )}
    </PaceFrame>
  );
}

/** Symmetric ticks around zero covering `reach`. */
function ticksAround(reach: number): number[] {
  const step = [2, 5, 10, 20, 25, 50].find((s) => reach / s <= 2) ?? Math.ceil(reach / 2);
  return reach > step ? [-2 * step, -step, 0, step, 2 * step] : [-step, 0, step];
}

function Difference({ pace, dayLabel, weekday, markerLabel }: { pace: Pace; dayLabel: string; weekday: string; markerLabel: string }) {
  const { reference, minute, count, minutes, from, to } = pace;
  const usual = samples(from, to, 5).map((m) => ({ m, ...usualAt(reference, m) }));
  const gapAt = (n: number, m: number) => n - usualAt(reference, m).mid;
  const gaps = samples(from, Math.max(minute, from), 5).map((m): Point => [m, gapAt(countBy(minutes, m), m)]);
  const ticks = ticksAround(Math.max(2, ...usual.flatMap((u) => [u.high - u.mid, u.mid - u.low]), ...gaps.map(([, g]) => Math.abs(g))));
  const scale = scaleOf(ticks[0]!, ticks.at(-1)!, pace);
  const gap = gapAt(count, minute);
  return (
    <div className="pt-5">
      <TimePlot
        span={pace}
        ticks={ticks}
        tickLabel={signed}
        scale={scale}
        marker={pace.done ? null : minute}
        markerLabel={`${markerLabel} ${minuteLabel(minute)}, ${gapText(gap)}`}
        label={`Difference from a median ${weekday}. ${dayLabel}: ${gapText(gap)} at ${minuteLabel(minute)}.`}
        describe={(m) => {
          const u = usualAt(reference, m);
          const n = countBy(minutes, m);
          return (
            <>
              <div className="mb-1 font-medium">
                By {minuteLabel(m)}
                {m <= minute && `: ${gapText(n - u.mid)}`}
              </div>
              {m <= minute && <TipRow label={dayLabel} value={`${n} brews`} />}
              <TipRow label={`Median ${weekday}`} value={whole(u.mid)} />
              <TipRow label="Middle half" value={range(u.low, u.high)} />
            </>
          );
        }}
      >
        <path d={areaPath(usual.map((u): Point => [u.m, u.high - u.mid]), usual.map((u): Point => [u.m, u.low - u.mid]), scale)} fill={COLOR.band} />
        <line x1={0} x2={100} y1={scale.y(0)} y2={scale.y(0)} stroke={COLOR.usual} strokeWidth={1.5} />
        <path d={linePath(gaps, scale)} fill="none" stroke={COLOR.day} strokeWidth={2.5} strokeLinejoin="round" />
      </TimePlot>
    </div>
  );
}
