import { useSuspenseQuery } from "@tanstack/react-query";
import { createSortedRowModel, rowSortingFeature, tableFeatures, useTable, type ColumnDef } from "@tanstack/react-table";
import { useState } from "react";
import { Swatch, TipRow, useTip } from "@/components/common";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { emptySeries } from "@/lib/aggregate";
import { SERIES, seriesOf } from "@/lib/products";
import { formatDate, formatShortDate } from "@/lib/time";
import { cn } from "@/lib/utils";
import { runsQuery, type RushRun } from "@/server/lab/rush";
import { TimelineLink, clockRange, minutesLong, tipProps } from "./parts";

export const meta = {
  title: "Biggest rushes",
  blurb: "Every run of 5 or more brews finishing at most 2 minutes apart. A row opens its day.",
};

const features = tableFeatures({ rowSortingFeature, sortedRowModel: createSortedRowModel() });

const SHORT = 8;

const columns: ColumnDef<typeof features, RushRun>[] = [
  { id: "date", accessorFn: (r) => r.start, header: "Date", sortDescFirst: true },
  { id: "time", header: "Time", enableSorting: false },
  { id: "length", accessorFn: (r) => r.end - r.start, header: "Length", sortDescFirst: true },
  { id: "brews", accessorFn: (r) => r.brews, header: "Brews", sortDescFirst: true },
];

const HIDE_NARROW: Record<string, string> = { length: "hidden sm:table-cell" };

export function Variant() {
  const { data } = useSuspenseQuery(runsQuery());
  const [all, setAll] = useState(false);
  const tip = useTip();
  const table = useTable({
    features,
    columns,
    data,
    enableSortingRemoval: false,
    initialState: {
      sorting: [
        { id: "brews", desc: true },
        { id: "date", desc: true },
      ],
    },
  });
  const rows = table.getRowModel().rows;
  const max = Math.max(1, ...data.map((r) => r.brews));
  if (rows.length === 0) return <p className="text-sm text-muted-foreground">No rush recorded yet.</p>;
  return (
    <div ref={tip.ref} className="relative">
      <Table className="tabular-nums">
        <TableHeader>
          {table.getHeaderGroups().map((group) => (
            <TableRow key={group.id} className="hover:bg-transparent">
              {group.headers.map((header) => {
                const sorted = header.column.getIsSorted();
                return (
                  <TableHead
                    key={header.id}
                    className={cn("h-8", HIDE_NARROW[header.column.id], header.column.id === "brews" && "w-1/2")}
                    aria-sort={sorted === "asc" ? "ascending" : sorted === "desc" ? "descending" : undefined}
                  >
                    {header.column.getCanSort() ? (
                      <button type="button" onClick={header.column.getToggleSortingHandler()} className="hover:underline">
                        <table.FlexRender header={header} />
                        <span aria-hidden className="ml-1 inline-block w-2 text-muted-foreground">
                          {sorted === "asc" ? "↑" : sorted === "desc" ? "↓" : ""}
                        </span>
                      </button>
                    ) : (
                      <table.FlexRender header={header} />
                    )}
                  </TableHead>
                );
              })}
            </TableRow>
          ))}
        </TableHeader>
        <TableBody>
          {(all ? rows : rows.slice(0, SHORT)).map(({ id, original: run }) => (
            <TableRow key={id} className="relative">
              <TableCell>
                <TimelineLink date={run.date} className="underline-offset-2 after:absolute after:inset-0 hover:underline">
                  {formatShortDate(run.date)}
                </TimelineLink>
              </TableCell>
              <TableCell>{clockRange(run)}</TableCell>
              <TableCell className={HIDE_NARROW.length}>{minutesLong(run)} min</TableCell>
              <TableCell>
                <div className="flex items-center gap-2">
                  <span className="w-5 text-right font-medium">{run.brews}</span>
                  <MixBar run={run} max={max} tip={tip} />
                </div>
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <div className="mt-3 flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted-foreground">
        {SERIES.map((s) => (
          <span key={s.key} className="flex items-center gap-1.5">
            <Swatch color={s.color} shape="bar" /> {s.label}
          </span>
        ))}
      </div>
      {rows.length > SHORT && (
        <button type="button" onClick={() => setAll(!all)} className="mt-3 text-sm underline underline-offset-2">
          {all ? `Show the first ${SHORT}` : `Show all ${rows.length}`}
        </button>
      )}
      {tip.node}
    </div>
  );
}

function MixBar({ run, max, tip }: { run: RushRun; max: number; tip: ReturnType<typeof useTip> }) {
  const mix = emptySeries();
  for (const b of run.rows) mix[seriesOf(b.code)] += b.n;
  const parts = SERIES.filter((s) => mix[s.key] > 0);
  const content = (
    <>
      <div className="mb-1 font-medium">
        {formatDate(run.date)}, {clockRange(run)}
      </div>
      {parts.map((s) => (
        <TipRow
          key={s.key}
          label={s.label}
          value={
            <span className="flex items-center gap-1.5">
              <Swatch color={s.color} /> {mix[s.key]}
            </span>
          }
        />
      ))}
    </>
  );
  return (
    <div className="min-w-0 flex-1">
      <div
        role="img"
        tabIndex={0}
        className="relative z-10 flex h-3 gap-[2px]"
        style={{ width: `${(run.brews / max) * 100}%` }}
        {...tipProps(tip, content, parts.map((s) => `${s.label}: ${mix[s.key]}`).join(", "))}
      >
        {parts.map((s) => (
          <span key={s.key} className="rounded-[2px]" style={{ flexGrow: mix[s.key], flexBasis: 0, background: s.color }} />
        ))}
      </div>
    </div>
  );
}
