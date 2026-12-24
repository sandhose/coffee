import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { ChevronLeft, ChevronRight } from "./icons";
import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { DashboardSearch } from "@/lib/search";
import { SECTION_HEIGHT, type SectionId } from "@/lib/sections";
import { cn } from "@/lib/utils";

type SearchUpdate = Partial<Record<keyof DashboardSearch, DashboardSearch[keyof DashboardSearch] | undefined>>;

/** Merges `update` into the current search; undefined removes a key. */
export function withSearch(update: SearchUpdate) {
  return (prev: DashboardSearch): DashboardSearch => {
    const next: Record<string, unknown> = { ...prev, ...update };
    for (const k of Object.keys(next)) if (next[k] === undefined) delete next[k];
    return next as DashboardSearch;
  };
}

/** The dashboard's URL state; it changes before the data it asks for arrives. */
export function useDashboardSearch(): DashboardSearch {
  return useSearch({ from: "/" });
}

export function useSearchNavigate() {
  const navigate = useNavigate();
  return useCallback(
    (update: SearchUpdate) => navigate({ to: "/", search: withSearch(update), resetScroll: false }),
    [navigate],
  );
}

export function Segmented({
  label,
  items,
}: {
  label: string;
  items: { key: string; label: string; active: boolean; update: SearchUpdate }[];
}) {
  return (
    <div role="group" aria-label={label} className="inline-flex rounded-md border bg-card p-0.5 text-sm">
      {items.map((item) => (
        <Link
          key={item.key}
          to="/"
          search={withSearch(item.update)}
          resetScroll={false}
          // Otherwise a link without a parameter also counts as current when the URL has one.
          activeOptions={{ exact: true }}
          aria-current={item.active ? "true" : undefined}
          className={cn(
            "rounded-[5px] px-2.5 py-1 text-muted-foreground transition-colors hover:text-foreground",
            item.active && "bg-secondary font-medium text-foreground",
          )}
        >
          {item.label}
        </Link>
      ))}
    </div>
  );
}

export function StepLink({
  direction,
  update,
  disabled,
  label,
  shortcut,
}: {
  direction: "prev" | "next";
  update: SearchUpdate;
  disabled?: boolean;
  label: string;
  /** A key that does the same while the section has the focus. */
  shortcut?: "ArrowLeft" | "ArrowRight";
}) {
  const Icon = direction === "prev" ? ChevronLeft : ChevronRight;
  const cls = "inline-flex size-8 items-center justify-center rounded-md border bg-card";
  if (disabled) {
    return (
      <span className={cn(cls, "opacity-40")} aria-disabled="true" aria-label={label}>
        <Icon className="size-4" />
      </span>
    );
  }
  return (
    <Link to="/" search={withSearch(update)} resetScroll={false} aria-label={label} aria-keyshortcuts={shortcut} title={shortcut ? `${label} (${shortcut === "ArrowLeft" ? "←" : "→"})` : label} className={cn(cls, "hover:bg-secondary")}>
      <Icon className="size-4" />
    </Link>
  );
}

export function PlainLink({ update, children, className }: { update: SearchUpdate; children: ReactNode; className?: string }) {
  return (
    <Link to="/" search={withSearch(update)} resetScroll={false} className={className}>
      {children}
    </Link>
  );
}

export function DateJump({
  value,
  min,
  max,
  label,
  onPick,
}: {
  value: string;
  min?: string;
  max?: string;
  label: string;
  onPick: (date: string) => void;
}) {
  return (
    <input
      type="date"
      aria-label={label}
      title={label}
      value={value}
      min={min}
      max={max}
      onChange={(e) => e.target.value && onPick(e.target.value)}
      className="h-8 rounded-md border bg-card px-2 text-sm text-foreground"
    />
  );
}

/** Leaves room for the section nav above a section that a link scrolls to. */
export const ANCHOR = "scroll-mt-16";

const FADE = "transition-opacity duration-200 motion-reduce:transition-none";
const DIMMED = "opacity-50 delay-100";

/** `busy` dims the description and content, for data that no longer matches the controls. */
export function Section({
  title,
  description,
  controls,
  toolbar,
  busy = false,
  children,
  below,
  id,
  onKeyDown,
}: {
  title: string;
  /** Null holds the line until its text is known. */
  description?: ReactNode;
  controls?: ReactNode;
  /** A second row of controls, under the heading. */
  toolbar?: ReactNode;
  busy?: boolean;
  children: ReactNode;
  /** Content with data of its own, which `busy` leaves alone. */
  below?: ReactNode;
  id?: string;
  onKeyDown?: (e: KeyboardEvent<HTMLElement>) => void;
}) {
  return (
    <section id={id} aria-busy={busy} className={cn("space-y-3", ANCHOR)} onKeyDown={onKeyDown}>
      <div className="flex flex-wrap items-end justify-between gap-x-4 gap-y-2">
        <div>
          <h2 className="text-base font-semibold">{title}</h2>
          {description !== undefined && <p className={cn("text-sm text-muted-foreground", FADE, busy && DIMMED)}>{description ?? "\u00a0"}</p>}
        </div>
        {controls && <div className="flex flex-wrap items-center gap-2">{controls}</div>}
      </div>
      {toolbar}
      <div className={cn("space-y-3", FADE, busy && DIMMED)}>{children}</div>
      {below}
    </section>
  );
}

