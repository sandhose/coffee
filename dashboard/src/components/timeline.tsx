import { useQuery } from "@tanstack/react-query";
import { useMemo, useState, type KeyboardEvent } from "react";
import { gapText } from "@/lib/incomplete";
import { resolveAnchor } from "@/lib/search";
import { formatPeriod, periodOf, shiftAnchor, type Zoom } from "@/lib/time";
import type { TimelineData, ViewKey } from "@/lib/types/timeline";
import { useNow } from "@/lib/use-now";
import { cn } from "@/lib/utils";
import { overviewQuery } from "@/queries/overview";
import { timelineQuery } from "@/queries/timeline";
import {
  DateJump,
  PlainLink,
  QueryFallback,
  Section,
  Segmented,
  StepLink,
  fmt,
  useDashboardSearch,
  useSearchNavigate,
} from "./common";
import { TIMELINE_CHART_ID } from "./use-jump";
import { eventTime } from "./timeline/details";
import { Filters } from "./timeline/filters";
import { useChartLink, useFreshIds } from "./timeline/link";
import { NO_FILTER, applyFilter, clockOf, summarize, toEntries, type Entry } from "./timeline/model";
import { EventTable } from "./timeline/table";
import { DEFAULT_VIEW, VIEWS, viewOf } from "./timeline/views";
import type { TimelineView } from "./timeline/views/contract";
import { CareMark, IncompleteMark, MonthView } from "./timeline/views/month";

/** What the marks mean beyond the product colours, which the filter chips show. */
function Legend({ data, view }: { data: TimelineData; view: TimelineView | null }) {
  const item = "flex items-center gap-1.5";
  return (
    <div className="space-y-1 text-xs text-muted-foreground">
      <div className="flex flex-wrap gap-x-4 gap-y-1">
        {view ? (
          <view.Legend data={data} />
        ) : (
          <>
            <span className={item}>
              <CareMark /> care programme that day
            </span>
            {data.gaps.length > 0 && (
              <span className={item}>
                <IncompleteMark /> incomplete day
              </span>
            )}
            <span>Select a day to see its brews.</span>
          </>
        )}
      </div>
      {data.gaps.map((gap) => (
        <p key={gap.from}>Missing: {gapText(gap)}.</p>
      ))}
    </div>
  );
}

function ViewSwitch({ zoom, active }: { zoom: Exclude<Zoom, "month">; active: ViewKey }) {
  return (
    <Segmented
      label="View"
      items={VIEWS[zoom].map(({ key, label }) => ({
        key,
        label,
        active: key === active,
        update: { view: key === DEFAULT_VIEW[zoom] ? undefined : key },
      }))}
    />
  );
}

function TimelineBody({ data, entries, page }: { data: TimelineData; entries: Entry[]; page: number }) {
  const navigate = useSearchNavigate();
  const [filter, setFilter] = useState(NO_FILTER);
  const fresh = useFreshIds(`${data.zoom} ${data.first}`, entries);
  const { link, revealed } = useChartLink(fresh);
  const nowTs = useNow(data.now);
  const { view: viewKey } = useDashboardSearch();
  const view = data.zoom === "month" ? null : viewOf(data.zoom, viewKey);
  const Drawing = view?.View ?? MonthView;

  const shown = useMemo(() => applyFilter(entries, filter), [entries, filter]);
  const arrived = entries.filter((e) => fresh.has(e.id));

  return (
    <>
      <div
        id={TIMELINE_CHART_ID}
        role="group"
        tabIndex={0}
        aria-label={`Chart of ${formatPeriod(data)}. The left and right arrow keys move by a ${data.zoom}.`}
        className="space-y-4 rounded-xl border bg-card p-4 focus-visible:outline-2 focus-visible:outline-ring"
      >
        {data.zoom !== "month" && <ViewSwitch zoom={data.zoom} active={view!.key} />}
        <Filters
          entries={entries}
          filter={filter}
          onChange={(f) => {
            setFilter(f);
            if (page > 1) navigate({ page: undefined });
          }}
        />
        <Drawing data={data} entries={shown} {...clockOf(data, entries, nowTs)} link={link} />
        <Legend data={data} view={view} />
      </div>
      <EventTable entries={shown} total={entries.length} withDate={data.zoom !== "day"} page={page} link={link} revealed={revealed} />
      <div role="status" className="sr-only">
        {arrived.map((e) => `New: ${e.name} at ${eventTime(e)}`).join(", ")}
      </div>
    </>
  );
}

