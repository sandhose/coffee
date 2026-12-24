import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { toDays, type PaceData } from "@/lib/pace";
import { addDays } from "@/lib/time";
import { Glance, viewOf } from "./parts";

const today = "2026-12-24";
/** Paris time on the day itself, in unix seconds. */
const at = (hour: number, minute = 0) => Date.UTC(2026, 11, 24, hour - 1, minute) / 1000;

/** Every earlier Thursday has a brew at 09:00, 10:00, 11:00 and 15:00. */
const usual = Array.from({ length: 12 }, (_, i) => addDays(today, -7 * (i + 1))).flatMap((date) =>
  [9, 10, 11, 15].map((h) => ({ date, minute: h * 60, n: 1 })),
);

function sentence(now: number, brews: number[]): string {
  const rows = [...usual, ...brews.map((minute) => ({ date: today, minute, n: 1 }))];
  const data: PaceData = { now, today, days: toDays(rows, addDays(today, -84), addDays(today, 1), new Set()) };
  return renderToStaticMarkup(<Glance view={viewOf(data, now)} />).replace(/<[^>]+>/g, "");
}

describe("Glance", () => {
  it("compares with the same time and says where the day is heading", () => {
    expect(sentence(at(12), [540])).toBe("1 brew by 12:00, below the usual 3 for a Thursday. The day is likely to end at about 2; a usual one has 4.");
  });

  it("compares at the real time before working hours", () => {
    expect(sentence(at(7, 30), [])).toBe("0 brews by 07:30, within the usual 0 for a Thursday. The day is likely to end at about 4; a usual one has 4.");
  });

  it("compares whole days in the evening", () => {
    expect(sentence(at(21), [540, 600, 660, 900])).toBe("4 brews, within the usual 4 for a Thursday.");
  });
});
