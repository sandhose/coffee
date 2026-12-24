import { expect, it } from "vitest";
import { activeAlerts, newestRun, type StoredSignal } from "./signals";

const alert = (run: number, seq: number, bit: number, active: number, receivedMs: number): StoredSignal => ({
  ts: receivedMs / 1000, run, seq, status: null, bit, active, receivedMs,
});

it("trusts only the run heard from last, and its last word on each alert", () => {
  const signals = [alert(9, 1, 1, 1, 1000), alert(3, 1, 2, 1, 2000), alert(3, 3, 2, 0, 3000), alert(3, 2, 10, 1, 3000)];
  expect(newestRun(signals)).toBe(3);
  expect(activeAlerts(signals)).toEqual([10]);
  expect([newestRun([]), activeAlerts([])]).toEqual([null, []]);
});
