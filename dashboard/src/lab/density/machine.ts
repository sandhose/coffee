import { MACHINE_STATUSES } from "@/lib/products";

/** A row of the signals table; `status` is set on status changes, `bit` and `active` on alerts. */
export interface Signal {
  ts: number;
  run: number;
  seq: number;
  status: string | null;
  bit: number | null;
  active: number | null;
}

export type MachineState = "on" | "off" | "care";
export type BlockReason = "water" | "grounds" | "tray" | "beans";

export interface MachineSpan {
  from: number;
  to: number;
  state: MachineState;
}

export interface BlockSpan {
  from: number;
  to: number;
  reasons: BlockReason[];
  /** The machine went off with the alert still up, so nobody is known to have dealt with it. */
  abandoned: boolean;
}

export const PLEASE_WAIT_BIT = 17;

/** Alert bits that stop the machine until someone acts. The tray and the grounds bin come out together. */
export const BLOCK_BITS: Record<number, BlockReason> = { 0: "tray", 4: "tray", 1: "water", 2: "grounds", 10: "beans" };

export const REASON_LABEL: Record<BlockReason, string> = {
  water: "Water tank empty",
  grounds: "Grounds bin full",
  tray: "Tray or grounds bin out",
  beans: "No beans",
};

/** Shorter absences are radio dropouts, unless the machine announced its shutdown. */
const DROPOUT_S = 300;
/** The machine raises please_wait this long before it goes off, at most. */
const SHUTDOWN_NOTICE_S = 20;
/** Off/on flaps around reconnects are shorter than this. */
const FLAP_S = 45;
/** Alerts that clear this shortly before the machine goes off were cleared by the shutdown. */
const FROZEN_S = 20;

const STATE_OF: Record<string, MachineState> = {
  connected: "on",
  machine_alert: "on",
  care: "care",
  descaling: "care",
  cleaning: "care",
  away: "off",
};

/** Statuses the server has to fetch: the machine's own, and the monitor's while it searches for it. */
export const SPAN_STATUSES = [...MACHINE_STATUSES, "scanning", "no_dongle", "connecting", "wifi_down", "ble_down"];

const byTime = (a: Signal, b: Signal) => a.ts - b.ts || a.seq - b.seq;

type Span = { from: number; to: number; state: MachineState | null };

function joinEqual(spans: Span[]): Span[] {
  const out: Span[] = [];
  for (const s of spans) {
    const last = out[out.length - 1];
    if (last && last.state === s.state && last.to === s.from) last.to = s.to;
    else out.push({ ...s });
  }
  return out;
}

/**
 * When the machine was on, off or in a care programme within [start, min(end, now)).
 * Time without a trustworthy status is left out.
 */
export function machineSpans(signals: Signal[], start: number, end: number, now: number): MachineSpan[] {
  const sorted = [...signals].sort(byTime);
  const waits = sorted.filter((s) => s.bit === PLEASE_WAIT_BIT && s.active === 1).map((s) => s.ts);
  const statuses = sorted.filter((s) => s.status !== null);
  const spans: Span[] = [];
  statuses.forEach((s, i) => {
    const to = Math.min(statuses[i + 1]?.ts ?? now, now);
    if (to <= s.ts) return;
    let state = STATE_OF[s.status!] ?? null;
    const announced = waits.some((w) => w >= s.ts - SHUTDOWN_NOTICE_S && w <= s.ts + 5);
    const previous = spans[spans.length - 1];
    if ((state === null || state === "off") && !announced && to - s.ts < DROPOUT_S && previous) state = previous.state;
    spans.push({ from: s.ts, to, state });
  });
  const steady = joinEqual(spans);
  steady.forEach((s, i) => {
    if (i > 0 && s.to - s.from < FLAP_S) s.state = steady[i - 1]!.state;
  });
  const stop = Math.min(end, now);
  return joinEqual(steady)
    .map((s) => ({ ...s, from: Math.max(s.from, start), to: Math.min(s.to, stop) }))
    .filter((s): s is MachineSpan => s.state !== null && s.to > s.from);
}

/**
 * When an alert stopped the machine, one list entry per uninterrupted stop.
 * Alerts only count while the machine is on: the alert mask freezes when it goes off.
 */
export function blockSpans(signals: Signal[], machine: MachineSpan[], now: number): BlockSpan[] {
  const raw: { from: number; to: number; reason: BlockReason }[] = [];
  const open = new Map<number, number>();
  let run: number | null = null;
  const close = (bit: number, to: number) => {
    const from = open.get(bit);
    if (from !== undefined) raw.push({ from, to, reason: BLOCK_BITS[bit]! });
    open.delete(bit);
  };
  for (const s of [...signals].sort(byTime)) {
    // The board forgets its alerts when it restarts, and raises the active ones again.
    if (run !== null && s.run !== run) for (const bit of [...open.keys()]) close(bit, s.ts);
    run = s.run;
    if (s.bit === null || !(s.bit in BLOCK_BITS)) continue;
    if (s.active === 0) close(s.bit, s.ts);
    else if (!open.has(s.bit)) open.set(s.bit, s.ts);
  }
  for (const bit of [...open.keys()]) close(bit, now);

  const offAt = new Set(machine.filter((m) => m.state === "off").map((m) => m.from));
  const clipped = machine
    .filter((m) => m.state === "on")
    .flatMap((m) => raw.map((b) => ({ from: Math.max(b.from, m.from), to: Math.min(b.to, m.to), reason: b.reason, abandoned: offAt.has(m.to) && b.to >= m.to - FROZEN_S })))
    .filter((b) => b.to > b.from)
    .sort((a, b) => a.from - b.from);
  const out: BlockSpan[] = [];
  for (const b of clipped) {
    const last = out[out.length - 1];
    if (last && b.from - last.to < FLAP_S) {
      last.to = Math.max(last.to, b.to);
      last.abandoned ||= b.abandoned;
      if (!last.reasons.includes(b.reason)) last.reasons.push(b.reason);
    } else {
      out.push({ from: b.from, to: b.to, reasons: [b.reason], abandoned: b.abandoned });
    }
  }
  return out;
}

export function totalSeconds(spans: { from: number; to: number }[]): number {
  return spans.reduce((sum, s) => sum + s.to - s.from, 0);
}
