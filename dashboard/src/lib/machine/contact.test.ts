import { describe, expect, it } from "vitest";
import type { StatusPoint } from "../aggregate";
import { OFFLINE_AFTER_S, markOutages, offlineSince } from "./contact";
import { machineSpans } from "./spans";

describe("offlineSince", () => {
  const contact = { now: 0, lastHeard: 1000, heartbeats: true };

  it("allows for two missed heartbeats", () => {
    expect(offlineSince(contact, 1000 + OFFLINE_AFTER_S)).toBeNull();
    expect(offlineSince(contact, 1001 + OFFLINE_AFTER_S)).toBe(1000);
  });

  it("reads nothing into the silence of a monitor without heartbeats, or one never heard", () => {
    expect(offlineSince({ ...contact, heartbeats: false }, 1e6)).toBeNull();
    expect(offlineSince({ ...contact, lastHeard: null }, 1e6)).toBeNull();
  });
});

describe("markOutages", () => {
  const on: StatusPoint = { ts: 100, status: "connected" };

  it("hides the machine's state until the monitor started again", () => {
    const points = markOutages([on, { ts: 5000, status: "booting" }, { ts: 5060, status: "connected" }], [{ from: 1000, to: 4990 }]);
    expect(machineSpans(points, 0, 9000, 6000)).toEqual([
      { from: 100, to: 1000, state: "on" },
      { from: 1000, to: 5000, state: "offline" },
      { from: 5000, to: 5060, state: "away" },
      { from: 5060, to: 6000, state: "on" },
    ]);
  });

  it("does not let a clock running ahead outlive the outage", () => {
    const points = markOutages([{ ts: 1002, status: "connected" }, { ts: 5000, status: "booting" }], [{ from: 1000, to: 4990 }]);
    expect(points.map((p) => p.status)).toEqual(["connected", "offline", "booting"]);
  });

  it("keeps the state when only the network was gone", () => {
    const points = [on, { ts: 2000, status: "away" as const }, { ts: 9000, status: "booting" as const }];
    expect(markOutages(points, [{ from: 1000, to: 4990 }])).toEqual(points);
  });
});
