import {
  createPaginatedRowModel,
  createSortedRowModel,
  rowPaginationFeature,
  rowSortingFeature,
  sortFn_text,
  tableFeatures,
  useTable,
  type ColumnDef,
} from "@tanstack/react-table";
import { useEffect, useRef, useState } from "react";
import { formatShortDate } from "@/lib/time";
import { cn } from "@/lib/utils";
import { StepLink, fmt, fmt1, useSearchNavigate } from "../common";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "../ui/table";
import { ProductName, eventTime, truncatedNote } from "./details";
import { onRovingKey, type ChartLink } from "./link";
import { summarize, type Entry } from "./model";

const features = tableFeatures({
  rowSortingFeature,
  sortedRowModel: createSortedRowModel(),
  sortFns: { text: sortFn_text },
  rowPaginationFeature,
  paginatedRowModel: createPaginatedRowModel(),
});

const columns: ColumnDef<typeof features, Entry>[] = [
  { id: "time", header: "Time", accessorFn: (e) => e.ts },
  { id: "product", header: "Product", accessorFn: (e) => e.name, sortFn: "text", cell: ({ row }) => <ProductCell e={row.original} /> },
  {
    id: "volume",
    header: "Volume",
    accessorFn: (e) => e.volumeMl ?? undefined,
    sortUndefined: "last",
    cell: ({ row }) => <VolumeCell e={row.original} />,
  },
  {
    id: "strength",
    header: "Strength",
    accessorFn: (e) => e.strengthBeans ?? undefined,
    sortUndefined: "last",
    cell: ({ row }) => (row.original.strengthBeans === null ? "–" : fmt1.format(row.original.strengthBeans)),
  },
  {
    id: "duration",
    header: "Duration",
    accessorFn: (e) => e.fullDurationS ?? undefined,
    sortUndefined: "last",
    cell: ({ row }) => <DurationCell e={row.original} />,
  },
  {
    id: "notes",
    header: "Notes",
    enableSorting: false,
    cell: ({ row }) => [row.original.approx && "Approximate time", row.original.loaner && "Loaner machine"].filter(Boolean).join(", "),
  },
];

const NUMERIC = new Set(["volume", "strength", "duration"]);
/** Text reads best from A, the rest from the newest or largest. */
const ASC_FIRST = new Set(["product"]);

function ProductCell({ e }: { e: Entry }) {
  return (
    <span className="flex items-center gap-2">
      <ProductName e={e} />
      {e.cups > 1 && <span className="text-xs text-muted-foreground">{e.cups} cups</span>}
    </span>
  );
}

/** The volume poured, with the machine's recipe size beside it when somebody changed it. */
function VolumeCell({ e }: { e: Entry }) {
  if (e.volumeMl === null) return "–";
  return (
    <>
      {e.recipeMl !== null && e.recipeMl !== e.volumeMl && (
        <span className="mr-2 text-xs text-muted-foreground">recipe {e.recipeMl}</span>
      )}
      {e.volumeMl} ml
    </>
  );
}

function DurationCell({ e }: { e: Entry }) {
  if (e.fullDurationS !== null) return `${e.fullDurationS} s`;
  if (e.durationS === null) return "–";
  if (e.approx && !e.partial) return `~${e.durationS} s`;
  return (
    <span title={truncatedNote(e)} aria-label={truncatedNote(e)} className="cursor-help underline decoration-dotted underline-offset-4">
      –
    </span>
  );
}

function SummaryRow({ entries }: { entries: Entry[] }) {
  const s = summarize(entries);
  const items: [string, string, string?][] = [
    ["Brews", fmt.format(s.brews)],
    ["Cups", fmt.format(s.cups), "A double counts as two cups"],
    [
      "Volume",
      s.volumes === 0 ? "–" : s.volumeMl < 1000 ? `${s.volumeMl} ml` : `${fmt1.format(s.volumeMl / 1000)} L`,
      `Known for ${fmt.format(s.volumes)} of ${fmt.format(s.brews)} brews`,
    ],
    [
      "Median duration",
      s.medianS === null ? "–" : `${Math.round(s.medianS)} s`,
      `Known for ${fmt.format(s.durations)} of ${fmt.format(s.brews)} brews`,
    ],
  ];
  if (s.care > 0) items.push(["Care", fmt.format(s.care), "Descaling and cleaning programmes"]);
  return (
    <dl className="flex flex-wrap gap-x-6 gap-y-1 border-b px-3 py-2 text-xs">
      {items.map(([label, value, title]) => (
        <div key={label} title={title} className="flex gap-1.5">
          <dt className="text-muted-foreground">{label}</dt>
          <dd className="font-medium tabular-nums">{value}</dd>
        </div>
      ))}
    </dl>
  );
}

const PAGE_SIZES = [20, 50, 100];

