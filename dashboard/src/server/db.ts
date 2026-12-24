// What the section query modules share. The dashboard only runs SELECTs on the
// coffee-log D1 database; time bucketing happens in the Worker (see lib/time.ts).

import { getRequest } from "@tanstack/react-start/server";
import { REVISION_TTL_MS } from "@/lib/freshness";
import { recordingGaps, type RecordingGap } from "@/lib/incomplete";
import type { StatusPoint } from "@/lib/aggregate";
import { careHistory, type CareHistory, type ReminderEdge } from "@/lib/care";
import { allGaps, countedSpans, type CountedSpan } from "@/lib/snapshots";
import { statusPoints } from "@/lib/machine/away";
import { explicitRuns, type ExplicitRuns } from "@/lib/machine/firmware";
import { buildLog, type MachineLog } from "@/lib/machine/incidents";
import type { StoredSignal } from "@/lib/machine/signals";
import { ALERT_BIT, FLAG_APPROX, FLAG_PARTIAL, codeName, isCare, recipeMl } from "@/lib/products";
import { localParts, todayParis } from "@/lib/time";
import type { MonitorRun, Outage } from "@/lib/types/contact";
import type { EventItem } from "@/lib/types/event";
import type { WearReading } from "@/lib/wear";
import { medianVolumes, plausibleVolume, type MedianVolumes } from "@/lib/volume";

// How the read endpoints date an event: the board's `at`, else the unix
// minute when the stamp is wall-clock and fits 32 bits in seconds, else undated
// (NULL). Queries repeat
// this exact expression so one expression index on it would serve them all.
export const TS = "COALESCE(at, CASE WHEN clock = 1 AND t <= 71582788 THEN t * 60 END)";
const SIGNAL_TS = "COALESCE(at, received_ms / 1000)";

export interface EventRow {
  ts: number;
  exact: number | null;
  code: number;
  n: number;
  flags: number;
  volume_ml: number | null;
  strength: number | null;
  duration_s: number | null;
  /** The machine's first target, for one cup or shot. */
  target_ml: number | null;
  machine: number;
  /** The machine's lifetime brew counter. */
  total: number;
}

export function toItem(r: EventRow, primary: number | null): EventItem {
  const partial = (r.flags & FLAG_PARTIAL) !== 0;
  return {
    ts: r.ts,
    exact: r.exact === 1,
    code: r.code,
    name: codeName(r.code),
    care: isCare(r.code),
    n: r.n,
    approx: (r.flags & FLAG_APPROX) !== 0,
    partial,
    volumeMl: r.volume_ml,
    // A target first read mid-pour may already follow a turn of the knob.
    recipeMl: r.target_ml === null || partial ? null : recipeMl(r.code, r.target_ml),
    strengthBeans: r.strength === null ? null : r.strength / 2,
    durationS: r.duration_s,
    loaner: primary !== null && r.machine !== primary,
  };
}

export function nowS(): number {
  return Math.floor(Date.now() / 1000);
}

interface Entry {
  expires: number;
  revision: string | null;
  value: unknown;
}

const MAX_ENTRIES = 200;
const cache = new Map<string, Entry>();

/** Loads under way, by the request that started them. */
const underWay = new WeakMap<Request, Map<string, Promise<unknown>>>();

function loadsOfRequest(): Map<string, Promise<unknown>> | null {
  let request: Request;
  try {
    request = getRequest();
  } catch {
    return null;
  }
  const loads = underWay.get(request) ?? new Map<string, Promise<unknown>>();
  underWay.set(request, loads);
  return loads;
}

// Entries hold settled values, not promises: a promise tied to a request that
// is cancelled never settles, and would hang every other request awaiting it.
// Only the sections of one request share a load under way.
async function memoize<T>(key: string, ttlMs: number, revision: string | null, load: () => Promise<T>): Promise<T> {
  const hit = cache.get(key);
  if (hit && hit.expires > Date.now() && hit.revision === revision) return hit.value as T;
  const loads = loadsOfRequest();
  const loadKey = `${key} ${revision}`;
  const pending = loads?.get(loadKey);
  if (pending) return pending as Promise<T>;
  const loading = load().then((value) => {
    cache.delete(key);
    cache.set(key, { expires: Date.now() + ttlMs, revision, value });
    for (const oldest of cache.keys()) {
      if (cache.size <= MAX_ENTRIES) break;
      cache.delete(oldest);
    }
    return value;
  });
  loads?.set(loadKey, loading);
  try {
    return await loading;
  } finally {
    loads?.delete(loadKey);
  }
}

/** Memoizes a result in the isolate for a fixed time. */
export function cached<T>(key: string, ttlMs: number, load: () => Promise<T>): Promise<T> {
  return memoize(key, ttlMs, null, load);
}

