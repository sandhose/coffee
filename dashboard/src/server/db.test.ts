import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { POLL_MS, REVISION_TTL_MS } from "@/lib/freshness";
import { cachedUntilChange } from "./db";

/** A database whose revision query answers with what `state` holds. */
function fakeDb() {
  const state = { cursor: 1, snapshots: 1, readings: 1, outages: 0, boardRuns: 1, revisionReads: 0 };
  const first = async () => {
    state.revisionReads++;
    return { events: state.cursor, snapshots: state.snapshots, readings: state.readings, outages: state.outages, boardRuns: state.boardRuns, runs: 1, seqs: 1 };
  };
  return { state, db: { prepare: () => ({ first }) } as unknown as D1Database };
}

describe("cachedUntilChange", () => {
  let start = Date.parse("2026-12-16T10:00:00Z");
  beforeEach(() => {
    // The module's cache outlives a test, so each test starts past every expiry.
    start += 3_600_000;
    vi.useFakeTimers({ now: start });
  });
  afterEach(() => vi.useRealTimers());

  it("reloads only once the database has changed", async () => {
    const { db, state } = fakeDb();
    const load = vi.fn(async () => state.cursor);
    expect(await cachedUntilChange(db, "k", load)).toBe(1);
    vi.advanceTimersByTime(POLL_MS);
    expect(await cachedUntilChange(db, "k", load)).toBe(1);
    expect(load).toHaveBeenCalledTimes(1);
    expect(state.revisionReads).toBe(2);
    state.cursor = 2;
    vi.advanceTimersByTime(REVISION_TTL_MS);
    expect(await cachedUntilChange(db, "k", load)).toBe(2);
    expect(load).toHaveBeenCalledTimes(2);
  });

  it.each(["snapshots", "readings"] as const)("reloads for %s that came without events", async (table) => {
    const { db, state } = fakeDb();
    const load = vi.fn(async () => state[table]);
    expect(await cachedUntilChange(db, table, load)).toBe(1);
    state[table] = 2;
    vi.advanceTimersByTime(REVISION_TTL_MS);
    expect(await cachedUntilChange(db, table, load)).toBe(2);
  });

  it.each(["outages", "boardRuns"] as const)("reloads when a heartbeat adds to %s", async (table) => {
    const { db, state } = fakeDb();
    const load = vi.fn(async () => state[table]);
    const before = await cachedUntilChange(db, table, load);
    state[table]++;
    vi.advanceTimersByTime(REVISION_TTL_MS);
    expect(await cachedUntilChange(db, table, load)).toBe(before + 1);
  });

  it("reloads when the Paris date changes", async () => {
    const { db } = fakeDb();
    vi.setSystemTime(Date.parse("2026-12-20T22:59:55Z"));
    const load = vi.fn(async (today: string) => today);
    expect(await cachedUntilChange(db, "day", load)).toBe("2026-12-20");
    vi.advanceTimersByTime(5_000);
    expect(await cachedUntilChange(db, "day", load)).toBe("2026-12-21");
  });

  it("does not remember a failure", async () => {
    const { db } = fakeDb();
    const load = vi.fn<() => Promise<string>>().mockRejectedValueOnce(new Error("down")).mockResolvedValue("up");
    await expect(cachedUntilChange(db, "f", load)).rejects.toThrow("down");
    expect(await cachedUntilChange(db, "f", load)).toBe("up");
  });
});
