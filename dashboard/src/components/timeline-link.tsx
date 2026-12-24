import { Link } from "@tanstack/react-router";
import type { ComponentProps, MouseEvent } from "react";
import { validateSearch } from "@/lib/search";
import { focusTimeline } from "./use-jump";

/** Whether a click follows the link in this tab. */
export function opensHere(e: MouseEvent): boolean {
  return !e.defaultPrevented && !e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey;
}

/** Links to the timeline on a day, or on the week that holds it, and leaves the other sections as they are. */
export function TimelineLink({
  date,
  week = false,
  onClick,
  ...rest
}: { date: string; week?: boolean } & Pick<ComponentProps<"a">, "className" | "style" | "children" | "tabIndex"> &
  Omit<ComponentProps<"a">, "href" | "ref">) {
  return (
    <Link
      to="/"
      hash="timeline"
      search={(prev: object) => validateSearch({ ...prev, zoom: week ? "week" : "day", date, page: undefined })}
      onClick={(e) => {
        onClick?.(e);
        if (opensHere(e)) focusTimeline();
      }}
      {...rest}
    />
  );
}
