import { expect, it } from "vitest";
import { collapseCare } from "./care";

const H = 3600;
const row = (ts: number, code: number) => ({ ts, code });

it("collapses a care code repeated within a day and keeps the rest", () => {
  const rows = [
    row(0, 0x80),
    row(0, 0x82),
    row(1 * H, 0x03),
    row(1 * H, 0x03),
    row(2 * H, 0x80),
    row(24 * H, 0x80),
  ];
  expect(collapseCare(rows)).toEqual([row(0, 0x80), row(0, 0x82), row(1 * H, 0x03), row(1 * H, 0x03), row(24 * H, 0x80)]);
});
