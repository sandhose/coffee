// What the section query modules share. The dashboard only runs SELECTs on the
// coffee-log D1 database; time bucketing happens in the Worker (see lib/time.ts).

import { REVISION_TTL_MS } from "@/lib/freshness";
import { recordingGaps, type RecordingGap } from "@/lib/incomplete";
import { FLAG_APPROX, MACHINE_STATUSES, codeName, isCare } from "@/lib/products";
import { localParts, todayParis } from "@/lib/time";
import type { EventItem } from "@/lib/types/event";

// How the read endpoints date an event: the board's `at`, else the unix
// minute when the stamp is wall-clock, else undated (NULL). Queries repeat
// this exact expression so one expression index on it would serve them all.
export const TS = "COALESCE(at, CASE WHEN clock = 1 THEN t * 60 END)";
export const SIGNAL_TS = "COALESCE(at, received_ms / 1000)";
export const STATUS_LIST = MACHINE_STATUSES.map((s) => `'${s}'`).join(", ");

export interface EventRow {
  ts: number;
  exact: number | null;
  code: number;
  n: number;
  flags: number;
  volume_ml: number | null;
  strength: number | null;
  duration_s: number | null;
  machine: number;
}

export const EVENT_COLS = `${TS} AS ts, exact, code, n, flags, volume_ml, strength, duration_s, machine`;

export function toItem(r: EventRow, primary: number | null): EventItem {
  return {
    ts: r.ts,
    exact: r.exact === 1,
    code: r.code,
    name: codeName(r.code),
    care: isCare(r.code),
    n: r.n,
    approx: (r.flags & FLAG_APPROX) !== 0,
    volumeMl: r.volume_ml,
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

// Entries hold settled values, not promises: a promise tied to a request that
// is cancelled never settles, and would hang every request awaiting it.
async function memoize<T>(key: string, ttlMs: number, revision: string | null, load: () => Promise<T>): Promise<T> {
  const hit = cache.get(key);
  if (hit && hit.expires > Date.now() && hit.revision === revision) return hit.value as T;
  const value = await load();
  cache.delete(key);
  cache.set(key, { expires: Date.now() + ttlMs, revision, value });
  for (const oldest of cache.keys()) {
    if (cache.size <= MAX_ENTRIES) break;
    cache.delete(oldest);
  }
  return value;
}

/** Memoizes a result in the isolate for a fixed time. */
export function cached<T>(key: string, ttlMs: number, load: () => Promise<T>): Promise<T> {
  return memoize(key, ttlMs, null, load);
}

// Every event batch bumps its machine's cursor, and signals are numbered per
// run, so this changes on every ingest. The recursion hops from run to run on
// the primary key and reads a few rows per run instead of the whole table.
const REVISION = `
  WITH RECURSIVE runs(run) AS (
    SELECT MIN(run) FROM signals
    UNION ALL
    SELECT (SELECT MIN(run) FROM signals WHERE run > runs.run) FROM runs WHERE runs.run IS NOT NULL
  )
  SELECT (SELECT MAX(updated_ms) FROM cursors) AS events,
         COUNT(run) AS runs,
         SUM((SELECT MAX(seq) FROM signals s WHERE s.run = runs.run)) AS seqs
  FROM runs`;

function databaseRevision(db: D1Database): Promise<string> {
  return cached("revision", REVISION_TTL_MS, async () => {
    const row = await db.prepare(REVISION).first<{ events: number | null; runs: number; seqs: number | null }>();
    return `${row?.events}:${row?.runs}:${row?.seqs}`;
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

/** The machine with the most brews; others are loaners. */
export function primaryMachine(db: D1Database): Promise<number | null> {
  return cached("primary", TEN_MINUTES, async () => {
    const row = await db
      .prepare(`SELECT machine FROM events WHERE code < 128 GROUP BY machine ORDER BY SUM(n) DESC LIMIT 1`)
      .first<{ machine: number }>();
    return row?.machine ?? null;
  });
}

/** Paris date of the first dated brew. */
export function firstBrewDate(db: D1Database): Promise<string | null> {
  return cached("first-date", TEN_MINUTES, async () => {
    const row = await db.prepare(`SELECT MIN(${TS}) AS first FROM events WHERE code < 128`).first<{ first: number | null }>();
    return row?.first == null ? null : localParts(row.first).date;
  });
}

/** When the regular machine's counter shows brews that never arrived. */
export function missingBrews(db: D1Database): Promise<RecordingGap[]> {
  return cachedUntilChange(db, "missing-brews", async () => {
    const { results } = await db
      .prepare(`SELECT ${TS} AS ts, total FROM events WHERE code < 128 AND machine = ?1 AND ${TS} IS NOT NULL`)
      .bind(await primaryMachine(db))
      .all<{ ts: number; total: number }>();
    return recordingGaps(results);
  });
}
