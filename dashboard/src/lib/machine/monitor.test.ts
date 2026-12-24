import { describe, expect, it } from "vitest";
import type { MonitorRun } from "../types/contact";
import { breakGaps, describeOutages, runSpans } from "./monitor";

const run = (id: number, started: number | null): MonitorRun => ({ run: id, boot: id, fw: "35a47aa7", started });
const ends = (...args: Parameters<typeof runSpans>) => runSpans(...args).map((r) => [r.end, r.endedBy]);

describe("runSpans", () => {
  it("ends a run at the next start, and the current one at its last contact", () => {
    expect(ends([run(1, 1000), run(2, 5000)], [], 9000)).toEqual([[5000, "restart"], [9000, "running"]]);
  });

  it("ends a run at its last contact when an outage came before the next start", () => {
    // The start is computed from the uptime of the first heartbeat, so it can fall on either side of the contact.
    for (const started of [4990, 5060]) expect(ends([run(1, 1000), run(2, started)], [{ from: 2000, to: 5000 }], 9000)[0]).toEqual([2000, "until"]);
  });

  it("does not end a run at an outage that it survived", () => {
    expect(ends([run(1, 1000), run(2, 8000)], [{ from: 2000, to: 5000 }], 9000)[0]).toEqual([8000, "restart"]);
  });

  it("gives no end without the starts", () => {
    expect(ends([run(1, null), run(2, 5000)], [], 9000)).toEqual([[null, "restart"], [9000, "running"]]);
  });
});

describe("describeOutages", () => {
  it("tells a monitor that was down from one that lost its network", () => {
    const outages = [{ from: 2000, to: 5000 }, { from: 6000, to: 9000 }];
    expect(describeOutages(outages, [run(1, 1000), run(2, 4990)]).map((o) => o.restarted)).toEqual([true, false]);
  });
});

describe("breakGaps", () => {
  const sample = (ts: number) => ({ ts, heap: 27_648, rssi: -61 });

  it("breaks the line over hours without a sample", () => {
    const [a, b, c] = [sample(0), sample(5000), sample(20_000)];
    expect(breakGaps([a, b, c])).toEqual([a, b, { ts: 5001, heap: null, rssi: null }, c]);
  });
});
