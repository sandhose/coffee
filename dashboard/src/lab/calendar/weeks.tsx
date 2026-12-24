import { Link } from "@tanstack/react-router";
import { createSortedRowModel, rowSortingFeature, sortFns, tableFeatures, useTable, type ColumnDef } from "@tanstack/react-table";
import { useEffect, useRef } from "react";
import { Swatch, fmt } from "@/components/common";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { SERIES } from "@/lib/products";
import { addDays, formatDayMonth } from "@/lib/time";
import { cn } from "@/lib/utils";
import { byWeek, extremeWeeks, type Group } from "@/lib/days";
import { HATCH, MixList, Readout, usePicker } from "@/components/calendar/shared";
import { useDays } from "./use-days";

export const meta = {
  title: "Week by week",
  blurb: "Brews per week, Monday to Sunday, above each week's product mix as shares of that week. A week opens its timeline.",
};

const BAR_H = 140;
const MIX_H = 90;
/** Shares of fewer brews than this are not drawn. */
const MIN_MIX = 10;
const monthName = new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", month: "short" });

function niceStep(max: number): number {
  return [10, 20, 50, 100, 200, 500, 1000].find((s) => max / s <= 4) ?? 2000;
}

const weekNotes = (w: Group) =>
  [
    w.days.some((d) => d.today) ? "this week, so far" : w.partial && "part week",
    w.incomplete && "incomplete",
    w.days.some((d) => d.loaner) && "loaner machine",
  ].filter(Boolean);

