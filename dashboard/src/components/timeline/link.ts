import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import type { Entry } from "./model";

/** What the chart and the table share about the event being looked at. */
export interface ChartLink {
  /** Ids under the pointer or focus, in either. */
  active: ReadonlySet<string>;
  /** Ids that arrived while the page was open. */
  fresh: ReadonlySet<string>;
  activate: (ids: string[]) => void;
  /** Brings an event's table row into view. */
  reveal: (id: string) => void;
}

const NONE: ReadonlySet<string> = new Set();
const REVEALED_MS = 3000;

export function useChartLink(fresh: ReadonlySet<string>) {
  const [active, setActive] = useState(NONE);
  const [revealed, setRevealed] = useState<{ id: string } | null>(null);

  const activate = useCallback((ids: string[]) => {
    setActive((prev) => {
      if (prev.size === ids.length && ids.every((id) => prev.has(id))) return prev;
      return ids.length ? new Set(ids) : NONE;
    });
  }, []);
  const reveal = useCallback((id: string) => setRevealed({ id }), []);

  // A tap leaves its mark active; a tap elsewhere releases it.
  useEffect(() => {
    if (active.size === 0) return;
    const onDown = (e: PointerEvent) => {
      if (!(e.target instanceof Element) || !e.target.closest("[data-tip-mark]")) activate([]);
    };
    window.addEventListener("pointerdown", onDown);
    return () => window.removeEventListener("pointerdown", onDown);
  }, [active, activate]);

  useEffect(() => {
    if (!revealed) return;
    const id = setTimeout(() => setRevealed(null), REVEALED_MS);
    return () => clearTimeout(id);
  }, [revealed]);

  const link = useMemo<ChartLink>(
    () => ({ active: revealed ? new Set([...active, revealed.id]) : active, fresh, activate, reveal }),
    [active, revealed, fresh, activate, reveal],
  );
  return { link, revealed };
}

const FRESH_MS = 8000;

/** Ids added to `entries` since the last render of the same `period`, for a few seconds. */
export function useFreshIds(period: string, entries: Entry[]): ReadonlySet<string> {
  const known = useRef<{ period: string; ids: Set<string> } | null>(null);
  const [fresh, setFresh] = useState(NONE);
  useEffect(() => {
    const before = known.current;
    known.current = { period, ids: new Set(entries.map((e) => e.id)) };
    if (before?.period !== period) {
      setFresh(NONE);
      return;
    }
    const added = entries.filter((e) => !before.ids.has(e.id)).map((e) => e.id);
    if (added.length) setFresh(new Set(added));
  }, [period, entries]);
  useEffect(() => {
    if (fresh.size === 0) return;
    const id = setTimeout(() => setFresh(NONE), FRESH_MS);
    return () => clearTimeout(id);
  }, [fresh]);
  return fresh;
}

/** Arrow keys, Home and End move the focus among the `[data-roving]` elements of a container. */
export function onRovingKey(ev: KeyboardEvent<HTMLElement>, prev: string, next: string) {
  const items = [...ev.currentTarget.querySelectorAll<HTMLElement>("[data-roving]")];
  const at = items.indexOf(document.activeElement as HTMLElement);
  if (at < 0) return;
  const to = ev.key === prev ? at - 1 : ev.key === next ? at + 1 : ev.key === "Home" ? 0 : ev.key === "End" ? items.length - 1 : null;
  if (to === null) return;
  ev.preventDefault();
  items[to]?.focus();
}
