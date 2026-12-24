import { useCallback } from "react";
import type { Zoom } from "@/lib/time";
import { useSearchNavigate } from "./common";

/** Points the timeline section at a period and scrolls to it. */
export function useTimelineJump() {
  const navigate = useSearchNavigate();
  return useCallback(
    (zoom: Zoom, date: string) => {
      void navigate({ zoom: zoom === "day" ? undefined : zoom, date, page: undefined });
      const smooth = !window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      document.getElementById("timeline")?.scrollIntoView({ behavior: smooth ? "smooth" : "auto", block: "start" });
    },
    [navigate],
  );
}

/** Whether a click comes from a device that can hover; a tap only opens the tooltip. */
export function isPointerClick(e: MouseEvent): boolean {
  return !("pointerType" in e) || e.pointerType !== "touch";
}
