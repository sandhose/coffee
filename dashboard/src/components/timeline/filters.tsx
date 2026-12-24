import { SERIES } from "@/lib/products";
import { cn } from "@/lib/utils";
import { Swatch, fmt } from "../common";
import { KINDS, NO_FILTER, isFiltering, type Entry, type Filter, type Kind } from "./model";

function Chip({
  pressed,
  faded,
  onClick,
  children,
}: {
  pressed: boolean;
  faded: boolean;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      aria-pressed={pressed}
      onClick={onClick}
      className={cn(
        "inline-flex h-7 items-center gap-1.5 rounded-md border px-2 text-xs transition-colors hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring",
        pressed ? "border-foreground/50 bg-secondary font-medium" : "text-muted-foreground",
        faded && "opacity-55",
      )}
    >
      {children}
    </button>
  );
}

const Count = ({ n }: { n: number }) => <span className="tabular-nums text-muted-foreground">{fmt.format(n)}</span>;

/** The legend of the products, doubling as the filter of the chart and the table. */
export function Filters({ entries, filter, onChange }: { entries: Entry[]; filter: Filter; onChange: (f: Filter) => void }) {
  const counts = new Map<Kind, number>();
  for (const e of entries) counts.set(e.kind, (counts.get(e.kind) ?? 0) + e.n);
  const approx = entries.reduce((a, e) => a + (e.approx ? e.n : 0), 0);
  const toggle = (key: Kind) => {
    const kinds = new Set(filter.kinds);
    if (!kinds.delete(key)) kinds.add(key);
    onChange({ ...filter, kinds });
  };
  return (
    <div role="group" aria-label="Filter the chart and the table" className="flex flex-wrap items-center gap-1.5">
      {KINDS.map(({ key, label }) => {
        const pressed = filter.kinds.has(key);
        const color = SERIES.find((s) => s.key === key)?.color ?? "";
        return (
          <Chip key={key} pressed={pressed} faded={!pressed && (filter.kinds.size > 0 || !counts.has(key))} onClick={() => toggle(key)}>
            <Swatch color={color} shape={key === "care" ? "diamond" : "dot"} />
            {label}
            <Count n={counts.get(key) ?? 0} />
          </Chip>
        );
      })}
      {(approx > 0 || filter.approxOnly) && (
        <Chip pressed={filter.approxOnly} faded={false} onClick={() => onChange({ ...filter, approxOnly: !filter.approxOnly })}>
          <span aria-hidden className="size-2.5 rounded-full border-2 border-muted-foreground" />
          Approximate time only
          <Count n={approx} />
        </Chip>
      )}
      {isFiltering(filter) && (
        <button
          type="button"
          onClick={() => onChange(NO_FILTER)}
          className="h-7 px-1.5 text-xs text-muted-foreground underline underline-offset-2 hover:text-foreground"
        >
          Show all
        </button>
      )}
    </div>
  );
}
