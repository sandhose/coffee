// The monitor's own history: its runs, and the times nobody heard from it.

import type { MonitorRun, Outage } from "../types/contact";
import { START_S } from "./contact";

/** `until`: it was last heard at `end` and later started again; `restart`: it started again at `end`, with no silence before; `running`: it is the current run. */
export type RunEnd = "until" | "restart" | "running";

export interface RunSpan extends MonitorRun {
  /** Null when the start of this run or the next is not known. */
  end: number | null;
  endedBy: RunEnd;
}

const startsAfter = ({ started }: MonitorRun, { from, to }: Outage) => started !== null && started > from && started <= to + START_S;

/** `runs` in time order; the last one is taken to still run, as far as `lastHeard` tells. */
export function runSpans(runs: MonitorRun[], outages: Outage[], lastHeard: number | null): RunSpan[] {
  return runs.map((run, i) => {
    const next = runs[i + 1];
    if (!next) return { ...run, end: run.started === null ? null : lastHeard, endedBy: "running" };
    const silence = outages.find((o) => startsAfter(next, o) && run.started !== null && o.from >= run.started);
    if (silence) return { ...run, end: silence.from, endedBy: "until" };
    return { ...run, end: run.started === null ? null : next.started, endedBy: "restart" };
  });
}

export interface MonitorOutage extends Outage {
  /** A run began in it, so the monitor was down or restarted; otherwise it ran on without a network. */
  restarted: boolean;
}

export function describeOutages(outages: Outage[], runs: MonitorRun[]): MonitorOutage[] {
  return outages.map((o) => ({ ...o, restarted: runs.some((r) => startsAfter(r, o)) }));
}

/** The monitor's readings at one moment. */
export interface MonitorSample {
  ts: number;
  /** Free heap, in bytes. */
  heap: number | null;
  /** Wi-Fi signal strength, in dBm. */
  rssi: number | null;
}

/** Samples come at most hourly, so a longer distance than this has hours without one between. */
const SAMPLE_GAP_S = 2 * 3600;

/** `samples` in time order, with an empty one in every gap so that a line breaks there. */
export function breakGaps(samples: MonitorSample[]): MonitorSample[] {
  return samples.flatMap((s, i) => {
    const before = samples[i - 1];
    return before && s.ts - before.ts > SAMPLE_GAP_S ? [{ ts: before.ts + 1, heap: null, rssi: null }, s] : [s];
  });
}
