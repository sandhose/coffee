import { describe, expect, it } from "vitest";
import { classifyAway } from "./status";

const T = 1_798_000_000;
const away = [{ ts: T, status: "away" as const }];
const statusOf = (waits: number[], uses: number[]) => classifyAway(away, waits, uses)[0]!.status;

describe("classifyAway", () => {
  it("reads a please_wait rise just before as a shutdown", () => {
    expect(statusOf([T - 7], [T - 1477])).toBe("off");
  });

  it("reads an hour without use as the auto-off, even when the alert was missed", () => {
    expect(statusOf([], [T - 3590])).toBe("off");
    expect(statusOf([T - 12_445], [T - 13_430])).toBe("off");
    expect(statusOf([], [])).toBe("off");
  });

  it("keeps a dropout during use as away", () => {
    expect(statusOf([T - 466], [T - 364])).toBe("away");
    expect(statusOf([], [T - 47])).toBe("away");
  });

  it("ignores what happened after the machine was lost", () => {
    expect(statusOf([T + 5], [T - 300, T + 60])).toBe("away");
  });

  it("leaves the other statuses alone", () => {
    const points = [{ ts: T, status: "connected" as const }];
    expect(classifyAway(points, [T - 5], [])).toEqual(points);
  });
});
