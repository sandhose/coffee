import { describe, expect, it } from "vitest";
import { alertActions, machineState } from "./machine-state";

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
    expect(machineState("off")).toMatchObject({ label: "Switched off", shape: "ring" });
    expect(machineState("away")).toMatchObject({ label: "Out of reach", shape: "dot" });
  });
});
