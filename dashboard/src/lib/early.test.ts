import { describe, expect, it } from "vitest";
import { hideEarly, hideEarlyRefills, hideEarlySpan, hideEarlySupplies } from "./early";
import type { MachineLog } from "./machine/incidents";
import { summarise } from "./supplies";
import { formatClock } from "./time";

const at = (iso: string) => Date.parse(iso) / 1000;
const EARLY = at("2026-12-16T04:51:07Z"); // 05:51 in Paris
const EDGE = at("2026-12-16T06:59:59Z");
const NINE = at("2026-12-16T08:00:00Z");

describe("hideEarly", () => {
  it("only moves times before 08:00 in Paris", () => {
    expect(hideEarly(EARLY)).toBe(EDGE);
    expect(formatClock(hideEarly(EARLY))).toBe("07:59");
    expect(hideEarly(EDGE + 1)).toBe(EDGE + 1);
    expect(hideEarly(NINE)).toBe(NINE);
  });

  it("follows the clock change", () => {
    expect(formatClock(hideEarly(at("2026-10-25T00:30:00Z")), true)).toBe("07:59:59");
  });
});

describe("hideEarlySpan", () => {
  it("keeps the length of a span that starts early", () => {
    expect(hideEarlySpan({ start: EARLY, end: EARLY + 90 })).toEqual({ start: EDGE, end: EDGE + 90 });
    expect(hideEarlySpan({ start: EARLY, end: null })).toEqual({ start: EDGE, end: null });
  });

  it("hides an end in the early hours of the next day", () => {
    const evening = at("2026-12-15T18:00:00Z");
    expect(hideEarlySpan({ start: evening, end: EARLY })).toEqual({ start: evening, end: EDGE });
  });
});

it("leaves no early time in what the machine section gets", () => {
  const incident = { kind: "water" as const, start: EARLY, end: EARLY + 60, endedBy: "fixed" as const, brewsSincePrevious: null };
  const log: MachineLog = { incidents: [incident, { ...incident, kind: "tray" }, { ...incident, start: NINE, end: NINE + 60 }], on: [{ start: EARLY - 600, end: null }], care: [], state: "on" };
  const summary = hideEarlySupplies(summarise(log, [{ ts: EARLY + 100, n: 1 }, { ts: EDGE, n: 2 }, { ts: NINE, n: 4 }])!);
  const tank = hideEarlyRefills({ median: null, refills: [{ from: EARLY, to: NINE, recorded: 1, estimated: 0, brews: 1, care: false }] });
  const times = JSON.stringify({ summary, tank }).match(/\b\d{10}\b/g)!.map(Number);
  expect(Math.min(...times)).toBe(EDGE);
  expect(summary.brewsByHour.slice(0, 10)).toEqual([0, 0, 0, 0, 0, 0, 0, 3, 0, 4]);
});
