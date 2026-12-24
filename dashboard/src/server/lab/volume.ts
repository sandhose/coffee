import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { cupSizesOf, productVolumes, type CupSizes, type ProductVolume } from "@/lab/volume/products";
import { volumeRecords, type VolumeRecords } from "@/lab/volume/records";
import { tankUse, type TankUse } from "@/lab/volume/tank";
import { bucketBrews, weekdayHourGrid, type DailyBucket } from "@/lib/aggregate";
import { FIRST_FULL_DATE, gapDates, workdayMean, type RecordingGap, type WorkdayMean } from "@/lib/incomplete";
import { PER_WORKDAY_WEEKS, brewsByDate, periodStats, windowStart } from "@/lib/periods";
import { SERIES, isCare, isHotWater } from "@/lib/products";
import { addDays, addMonths, localParts, midnightUtc, startOfWeek } from "@/lib/time";
import type { PeriodStat } from "@/lib/types/overview";
import { MEASURES, asMeasure, bucketVolume, medianVolumes, mlOf, pouredBy, type Measure, type MedianVolumes, type Poured, type VolumeBucket } from "@/lib/volume";
import { live } from "@/queries/live";
import { allEvents, cachedUntilChange, careLog, firstBrewDate, machineLog, missingBrews, nowS, primaryMachine, type EventRow } from "../db";

interface Brews {
  dated: EventRow[];
  undated: Omit<EventRow, "ts">[];
  /** Over every brew there is. */
  medians: MedianVolumes;
}

function allBrews(db: D1Database): Promise<Brews> {
  return cachedUntilChange(db, "lab:volume:brews", async () => {
    const events = await allEvents(db);
    const dated = events.dated.filter((e) => !isCare(e.code));
    const undated = events.undated.filter((e) => !isCare(e.code));
    return { dated, undated, medians: medianVolumes([...dated, ...undated]) };
  });
}

function volumeDays(db: D1Database): Promise<VolumeBucket[]> {
  return cachedUntilChange(db, "lab:volume:buckets", async (today) => {
    const [{ dated, medians }, first] = await Promise.all([allBrews(db), firstBrewDate(db)]);
    return bucketVolume(dated, medians, first ?? today, addDays(today, 1), "day");
  });
}

function tank(db: D1Database): Promise<TankUse> {
  return cachedUntilChange(db, "lab:volume:tank", async () => {
    const [{ dated, medians }, log, care] = await Promise.all([allBrews(db), machineLog(db), careLog(db)]);
    return tankUse(log.incidents, care.careTimes, dated, medians);
  });
}

export interface VolumeDays {
  today: string;
  days: VolumeBucket[];
  months: (VolumeBucket & { workdays: WorkdayMean | null })[];
  gaps: RecordingGap[];
  /** First and last Paris dates of the loaner machine, which reported no volume. */
  loaner: { first: string; last: string } | null;
}

const fetchDays = createServerFn({ method: "GET" }).handler(() =>
  cachedUntilChange(env.DB, "lab:volume:days", async (today): Promise<VolumeDays> => {
    const [{ dated, medians }, days, gaps, primary] = await Promise.all([allBrews(env.DB), volumeDays(env.DB), missingBrews(env.DB), primaryMachine(env.DB)]);
    const loaner = dated.filter((e) => e.machine !== primary);
    const next = addDays(today, 1);
    const incomplete = gapDates(gaps);
    const byDate = new Map(days.map((d) => [d.date, mlOf(d)]));
    const months = bucketVolume(dated, medians, days[0]!.date, next, "month").map((month) => {
      const end = addMonths(month.date, 1);
      return { ...month, workdays: workdayMean(month.date, end < today ? end : today, incomplete, (d) => byDate.get(d) ?? 0) };
    });
    return {
      today,
      days,
      months,
      gaps,
      loaner: loaner.length ? { first: localParts(loaner[0]!.ts).date, last: localParts(loaner.at(-1)!.ts).date } : null,
    };
  }),
);

export function volumeDaysQuery() {
  return queryOptions({
    queryKey: ["lab", "volume", "days"],
    queryFn: ({ signal }) => fetchDays({ signal }),
    ...live<VolumeDays>(() => true),
  });
}

/** `count` is in ml, recorded and estimated together. */
export interface PeriodVolume extends PeriodStat {
  estimated: number;
}

export interface VolumeNow {
  now: number;
  today: string;
  periods: Record<"today" | "week" | "month", PeriodVolume>;
  allTime: Poured & { hotWater: number; brews: number; unknown: number; firstDate: string | null };
  /** ml per workday over the last `PER_WORKDAY_WEEKS` weeks. */
  perWorkday: WorkdayMean | null;
  refillMedian: number | null;
}