// Every event batch and every snapshot bumps its machine's cursor, signals are
// numbered per run and readings are indexed by arrival, so this changes on every
// ingest. A heartbeat only changes it when it ends an outage or is the first of
// its run: rows of `outages` and `board_runs` never change, so their number says
// whether there are new ones. The recursion hops from run to run on
// the primary key and reads a few rows per run instead of the whole table.
const REVISION = `
  WITH RECURSIVE runs(run) AS (
    SELECT MIN(run) FROM signals
    UNION ALL
    SELECT (SELECT MIN(run) FROM signals WHERE run > runs.run) FROM runs WHERE runs.run IS NOT NULL
  )
  SELECT (SELECT MAX(updated_ms) FROM cursors) AS events,
         (SELECT MAX(updated_ms) FROM snapshot_cursors) AS snapshots,
         (SELECT MAX(received_ms) FROM readings) AS readings,
         (SELECT COUNT(*) FROM outages) AS outages,
         (SELECT COUNT(*) FROM board_runs) AS boardRuns,
         COUNT(run) AS runs,
         SUM((SELECT MAX(seq) FROM signals s WHERE s.run = runs.run)) AS seqs
  FROM runs`;

function databaseRevision(db: D1Database): Promise<string> {
  return cached("revision", REVISION_TTL_MS, async () => {
    const row = await db.prepare(REVISION).first<{ events: number | null; snapshots: number | null; readings: number | null; outages: number; boardRuns: number; runs: number; seqs: number | null }>();
    return `${row?.events}:${row?.snapshots}:${row?.readings}:${row?.outages}:${row?.boardRuns}:${row?.runs}:${row?.seqs}`;
  });
}

const TEN_MINUTES = 600_000;

/**
 * Memoizes a result in the isolate until the database or the Paris date
 * changes. `load` must depend on nothing else that moves with time: compute
 * anything relative to the current second outside of it.
 */
export async function cachedUntilChange<T>(db: D1Database, key: string, load: (today: string) => Promise<T>): Promise<T> {
  const today = todayParis();
  return memoize(key, TEN_MINUTES, `${today} ${await databaseRevision(db)}`, () => load(today));
}

export interface StoredEvents {
  /** Brews and care programmes, by time and then code. */
  dated: EventRow[];
  /** Those without a usable time, which only count in all-time totals. */
  undated: Omit<EventRow, "ts">[];
}

/**
 * The whole `events` table. Dates are computed, so any selection by time reads
 * every row anyway: queries derive from this copy and share one scan per change.
 * It is sorted here because D1 bills an ORDER BY as a second read of each row.
 * Volumes pass through `plausibleVolume`.
 */
export function allEvents(db: D1Database): Promise<StoredEvents> {
  return cachedUntilChange(db, "events", async () => {
    const { results } = await db
      .prepare(
        `SELECT ${TS} AS ts, exact, code, n, flags, volume_ml, strength, duration_s, target_ml, machine, total
         FROM events`,
      )
      .all<Omit<EventRow, "ts"> & { ts: number | null }>();
    for (const r of results) r.volume_ml = plausibleVolume(r.code, r.volume_ml);
    return {
      dated: results.filter((r): r is EventRow => r.ts !== null).sort((a, b) => a.ts - b.ts || a.code - b.code),
      undated: results.filter((r) => r.ts === null),
    };
  });
}

/** Median volume of each product over every brew there is, which stands in for a volume that was not recorded. */
export function productMedians(db: D1Database): Promise<MedianVolumes> {
  return cachedUntilChange(db, "product-medians", async () => {
    const { dated, undated } = await allEvents(db);
    return medianVolumes([...dated, ...undated]);
  });
}

/** The whole `signals` table in time order, shared like `allEvents`. */
export function allSignals(db: D1Database): Promise<StoredSignal[]> {
  return cachedUntilChange(db, "signals", async () => {
    const { results } = await db
      .prepare(
        `SELECT ${SIGNAL_TS} AS ts, run, seq, status, bit, active, received_ms AS receivedMs
         FROM signals`,
      )
      .all<StoredSignal>();
    return results.sort((a, b) => a.ts - b.ts || a.run - b.run || a.seq - b.seq);
  });
}

/** Times the monitor could not be heard, in time order. */
export function monitorOutages(db: D1Database): Promise<Outage[]> {
  return cachedUntilChange(db, "outages", async () => {
    const { results } = await db.prepare("SELECT from_ms / 1000 AS 'from', to_ms / 1000 AS 'to' FROM outages").all<Outage>();
    return results.sort((a, b) => a.from - b.from);
  });
}

/** Every run of the monitor that sent a heartbeat, in time order; those without a start come first. */
export function monitorRuns(db: D1Database): Promise<MonitorRun[]> {
  return cachedUntilChange(db, "monitor-runs", async () => {
    const { results } = await db.prepare("SELECT run, boot, fw, started_ms / 1000 AS started FROM board_runs").all<MonitorRun>();
    return results.sort((a, b) => (a.started ?? 0) - (b.started ?? 0));
  });
}

async function runsSayingOff(db: D1Database): Promise<ExplicitRuns> {
  const [runs, signals] = await Promise.all([monitorRuns(db), allSignals(db)]);
  return explicitRuns(runs.map((r) => r.run), signals);
}

