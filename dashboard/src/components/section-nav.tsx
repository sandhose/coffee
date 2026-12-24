import { useNavigate } from "@tanstack/react-router";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { SECTIONS, type SectionId } from "@/lib/sections";
import { cn } from "@/lib/utils";
import { withSearch } from "./common";
import { opensHere } from "./timeline-link";

/** Links to a section of the main page and keeps the rest of the URL. */
export function SectionLink({ id, className, children, current }: { id: SectionId; className?: string; children: ReactNode; current?: boolean }) {
  const navigate = useNavigate();
  return (
    <a
      href={`#${id}`}
      aria-current={current ? "location" : undefined}
      className={className}
      onClick={(e) => {
        if (!opensHere(e)) return;
        e.preventDefault();
        void navigate({ to: "/", hash: id, search: withSearch({}), replace: true });
      }}
    >
      {children}
    </a>
  );
}

/** A section is in view once its top is this far down the window. */
const READING_LINE_PX = 120;

function sectionInView(): SectionId {
  const { scrollHeight, clientHeight } = document.documentElement;
  if (window.scrollY > 0 && window.scrollY + clientHeight >= scrollHeight - 2) return SECTIONS[SECTIONS.length - 1]!.id;
  const passed = SECTIONS.filter(({ id }) => (document.getElementById(id)?.getBoundingClientRect().top ?? Infinity) <= READING_LINE_PX);
  return passed.at(-1)?.id ?? SECTIONS[0].id;
}

function useSectionInView(): SectionId {
  const [current, setCurrent] = useState<SectionId>(SECTIONS[0].id);
  useEffect(() => {
    let frame = 0;
    const update = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => setCurrent(sectionInView()));
    };
    update();
    window.addEventListener("scroll", update, { passive: true });
    window.addEventListener("resize", update);
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("scroll", update);
      window.removeEventListener("resize", update);
    };
  }, []);
  return current;
}

/** Stays at the top of the window; on narrow screens it scrolls sideways and keeps the current section in sight. */
export function SectionNav() {
  const current = useSectionInView();
  const strip = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const box = strip.current;
    const link = box?.querySelector<HTMLElement>("[aria-current=location]");
    if (box && link) box.scrollTo({ left: link.offsetLeft - (box.clientWidth - link.offsetWidth) / 2 });
  }, [current]);
  return (
    <nav aria-label="Sections" className="sticky top-0 z-30 -mx-4 border-b bg-background sm:-mx-6">
      <div ref={strip} className="relative flex gap-1 overflow-x-auto px-2 py-1.5 [scrollbar-width:none] sm:px-4">
        {SECTIONS.map(({ id, nav }) => (
          <SectionLink
            key={id}
            id={id}
            current={id === current}
            className={cn(
              "shrink-0 rounded-md px-2 py-1 text-sm transition-colors hover:text-foreground",
              id === current ? "bg-secondary font-medium text-foreground" : "text-muted-foreground",
            )}
          >
            {nav}
          </SectionLink>
        ))}
      </div>
    </nav>
  );
}