const fetchNow = createServerFn({ method: "GET" }).handler(async (): Promise<VolumeNow> => {
  const { recent, estimates, incomplete, ...settled } = await cachedUntilChange(env.DB, "lab:volume:now", async (today) => {
    const [{ dated, undated, medians }, gaps, { median }, firstDate] = await Promise.all([allBrews(env.DB), missingBrews(env.DB), tank(env.DB), firstBrewDate(env.DB)]);
    const all = [...dated, ...undated];
    const since = midnightUtc(windowStart(today));
    const window = dated.filter((e) => e.ts >= since);
    const timed = (rows: EventRow[]) => asMeasure(rows, "ml", medians).map(({ ts, n }) => ({ ts, n }));
    const recent = timed(window);
    const byDate = brewsByDate(recent);
    const incomplete = gapDates(gaps);
    const water = pouredBy(all.filter((e) => isHotWater(e.code)), medians);
    return {
      recent,
      estimates: timed(window.filter((e) => e.volume_ml === null)),
      incomplete,
      allTime: {
        ...pouredBy(all, medians),
        hotWater: mlOf(water),
        brews: all.reduce((sum, e) => sum + e.n, 0),
        unknown: all.reduce((sum, e) => (e.volume_ml === null ? sum + e.n : sum), 0),
        firstDate,
      },
      perWorkday: workdayMean(addDays(today, -7 * PER_WORKDAY_WEEKS), today, incomplete, (d) => byDate.get(d) ?? 0),
      refillMedian: median,
    };
  });
  const now = nowS();
  const stats = periodStats(recent, now, incomplete);
  const estimated = periodStats(estimates, now, incomplete);
  const period = (key: "today" | "week" | "month"): PeriodVolume => ({ ...stats[key], estimated: estimated[key].count });
  return { now, today: localParts(now).date, periods: { today: period("today"), week: period("week"), month: period("month") }, ...settled };
});

export function volumeNowQuery() {
  return queryOptions({
    queryKey: ["lab", "volume", "now"],
    queryFn: ({ signal }) => fetchNow({ signal }),
    ...live<VolumeNow>(() => true),
  });
}

export interface VolumeProducts {
  products: ProductVolume[];
  /** Of the products with their own series. */
  cupSizes: CupSizes[];
}

const fetchProducts = createServerFn({ method: "GET" }).handler(() =>
  cachedUntilChange(env.DB, "lab:volume:products", async (): Promise<VolumeProducts> => {
    const { dated, undated, medians } = await allBrews(env.DB);
    return {
      products: productVolumes([...dated, ...undated], medians),
      cupSizes: cupSizesOf(dated, SERIES.flatMap((s) => [...s.codes])),
    };
  }),
);

export function volumeProductsQuery() {
  return queryOptions({
    queryKey: ["lab", "volume", "products"],
    queryFn: ({ signal }) => fetchProducts({ signal }),
    ...live<VolumeProducts>(() => true),
  });
}

const fetchTank = createServerFn({ method: "GET" }).handler(() => tank(env.DB));

export function volumeTankQuery() {
  return queryOptions({
    queryKey: ["lab", "volume", "tank"],
    queryFn: ({ signal }) => fetchTank({ signal }),
    ...live<TankUse>(() => true),
  });
}

const fetchRecords = createServerFn({ method: "GET" }).handler(() =>
  cachedUntilChange(env.DB, "lab:volume:records", async (today): Promise<VolumeRecords> => {
    const [{ dated, medians }, days, gaps] = await Promise.all([allBrews(env.DB), volumeDays(env.DB), missingBrews(env.DB)]);
    return volumeRecords(dated, days, medians, today, gapDates(gaps));
  }),
);

export function volumeRecordsQuery() {
  return queryOptions({
    queryKey: ["lab", "volume", "records"],
    queryFn: ({ signal }) => fetchRecords({ signal }),
    ...live<VolumeRecords>(() => true),
  });
}

const MEASURED_DAYS = 30;
const MEASURED_WEEKS = 12;

export interface Measured {
  measure: Measure;
  today: string;
  /** The last `MEASURED_DAYS` days. */
  days: DailyBucket[];
  workdays: WorkdayMean | null;
  /** Dates among `days` with missing brews. */
  incomplete: string[];
  /** Sums by [weekday, Monday first][Paris hour] over `weeks` complete weeks from `gridFirst`. */
  grid: number[][];
  gridFirst: string;
  weeks: number;
}

const fetchMeasured = createServerFn({ method: "GET" })
  .validator((raw: { measure: Measure }) => ({ measure: MEASURES.find((m) => m === raw.measure) ?? "brews" }))
  .handler(({ data: { measure } }) =>
    cachedUntilChange(env.DB, `lab:volume:measured:${measure}`, async (today): Promise<Measured> => {
      const [{ dated, medians }, gaps] = await Promise.all([allBrews(env.DB), missingBrews(env.DB)]);
      const rows = asMeasure(dated, measure, medians);
      const next = addDays(today, 1);
      const first = addDays(next, -MEASURED_DAYS);
      const gridNext = startOfWeek(today);
      const earliest = addDays(gridNext, -7 * MEASURED_WEEKS);
      const gridFirst = earliest < FIRST_FULL_DATE ? FIRST_FULL_DATE : earliest;
      const [start, end] = [midnightUtc(gridFirst), midnightUtc(gridNext)];
      const byDate = brewsByDate(rows);
      const incomplete = gapDates(gaps);
      return {
        measure,
        today,
        days: bucketBrews(rows, first, next, "day"),
        workdays: workdayMean(first, today, incomplete, (d) => byDate.get(d) ?? 0),
        incomplete: [...incomplete].filter((d) => d >= first),
        grid: weekdayHourGrid(rows.filter((r) => r.ts >= start && r.ts < end)),
        gridFirst,
        weeks: Math.round((end - start) / (7 * 86_400)),
      };
    }),
  );

export function measuredQuery(measure: Measure) {
  return queryOptions({
    queryKey: ["lab", "volume", "measured", measure],
    queryFn: ({ signal }) => fetchMeasured({ data: { measure }, signal }),
    ...live<Measured>(() => true),
  });
}
