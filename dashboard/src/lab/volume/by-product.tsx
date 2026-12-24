import { useSuspenseQuery } from "@tanstack/react-query";
import { createSortedRowModel, rowSortingFeature, sortFn_basic, tableFeatures, useTable, type ColumnDef } from "@tanstack/react-table";
import { useMemo } from "react";
import { LegendItem } from "@/components/columns";
import { Swatch, TipRow, fmt, fmt1, useTip } from "@/components/common";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Legend, tipProps } from "@/components/volume";
import { seriesColor } from "@/lib/products";
import { cn } from "@/lib/utils";
import { formatLitres, mlOf } from "@/lib/volume";
import { volumeProductsQuery } from "@/server/lab/volume";
import type { ProductVolume } from "./products";

export const meta = {
  title: "Volume by product",
  blurb: "Each product's share of the brews next to its share of the litres. A bar that passes its ring means a bigger pour than average.",
};

interface Row extends ProductVolume {
  ml: number;
  brewShare: number;
  mlShare: number;
}

const features = tableFeatures({ rowSortingFeature, sortedRowModel: createSortedRowModel(), sortFns: { basic: sortFn_basic } });

const percent1 = (share: number) => `${fmt1.format(share * 100)}%`;

const columns: ColumnDef<typeof features, Row>[] = [
  { accessorKey: "name", header: "Product", enableSorting: false },
  { id: "difference", accessorFn: (r) => r.mlShare - r.brewShare, header: "Brews → litres", sortFn: "basic", sortDescFirst: true },
  { accessorKey: "ml", header: "Litres", sortFn: "basic", sortDescFirst: true, cell: ({ row }) => formatLitres(row.original.ml) },
  {
    id: "perCup",
    accessorFn: (r) => r.perCup?.[1],
    header: "Per cup",
    sortFn: "basic",
    sortDescFirst: true,
    sortUndefined: "last",
    cell: ({ row }) => (row.original.perCup ? `${fmt1.format(row.original.perCup[1])} ml` : "–"),
  },
];

export function Variant() {
  const { data } = useSuspenseQuery(volumeProductsQuery());
  const tip = useTip();
  const rows = useMemo(() => {
    const ml = data.products.reduce((sum, p) => sum + mlOf(p), 0);
    const brews = data.products.reduce((sum, p) => sum + p.brews, 0);
    return data.products.map((p): Row => ({ ...p, ml: mlOf(p), brewShare: p.brews / brews, mlShare: mlOf(p) / ml }));
  }, [data.products]);
  const max = Math.max(...rows.flatMap((r) => [r.brewShare, r.mlShare]));
  const table = useTable({ features, columns, data: rows, getRowId: (r) => String(r.code), initialState: { sorting: [{ id: "ml", desc: true }] } });
  return (
    <div ref={tip.ref} className="relative space-y-3">
      <Table className="table-fixed text-xs tabular-nums">
        <TableHeader>
          {table.getHeaderGroups().map((group) => (
            <TableRow key={group.id}>
              {group.headers.map((header) => {
                const sorted = header.column.getIsSorted();
                return (
                  <TableHead
                    key={header.id}
                    aria-sort={sorted ? (sorted === "asc" ? "ascending" : "descending") : undefined}
                    className={cn("px-1", header.column.id === "name" ? "w-[31%]" : header.column.id !== "difference" && "w-[17%] text-right")}
                  >
                    {header.column.getCanSort() ? (
                      <button type="button" className="inline-flex items-center gap-0.5 hover:underline" onClick={() => header.column.toggleSorting()}>
                        <table.FlexRender header={header} />
                        {sorted && <span aria-hidden>{sorted === "asc" ? "↑" : "↓"}</span>}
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
                <TableCell key={cell.id} className={cn("whitespace-normal px-1 py-1.5", (cell.column.id === "ml" || cell.column.id === "perCup") && "text-right")}>
                  {cell.column.id === "difference" ? (
                    <Shares row={row.original} max={max} tip={tip} />
                  ) : cell.column.id === "name" ? (
                    <span className="flex items-center gap-1.5">
                      <Swatch color={seriesColor(row.original.code)} />
                      {row.original.name}
                    </span>
                  ) : (
                    <table.FlexRender cell={cell} />
                  )}
                </TableCell>
              ))}
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Legend>
        <LegendItem mark={<Swatch color="var(--foreground)" shape="ring" />}>Share of brews</LegendItem>
        <LegendItem mark={<Swatch color="var(--chart-1)" shape="bar" />}>Share of litres, estimates included</LegendItem>
        <span>Per cup: median of the recorded volumes, a pair halved</span>
      </Legend>
      {tip.node}
    </div>
  );
}

function Shares({ row, max, tip }: { row: Row; max: number; tip: ReturnType<typeof useTip> }) {
  const content = (
    <>
      <div className="mb-1 font-medium">{row.name}</div>
      <TipRow label="Share of brews" value={percent1(row.brewShare)} />
      <TipRow label="Share of litres" value={percent1(row.mlShare)} />
      <TipRow label="Brews" value={fmt.format(row.brews)} />
      <TipRow label="Cups" value={fmt.format(row.cups)} />
      <TipRow label="Litres" value={formatLitres(row.ml, 2)} />
      <TipRow label="of which estimated" value={formatLitres(row.estimated, 2)} />
      {row.perCup && <TipRow label="Middle half, per cup" value={`${fmt1.format(row.perCup[0])}–${fmt1.format(row.perCup[2])} ml`} />}
    </>
  );
  return (
    <div
      role="img"
      tabIndex={0}
      className="relative mr-2 h-5 rounded-[3px]"
      {...tipProps(tip, content, `${row.name}: ${percent1(row.brewShare)} of brews, ${percent1(row.mlShare)} of litres`)}
    >
      <span className="absolute inset-y-1 left-0 min-w-[2px] rounded-r-[3px]" style={{ width: `${(row.mlShare / max) * 100}%`, background: seriesColor(row.code) }} />
      <span
        className="absolute top-1/2 size-2.5 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-foreground bg-card"
        style={{ left: `${(row.brewShare / max) * 100}%` }}
      />
    </div>
  );
}
