import { useSuspenseQuery } from "@tanstack/react-query";
import {
  createSortedRowModel,
  rowSortingFeature,
  sortFn_basic,
  tableFeatures,
  useTable,
  type ColumnDef,
} from "@tanstack/react-table";
import { useMemo } from "react";
import { fmt } from "@/components/common";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { kindsLabel, type CareSession } from "@/lib/care";
import { formatClock, formatDate, formatShortDate } from "@/lib/time";
import { careQuery } from "@/queries/care";
import { days } from "@/components/maintenance/shared";

export const meta = {
  title: "Care log",
  blurb: "Every descale and clean session, with the interval before it. Sort by any column.",
};

const features = tableFeatures({
  rowSortingFeature,
  sortedRowModel: createSortedRowModel(),
  sortFns: { basic: sortFn_basic },
});

function columns(maxBrews: number): ColumnDef<typeof features, CareSession>[] {
  return [
    {
      id: "date",
      header: "Session",
      accessorFn: (s) => s.ts,
      sortFn: "basic",
      cell: ({ row: { original: s } }) => (
        <div title={formatDate(s.date)}>
          <div>
            {formatShortDate(s.date)} <span className="block text-muted-foreground sm:inline">{formatClock(s.ts)}</span>
          </div>
          {s.kinds.length < 2 && <div className="text-xs text-muted-foreground">{kindsLabel(s.kinds)} only</div>}
        </div>
      ),
    },
    {
      id: "days",
      header: "Days",
      accessorFn: (s) => s.daysSincePrevious ?? -1,
      sortFn: "basic",
      cell: ({ row: { original: s } }) => s.daysSincePrevious ?? "–",
    },
    {
      id: "brews",
      header: "Brews",
      accessorFn: (s) => s.brewsSincePrevious ?? -1,
      sortFn: "basic",
      cell: ({ row: { original: s } }) =>
        s.brewsSincePrevious === null ? (
          "–"
        ) : (
          <div className="flex items-center gap-2">
            <span className="w-7 text-right">{fmt.format(s.brewsSincePrevious)}</span>
            <span
              aria-hidden
              className="hidden h-2 rounded-r-[4px] sm:block"
              style={{ width: `${(s.brewsSincePrevious / maxBrews) * 5}rem`, background: "var(--chart-1)" }}
            />
          </div>
        ),
    },
    {
      id: "due",
      header: "Due for",
      accessorFn: (s) => s.daysWhileDue ?? -1,
      sortFn: "basic",
      cell: ({ row: { original: s } }) =>
        s.daysWhileDue === undefined ? (
          <span className="text-muted-foreground" title="Reminders were not recorded for this interval">
            –
          </span>
        ) : (
          <div>
            <div>{days(s.daysWhileDue)}</div>
            <div className="text-xs text-muted-foreground">{fmt.format(s.brewsWhileDue!)} brews</div>
          </div>
        ),
    },
  ];
}

export function Variant() {
  const { data } = useSuspenseQuery(careQuery());
  const { sessions } = data;
  const maxBrews = Math.max(1, ...sessions.map((s) => s.brewsSincePrevious ?? 0));
  const cols = useMemo(() => columns(maxBrews), [maxBrews]);
  const table = useTable({ features, columns: cols, data: sessions, initialState: { sorting: [{ id: "date", desc: true }] } });
  return (
    <div className="space-y-2">
      <div className="max-h-80 overflow-y-auto">
        <Table className="tabular-nums [&_td]:px-1 [&_th]:px-1">
          <TableHeader>
            {table.getHeaderGroups().map((group) => (
              <TableRow key={group.id}>
                {group.headers.map((header) => {
                  const sorted = header.column.getIsSorted();
                  return (
                    <TableHead key={header.id} aria-sort={sorted === "asc" ? "ascending" : sorted === "desc" ? "descending" : undefined}>
                      <button type="button" onClick={header.column.getToggleSortingHandler()} className="whitespace-nowrap">
                        <table.FlexRender header={header} />
                        <span aria-hidden className="inline-block w-3">
                          {sorted === "asc" ? "↑" : sorted === "desc" ? "↓" : ""}
                        </span>
                      </button>
                    </TableHead>
                  );
                })}
              </TableRow>
            ))}
          </TableHeader>
          <TableBody>
            {table.getRowModel().rows.map((row) => (
              <TableRow key={row.id}>
                {row.getAllCells().map((cell) => (
                  <TableCell key={cell.id}>
                    <table.FlexRender cell={cell} />
                  </TableCell>
                ))}
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
      <p className="text-xs text-muted-foreground">
        {sessions.length} sessions. Days and brews count from the previous session; "Due for" is how long the machine's reminder had
        been up.
      </p>
    </div>
  );
}
