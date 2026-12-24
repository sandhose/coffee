import { TipRow } from "@/components/common";
import { DAY_END, DAY_START, countBy, minuteLabel, projectAt, ticksUpTo, usualAt, type Pace } from "./pace";
import { TimePlot, areaPath, linePath, samples, scaleOf, stepPoints, type Point } from "./time-plot";
import { Basis, COLOR, Legend, PaceFrame, range, whole, type PaceProps } from "./view";

export const meta = {
  title: "Running total",
  blurb: "Brews so far through the day, over the running total of a normal day on the same weekday.",
};

export function Variant({ date }: PaceProps) {
  return (
    <PaceFrame date={date}>
      {({ pace, dayLabel, isToday, weekday }) => (
        <>
          <Legend
            items={[
              { label: dayLabel, color: COLOR.day, shape: "line" },
              { label: `Median ${weekday}`, color: COLOR.usual, shape: "line" },
              { label: `Middle half of ${weekday}s`, color: COLOR.band },
              ...(pace.done ? [] : [{ label: "Likely from here", color: COLOR.expected }]),
            ]}
          />
          <Curve pace={pace} dayLabel={dayLabel} weekday={weekday} markerLabel={isToday ? "Now" : "As of"} />
          <Basis pace={pace} weekday={weekday}>
            {!pace.done && "The likely range is where 8 in 10 of them would have ended from here, adjusted to the pace so far. "}
            Brews before 08:00 are counted at 08:00, and those after 20:00 at 20:00.
          </Basis>
        </>
      )}
    </PaceFrame>
  );
}

function Curve({ pace, dayLabel, weekday, markerLabel }: { pace: Pace; dayLabel: string; weekday: string; markerLabel: string }) {
  const { reference, minute, count, done, expected, usualTotal } = pace;
  const ticks = ticksUpTo(Math.max(usualTotal.high, expected.high, 4));
  const scale = scaleOf(0, ticks.at(-1)!);
  const usual = samples(DAY_START, DAY_END).map((m) => ({ m, ...usualAt(reference, m) }));
  const ahead = done ? [] : samples(minute, DAY_END).map((m) => ({ m, ...projectAt(reference, count, minute, m) }));
  const line = (rows: { m: number; low: number; mid: number; high: number }[], key: "low" | "mid" | "high") =>
    rows.map((r): Point => [r.m, r[key]]);

  return (
    <div className="pt-5">
      <TimePlot
        ticks={ticks}
        scale={scale}
        marker={done ? null : minute}
        markerLabel={`${markerLabel} ${minuteLabel(minute)}`}
        endLabels={[
          { value: usualTotal.mid, text: `${whole(usualTotal.mid)} normal` },
          { value: expected.mid, text: done ? `${count} brews` : `${whole(expected.mid)} likely` },
        ]}
        label={`Running total of brews. ${dayLabel}: ${count} by ${minuteLabel(minute)}; a median ${weekday} has ${whole(pace.usual.mid)}.`}
        describe={(m) => {
          const u = usualAt(reference, m);
          const p = projectAt(reference, count, minute, m);
          return (
            <>
              <div className="mb-1 font-medium">By {minuteLabel(m)}</div>
              {m <= minute ? (
                <TipRow label={dayLabel} value={countBy(pace.minutes, m)} />
              ) : (
                <TipRow label={`${dayLabel}, likely`} value={`${whole(p.mid)} (${range(p.low, p.high)})`} />
              )}
              <TipRow label={`Median ${weekday}`} value={whole(u.mid)} />
              <TipRow label="Middle half" value={range(u.low, u.high)} />
            </>
          );
        }}
      >
        <path d={areaPath(line(usual, "high"), line(usual, "low"), scale)} fill={COLOR.band} />
        {!done && <path d={areaPath(line(ahead, "high"), line(ahead, "low"), scale)} fill={COLOR.day} fillOpacity={0.28} />}
        <path d={linePath(line(usual, "mid"), scale)} fill="none" stroke={COLOR.usual} strokeWidth={1.5} />
        {!done && <path d={linePath(line(ahead, "mid"), scale)} fill="none" stroke={COLOR.day} strokeWidth={2} strokeDasharray="5 4" />}
        <path d={linePath(stepPoints(pace.minutes, minute, (n) => n), scale)} fill="none" stroke={COLOR.day} strokeWidth={2.5} strokeLinejoin="round" />
      </TimePlot>
    </div>
  );
}
