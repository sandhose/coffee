import { useSuspenseQuery } from "@tanstack/react-query";
import { tableFeatures, useTable, type ColumnDef } from "@tanstack/react-table";
import { fmt } from "@/components/common";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { topProductsQuery, type ProductTotal } from "@/server/lab/example";

export const meta = {
  title: "Top products",
  blurb: "The five most brewed products of all time. Shows how a variant is wired.",
};

const features = tableFeatures({});

const columns: ColumnDef<typeof features, ProductTotal>[] = [
  { accessorKey: "name", header: "Product" },
  { accessorKey: "brews", header: "Brews", cell: ({ row }) => fmt.format(row.original.brews) },
];

export function Variant() {
  const { data } = useSuspenseQuery(topProductsQuery());
  const table = useTable({ features, columns, data });
  return (
    <Table className="tabular-nums">
      <TableHeader>
        {table.getHeaderGroups().map((group) => (
          <TableRow key={group.id}>
            {group.headers.map((header) => (
              <TableHead key={header.id}>
                <table.FlexRender header={header} />
              </TableHead>
            ))}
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
  );
}
