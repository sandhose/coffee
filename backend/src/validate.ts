// Request-body validation for the POST endpoints. Everything the firmware sends
// is checked here; the SQL layer only ever sees values that passed.

export const MAX_BODY_BYTES = 64 * 1024;
export const MAX_EVENTS = 256;
export const MAX_SIGNALS = 64;

// 2024-01-01T00:00Z. A wall-clock value below this is a corrupt record or an
// unsynced clock mislabelled as synced. The only upper bound is 32 bits: the board's
// clock has run ahead, and a rejected batch would be dropped for good.
export const MIN_UNIX_MINUTE = 28_401_120;
export const MIN_UNIX_SECOND = MIN_UNIX_MINUTE * 60;

export const FLAG_TIME_VALID = 1 << 0;
export const FLAG_APPROX = 1 << 3;
export const FLAG_PARTIAL = 1 << 5;

const U16 = 0xffff;
const U32 = 0xffff_ffff;

export interface EventRow {
  machine: number;
  boot: number;
  clock: 0 | 1;
  t: number;
  total: number;
  code: number;
  n: number;
  flags: number;
  volume_ml: number | null;
  strength: number | null;
  duration_s: number | null;
  strength_raw: number | null;
  strength2_raw: number | null;
  target_ml: number | null;
  at: number | null;
  exact: 0 | 1 | null;
}

export interface SignalRow {
  run: number;
  seq: number;
  boot: number;
  machine: number | null;
  at: number | null;
  kind: "alert" | "status";
  bit: number | null;
  active: 0 | 1 | null;
  status: string | null;
}

export interface Batch {
  machine: number | null;
  events: EventRow[];
  signals: SignalRow[];
}

export class ValidationError extends Error {
  constructor(
    readonly code: string,
    readonly at: string,
    message: string,
  ) {
    super(message);
  }
}

type Obj = Record<string, unknown>;

