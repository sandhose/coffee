import { describe, expect, it } from "vitest";
import { careHistory, collapseCare, dueEpisodes, dueSince, type CareInput, type DueEpisode } from "./care";
import { CARE_CLEANING, CARE_DESCALING } from "./products";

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

// Care events recorded from August to 23 December 2026, as [unix seconds, code].
const RECORDED: [number, number][] = [
  [1787308260, 128], [1787308260, 130], [1788170640, 130], [1788171600, 128],
  [1788775560, 128], [1788775560, 130], [1789377300, 128], [1789380000, 130],
  [1789982100, 128], [1789985160, 128], [1789985160, 130], [1789990140, 128],
  [1789990140, 130], [1790589120, 130], [1790589180, 128], [1791194220, 130],
  [1791195000, 128], [1791886740, 128], [1791886740, 130], [1791887280, 128],
  [1791887280, 130], [1792577340, 130], [1792577520, 128], [1793012280, 128],
  [1793012280, 130], [1793617740, 128], [1793617740, 130], [1794222780, 128],
  [1794222780, 130], [1795430820, 130], [1795430880, 128], [1796036340, 130],
  [1796036400, 128], [1796641560, 128], [1796641560, 130], [1798040580, 130],
  [1798041180, 128],
];

const at = (iso: string) => Date.parse(iso) / 1000;
const input = (over: Partial<CareInput>): CareInput => ({ care: [], brews: [], edges: [], runEnds: new Map(), remindersSince: null, ...over });
const care = (iso: string, code = CARE_DESCALING) => ({ ts: at(iso), code });

describe("careHistory", () => {
  it("finds 16 sessions, each with both programmes, in the recorded events", () => {
    const { sessions } = careHistory(input({ care: RECORDED.map(([ts, code]) => ({ ts, code })) }));
    expect(sessions).toHaveLength(16);
    expect(sessions.every((s) => s.kinds.join() === "descaling,cleaning")).toBe(true);
    expect(sessions.at(-1)).toMatchObject({ ts: 1798040580, end: 1798041180, date: "2026-12-23", daysSincePrevious: 16 });
  });

  it("counts the brews strictly between the end of one session and the start of the next", () => {
    const { sessions, brewsSince } = careHistory(
      input({
        care: [care("2026-11-30T11:00:00Z"), care("2026-11-30T11:10:00Z", CARE_CLEANING), care("2026-12-07T11:00:00Z")],
        brews: [
          { ts: at("2026-11-30T11:05:00Z"), n: 10 },
          { ts: at("2026-11-30T11:10:00Z"), n: 20 },
          { ts: at("2026-12-01T10:00:00Z"), n: 2 },
          { ts: at("2026-12-07T11:00:00Z"), n: 40 },
          { ts: at("2026-12-08T10:00:00Z"), n: 1 },
        ],
      }),
    );
    expect(sessions[0]).toMatchObject({ brewsSincePrevious: null, daysSincePrevious: null });
    expect(sessions[1]).toMatchObject({ brewsSincePrevious: 2, daysSincePrevious: 7, kinds: ["descaling"] });
    expect(brewsSince).toBe(1);
  });

  const edges = [
    { ts: at("2026-12-07T08:00:00Z"), run: 1, bit: 33, active: 1 },
    { ts: at("2026-12-07T10:59:00Z"), run: 1, bit: 33, active: 0 },
    { ts: at("2026-12-11T08:42:00Z"), run: 1, bit: 34, active: 1 },
    { ts: at("2026-12-15T07:28:00Z"), run: 1, bit: 34, active: 0 },
    { ts: at("2026-12-15T07:29:00Z"), run: 1, bit: 34, active: 1 },
    { ts: at("2026-12-23T15:40:30Z"), run: 1, bit: 34, active: 0 },
  ];
  const signals = { edges, runEnds: new Map([[1, at("2026-12-24T12:00:00Z")]]), remindersSince: at("2026-12-06T20:00:00Z") };
  const answered = [care("2026-12-07T11:00:00Z"), care("2026-12-23T15:40:00Z")];

  it("dates the reminder a session answered, unless recording began during the interval", () => {
    const { sessions } = careHistory(input({ care: [care("2026-11-30T11:00:00Z"), ...answered], ...signals }));
    expect(sessions[1]!.dueSince).toBeUndefined();
    expect(sessions[2]).toMatchObject({ dueSince: at("2026-12-11T08:42:00Z"), daysWhileDue: 12 });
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
      { from: 1000, to: 90_600, kinds: ["descaling", "cleaning"] },
      { from: 400_000, to: null, kinds: ["cleaning"] },
    ]);
    expect(dueSince(episodes, care, 500_000)).toBe(400_000);
  });

  it("does not trust a reminder left active by an older run", () => {
    const episodes = dueEpisodes([edge(1, 33, 1, 1000)], new Map([[1, 5000], [2, 9000]]), 2, []);
    expect(episodes).toEqual([{ from: 1000, to: 5000, kinds: ["descaling"] }]);
    expect(dueSince(episodes, [], 9000)).toBeNull();
  });

  it("stays due through a flap but not after care", () => {
    const episodes: DueEpisode[] = [{ from: 1000, to: 5000, kinds: ["cleaning"] }];
    expect(dueSince(episodes, [], 5060)).toBe(1000);
    expect(dueSince(episodes, [4990], 5060)).toBeNull();
    expect(dueSince(episodes, [], 5200)).toBeNull();
  });
});
