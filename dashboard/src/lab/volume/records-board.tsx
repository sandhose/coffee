import { useSuspenseQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { TipRow, fmt, useTip } from "@/components/common";
import { TimelineLink } from "@/components/timeline-link";
import { hourLabel } from "@/components/heatmap";
import { ESTIMATED, tipProps } from "@/components/volume";
import { codeName } from "@/lib/products";
import { addDays, formatDate, formatDayMonth, formatShortDate } from "@/lib/time";
import { formatLitres, mlOf } from "@/lib/volume";
import { volumeRecordsQuery } from "@/server/lab/volume";
import type { Pour, VolumeRecord } from "@/lib/volume-records";

export const meta = {
  title: "Volume records",
  promoted: "records" as const,
  blurb: "The five largest days, weeks and hours by litres poured, over complete days only. Hatched parts are estimated.",
};

export function Variant() {
  const { data } = useSuspenseQuery(volumeRecordsQuery());
  const tip = useTip();
  if (!data.days.length) return <p className="text-sm text-muted-foreground">No complete day yet.</p>;
  return (
    <div ref={tip.ref} className="relative grid gap-x-6 gap-y-5 sm:grid-cols-2">
      <Ranking title="Biggest days" records={data.days} tip={tip} name={(r) => <TimelineLink className="underline-offset-2 hover:underline" date={r.date}>{formatShortDate(r.date)}</TimelineLink>} />
      <Ranking
        title="Biggest weeks"
        records={data.weeks}
        tip={tip}
        name={(r) => (
          <TimelineLink className="underline-offset-2 hover:underline" date={r.date} week>
            {formatDayMonth(r.date)} – {formatDayMonth(addDays(r.date, 6))}
          </TimelineLink>
        )}
      />
      <Ranking
        title="Biggest hours"
        records={data.hours}
        tip={tip}
        name={(r) => (
          <TimelineLink className="underline-offset-2 hover:underline" date={r.date}>
            {formatDayMonth(r.date)}, {hourLabel(r.hour!)}–{hourLabel(r.hour! + 1)}
          </TimelineLink>
        )}
      />
      <div>
        <h4 className="mb-2 text-xs font-medium">Biggest single pours</h4>
        <div className="space-y-2">
          {data.coffee && <SinglePour label="Coffee, one cup" pour={data.coffee} />}
          {data.water && <SinglePour label="Hot water" pour={data.water} />}
        </div>
      </div>
      {tip.node}
    </div>
  );
}

function SinglePour({ label, pour }: { label: string; pour: Pour }) {
  return (
    <div>
      <div className="text-xs text-muted-foreground">{label}</div>
      <div className="text-xl font-semibold tabular-nums">{fmt.format(pour.ml)} ml</div>
      <div className="text-xs text-muted-foreground">
        {codeName(pour.code)}, <TimelineLink className="underline-offset-2 hover:underline" date={pour.date}>{formatDate(pour.date)}</TimelineLink>
      </div>
    </div>
  );
}

function Ranking({ title, records, name, tip }: { title: string; records: VolumeRecord[]; name: (r: VolumeRecord) => ReactNode; tip: ReturnType<typeof useTip> }) {
  const max = Math.max(1, ...records.map(mlOf));
  return (
    <div>
      <h4 className="mb-2 text-xs font-medium">{title}</h4>
      <ol className="space-y-1.5 text-xs tabular-nums">
        {records.map((r) => (
          <li key={`${r.date} ${r.hour ?? ""}`}>
            <div className="flex justify-between gap-2">
              {name(r)}
              <span className="font-medium">{formatLitres(mlOf(r), mlOf(r) < 10_000 ? 2 : 1)}</span>
            </div>
            <div
              role="img"
              tabIndex={0}
              className="mt-0.5 flex h-2 gap-px"
              style={{ width: `${(mlOf(r) / max) * 100}%` }}
              {...tipProps(
                tip,
                <>
                  <TipRow label="Poured" value={formatLitres(mlOf(r), 2)} />
                  <TipRow label="of which estimated" value={formatLitres(r.estimated, 2)} />
                  <TipRow label="Brews" value={fmt.format(r.brews)} />
                </>,
                `${formatLitres(mlOf(r), 2)} in ${r.brews} brews`,
              )}
            >
              <span className="rounded-l-[2px]" style={{ flex: r.recorded, background: "var(--chart-1)" }} />
              {r.estimated > 0 && <span className="rounded-r-[2px]" style={{ flex: r.estimated, background: ESTIMATED }} />}
            </div>
          </li>
        ))}
      </ol>
    </div>
  );
}
