import { CatchBoundary } from "@tanstack/react-router";
import { Suspense, lazy, useEffect, useRef, useState, type ComponentType } from "react";
import { SECTIONS, type SectionId } from "@/lib/sections";
import { MEASURE_LABEL } from "@/lib/volume";
import { QueryFallback, Section, useDashboardSearch } from "./common";
import { NearContext } from "./use-near";

/** Distance from the window at which a section starts to load. */
const MARGIN_PX = 800;

function Placeholder({ id, failed = false }: { id: SectionId; failed?: boolean }) {
  const { measure } = useDashboardSearch();
  const title = id === "daily" ? `${MEASURE_LABEL[measure ?? "brews"]} per day` : SECTIONS.find((s) => s.id === id)!.title;
  return (
    <Section id={id} title={title} description={null}>
      {/* A chunk that failed to load is most often gone after a deployment, and only a new page knows the new ones. */}
      <QueryFallback section={id} query={{ isError: failed, refetch: () => window.location.reload() }} />
    </Section>
  );
}

/** A section whose code and data load when the reader gets near it. */
export function deferred(id: SectionId, load: () => Promise<ComponentType>) {
  const Content = lazy(async () => ({ default: await load() }));
  return function DeferredSection() {
    const root = useRef<HTMLDivElement>(null);
    const [near, setNear] = useState(false);
    const [reached, setReached] = useState(false);
    useEffect(() => {
      const observer = new IntersectionObserver(
        (entries) => {
          const now = entries.at(-1)!.isIntersecting;
          setNear(now);
          if (now) setReached(true);
        },
        { rootMargin: `${MARGIN_PX}px 0px` },
      );
      observer.observe(root.current!);
      return () => observer.disconnect();
    }, []);
    return (
      <div ref={root}>
        {reached ? (
          <CatchBoundary getResetKey={() => id} errorComponent={() => <Placeholder id={id} failed />}>
            <Suspense fallback={<Placeholder id={id} />}>
              <NearContext value={near}>
                <Content />
              </NearContext>
            </Suspense>
          </CatchBoundary>
        ) : (
          <Placeholder id={id} />
        )}
      </div>
    );
  };
}
