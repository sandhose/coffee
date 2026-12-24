// When the board was last heard from, and what its heartbeats say about it.

/** Two missed heartbeats, which come at least every 10 minutes, and a margin. */
const OUTAGE_AFTER_MS = 25 * 60_000;

export interface Heartbeat {
  run: number;
  boot: number | null;
  up: number | null;
  heap: number | null;
  heapMin: number | null;
  stackMin: number | null;
  rssi: number | null;
  fw: string | null;
}

/** What a cursor request says about the board, or null for a plain cursor read. */
export function parseHeartbeat(params: URLSearchParams): Heartbeat | null {
  const int = (name: string, min: number, max: number): number | null => {
    const raw = params.get(name) ?? "";
    const v = /^-?\d{1,10}$/.test(raw) ? Number(raw) : NaN;
    return v >= min && v <= max ? v : null;
  };
  const run = int("run", 0, 0xffff_ffff);
  if (run === null) return null;
  const fw = params.get("fw") ?? "";
  return {
    run,
    boot: int("boot", 0, 0xffff),
    up: int("up", 0, 0xffff_ffff),
    heap: int("heap", 0, 0xffff_ffff),
    heapMin: int("heap_min", 0, 0xffff_ffff),
    stackMin: int("stack_min", 0, 0xffff_ffff),
    rssi: int("rssi", -128, 0),
    fw: /^[\w.-]{1,64}$/.test(fw) ? fw : null,
  };
}

// The device token belongs to a single board, so its previous contact is the
// latest one whatever the machine.
const RECORD_OUTAGE = `INSERT OR IGNORE INTO outages (machine, from_ms, to_ms)
  SELECT ?1, last_ms, ?2 FROM (SELECT last_ms, run FROM contacts ORDER BY last_ms DESC LIMIT 1)
  WHERE run IS NOT NULL AND last_ms < ?2 - ?3`;

const SET_CONTACT = `INSERT INTO contacts (machine, last_ms) VALUES (?1, ?2)
  ON CONFLICT (machine) DO UPDATE SET last_ms = MAX(last_ms, excluded.last_ms)`;

const SET_HEARTBEAT = `INSERT INTO contacts (machine, last_ms, run, heap, heap_min, stack_min, rssi)
  VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
  ON CONFLICT (machine) DO UPDATE SET last_ms = MAX(last_ms, excluded.last_ms),
    run = excluded.run, heap = excluded.heap, heap_min = excluded.heap_min,
    stack_min = excluded.stack_min, rssi = excluded.rssi`;

const ADD_RUN = `INSERT OR IGNORE INTO board_runs (run, boot, fw, started_ms) VALUES (?1, ?2, ?3, ?4)`;

const HOUR_MS = 3_600_000;
/** 90 days of hours, as in the CHECK of `board_samples`. */
const SAMPLE_SLOTS = 2160;

// The WHERE keeps the first sample of an hour, so other heartbeats write nothing.
const ADD_SAMPLE = `INSERT INTO board_samples (slot, at_ms, run, heap, rssi) VALUES (?1, ?2, ?3, ?4, ?5)
  ON CONFLICT (slot) DO UPDATE SET at_ms = excluded.at_ms, run = excluded.run, heap = excluded.heap, rssi = excluded.rssi
  WHERE excluded.at_ms / ${HOUR_MS} > at_ms / ${HOUR_MS}`;

/** Records that the board was heard at `now`; run them in one transaction, in this order. */
export function contactStatements(
  db: D1Database,
  machine: number,
  now: number,
  beat: Heartbeat | null,
): D1PreparedStatement[] {
  const outage = db.prepare(RECORD_OUTAGE).bind(machine, now, OUTAGE_AFTER_MS);
  if (beat === null) return [outage, db.prepare(SET_CONTACT).bind(machine, now)];
  const started = beat.up === null ? null : now - beat.up * 1000;
  const slot = Math.floor(now / HOUR_MS) % SAMPLE_SLOTS;
  return [
    outage,
    db.prepare(SET_HEARTBEAT).bind(machine, now, beat.run, beat.heap, beat.heapMin, beat.stackMin, beat.rssi),
    db.prepare(ADD_RUN).bind(beat.run, beat.boot, beat.fw, started),
    ...(beat.heap === null && beat.rssi === null ? [] : [db.prepare(ADD_SAMPLE).bind(slot, now, beat.run, beat.heap, beat.rssi)]),
  ];
}
