import { useQuery } from "@tanstack/react-query";
import { useMemo, useState, type KeyboardEvent } from "react";
import { gapText } from "@/lib/incomplete";
import { STATUS_LABEL } from "@/lib/products";
import { resolveAnchor } from "@/lib/search";
import { formatPeriod, localParts, periodOf, shiftAnchor, type Zoom } from "@/lib/time";
import type { TimelineData } from "@/lib/types/timeline";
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
  Swatch,
  fmt,
  useDashboardSearch,
  useSearchNavigate,
} from "./common";
import { STATUS_COLOR } from "./overview";
import { TIMELINE_CHART_ID } from "./use-jump";
import { statusesIn } from "./timeline/axis";
import { DayView } from "./timeline/day";
import { eventTime } from "./timeline/details";
import { Filters } from "./timeline/filters";
import { useChartLink, useFreshIds } from "./timeline/link";
import { NO_FILTER, applyFilter, hourRange, summarize, toEntries, type Entry } from "./timeline/model";
import { CareMark, IncompleteMark, MonthView } from "./timeline/month";
import { EventTable } from "./timeline/table";
import { WEEK_BIN_MIN, WeekView } from "./timeline/week";

/** What the marks mean beyond the product colours, which the filter chips show. */
function Legend({ data }: { data: TimelineData }) {
  const item = "flex items-center gap-1.5";
  return (
    <div className="space-y-1 text-xs text-muted-foreground">
      <div className="flex flex-wrap gap-x-4 gap-y-1">
        {data.zoom === "month" && (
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
        {data.zoom === "week" && <span>One block per brew, stacked by {WEEK_BIN_MIN} minutes. Hollow: approximate time.</span>}
        {data.zoom === "day" && <span>One dot per brew. Hollow: approximate time.</span>}
        {statusesIn(data.status).map((s) => (
          <span key={s} className={item}>
            <Swatch color={STATUS_COLOR[s]} shape="bar" /> {STATUS_LABEL[s]}
          </span>
        ))}
      </div>
      {data.gaps.map((gap) => (
        <p key={gap.from}>Missing: {gapText(gap)}.</p>
      ))}
    </div>
  );
}

function TimelineBody({ data, entries, page }: { data: TimelineData; entries: Entry[]; page: number }) {
  const navigate = useSearchNavigate();
  const [filter, setFilter] = useState(NO_FILTER);
  const fresh = useFreshIds(`${data.zoom} ${data.first}`, entries);
  const { link, revealed } = useChartLink(fresh);
  const nowTs = useNow(data.now);
  const now = nowTs >= data.start && nowTs < data.end ? localParts(nowTs).secondOfDay : null;

  const shown = useMemo(() => applyFilter(entries, filter), [entries, filter]);
  const seconds = entries.filter((e) => data.zoom !== "month" || !e.care).map((e) => e.second);
  if (data.zoom === "day" && now !== null) seconds.push(now);
  const [lo, hi] = hourRange(seconds);
  const view = { data, entries: shown, hours: { lo, hi }, now, link };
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
        <Filters
          entries={entries}
          filter={filter}
          onChange={(f) => {
            setFilter(f);
            if (page > 1) navigate({ page: undefined });
          }}
        />
        {data.zoom === "day" && <DayView {...view} />}
        {data.zoom === "week" && <WeekView {...view} />}
        {data.zoom === "month" && <MonthView {...view} />}
        <Legend data={data} />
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
