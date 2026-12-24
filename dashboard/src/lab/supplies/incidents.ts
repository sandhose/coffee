// Turns the board's raw alert and status transitions into the times someone
// had to do something for the machine to make coffee again.

export type SupplyKind = "water" | "grounds" | "tray" | "beans";

/** `lost`: the monitor restarted before it saw the end. */
export type IncidentEnd = "fixed" | "machine_off" | "ongoing" | "lost";

/** A row of `signals`, dated. `status` is null for an alert, `bit` for a status. */
export interface Transition {
  run: number;
  seq: number;
  at: number;
  bit: number | null;
  active: number | null;
  status: string | null;
}

export interface Incident {
  kind: SupplyKind;
  start: number;
  /** Null while ongoing. */
  end: number | null;
  endedBy: IncidentEnd;
  /** Brews since the previous incident of the same kind began; null for the first. */
  brewsSincePrevious: number | null;
}

export interface Span {
  start: number;
  /** Null while it lasts. */
  end: number | null;
}

export interface MachineLog {
  incidents: Incident[];
  /** When the machine was seen switched on, care programmes included. */
  on: Span[];
  care: Span[];
  /** What the newest run says now. */
  state: "on" | "off" | "care" | "unknown";
}

// insert_tray and insert_coffee_bin always rise together: one drawer holds both.
const KIND_OF_BIT = new Map<number, SupplyKind>([
  [1, "water"],
  [2, "grounds"],
  [0, "tray"],
  [4, "tray"],
  [10, "beans"],
]);
const KINDS: SupplyKind[] = ["water", "grounds", "tray", "beans"];
const PLEASE_WAIT = 17;
const COFFEE_READY = 13;

/** Alert bits `buildLog` reads; coffee_ready only shows that the machine is on. */
export const LOG_BITS = [...KIND_OF_BIT.keys(), COFFEE_READY, PLEASE_WAIT];

/** Alerts of one kind this close together are one incident. */
export const MERGE_GAP_S = 45;
/** The board reports `away` 5-8 s after the machine announces its shutdown with please_wait. */
const SHUTDOWN_LEAD_S = 30;
/** A longer silence without please_wait is a missed shutdown, a shorter one lost radio contact. */
const DROPOUT_MAX_S = 20 * 60;
/** The machine drops its alerts in the seconds around a shutdown. */
const SHUTDOWN_CLEAR_S = 3;

const CARE_STATUSES = new Set(["care", "descaling", "cleaning"]);
const ON_STATUSES = new Set(["connected", "machine_alert", ...CARE_STATUSES]);

/** When the machine switched off within one run, from transitions in time order. */
function shutdowns(rows: Transition[]): Set<number> {
  const starts = new Set<number>();
  let waitingSince: number | null = null;
  rows.forEach((row, i) => {
    if (row.bit === PLEASE_WAIT) waitingSince = row.active ? row.at : null;
    if (row.status !== "away") return;
    if (waitingSince !== null && row.at - waitingSince <= SHUTDOWN_LEAD_S) {
      starts.add(waitingSince);
      return;
    }
    const back = rows.slice(i + 1).find((r) => r.at > row.at && (r.bit !== null || ON_STATUSES.has(r.status!)));
    if (back && back.at - row.at > DROPOUT_MAX_S) starts.add(row.at);
  });
  return starts;
}

