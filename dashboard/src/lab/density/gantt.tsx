import type { ReactNode } from "react";
import { TipRow } from "@/components/common";
import { formatClock, formatShortDate, localParts } from "@/lib/time";
import { daySecond, swarm, type DayEvents } from "./layout";
import { REASON_LABEL, blockSpans, machineSpans, totalSeconds, type BlockSpan, type MachineSpan, type MachineState } from "@/lib/machine/spans";
import { BrewDot, BrewTip, DayRow, DensityPanel, HourAxis, HourGrid, Legend, LegendItem, NowLine, ScrubRow, eventText, type Mark, type Plot } from "./shared";

export const meta = {
  title: "The machine's day",
  blurb:
    "When the machine was on, off (it switches itself off after an hour without a brew) or stopped until someone filled or emptied something, with the brews above. Machine state is known since 6 December.",
};

const STATE_LABEL: Record<MachineState, string> = { on: "On", off: "Off", care: "Care programme" };
const STATE_COLOR: Record<MachineState, string> = {
  on: "color-mix(in srgb, var(--status-good) 45%, var(--card))",
  off: "var(--baseline)",
  care: "var(--foreground)",
};
const BLOCK_COLOR = "var(--status-critical)";
const ABANDONED_COLOR = "color-mix(in srgb, var(--status-critical) 40%, var(--card))";

function duration(s: number): string {
  if (s < 90) return `${Math.round(s)} s`;
  const m = Math.round(s / 60);
  return m < 60 ? `${m} min` : `${Math.floor(m / 60)} h ${String(m % 60).padStart(2, "0")}`;
}

function stops(n: number): string {
  return `${n} ${n === 1 ? "stop" : "stops"}`;
}

function summary(on: number, blocks: BlockSpan[]): string {
  const fixed = blocks.filter((b) => !b.abandoned);
  const abandoned = blocks.length - fixed.length;
  const parts = [
    fixed.length > 0 && `${stops(fixed.length)} dealt with, ${duration(totalSeconds(fixed))} in all`,
    abandoned > 0 && `${stops(abandoned)} left until the machine switched off`,
  ].filter(Boolean);
  return `On for ${duration(on)}${parts.length ? `; ${parts.join("; ")}` : ""}.`;
}

function SpanTip({ title, span, now, children }: { title: string; span: { from: number; to: number }; now: number; children?: ReactNode }) {
  return (
    <div className="space-y-0.5">
      <div className="font-medium">{title}</div>
      <TipRow label="From" value={formatClock(span.from)} />
      <TipRow label="To" value={span.to === now ? "now" : formatClock(span.to)} />
      <TipRow label="Lasted" value={duration(span.to - span.from)} />
      {children}
    </div>
  );
}

