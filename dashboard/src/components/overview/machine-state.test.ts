import { describe, expect, it } from "vitest";
import { alertActions, machineState, readMachine } from "./machine-state";

describe("alertActions", () => {
  it("names the tray and grounds drawer once and leaves out states and care reminders", () => {
    expect(alertActions([0, 1, 4, 12, 13, 17, 18, 33, 34])).toEqual([
      "Put the drip tray and grounds drawer back",
      "Fill the water tank",
    ]);
  });
});

describe("machineState", () => {
  it("does not treat a machine that is off as in contact", () => {
    expect(machineState("away").inContact).toBe(false);
    expect(machineState("off").inContact).toBe(false);
    expect(machineState("machine_alert").inContact).toBe(true);
  });

  it("tells a machine that is off from one out of reach", () => {
    expect(machineState("off")).toMatchObject({ label: "Off", shape: "ring" });
    expect(machineState("away")).toMatchObject({ label: "Out of reach", shape: "dot" });
  });
});

describe("readMachine", () => {
  // Thursday 24 December 2026, 14:00 in Paris.
  const now = Date.UTC(2026, 11, 24, 13) / 1000;

  it("asks for action only while the machine is in contact", () => {
    expect(readMachine({ status: "machine_alert", since: now - 60, alerts: [1] }, now)).toMatchObject({
      detail: "Fill the water tank",
      urgent: true,
      since: "today 13:59",
    });
    expect(readMachine({ status: "off", since: now - 60, alerts: [1] }, now)).toMatchObject({
      detail: "When it went off: Fill the water tank",
      urgent: false,
    });
  });

  it("says when the monitor was last heard", () => {
    const contact = { now, lastHeard: now - 300, heartbeats: true };
    expect(readMachine({ status: "off", since: now - 7200, alerts: [] }, now, contact)).toMatchObject({
      label: "Off",
      heard: "Monitor last heard 5 min ago",
    });
  });

  it("does not pass the last status off as current while the monitor is offline", () => {
    const contact = { now, lastHeard: now - 3600, heartbeats: true };
    expect(readMachine({ status: "connected", since: now - 7200, alerts: [] }, now, contact)).toMatchObject({
      label: "Monitor offline",
      since: "today 13:00",
      detail: "Machine at last contact: on",
      inContact: false,
      heard: null,
    });
    expect(readMachine({ status: "machine_alert", since: now - 7200, alerts: [1] }, now, contact)).toMatchObject({
      detail: "At last contact: Fill the water tank",
      urgent: false,
    });
  });
});
