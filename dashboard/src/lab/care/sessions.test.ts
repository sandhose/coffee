import { describe, expect, it } from "vitest";
import { CARE_CLEANING, CARE_DESCALING } from "@/lib/products";
import { careHistory, median, type CareInput } from "./sessions";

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
const input = (over: Partial<CareInput>): CareInput => ({ care: [], brews: [], due: [], signals: null, ...over });
const care = (iso: string, code = CARE_DESCALING) => ({ ts: at(iso), code });

describe("careHistory", () => {
  it("finds 16 sessions, each with both programmes, in the recorded events", () => {
    const { sessions } = careHistory(input({ care: RECORDED.map(([ts, code]) => ({ ts, code })) }));
    expect(sessions).toHaveLength(16);
    expect(sessions.every((s) => s.kinds.join() === "descaling,cleaning")).toBe(true);
    expect(sessions.at(-1)).toMatchObject({ date: "2026-12-23", daysSincePrevious: 16 });
  });

  it("counts brews and Paris calendar days from the previous session", () => {
    const { sessions, current } = careHistory(
      input({
        care: [care("2026-11-30T11:00:00Z"), care("2026-11-30T11:10:00Z", CARE_CLEANING), care("2026-12-07T11:00:00Z")],
        brews: [
          { ts: at("2026-11-30T10:00:00Z"), n: 1 },
          { ts: at("2026-12-01T10:00:00Z"), n: 2 },
          { ts: at("2026-12-08T10:00:00Z"), n: 1 },
        ],
      }),
    );
    expect(sessions[0]).toMatchObject({ brewsSincePrevious: null, daysSincePrevious: null });
    expect(sessions[1]).toMatchObject({ brewsSincePrevious: 2, daysSincePrevious: 7, kinds: ["descaling"] });
    expect(current).toEqual({ brews: 1, due: null });
  });

  const signals = { since: at("2026-12-06T20:00:00Z"), newestRun: 2 };
  const sessionsDue = [care("2026-12-07T11:00:00Z"), care("2026-12-23T15:40:00Z")];
  const due = [
    { ts: at("2026-12-07T08:00:00Z"), run: 1, bit: 33, active: 1 },
    { ts: at("2026-12-11T08:42:00Z"), run: 1, bit: 34, active: 1 },
    { ts: at("2026-12-15T07:28:00Z"), run: 2, bit: 34, active: 0 },
    { ts: at("2026-12-15T07:29:00Z"), run: 2, bit: 34, active: 1 },
  ];

  it("dates a reminder from its first rise after the previous session", () => {
    const { sessions } = careHistory(input({ care: sessionsDue, due, signals }));
    expect(sessions[0]!.dueSince).toBeUndefined();
    expect(sessions[1]).toMatchObject({ dueSince: at("2026-12-11T08:42:00Z"), overdueDays: 12 });
  });

  it("leaves the reminder unknown when recording began during the interval", () => {
    const { sessions } = careHistory(input({ care: [care("2026-11-30T11:00:00Z"), sessionsDue[0]!], due, signals }));
    expect(sessions[1]!.dueSince).toBeUndefined();
  });

  it("is asking only if the newest run says so", () => {
    const still = careHistory(input({ care: [sessionsDue[0]!], due, signals }));
    expect(still.current!.due).toMatchObject({ since: at("2026-12-11T08:42:00Z"), kinds: ["cleaning"] });
    const stale = careHistory(input({ care: [sessionsDue[0]!], due, signals: { ...signals, newestRun: 3 } }));
    expect(stale.current!.due).toBeNull();
  });
});

describe("median", () => {
  it("averages the middle pair and is null when empty", () => {
    expect(median([7, 16, 5, 9])).toBe(8);
    expect(median([])).toBeNull();
  });
});
