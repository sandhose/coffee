import { TipRow, fmt1, useTip } from "@/components/common";
import { cn } from "@/lib/utils";
import { hourPaces, ticksUpTo, type HourPace, type Pace } from "./pace";
import { Basis, COLOR, Legend, PaceFrame, range, type PaceProps } from "./view";

export const meta = {
  title: "Hour by hour",
  blurb: "Brews in each hour, in front of the average for that hour on the same weekday. Hours to come show the average only.",
};

export function Variant({ date }: PaceProps) {
  return (
    <PaceFrame date={date}>
      {({ pace, dayLabel, weekday }) => (
        <>
          <Legend
            items={[
              { label: dayLabel, color: COLOR.day },
              { label: `Average ${weekday}`, color: COLOR.band },
            ]}
          />
          <Hours pace={pace} dayLabel={dayLabel} />
          <Basis pace={pace} weekday={weekday}>
            The first bar includes anything before 08:00 and the last anything after 20:00.
          </Basis>
        </>
      )}
    </PaceFrame>
  );
}

const clock = (h: number) => `${String(h).padStart(2, "0")}:00`;

function hourSpan(hours: HourPace[], i: number): string {
  const { hour } = hours[i]!;
  if (i === 0) return `Before ${clock(hour + 1)}`;
  if (i === hours.length - 1) return `From ${clock(hour)}`;
  return `${clock(hour)}–${clock(hour + 1)}`;
}

function Hours({ pace, dayLabel }: { pace: Pace; dayLabel: string }) {
  const tip = useTip();
  const hours = hourPaces(pace);
  const ticks = ticksUpTo(Math.max(2, ...hours.flatMap((h) => [h.count, h.mean])));
  const top = ticks.at(-1)!;
  const describe = (h: HourPace, i: number) => (
    <>
      <div className="mb-1 font-medium">{hourSpan(hours, i)}</div>
      {h.state !== "future" && <TipRow label={h.state === "current" ? `${dayLabel}, so far` : dayLabel} value={h.count} />}
      <TipRow label="Average" value={fmt1.format(h.mean)} />
      <TipRow label="Middle half" value={range(h.low, h.high)} />
    </>
  );
  return (
    <div ref={tip.ref} className="relative text-xs tabular-nums text-muted-foreground">
      <div className="flex pt-2">
        <div className="relative w-7 shrink-0" aria-hidden>
          {ticks.map((t) => (
            <span key={t} className="absolute right-2 translate-y-1/2" style={{ bottom: `${(t / top) * 100}%` }}>
              {t}
            </span>
          ))}
        </div>
        <div className="relative flex h-48 min-w-0 flex-1">
          {ticks.map((t) => (
            <div
              key={t}
              aria-hidden
              className="absolute inset-x-0 border-t"
              style={{ bottom: `${(t / top) * 100}%`, borderColor: t === 0 ? "var(--baseline)" : "var(--grid)" }}
            />
          ))}
          {hours.map((h, i) => (
            <button
              key={h.hour}
              type="button"
              data-tip-mark
              aria-label={`${hourSpan(hours, i)}: ${h.state === "future" ? "" : `${h.count} brews, `}average ${fmt1.format(h.mean)}`}
              className="group relative h-full min-w-0 flex-1 cursor-default outline-none"
              onPointerEnter={(e) => tip.show(e.currentTarget, describe(h, i))}
              onPointerLeave={(e) => e.pointerType === "mouse" && tip.hide()}
              onFocus={(e) => tip.show(e.currentTarget, describe(h, i))}
              onBlur={tip.hide}
              onClick={(e) => tip.show(e.currentTarget, describe(h, i))}
            >
              <span className="absolute inset-0 rounded-sm bg-foreground/5 opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100" />
              <span
                className="absolute inset-x-[10%] bottom-0 mx-auto max-w-10 rounded-t-[4px]"
                style={{ height: `${(h.mean / top) * 100}%`, background: COLOR.band }}
              />
              {h.count > 0 && (
                <span
                  className="absolute inset-x-[28%] bottom-0 mx-auto max-w-5 rounded-t-[4px]"
                  style={{ height: `${(h.count / top) * 100}%`, background: COLOR.day }}
                />
              )}
            </button>
          ))}
        </div>
      </div>
      <div className="ml-7 mt-1.5 flex" aria-hidden>
        {hours.map((h, i) => (
          <span key={h.hour} className={cn("min-w-0 flex-1 text-center", h.state === "current" && "font-semibold text-foreground")}>
            <span className={cn(i % 2 === 1 && h.state !== "current" && "max-sm:invisible")}>{String(h.hour).padStart(2, "0")}</span>
          </span>
        ))}
      </div>
      {tip.node}
    </div>
  );
}
