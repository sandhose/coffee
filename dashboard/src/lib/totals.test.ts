import { expect, it } from "vitest";
import { totalsOf } from "./totals";

it("adds up brews, doubles as two cups and unknown volumes as estimates", () => {
  const events = [
    { code: 0x12, n: 2, volume_ml: null },
    { code: 0x30, n: 1, volume_ml: 90 },
    { code: 0x0d, n: 1, volume_ml: 200 },
    { code: 0x80, n: 1, volume_ml: null },
  ];
  expect(totalsOf(events, new Map([[0x12, 90]]))).toEqual({ brews: 4, cups: 6, shots: 6, poured: { recorded: 290, estimated: 180 }, volumeKnown: 2 });
});
