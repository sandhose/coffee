import { useNavigate } from "@tanstack/react-router";
import { useCallback } from "react";
import type { Zoom } from "@/lib/time";
import { withSearch } from "./common";

/** The timeline's chart, which steps through its periods with the arrow keys while it has the focus. */
export const TIMELINE_CHART_ID = "timeline-chart";

export function focusTimeline() {
  document.getElementById(TIMELINE_CHART_ID)?.focus({ preventScroll: true });
}

/** Points the timeline section at a period and scrolls to it. */
export function useTimelineJump() {
  const navigate = useNavigate();
  return useCallback(
    (zoom: Zoom, date: string) => {
      void navigate({ to: "/", hash: "timeline", search: withSearch({ zoom: zoom === "day" ? undefined : zoom, date, page: undefined }) });
      focusTimeline();
    },
    [navigate],
  );
}

/** Whether a click comes from a device that can hover; a tap only opens the tooltip. */
export function isPointerClick(e: MouseEvent): boolean {
  return !("pointerType" in e) || e.pointerType !== "touch";
}
