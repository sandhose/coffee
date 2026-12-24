// What a run's firmware can say, which decides how its signals are read.

import type { Signal } from "./signals";

/** Runs whose firmware says `machine_off`, so that their `away` means out of reach and nothing else. */
export type ExplicitRuns = ReadonlySet<number>;

/**
 * Every build that sends heartbeats also says `machine_off`, and only runs with
 * a heartbeat are in `board_runs`, whose ids are `heartbeatRuns`. A run that
 * said `machine_off` counts before its first heartbeat arrives.
 */
export function explicitRuns(heartbeatRuns: Iterable<number>, signals: Signal[]): ExplicitRuns {
  const runs = new Set(heartbeatRuns);
  for (const s of signals) if (s.status === "machine_off") runs.add(s.run);
  return runs;
}