export function buildLog(transitions: Transition[], brews: { at: number; n: number }[]): MachineLog {
  const runs = new Map<number, Transition[]>();
  for (const t of transitions) {
    const rows = runs.get(t.run);
    if (rows) rows.push(t);
    else runs.set(t.run, [t]);
  }
  const ordered = [...runs.values()].map((rows) => rows.sort((a, b) => a.at - b.at || a.seq - b.seq));
  ordered.sort((a, b) => a[0]!.at - b[0]!.at);

  const raw: Incident[] = [];
  const on: Span[] = [];
  const care: Span[] = [];
  let state: MachineLog["state"] = "unknown";

  ordered.forEach((rows, r) => {
    const offAt = shutdowns(rows);
    const levels = new Set<number>();
    const open = new Map<SupplyKind, Incident>();
    let onSpan: Span | null = null;
    let careSpan: Span | null = null;
    state = "unknown";

    const close = (ts: number, by: IncidentEnd, kinds: Iterable<SupplyKind>) => {
      for (const kind of [...kinds]) {
        const incident = open.get(kind);
        if (!incident) continue;
        incident.end = ts;
        incident.endedBy = by;
        open.delete(kind);
      }
    };

    for (let i = 0; i < rows.length; ) {
      const ts = rows[i]!.at;
      // Transitions of the same second are one refresh of the alert mask.
      let sawAlert = false;
      let status: string | null = null;
      for (; i < rows.length && rows[i]!.at === ts; i++) {
        const row = rows[i]!;
        if (row.bit !== null) {
          sawAlert = true;
          if (row.active) levels.add(row.bit);
          else levels.delete(row.bit);
        } else status = row.status;
      }

      if (offAt.has(ts)) {
        close(ts, "machine_off", KINDS);
        if (onSpan) onSpan.end = ts;
        if (careSpan) careSpan.end = ts;
        onSpan = careSpan = null;
        state = "off";
        continue;
      }
      // The mask is stale between `connected` and the first alert transition after a shutdown.
      const wakes = sawAlert || (status !== null && ON_STATUSES.has(status) && state !== "off");
      if (!onSpan) {
        if (!wakes) continue;
        onSpan = { start: ts, end: null };
        on.push(onSpan);
        state = "on";
      }
      if (status !== null && CARE_STATUSES.has(status)) {
        if (!careSpan) care.push((careSpan = { start: ts, end: null }));
        state = "care";
      } else if (careSpan && (status === "connected" || status === "machine_alert")) {
        careSpan.end = ts;
        careSpan = null;
        state = "on";
      }

      const active = new Set<SupplyKind>();
      // A care programme freezes the alerts it started with.
      if (!careSpan) for (const bit of levels) if (KIND_OF_BIT.has(bit)) active.add(KIND_OF_BIT.get(bit)!);
      close(ts, "fixed", KINDS.filter((k) => !active.has(k)));
      for (const kind of active) {
        if (open.has(kind)) continue;
        const incident: Incident = { kind, start: ts, end: null, endedBy: "ongoing", brewsSincePrevious: null };
        open.set(kind, incident);
        raw.push(incident);
      }
    }

    if (r < ordered.length - 1) {
      const last = rows[rows.length - 1]!.at;
      close(last, "lost", KINDS);
      if (onSpan) (onSpan as Span).end = last;
      if (careSpan) (careSpan as Span).end = last;
    }
    for (const incident of raw) {
      if (incident.endedBy === "fixed" && [...offAt].some((t) => t >= incident.end! && t - incident.end! <= SHUTDOWN_CLEAR_S)) {
        incident.endedBy = "machine_off";
      }
    }
  });

  const incidents = mergeFlaps(raw);
  const previous = new Map<SupplyKind, number>();
  for (const incident of incidents) {
    const since = previous.get(incident.kind);
    if (since !== undefined) incident.brewsSincePrevious = brewsBetween(brews, since, incident.start);
    previous.set(incident.kind, incident.start);
  }
  return { incidents, on, care, state };
}

function mergeFlaps(raw: Incident[]): Incident[] {
  const out: Incident[] = [];
  const last = new Map<SupplyKind, Incident>();
  for (const incident of [...raw].sort((a, b) => a.start - b.start)) {
    const before = last.get(incident.kind);
    if (before && before.end !== null && incident.start - before.end <= MERGE_GAP_S) {
      before.end = incident.end;
      before.endedBy = incident.endedBy;
      continue;
    }
    const copy = { ...incident };
    out.push(copy);
    last.set(copy.kind, copy);
  }
  return out;
}

/** Brews completed after `from`, up to and including `to`. */
export function brewsBetween(brews: { at: number; n: number }[], from: number, to: number): number {
  return brews.reduce((sum, b) => (b.at > from && b.at <= to ? sum + b.n : sum), 0);
}