/** Every change of the machine's status; whatever the page says about on, off, out of reach or a monitor that was offline comes from it. */
export function machineStatus(db: D1Database): Promise<StatusPoint[]> {
  return cachedUntilChange(db, "machine-status", async () => {
    const [signals, { dated }, outages, explicit] = await Promise.all([allSignals(db), allEvents(db), monitorOutages(db), runsSayingOff(db)]);
    return statusPoints(signals, dated, outages, explicit);
  });
}

/** When someone had to see to the machine; stops and incidents both come from it. */
export function machineLog(db: D1Database): Promise<MachineLog> {
  return cachedUntilChange(db, "machine-log", async () => {
    const [signals, points, { dated }, explicit] = await Promise.all([allSignals(db), machineStatus(db), allEvents(db), runsSayingOff(db)]);
    return buildLog(signals, points, dated.filter((e) => !isCare(e.code)), explicit);
  });
}

/** Last signal of each run, in the order the runs were heard from. */
function runEnds(signals: StoredSignal[]): Map<number, number> {
  const runs = new Map<number, { end: number; receivedMs: number }>();
  for (const s of signals) {
    const run = runs.get(s.run);
    runs.set(s.run, { end: Math.max(s.ts, run?.end ?? 0), receivedMs: Math.max(s.receivedMs, run?.receivedMs ?? 0) });
  }
  return new Map([...runs].sort(([, a], [, b]) => a.receivedMs - b.receivedMs).map(([run, { end }]) => [run, end]));
}

/** Care sessions and reminders; the maintenance panel and the care log both come from it. */
export function careLog(db: D1Database): Promise<CareHistory> {
  return cachedUntilChange(db, "care", async () => {
    const [{ dated }, signals] = await Promise.all([allEvents(db), allSignals(db)]);
    // Only runs that heard the machine's alerts can tell whether it asks for care.
    const hearing = new Set(signals.filter((s) => s.bit !== null).map((s) => s.run));
    return careHistory({
      care: dated.filter((e) => isCare(e.code)),
      brews: dated.filter((e) => !isCare(e.code)),
      edges: signals.filter((s): s is StoredSignal & ReminderEdge => s.bit === ALERT_BIT.decalc || s.bit === ALERT_BIT.cleaning),
      runEnds: runEnds(signals.filter((s) => hearing.has(s.run))),
      remindersSince: signals[0]?.ts ?? null,
    });
  });
}

/** The regular machine's own service percentages, in time order. */
export function wearReadings(db: D1Database): Promise<WearReading[]> {
  return cachedUntilChange(db, "readings", async () => {
    const { results } = await db
      .prepare(`SELECT ${SIGNAL_TS} AS ts, seq, kind, value, total FROM readings WHERE machine = ?1`)
      .bind(await primaryMachine(db))
      .all<WearReading & { seq: number }>();
    return results.sort((a, b) => a.ts - b.ts || a.seq - b.seq).map(({ seq: _, ...r }) => r);
  });
}

/** The machine with the most brews; others are loaners. */
export function primaryMachine(db: D1Database): Promise<number | null> {
  return cachedUntilChange(db, "primary", async () => {
    const { dated, undated } = await allEvents(db);
    const brews = new Map<number, number>();
    for (const e of [...dated, ...undated]) if (!isCare(e.code)) brews.set(e.machine, (brews.get(e.machine) ?? 0) + e.n);
    return [...brews].sort((a, b) => b[1] - a[1])[0]?.[0] ?? null;
  });
}

/** Paris date of the first dated brew. */
export async function firstBrewDate(db: D1Database): Promise<string | null> {
  const first = (await allEvents(db)).dated.find((e) => !isCare(e.code));
  return first ? localParts(first.ts).date : null;
}

/** What the regular machine counted between its snapshots, against the stored brews. */
export function countedByMachine(db: D1Database): Promise<CountedSpan[]> {
  return cachedUntilChange(db, "counted", async () => {
    const [{ dated, undated }, primary] = await Promise.all([allEvents(db), primaryMachine(db)]);
    const { results } = await db
      .prepare(`SELECT ts, total, counters, care FROM (SELECT ${TS} AS ts, total, counters, care, machine FROM snapshots) WHERE machine = ?1 AND ts IS NOT NULL`)
      .bind(primary)
      .all<{ ts: number; total: number; counters: string; care: string | null }>();
    const snapshots = results.map((r) => ({ ...r, counters: JSON.parse(r.counters), care: r.care === null ? null : JSON.parse(r.care) }));
    const brews = [...dated, ...undated.map((e) => ({ ...e, ts: null }))].filter((e) => !isCare(e.code) && e.machine === primary);
    return countedSpans(snapshots, brews);
  });
}

/** When the regular machine made brews that never arrived. */
export function missingBrews(db: D1Database): Promise<RecordingGap[]> {
  return cachedUntilChange(db, "missing-brews", async () => {
    const [{ dated }, primary, spans] = await Promise.all([allEvents(db), primaryMachine(db), countedByMachine(db)]);
    return allGaps(recordingGaps(dated.filter((e) => !isCare(e.code) && e.machine === primary)), spans);
  });
}