function isObj(v: unknown): v is Obj {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function onlyKeys(o: Obj, allowed: readonly string[], at: string): void {
  for (const k of Object.keys(o)) {
    if (!allowed.includes(k)) {
      throw new ValidationError("unknown_field", at ? `${at}.${k}` : k, `unknown field "${k}"`);
    }
  }
}

function int(o: Obj, key: string, min: number, max: number, at: string): number {
  const v = o[key];
  const path = at ? `${at}.${key}` : key;
  if (v === undefined) throw new ValidationError("missing_field", path, `${key} is required`);
  if (typeof v !== "number" || !Number.isInteger(v)) {
    throw new ValidationError("bad_type", path, `${key} must be an integer`);
  }
  if (v < min || v > max) {
    throw new ValidationError("out_of_range", path, `${key} must be in ${min}..${max}`);
  }
  return v;
}

function optInt(o: Obj, key: string, min: number, max: number, at: string): number | null {
  return o[key] === undefined ? null : int(o, key, min, max, at);
}

function stamp(flags: number, t: number, at: string): 0 | 1 {
  const clock = flags & FLAG_TIME_VALID ? 1 : 0;
  if (clock === 1 && t < MIN_UNIX_MINUTE) {
    throw new ValidationError("out_of_range", at ? `${at}.t` : "t", "TIME_VALID stamp before 2024-01-01");
  }
  return clock;
}

export const BATCH_KEYS = ["machine", "events", "signals"] as const;
export const EVENT_KEYS = [
  "boot", "flags", "t", "total", "code", "n", "ml", "strength", "dur", "raw", "raw2", "target", "at", "exact",
] as const;
export const SIGNAL_KEYS = ["run", "seq", "boot", "at", "alert", "on", "status"] as const;
const STATUS_RE = /^[a-z][a-z0-9_]{0,31}$/;

function list(body: Obj, key: string, max: number): unknown[] {
  const v = body[key];
  if (v === undefined) return [];
  if (!Array.isArray(v)) throw new ValidationError("bad_type", key, `${key} must be an array`);
  if (v.length > max) throw new ValidationError("too_many", key, `at most ${max} ${key} per batch`);
  return v;
}

export function parseBatch(body: unknown): Batch {
  if (!isObj(body)) throw new ValidationError("bad_type", "", "body must be a JSON object");
  onlyKeys(body, BATCH_KEYS, "");

  const machine = body.machine === undefined ? null : int(body, "machine", 0, U16, "");
  const rawEvents = list(body, "events", MAX_EVENTS);
  const rawSignals = list(body, "signals", MAX_SIGNALS);

  if (rawEvents.length > 0 && machine === null) {
    throw new ValidationError("missing_field", "machine", "machine is required when events are present");
  }

  const events = rawEvents.map((e, i): EventRow => {
    const at = `events[${i}]`;
    if (!isObj(e)) throw new ValidationError("bad_type", at, "event must be an object");
    onlyKeys(e, EVENT_KEYS, at);
    const flags = int(e, "flags", 0, 0xff, at);
    const t = int(e, "t", 0, U32, at);
    const dated = optInt(e, "at", MIN_UNIX_SECOND, U32, at);
    if ((dated === null) !== (e.exact === undefined)) {
      throw new ValidationError("bad_dating", at, '"at" and "exact" come together');
    }
    if (e.exact !== undefined && typeof e.exact !== "boolean") {
      throw new ValidationError("bad_type", `${at}.exact`, "exact must be a boolean");
    }
    return {
      machine: machine as number,
      boot: int(e, "boot", 0, U16, at),
      clock: stamp(flags, t, at),
      t,
      total: int(e, "total", 0, U32, at),
      code: int(e, "code", 1, 0xff, at),
      n: int(e, "n", 1, 0xff, at),
      flags,
      volume_ml: optInt(e, "ml", 0, U16 - 1, at),
      strength: optInt(e, "strength", 0, 0xfe, at),
      duration_s: optInt(e, "dur", 0, U16, at),
      strength_raw: optInt(e, "raw", 0, 0xfe, at),
      strength2_raw: optInt(e, "raw2", 0, 0xfe, at),
      target_ml: optInt(e, "target", 0, U16 - 1, at),
      at: dated,
      exact: e.exact === undefined ? null : e.exact ? 1 : 0,
    };
  });

  const signals = rawSignals.map((s, i): SignalRow => {
    const at = `signals[${i}]`;
    if (!isObj(s)) throw new ValidationError("bad_type", at, "signal must be an object");
    onlyKeys(s, SIGNAL_KEYS, at);
    const base = {
      run: int(s, "run", 0, U32, at),
      seq: int(s, "seq", 0, U32, at),
      boot: int(s, "boot", 0, U16, at),
      machine,
      at: optInt(s, "at", MIN_UNIX_SECOND, U32, at),
    };
    const hasAlert = s.alert !== undefined;
    const hasStatus = s.status !== undefined;
    if (hasAlert === hasStatus) {
      throw new ValidationError("bad_signal", at, 'a signal carries exactly one of "alert" or "status"');
    }
    if (hasAlert) {
      const bit = int(s, "alert", 0, 63, at);
      if (typeof s.on !== "boolean") {
        throw new ValidationError("bad_type", `${at}.on`, "on must be a boolean");
      }
      return { ...base, kind: "alert", bit, active: s.on ? 1 : 0, status: null };
    }
    if (s.on !== undefined) {
      throw new ValidationError("unknown_field", `${at}.on`, '"on" only applies to an alert');
    }
    if (typeof s.status !== "string" || !STATUS_RE.test(s.status)) {
      throw new ValidationError("bad_type", `${at}.status`, "status must match [a-z][a-z0-9_]{0,31}");
    }
    return { ...base, kind: "status", bit: null, active: null, status: s.status };
  });

  if (events.length + signals.length === 0) {
    throw new ValidationError("empty_batch", "", "batch carries no events or signals");
  }

  return { machine, events, signals };
}

/** Maintenance counters in a snapshot, one per care code from 0x80. */
const CARE_KINDS = 6;
const MAX_PRODUCT_CODE = 0x7f;

export interface Snapshot {
  machine: number;
  boot: number;
  clock: 0 | 1;
  t: number;
  total: number;
  flags: number;
  at: number | null;
  /** Lifetime count by product code. */
  counters: Record<string, number>;
  care: number[] | null;
}

export const SNAPSHOT_KEYS = ["machine", "boot", "flags", "t", "total", "at", "counters", "care"] as const;

export function parseSnapshot(body: unknown): Snapshot {
  if (!isObj(body)) throw new ValidationError("bad_type", "", "body must be a JSON object");
  onlyKeys(body, SNAPSHOT_KEYS, "");
  const flags = int(body, "flags", 0, 0xff, "");
  const t = int(body, "t", 0, U32, "");
  return {
    machine: int(body, "machine", 0, U16, ""),
    boot: int(body, "boot", 0, U16, ""),
    clock: stamp(flags, t, ""),
    t,
    total: int(body, "total", 0, U32, ""),
    flags,
    at: optInt(body, "at", MIN_UNIX_SECOND, U32, ""),
    counters: counters(body.counters),
    care: body.care === undefined ? null : care(body.care),
  };
}

/** The services whose interval the machine keeps, as `readings.kind` names them. */
export const WEAR_KINDS = ["cleaning", "filter_change", "descaling"] as const;
// The machine's 0xff means that it keeps no interval, which the board leaves out.
const MAX_WEAR = 0xfe;

export interface Reading {
  run: number;
  seq: number;
  machine: number;
  at: number | null;
  total: number;
  values: { kind: string; value: number }[];
}

export const READING_KEYS = ["machine", "run", "seq", "at", "total", "wear"] as const;

export function parseReading(body: unknown): Reading {
  if (!isObj(body)) throw new ValidationError("bad_type", "", "body must be a JSON object");
  onlyKeys(body, READING_KEYS, "");
  const wear = body.wear;
  if (wear === undefined) throw new ValidationError("missing_field", "wear", "wear is required");
  if (!isObj(wear)) throw new ValidationError("bad_type", "wear", "wear must be an object");
  onlyKeys(wear, WEAR_KINDS, "wear");
  const values = WEAR_KINDS.flatMap((kind) => {
    const value = optInt(wear, kind, 0, MAX_WEAR, "wear");
    return value === null ? [] : { kind, value };
  });
  if (values.length === 0) throw new ValidationError("out_of_range", "wear", "wear must not be empty");
  return {
    run: int(body, "run", 0, U32, ""),
    seq: int(body, "seq", 0, U32, ""),
    machine: int(body, "machine", 0, U16, ""),
    at: optInt(body, "at", MIN_UNIX_SECOND, U32, ""),
    total: int(body, "total", 0, U32, ""),
    values,
  };
}

function counters(v: unknown): Record<string, number> {
  if (v === undefined) throw new ValidationError("missing_field", "counters", "counters is required");
  if (!isObj(v)) throw new ValidationError("bad_type", "counters", "counters must be an object");
  const codes = Object.keys(v);
  if (codes.length === 0) throw new ValidationError("out_of_range", "counters", "counters must not be empty");
  const out: Record<string, number> = {};
  for (const code of codes) {
    if (!/^[1-9][0-9]{0,2}$/.test(code) || Number(code) > MAX_PRODUCT_CODE) {
      throw new ValidationError("out_of_range", `counters.${code}`, `product codes are 1..${MAX_PRODUCT_CODE}`);
    }
    out[code] = int(v, code, 0, U32, "counters");
  }
  return out;
}

function care(v: unknown): number[] {
  if (!Array.isArray(v)) throw new ValidationError("bad_type", "care", "care must be an array");
  if (v.length !== CARE_KINDS) throw new ValidationError("out_of_range", "care", `care must have ${CARE_KINDS} counters`);
  return v.map((_, i) => int(v as unknown as Obj, String(i), 0, U16, "care"));
}
