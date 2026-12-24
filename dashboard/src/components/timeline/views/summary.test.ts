import { expect, it } from "vitest";
import { midnightUtc } from "@/lib/time";
import { machineSummary } from "./summary";

const start = midnightUtc("2026-12-06");
const stop = (from: number, to: number, abandoned = false) => ({ from: start + from, to: start + to, reasons: ["water" as const], abandoned });

it("adds up fixed stops and counts the others apart", () => {
  const status = [{ from: start, to: start + 20_000, status: "connected" as const }];
  expect(machineSummary({ status, stops: [stop(0, 60), stop(100, 160), stop(500, 4000, true)], start }, 7500)).toBe(
    "On for 2 h 5 min; 2 stops fixed, 2 min in all; 1 stop not fixed before the machine went off.",
  );
  expect(machineSummary({ status, stops: [], start }, 80)).toBe("On for 80 s.");
});

it("says what is not known", () => {
  expect(machineSummary({ status: [], stops: [], start }, 0)).toBe("The machine's state was not recorded in this period.");
  const status = [{ from: start + 82_800, to: start + 86_400, status: "off" as const }];
  expect(machineSummary({ status, stops: [], start }, 0)).toBe("Not seen on. The machine's state is only known from Sun 6 Dec, 23:00.");
});
