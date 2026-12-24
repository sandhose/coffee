import { useMemo } from "react";
import { useChartLink } from "@/components/timeline/link";
import { clockOf, toEntries } from "@/components/timeline/model";
import { viewOf } from "@/components/timeline/views";
import type { TimelineData, ViewKey } from "@/lib/types/timeline";
import { useNow } from "@/lib/use-now";
import { PeriodFrame, type DensityZoom } from "./shared";

const NOTHING_NEW: ReadonlySet<string> = new Set();

function Drawing({ data, view }: { data: TimelineData; view: ViewKey }) {
  const entries = useMemo(() => toEntries(data.events), [data.events]);
  const { link } = useChartLink(NOTHING_NEW);
  const now = useNow(data.now);
  const { View, Legend } = viewOf(data.zoom === "day" ? "day" : "week", view);
  return (
    <div className="space-y-3">
      <View data={data} entries={entries} {...clockOf(data, entries, now)} link={link} />
      <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
        <Legend data={data} />
      </div>
    </div>
  );
}

/** A drawing of the main page's timeline, on the period that this topic shows. `zoom` is set when it has only one. */
export function TimelineDrawing({ view, zoom }: { view: ViewKey; zoom?: DensityZoom }) {
  return <PeriodFrame zoom={zoom}>{(data) => <Drawing data={data} view={view} />}</PeriodFrame>;
}
