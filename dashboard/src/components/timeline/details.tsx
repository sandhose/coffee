import { seriesColor } from "@/lib/products";
import { formatClock, formatDate, formatShortDate } from "@/lib/time";
import { cn } from "@/lib/utils";
import { Swatch, TipRow, fmt1 } from "../common";
import type { Entry } from "./model";

export function eventTime(e: Entry): string {
  return `${e.approx ? "~" : ""}${formatClock(e.ts, e.exact && !e.approx)}`;
}

export function truncatedNote(e: Entry): string {
  return `Recorded as ${e.durationS} s: the monitor joined after the brew had started`;
}

export function ProductName({ e }: { e: Entry }) {
  return (
    <span className="flex items-center gap-2 whitespace-nowrap">
      {e.care ? <Swatch color="" shape="diamond" /> : <Swatch color={seriesColor(e.code)} />}
      {e.name}
      {e.n > 1 && <span className="text-muted-foreground">×{e.n}</span>}
    </span>
  );
}

function EventDetails({ e, withDate }: { e: Entry; withDate: boolean }) {
  return (
    <div className="space-y-0.5">
      <div className="font-medium">
        <ProductName e={e} />
      </div>
      <TipRow label="Time" value={`${withDate ? `${formatDate(e.date)} ` : ""}${eventTime(e)}`} />
      {e.cups > 1 && <TipRow label="Cups" value={e.cups} />}
      {e.volumeMl !== null && <TipRow label="Volume" value={`${e.volumeMl} ml`} />}
      {e.recipeMl !== null && <TipRow label="Recipe" value={`${e.recipeMl} ml`} />}
      {e.strengthBeans !== null && <TipRow label="Strength" value={`${fmt1.format(e.strengthBeans)} beans`} />}
      {e.fullDurationS !== null && <TipRow label="Duration" value={`${e.fullDurationS} s`} />}
      {e.approx && e.durationS !== null && !e.partial && <TipRow label="Duration" value={`about ${e.durationS} s`} />}
      {e.approx && (
        <div className="text-muted-foreground">
          {e.volumeMl === null ? "Approximate time (caught up, not seen live)" : "Approximate time (seen to start, not to finish)"}
        </div>
      )}
      {e.loaner && <div className="text-muted-foreground">Loaner machine</div>}
    </div>
  );
}

const MAX_LISTED = 8;

/** Tooltip content: one event in full, or several as a list. */
export function EventList({ entries, withDate }: { entries: Entry[]; withDate: boolean }) {
  if (entries.length === 1) return <EventDetails e={entries[0]!} withDate={withDate} />;
  return (
    <div className="space-y-0.5">
      {withDate && <div className="font-medium">{formatShortDate(entries[0]!.date)}</div>}
      {entries.slice(0, MAX_LISTED).map((e) => (
        <div key={e.id} className="flex justify-between gap-3">
          <ProductName e={e} />
          <span className="tabular-nums text-muted-foreground">{eventTime(e)}</span>
        </div>
      ))}
      {entries.length > MAX_LISTED && (
        <div className="text-muted-foreground">and {entries.length - MAX_LISTED} more; see the table</div>
      )}
    </div>
  );
}

/** A ring that pulses a few times around a mark that has just arrived. */
export function FreshPulse({ className }: { className?: string }) {
  return (
    <span
      aria-hidden
      className={cn(
        "pointer-events-none absolute inset-0 rounded-full bg-chart-1/60 motion-safe:animate-ping motion-safe:[animation-iteration-count:4]",
        className,
      )}
    />
  );
}