function MachineRow({ plot, day, spans, blocks }: { plot: Plot; day: DayEvents; spans: MachineSpan[]; blocks: BlockSpan[] }) {
  const { x, lo, hi, data, plotWidth } = plot;
  const week = data.zoom === "week";
  const size = week ? (plotWidth > 700 ? 8 : 6) : plotWidth > 700 ? 12 : 9;
  const bar = week ? 8 : 20;
  const events = [...day.brews, ...day.care].sort((a, b) => a.ts - b.ts);
  const xs = events.map((e) => x(localParts(e.ts).secondOfDay));
  const ys = swarm(xs, size).map((level) => level * size);
  const above = Math.max(week ? 18 : 60, Math.ceil(Math.max(0, ...ys) + size + 4));
  const height = above + bar + 6;
  const cy = (i: number) => above - 2 - size / 2 - ys[i]!;
  const place = (s: { from: number; to: number }) => {
    const a = Math.max(x(lo * 3600), x(daySecond(s.from, day)));
    const b = Math.min(x(hi * 3600), x(daySecond(s.to, day)));
    return { a, width: b - a };
  };
  const spanMark = (s: { from: number; to: number }, text: string, content: () => ReactNode): Mark => {
    const { a, width } = place(s);
    return { x: a + width / 2, y: above + 2 + bar / 2, w: Math.max(width, 2), h: bar, text, content };
  };
  const visible = spans.filter((s) => place(s).width > 0);
  // Stops come first so that they win over the span they lie on.
  const marks: Mark[] = [
    ...events.map((e, i) => ({ x: xs[i]!, y: cy(i), w: size, h: size, text: eventText(e), content: () => <BrewTip e={e} /> })),
    ...blocks.map((b) => {
      const title = b.reasons.map((r) => REASON_LABEL[r]).join(", ");
      return spanMark(b, `${title} for ${duration(b.to - b.from)} from ${formatClock(b.from)}`, () => (
        <SpanTip title={title} span={b} now={data.now}>
          {b.abandoned && <div className="text-muted-foreground">Still unresolved when the machine switched off</div>}
        </SpanTip>
      ));
    }),
    ...visible.map((s) =>
      spanMark(s, `${STATE_LABEL[s.state]} from ${formatClock(s.from)}`, () => <SpanTip title={STATE_LABEL[s.state]} span={s} now={data.now} />),
    ),
  ];
  return (
    <DayRow plot={plot} day={day}>
      <ScrubRow id={day.date} label={`Machine and brews on ${formatShortDate(day.date)}`} marks={marks} width={plotWidth} height={height} scrub={plot.scrub}>
        <HourGrid plot={plot} height={above} />
        {visible.map((s) => {
          const { a, width } = place(s);
          return s.state === "off" ? (
            <rect key={s.from} x={a} y={above + 2 + bar / 2 - 1} width={width} height={2} fill={STATE_COLOR.off} />
          ) : (
            <rect key={s.from} x={a} y={above + 2} width={Math.max(1, width)} height={bar} rx={2} fill={STATE_COLOR[s.state]} />
          );
        })}
        {blocks.map((b) => {
          const { a, width } = place(b);
          return <rect key={b.from} x={a} y={above + 2} width={Math.max(1.5, width)} height={bar} fill={b.abandoned ? ABANDONED_COLOR : BLOCK_COLOR} />;
        })}
        {events.map((e, i) => (
          <BrewDot key={i} e={e} cx={xs[i]!} cy={cy(i)} size={size} />
        ))}
        <NowLine plot={plot} day={day} height={height} />
      </ScrubRow>
    </DayRow>
  );
}

function Bar({ color, thin = false }: { color: string; thin?: boolean }) {
  return <span className={`w-3 rounded-[2px] ${thin ? "h-0.5" : "h-2.5"}`} style={{ background: color }} />;
}

export function Variant() {
  return (
    <DensityPanel
      legend={
        <Legend series approx care>
          <LegendItem label="On">
            <Bar color={STATE_COLOR.on} />
          </LegendItem>
          <LegendItem label="Off">
            <Bar color={STATE_COLOR.off} thin />
          </LegendItem>
          <LegendItem label="Stopped, needs someone">
            <Bar color={BLOCK_COLOR} />
          </LegendItem>
          <LegendItem label="Same, left until it switched off">
            <Bar color={ABANDONED_COLOR} />
          </LegendItem>
          <LegendItem label="Care programme">
            <Bar color={STATE_COLOR.care} />
          </LegendItem>
        </Legend>
      }
    >
      {(plot) => {
        const { data } = plot;
        const rows = plot.days.map((day) => {
          const spans = machineSpans(data.signals, day.start, day.end, data.now);
          return { day, spans, blocks: blockSpans(data.signals, spans, data.now) };
        });
        const on = totalSeconds(rows.flatMap((r) => r.spans.filter((s) => s.state !== "off")));
        const blocks = rows.flatMap((r) => r.blocks);
        const known = rows.some((r) => r.spans.length > 0);
        return (
          <>
            <p className="pb-2 text-xs text-muted-foreground">
              {known
                ? summary(on, blocks)
                : "No machine state was recorded in this period."}
            </p>
            {rows.map((r) => (
              <MachineRow key={r.day.date} plot={plot} {...r} />
            ))}
            <HourAxis plot={plot} />
          </>
        );
      }}
    </DensityPanel>
  );
}