export function Variant() {
  const days = useDays();
  const weeks = byWeek(days);
  const last = weeks.at(-1);
  const picker = usePicker(last?.key ?? "", { x: 7, y: 0 });
  const scroller = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = scroller.current;
    if (el) el.scrollLeft = el.scrollWidth;
  }, [weeks.length]);
  if (!last) return <p className="text-sm text-muted-foreground">No brews recorded yet.</p>;

  const { best, worst } = extremeWeeks(weeks);
  const max = Math.max(...weeks.map((w) => w.brews));
  const step = niceStep(max);
  const top = Math.ceil(max / step) * step;
  const ticks = Array.from({ length: top / step + 1 }, (_, i) => i * step);
  const selected = weeks.find((w) => w.key === picker.selected) ?? last;

  return (
    <div ref={picker.root} className="space-y-3">
      <Readout
        title={`Week of ${formatDayMonth(selected.key)} – ${formatDayMonth(addDays(selected.key, 6))}`}
        facts={[`${fmt.format(selected.brews)} brews`, `${fmt.format(selected.cups)} cups`, ...weekNotes(selected)].join(" · ")}
        open={
          <Link to="/" search={{ zoom: "week", date: selected.key }} hash="timeline" className="underline underline-offset-2">
            Open week
          </Link>
        }
      >
        <MixList series={selected.series} total={selected.brews} />
      </Readout>

      <div className="flex gap-1.5">
        <div className="w-7 shrink-0 pt-5 text-right text-[11px] tabular-nums text-muted-foreground">
          <div className="relative" style={{ height: BAR_H }}>
            {ticks.map((t) => (
              <span key={t} className="absolute right-0 translate-y-1/2 leading-none" style={{ bottom: (t / top) * BAR_H }}>
                {t}
              </span>
            ))}
          </div>
          <div className="relative mt-2" style={{ height: MIX_H }}>
            <span className="absolute top-0 right-0 leading-none">100%</span>
            <span className="absolute right-0 bottom-0 leading-none">0</span>
          </div>
        </div>
        <div ref={scroller} className="min-w-0 flex-1 overflow-x-auto">
          <div className="relative flex min-w-full gap-[2px] pt-5" style={{ minWidth: weeks.length * 12 }}>
            <div aria-hidden className="pointer-events-none absolute inset-x-0 top-5" style={{ height: BAR_H }}>
              {ticks.map((t) => (
                <span
                  key={t}
                  className="absolute inset-x-0 h-px"
                  style={{ bottom: (t / top) * BAR_H, background: t ? "var(--grid)" : "var(--baseline)" }}
                />
              ))}
            </div>
            {weeks.map((w, i) => {
              const month = w.days.find((d) => d.date.endsWith("-01"))?.date ?? (i === 0 && !weeks[1]?.days.some((d) => d.date.endsWith("-01")) ? w.days[0]!.date : null);
              const labelled = w === best || w === worst;
              return (
                <Link
                  key={w.key}
                  to="/"
                  search={{ zoom: "week", date: w.key }}
                  hash="timeline"
                  aria-label={`Week of ${formatDayMonth(w.key)}: ${w.brews} brews`}
                  {...picker.mark(w.key)}
                  className={cn(
                    "relative flex min-w-0 flex-1 flex-col rounded-[3px] outline-none",
                    w === selected && "bg-secondary",
                    "focus-visible:outline-2 focus-visible:outline-foreground",
                  )}
                >
                  <span className="relative block w-full" style={{ height: BAR_H }}>
                    <span
                      className="absolute inset-x-0 bottom-0 mx-auto max-w-6 rounded-t-[4px]"
                      style={{
                        height: (w.brews / top) * BAR_H,
                        background: labelled ? "var(--seq-6)" : "var(--seq-4)",
                        opacity: w.days.some((d) => d.today) ? 0.5 : 1,
                      }}
                    >
                      {w.incomplete && <span className="absolute inset-0 rounded-t-[4px]" style={{ background: HATCH }} />}
                    </span>
                    {labelled && (
                      <span
                        className="absolute left-1/2 z-10 -translate-x-1/2 rounded-[2px] bg-card px-0.5 text-[11px] leading-tight font-medium tabular-nums"
                        style={{ bottom: (w.brews / top) * BAR_H + 3 }}
                      >
                        {w.brews}
                      </span>
                    )}
                  </span>
                  <span className="mt-2 flex w-full flex-col-reverse gap-px" style={{ height: MIX_H }}>
                    {SERIES.map((s) =>
                      w.brews >= MIN_MIX && w.series[s.key] ? (
                        <span
                          key={s.key}
                          className="mx-auto w-full max-w-6"
                          style={{ flex: `${w.series[s.key]} 1 0`, background: s.color }}
                        />
                      ) : null,
                    )}
                  </span>
                  <span className="h-4 w-0 whitespace-nowrap text-[11px] text-muted-foreground">
                    {month && monthName.format(new Date(`${month}T00:00:00Z`))}
                  </span>
                </Link>
              );
            })}
          </div>
        </div>
      </div>

      <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
        {SERIES.map((s) => (
          <span key={s.key} className="flex items-center gap-1.5">
            <Swatch color={s.color} shape="bar" /> {s.label}
          </span>
        ))}
      </div>
      {best && worst && (
        <p className="text-xs text-muted-foreground">
          Busiest full week: {formatDayMonth(best.key)}, {best.brews} brews. Quietest: {formatDayMonth(worst.key)}, {worst.brews}.
          Part weeks and weeks with missing brews are not ranked; hatched bars have missing brews, the faded bar is this week.
        </p>
      )}
      <details className="text-xs">
        <summary className="cursor-pointer text-muted-foreground">Table of all weeks</summary>
        <WeekTable weeks={weeks} />
      </details>
    </div>
  );
}

const features = tableFeatures({ rowSortingFeature, sortedRowModel: createSortedRowModel(), sortFns });

const columns: ColumnDef<typeof features, Group>[] = [
  {
    accessorKey: "key",
    header: "Week of",
    cell: ({ row }) => `${formatDayMonth(row.original.key)}${row.original.partial || row.original.incomplete ? " *" : ""}`,
  },
  { accessorKey: "brews", header: "Brews" },
  { accessorKey: "cups", header: "Cups" },
];

function WeekTable({ weeks }: { weeks: Group[] }) {
  const table = useTable({ features, columns, data: weeks, initialState: { sorting: [{ id: "key", desc: true }] } });
  return (
    <div className="mt-2 max-h-64 overflow-auto">
      <Table className="tabular-nums">
        <TableHeader>
          {table.getHeaderGroups().map((group) => (
            <TableRow key={group.id}>
              {group.headers.map((header) => {
                const sorted = header.column.getIsSorted();
                return (
                  <TableHead key={header.id} aria-sort={sorted ? (sorted === "asc" ? "ascending" : "descending") : undefined}>
                    <button type="button" onClick={header.column.getToggleSortingHandler()}>
                      <table.FlexRender header={header} />
                      {sorted === "asc" ? " ↑" : sorted === "desc" ? " ↓" : ""}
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
      <p className="mt-1 text-muted-foreground">* part week or missing brews</p>
    </div>
  );
}
