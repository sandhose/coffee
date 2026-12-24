import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { TipRow, fmt, useTip } from "@/components/common";
import { gapsQuery } from "@/server/lab/rush";
import type { Bin } from "@/lib/rush";
import { Choice, tipProps } from "./parts";

export const meta = {
  title: "Time between brews",
  blurb: "Gaps between one brew and the next on the same day, Monday to Friday, as a share of all gaps.",
};

const HEIGHT = 170;

function edge(s: number, minutes: boolean): number {
  return minutes ? s / 60 : s;
}

/** A bin below a minute is labelled in seconds, any other in minutes. */
function inMinutes(b: Bin, minuteStamps: boolean): boolean {
  return minuteStamps || b.to === null || b.to > 60;
}

function binLabel(b: Bin, minuteStamps: boolean): string {
  const m = inMinutes(b, minuteStamps);
  return b.to === null ? `${edge(b.from, m)}+` : `${edge(b.from, m)}–${edge(b.to, m)}`;
}

function duration(s: number): string {
  return s < 120 ? `${Math.round(s)} s` : `${Math.round(s / 6) / 10} min`;
}

export function Variant() {
  const { data } = useSuspenseQuery(gapsQuery());
  const [mode, setMode] = useState<"between" | "idle">("between");
  const tip = useTip();
  const dist = mode === "idle" ? data.idle : data.between;
  const between = mode === "between";
  return (
    <div ref={tip.ref} className="relative">
      <Choice
        label="What to measure"
        value={mode}
        options={[
          { key: "between", label: "Finish to finish" },
          { key: "idle", label: "Machine idle" },
        ]}
        onChange={setMode}
      />
      {!dist || dist.total === 0 ? (
        <p className="mt-3 text-sm text-muted-foreground">No gaps recorded yet.</p>
      ) : (
        <>
          <p className="mt-3 text-sm">
            <strong className="font-semibold">{Math.round((dist.within / dist.total) * 100)}%</strong>{" "}
            {between
              ? "of brews finish within 2 minutes of the previous one"
              : "of brews start within 60 seconds of the previous one finishing"}
            {dist.medianS !== null && <>; the median gap is {duration(dist.medianS)}</>}.
          </p>
          <Bars bins={dist.bins} total={dist.total} withinS={dist.withinS} minuteStamps={between} tip={tip} />
          <p className="mt-3 text-xs text-muted-foreground">
            {fmt.format(dist.total)} gaps
            {between
              ? " since 10 August 2026; times before 7 December are to the minute. "
              : " since 7 December 2026, when brewing times became known. "}
            Each bar starts where the one before it ends.
          </p>
        </>
      )}
      {tip.node}
    </div>
  );
}

function Bars({
  bins,
  total,
  withinS,
  minuteStamps,
  tip,
}: {
  bins: Bin[];
  total: number;
  withinS: number;
  minuteStamps: boolean;
  tip: ReturnType<typeof useTip>;
}) {
  const max = Math.max(1, ...bins.map((b) => b.n));
  const queued = bins.filter((b) => b.to !== null && b.to <= withinS).length;
  const seconds = bins.filter((b) => !inMinutes(b, minuteStamps)).length;
  const columns = { gridTemplateColumns: `repeat(${bins.length}, minmax(0, 1fr))` };
  return (
    <div className="mt-3 text-xs tabular-nums">
      <div className="grid text-muted-foreground" style={columns}>
        <div className="border-b-2 border-[var(--chart-1)] pb-1 whitespace-nowrap" style={{ gridColumn: `1 / span ${queued}` }}>
          Queueing
        </div>
      </div>
      <div className="grid border-b border-[var(--baseline)]" style={{ ...columns, height: HEIGHT }}>
        {bins.map((b, i) => {
          const share = (b.n / total) * 100;
          const unit = inMinutes(b, minuteStamps) ? "min" : "s";
          const name = `${binLabel(b, minuteStamps)} ${unit}`;
          return (
            <div
              key={b.from}
              role="img"
              tabIndex={0}
              className="flex flex-col items-center justify-end hover:bg-muted/60"
              style={i < queued ? { background: "color-mix(in srgb, var(--chart-1) 8%, transparent)" } : undefined}
              {...tipProps(
                tip,
                <>
                  <div className="mb-1 font-medium">{name}</div>
                  <TipRow label="Gaps" value={fmt.format(b.n)} />
                  <TipRow label="Share" value={`${share.toFixed(1)}%`} />
                  <TipRow
                    label="This long or shorter"
                    value={`${((bins.slice(0, i + 1).reduce((sum, x) => sum + x.n, 0) / total) * 100).toFixed(1)}%`}
                  />
                </>,
                `${name}: ${b.n} gaps, ${share.toFixed(1)}%`,
              )}
            >
              <span className="mb-1">{share < 1 && b.n > 0 ? "<1" : Math.round(share)}%</span>
              <span
                className="w-3/5 max-w-6 rounded-t-[4px]"
                style={{ height: `${(b.n / max) * (HEIGHT - 28)}px`, background: i < queued ? "var(--chart-1)" : "var(--chart-other)" }}
              />
            </div>
          );
        })}
      </div>
      <div className="grid pt-1.5 text-center text-[11px] text-muted-foreground" style={columns} aria-hidden>
        {bins.map((b) => (
          <span key={b.from}>{b.to === null ? binLabel(b, minuteStamps) : `≤${edge(b.to, inMinutes(b, minuteStamps))}`}</span>
        ))}
        {seconds > 0 && <span style={{ gridColumn: `span ${seconds}` }}>seconds</span>}
        <span style={{ gridColumn: `span ${bins.length - seconds}` }}>minutes</span>
      </div>
    </div>
  );
}
