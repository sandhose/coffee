import {
  columnFilteringFeature,
  createFilteredRowModel,
  createPaginatedRowModel,
  createSortedRowModel,
  filterFn_equalsString,
  rowPaginationFeature,
  rowSortingFeature,
  sortFn_basic,
  tableFeatures,
  useTable,
  type ColumnDef,
} from "@tanstack/react-table";
import { useMemo } from "react";
import { Swatch } from "@/components/common";
import { ChevronLeft, ChevronRight } from "@/components/icons";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import type { SupplyKind } from "@/lib/machine/signals";
import { KIND, KIND_ORDER, Toggle, endingText, formatDuration, formatMoment, plural, secondsOf } from "@/components/machine/shared";
import { WithSupplies } from "./with-supplies";
import type { SupplyIncident } from "@/lib/machine/incidents";

export const meta = {
  title: "Incident table",
  blurb: "Every time a supply needed someone, with the brews made since the previous incident of the same kind.",
};

const features = tableFeatures({
  rowSortingFeature,
  columnFilteringFeature,
  rowPaginationFeature,
  sortedRowModel: createSortedRowModel(),
  filteredRowModel: createFilteredRowModel(),
  paginatedRowModel: createPaginatedRowModel(),
  sortFns: { basic: sortFn_basic },
  filterFns: { equalsString: filterFn_equalsString },
});

type Row = SupplyIncident & { seconds: number };

const columns: ColumnDef<typeof features, Row>[] = [
  { accessorKey: "start", header: "When", sortFn: "basic", sortDescFirst: true, cell: ({ row }) => formatMoment(row.original.start) },
  {
    accessorKey: "kind",
    header: "What",
    enableSorting: false,
    filterFn: "equalsString",
    cell: ({ row }) => (
      <span className="flex items-center gap-1.5">
        <Swatch color={KIND[row.original.kind].color} />
        {KIND[row.original.kind].label}
      </span>
    ),
  },
  { accessorKey: "seconds", header: "Lasted", sortFn: "basic", sortDescFirst: true, cell: ({ row }) => formatDuration(row.original.seconds) },
  {
    id: "brews",
    accessorFn: (row) => row.brewsSincePrevious ?? undefined,
    header: "Brews",
    sortFn: "basic",
    sortDescFirst: true,
    sortUndefined: "last",
    cell: ({ row }) => row.original.brewsSincePrevious ?? "–",
  },
  {
    accessorKey: "endedBy",
    header: "Outcome",
    enableSorting: false,
    cell: ({ row }) => <span className={row.original.endedBy === "fixed" ? "text-muted-foreground" : "font-medium"}>{endingText(row.original)}</span>,
  },
];

const NUMERIC = new Set(["seconds", "brews"]);

export function Variant() {
  return <WithSupplies>{(summary, data) => <Incidents incidents={summary.incidents} now={data.now} />}</WithSupplies>;
}

function Incidents({ incidents, now }: { incidents: SupplyIncident[]; now: number }) {
  const rows = useMemo(() => incidents.map((i): Row => ({ ...i, seconds: secondsOf(i, now) })), [incidents, now]);
  const table = useTable({
    features,
    columns,
    data: rows,
    getRowId: (row, index) => `${row.kind}:${row.start}:${index}`,
    autoResetPageIndex: false,
    initialState: { sorting: [{ id: "start", desc: true }], pagination: { pageIndex: 0, pageSize: 10 } },
  });
  const kind = (table.getColumn("kind")!.getFilterValue() as SupplyKind | undefined) ?? "all";
  const { pageIndex } = table.state.pagination;
  const matching = table.getFilteredRowModel().rows.length;
  return (
    <div className="space-y-2">
      <Toggle<SupplyKind | "all">
        label="Kind"
        value={kind}
        onChange={(k) => {
          table.getColumn("kind")!.setFilterValue(k === "all" ? undefined : k);
          table.setPageIndex(0);
        }}
        options={[{ value: "all", label: "All" }, ...KIND_ORDER.map((k) => ({ value: k, label: KIND[k].label }))]}
      />
      <Table className="text-xs tabular-nums">
        <TableHeader>
          {table.getHeaderGroups().map((group) => (
            <TableRow key={group.id}>
              {group.headers.map((header) => {
                const sorted = header.column.getIsSorted();
                return (
                  <TableHead
                    key={header.id}
                    aria-sort={sorted ? (sorted === "asc" ? "ascending" : "descending") : undefined}
                    className={NUMERIC.has(header.column.id) ? "text-right" : undefined}
                  >
                    {header.column.getCanSort() ? (
                      <button
                        type="button"
                        className="inline-flex items-center gap-1 hover:underline"
                        onClick={() => {
                          header.column.toggleSorting();
                          table.setPageIndex(0);
                        }}
                      >
                        <table.FlexRender header={header} />
                        <span aria-hidden className="w-2 text-xs">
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
          {table.getRowModel().rows.map((row) => (
            <TableRow key={row.id}>
              {row.getAllCells().map((cell) => (
                <TableCell key={cell.id} className={NUMERIC.has(cell.column.id) ? "text-right" : undefined}>
                  <table.FlexRender cell={cell} />
                </TableCell>
              ))}
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <div className="flex items-center justify-between text-xs text-muted-foreground tabular-nums">
        <span>{plural(matching, "incident")}</span>
        <span className="flex items-center gap-2">
          <PageButton label="Previous page" disabled={!table.getCanPreviousPage()} onClick={() => table.previousPage()}>
            <ChevronLeft className="size-4" />
          </PageButton>
          Page {pageIndex + 1} of {Math.max(1, table.getPageCount())}
          <PageButton label="Next page" disabled={!table.getCanNextPage()} onClick={() => table.nextPage()}>
            <ChevronRight className="size-4" />
          </PageButton>
        </span>
      </div>
    </div>
  );
}

function PageButton({ label, ...props }: { label: string } & React.ComponentProps<"button">) {
  return (
    <button
      type="button"
      aria-label={label}
      className="inline-flex size-8 items-center justify-center rounded-md border bg-card hover:bg-secondary disabled:opacity-40"
      {...props}
    />
  );
}