const NO_EVENTS: TimelineData["events"] = [];

/** The period shown and the ones either side of it, null where the records end. */
function useSteps(zoom: Zoom, date: string | undefined) {
  const { data: overview } = useQuery(overviewQuery());
  if (!overview) return null;
  const { today, firstDate } = overview;
  const anchor = resolveAnchor(date, today);
  const period = periodOf(zoom, anchor);
  return {
    today,
    firstDate,
    anchor,
    isCurrent: period.first <= today && today < period.next,
    prev: firstDate !== null && period.first <= firstDate ? null : shiftAnchor(zoom, anchor, -1),
    next: period.next > today ? null : shiftAnchor(zoom, anchor, 1),
  };
}

export function Timeline() {
  const { zoom = "day", date, page = 1 } = useDashboardSearch();
  const navigate = useSearchNavigate();
  const steps = useSteps(zoom, date);
  const onKeyDown = (e: KeyboardEvent<HTMLElement>) => {
    if (e.defaultPrevented || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || (e.target as Element).closest("input")) return;
    const to = e.key === "ArrowLeft" ? steps?.prev : e.key === "ArrowRight" ? steps?.next : null;
    if (!to) return;
    e.preventDefault();
    navigate({ date: to, page: undefined });
  };
  const query = useQuery(timelineQuery({ zoom, date }));
  const { data } = query;
  const events = data?.events ?? NO_EVENTS;
  const entries = useMemo(() => toEntries(events), [events]);
  const { brews, cups } = useMemo(() => summarize(entries), [entries]);
  return (
    <Section
      id="timeline"
      title="Timeline"
      busy={query.isPlaceholderData}
      description={
        data ? (
          <>
            <span className="font-medium text-foreground">{formatPeriod(data)}</span> · {fmt.format(brews)}{" "}
            {brews === 1 ? "brew" : "brews"}, {fmt.format(cups)} {cups === 1 ? "cup" : "cups"}
          </>
        ) : null
      }
      controls={steps && <TimelineControls zoom={zoom} steps={steps} />}
      onKeyDown={onKeyDown}
    >
      {data ? <TimelineBody data={data} entries={entries} page={page} /> : <QueryFallback query={query} section="timeline" />}
    </Section>
  );
}

function TimelineControls({ zoom, steps }: { zoom: Zoom; steps: NonNullable<ReturnType<typeof useSteps>> }) {
  const navigate = useSearchNavigate();
  const { today, firstDate, anchor, isCurrent, prev, next } = steps;
  return (
    <>
      <Segmented
        label="Zoom"
        items={(["day", "week", "month"] as const).map((z) => ({
          key: z,
          label: z[0]!.toUpperCase() + z.slice(1),
          active: zoom === z,
          update: { zoom: z === "day" ? undefined : z, page: undefined },
        }))}
      />
      <StepLink
        direction="prev"
        label={`Previous ${zoom}`}
        shortcut="ArrowLeft"
        disabled={prev === null}
        update={{ date: prev ?? undefined, page: undefined }}
      />
      <PlainLink
        update={{ date: undefined, page: undefined }}
        className={cn(
          "inline-flex h-8 items-center rounded-md border bg-card px-2.5 text-sm hover:bg-secondary",
          isCurrent && "pointer-events-none opacity-40",
        )}
      >
        Today
      </PlainLink>
      <StepLink
        direction="next"
        label={`Next ${zoom}`}
        shortcut="ArrowRight"
        disabled={next === null}
        update={{ date: next ?? undefined, page: undefined }}
      />
      <DateJump
        label="Jump to date"
        value={anchor}
        min={firstDate ?? undefined}
        max={today}
        onPick={(d) => navigate({ date: d === today ? undefined : d, page: undefined })}
      />
    </>
  );
}
