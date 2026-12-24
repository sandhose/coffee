import { describe, expect, it } from "vitest";
import { careSessions, collapseCare, dueEpisodes, dueSince } from "./care";
import { CARE_CLEANING, CARE_DESCALING } from "./products";

const DAY = 86_400;
const HOUR = 3600;

const row = (ts: number, code: number) => ({ ts, code });

it("collapses a care code repeated within a day and keeps the rest", () => {
  const rows = [
    row(0, 0x80),
    row(0, 0x82),
    row(1 * HOUR, 0x03),
    row(1 * HOUR, 0x03),
    row(2 * HOUR, 0x80),
    row(24 * HOUR, 0x80),
  ];
  expect(collapseCare(rows)).toEqual([row(0, 0x80), row(0, 0x82), row(1 * HOUR, 0x03), row(1 * HOUR, 0x03), row(24 * HOUR, 0x80)]);
});

describe("careSessions", () => {
  it("makes one session of the programmes and repeats of a day", () => {
    const rows = [
      { ts: 0, code: CARE_CLEANING, brewsBefore: 10 },
      { ts: 7 * DAY, code: CARE_CLEANING, brewsBefore: 290 },
      { ts: 7 * DAY + HOUR, code: CARE_DESCALING, brewsBefore: 290 },
      { ts: 7 * DAY + 2 * HOUR, code: CARE_CLEANING, brewsBefore: 300 },
      { ts: 14 * DAY, code: CARE_DESCALING, brewsBefore: 540 },
    ];
    expect(careSessions(rows)).toEqual([
      { ts: 0, descaling: false, cleaning: true, days: null, brews: null },
      { ts: 7 * DAY + 2 * HOUR, descaling: true, cleaning: true, days: 7, brews: 290 },
      { ts: 14 * DAY, descaling: true, cleaning: false, days: 7, brews: 240 },
    ]);
  });
});

describe("dueEpisodes", () => {
  const edge = (run: number, bit: number, active: number, ts: number) => ({ run, bit, active, ts });

  it("merges both bits, wake-up flaps and monitor restarts until care runs", () => {
    const edges = [
      edge(1, 34, 1, 1000),
      edge(1, 34, 0, 50_000),
      edge(1, 34, 1, 50_040),
      edge(2, 33, 1, 61_000),
      edge(2, 34, 1, 61_000),
      edge(2, 33, 0, 90_000),
      edge(2, 34, 0, 90_600),
      edge(2, 34, 1, 400_000),
    ];
    const care = [90_000, 90_590];
    const episodes = dueEpisodes(edges, new Map([[1, 60_000], [2, 500_000]]), 2, care);
    expect(episodes).toEqual([
      { from: 1000, to: 90_600 },
      { from: 400_000, to: null },
    ]);
    expect(dueSince(episodes, care, 500_000)).toBe(400_000);
  });

  it("does not trust a reminder left active by an older run", () => {
    const episodes = dueEpisodes([edge(1, 33, 1, 1000)], new Map([[1, 5000], [2, 9000]]), 2, []);
    expect(episodes).toEqual([{ from: 1000, to: 5000 }]);
    expect(dueSince(episodes, [], 9000)).toBeNull();
  });

  it("stays due through a flap but not after care", () => {
    const episodes = [{ from: 1000, to: 5000 }];
    expect(dueSince(episodes, [], 5060)).toBe(1000);
    expect(dueSince(episodes, [4990], 5060)).toBeNull();
    expect(dueSince(episodes, [], 5200)).toBeNull();
  });
});