/** Stands in for a section's content while its query has no data at all. */
export function QueryFallback({
  query,
  section,
  bare,
  className,
}: {
  query: { isError: boolean; refetch: () => unknown };
  /** Takes the height that this section usually has, so that nothing moves when its data arrives. */
  section?: SectionId;
  /** Without a frame, inside a panel. */
  bare?: boolean;
  className?: string;
}) {
  return (
    <div
      className={cn("text-sm text-muted-foreground", !bare && "rounded-xl border bg-card p-4", section && !query.isError && SECTION_HEIGHT[section], className)}
      role="status"
    >
      {query.isError ? (
        <>
          This section could not load its data.{" "}
          <button type="button" onClick={() => query.refetch()} className="underline underline-offset-2 hover:text-foreground">
            Try again
          </button>
        </>
      ) : (
        "Loading…"
      )}
    </div>
  );
}

export function Panel({
  title,
  note,
  corner,
  children,
  className,
}: {
  title?: string;
  note?: ReactNode;
  /** Sits at the right of the title. */
  corner?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  return (
    <div className={cn("min-w-0 rounded-xl border bg-card p-4", className)}>
      {title && (
        <div className="flex items-start justify-between gap-3">
          <h3 className="text-sm font-medium">{title}</h3>
          {corner}
        </div>
      )}
      {note && <p className="text-xs text-muted-foreground">{note}</p>}
      <div className={cn(title && "mt-3")}>{children}</div>
    </div>
  );
}

export interface TipState {
  x: number;
  y: number;
  content: ReactNode;
}

/**
 * A hover/tap tooltip positioned inside a relative container. Marks call
 * `show` with their own client rect; a tap outside or Escape closes it.
 */
export function useTip() {
  const ref = useRef<HTMLDivElement>(null);
  const [tip, setTip] = useState<TipState | null>(null);
  /** Shows `content` above `el`, centred on it or on `clientX` when given. */
  const show = useCallback((el: Element, content: ReactNode, clientX?: number) => {
    const box = ref.current?.getBoundingClientRect();
    const r = el.getBoundingClientRect();
    if (!box) return;
    setTip({ x: (clientX ?? r.left + r.width / 2) - box.left, y: r.top - box.top, content });
  }, []);
  const hide = useCallback(() => setTip(null), []);
  useEffect(() => {
    if (!tip) return;
    const onKey = (e: globalThis.KeyboardEvent) => e.key === "Escape" && setTip(null);
    const onDown = (e: PointerEvent) => {
      if (!(e.target instanceof Element) || !e.target.closest("[data-tip-mark]")) setTip(null);
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("pointerdown", onDown);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("pointerdown", onDown);
    };
  }, [tip]);
  const node = tip ? <Tip tip={tip} width={ref.current?.clientWidth ?? 0} /> : null;
  return { ref, show, hide, node };
}

function Tip({ tip, width }: { tip: TipState; width: number }) {
  const W = 220;
  const left = Math.min(Math.max(tip.x - W / 2, 0), Math.max(0, width - W));
  return (
    <div
      role="tooltip"
      className="pointer-events-none absolute z-20 rounded-lg border bg-popover px-3 py-2 text-xs text-popover-foreground shadow-lg"
      style={tip.y < 140 ? { left, top: tip.y + 28, width: W } : { left, top: tip.y - 8, width: W, transform: "translateY(-100%)" }}
    >
      {tip.content}
    </div>
  );
}

export function TipRow({ label, value }: { label: ReactNode; value: ReactNode }) {
  return (
    <div className="flex justify-between gap-3">
      <span className="text-muted-foreground">{label}</span>
      <span className="tabular-nums">{value}</span>
    </div>
  );
}

export function Swatch({ color, shape = "dot" }: { color: string; shape?: "dot" | "ring" | "diamond" | "bar" }) {
  if (shape === "diamond") {
    return <span aria-hidden className="inline-block size-2 shrink-0 rotate-45 bg-foreground" />;
  }
  if (shape === "ring") {
    return <span aria-hidden className="inline-block size-2.5 shrink-0 rounded-full border-2" style={{ borderColor: color }} />;
  }
  return (
    <span
      aria-hidden
      className={cn("inline-block shrink-0", shape === "dot" ? "size-2.5 rounded-full" : "h-2.5 w-3 rounded-[2px]")}
      style={{ background: color }}
    />
  );
}

export const fmt = new Intl.NumberFormat("en-GB");
export const fmt1 = new Intl.NumberFormat("en-GB", { maximumFractionDigits: 1 });