export function EventTable({
  entries,
  total,
  withDate,
  page,
  link,
  revealed,
}: {
  /** The filtered events; `total` counts them all. */
  entries: Entry[];
  total: number;
  withDate: boolean;
  /** From the URL, so it may be out of range. */
  page: number;
  link: ChartLink;
  revealed: { id: string } | null;
}) {
  const navigate = useSearchNavigate();
  const body = useRef<HTMLTableSectionElement>(null);
  const [sort, setSort] = useState({ id: "time", desc: true });
  const [pageSize, setPageSize] = useState(PAGE_SIZES[0]!);
  const pages = Math.max(1, Math.ceil(entries.length / pageSize));
  const current = Math.min(page, pages);

  const table = useTable({
    features,
    columns,
    data: entries,
    getRowId: (e) => e.id,
    autoResetPageIndex: false,
    state: {
      sorting: sort.id === "time" ? [sort] : [sort, { id: "time", desc: true }],
      pagination: { pageIndex: current - 1, pageSize },
    },
  });
  const rows = table.getRowModel().rows;

  const toFirstPage = () => {
    if (page > 1) navigate({ page: undefined });
  };

  const handled = useRef<object | null>(null);
  useEffect(() => {
    if (!revealed || handled.current === revealed) return;
    const at = table.getSortedRowModel().rows.findIndex((r) => r.id === revealed.id);
    if (at < 0) return;
    const target = Math.floor(at / pageSize) + 1;
    if (target !== current) {
      navigate({ page: target > 1 ? target : undefined });
      return;
    }
    handled.current = revealed;
    body.current?.querySelector(`[data-row="${revealed.id}"]`)?.scrollIntoView({ block: "center", behavior: "smooth" });
  }, [revealed, current, pageSize, navigate, table]);

  if (entries.length === 0) {
    return (
      <p className="text-sm text-muted-foreground">{total === 0 ? "No brews in this period." : "No event matches the filter."}</p>
    );
  }
  const from = (current - 1) * pageSize + 1;
  return (
    <div className="space-y-2">
      <div className="overflow-hidden rounded-xl border bg-card">
        <SummaryRow entries={entries} />
        <Table className="tabular-nums">
          <TableHeader>
            {table.getHeaderGroups().map((group) => (
              <TableRow key={group.id}>
                {group.headers.map((header) => {
                  const { id } = header.column;
                  const sorted = sort.id === id ? (sort.desc ? "descending" : "ascending") : undefined;
                  return (
                    <TableHead key={header.id} aria-sort={sorted} className={cn("first:pl-3", NUMERIC.has(id) && "pr-6 text-right")}>
                      {header.column.getCanSort() ? (
                        <button
                          type="button"
                          onClick={() => {
                            setSort(sorted ? { id, desc: !sort.desc } : { id, desc: !ASC_FIRST.has(id) });
                            toFirstPage();
                          }}
                          className={cn(
                            "inline-flex items-center gap-1 rounded-sm underline-offset-4 hover:underline focus-visible:outline-2 focus-visible:outline-ring",
                            NUMERIC.has(id) && "flex-row-reverse",
                          )}
                        >
                          <table.FlexRender header={header} />
                          <span aria-hidden className={cn("w-3 text-center text-muted-foreground", !sorted && "invisible")}>
                            {sorted === "ascending" ? "↑" : "↓"}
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
          <TableBody ref={body} onKeyDown={(ev) => onRovingKey(ev, "ArrowUp", "ArrowDown")} onPointerLeave={() => link.activate([])}>
            {rows.map((row, i) => {
              const e = row.original;
              return (
                <TableRow
                  key={row.id}
                  data-row={row.id}
                  data-roving
                  tabIndex={i === 0 ? 0 : -1}
                  onPointerEnter={(ev) => ev.pointerType === "mouse" && link.activate([row.id])}
                  onFocus={() => link.activate([row.id])}
                  onBlur={() => link.activate([])}
                  className={cn(
                    "duration-700 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring",
                    link.fresh.has(row.id) && "bg-chart-1/15",
                    link.active.has(row.id) && "bg-muted duration-100",
                  )}
                >
                  {row.getAllCells().map((cell) => {
                    const { id } = cell.column;
                    return (
                      <TableCell
                        key={cell.id}
                        className={cn("first:pl-3", NUMERIC.has(id) && "pr-6 text-right", id === "notes" && "text-xs text-muted-foreground")}
                      >
                        {id === "time" ? (
                          <>
                            {withDate && <span className="text-muted-foreground">{formatShortDate(e.date)} </span>}
                            {eventTime(e)}
                          </>
                        ) : (
                          <table.FlexRender cell={cell} />
                        )}
                      </TableCell>
                    );
                  })}
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
        <span className="tabular-nums">
          {fmt.format(from)}–{fmt.format(from + rows.length - 1)} of {fmt.format(entries.length)} events
          {entries.length < total && ` matching the filter (${fmt.format(total)} in all)`}. Strength in beans, a doppio's two shots added up.
        </span>
        <span className="flex items-center gap-2">
          {entries.length > PAGE_SIZES[0]! && (
            <label className="flex items-center gap-1.5">
              Rows
              <select
                value={pageSize}
                onChange={(ev) => {
                  setPageSize(Number(ev.target.value));
                  toFirstPage();
                }}
                className="h-8 rounded-md border bg-card px-1.5 text-foreground"
              >
                {PAGE_SIZES.map((n) => (
                  <option key={n}>{n}</option>
                ))}
              </select>
            </label>
          )}
          {pages > 1 && (
            <>
              <StepLink direction="prev" label="Previous page" disabled={current <= 1} update={{ page: current > 2 ? current - 1 : undefined }} />
              <span className="tabular-nums">
                Page {current} of {pages}
              </span>
              <StepLink direction="next" label="Next page" disabled={current >= pages} update={{ page: current + 1 }} />
            </>
          )}
        </span>
      </div>
    </div>
  );
}
